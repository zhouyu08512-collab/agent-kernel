use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use chrono::Utc;
use tempfile::NamedTempFile;
use tokio::process::Command;
use tokio_util::sync::CancellationToken;

use agent_kernel::domain::{
    ApprovalKind, ApprovalRecord, CandidateArtifact, EvidenceStatus, KernelError, Result,
    SourcedClaim, TaskStage, VerificationMode,
};
use agent_kernel::fact_bus::{FactBus, FactEvent};
use agent_kernel::git_workspace::GitWorkspaceManager;
use agent_kernel::scheduler::SwarmScheduler;
use agent_kernel::store::sqlite::SqliteStore;
use agent_kernel::store::KernelStore;
use agent_kernel::verifier::{IndependentVerifier, OracleSpec};
use agent_kernel::worker::{
    AgentWorker, SubprocessAgentWorker, SubtaskKind, SubtaskSpec, WorkerContext, WorkerOutput,
};

async fn init_temp_git_repo() -> (tempfile::TempDir, std::path::PathBuf, String) {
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

    tokio::fs::write(repo.join("export.txt"), "mode=current_page\n")
        .await
        .expect("write export.txt");
    tokio::fs::write(repo.join("config.txt"), "version=1\n")
        .await
        .expect("write config.txt");
    let base_sha = GitWorkspaceManager::commit_all(&repo, "init")
        .await
        .expect("commit init");
    (temp, repo, base_sha)
}

