use std::sync::Arc;

use async_trait::async_trait;
use chrono::Utc;

use crate::domain::{
    EffectIntent, EffectState, KernelError, PauseReason, Result, SuspensionRecord, TaskStage,
};
use crate::store::KernelStore;
use crate::verifier::IndependentVerifier;

/// Credentials owned exclusively by the physically isolated EffectBroker process.
/// AgentWorker subprocesses NEVER receive this struct or its secrets.
#[derive(Debug, Clone)]
pub struct BrokerCredentials {
    pub service_name: String,
    pub bearer_token: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoteStatus {
    Executed(serde_json::Value),
    NotFound,
    QueryUnsupported,
}

#[async_trait]
pub trait ExternalTarget: Send + Sync {
    async fn query_status(
        &self,
        creds: &BrokerCredentials,
        idempotency_key: &str,
    ) -> Result<RemoteStatus>;

    async fn execute(
        &self,
        creds: &BrokerCredentials,
        intent: &EffectIntent,
    ) -> Result<serde_json::Value>;
}

/// Optional test hook allowing deterministic fault injection (e.g. simulating
/// a process crash after remote execution succeeds but before local receipt persistence).
#[async_trait]
pub trait CrashFaultHook: Send + Sync {
    async fn after_remote_before_receipt(&self, intent: &EffectIntent) -> Result<()>;
}

pub struct EffectBroker {
    store: Arc<dyn KernelStore>,
    verifier: IndependentVerifier,
    creds: BrokerCredentials,
}

impl EffectBroker {
    pub fn new(store: Arc<dyn KernelStore>, creds: BrokerCredentials) -> Self {
        let verifier = IndependentVerifier::new(store.clone());
        Self {
            store,
            verifier,
            creds,
        }
    }

    /// Executes an approved external effect with write-ahead intent persistence,
    /// strict approval & release-gate verification, and automatic crash-before-receipt
    /// reconciliation.
    #[allow(clippy::too_many_arguments)]
    pub async fn execute_effect(
        &self,
        intent: EffectIntent,
        lease_epoch: i64,
        required_gate_oracles: &[String],
        target: &dyn ExternalTarget,
        fault_hook: Option<&dyn CrashFaultHook>,
    ) -> Result<EffectIntent> {
        let task = self.store.get_task(&intent.task_id).await?;
        if task.lease_epoch != lease_epoch {
            return Err(KernelError::StaleLease {
                expected: lease_epoch,
                actual: task.lease_epoch,
            });
        }
        if task.current_spec_rev != intent.spec_rev {
            return Err(KernelError::SpecRevisionMismatch {
                expected: intent.spec_rev,
                actual: task.current_spec_rev,
            });
        }

        let approval_id = intent.approval_id.as_deref().ok_or_else(|| {
            KernelError::ApprovalMismatch("external effect requires an explicit approval_id".into())
        })?;
        self.store
            .verify_valid_approval(
                approval_id,
                task.current_spec_rev,
                Some(&intent.target_sha),
                Some(&intent.effect_id),
            )
            .await?;

        let gate = self
            .verifier
            .evaluate_release_gate(
                &intent.task_id,
                task.current_spec_rev,
                &task.base_sha,
                &intent.target_sha,
                required_gate_oracles,
            )
            .await?;
        if !gate.passed {
            return Err(KernelError::GateNotSatisfied(gate.reasons.join("; ")));
        }

        // Step 1: Write-ahead persist intent + stable business idempotency_key BEFORE remote call.
        let mut persisted = intent;
        persisted.state = EffectState::IntentPersisted;
        self.store
            .persist_effect_intent(persisted.clone(), lease_epoch)
            .await?;

        // Step 2: Mark InFlight before calling remote system.
        self.store
            .update_effect_state(&persisted.effect_id, EffectState::InFlight)
            .await?;

        // Step 3: Execute against external target using broker-only credentials.
        match target.execute(&self.creds, &persisted).await {
            Ok(receipt) => {
                if let Some(hook) = fault_hook {
                    hook.after_remote_before_receipt(&persisted).await?;
                }
                self.store
                    .update_effect_state(&persisted.effect_id, EffectState::Succeeded { receipt })
                    .await
            }
            Err(_) => {
                // Outcome is unknown (timeout/network drop): NEVER blindly retry.
                self.store
                    .update_effect_state(
                        &persisted.effect_id,
                        EffectState::UnknownAwaitingReconcile,
                    )
                    .await?;
                self.reconcile_effect(&persisted.effect_id, lease_epoch, target)
                    .await
            }
        }
    }

