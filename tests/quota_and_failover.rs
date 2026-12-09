use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use tempfile::NamedTempFile;
use tokio::process::Command;
use tokio_util::sync::CancellationToken;

use agent_kernel::domain::{
    EvidenceStatus, KernelError, ModelTier, PauseReason, TaskPriority, VerificationMode, WipKind,
};
use agent_kernel::fact_bus::FactBus;
use agent_kernel::git_workspace::GitWorkspaceManager;
use agent_kernel::quota::{ProviderSlot, QuotaLedger, SlotClass, SlotHealth};
use agent_kernel::router::{
    CapabilityRouter, FailoverExecutor, ProvidersConfig, RouterSettings, RoutingRequest,
};
use agent_kernel::store::sqlite::SqliteStore;
use agent_kernel::store::KernelStore;
use agent_kernel::verifier::{IndependentVerifier, OracleSpec};
use agent_kernel::worker::{
    AdapterOutcome, HeartbeatRenewHook, JsonlAdapterRunner, SubtaskKind, SubtaskSpec, WorkerContext,
};

#[allow(clippy::too_many_arguments)]
fn make_slot(
    id: &str,
    vendor: &str,
    tier: ModelTier,
    slot_class: SlotClass,
    ctx_tokens: u64,
    max_concurrency: u32,
    soft_max_tokens: u64,
    used_tokens: u64,
    adapter_program: &str,
    adapter_args: Vec<String>,
) -> ProviderSlot {
    ProviderSlot {
        slot_id: id.into(),
        vendor: vendor.into(),
        model_tier: tier,
        slot_class,
        adapter_program: adapter_program.into(),
        adapter_args,
        profile_dir: None,
        context_window_tokens: ctx_tokens,
        capabilities: vec!["coding".into(), "investigate".into(), "review".into()],
        max_concurrency,
        priority_reserve_pct: 20,
        soft_window_hours: 5,
        soft_window_max_tokens: soft_max_tokens,
        tokens_used_in_window: used_tokens,
        window_started_at: Utc::now(),
        health_state: SlotHealth::Healthy,
        last_used_task_id: None,
        updated_at: Utc::now(),
    }
}

async fn setup_store() -> (NamedTempFile, Arc<SqliteStore>) {
    let db_file = NamedTempFile::new().expect("temp db");
    let url = format!("sqlite://{}", db_file.path().display());
    let store = Arc::new(SqliteStore::connect(&url).await.expect("connect sqlite"));
    store.migrate().await.expect("migrate");
    (db_file, store)
}

async fn init_temp_git_repo() -> (tempfile::TempDir, PathBuf, String) {
    let temp = tempfile::tempdir().expect("tempdir");
    let repo = temp.path().join("repo");
    tokio::fs::create_dir_all(&repo).await.expect("mkdir repo");

    for args in [
        vec!["init", "-b", "main"],
        vec!["config", "user.name", "Kernel Test"],
        vec!["config", "user.email", "test@kernel.local"],
    ] {
        let out = Command::new("git")
            .args(&args)
            .current_dir(&repo)
            .output()
            .await
            .expect("git init");
        assert!(out.status.success());
    }

    tokio::fs::write(repo.join("export.txt"), "export=baseline\n")
        .await
        .expect("write export.txt");
    let base_sha = GitWorkspaceManager::commit_all(&repo, "init")
        .await
        .expect("commit init");
    (temp, repo, base_sha)
}

#[tokio::test]
async fn concurrent_reservation_prevents_overselling() {
    let (_db_file, store) = setup_store().await;
    let slot = make_slot(
        "api-slot-1",
        "openai",
        ModelTier::Frontier,
        SlotClass::ApiPayg,
        200_000,
        2,
        1_000_000,
        0,
        "true",
        vec![],
    );
    store.upsert_slot(&slot).await.expect("upsert");

    let mut handles = Vec::new();
    for i in 0..6 {
        let s = store.clone();
        handles.push(tokio::spawn(async move {
            s.reserve_slot(
                "api-slot-1",
                "task-race",
                &format!("sub-{i}"),
                1,
                TaskPriority::P1Standard,
                10_000,
                60,
            )
            .await
        }));
    }

    let mut ok_count = 0usize;
    let mut rejected_count = 0usize;
    for h in handles {
        match h.await.expect("join") {
            Ok(_) => ok_count += 1,
            Err(KernelError::QuotaExhausted(_)) => rejected_count += 1,
            Err(other) => panic!("unexpected error (must not SQLITE_BUSY): {other:?}"),
        }
    }

    assert_eq!(ok_count, 2, "max_concurrency=2 must strictly admit 2");
    assert_eq!(rejected_count, 4);
}

