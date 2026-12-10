use agent_kernel::domain::{KernelError, ModelTier, PauseReason, TaskStage};
use agent_kernel::fact_bus::FactBus;
use agent_kernel::git_workspace::GitWorkspaceManager;
use agent_kernel::live_ui::LiveSubtaskState;
use agent_kernel::quota::{ProviderSlot, QuotaLedger, SlotClass, SlotHealth};
use agent_kernel::router::{
    FailoverExecutor, ProvidersConfig, RoleRoutingPolicy, RouterSettings, RoutingRequest,
    SlotConfigEntry,
};
use agent_kernel::store::sqlite::SqliteStore;
use agent_kernel::store::KernelStore;
use agent_kernel::swarm_runner::{
    filter_incomplete_subtasks, role_key_for_kind, RoutedSwarmWorker,
};
use agent_kernel::telemetry::SubtaskFlightStats;
use agent_kernel::worker::{SubtaskKind, SubtaskSpec, WorkerContext};
use chrono::Utc;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;
use tempfile::tempdir;
use tokio::net::TcpListener;
use tokio::process::Command;
use tokio_util::sync::CancellationToken;

async fn init_git_repo(repo: &Path) -> String {
    tokio::fs::create_dir_all(repo).await.unwrap();
    for args in [
        vec!["init", "-b", "main"],
        vec!["config", "user.name", "Kernel v06 Test"],
        vec!["config", "user.email", "v06@kernel.local"],
    ] {
        let out = Command::new("git")
            .args(&args)
            .current_dir(repo)
            .output()
            .await
            .unwrap();
        assert!(out.status.success());
    }
    tokio::fs::write(repo.join("app.txt"), "v0\n")
        .await
        .unwrap();
    GitWorkspaceManager::commit_all(repo, "init").await.unwrap()
}

fn make_slot(slot_id: &str, script_path: &Path) -> ProviderSlot {
    ProviderSlot {
        slot_id: slot_id.to_string(),
        vendor: "openai".into(),
        model_tier: ModelTier::Frontier,
        slot_class: SlotClass::ApiPayg,
        adapter_program: "sh".into(),
        adapter_args: vec![script_path.display().to_string()],
        profile_dir: None,
        context_window_tokens: 128_000,
        capabilities: vec!["coding".into()],
        max_concurrency: 2,
        priority_reserve_pct: 20,
        soft_window_hours: 5,
        soft_window_max_tokens: 500_000,
        tokens_used_in_window: 0,
        window_started_at: Utc::now(),
        health_state: SlotHealth::Healthy,
        last_used_task_id: None,
        updated_at: Utc::now(),
    }
}

