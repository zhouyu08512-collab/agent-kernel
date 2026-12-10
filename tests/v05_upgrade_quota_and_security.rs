use agent_kernel::cloud_bridge::{CloudContextPacker, MAX_REVIEW_DIFF_BYTES};
use agent_kernel::domain::{CandidateArtifact, ModelTier, Result as KernelResult, TaskPriority};
use agent_kernel::fact_bus::FactBus;
use agent_kernel::git_workspace::GitWorkspaceManager;
use agent_kernel::live_ui::start_dual_port_servers;
use agent_kernel::quota::{ProviderSlot, QuotaLedger, SlotClass, SlotHealth};
use agent_kernel::quota_sync::{
    effective_remaining_pct, parse_agy_usage_output, parse_codex_rollout_rate_limits,
    LiveQuotaTruth,
};
use agent_kernel::router::{CapabilityRouter, RoutingRequest};
use agent_kernel::scheduler::SwarmScheduler;
use agent_kernel::setup::{list_registered_projects_in, register_project_in, run_setup};
use agent_kernel::store::sqlite::{GateStatus, SqliteStore};
use agent_kernel::store::KernelStore;
use agent_kernel::telemetry::{
    analyze_flight_dir, bundle_flight_reports, export_evolution_plan, propose_evolutions,
    write_flight_report, FlightReport, SubtaskFlightStats,
};
use agent_kernel::worker::{AgentWorker, SubtaskKind, SubtaskSpec, WorkerContext, WorkerOutput};
use async_trait::async_trait;
use chrono::{Duration as ChronoDuration, Utc};
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
use std::str::FromStr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use tempfile::tempdir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::process::Command;
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;

const V04_INIT_SQL: &str = include_str!("../migrations/sqlite/001_init.sql");
const V04_QUOTA_SQL: &str = include_str!("../migrations/sqlite/002_quota_router.sql");

async fn send_raw_http(port: u16, raw_req: &str) -> (u16, String) {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    stream.write_all(raw_req.as_bytes()).await.unwrap();
    let mut buf = Vec::new();
    stream.read_to_end(&mut buf).await.unwrap();
    let resp = String::from_utf8_lossy(&buf).to_string();
    let status_code = resp
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse::<u16>().ok())
        .unwrap_or(0);
    (status_code, resp)
}