#[tokio::test]
async fn heartbeat_renews_reservation_preventing_premature_reap() {
    let (_db_file, store) = setup_store().await;
    let slot = make_slot(
        "hb-slot",
        "anthropic",
        ModelTier::Frontier,
        SlotClass::ApiPayg,
        200_000,
        1,
        1_000_000,
        0,
        "true",
        vec![],
    );
    store.upsert_slot(&slot).await.expect("upsert");

    let res = store
        .reserve_slot(
            "hb-slot",
            "task-hb",
            "sub-hb",
            1,
            TaskPriority::P1Standard,
            10_000,
            1,
        )
        .await
        .expect("initial reserve");

    struct TestRenewHook {
        ledger: Arc<SqliteStore>,
        res_id: String,
    }
    #[async_trait::async_trait]
    impl HeartbeatRenewHook for TestRenewHook {
        async fn on_heartbeat(&self) {
            let _ = self.ledger.renew_reservation(&self.res_id, 10).await;
        }
    }

    let hook = TestRenewHook {
        ledger: store.clone(),
        res_id: res.reservation_id.clone(),
    };
    tokio::time::sleep(Duration::from_millis(500)).await;
    hook.on_heartbeat().await;

    // Wait past the original 1s TTL: reservation MUST still hold concurrency because heartbeat renewed it!
    tokio::time::sleep(Duration::from_millis(700)).await;
    let steal = store
        .reserve_slot(
            "hb-slot",
            "task-hb",
            "sub-other",
            1,
            TaskPriority::P1Standard,
            10_000,
            10,
        )
        .await;
    assert!(
        matches!(steal, Err(KernelError::QuotaExhausted(_))),
        "renewed reservation must NOT be prematurely reaped"
    );

    store
        .settle_reservation(&res.reservation_id, 2_000, 500, true)
        .await
        .expect("settle");
    let after_settle = store
        .reserve_slot(
            "hb-slot",
            "task-hb",
            "sub-other",
            1,
            TaskPriority::P1Standard,
            10_000,
            10,
        )
        .await;
    assert!(after_settle.is_ok(), "after settle slot is free again");
}

#[tokio::test]
async fn low_water_priority_reserve_blocks_p1_allows_p0() {
    let (_db_file, store) = setup_store().await;
    // 100k max, 85k used -> 15% headroom left, below 20% priority_reserve_pct.
    let slot = make_slot(
        "low-water-slot",
        "openai",
        ModelTier::Frontier,
        SlotClass::ApiPayg,
        200_000,
        4,
        100_000,
        85_000,
        "true",
        vec![],
    );
    store.upsert_slot(&slot).await.expect("upsert");

    let p1 = store
        .reserve_slot(
            "low-water-slot",
            "t1",
            "sub-p1",
            1,
            TaskPriority::P1Standard,
            5_000,
            60,
        )
        .await;
    assert!(matches!(p1, Err(KernelError::QuotaExhausted(_))));

    let p0 = store
        .reserve_slot(
            "low-water-slot",
            "t1",
            "sub-p0",
            1,
            TaskPriority::P0Critical,
            5_000,
            60,
        )
        .await;
    assert!(
        p0.is_ok(),
        "P0Critical must be allowed to use reserved headroom"
    );
}