#[tokio::test]
async fn network_offline_preserves_slot_health_zero_handoffs_captures_wip_and_recovers() {
    let tmp = tempdir().unwrap();
    let repo = tmp.path().join("repo");
    let wt = tmp.path().join("wt-net");
    let base_sha = init_git_repo(&repo).await;
    GitWorkspaceManager::create_worktree(&repo, &wt, &base_sha, Some("kernel/t-net/impl"))
        .await
        .unwrap();

    // Local TCP probe server: succeeds deterministically during offline wait loop
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let probe_addr = listener.local_addr().unwrap().to_string();
    tokio::spawn(async move { while let Ok((_sock, _)) = listener.accept().await {} });

    let counter_file = tmp.path().join("attempt.txt");
    let script = tmp.path().join("flaky_net.sh");
    std::fs::write(
        &script,
        format!(
            r#"#!/usr/bin/env sh
set -eu
cat >/dev/null
CNT_FILE="{}"
N=0
if [ -f "$CNT_FILE" ]; then N=$(cat "$CNT_FILE"); fi
N=$((N + 1))
echo "$N" > "$CNT_FILE"
if [ "$N" -eq 1 ]; then
  echo "uncommitted offline work" >> app.txt
  echo '{{"event":"network_error","message":"simulated ECONNRESET offline"}}'
  exit 3
fi
git add -A >/dev/null
git commit -m "recovered online commit" >/dev/null
SHA="$(git rev-parse HEAD)"
echo '{{"event":"model_resolved","requested_model":"gpt-5.3-codex","actual_model":"gpt-5.3-codex","reasoning_effort":"high"}}'
echo '{{"event":"usage","input_tokens":120,"output_tokens":30,"cached_tokens":80}}'
printf '{{"event":"done","summary":"recovered ok","candidate_sha":"%s","claims":[]}}\n' "$SHA"
"#,
            counter_file.display()
        ),
    )
    .unwrap();

    let db_url = format!("sqlite://{}", tmp.path().join("net.db").display());
    let store = Arc::new(SqliteStore::connect(&db_url).await.unwrap());
    store.migrate().await.unwrap();
    store
        .upsert_slot(&make_slot("primary-slot", &script))
        .await
        .unwrap();

    let task_id = "t-net-recover";
    store
        .create_task(
            task_id,
            "recover after offline",
            &base_sha,
            vec![],
            vec![],
            serde_json::json!({}),
            3,
        )
        .await
        .unwrap();
    let lease = store
        .acquire_or_takeover_lease(task_id, "coord", 120, false)
        .await
        .unwrap();

    let exec = FailoverExecutor::new(
        store.clone(),
        store.clone(),
        RouterSettings {
            max_handoffs: 2,
            max_task_token_budget: 200_000,
            short_backoff_threshold_secs: 20,
            stall_timeout_secs: 30,
            reservation_ttl_secs: 60,
            offline_wait_secs: 5,
            offline_probe_initial_ms: 20,
            offline_probe_addr: Some(probe_addr),
        },
    );

    let ctx = WorkerContext {
        task_id: task_id.into(),
        spec_rev: 1,
        raw_user_prompt: "test offline recovery".into(),
        subtask: SubtaskSpec {
            id: "impl".into(),
            kind: SubtaskKind::Implement,
            description: "edit app.txt".into(),
            depends_on: vec![],
            hypothesis_id: None,
            race_group: None,
            needs_worktree: true,
            worker_override: None,
        },
        repo_path: repo.clone(),
        worktree_path: Some(wt),
        handoff: store.build_handoff_bundle(task_id).await.unwrap(),
        policy_text: String::new(),
        fact_bus: FactBus::new(8),
    };

    let mut req = RoutingRequest::for_subtask(task_id, "impl", SubtaskKind::Implement);
    req.requested_model = Some("gpt-5.3-codex".into());
    req.reasoning_effort = Some("high".into());

    let report = exec
        .run_with_failover(&ctx, req, lease.epoch, tmp.path(), CancellationToken::new())
        .await
        .unwrap();

    // Must reuse same slot, zero handoffs counted, DirtyWip captured, slot stays Healthy
    assert_eq!(report.final_slot_id, "primary-slot");
    assert_eq!(report.handoffs_used, 0);
    assert_eq!(report.wip_snapshots.len(), 1);
    assert!(report.wip_snapshots[0]
        .wip_ref
        .contains("refs/agent-kernel/wip/"));
    assert!(report.output.candidate_sha.is_some());

    let slot_after = store.get_slot("primary-slot").await.unwrap();
    assert_eq!(slot_after.health_state, SlotHealth::Healthy);
}

