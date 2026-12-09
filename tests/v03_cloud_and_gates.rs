use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use chrono::Utc;
use tempfile::NamedTempFile;
use tokio::process::Command;
use tokio::sync::Mutex;

use agent_kernel::cloud_bridge::{
    CloudContextPacker, CloudFileEdit, CloudLoopFeedback, CloudPatchApplier, CloudPatchProposal,
    CloudPatchSource,
};
use agent_kernel::domain::{
    EvidenceStatus, KernelError, PauseReason, Result, VerificationKind, VerificationMode, WipKind,
};
use agent_kernel::git_workspace::GitWorkspaceManager;
use agent_kernel::quota::{HandoffAuditRecord, QuotaLedger};
use agent_kernel::scaffold::{export_markdown_reports, scaffold_project};
use agent_kernel::store::sqlite::SqliteStore;
use agent_kernel::store::KernelStore;
use agent_kernel::verifier::{
    AntiGamingConfig, IndependentVerifier, OracleSpec, RecommendedNextStep, SemanticReviewVerdict,
};
use agent_kernel::worker::{compose_repo_context, SubtaskKind};

async fn setup_store() -> (NamedTempFile, Arc<SqliteStore>) {
    let db_file = NamedTempFile::new().expect("temp db");
    let url = format!("sqlite://{}", db_file.path().display());
    let store = Arc::new(SqliteStore::connect(&url).await.expect("connect"));
    store.migrate().await.expect("migrate");
    (db_file, store)
}

async fn init_repo_with_test() -> (tempfile::TempDir, PathBuf, String) {
    let temp = tempfile::tempdir().expect("tempdir");
    let repo = temp.path().join("repo");
    tokio::fs::create_dir_all(repo.join("src"))
        .await
        .expect("mkdir src");
    tokio::fs::create_dir_all(repo.join("tests"))
        .await
        .expect("mkdir tests");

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

    tokio::fs::write(repo.join("src/app.rs"), "pub fn val() -> i32 { 1 }\n")
        .await
        .expect("write app");
    tokio::fs::write(
        repo.join("tests/app_test.rs"),
        "#[test]\nfn it_works() { assert_eq!(1, 1); }\n",
    )
    .await
    .expect("write test");

    let base_sha = GitWorkspaceManager::commit_all(&repo, "init")
        .await
        .expect("commit");
    (temp, repo, base_sha)
}

#[tokio::test]
async fn anti_gaming_diff_gate_blocks_skip_tags_and_unauthorized_test_edits() {
    let (_temp, repo, base_sha) = init_repo_with_test().await;
    let (_db_file, store) = setup_store().await;

    let task_id = "task-antigame";
    store
        .create_task(
            task_id,
            "Fix val()",
            &base_sha,
            vec!["src/".into()],
            vec![],
            serde_json::json!({}),
            3,
        )
        .await
        .expect("create_task");

    // Bad candidate: adds #[ignore], modifies existing test file, and touches README outside allowed_scope!
    tokio::fs::write(
        repo.join("src/app.rs"),
        "#[allow(dead_code)]\npub fn val() -> i32 { 2 }\n",
    )
    .await
    .expect("edit app");
    tokio::fs::write(
        repo.join("tests/app_test.rs"),
        "#[ignore]\n#[test]\nfn it_works() { assert_eq!(1, 2); }\n",
    )
    .await
    .expect("edit test");
    tokio::fs::write(repo.join("OUTSIDE.txt"), "sneaky\n")
        .await
        .expect("outside");
    let bad_sha = GitWorkspaceManager::commit_all(&repo, "bad candidate")
        .await
        .expect("commit bad");

    let verifier = IndependentVerifier::new(store.clone());
    let cfg = AntiGamingConfig {
        allowed_scope: vec!["src/".into()],
        allow_existing_test_edits: false,
        protected_gate_prefixes: vec!["contracts/".into()],
    };
    let bad_ev = verifier
        .check_diff_anti_gaming(task_id, 1, &repo, &base_sha, &bad_sha, "env-1", &cfg)
        .await
        .expect("anti-gaming check");
    assert_eq!(bad_ev.status, EvidenceStatus::Fail);
    assert!(bad_ev.summary.contains("OUTSIDE.txt"));
    assert!(bad_ev.summary.contains("tests/app_test.rs"));
    assert!(bad_ev.summary.contains("#[ignore"));

    // Clean candidate inside allowed_scope passes cleanly.
    GitWorkspaceManager::reset_worktree_to_base(&repo, &base_sha)
        .await
        .expect("reset");
    tokio::fs::write(repo.join("src/app.rs"), "pub fn val() -> i32 { 2 }\n")
        .await
        .expect("clean edit");
    let good_sha = GitWorkspaceManager::commit_all(&repo, "clean candidate")
        .await
        .expect("commit good");

    let good_ev = verifier
        .check_diff_anti_gaming(task_id, 1, &repo, &base_sha, &good_sha, "env-1", &cfg)
        .await
        .expect("clean anti-gaming check");
    assert_eq!(good_ev.status, EvidenceStatus::Pass);
}