#[tokio::test]
async fn short_rpm_backoff_waits_in_place_without_counting_handoff() {
    let (temp, repo, base_sha) = init_temp_git_repo().await;
    let (_db_file, store) = setup_store().await;

    let marker = temp.path().join("rpm_once.flag");
    let script = format!(
        r#"if [ ! -f "{0}" ]; then
  touch "{0}"
  echo '{{"event":"rate_limited","kind":"rpm_burst","retry_after_secs":1,"message":"short rpm burst"}}'
  exit 2
fi
echo '{{"event":"usage","input_tokens":100,"output_tokens":50,"cached_tokens":80}}'
echo '{{"event":"done","summary":"recovered in place","candidate_sha":null,"claims":[]}}'
"#,
        marker.display()
    );

    let slot_a = make_slot(
        "gpt-sticky",
        "openai",
        ModelTier::Frontier,
        SlotClass::ApiPayg,
        200_000,
        2,
        1_000_000,
        0,
        "sh",
        vec!["-c".into(), script],
    );
    let slot_b = make_slot(
        "claude-backup",
        "anthropic",
        ModelTier::Frontier,
        SlotClass::ApiPayg,
        200_000,
        2,
        1_000_000,
        0,
        "sh",
        vec![
            "-c".into(),
            r#"echo '{"event":"done","summary":"should not run","candidate_sha":null,"claims":[]}'"#.into(),
        ],
    );
    store.upsert_slot(&slot_a).await.expect("upsert a");
    store.upsert_slot(&slot_b).await.expect("upsert b");

    let task_id = "task-short-rpm";
    store
        .create_task(
            task_id,
            "fix bug",
            &base_sha,
            vec![],
            vec![],
            serde_json::json!({}),
            5,
        )
        .await
        .expect("create_task");
    let lease = store
        .acquire_or_takeover_lease(task_id, "runner", 300, false)
        .await
        .expect("lease");
    let handoff = store.build_handoff_bundle(task_id).await.expect("handoff");

    let ctx = WorkerContext {
        task_id: task_id.into(),
        spec_rev: 1,
        raw_user_prompt: "fix bug".into(),
        subtask: SubtaskSpec {
            id: "sub-rpm".into(),
            kind: SubtaskKind::Implement,
            description: "impl".into(),
            depends_on: vec![],
            hypothesis_id: None,
            race_group: None,
            needs_worktree: false,
            worker_override: None,
        },
        repo_path: repo,
        worktree_path: None,
        handoff,
        policy_text: "policy".into(),
        fact_bus: FactBus::new(16),
    };

    let mut req = RoutingRequest::for_subtask(task_id, "sub-rpm", SubtaskKind::Implement);
    req.pin_slot_or_vendor = Some("gpt-sticky".into());

    let exec = FailoverExecutor::new(
        store.clone(),
        store.clone(),
        RouterSettings {
            max_handoffs: 2,
            short_backoff_threshold_secs: 20,
            stall_timeout_secs: 180,
            ..Default::default()
        },
    );

    let report = exec
        .run_with_failover(
            &ctx,
            req,
            lease.epoch,
            &temp.path().join("logs"),
            CancellationToken::new(),
        )
        .await
        .expect("short rpm backoff succeeds on same slot");

    assert_eq!(report.final_slot_id, "gpt-sticky");
    assert_eq!(
        report.handoffs_used, 0,
        "short in-place backoff MUST NOT increment handoffs_used"
    );
    assert_eq!(report.total_cached_tokens, 80);
}

#[tokio::test]
async fn cascade_drain_circuit_breaker_stops_at_max_handoffs() {
    let (temp, repo, base_sha) = init_temp_git_repo().await;
    let (_db_file, store) = setup_store().await;

    let fail_script = r#"echo '{"event":"usage","input_tokens":500,"output_tokens":100,"cached_tokens":0}'
echo '{"event":"rate_limited","kind":"window_exhausted","retry_after_secs":600,"message":"5h window full"}'
exit 2"#;

    for (id, vendor) in [
        ("slot-1", "openai"),
        ("slot-2", "anthropic"),
        ("slot-3", "google"),
        ("slot-4", "antigravity"),
    ] {
        let s = make_slot(
            id,
            vendor,
            ModelTier::Frontier,
            SlotClass::ApiPayg,
            200_000,
            2,
            1_000_000,
            0,
            "sh",
            vec!["-c".into(), fail_script.into()],
        );
        store.upsert_slot(&s).await.expect("upsert");
    }

    let task_id = "task-cascade";
    store
        .create_task(
            task_id,
            "hard task",
            &base_sha,
            vec![],
            vec![],
            serde_json::json!({}),
            5,
        )
        .await
        .expect("create_task");
    let lease = store
        .acquire_or_takeover_lease(task_id, "runner", 300, false)
        .await
        .expect("lease");
    let handoff = store.build_handoff_bundle(task_id).await.expect("handoff");

    let ctx = WorkerContext {
        task_id: task_id.into(),
        spec_rev: 1,
        raw_user_prompt: "hard task".into(),
        subtask: SubtaskSpec {
            id: "sub-drain".into(),
            kind: SubtaskKind::Implement,
            description: "impl".into(),
            depends_on: vec![],
            hypothesis_id: None,
            race_group: None,
            needs_worktree: false,
            worker_override: None,
        },
        repo_path: repo,
        worktree_path: None,
        handoff,
        policy_text: "policy".into(),
        fact_bus: FactBus::new(16),
    };

    let req = RoutingRequest::for_subtask(task_id, "sub-drain", SubtaskKind::Implement);
    let exec = FailoverExecutor::new(
        store.clone(),
        store.clone(),
        RouterSettings {
            max_handoffs: 2,
            ..Default::default()
        },
    );

    let err = exec
        .run_with_failover(
            &ctx,
            req,
            lease.epoch,
            &temp.path().join("logs"),
            CancellationToken::new(),
        )
        .await
        .expect_err("must stop at max_handoffs=2");
    assert!(matches!(
        err,
        KernelError::HandoffLimitReached { max_handoffs: 2 }
    ));

    // Only 3 slots (initial + 2 handoffs) could possibly be touched; at least 1 of the 4 slots has 0 tokens & Healthy!
    let snaps = store.list_slot_snapshots().await.expect("snapshots");
    let untouched_count = snaps
        .iter()
        .filter(|s| s.slot.tokens_used_in_window == 0 && s.effective_health == SlotHealth::Healthy)
        .count();
    assert_eq!(
        untouched_count, 1,
        "4th slot must remain completely untouched with 0 tokens spent"
    );

    let bundle = store.build_handoff_bundle(task_id).await.expect("bundle");
    assert!(
        bundle
            .open_suspensions
            .iter()
            .any(|s| s.pause_reason == PauseReason::QuotaHandoffLimitReached),
        "must record SuspensionRecord(QuotaHandoffLimitReached)"
    );
}