    /// Reconciles an interrupted or timed-out external effect:
    /// 1. If target supports status query, queries by `idempotency_key` first.
    ///    - If already executed: records `Succeeded` WITHOUT re-executing.
    ///    - If not found AND `supports_idempotent_retry`: retries safely once.
    /// 2. If target supports neither query nor idempotent retry: enters
    ///    `UnknownAwaitingDecision` and creates a `SuspensionRecord` for human resolution.
    pub async fn reconcile_effect(
        &self,
        effect_id: &str,
        lease_epoch: i64,
        target: &dyn ExternalTarget,
    ) -> Result<EffectIntent> {
        let intent = self.store.get_effect(effect_id).await?;
        match intent.state {
            EffectState::Succeeded { .. } | EffectState::Aborted { .. } => return Ok(intent),
            _ => {}
        }

        if intent.supports_reconcile_query {
            match target
                .query_status(&self.creds, &intent.idempotency_key)
                .await?
            {
                RemoteStatus::Executed(receipt) => {
                    return self
                        .store
                        .update_effect_state(effect_id, EffectState::Succeeded { receipt })
                        .await;
                }
                RemoteStatus::NotFound => {
                    if intent.supports_idempotent_retry {
                        let receipt = target.execute(&self.creds, &intent).await?;
                        return self
                            .store
                            .update_effect_state(effect_id, EffectState::Succeeded { receipt })
                            .await;
                    }
                    let reason = "remote query reported NotFound, but action does not allow safe automatic retry".to_string();
                    return self
                        .suspend_unknown_effect(&intent, lease_epoch, reason)
                        .await;
                }
                RemoteStatus::QueryUnsupported => {}
            }
        }

        if intent.supports_idempotent_retry {
            let receipt = target.execute(&self.creds, &intent).await?;
            return self
                .store
                .update_effect_state(effect_id, EffectState::Succeeded { receipt })
                .await;
        }

        let reason = format!(
            "effect '{}' on '{}' is in unknown outcome and target supports neither reconcile query nor idempotent retry",
            intent.effect_id, intent.target_system
        );
        self.suspend_unknown_effect(&intent, lease_epoch, reason)
            .await
    }

    async fn suspend_unknown_effect(
        &self,
        intent: &EffectIntent,
        lease_epoch: i64,
        reason: String,
    ) -> Result<EffectIntent> {
        let updated = self
            .store
            .update_effect_state(
                &intent.effect_id,
                EffectState::UnknownAwaitingDecision {
                    reason: reason.clone(),
                },
            )
            .await?;

        let susp = SuspensionRecord {
            id: uuid::Uuid::new_v4().to_string(),
            task_id: intent.task_id.clone(),
            pause_reason: PauseReason::UnknownEffectResolution,
            resume_stage: TaskStage::CandidateVerified,
            bound_spec_rev: intent.spec_rev,
            bound_candidate_sha: Some(intent.target_sha.clone()),
            bound_effect_id: Some(intent.effect_id.clone()),
            options_json: serde_json::json!({
                "reason": reason,
                "actions": ["confirm_executed_manually", "abort_effect", "authorize_manual_retry"]
            }),
            resolved_at: None,
            resolution_json: None,
            created_at: Utc::now(),
        };
        self.store.suspend_task(susp, lease_epoch).await?;
        Ok(updated)
    }
}
