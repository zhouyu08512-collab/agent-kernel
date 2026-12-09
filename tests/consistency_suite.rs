use std::sync::Arc;

use chrono::Utc;
use tempfile::NamedTempFile;

use agent_kernel::domain::{
    ApprovalKind, ApprovalRecord, CandidateArtifact, EvidenceStatus, HaltReason, KernelError,
    PauseReason, SourcedClaim, SuspensionRecord, TaskStage, VerificationEvidence, VerificationKind,
    VerificationMode,
};
use agent_kernel::store::postgres::PgStore;
use agent_kernel::store::sqlite::SqliteStore;
use agent_kernel::store::KernelStore;
use agent_kernel::verifier::IndependentVerifier;

async fn run_consistency_invariants(store: Arc<dyn KernelStore>) {
    store.migrate().await.expect("migrate");

    let task_id = format!("task-{}", uuid::Uuid::new_v4());
    let (task, spec1) = store
        .create_task(
            &task_id,
            "Export rows matching active filter",
            "sha-base-0",
            vec!["src/export.rs".into()],
            vec!["must export all matching rows".into()],
            serde_json::json!({"mode": "strict"}),
            2,
        )
        .await
        .expect("create_task");
    assert_eq!(task.current_spec_rev, 1);
    assert_eq!(spec1.spec_rev, 1);

    // 1. Lease fencing: Agent A acquires epoch 1, Agent B forces takeover -> epoch 2.
    let lease_a = store
        .acquire_or_takeover_lease(&task_id, "agent-a", 300, false)
        .await
        .expect("lease_a");
    assert_eq!(lease_a.epoch, 1);

    let lease_b = store
        .acquire_or_takeover_lease(&task_id, "agent-b", 300, true)
        .await
        .expect("lease_b");
    assert_eq!(lease_b.epoch, 2);

    // Agent A with stale lease_epoch=1 MUST be rejected on stage transition & candidate submission.
    let stale_transition = store
        .transition_stage(&task_id, 1, lease_a.epoch, TaskStage::Executing)
        .await;
    assert!(matches!(
        stale_transition,
        Err(KernelError::StaleLease {
            expected: 1,
            actual: 2
        })
    ));

    let stale_cand = store
        .submit_candidate(
            CandidateArtifact {
                id: uuid::Uuid::new_v4().to_string(),
                task_id: task_id.clone(),
                spec_rev: 1,
                subtask_id: "sub-1".into(),
                worker_id: "agent-a".into(),
                base_sha: "sha-base-0".into(),
                candidate_sha: "sha-cand-a".into(),
                combined_tree_sha: None,
                claims: vec![],
                created_at: Utc::now(),
            },
            lease_a.epoch,
        )
        .await;
    assert!(matches!(
        stale_cand,
        Err(KernelError::StaleLease {
            expected: 1,
            actual: 2
        })
    ));

    // 2. SuspensionRecord exact resume cursor & approval binding + spec revision cascade invalidation.
    let susp = SuspensionRecord {
        id: uuid::Uuid::new_v4().to_string(),
        task_id: task_id.clone(),
        pause_reason: PauseReason::VerificationJudgment,
        resume_stage: TaskStage::Verifying,
        bound_spec_rev: 1,
        bound_candidate_sha: Some("sha-cand-b".into()),
        bound_effect_id: None,
        options_json: serde_json::json!({"choices": ["accept", "reject"]}),
        resolved_at: None,
        resolution_json: None,
        created_at: Utc::now(),
    };
    store
        .suspend_task(susp.clone(), lease_b.epoch)
        .await
        .expect("suspend_task");

    let app_id = uuid::Uuid::new_v4().to_string();
    store
        .record_approval(ApprovalRecord {
            id: app_id.clone(),
            task_id: task_id.clone(),
            approval_kind: ApprovalKind::ReleaseMerge,
            bound_spec_rev: 1,
            bound_target_sha: Some("sha-cand-b".into()),
            bound_effect_id: None,
            approver: "reviewer".into(),
            approved_at: Utc::now(),
            invalidated_reason: None,
        })
        .await
        .expect("record_approval");

    // Approval must reject mismatched target SHA even on same spec_rev.
    let wrong_sha_app = store
        .verify_valid_approval(&app_id, 1, Some("sha-different"), None)
        .await;
    assert!(matches!(
        wrong_sha_app,
        Err(KernelError::ApprovalMismatch(_))
    ));

    // Valid approval matches exact spec_rev=1 and sha-cand-b.
    store
        .verify_valid_approval(&app_id, 1, Some("sha-cand-b"), None)
        .await
        .expect("valid approval");

    // Record both a Hermetic Pass and a NonHermeticRuntime Pass on sha-cand-b.
    let digest = IndependentVerifier::compute_input_digest("sha-cand-b", "o-hash-1", "env-1");
    store
        .record_verification(VerificationEvidence {
            id: uuid::Uuid::new_v4().to_string(),
            task_id: task_id.clone(),
            spec_rev: 1,
            verified_sha: "sha-cand-b".into(),
            base_sha: "sha-base-0".into(),
            env_lock_hash: "env-1".into(),
            oracle_id: "unit-hermetic".into(),
            oracle_hash: "o-hash-1".into(),
            is_release_gate: true,
            mode: VerificationMode::NewCapabilityContract,
            kind: VerificationKind::Hermetic {
                input_digest: digest.clone(),
            },
            status: EvidenceStatus::Pass,
            summary: "ok".into(),
            artifact_log_path: None,
            created_at: Utc::now(),
        })
        .await
        .expect("record hermetic");

    store
        .record_verification(VerificationEvidence {
            id: uuid::Uuid::new_v4().to_string(),
            task_id: task_id.clone(),
            spec_rev: 1,
            verified_sha: "sha-cand-b".into(),
            base_sha: "sha-base-0".into(),
            env_lock_hash: "env-1".into(),
            oracle_id: "live-runtime".into(),
            oracle_hash: "o-hash-2".into(),
            is_release_gate: true,
            mode: VerificationMode::NewCapabilityContract,
            kind: VerificationKind::NonHermeticRuntime {
                observed_target: "staging-api".into(),
                observed_at: Utc::now(),
                preconditions: "flag_v2=on".into(),
            },
            status: EvidenceStatus::Pass,
            summary: "ok on staging".into(),
            artifact_log_path: None,
            created_at: Utc::now(),
        })
        .await
        .expect("record non-hermetic");

    // Hermetic lookup finds the hermetic Pass, NEVER the NonHermeticRuntime Pass.
    assert!(store
        .find_reusable_hermetic_evidence(
            "sha-cand-b",
            "unit-hermetic",
            "o-hash-1",
            "env-1",
            &digest
        )
        .await
        .expect("lookup hermetic")
        .is_some());
    let nh_digest = IndependentVerifier::compute_input_digest("sha-cand-b", "o-hash-2", "env-1");
    assert!(store
        .find_reusable_hermetic_evidence(
            "sha-cand-b",
            "live-runtime",
            "o-hash-2",
            "env-1",
            &nh_digest
        )
        .await
        .expect("lookup non-hermetic")
        .is_none());

    // Revise spec to rev 2 -> cascades stale verifications, invalidates rev 1 approval, blocks rev 1 suspension resolution.
    let spec2 = store
        .revise_spec(
            &task_id,
            lease_b.epoch,
            None,
            vec!["src/export.rs".into()],
            vec!["must export all matching rows".into(), "no PII".into()],
            serde_json::json!({"mode": "strict", "pii": false}),
        )
        .await
        .expect("revise_spec");
    assert_eq!(spec2.spec_rev, 2);

    let old_app_check = store
        .verify_valid_approval(&app_id, 2, Some("sha-cand-b"), None)
        .await;
    assert!(matches!(
        old_app_check,
        Err(KernelError::ApprovalMismatch(_))
    ));

    let old_susp_resolve = store
        .resolve_suspension(&susp.id, serde_json::json!({"choice": "accept"}))
        .await;
    assert!(matches!(
        old_susp_resolve,
        Err(KernelError::SpecRevisionMismatch {
            expected: 1,
            actual: 2
        })
    ));

    let bundle = store.build_handoff_bundle(&task_id).await.expect("handoff");
    assert!(bundle.valid_verifications.is_empty());
    assert_eq!(bundle.stale_verifications.len(), 2);
    assert!(bundle.active_approvals.is_empty());

    // New suspension bound to spec_rev=2 resolves cleanly and preserves exact resume_stage.
    let susp2 = SuspensionRecord {
        id: uuid::Uuid::new_v4().to_string(),
        task_id: task_id.clone(),
        pause_reason: PauseReason::AmbiguityDisambiguation,
        resume_stage: TaskStage::ContractConverged,
        bound_spec_rev: 2,
        bound_candidate_sha: None,
        bound_effect_id: None,
        options_json: serde_json::json!({"a": 1, "b": 2}),
        resolved_at: None,
        resolution_json: None,
        created_at: Utc::now(),
    };
    store
        .suspend_task(susp2.clone(), lease_b.epoch)
        .await
        .expect("suspend rev2");
    let resolved = store
        .resolve_suspension(&susp2.id, serde_json::json!({"choice": "a"}))
        .await
        .expect("resolve rev2");
    assert_eq!(resolved.resume_stage, TaskStage::ContractConverged);

    // Candidate submitted on spec_rev=2 preserves SourcedClaim pointers.
    store
        .submit_candidate(
            CandidateArtifact {
                id: uuid::Uuid::new_v4().to_string(),
                task_id: task_id.clone(),
                spec_rev: 2,
                subtask_id: "sub-2".into(),
                worker_id: "agent-b".into(),
                base_sha: "sha-base-0".into(),
                candidate_sha: "sha-cand-b2".into(),
                combined_tree_sha: None,
                claims: vec![SourcedClaim {
                    id: "c1".into(),
                    claim: "verified query filter".into(),
                    source_ref: "src/export.rs#L12".into(),
                    applicable_sha: "sha-base-0".into(),
                    repro_cmd: Some("cargo test".into()),
                    refuted_by: None,
                }],
                created_at: Utc::now(),
            },
            lease_b.epoch,
        )
        .await
        .expect("submit rev2 candidate");

    // 3. Budget halt check: max attempts = 2; 1st and 2nd succeed, 3rd halts with BudgetExhausted.
    store
        .record_attempt_or_halt(&task_id, lease_b.epoch)
        .await
        .expect("attempt 1");
    store
        .record_attempt_or_halt(&task_id, lease_b.epoch)
        .await
        .expect("attempt 2");
    let over = store.record_attempt_or_halt(&task_id, lease_b.epoch).await;
    assert!(matches!(over, Err(KernelError::BudgetExhausted)));

    let halted_task = store.get_task(&task_id).await.expect("get halted task");
    assert_eq!(
        halted_task.stage,
        TaskStage::Halted {
            reason: HaltReason::BudgetExhausted
        }
    );
}

#[tokio::test]
async fn sqlite_consistency_suite() {
    let db_file = NamedTempFile::new().expect("temp sqlite file");
    let url = format!("sqlite://{}", db_file.path().display());
    let store = Arc::new(SqliteStore::connect(&url).await.expect("connect sqlite"));
    run_consistency_invariants(store).await;
}

#[tokio::test]
async fn postgres_consistency_suite_if_configured() {
    let Ok(url) = std::env::var("DATABASE_URL") else {
        eprintln!("Skipping postgres_consistency_suite_if_configured (DATABASE_URL not set)");
        return;
    };
    let store = Arc::new(PgStore::connect(&url).await.expect("connect postgres"));
    run_consistency_invariants(store).await;
}