#[tokio::test]
async fn hard_filter_blocks_context_truncation_and_tier_downgrade() {
    let (_db_file, store) = setup_store().await;

    let small_fast = make_slot(
        "small-fast",
        "xai",
        ModelTier::Fast,
        SlotClass::ApiPayg,
        64_000,
        4,
        1_000_000,
        0,
        "true",
        vec![],
    );
    let big_openai = make_slot(
        "big-openai",
        "openai",
        ModelTier::Frontier,
        SlotClass::ApiPayg,
        200_000,
        4,
        1_000_000,
        0,
        "true",
        vec![],
    );
    let big_claude = make_slot(
        "big-claude",
        "anthropic",
        ModelTier::Frontier,
        SlotClass::ApiPayg,
        200_000,
        4,
        1_000_000,
        0,
        "true",
        vec![],
    );
    store.upsert_slot(&small_fast).await.expect("upsert");
    store.upsert_slot(&big_openai).await.expect("upsert");
    store.upsert_slot(&big_claude).await.expect("upsert");

    let snaps = store.list_slot_snapshots().await.expect("snaps");

    // 1. 180k context requirement rejects 64k slot; Implement refuses Fast downgrade.
    let mut req_huge = RoutingRequest::for_subtask("t1", "s1", SubtaskKind::Implement);
    req_huge.min_context_tokens = 180_000;
    req_huge.excluded_slots = vec!["big-openai".into(), "big-claude".into()];
    let err = CapabilityRouter::select_slot(&snaps, &req_huge);
    assert!(
        matches!(err, Err(KernelError::NoEligibleSlot(_))),
        "must not silently truncate 180k context or downgrade Frontier Implement to Fast"
    );

    // 2. Heterogeneous review avoids implementer's vendor.
    let mut req_review = RoutingRequest::for_subtask("t1", "s2", SubtaskKind::AmbiguityHunter);
    req_review.avoid_vendor = Some("openai".into());
    let chosen = CapabilityRouter::select_slot(&snaps, &req_review).expect("pick claude");
    assert_eq!(chosen.snapshot.slot.vendor, "anthropic");

    // 3. Also verify ProvidersConfig TOML parsing from providers.example.toml.
    let cfg = ProvidersConfig::from_file(
        &PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("providers.example.toml"),
    )
    .expect("parse providers.example.toml");
    assert_eq!(cfg.router.max_handoffs, 2);
    assert!(cfg.router.stall_timeout_secs >= 180);
    assert_eq!(cfg.slots.len(), 3);
    assert!(cfg.roles.contains_key("semantic_review"));
}

