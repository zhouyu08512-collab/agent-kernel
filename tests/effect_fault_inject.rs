use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use chrono::Utc;
use tempfile::NamedTempFile;
use tokio::sync::Mutex;

use agent_kernel::domain::{
    ApprovalKind, ApprovalRecord, EffectIntent, EffectState, EvidenceStatus, KernelError,
    PauseReason, Result, VerificationEvidence, VerificationKind, VerificationMode,
};
use agent_kernel::effect_broker::{
    BrokerCredentials, CrashFaultHook, EffectBroker, ExternalTarget, RemoteStatus,
};
use agent_kernel::store::sqlite::SqliteStore;
use agent_kernel::store::KernelStore;

struct MockQueryableTarget {
    executed: Mutex<HashMap<String, serde_json::Value>>,
    exec_count: Mutex<usize>,
}

#[async_trait]
impl ExternalTarget for MockQueryableTarget {
    async fn query_status(
        &self,
        _creds: &BrokerCredentials,
        idempotency_key: &str,
    ) -> Result<RemoteStatus> {
        let guard = self.executed.lock().await;
        match guard.get(idempotency_key) {
            Some(receipt) => Ok(RemoteStatus::Executed(receipt.clone())),
            None => Ok(RemoteStatus::NotFound),
        }
    }

    async fn execute(
        &self,
        _creds: &BrokerCredentials,
        intent: &EffectIntent,
    ) -> Result<serde_json::Value> {
        let mut cnt = self.exec_count.lock().await;
        *cnt += 1;
        let receipt = serde_json::json!({ "call_no": *cnt, "key": intent.idempotency_key });
        self.executed
            .lock()
            .await
            .insert(intent.idempotency_key.clone(), receipt.clone());
        Ok(receipt)
    }
}

struct CrashAfterRemoteBeforeReceipt;

#[async_trait]
impl CrashFaultHook for CrashAfterRemoteBeforeReceipt {
    async fn after_remote_before_receipt(&self, _intent: &EffectIntent) -> Result<()> {
        Err(KernelError::EffectError(
            "simulated crash before receipt persisted".into(),
        ))
    }
}

struct MockUnqueryableTimeoutTarget {
    exec_count: Mutex<usize>,
}

#[async_trait]
impl ExternalTarget for MockUnqueryableTimeoutTarget {
    async fn query_status(
        &self,
        _creds: &BrokerCredentials,
        _idempotency_key: &str,
    ) -> Result<RemoteStatus> {
        Ok(RemoteStatus::QueryUnsupported)
    }

    async fn execute(
        &self,
        _creds: &BrokerCredentials,
        _intent: &EffectIntent,
    ) -> Result<serde_json::Value> {
        let mut cnt = self.exec_count.lock().await;
        *cnt += 1;
        Err(KernelError::EffectError("gateway timeout (504)".into()))
    }
}

async fn setup_verified_task(
    store: &Arc<SqliteStore>,
    task_id: &str,
    target_sha: &str,
    effect_id: &str,
) -> (i64, String) {
    store.migrate().await.expect("migrate");
    store
        .create_task(
            task_id,
            "Deploy verified release",
            "base-0",
            vec!["deploy.yaml".into()],
            vec![],
            serde_json::json!({}),
            3,
        )
        .await
        .expect("create_task");
    let lease = store
        .acquire_or_takeover_lease(task_id, "broker-runner", 300, false)
        .await
        .expect("lease");

    store
        .record_verification(VerificationEvidence {
            id: uuid::Uuid::new_v4().to_string(),
            task_id: task_id.into(),
            spec_rev: 1,
            verified_sha: target_sha.into(),
            base_sha: "base-0".into(),
            env_lock_hash: "env-1".into(),
            oracle_id: "release-check".into(),
            oracle_hash: "oh-1".into(),
            is_release_gate: true,
            mode: VerificationMode::NewCapabilityContract,
            kind: VerificationKind::Hermetic {
                input_digest: "d1".into(),
            },
            status: EvidenceStatus::Pass,
            summary: "ok".into(),
            artifact_log_path: None,
            created_at: Utc::now(),
        })
        .await
        .expect("record verification");

    let approval_id = uuid::Uuid::new_v4().to_string();
    store
        .record_approval(ApprovalRecord {
            id: approval_id.clone(),
            task_id: task_id.into(),
            approval_kind: ApprovalKind::ExternalEffect,
            bound_spec_rev: 1,
            bound_target_sha: Some(target_sha.into()),
            bound_effect_id: Some(effect_id.into()),
            approver: "human-ops".into(),
            approved_at: Utc::now(),
            invalidated_reason: None,
        })
        .await
        .expect("record approval");

    (lease.epoch, approval_id)
}