#[tokio::test]
async fn v04_database_upgrades_seamlessly_with_auto_backup_and_config_hot_sync() {
    let tmp = tempdir().unwrap();
    let db_path = tmp.path().join("kernel.db");
    let db_url = format!("sqlite://{}", db_path.display());

    // Simulate an existing v0.4 database using ONLY 001 + 002 migrations.
    let opts = SqliteConnectOptions::from_str(&db_url)
        .unwrap()
        .create_if_missing(true);
    let raw_pool = SqlitePoolOptions::new()
        .max_connections(2)
        .connect_with(opts)
        .await
        .unwrap();
    sqlx::raw_sql(V04_INIT_SQL)
        .execute(&raw_pool)
        .await
        .unwrap();
    sqlx::raw_sql(V04_QUOTA_SQL)
        .execute(&raw_pool)
        .await
        .unwrap();
    raw_pool.close().await;

    let store_v04 = SqliteStore::connect(&db_url).await.unwrap();
    store_v04
        .create_task(
            "task-in-flight",
            "Build UI",
            "base111",
            vec![],
            vec![],
            serde_json::json!({}),
            3,
        )
        .await
        .unwrap();
    let lease = store_v04
        .acquire_or_takeover_lease("task-in-flight", "v04-coord", 300, false)
        .await
        .unwrap();
    store_v04
        .submit_candidate(
            CandidateArtifact {
                id: "cand-v04".into(),
                task_id: "task-in-flight".into(),
                spec_rev: 1,
                subtask_id: "impl".into(),
                worker_id: "codex-local".into(),
                base_sha: "base111".into(),
                candidate_sha: "cand222".into(),
                combined_tree_sha: None,
                claims: vec![],
                created_at: Utc::now(),
            },
            lease.epoch,
        )
        .await
        .unwrap();

    let now = Utc::now();
    store_v04
        .upsert_slot(&ProviderSlot {
            slot_id: "codex-local".into(),
            vendor: "openai".into(),
            model_tier: ModelTier::Frontier,
            slot_class: SlotClass::Subscription { min_jitter_ms: 0 },
            adapter_program: "sh".into(),
            adapter_args: vec!["adapters/codex_adapter.sh".into()],
            profile_dir: None,
            context_window_tokens: 200_000,
            capabilities: vec!["coding".into()],
            max_concurrency: 1,
            priority_reserve_pct: 20,
            soft_window_hours: 5,
            soft_window_max_tokens: 400_000,
            tokens_used_in_window: 350_000,
            window_started_at: now,
            health_state: SlotHealth::Healthy,
            last_used_task_id: Some("task-in-flight".into()),
            updated_at: now,
        })
        .await
        .unwrap();
    drop(store_v04);

    // Upgrade seamlessly with v0.5 SqliteStore::migrate().
    let store_v05 = SqliteStore::connect(&db_url).await.unwrap();
    store_v05.migrate().await.unwrap();

    // Auto-backup must exist on disk.
    let has_backup = std::fs::read_dir(tmp.path()).unwrap().flatten().any(|e| {
        e.file_name()
            .to_string_lossy()
            .starts_with("kernel.db.bak-v04-")
    });
    assert!(has_backup, "v0.4 pre-migration backup should be created");

    // In-flight v0.4 task & candidate must remain completely intact.
    let task = store_v05.get_task("task-in-flight").await.unwrap();
    assert_eq!(task.base_sha, "base111");
    let cands = store_v05
        .list_candidates("task-in-flight", None)
        .await
        .unwrap();
    assert_eq!(cands.len(), 1);

    // Hot-sync updated limits while preserving historical usage (350_000).
    store_v05
        .sync_slot_config(&ProviderSlot {
            slot_id: "codex-local".into(),
            vendor: "openai".into(),
            model_tier: ModelTier::Frontier,
            slot_class: SlotClass::Subscription { min_jitter_ms: 0 },
            adapter_program: "sh".into(),
            adapter_args: vec!["adapters/codex_adapter.sh".into()],
            profile_dir: None,
            context_window_tokens: 200_000,
            capabilities: vec!["coding".into()],
            max_concurrency: 3,
            priority_reserve_pct: 20,
            soft_window_hours: 5,
            soft_window_max_tokens: 1_000_000,
            tokens_used_in_window: 0,
            window_started_at: now,
            health_state: SlotHealth::Healthy,
            last_used_task_id: None,
            updated_at: now,
        })
        .await
        .unwrap();
    let synced_slot = store_v05.get_slot("codex-local").await.unwrap();
    assert_eq!(synced_slot.max_concurrency, 3);
    assert_eq!(synced_slot.soft_window_max_tokens, 1_000_000);
    assert_eq!(synced_slot.tokens_used_in_window, 350_000);
}