#[tokio::test]
async fn toxic_wip_killpg_cleans_process_tree_index_lock_isolated_ref_and_resets() {
    let (temp, repo, base_sha) = init_temp_git_repo().await;
    let (_db_file, store) = setup_store().await;

    let wt_root = temp.path().join("worktrees");
    let wt_path = wt_root.join("task-toxic-impl");
    GitWorkspaceManager::create_worktree(&repo, &wt_path, &base_sha, Some("kernel/toxic-sub"))
        .await
        .expect("create worktree");

    let pid_file = temp.path().join("grandchild.pid");

    // Slot A spawns a lingering `sleep 60` grandchild, leaves `.git/index.lock`, writes toxic code, then stalls!
    let toxic_script = format!(
        r#"sleep 60 >/dev/null 2>&1 &
echo $! > "{0}"
GIT_DIR="$(git rev-parse --git-dir)"
touch "$GIT_DIR/index.lock"
echo "TOXIC_BROKEN_CODE" > export.txt
sleep 30
"#,
        pid_file.display()
    );

    // Slot B receives the dual (base_sha, wip_sha) WipSnapshot in stdin JSON, resets toxic WIP back to base_sha, and writes clean fix!
    let clean_script = r#"INPUT="$(cat)"
BASE_SHA="$(python3 -c 'import sys,json; d=json.loads(sys.stdin.read()); w=d["wip_snapshot"]; assert w["wip_kind"]=="dirty_wip"; print(w["base_sha"])' <<< "$INPUT")"
git reset --hard "$BASE_SHA" >/dev/null 2>&1
git clean -fd >/dev/null 2>&1
echo "export=all_filtered_clean" > export.txt
git add -A >/dev/null 2>&1
git commit -m "slot-b: clean fix after resetting toxic WIP" >/dev/null 2>&1
SHA="$(git rev-parse HEAD)"
echo '{"event":"usage","input_tokens":200,"output_tokens":100,"cached_tokens":0}'
printf '{"event":"done","summary":"reset toxic WIP and committed clean fix","candidate_sha":"%s","claims":[]}\n' "$SHA"
"#;

    let slot_a = make_slot(
        "slot-a-toxic",
        "openai",
        ModelTier::Frontier,
        SlotClass::ApiPayg,
        200_000,
        2,
        1_000_000,
        0,
        "sh",
        vec!["-c".into(), toxic_script],
    );
    let slot_b = make_slot(
        "slot-b-clean",
        "anthropic",
        ModelTier::Frontier,
        SlotClass::ApiPayg,
        200_000,
        2,
        1_000_000,
        0,
        "sh",
        vec!["-c".into(), clean_script.into()],
    );
    store.upsert_slot(&slot_a).await.expect("upsert a");
    store.upsert_slot(&slot_b).await.expect("upsert b");

    let task_id = "task-toxic";
    store
        .create_task(
            task_id,
            "Export all filtered rows cleanly",
            &base_sha,
            vec!["export.txt".into()],
            vec![],
            serde_json::json!({}),
            5,
        )
        .await
        .expect("create_task");
    let lease = store
        .acquire_or_takeover_lease(task_id, "runner", 300, false)
        .await
        .expect("lease");
    let handoff = store.build_handoff_bundle(task_id).await.expect("handoff");

    let ctx = WorkerContext {
        task_id: task_id.into(),
        spec_rev: 1,
        raw_user_prompt: "Export all filtered rows cleanly".into(),
        subtask: SubtaskSpec {
            id: "impl-export".into(),
            kind: SubtaskKind::Implement,
            description: "impl".into(),
            depends_on: vec![],
            hypothesis_id: None,
            race_group: None,
            needs_worktree: true,
            worker_override: None,
        },
        repo_path: repo.clone(),
        worktree_path: Some(wt_path.clone()),
        handoff,
        policy_text: "policy".into(),
        fact_bus: FactBus::new(16),
    };

    let mut req = RoutingRequest::for_subtask(task_id, "impl-export", SubtaskKind::Implement);
    req.pin_slot_or_vendor = Some("slot-a-toxic".into());

    let exec = FailoverExecutor::new(
        store.clone(),
        store.clone(),
        RouterSettings {
            max_handoffs: 2,
            stall_timeout_secs: 1,
            ..Default::default()
        },
    );

    let report = exec
        .run_with_failover(
            &ctx,
            req,
            lease.epoch,
            &temp.path().join("logs"),
            CancellationToken::new(),
        )
        .await
        .expect("slot-b takes over and succeeds cleanly");

    assert_eq!(report.final_slot_id, "slot-b-clean");
    assert_eq!(report.handoffs_used, 1);
    assert_eq!(report.wip_snapshots.len(), 1);
    assert_eq!(report.wip_snapshots[0].wip_kind, WipKind::DirtyWip);
    assert!(report.wip_snapshots[0]
        .wip_ref
        .starts_with("refs/agent-kernel/wip/"));

    // 1. Verify grandchild `sleep 60` process was killed (`ESRCH`).
    #[cfg(unix)]
    {
        let pid_str = tokio::fs::read_to_string(&pid_file)
            .await
            .expect("grandchild pid");
        let gpid: i32 = pid_str.trim().parse().expect("parse pid");
        let alive_rc = unsafe { libc::kill(gpid, 0) };
        assert_eq!(alive_rc, -1, "grandchild process must be dead");
        assert_eq!(
            std::io::Error::last_os_error().raw_os_error(),
            Some(libc::ESRCH)
        );
    }

    // 2. Verify isolated WIP ref exists in git and kept toxic diff isolated.
    let wip_ref_check = Command::new("git")
        .args(["rev-parse", "--verify", &report.wip_snapshots[0].wip_ref])
        .current_dir(&repo)
        .output()
        .await
        .expect("rev-parse wip_ref");
    assert!(wip_ref_check.status.success());

    // 3. Verify Slot B's final candidate passes IndependentVerifier on combined tree.
    let cand_sha = report
        .output
        .candidate_sha
        .clone()
        .expect("slot-b candidate_sha");
    let combined = GitWorkspaceManager::combine_candidates_onto_base(
        &repo,
        &wt_root.join("combine"),
        &base_sha,
        &[cand_sha],
    )
    .await
    .expect("combine");

    let verifier = IndependentVerifier::new(store.clone());
    let oracle = OracleSpec {
        oracle_id: "clean-export-check".into(),
        oracle_hash: "v1".into(),
        command: vec![
            "sh".into(),
            "-c".into(),
            "grep -q all_filtered_clean export.txt && ! grep -q TOXIC_BROKEN_CODE export.txt"
                .into(),
        ],
        is_release_gate: true,
        hermetic: true,
        mode: VerificationMode::NewCapabilityContract,
        observed_target: "combined_worktree".into(),
        preconditions: "clean".into(),
        skip_unverified_reason: None,
    };
    let evs = verifier
        .verify_combined_tree(
            task_id,
            1,
            &combined.combined_sha,
            &base_sha,
            "env-1",
            &combined.combined_worktree_path,
            &[oracle],
        )
        .await
        .expect("verify");
    assert_eq!(evs[0].status, EvidenceStatus::Pass);

    let audits = store
        .list_handoff_audits(task_id, "impl-export")
        .await
        .expect("audits");
    assert_eq!(audits.len(), 1);
    assert_eq!(audits[0].wip_kind, WipKind::DirtyWip);
    assert!(!audits[0].distilled_summary.as_ref().unwrap().verified);
}