#[tokio::test]
async fn network_offline_timeout_suspends_and_resume_skips_completed_siblings() {
    let tmp = tempdir().unwrap();
    let repo = tmp.path().join("repo");
    let wt = tmp.path().join("wt-timeout");
    let base_sha = init_git_repo(&repo).await;
    GitWorkspaceManager::create_worktree(&repo, &wt, &base_sha, None)
        .await
        .unwrap();

    let script = tmp.path().join("always_offline.sh");
    std::fs::write(
        &script,
        r#"#!/usr/bin/env sh
cat >/dev/null
echo '{"event":"network_error","message":"dns resolve failed"}'
exit 3
"#,
    )
    .unwrap();

    let db_url = format!("sqlite://{}", tmp.path().join("net-timeout.db").display());
    let store = Arc::new(SqliteStore::connect(&db_url).await.unwrap());
    store.migrate().await.unwrap();
    store
        .upsert_slot(&make_slot("slot-offline", &script))
        .await
        .unwrap();

    let task_id = "t-net-timeout";
    store
        .create_task(
            task_id,
            "offline suspend test",
            &base_sha,
            vec![],
            vec![],
            serde_json::json!({}),
            3,
        )
        .await
        .unwrap();
    let lease = store
        .acquire_or_takeover_lease(task_id, "coord", 120, false)
        .await
        .unwrap();

    let exec = FailoverExecutor::new(
        store.clone(),
        store.clone(),
        RouterSettings {
            offline_wait_secs: 0,
            ..RouterSettings::default()
        },
    );

    let ctx = WorkerContext {
        task_id: task_id.into(),
        spec_rev: 1,
        raw_user_prompt: "offline timeout".into(),
        subtask: SubtaskSpec {
            id: "slice-b".into(),
            kind: SubtaskKind::Implement,
            description: "b".into(),
            depends_on: vec![],
            hypothesis_id: None,
            race_group: None,
            needs_worktree: true,
            worker_override: None,
        },
        repo_path: repo,
        worktree_path: Some(wt),
        handoff: store.build_handoff_bundle(task_id).await.unwrap(),
        policy_text: String::new(),
        fact_bus: FactBus::new(8),
    };

    let err = exec
        .run_with_failover(
            &ctx,
            RoutingRequest::for_subtask(task_id, "slice-b", SubtaskKind::Implement),
            lease.epoch,
            tmp.path(),
            CancellationToken::new(),
        )
        .await
        .unwrap_err();
    assert!(matches!(err, KernelError::NetworkOffline(_)));

    let bundle = store.build_handoff_bundle(task_id).await.unwrap();
    assert_eq!(bundle.task.stage, TaskStage::WaitingNetwork);
    assert_eq!(bundle.open_suspensions.len(), 1);
    assert_eq!(
        bundle.open_suspensions[0].pause_reason,
        PauseReason::NetworkOffline
    );
    // Slot must remain Healthy and unpenalized
    assert_eq!(
        store.get_slot("slot-offline").await.unwrap().health_state,
        SlotHealth::Healthy
    );

    // Resume helper skips completed sibling slices and clears satisfied depends_on
    let initial = vec![
        SubtaskSpec {
            id: "slice-a".into(),
            kind: SubtaskKind::Implement,
            description: "done already".into(),
            depends_on: vec![],
            hypothesis_id: None,
            race_group: None,
            needs_worktree: true,
            worker_override: None,
        },
        SubtaskSpec {
            id: "slice-b".into(),
            kind: SubtaskKind::Implement,
            description: "still needed".into(),
            depends_on: vec!["slice-a".into()],
            hypothesis_id: None,
            race_group: None,
            needs_worktree: true,
            worker_override: None,
        },
    ];
    let done: HashSet<String> = ["slice-a".to_string()].into_iter().collect();
    let remaining = filter_incomplete_subtasks(initial, &done);
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].id, "slice-b");
    assert!(remaining[0].depends_on.is_empty());
}