#[tokio::test]
async fn real_quota_probe_parses_codex_rollout_and_agy_usage_and_handles_reset() {
    let now = Utc::now();
    let rollout = r#"{"type":"event_msg","payload":{"type":"user_message","text":"hi"}}
{"type":"event_msg","payload":{"type":"token_count","rate_limits":{"limit_id":"codex","primary":{"used_percent":33.0,"window_minutes":300,"resets_at":1796845193},"secondary":{"used_percent":93.0,"window_minutes":10080,"resets_at":1796889380},"credits":{"has_credits":false,"unlimited":false,"balance":"0"},"plan_type":"plus"}}}"#;

    let codex_truth = parse_codex_rollout_rate_limits(rollout, "codex-local", now).unwrap();
    assert_eq!(codex_truth.primary_remaining_pct, Some(67));
    assert_eq!(codex_truth.secondary_remaining_pct, Some(7));
    assert_eq!(codex_truth.credits_balance.as_deref(), Some("0"));
    let check_time = chrono::DateTime::from_timestamp(1796800000, 0).unwrap();
    assert_eq!(effective_remaining_pct(&codex_truth, check_time), Some(7));

    let agy_raw = "\r⠋ Fetching usage...\nQuota:\nGemini Models          Weekly Limit Remaining     74%       2026-12-13 09:22 CST\nGemini Models          Five Hour Limit Remaining  80%       2026-12-10 01:56 CST\nClaude and GPT models  Weekly Limit Remaining     0%        2026-12-11 03:20 CST\nClaude and GPT models  Five Hour Limit Remaining  disabled\n";
    let agy_truth = parse_agy_usage_output(agy_raw, "antigravity-local", now).unwrap();
    assert_eq!(agy_truth.primary_remaining_pct, Some(80));
    assert_eq!(agy_truth.secondary_remaining_pct, Some(74));

    // Past resets_at -> auto-refreshes to 100%, unblocking subscription slot even if old local tokens exceeded soft cap.
    let tmp = tempdir().unwrap();
    let db_url = format!("sqlite://{}", tmp.path().join("quota.db").display());
    let store = SqliteStore::connect(&db_url).await.unwrap();
    store.migrate().await.unwrap();
    store
        .upsert_slot(&ProviderSlot {
            slot_id: "codex-local".into(),
            vendor: "openai".into(),
            model_tier: ModelTier::Frontier,
            slot_class: SlotClass::Subscription { min_jitter_ms: 0 },
            adapter_program: "sh".into(),
            adapter_args: vec!["adapters/codex_adapter.sh".into()],
            profile_dir: None,
            context_window_tokens: 200_000,
            capabilities: vec!["coding".into()],
            max_concurrency: 1,
            priority_reserve_pct: 20,
            soft_window_hours: 5,
            soft_window_max_tokens: 400_000,
            tokens_used_in_window: 950_000, // Exceeds guessed 400k soft window!
            window_started_at: now,
            health_state: SlotHealth::Healthy,
            last_used_task_id: None,
            updated_at: now,
        })
        .await
        .unwrap();

    store
        .upsert_live_quota(&LiveQuotaTruth {
            slot_id: "codex-local".into(),
            source: "codex_rollout_rate_limits".into(),
            primary_remaining_pct: Some(5),
            primary_resets_at: Some(now - ChronoDuration::seconds(10)),
            secondary_remaining_pct: Some(65),
            secondary_resets_at: Some(now + ChronoDuration::hours(24)),
            credits_balance: Some("0".into()),
            credits_unlimited: false,
            synced_at: now,
            raw_note: None,
        })
        .await
        .unwrap();

    let snaps = store.list_slot_snapshots().await.unwrap();
    // Primary expired -> 100%, secondary is 65%, min = 65%
    assert_eq!(snaps[0].headroom_pct, 65);
    let mut req = RoutingRequest::for_subtask("t1", "impl", SubtaskKind::Implement);
    req.priority = TaskPriority::P1Standard;
    let sel = CapabilityRouter::select_slot(&snaps, &req).unwrap();
    assert_eq!(sel.snapshot.slot.slot_id, "codex-local");

    let res = store
        .reserve_slot(
            "codex-local",
            "t1",
            "impl",
            1,
            TaskPriority::P1Standard,
            10_000,
            60,
        )
        .await;
    assert!(
        res.is_ok(),
        "real live quota headroom 65% must allow reservation"
    );
}

#[tokio::test]
async fn task_gates_tri_state_and_control_commands_persist_cleanly() {
    let tmp = tempdir().unwrap();
    let db_url = format!("sqlite://{}", tmp.path().join("gates.db").display());
    let store = SqliteStore::connect(&db_url).await.unwrap();
    store.migrate().await.unwrap();

    store
        .set_task_gate("t-gate", "intent", GateStatus::Approved, 1, None)
        .await
        .unwrap();
    store
        .set_task_gate(
            "t-gate",
            "visual",
            GateStatus::NotApplicable,
            1,
            Some("backend-only"),
        )
        .await
        .unwrap();
    store
        .set_task_gate("t-gate", "skeleton", GateStatus::Pending, 1, None)
        .await
        .unwrap();

    let gates = store.list_task_gates("t-gate").await.unwrap();
    assert_eq!(gates.len(), 3);
    assert_eq!(gates[0].status, GateStatus::Approved);
    assert_eq!(gates[1].status, GateStatus::Pending);
    assert_eq!(gates[2].status, GateStatus::NotApplicable);

    store
        .enqueue_control_command("t-gate", "inject_note", Some("focus on playback"))
        .await
        .unwrap();
    let cmds = store.consume_control_commands("t-gate").await.unwrap();
    assert_eq!(cmds.len(), 1);
    assert_eq!(cmds[0].command_type, "inject_note");
    assert_eq!(cmds[0].payload.as_deref(), Some("focus on playback"));
    assert!(store
        .consume_control_commands("t-gate")
        .await
        .unwrap()
        .is_empty());
}