#[tokio::test]
async fn agent_a_to_agent_b_golden_handoff_and_cas_landing() {
    let (temp, repo, c0) = init_temp_git_repo().await;
    let wt_root = temp.path().join("worktrees");
    let db_file = NamedTempFile::new().expect("temp db");
    let store = Arc::new(
        SqliteStore::connect(&format!("sqlite://{}", db_file.path().display()))
            .await
            .expect("connect"),
    );
    store.migrate().await.expect("migrate");

    let task_id = "task-handoff";
    store
        .create_task(
            task_id,
            "Export with active filter",
            &c0,
            vec!["export.txt".into()],
            vec!["export must include all filtered rows".into()],
            serde_json::json!({}),
            5,
        )
        .await
        .expect("create_task");

    // Agent A works on base C0 and submits candidate + gets approval bound to C0 & spec_rev=1.
    let lease_a = store
        .acquire_or_takeover_lease(task_id, "agent-a-claude", 300, false)
        .await
        .expect("lease_a");
    let wt_a = wt_root.join("agent-a");
    GitWorkspaceManager::create_worktree(&repo, &wt_a, &c0, Some("kernel/agent-a"))
        .await
        .expect("wt_a");
    tokio::fs::write(wt_a.join("export.txt"), "mode=all_filtered\n")
        .await
        .expect("write wt_a");
    let cand_a_sha = GitWorkspaceManager::commit_all(&wt_a, "agent-a candidate")
        .await
        .expect("commit a");

    store
        .submit_candidate(
            CandidateArtifact {
                id: uuid::Uuid::new_v4().to_string(),
                task_id: task_id.into(),
                spec_rev: 1,
                subtask_id: "impl".into(),
                worker_id: "agent-a-claude".into(),
                base_sha: c0.clone(),
                candidate_sha: cand_a_sha.clone(),
                combined_tree_sha: None,
                claims: vec![SourcedClaim {
                    id: "claim-a1".into(),
                    claim: "export.txt controls export scope".into(),
                    source_ref: "export.txt".into(),
                    applicable_sha: c0.clone(),
                    repro_cmd: Some("grep -q all_filtered export.txt".into()),
                    refuted_by: None,
                }],
                created_at: Utc::now(),
            },
            lease_a.epoch,
        )
        .await
        .expect("submit cand a");

    let app_a_id = uuid::Uuid::new_v4().to_string();
    store
        .record_approval(ApprovalRecord {
            id: app_a_id.clone(),
            task_id: task_id.into(),
            approval_kind: ApprovalKind::ReleaseMerge,
            bound_spec_rev: 1,
            bound_target_sha: Some(cand_a_sha.clone()),
            bound_effect_id: None,
            approver: "human".into(),
            approved_at: Utc::now(),
            invalidated_reason: None,
        })
        .await
        .expect("record app a");

    // Now Agent A crashes; main advances to C1 AND user revises spec to rev 2.
    tokio::fs::write(repo.join("config.txt"), "version=2\n")
        .await
        .expect("advance main");
    let c1 = GitWorkspaceManager::commit_all(&repo, "main advances to C1")
        .await
        .expect("commit c1");

    store
        .revise_spec(
            task_id,
            lease_a.epoch,
            Some("Export with active filter and strict role check".into()),
            vec!["export.txt".into()],
            vec![
                "export must include all filtered rows".into(),
                "role check enforced".into(),
            ],
            serde_json::json!({"role_check": true}),
        )
        .await
        .expect("revise spec");

    // Agent B takes over lease, updates base_sha to C1, inspects HandoffBundle.
    let lease_b = store
        .acquire_or_takeover_lease(task_id, "agent-b-codex", 300, true)
        .await
        .expect("lease_b");
    store
        .update_base_sha(task_id, lease_b.epoch, &c1)
        .await
        .expect("update_base_sha");

    let bundle = store
        .build_handoff_bundle(task_id)
        .await
        .expect("handoff bundle");
    assert_eq!(bundle.latest_spec.spec_rev, 2);
    assert!(
        bundle.active_approvals.is_empty(),
        "rev 1 approval must be invalidated"
    );
    assert!(
        store
            .verify_valid_approval(&app_a_id, 2, Some(&cand_a_sha), None)
            .await
            .is_err(),
        "stale approval must be rejected"
    );

    // Agent B creates updated commit onto C1, Combiner builds exact combined tree, Verifier verifies it.
    let wt_b = wt_root.join("agent-b");
    GitWorkspaceManager::create_worktree(&repo, &wt_b, &c1, Some("kernel/agent-b"))
        .await
        .expect("wt_b");
    tokio::fs::write(wt_b.join("export.txt"), "mode=all_filtered\nrole=strict\n")
        .await
        .expect("write wt_b");
    let cand_b_sha = GitWorkspaceManager::commit_all(&wt_b, "agent-b candidate")
        .await
        .expect("commit b");

    let combined = GitWorkspaceManager::combine_candidates_onto_base(
        &repo,
        &wt_root.join("combine"),
        &c1,
        &[cand_b_sha],
    )
    .await
    .expect("combine onto c1");

    let verifier = IndependentVerifier::new(store.clone());
    let oracle = OracleSpec {
        oracle_id: "export-and-config-check".into(),
        oracle_hash: "h1".into(),
        command: vec![
            "sh".into(),
            "-c".into(),
            "grep -q all_filtered export.txt && grep -q role=strict export.txt && grep -q version=2 config.txt".into(),
        ],
        is_release_gate: true,
        hermetic: true,
        mode: VerificationMode::NewCapabilityContract,
        observed_target: "combined_worktree".into(),
        preconditions: "clean".into(),
        skip_unverified_reason: None,
    };
    let evidences = verifier
        .verify_combined_tree(
            task_id,
            2,
            &combined.combined_sha,
            &c1,
            "env-1",
            &combined.combined_worktree_path,
            &[oracle],
        )
        .await
        .expect("verify combined");
    assert_eq!(evidences[0].status, EvidenceStatus::Pass);

    let gate = verifier
        .evaluate_release_gate(
            task_id,
            2,
            &c1,
            &combined.combined_sha,
            &["export-and-config-check".into()],
        )
        .await
        .expect("gate");
    assert!(gate.passed);

    // Prove CAS merge rejects if main raced ahead of C1!
    assert!(
        GitWorkspaceManager::fast_forward_cas(&repo, "main", &c0, &combined.combined_sha)
            .await
            .is_err(),
        "CAS must reject stale base C0 when main is at C1"
    );

    // CAS succeeds with exact expected base C1!
    GitWorkspaceManager::fast_forward_cas(&repo, "main", &c1, &combined.combined_sha)
        .await
        .expect("CAS landing succeeds on exact C1");
    assert_eq!(
        GitWorkspaceManager::branch_sha(&repo, "main")
            .await
            .expect("main sha"),
        combined.combined_sha
    );
    store
        .transition_stage(task_id, 2, lease_b.epoch, TaskStage::Merged)
        .await
        .expect("transition merged");
}

struct ParallelPreemptWorker;

#[async_trait]
impl AgentWorker for ParallelPreemptWorker {
    fn worker_id(&self) -> &str {
        "parallel-preempt-worker"
    }

    async fn execute(&self, ctx: WorkerContext, cancel: CancellationToken) -> Result<WorkerOutput> {
        match ctx.subtask.id.as_str() {
            "hyp1-fast-falsify" => {
                tokio::time::sleep(Duration::from_millis(40)).await;
                ctx.fact_bus
                    .publish(FactEvent::HypothesisFalsified {
                        hypothesis_id: "hyp-b".into(),
                        subtask_id: ctx.subtask.id.clone(),
                        evidence_summary: "falsified by direct log inspection".into(),
                        timestamp: Utc::now(),
                    })
                    .await;
                Ok(WorkerOutput {
                    summary: "falsified hyp-b".into(),
                    ..Default::default()
                })
            }
            "hyp2-victim" => {
                tokio::select! {
                    _ = cancel.cancelled() => Err(KernelError::WorkerError("cancelled".into())),
                    _ = tokio::time::sleep(Duration::from_secs(10)) => Ok(WorkerOutput::default()),
                }
            }
            _ => {
                tokio::time::sleep(Duration::from_millis(50)).await;
                Ok(WorkerOutput {
                    summary: format!("done {}", ctx.subtask.id),
                    ..Default::default()
                })
            }
        }
    }
}