#[tokio::test]
async fn semantic_reviewer_contract_parses_and_gates_properly() {
    let (_temp, repo, base_sha) = init_repo_with_test().await;
    let (_db_file, store) = setup_store().await;

    let task_id = "task-semrev";
    store
        .create_task(
            task_id,
            "Return 2 from val()",
            &base_sha,
            vec!["src/".into()],
            vec![],
            serde_json::json!({}),
            3,
        )
        .await
        .expect("create_task");
    let bundle = store.build_handoff_bundle(task_id).await.expect("handoff");

    tokio::fs::write(repo.join("src/app.rs"), "pub fn val() -> i32 { 2 }\n")
        .await
        .expect("edit");
    let cand_sha = GitWorkspaceManager::commit_all(&repo, "cand")
        .await
        .expect("commit");

    let pkg = CloudContextPacker::pack_review_bundle(&repo, &bundle, &base_sha, &cand_sha)
        .await
        .expect("pack review");
    assert!(pkg.git_diff.contains("pub fn val() -> i32 { 2 }"));

    let verifier = IndependentVerifier::new(store.clone());

    // 1. Fail verdict -> EvidenceStatus::Fail + blocks release gate.
    let fail_json = r#"```json
{
  "verdict": "fail",
  "score": 0.4,
  "blocking_issues": ["missing boundary check"],
  "non_blocking_issues": [],
  "evidence_checked": ["git diff"],
  "recommended_next_step": "revise"
}
```"#;
    let (parsed_fail, ev_fail) = verifier
        .record_semantic_review(
            task_id,
            1,
            &cand_sha,
            &base_sha,
            "env-1",
            "gemini-cloud",
            fail_json,
        )
        .await
        .expect("record fail");
    assert_eq!(parsed_fail.verdict, SemanticReviewVerdict::Fail);
    assert_eq!(
        parsed_fail.recommended_next_step,
        RecommendedNextStep::Revise
    );
    assert_eq!(ev_fail.status, EvidenceStatus::Fail);
    assert!(matches!(
        ev_fail.kind,
        VerificationKind::NonHermeticRuntime { .. }
    ));

    let gate_fail = verifier
        .evaluate_release_gate(
            task_id,
            1,
            &base_sha,
            &cand_sha,
            &["semantic-review".into()],
        )
        .await
        .expect("gate");
    assert!(!gate_fail.passed);

    // 2. Uncertain verdict -> EvidenceStatus::NeedsHuman.
    let uncertain_json = r#"{
      "verdict": "uncertain",
      "score": 0.65,
      "blocking_issues": [],
      "non_blocking_issues": ["clarify UX edge case"],
      "evidence_checked": ["git diff"],
      "recommended_next_step": "human_review"
    }"#;
    let (_, ev_uncertain) = verifier
        .record_semantic_review(
            task_id,
            1,
            &cand_sha,
            &base_sha,
            "env-1",
            "gemini-cloud",
            uncertain_json,
        )
        .await
        .expect("record uncertain");
    assert_eq!(ev_uncertain.status, EvidenceStatus::NeedsHuman);

    // 3. Pass verdict with empty blocking_issues -> EvidenceStatus::Pass + passes release gate!
    let pass_json = r#"{
      "verdict": "pass",
      "score": 0.96,
      "blocking_issues": [],
      "non_blocking_issues": [],
      "evidence_checked": ["git diff", "unit tests"],
      "recommended_next_step": "accept"
    }"#;
    let (parsed_pass, ev_pass) = verifier
        .record_semantic_review(
            task_id,
            1,
            &cand_sha,
            &base_sha,
            "env-1",
            "gemini-cloud",
            pass_json,
        )
        .await
        .expect("record pass");
    assert_eq!(parsed_pass.verdict, SemanticReviewVerdict::Pass);
    assert_eq!(ev_pass.status, EvidenceStatus::Pass);

    let gate_pass = verifier
        .evaluate_release_gate(
            task_id,
            1,
            &base_sha,
            &cand_sha,
            &["semantic-review".into()],
        )
        .await
        .expect("gate pass");
    assert!(gate_pass.passed);
}

struct MockCloudSource {
    proposals: Mutex<Vec<CloudPatchProposal>>,
}

#[async_trait]
impl CloudPatchSource for MockCloudSource {
    async fn propose_patch(&self, _feedback: &CloudLoopFeedback) -> Result<CloudPatchProposal> {
        let mut guard = self.proposals.lock().await;
        Ok(guard.remove(0))
    }
}

#[tokio::test]
async fn cloud_brain_local_hands_patch_loop_with_scope_and_repeated_failure_stop() {
    let (temp, repo, base_sha) = init_repo_with_test().await;
    let (_db_file, store) = setup_store().await;
    let verifier = IndependentVerifier::new(store.clone());

    let task_id = "task-cloud-hands";
    store
        .create_task(
            task_id,
            "Update src/app.rs to export=42",
            &base_sha,
            vec!["src/app.rs".into()],
            vec![],
            serde_json::json!({}),
            5,
        )
        .await
        .expect("create_task");
    let lease = store
        .acquire_or_takeover_lease(task_id, "local-hands", 300, false)
        .await
        .expect("lease");

    let wt_path = temp.path().join("wt-cloud");
    GitWorkspaceManager::create_worktree(&repo, &wt_path, &base_sha, Some("kernel/cloud-hands"))
        .await
        .expect("wt");

    let oracle = OracleSpec {
        oracle_id: "check-42".into(),
        oracle_hash: "v1".into(),
        command: vec!["sh".into(), "-c".into(), "grep -q '42' src/app.rs".into()],
        is_release_gate: true,
        hermetic: true,
        mode: VerificationMode::NewCapabilityContract,
        observed_target: "worktree".into(),
        preconditions: "clean".into(),
        skip_unverified_reason: None,
    };

    // 1. Rejects path outside allowed_scope.
    let bad_scope_src = MockCloudSource {
        proposals: Mutex::new(vec![CloudPatchProposal {
            summary: "escape scope".into(),
            edits: vec![CloudFileEdit {
                path: "../evil.txt".into(),
                content: "bad".into(),
            }],
        }]),
    };
    let scope_err = CloudPatchApplier::apply_and_verify_loop(
        &(store.clone() as Arc<dyn KernelStore>),
        &verifier,
        task_id,
        1,
        lease.epoch,
        &wt_path,
        &base_sha,
        &["src/app.rs".into()],
        &oracle,
        &bad_scope_src,
        3,
    )
    .await;
    assert!(matches!(scope_err, Err(KernelError::WorkerError(_))));

    // 2. Iter 1 fails -> Iter 2 receives feedback and fixes cleanly!
    let recovering_src = MockCloudSource {
        proposals: Mutex::new(vec![
            CloudPatchProposal {
                summary: "wrong attempt".into(),
                edits: vec![CloudFileEdit {
                    path: "src/app.rs".into(),
                    content: "pub fn val() -> i32 { 7 }\n".into(),
                }],
            },
            CloudPatchProposal {
                summary: "fixed attempt".into(),
                edits: vec![CloudFileEdit {
                    path: "src/app.rs".into(),
                    content: "pub fn val() -> i32 { 42 }\n".into(),
                }],
            },
        ]),
    };
    let ok_res = CloudPatchApplier::apply_and_verify_loop(
        &(store.clone() as Arc<dyn KernelStore>),
        &verifier,
        task_id,
        1,
        lease.epoch,
        &wt_path,
        &base_sha,
        &["src/app.rs".into()],
        &oracle,
        &recovering_src,
        4,
    )
    .await
    .expect("recover on iter 2");
    assert_eq!(ok_res.iterations, 2);
    assert_eq!(ok_res.evidence.status, EvidenceStatus::Pass);

    // 3. Two identical consecutive failures stop immediately (anti-doom-loop) and record SuspensionRecord!
    let stuck_src = MockCloudSource {
        proposals: Mutex::new(vec![
            CloudPatchProposal {
                summary: "same broken patch 1".into(),
                edits: vec![CloudFileEdit {
                    path: "src/app.rs".into(),
                    content: "pub fn val() -> i32 { 9 }\n".into(),
                }],
            },
            CloudPatchProposal {
                summary: "same broken patch 2".into(),
                edits: vec![CloudFileEdit {
                    path: "src/app.rs".into(),
                    content: "pub fn val() -> i32 { 9 }\n".into(),
                }],
            },
            CloudPatchProposal {
                summary: "should never be called".into(),
                edits: vec![CloudFileEdit {
                    path: "src/app.rs".into(),
                    content: "pub fn val() -> i32 { 42 }\n".into(),
                }],
            },
        ]),
    };
    let stuck_err = CloudPatchApplier::apply_and_verify_loop(
        &(store.clone() as Arc<dyn KernelStore>),
        &verifier,
        task_id,
        1,
        lease.epoch,
        &wt_path,
        &base_sha,
        &["src/app.rs".into()],
        &oracle,
        &stuck_src,
        5,
    )
    .await;
    assert!(matches!(stuck_err, Err(KernelError::BudgetExhausted)));
    let bundle = store.build_handoff_bundle(task_id).await.expect("bundle");
    assert!(bundle
        .open_suspensions
        .iter()
        .any(|s| s.pause_reason == PauseReason::BudgetExhausted));
}

#[tokio::test]
async fn init_project_scaffolds_minimal_md_standard_and_export_report_renders_truth() {
    let temp = tempfile::tempdir().expect("tempdir");
    let repo = temp.path().join("proj");
    tokio::fs::create_dir_all(&repo).await.expect("mkdir");

    let written = scaffold_project(&repo, false).expect("scaffold");
    assert_eq!(written.len(), 5);
    assert!(repo.join("AGENTS.md").exists());
    assert!(repo.join("docs/repository-map.md").exists());
    assert!(repo.join("contracts/README.md").exists());
    assert!(repo.join("contracts/slice-template.md").exists());
    assert!(repo.join(".agent-kernel/roles/README.md").exists());

    // Idempotent second call without force writes 0 files.
    let second = scaffold_project(&repo, false).expect("scaffold idempotent");
    assert!(second.is_empty());

    // Add local override and verify compose_repo_context merges global + repo AGENTS.md + map + override.
    tokio::fs::write(
        repo.join(".agent-kernel/roles/reviewer.md"),
        "LOCAL_REVIEW_OVERRIDE_RULE",
    )
    .await
    .expect("override");
    let policies_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("policies");
    let composed = compose_repo_context(&repo, Some(&policies_dir), SubtaskKind::SemanticReview);
    assert!(composed.contains("Independent Semantic Reviewer"));
    assert!(composed.contains("Repo AGENTS.md"));
    assert!(composed.contains("Repository Map"));
    assert!(composed.contains("LOCAL_REVIEW_OVERRIDE_RULE"));

    // Export deterministic markdown reports from DB truth.
    let (_db_file, store) = setup_store().await;
    store
        .create_task(
            "t-exp",
            "Build auth slice",
            "base-sha-1",
            vec!["src/".into()],
            vec!["auth enforced".into()],
            serde_json::json!({}),
            3,
        )
        .await
        .expect("create_task");
    store
        .record_handoff_audit(&HandoffAuditRecord {
            id: uuid::Uuid::new_v4().to_string(),
            task_id: "t-exp".into(),
            subtask_id: "impl".into(),
            handoff_no: 1,
            from_slot_id: "codex-local".into(),
            to_slot_id: Some("antigravity-local".into()),
            wip_kind: WipKind::DirtyWip,
            base_sha: "base-sha-1".into(),
            wip_ref: "refs/agent-kernel/wip/t-exp/impl/1".into(),
            wip_sha: "wip-sha-1".into(),
            reason: "window_exhausted".into(),
            deterministic_facts: serde_json::json!({}),
            distilled_summary: None,
            raw_log_path: None,
            created_at: Utc::now(),
        })
        .await
        .expect("record audit");

    let bundle = store.build_handoff_bundle("t-exp").await.expect("bundle");
    let audits = store
        .list_handoff_audits("t-exp", "impl")
        .await
        .expect("audits");
    let out_dir = temp.path().join("reports");
    let (h_path, a_path) = export_markdown_reports(&bundle, &audits, &out_dir).expect("export");
    let h_txt = tokio::fs::read_to_string(h_path).await.expect("read h");
    let a_txt = tokio::fs::read_to_string(a_path).await.expect("read a");
    assert!(h_txt.contains("Build auth slice"));
    assert!(a_txt.contains("codex-local"));
    assert!(a_txt.contains("refs/agent-kernel/wip/t-exp/impl/1"));
}