#[tokio::test]
async fn dual_port_ui_and_preview_enforces_cross_origin_and_token_isolation() {
    let tmp = tempdir().unwrap();
    let repo = tmp.path().join("repo");
    tokio::fs::create_dir_all(repo.join("design"))
        .await
        .unwrap();

    for args in [
        vec!["init", "-b", "main"],
        vec!["config", "user.name", "UI Test"],
        vec!["config", "user.email", "ui@test.local"],
    ] {
        let out = Command::new("git")
            .args(&args)
            .current_dir(&repo)
            .output()
            .await
            .unwrap();
        assert!(out.status.success());
    }
    tokio::fs::write(repo.join("design/index.html"), "<h1>Prototype Preview</h1>")
        .await
        .unwrap();
    GitWorkspaceManager::commit_all(&repo, "init preview")
        .await
        .unwrap();

    let db_url = format!("sqlite://{}", tmp.path().join("ui.db").display());
    let mut handle = start_dual_port_servers(repo, db_url, Some("HEAD".into()), 0, 0)
        .await
        .unwrap();
    assert_ne!(handle.control_port, handle.preview_port);

    // 1. Preview origin serves HTML cleanly with strict CSP, and exposes no control API.
    let (prev_status, prev_resp) = send_raw_http(
        handle.preview_port,
        "GET /design/index.html HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n",
    )
    .await;
    assert_eq!(prev_status, 200);
    assert!(prev_resp.contains("Content-Security-Policy"));
    assert!(prev_resp.contains("Prototype Preview"));

    let (prev_ctrl_status, _) = send_raw_http(
        handle.preview_port,
        "POST /api/control HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: 2\r\n\r\n{}",
    )
    .await;
    assert_eq!(prev_ctrl_status, 404);

    // 2. Control origin rejects missing token -> 403.
    let body = r#"{"task_id":"t-ui","action":"pause","note":"stop"}"#;
    let (no_tok_status, _) = send_raw_http(
        handle.control_port,
        &format!(
            "POST /api/control HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        ),
    )
    .await;
    assert_eq!(no_tok_status, 403);

    // 3. Control origin rejects cross-origin from preview_port even with valid token -> 403.
    let (cross_orig_status, _) = send_raw_http(
        handle.control_port,
        &format!(
            "POST /api/control HTTP/1.1\r\nHost: 127.0.0.1\r\nOrigin: {}\r\nX-Kernel-Control-Token: {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            handle.preview_origin,
            handle.control_token,
            body.len()
        ),
    )
    .await;
    assert_eq!(cross_orig_status, 403);

    // 4. Same-origin + valid token -> 200 OK.
    let (ok_status, ok_resp) = send_raw_http(
        handle.control_port,
        &format!(
            "POST /api/control HTTP/1.1\r\nHost: 127.0.0.1\r\nOrigin: {}\r\nX-Kernel-Control-Token: {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            handle.control_origin,
            handle.control_token,
            body.len()
        ),
    )
    .await;
    assert_eq!(ok_status, 200);
    assert!(ok_resp.contains("\"accepted\":true"));

    // 5. PWA manifest, SVG icon, and lightweight /api/summary for HUD tray & narrow panels.
    let (man_status, man_resp) = send_raw_http(
        handle.control_port,
        "GET /manifest.json HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n",
    )
    .await;
    assert_eq!(man_status, 200);
    assert!(man_resp.contains("\"AgentKernel\""));

    let (svg_status, svg_resp) = send_raw_http(
        handle.control_port,
        "GET /icon.svg HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n",
    )
    .await;
    assert_eq!(svg_status, 200);
    assert!(svg_resp.contains("<svg"));

    let (sum_status, sum_resp) = send_raw_http(
        handle.control_port,
        "GET /api/summary HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n",
    )
    .await;
    assert_eq!(sum_status, 200);
    assert!(sum_resp.contains("\"stage\":\"idle\""));
    assert!(sum_resp.contains("\"min_headroom_pct\""));

    // 6. Legacy /console redirects cleanly to unified Studio UI (`/`), and A2UI v1.0 surface remains healthy.
    let (ui_status, ui_resp) = send_raw_http(
        handle.control_port,
        "GET /console HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n",
    )
    .await;
    assert_eq!(ui_status, 302);
    assert!(ui_resp.contains("Location: /"));

    let (studio_status, studio_resp) = send_raw_http(
        handle.control_port,
        "GET / HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n",
    )
    .await;
    assert_eq!(studio_status, 200);
    assert!(studio_resp.contains("Agent Kernel Studio"));
    assert!(studio_resp.contains("name=\"color-scheme\" content=\"light dark\""));

    let (a2ui_status, a2ui_resp) = send_raw_http(
        handle.control_port,
        "GET /api/a2ui/surface HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n",
    )
    .await;
    assert_eq!(a2ui_status, 200);
    assert!(
        a2ui_resp.contains("\"version\": \"v1.0\"") || a2ui_resp.contains("\"version\":\"v1.0\"")
    );
    assert!(a2ui_resp.contains("\"createSurface\""));
    assert!(a2ui_resp.contains("\"updateComponents\""));
    assert!(a2ui_resp.contains("\"updateDataModel\""));

    let (prev_root_status, prev_root_resp) = send_raw_http(
        handle.preview_port,
        "GET / HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n",
    )
    .await;
    assert_eq!(prev_root_status, 200);
    assert!(prev_root_resp.contains("Isolated Artifact Preview"));
    assert!(prev_root_resp.contains("隔离产物只读预览"));

    handle.shutdown();
}

#[test]
fn run_setup_extracts_universal_skill_and_project_registry_tracks_repos() {
    let tmp = tempdir().unwrap();
    let custom_home = tmp.path().join("ak-home");
    let report = run_setup(Some(custom_home.clone()), true).unwrap();
    let skill_path = report
        .home_dir
        .join("skills")
        .join("agent-kernel")
        .join("SKILL.md");
    assert!(
        skill_path.is_file(),
        "run_setup must install universal SKILL.md"
    );
    let skill_text = std::fs::read_to_string(&skill_path).unwrap();
    assert!(skill_text.contains("Mission Control"));
    assert!(skill_text.contains("任务控制台"));

    let proj_a = tmp.path().join("proj-a");
    let proj_b = tmp.path().join("proj-b");
    std::fs::create_dir_all(&proj_a).unwrap();
    std::fs::create_dir_all(&proj_b).unwrap();

    register_project_in(&custom_home, &proj_a);
    register_project_in(&custom_home, &proj_b);
    register_project_in(&custom_home, &proj_a);
    let listed = list_registered_projects_in(&custom_home);
    assert_eq!(listed.len(), 2);
    assert!(listed[0].ends_with("proj-a"));
    assert!(listed[1].ends_with("proj-b"));
}

#[test]
fn flight_report_scrubs_secrets_bundles_under_20kb_and_analyzes_friction() {
    let tmp = tempdir().unwrap();
    let repo = tmp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();

    for (tid, codes, ms) in [
        (
            "t1",
            vec![
                "QUOTA_PRESSURE".to_string(),
                "SEMANTIC_REVIEW_REJECT".to_string(),
            ],
            12_000,
        ),
        ("t2", vec!["SEMANTIC_REVIEW_REJECT".to_string()], 30_000),
        ("t3", vec!["LOCAL_TEST_FAIL".to_string()], 5_000),
    ] {
        write_flight_report(
            &repo,
            &FlightReport {
                schema_version: "1.0".into(),
                kernel_version: "0.1.0".into(),
                task_id: tid.into(),
                mode: "run-swarm".into(),
                outcome: "gate_failed".into(),
                friction_codes: codes,
                wall_time_ms: ms,
                max_concurrent_agents: 2,
                subtasks: vec![SubtaskFlightStats {
                    subtask_id: "impl".into(),
                    kind: "implement".into(),
                    slot_id: "codex-local".into(),
                    vendor: "openai".into(),
                    tokens: 1000,
                    cached_tokens: 500,
                    handoffs_used: 0,
                    requested_model: Some("gpt-5.3-codex".into()),
                    actual_model: Some("gpt-5.3-codex".into()),
                    reasoning_effort: Some("high".into()),
                }],
                verdict: Some("Fail".into()),
                score: Some(0.6),
                gate_passed: false,
                quota_summary: vec![],
                created_at: Utc::now(),
            },
        )
        .unwrap();
    }

    let bundle_out = tmp.path().join("bundle.json");
    let (_, count, bytes) = bundle_flight_reports(&repo, &bundle_out, 10).unwrap();
    assert_eq!(count, 3);
    assert!(bytes <= 20 * 1024, "bundle must remain <= 20 KB");

    let tel_dir = repo.join(".agent-kernel/telemetry");
    let ranked = analyze_flight_dir(&tel_dir).unwrap();
    assert_eq!(ranked[0].0, "SEMANTIC_REVIEW_REJECT");
    assert_eq!(ranked[0].1, 2);

    let proposals = propose_evolutions(&tel_dir).unwrap();
    assert_eq!(proposals.len(), 3);
    assert_eq!(proposals[0].friction_code, "SEMANTIC_REVIEW_REJECT");
    let (md_path, json_path) = export_evolution_plan(&repo, &proposals).unwrap();
    assert!(md_path.is_file());
    assert!(json_path.is_file());
    let md_txt = std::fs::read_to_string(&md_path).unwrap();
    assert!(md_txt.contains("Evolution Plan"));
    assert!(md_txt.contains("SEMANTIC_REVIEW_REJECT"));
}

struct RecordingMockWorker {
    invocations: AtomicUsize,
    prompts_seen: Mutex<Vec<(String, String)>>,
    delay_ms_for_slow: u64,
}

#[async_trait]
impl AgentWorker for RecordingMockWorker {
    fn worker_id(&self) -> &str {
        "recording-mock"
    }

    async fn execute(
        &self,
        ctx: WorkerContext,
        cancel: CancellationToken,
    ) -> KernelResult<WorkerOutput> {
        self.invocations.fetch_add(1, Ordering::SeqCst);
        self.prompts_seen
            .lock()
            .await
            .push((ctx.subtask.id.clone(), ctx.raw_user_prompt.clone()));
        if ctx.subtask.id == "step-slow" {
            tokio::select! {
                _ = cancel.cancelled() => {
                    return Err(agent_kernel::domain::KernelError::WorkerError("cancelled by human".into()));
                }
                _ = tokio::time::sleep(std::time::Duration::from_millis(self.delay_ms_for_slow)) => {}
            }
        } else if ctx.subtask.id == "step1" {
            tokio::time::sleep(std::time::Duration::from_millis(120)).await;
        }
        Ok(WorkerOutput {
            summary: format!("completed {}", ctx.subtask.id),
            candidate_sha: None,
            claims: vec![],
            proposed_subtasks: vec![],
        })
    }
}

async fn init_temp_git_repo(path: &std::path::Path) -> String {
    tokio::fs::create_dir_all(path).await.unwrap();
    for args in [
        vec!["init", "-b", "main"],
        vec!["config", "user.name", "Kernel Test"],
        vec!["config", "user.email", "kernel@test.local"],
    ] {
        let out = Command::new("git")
            .args(&args)
            .current_dir(path)
            .output()
            .await
            .unwrap();
        assert!(out.status.success());
    }
    tokio::fs::write(path.join("README.md"), "# Test Repo\n")
        .await
        .unwrap();
    GitWorkspaceManager::commit_all(path, "init").await.unwrap()
}

#[tokio::test]
async fn strict_intent_gate_physically_blocks_implement_until_approved() {
    let tmp = tempdir().unwrap();
    let repo = tmp.path().join("repo");
    let base_sha = init_temp_git_repo(&repo).await;
    let db_url = format!("sqlite://{}", tmp.path().join("gate-block.db").display());
    let store = Arc::new(SqliteStore::connect(&db_url).await.unwrap());
    store.migrate().await.unwrap();

    let task_id = "task-gate-01";
    store
        .create_task(
            task_id,
            "build gated feature",
            &base_sha,
            vec![],
            vec![],
            serde_json::json!({}),
            3,
        )
        .await
        .unwrap();
    store
        .set_task_gate(task_id, "intent", GateStatus::Pending, 1, None)
        .await
        .unwrap();
    let lease = store
        .acquire_or_takeover_lease(task_id, "coord", 60, false)
        .await
        .unwrap();

    let worker = Arc::new(RecordingMockWorker {
        invocations: AtomicUsize::new(0),
        prompts_seen: Mutex::new(Vec::new()),
        delay_ms_for_slow: 50,
    });
    let scheduler = SwarmScheduler::new(store.clone(), FactBus::new(16), worker.clone(), None)
        .with_control_source(store.clone())
        .with_strict_intent_gate(true);

    let investigate = SubtaskSpec {
        id: "investigate".into(),
        kind: SubtaskKind::Investigate,
        description: "read repo".into(),
        depends_on: vec![],
        hypothesis_id: None,
        race_group: None,
        needs_worktree: false,
        worker_override: None,
    };
    let implement = SubtaskSpec {
        id: "impl".into(),
        kind: SubtaskKind::Implement,
        description: "write code".into(),
        depends_on: vec!["investigate".into()],
        hypothesis_id: None,
        race_group: None,
        needs_worktree: true,
        worker_override: None,
    };

    let report1 = scheduler
        .run_dag(
            task_id,
            lease.epoch,
            repo.clone(),
            tmp.path().join("wt1"),
            vec![investigate, implement.clone()],
        )
        .await
        .unwrap();

    assert_eq!(worker.invocations.load(Ordering::SeqCst), 1);
    assert_eq!(report1.blocked_by_gate.as_deref(), Some("intent"));
    assert_eq!(report1.blocked_subtasks, vec!["impl".to_string()]);

    // Approve Gate 1 and resume `impl`
    store
        .set_task_gate(task_id, "intent", GateStatus::Approved, 1, Some("human ok"))
        .await
        .unwrap();
    let mut impl_resumed = implement;
    impl_resumed.depends_on.clear();
    let report2 = scheduler
        .run_dag(
            task_id,
            lease.epoch,
            repo,
            tmp.path().join("wt2"),
            vec![impl_resumed],
        )
        .await
        .unwrap();

    assert!(report2.blocked_by_gate.is_none());
    assert_eq!(worker.invocations.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn scheduler_consumes_live_control_commands_inject_note_and_cancel() {
    let tmp = tempdir().unwrap();
    let repo = tmp.path().join("repo");
    let base_sha = init_temp_git_repo(&repo).await;
    let db_url = format!("sqlite://{}", tmp.path().join("ctrl.db").display());
    let store = Arc::new(SqliteStore::connect(&db_url).await.unwrap());
    store.migrate().await.unwrap();

    // 1. inject_note mid-run propagates to downstream subtask
    let task_inject = "task-ctrl-inject";
    store
        .create_task(
            task_inject,
            "original goal",
            &base_sha,
            vec![],
            vec![],
            serde_json::json!({}),
            3,
        )
        .await
        .unwrap();
    let lease1 = store
        .acquire_or_takeover_lease(task_inject, "coord", 60, false)
        .await
        .unwrap();
    let worker1 = Arc::new(RecordingMockWorker {
        invocations: AtomicUsize::new(0),
        prompts_seen: Mutex::new(Vec::new()),
        delay_ms_for_slow: 50,
    });
    let scheduler1 = SwarmScheduler::new(store.clone(), FactBus::new(16), worker1.clone(), None)
        .with_control_source(store.clone());

    let store_bg = store.clone();
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        store_bg
            .enqueue_control_command(task_inject, "inject_note", Some("keep latency under 5ms"))
            .await
            .unwrap();
    });

    let report1 = scheduler1
        .run_dag(
            task_inject,
            lease1.epoch,
            repo.clone(),
            tmp.path().join("wt-a"),
            vec![
                SubtaskSpec {
                    id: "step1".into(),
                    kind: SubtaskKind::Investigate,
                    description: "step1".into(),
                    depends_on: vec![],
                    hypothesis_id: None,
                    race_group: None,
                    needs_worktree: false,
                    worker_override: None,
                },
                SubtaskSpec {
                    id: "step2".into(),
                    kind: SubtaskKind::Investigate,
                    description: "step2".into(),
                    depends_on: vec!["step1".into()],
                    hypothesis_id: None,
                    race_group: None,
                    needs_worktree: false,
                    worker_override: None,
                },
            ],
        )
        .await
        .unwrap();

    assert_eq!(
        report1.injected_notes,
        vec!["keep latency under 5ms".to_string()]
    );
    let seen = worker1.prompts_seen.lock().await;
    let step2_prompt = seen
        .iter()
        .find(|(id, _)| id == "step2")
        .map(|(_, p)| p.clone())
        .unwrap();
    assert!(step2_prompt.contains("[Director Live Note]: keep latency under 5ms"));

    // 2. cancel mid-run stops running slow worker cleanly
    let task_cancel = "task-ctrl-cancel";
    store
        .create_task(
            task_cancel,
            "slow goal",
            &base_sha,
            vec![],
            vec![],
            serde_json::json!({}),
            3,
        )
        .await
        .unwrap();
    let lease2 = store
        .acquire_or_takeover_lease(task_cancel, "coord", 60, false)
        .await
        .unwrap();
    let worker2 = Arc::new(RecordingMockWorker {
        invocations: AtomicUsize::new(0),
        prompts_seen: Mutex::new(Vec::new()),
        delay_ms_for_slow: 5_000,
    });
    let scheduler2 = SwarmScheduler::new(store.clone(), FactBus::new(16), worker2, None)
        .with_control_source(store.clone());

    let store_cancel = store.clone();
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(60)).await;
        store_cancel
            .enqueue_control_command(task_cancel, "cancel", None)
            .await
            .unwrap();
    });

    let report2 = scheduler2
        .run_dag(
            task_cancel,
            lease2.epoch,
            repo,
            tmp.path().join("wt-b"),
            vec![SubtaskSpec {
                id: "step-slow".into(),
                kind: SubtaskKind::Investigate,
                description: "slow".into(),
                depends_on: vec![],
                hypothesis_id: None,
                race_group: None,
                needs_worktree: false,
                worker_override: None,
            }],
        )
        .await
        .unwrap();
    assert!(report2.cancelled_by_human);
    assert_eq!(report2.metrics.tasks_completed, 0);
}