#[tokio::test]
async fn unlimited_parallel_t0_and_realtime_factbus_preemption() {
    let (temp, repo, base_sha) = init_temp_git_repo().await;
    let db_file = NamedTempFile::new().expect("temp db");
    let store = Arc::new(
        SqliteStore::connect(&format!("sqlite://{}", db_file.path().display()))
            .await
            .expect("connect"),
    );
    store.migrate().await.expect("migrate");

    let task_id = "task-parallel";
    store
        .create_task(
            task_id,
            "Investigate and fix export",
            &base_sha,
            vec!["export.txt".into()],
            vec![],
            serde_json::json!({}),
            5,
        )
        .await
        .expect("create_task");
    let lease = store
        .acquire_or_takeover_lease(task_id, "swarm", 300, false)
        .await
        .expect("lease");

    let bus = FactBus::new(64);
    let scheduler = SwarmScheduler::new(store, bus, Arc::new(ParallelPreemptWorker), None);

    let subtasks = vec![
        SubtaskSpec {
            id: "investigate-1".into(),
            kind: SubtaskKind::Investigate,
            description: "investigate".into(),
            depends_on: vec![],
            hypothesis_id: None,
            race_group: None,
            needs_worktree: false,
            worker_override: None,
        },
        SubtaskSpec {
            id: "repro-1".into(),
            kind: SubtaskKind::Repro,
            description: "repro".into(),
            depends_on: vec![],
            hypothesis_id: None,
            race_group: None,
            needs_worktree: false,
            worker_override: None,
        },
        SubtaskSpec {
            id: "verifier-design".into(),
            kind: SubtaskKind::VerifierDesign,
            description: "verifier".into(),
            depends_on: vec![],
            hypothesis_id: None,
            race_group: None,
            needs_worktree: false,
            worker_override: None,
        },
        SubtaskSpec {
            id: "ambiguity-hunt".into(),
            kind: SubtaskKind::AmbiguityHunter,
            description: "ambiguity".into(),
            depends_on: vec![],
            hypothesis_id: None,
            race_group: None,
            needs_worktree: false,
            worker_override: None,
        },
        SubtaskSpec {
            id: "hyp1-fast-falsify".into(),
            kind: SubtaskKind::Investigate,
            description: "falsifies hyp-b".into(),
            depends_on: vec![],
            hypothesis_id: Some("hyp-a".into()),
            race_group: None,
            needs_worktree: false,
            worker_override: None,
        },
        SubtaskSpec {
            id: "hyp2-victim".into(),
            kind: SubtaskKind::Implement,
            description: "would take 10s if not preempted".into(),
            depends_on: vec![],
            hypothesis_id: Some("hyp-b".into()),
            race_group: None,
            needs_worktree: false,
            worker_override: None,
        },
    ];

    let report = scheduler
        .run_dag(task_id, lease.epoch, repo, temp.path().join("wt"), subtasks)
        .await
        .expect("run_dag");

    assert_eq!(report.metrics.max_concurrent_agents, 6);
    assert!(
        report.metrics.pruned_branches >= 1,
        "hyp2-victim must be pruned"
    );
    assert!(
        report.metrics.wall_time_ms < 2_000,
        "preemption must abort the 10s task immediately (took {}ms)",
        report.metrics.wall_time_ms
    );
}

#[tokio::test]
async fn subprocess_worker_scrubs_production_credentials() {
    let (_temp, repo, base_sha) = init_temp_git_repo().await;
    let db_file = NamedTempFile::new().expect("temp db");
    let store = Arc::new(
        SqliteStore::connect(&format!("sqlite://{}", db_file.path().display()))
            .await
            .expect("connect"),
    );
    store.migrate().await.expect("migrate");

    store
        .create_task(
            "t-env",
            "print env",
            &base_sha,
            vec![],
            vec![],
            serde_json::json!({}),
            3,
        )
        .await
        .expect("create_task");
    let handoff = store.build_handoff_bundle("t-env").await.expect("handoff");

    // Set a sensitive prod credential in the parent process environment.
    std::env::set_var("PROD_API_KEY", "super-secret-prod-token");

    let worker = SubprocessAgentWorker::new("env-probe", "sh", vec!["-c".into(), "env".into()]);
    let ctx = WorkerContext {
        task_id: "t-env".into(),
        spec_rev: 1,
        raw_user_prompt: "print env".into(),
        subtask: SubtaskSpec {
            id: "probe".into(),
            kind: SubtaskKind::Investigate,
            description: "probe env".into(),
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

    let out = worker
        .execute(ctx, CancellationToken::new())
        .await
        .expect("execute probe");
    assert!(
        !out.summary.contains("PROD_API_KEY") && !out.summary.contains("super-secret-prod-token"),
        "worker subprocess MUST NOT inherit PROD_API_KEY, got: {}",
        out.summary
    );
}