#[tokio::test]
async fn crash_before_receipt_reconciles_with_zero_duplicate_execution() {
    let db_file = NamedTempFile::new().expect("temp db");
    let store = Arc::new(
        SqliteStore::connect(&format!("sqlite://{}", db_file.path().display()))
            .await
            .expect("connect"),
    );

    let task_id = "task-eff-1";
    let target_sha = "combined-sha-1";
    let effect_id = "eff-1";
    let (epoch, approval_id) = setup_verified_task(&store, task_id, target_sha, effect_id).await;

    let target = MockQueryableTarget {
        executed: Mutex::new(HashMap::new()),
        exec_count: Mutex::new(0),
    };
    let broker = EffectBroker::new(
        store.clone(),
        BrokerCredentials {
            service_name: "notifier".into(),
            bearer_token: "secret".into(),
        },
    );

    let intent = EffectIntent {
        effect_id: effect_id.into(),
        task_id: task_id.into(),
        spec_rev: 1,
        target_sha: target_sha.into(),
        target_system: "notifier".into(),
        action_type: "send_webhook".into(),
        idempotency_key: "biz-req-2026-001".into(),
        supports_idempotent_retry: false,
        supports_reconcile_query: true,
        state: EffectState::IntentPersisted,
        approval_id: Some(approval_id),
        created_at: Utc::now(),
        updated_at: Utc::now(),
    };

    // Simulate process crash right after remote execution succeeded, before local receipt saved.
    let res = broker
        .execute_effect(
            intent,
            epoch,
            &["release-check".into()],
            &target,
            Some(&CrashAfterRemoteBeforeReceipt),
        )
        .await;
    assert!(res.is_err());

    let in_flight = store.get_effect(effect_id).await.expect("get_effect");
    assert_eq!(in_flight.state, EffectState::InFlight);

    // New restarted broker takes over and reconciles: queries remote first, finds receipt, does NOT re-execute!
    let lease2 = store
        .acquire_or_takeover_lease(task_id, "broker-restarted", 300, true)
        .await
        .expect("lease2");
    let reconciled = broker
        .reconcile_effect(effect_id, lease2.epoch, &target)
        .await
        .expect("reconcile");

    assert!(matches!(reconciled.state, EffectState::Succeeded { .. }));
    assert_eq!(
        *target.exec_count.lock().await,
        1,
        "remote action MUST execute strictly once"
    );
}

#[tokio::test]
async fn unqueryable_non_idempotent_timeout_pauses_for_human_decision() {
    let db_file = NamedTempFile::new().expect("temp db");
    let store = Arc::new(
        SqliteStore::connect(&format!("sqlite://{}", db_file.path().display()))
            .await
            .expect("connect"),
    );

    let task_id = "task-eff-2";
    let target_sha = "combined-sha-2";
    let effect_id = "eff-2";
    let (epoch, approval_id) = setup_verified_task(&store, task_id, target_sha, effect_id).await;

    let target = MockUnqueryableTimeoutTarget {
        exec_count: Mutex::new(0),
    };
    let broker = EffectBroker::new(
        store.clone(),
        BrokerCredentials {
            service_name: "legacy-sms".into(),
            bearer_token: "secret".into(),
        },
    );

    let intent = EffectIntent {
        effect_id: effect_id.into(),
        task_id: task_id.into(),
        spec_rev: 1,
        target_sha: target_sha.into(),
        target_system: "legacy-sms".into(),
        action_type: "send_sms".into(),
        idempotency_key: "sms-001".into(),
        supports_idempotent_retry: false,
        supports_reconcile_query: false,
        state: EffectState::IntentPersisted,
        approval_id: Some(approval_id),
        created_at: Utc::now(),
        updated_at: Utc::now(),
    };

    let out = broker
        .execute_effect(intent, epoch, &["release-check".into()], &target, None)
        .await
        .expect("returns UnknownAwaitingDecision cleanly");

    assert!(matches!(
        out.state,
        EffectState::UnknownAwaitingDecision { .. }
    ));
    assert_eq!(
        *target.exec_count.lock().await,
        1,
        "must NOT blindly retry non-idempotent unqueryable target"
    );

    let bundle = store.build_handoff_bundle(task_id).await.expect("handoff");
    assert_eq!(bundle.open_suspensions.len(), 1);
    assert_eq!(
        bundle.open_suspensions[0].pause_reason,
        PauseReason::UnknownEffectResolution
    );
    assert_eq!(
        bundle.open_suspensions[0].bound_effect_id.as_deref(),
        Some(effect_id)
    );
}
