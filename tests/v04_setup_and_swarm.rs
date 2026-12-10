use std::collections::HashMap;
use std::sync::Arc;

use agent_kernel::domain::ModelTier;
use agent_kernel::fact_bus::FactBus;
use agent_kernel::git_workspace::GitWorkspaceManager;
use agent_kernel::quota::{ProviderSlot, QuotaLedger, SlotClass, SlotHealth};
use agent_kernel::router::{FailoverExecutor, RoleRoutingPolicy, RouterSettings};
use agent_kernel::scheduler::SwarmScheduler;
use agent_kernel::setup::{detect_default_test_cmd, resolve_runtime_assets, run_setup};
use agent_kernel::store::sqlite::SqliteStore;
use agent_kernel::store::KernelStore;
use agent_kernel::swarm_runner::RoutedSwarmWorker;
use agent_kernel::worker::{SubtaskKind, SubtaskSpec};
use chrono::Utc;
use tempfile::tempdir;
use tokio::process::Command;

async fn init_git_repo(dir: &std::path::Path) -> String {
    for args in [
        vec!["init", "-b", "main"],
        vec!["config", "user.name", "Swarm Test"],
        vec!["config", "user.email", "swarm@test.local"],
    ] {
        let out = Command::new("git")
            .args(&args)
            .current_dir(dir)
            .output()
            .await
            .expect("git command");
        assert!(out.status.success(), "git {:?} failed", args);
    }
    tokio::fs::write(dir.join("README.txt"), "baseline\n")
        .await
        .unwrap();
    GitWorkspaceManager::commit_all(dir, "baseline")
        .await
        .unwrap()
}

#[test]
fn setup_generates_portable_assets_and_resolves_config() {
    let tmp = tempdir().unwrap();
    let home_dir = tmp.path().join("kernel-home");
    let report = run_setup(Some(home_dir.clone()), true).unwrap();

    assert!(report.providers_path.exists());
    assert!(home_dir.join("policies/implementer.md").is_file());
    assert!(home_dir.join("policies/reviewer.md").is_file());
    assert!(home_dir.join("adapters/codex_adapter.sh").is_file());
    assert!(home_dir.join("adapters/agy_adapter.sh").is_file());

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(home_dir.join("adapters/agy_adapter.sh"))
            .unwrap()
            .permissions()
            .mode();
        assert_ne!(mode & 0o111, 0, "adapter script must be executable");
    }

    let tmp_repo = tmp.path().join("sample-repo");
    std::fs::create_dir_all(&tmp_repo).unwrap();
    let resolved = resolve_runtime_assets(Some(&report.providers_path), &tmp_repo).unwrap();
    assert_eq!(resolved.config_path, report.providers_path);
    assert!(resolved.policies_dir.is_dir());
    assert!(resolved.adapters_dir.is_dir());

    let cargo_repo = tmp.path().join("cargo-repo");
    std::fs::create_dir_all(&cargo_repo).unwrap();
    std::fs::write(cargo_repo.join("Cargo.toml"), "[package]\nname = \"x\"\n").unwrap();
    assert_eq!(
        detect_default_test_cmd(&cargo_repo).as_deref(),
        Some("cargo test")
    );

    let npm_repo = tmp.path().join("npm-repo");
    std::fs::create_dir_all(&npm_repo).unwrap();
    std::fs::write(npm_repo.join("package.json"), "{}").unwrap();
    assert_eq!(
        detect_default_test_cmd(&npm_repo).as_deref(),
        Some("npm test")
    );

    let py_repo = tmp.path().join("py-repo");
    std::fs::create_dir_all(&py_repo).unwrap();
    std::fs::write(py_repo.join("pyproject.toml"), "[project]\nname = \"x\"\n").unwrap();
    assert_eq!(detect_default_test_cmd(&py_repo).as_deref(), Some("pytest"));

    let go_repo = tmp.path().join("go-repo");
    std::fs::create_dir_all(&go_repo).unwrap();
    std::fs::write(go_repo.join("go.mod"), "module example.com/x\n").unwrap();
    assert_eq!(
        detect_default_test_cmd(&go_repo).as_deref(),
        Some("go test ./...")
    );

    let calc_repo = tmp.path().join("calc-repo");
    std::fs::create_dir_all(&calc_repo).unwrap();
    std::fs::write(calc_repo.join("test_calc.py"), "assert True\n").unwrap();
    assert_eq!(
        detect_default_test_cmd(&calc_repo).as_deref(),
        Some("python3 test_calc.py")
    );
}