#[tokio::test]
async fn model_and_effort_config_flows_through_adapter_and_telemetry() {
    let tmp = tempdir().unwrap();
    let repo = tmp.path().join("repo");
    let base_sha = init_git_repo(&repo).await;

    let script = tmp.path().join("echo_model.sh");
    std::fs::write(
        &script,
        r#"#!/usr/bin/env sh
set -eu
cat >/dev/null
printf '{"event":"model_resolved","requested_model":"%s","actual_model":"%s-resolved","reasoning_effort":"%s"}\n' \
  "${AGENT_KERNEL_MODEL:-none}" "${AGENT_KERNEL_MODEL:-default}" "${AGENT_KERNEL_REASONING_EFFORT:-none}"
echo '{"event":"usage","input_tokens":50,"output_tokens":20,"cached_tokens":10}'
echo '{"event":"done","summary":"model telemetry ok","candidate_sha":null,"claims":[]}'
"#,
    )
    .unwrap();

    let cfg = ProvidersConfig {
        router: RouterSettings::default(),
        slots: vec![SlotConfigEntry {
            id: "agy-model-slot".into(),
            vendor: "antigravity".into(),
            model_tier: ModelTier::Frontier,
            slot_class: "api_payg".into(),
            min_jitter_ms: 0,
            adapter_program: "sh".into(),
            adapter_args: vec![script.display().to_string()],
            profile_dir: None,
            model: Some("slot-fallback-model".into()),
            reasoning_effort: Some("low".into()),
            context_window_tokens: 200_000,
            capabilities: vec!["coding".into()],
            max_concurrency: 2,
            priority_reserve_pct: 20,
            soft_window_hours: 5,
            soft_window_max_tokens: 500_000,
        }],
        roles: HashMap::from([(
            "implement".into(),
            RoleRoutingPolicy {
                mode: "auto".into(),
                model: Some("gemini-4-neon-high".into()),
                reasoning_effort: Some("xhigh".into()),
                allow_subscription_slots: true,
                required_tier: Some(ModelTier::Frontier),
                ..Default::default()
            },
        )]),
    };

    let db_url = format!("sqlite://{}", tmp.path().join("model.db").display());
    let store = Arc::new(SqliteStore::connect(&db_url).await.unwrap());
    store.migrate().await.unwrap();
    for s in cfg.to_provider_slots().unwrap() {
        store.upsert_slot(&s).await.unwrap();
    }
    let task_id = "t-model-obs";
    store
        .create_task(
            task_id,
            "verify model telemetry",
            &base_sha,
            vec![],
            vec![],
            serde_json::json!({}),
            3,
        )
        .await
        .unwrap();
    let lease = store
        .acquire_or_takeover_lease(task_id, "coord", 120, false)
        .await
        .unwrap();

    let exec = Arc::new(
        FailoverExecutor::new(store.clone(), store.clone(), cfg.router.clone())
            .with_slot_models(cfg.slot_model_map()),
    );
    let worker = RoutedSwarmWorker::new(
        exec,
        store.clone(),
        cfg.roles.clone(),
        true,
        lease.epoch,
        tmp.path().to_path_buf(),
        HashMap::new(),
    );

    use agent_kernel::worker::AgentWorker;
    let out = worker
        .execute(
            WorkerContext {
                task_id: task_id.into(),
                spec_rev: 1,
                raw_user_prompt: "check model".into(),
                subtask: SubtaskSpec {
                    id: "impl".into(),
                    kind: SubtaskKind::Implement,
                    description: "test".into(),
                    depends_on: vec![],
                    hypothesis_id: None,
                    race_group: None,
                    needs_worktree: false,
                    worker_override: None,
                },
                repo_path: repo,
                worktree_path: None,
                handoff: store.build_handoff_bundle(task_id).await.unwrap(),
                policy_text: String::new(),
                fact_bus: FactBus::new(8),
            },
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(out.summary, "model telemetry ok");

    let tel_map = worker.telemetry_snapshot().await;
    let tel = tel_map.get("impl").unwrap();
    assert_eq!(
        tel.model_info.requested_model.as_deref(),
        Some("gemini-4-neon-high")
    );
    assert_eq!(
        tel.model_info.actual_model.as_deref(),
        Some("gemini-4-neon-high-resolved")
    );
    assert_eq!(tel.model_info.reasoning_effort.as_deref(), Some("xhigh"));

    let flight = SubtaskFlightStats {
        subtask_id: "impl".into(),
        kind: role_key_for_kind(SubtaskKind::Implement).into(),
        slot_id: tel.slot_id.clone(),
        vendor: tel.vendor.clone(),
        tokens: tel.tokens,
        cached_tokens: tel.cached_tokens,
        handoffs_used: tel.handoffs_used,
        requested_model: tel.model_info.requested_model.clone(),
        actual_model: tel.model_info.actual_model.clone(),
        reasoning_effort: tel.model_info.reasoning_effort.clone(),
    };
    let live = LiveSubtaskState {
        id: "impl".into(),
        kind: "implement".into(),
        status: "completed".into(),
        slot_id: Some(tel.slot_id.clone()),
        tokens: tel.tokens,
        model: tel.model_info.actual_model.clone(),
        reasoning_effort: tel.model_info.reasoning_effort.clone(),
    };
    assert_eq!(
        flight.actual_model.as_deref(),
        Some("gemini-4-neon-high-resolved")
    );
    assert_eq!(live.model.as_deref(), Some("gemini-4-neon-high-resolved"));
    assert_eq!(live.reasoning_effort.as_deref(), Some("xhigh"));
}