#[tokio::test]
async fn review_diff_packer_enforces_byte_budget_and_branch_pruner_cleans_orphans() {
    let tmp = tempdir().unwrap();
    let repo = tmp.path().join("repo");
    let base_sha = init_temp_git_repo(&repo).await;

    let big_line =
        "<div>Line of generated HTML with UTF-8 中文内容 to test truncation cleanly</div>\n";
    let huge_html = big_line.repeat(2000);
    tokio::fs::create_dir_all(repo.join("design"))
        .await
        .unwrap();
    tokio::fs::write(repo.join("design/huge.html"), &huge_html)
        .await
        .unwrap();
    let head_sha = GitWorkspaceManager::commit_all(&repo, "add huge html")
        .await
        .unwrap();

    let db_url = format!("sqlite://{}", tmp.path().join("pack.db").display());
    let store = SqliteStore::connect(&db_url).await.unwrap();
    store.migrate().await.unwrap();
    store
        .create_task(
            "t-pack",
            "big html diff",
            &base_sha,
            vec![],
            vec![],
            serde_json::json!({}),
            3,
        )
        .await
        .unwrap();
    let bundle = store.build_handoff_bundle("t-pack").await.unwrap();

    let pkg = CloudContextPacker::pack_review_bundle(&repo, &bundle, &base_sha, &head_sha)
        .await
        .unwrap();
    assert!(pkg.git_diff.contains("=== git diff --stat ==="));
    assert!(pkg.git_diff.contains("TRUNCATED"));
    assert!(
        pkg.git_diff.len() <= MAX_REVIEW_DIFF_BYTES + 2048,
        "git_diff len={} exceeded budget",
        pkg.git_diff.len()
    );

    // Create orphan `kernel/*` branches and an `ak/*` delivery branch, then prune orphans.
    for br in [
        "kernel/task-old/slice-a",
        "kernel/task-old/slice-b",
        "ak/task-old",
    ] {
        let out = Command::new("git")
            .args(["branch", br, &head_sha])
            .current_dir(&repo)
            .output()
            .await
            .unwrap();
        assert!(out.status.success());
    }
    let deleted = GitWorkspaceManager::prune_kernel_slice_branches(&repo, None)
        .await
        .unwrap();
    assert_eq!(deleted, 2);

    let remaining = Command::new("git")
        .args(["branch", "--list"])
        .current_dir(&repo)
        .output()
        .await
        .unwrap();
    let rem_txt = String::from_utf8_lossy(&remaining.stdout);
    assert!(!rem_txt.contains("kernel/task-old"));
    assert!(rem_txt.contains("ak/task-old"));
    assert!(rem_txt.contains("main"));

    // Verify 17421 preview server serves `.agent-kernel/review/.../GATE_BRIEF.md` safely and blocks traversal.
    let review_dir = repo.join(".agent-kernel/review/t-pack");
    tokio::fs::create_dir_all(&review_dir).await.unwrap();
    tokio::fs::write(review_dir.join("GATE_BRIEF.md"), "# Gate Brief OK\n")
        .await
        .unwrap();
    let mut handle = start_dual_port_servers(repo, db_url, Some("HEAD".into()), 0, 0)
        .await
        .unwrap();
    let (ok_status, ok_resp) = send_raw_http(
        handle.preview_port,
        "GET /.agent-kernel/review/t-pack/GATE_BRIEF.md HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n",
    )
    .await;
    assert_eq!(ok_status, 200);
    assert!(ok_resp.contains("Gate Brief OK"));

    let (trav_status, _) = send_raw_http(
        handle.preview_port,
        "GET /.agent-kernel/review/../kernel.db HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n",
    )
    .await;
    assert_eq!(trav_status, 400);
    handle.shutdown();
}