#[tokio::test]
async fn routed_swarm_runs_parallel_slices_with_concurrency_backpressure_and_combines() {
    let tmp = tempdir().unwrap();
    let repo = tmp.path().join("repo");
    let wt_root = tmp.path().join("worktrees");
    let db_file = tmp.path().join("swarm.db");
    tokio::fs::create_dir_all(&repo).await.unwrap();

    let base_sha = init_git_repo(&repo).await;
    let db_url = format!("sqlite://{}", db_file.display());
    let store = Arc::new(SqliteStore::connect(&db_url).await.unwrap());
    store.migrate().await.unwrap();

    // Mock JSONL adapter that sleeps briefly to create real concurrency + backpressure,
    // and on `implement` creates a disjoint file named `<subtask_id>.txt` and commits it.
    let mock_script = tmp.path().join("mock_swarm_adapter.py");
    let script_body = r#"import json, os, subprocess, sys, time
data = json.load(sys.stdin)
sub = data["subtask"]
sid = sub["id"]
kind = sub["kind"]
wt = data.get("worktree_path") or os.getcwd()
print(json.dumps({"event": "progress", "message": f"start {sid}"}), flush=True)
time.sleep(0.18)
cand_sha = None
if kind == "implement":
    fname = os.path.join(wt, f"{sid}.txt")
    with open(fname, "w", encoding="utf-8") as f:
        f.write(f"generated by {sid}\n")
    subprocess.run(["git", "-C", wt, "add", "-A"], check=True)
    subprocess.run(["git", "-C", wt, "commit", "-m", f"impl {sid}"], check=True)
    cand_sha = subprocess.check_output(["git", "-C", wt, "rev-parse", "HEAD"], text=True).strip()
print(json.dumps({"event": "usage", "input_tokens": 500, "output_tokens": 100, "cached_tokens": 200}), flush=True)
print(json.dumps({"event": "done", "summary": f"done {sid}", "candidate_sha": cand_sha, "claims": []}), flush=True)
"#;
    tokio::fs::write(&mock_script, script_body).await.unwrap();

    let now = Utc::now();
    for (slot_id, vendor) in [("slot-a", "alpha"), ("slot-b", "beta")] {
        store
            .upsert_slot(&ProviderSlot {
                slot_id: slot_id.into(),
                vendor: vendor.into(),
                model_tier: ModelTier::Frontier,
                slot_class: SlotClass::Subscription { min_jitter_ms: 0 },
                adapter_program: "python3".into(),
                adapter_args: vec![mock_script.display().to_string()],
                profile_dir: None,
                context_window_tokens: 200_000,
                capabilities: vec!["coding".into(), "investigate".into()],
                max_concurrency: 1,
                priority_reserve_pct: 20,
                soft_window_hours: 5,
                soft_window_max_tokens: 500_000,
                tokens_used_in_window: 0,
                window_started_at: now,
                health_state: SlotHealth::Healthy,
                last_used_task_id: None,
                updated_at: now,
            })
            .await
            .unwrap();
    }

    let task_id = "task-swarm-test";
    store
        .create_task(
            task_id,
            "Parallel create slice-a.txt and slice-b.txt while investigating",
            &base_sha,
            vec![],
            vec![],
            serde_json::json!({}),
            3,
        )
        .await
        .unwrap();
    let lease = store
        .acquire_or_takeover_lease(task_id, "test-coord", 300, false)
        .await
        .unwrap();

    let settings = RouterSettings {
        max_handoffs: 2,
        max_task_token_budget: 200_000,
        short_backoff_threshold_secs: 20,
        stall_timeout_secs: 60,
        reservation_ttl_secs: 60,
        ..RouterSettings::default()
    };
    let exec = Arc::new(FailoverExecutor::new(
        store.clone(),
        store.clone(),
        settings,
    ));
    let mut roles: HashMap<String, RoleRoutingPolicy> = HashMap::new();
    roles.insert(
        "investigate".into(),
        RoleRoutingPolicy {
            mode: "auto".into(),
            allow_subscription_slots: true,
            allow_downgrade: true,
            required_tier: Some(ModelTier::Standard),
            ..Default::default()
        },
    );
    roles.insert(
        "implement".into(),
        RoleRoutingPolicy {
            mode: "auto".into(),
            allow_subscription_slots: true,
            allow_downgrade: false,
            required_tier: Some(ModelTier::Frontier),
            ..Default::default()
        },
    );

    let worker = Arc::new(
        RoutedSwarmWorker::new(
            exec,
            store.clone(),
            roles,
            false,
            lease.epoch,
            tmp.path().join("logs"),
            HashMap::new(),
        )
        .with_concurrency_retry(50, 40),
    );

    let scheduler = SwarmScheduler::new(store.clone(), FactBus::new(32), worker.clone(), None);
    let subtasks = vec![
        SubtaskSpec {
            id: "investigate".into(),
            kind: SubtaskKind::Investigate,
            description: "Inspect baseline".into(),
            depends_on: vec![],
            hypothesis_id: None,
            race_group: None,
            needs_worktree: false,
            worker_override: None,
        },
        SubtaskSpec {
            id: "slice-a".into(),
            kind: SubtaskKind::Implement,
            description: "Create slice-a.txt".into(),
            depends_on: vec![],
            hypothesis_id: None,
            race_group: None,
            needs_worktree: true,
            worker_override: None,
        },
        SubtaskSpec {
            id: "slice-b".into(),
            kind: SubtaskKind::Implement,
            description: "Create slice-b.txt".into(),
            depends_on: vec![],
            hypothesis_id: None,
            race_group: None,
            needs_worktree: true,
            worker_override: None,
        },
    ];

    let report = scheduler
        .run_dag(
            task_id,
            lease.epoch,
            repo.clone(),
            wt_root.clone(),
            subtasks,
        )
        .await
        .unwrap();

    assert!(report.metrics.max_concurrent_agents >= 2);
    assert_eq!(report.metrics.tasks_completed, 3);
    assert_eq!(report.candidate_shas.len(), 2);

    let combined = GitWorkspaceManager::combine_candidates_onto_base(
        &repo,
        &wt_root.join("combine"),
        &base_sha,
        &report.candidate_shas,
    )
    .await
    .unwrap();
    assert!(combined
        .combined_worktree_path
        .join("slice-a.txt")
        .is_file());
    assert!(combined
        .combined_worktree_path
        .join("slice-b.txt")
        .is_file());
}