#[tokio::test]
async fn watchdog_does_not_false_kill_when_heartbeat_keeps_arriving() {
    let (temp, repo, base_sha) = init_temp_git_repo().await;
    let (_db_file, store) = setup_store().await;

    let task_id = "task-wd";
    store
        .create_task(
            task_id,
            "long cargo test",
            &base_sha,
            vec![],
            vec![],
            serde_json::json!({}),
            3,
        )
        .await
        .expect("create_task");
    let handoff = store.build_handoff_bundle(task_id).await.expect("handoff");

    let ctx = WorkerContext {
        task_id: task_id.into(),
        spec_rev: 1,
        raw_user_prompt: "long cargo test".into(),
        subtask: SubtaskSpec {
            id: "sub-wd".into(),
            kind: SubtaskKind::Implement,
            description: "long test".into(),
            depends_on: vec![],
            hypothesis_id: None,
            race_group: None,
            needs_worktree: false,
            worker_override: None,
        },
        repo_path: repo,
        worktree_path: None,
        handoff,
        policy_text: "policy".into(),
        fact_bus: FactBus::new(8),
    };

    // Script sleeps 400ms total while emitting heartbeats every 80ms; Watchdog is 200ms.
    let hb_script = r#"i=0
while [ "$i" -lt 5 ]; do
  sleep 0.08
  echo '{"event":"heartbeat"}'
  i=$((i + 1))
done
echo '{"event":"done","summary":"finished slow reasoning","candidate_sha":null,"claims":[]}'
"#;

    let runner = JsonlAdapterRunner::new(
        "sh",
        vec!["-c".into(), hb_script.into()],
        vec![],
        Duration::from_millis(200),
    );
    let res = runner
        .run(
            &ctx,
            None,
            temp.path().join("wd.jsonl"),
            CancellationToken::new(),
            None,
        )
        .await
        .expect("runner");

    assert!(
        matches!(res.outcome, AdapterOutcome::Completed { .. }),
        "heartbeat must reset Watchdog and prevent false kill, got: {:?}",
        res.outcome
    );
}
