pub mod postgres;
pub mod sqlite;

use async_trait::async_trait;

use crate::domain::{
    ApprovalRecord, CandidateArtifact, EffectIntent, EffectState, HandoffBundle, Lease, Result,
    SpecRevision, SuspensionRecord, Task, TaskStage, VerificationEvidence,
};

#[async_trait]
pub trait KernelStore: Send + Sync {
    async fn migrate(&self) -> Result<()>;

    #[allow(clippy::too_many_arguments)]
    async fn create_task(
        &self,
        task_id: &str,
        raw_user_prompt: &str,
        base_sha: &str,
        allowed_scope: Vec<String>,
        invariants: Vec<String>,
        contract_json: serde_json::Value,
        budget_max_attempts: i64,
    ) -> Result<(Task, SpecRevision)>;

    async fn get_task(&self, task_id: &str) -> Result<Task>;

    async fn get_latest_spec(&self, task_id: &str) -> Result<SpecRevision>;

    async fn acquire_or_takeover_lease(
        &self,
        task_id: &str,
        holder_id: &str,
        ttl_secs: i64,
        force_takeover: bool,
    ) -> Result<Lease>;

    #[allow(clippy::too_many_arguments)]
    async fn revise_spec(
        &self,
        task_id: &str,
        expected_lease_epoch: i64,
        new_raw_prompt: Option<String>,
        allowed_scope: Vec<String>,
        invariants: Vec<String>,
        contract_json: serde_json::Value,
    ) -> Result<SpecRevision>;

    async fn update_base_sha(
        &self,
        task_id: &str,
        expected_lease_epoch: i64,
        new_base_sha: &str,
    ) -> Result<Task>;

    async fn transition_stage(
        &self,
        task_id: &str,
        expected_spec_rev: i64,
        expected_lease_epoch: i64,
        new_stage: TaskStage,
    ) -> Result<Task>;

    async fn record_attempt_or_halt(
        &self,
        task_id: &str,
        expected_lease_epoch: i64,
    ) -> Result<Task>;

    async fn suspend_task(
        &self,
        record: SuspensionRecord,
        expected_lease_epoch: i64,
    ) -> Result<SuspensionRecord>;

    async fn resolve_suspension(
        &self,
        suspension_id: &str,
        resolution_json: serde_json::Value,
    ) -> Result<SuspensionRecord>;

    async fn submit_candidate(
        &self,
        candidate: CandidateArtifact,
        expected_lease_epoch: i64,
    ) -> Result<CandidateArtifact>;

    async fn list_candidates(
        &self,
        task_id: &str,
        spec_rev: Option<i64>,
    ) -> Result<Vec<CandidateArtifact>>;

    async fn record_verification(
        &self,
        evidence: VerificationEvidence,
    ) -> Result<VerificationEvidence>;

    async fn list_verifications(
        &self,
        task_id: &str,
        verified_sha: Option<&str>,
    ) -> Result<Vec<VerificationEvidence>>;

    async fn find_reusable_hermetic_evidence(
        &self,
        verified_sha: &str,
        oracle_id: &str,
        oracle_hash: &str,
        env_lock_hash: &str,
        input_digest: &str,
    ) -> Result<Option<VerificationEvidence>>;

    async fn record_approval(&self, approval: ApprovalRecord) -> Result<ApprovalRecord>;

    async fn verify_valid_approval(
        &self,
        approval_id: &str,
        expected_spec_rev: i64,
        expected_target_sha: Option<&str>,
        expected_effect_id: Option<&str>,
    ) -> Result<ApprovalRecord>;

    async fn persist_effect_intent(
        &self,
        intent: EffectIntent,
        expected_lease_epoch: i64,
    ) -> Result<EffectIntent>;

    async fn update_effect_state(
        &self,
        effect_id: &str,
        new_state: EffectState,
    ) -> Result<EffectIntent>;

    async fn get_effect(&self, effect_id: &str) -> Result<EffectIntent>;

    async fn list_pending_or_unknown_effects(&self, task_id: &str) -> Result<Vec<EffectIntent>>;

    async fn build_handoff_bundle(&self, task_id: &str) -> Result<HandoffBundle>;
}
