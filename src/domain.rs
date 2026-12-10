use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use thiserror::Error;

pub type Result<T> = std::result::Result<T, KernelError>;

#[derive(Debug, Error)]
pub enum KernelError {
    #[error("resource not found: {0}")]
    NotFound(String),

    #[error("stale lease: expected epoch {expected}, actual {actual}")]
    StaleLease { expected: i64, actual: i64 },

    #[error("lease held by '{holder}' until {expires_at}")]
    LeaseHeld {
        holder: String,
        expires_at: DateTime<Utc>,
    },

    #[error("spec revision mismatch: expected {expected}, actual {actual}")]
    SpecRevisionMismatch { expected: i64, actual: i64 },

    #[error("approval mismatch: {0}")]
    ApprovalMismatch(String),

    #[error("task budget exhausted")]
    BudgetExhausted,

    #[error("release gate not satisfied: {0}")]
    GateNotSatisfied(String),

    #[error("git error: {0}")]
    GitError(String),

    #[error("store error: {0}")]
    StoreError(String),

    #[error("effect error: {0}")]
    EffectError(String),

    #[error("worker error: {0}")]
    WorkerError(String),

    #[error("quota exhausted: {0}")]
    QuotaExhausted(String),

    #[error("no eligible provider slot: {0}")]
    NoEligibleSlot(String),

    #[error("subtask handoff limit reached (max_handoffs={max_handoffs})")]
    HandoffLimitReached { max_handoffs: usize },

    #[error("worker stalled: subtask '{subtask_id}' idle for {idle_secs}s")]
    WorkerStalled { subtask_id: String, idle_secs: u64 },

    #[error("network offline: {0}")]
    NetworkOffline(String),

    #[error("policy violation: {0}")]
    PolicyViolation(String),
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "stage", rename_all = "snake_case")]
pub enum TaskStage {
    Investigating,
    ContractConverged,
    Executing,
    WaitingNetwork,
    Combining,
    Verifying,
    CandidateVerified,
    Merged,
    Deployed,
    Halted { reason: HaltReason },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum HaltReason {
    BudgetExhausted,
    MaxAttemptsReached,
    NoProgress,
    Cancelled,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PauseReason {
    AmbiguityDisambiguation,
    VerificationJudgment,
    GateRuleChangeReview,
    ExternalEffectAuthorization,
    UnknownEffectResolution,
    BudgetExhausted,
    QuotaHandoffLimitReached,
    QuotaStrictWait,
    NetworkOffline,
}

impl PauseReason {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::AmbiguityDisambiguation => "ambiguity_disambiguation",
            Self::VerificationJudgment => "verification_judgment",
            Self::GateRuleChangeReview => "gate_rule_change_review",
            Self::ExternalEffectAuthorization => "external_effect_authorization",
            Self::UnknownEffectResolution => "unknown_effect_resolution",
            Self::BudgetExhausted => "budget_exhausted",
            Self::QuotaHandoffLimitReached => "quota_handoff_limit_reached",
            Self::QuotaStrictWait => "quota_strict_wait",
            Self::NetworkOffline => "network_offline",
        }
    }

    pub fn from_str_checked(s: &str) -> Result<Self> {
        match s {
            "ambiguity_disambiguation" => Ok(Self::AmbiguityDisambiguation),
            "verification_judgment" => Ok(Self::VerificationJudgment),
            "gate_rule_change_review" => Ok(Self::GateRuleChangeReview),
            "external_effect_authorization" => Ok(Self::ExternalEffectAuthorization),
            "unknown_effect_resolution" => Ok(Self::UnknownEffectResolution),
            "budget_exhausted" => Ok(Self::BudgetExhausted),
            "quota_handoff_limit_reached" => Ok(Self::QuotaHandoffLimitReached),
            "quota_strict_wait" => Ok(Self::QuotaStrictWait),
            "network_offline" => Ok(Self::NetworkOffline),
            other => Err(KernelError::StoreError(format!(
                "unknown pause_reason '{other}'"
            ))),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Task {
    pub id: String,
    pub stage: TaskStage,
    pub current_spec_rev: i64,
    pub lease_holder: Option<String>,
    pub lease_epoch: i64,
    pub lease_expires_at: Option<DateTime<Utc>>,
    pub base_sha: String,
    pub budget_max_attempts: i64,
    pub attempts_used: i64,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Lease {
    pub task_id: String,
    pub holder: String,
    pub epoch: i64,
    pub expires_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SpecRevision {
    pub task_id: String,
    pub spec_rev: i64,
    pub raw_user_prompt: String,
    pub allowed_scope: Vec<String>,
    pub invariants: Vec<String>,
    pub contract_json: serde_json::Value,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SuspensionRecord {
    pub id: String,
    pub task_id: String,
    pub pause_reason: PauseReason,
    pub resume_stage: TaskStage,
    pub bound_spec_rev: i64,
    pub bound_candidate_sha: Option<String>,
    pub bound_effect_id: Option<String>,
    pub options_json: serde_json::Value,
    pub resolved_at: Option<DateTime<Utc>>,
    pub resolution_json: Option<serde_json::Value>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SourcedClaim {
    pub id: String,
    pub claim: String,
    pub source_ref: String,
    pub applicable_sha: String,
    pub repro_cmd: Option<String>,
    pub refuted_by: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CandidateArtifact {
    pub id: String,
    pub task_id: String,
    pub spec_rev: i64,
    pub subtask_id: String,
    pub worker_id: String,
    pub base_sha: String,
    pub candidate_sha: String,
    pub combined_tree_sha: Option<String>,
    pub claims: Vec<SourcedClaim>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum VerificationMode {
    BugRepro {
        failed_for_target_reason_on_base: bool,
        base_failure_summary: String,
    },
    NewCapabilityContract,
    MigrationInvariant,
    HumanUxReview,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum VerificationKind {
    Hermetic {
        input_digest: String,
    },
    NonHermeticRuntime {
        observed_target: String,
        observed_at: DateTime<Utc>,
        preconditions: String,
    },
    HumanReview {
        reviewer: String,
        observed_at: DateTime<Utc>,
        notes: String,
    },
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum EvidenceStatus {
    Pass,
    Fail,
    Unverified,
    NeedsHuman,
    Stale,
}

impl EvidenceStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Pass => "pass",
            Self::Fail => "fail",
            Self::Unverified => "unverified",
            Self::NeedsHuman => "needs_human",
            Self::Stale => "stale",
        }
    }

    pub fn from_str_checked(s: &str) -> Result<Self> {
        match s {
            "pass" => Ok(Self::Pass),
            "fail" => Ok(Self::Fail),
            "unverified" => Ok(Self::Unverified),
            "needs_human" => Ok(Self::NeedsHuman),
            "stale" => Ok(Self::Stale),
            other => Err(KernelError::StoreError(format!(
                "unknown evidence status '{other}'"
            ))),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VerificationEvidence {
    pub id: String,
    pub task_id: String,
    pub spec_rev: i64,
    pub verified_sha: String,
    pub base_sha: String,
    pub env_lock_hash: String,
    pub oracle_id: String,
    pub oracle_hash: String,
    pub is_release_gate: bool,
    pub mode: VerificationMode,
    pub kind: VerificationKind,
    pub status: EvidenceStatus,
    pub summary: String,
    pub artifact_log_path: Option<String>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalKind {
    AmbiguityChoice,
    GateRuleChange,
    ReleaseMerge,
    ExternalEffect,
}

impl ApprovalKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::AmbiguityChoice => "ambiguity_choice",
            Self::GateRuleChange => "gate_rule_change",
            Self::ReleaseMerge => "release_merge",
            Self::ExternalEffect => "external_effect",
        }
    }

    pub fn from_str_checked(s: &str) -> Result<Self> {
        match s {
            "ambiguity_choice" => Ok(Self::AmbiguityChoice),
            "gate_rule_change" => Ok(Self::GateRuleChange),
            "release_merge" => Ok(Self::ReleaseMerge),
            "external_effect" => Ok(Self::ExternalEffect),
            other => Err(KernelError::StoreError(format!(
                "unknown approval_kind '{other}'"
            ))),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApprovalRecord {
    pub id: String,
    pub task_id: String,
    pub approval_kind: ApprovalKind,
    pub bound_spec_rev: i64,
    pub bound_target_sha: Option<String>,
    pub bound_effect_id: Option<String>,
    pub approver: String,
    pub approved_at: DateTime<Utc>,
    pub invalidated_reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum EffectState {
    IntentPersisted,
    InFlight,
    UnknownAwaitingReconcile,
    UnknownAwaitingDecision { reason: String },
    Succeeded { receipt: serde_json::Value },
    Aborted { reason: String },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EffectIntent {
    pub effect_id: String,
    pub task_id: String,
    pub spec_rev: i64,
    pub target_sha: String,
    pub target_system: String,
    pub action_type: String,
    pub idempotency_key: String,
    pub supports_idempotent_retry: bool,
    pub supports_reconcile_query: bool,
    pub state: EffectState,
    pub approval_id: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Complete, self-contained bundle handed to any taking-over Agent B so it can
/// continue from Agent A's valid artifacts without inheriting stale approvals
/// or unverified assumptions.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HandoffBundle {
    pub task: Task,
    pub latest_spec: SpecRevision,
    pub valid_candidates: Vec<CandidateArtifact>,
    pub valid_verifications: Vec<VerificationEvidence>,
    pub stale_verifications: Vec<VerificationEvidence>,
    pub open_suspensions: Vec<SuspensionRecord>,
    pub active_approvals: Vec<ApprovalRecord>,
    pub pending_or_unknown_effects: Vec<EffectIntent>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum TaskPriority {
    P2Background,
    P1Standard,
    P0Critical,
}

impl TaskPriority {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::P0Critical => "p0_critical",
            Self::P1Standard => "p1_standard",
            Self::P2Background => "p2_background",
        }
    }

    pub fn from_str_checked(s: &str) -> Result<Self> {
        match s {
            "p0_critical" => Ok(Self::P0Critical),
            "p1_standard" => Ok(Self::P1Standard),
            "p2_background" => Ok(Self::P2Background),
            other => Err(KernelError::StoreError(format!(
                "unknown task priority '{other}'"
            ))),
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ModelTier {
    Frontier,
    Standard,
    Fast,
}

impl ModelTier {
    pub fn rank(&self) -> u8 {
        match self {
            Self::Frontier => 3,
            Self::Standard => 2,
            Self::Fast => 1,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Frontier => "frontier",
            Self::Standard => "standard",
            Self::Fast => "fast",
        }
    }

    pub fn from_str_checked(s: &str) -> Result<Self> {
        match s {
            "frontier" => Ok(Self::Frontier),
            "standard" => Ok(Self::Standard),
            "fast" => Ok(Self::Fast),
            other => Err(KernelError::StoreError(format!(
                "unknown model tier '{other}'"
            ))),
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum WipKind {
    VerifiedCheckpoint,
    DirtyWip,
}

impl WipKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::VerifiedCheckpoint => "verified_checkpoint",
            Self::DirtyWip => "dirty_wip",
        }
    }

    pub fn from_str_checked(s: &str) -> Result<Self> {
        match s {
            "verified_checkpoint" => Ok(Self::VerifiedCheckpoint),
            "dirty_wip" => Ok(Self::DirtyWip),
            other => Err(KernelError::StoreError(format!(
                "unknown wip kind '{other}'"
            ))),
        }
    }
}

/// Optional async distillation summary from a failed/rate-limited adapter log.
/// Always tagged `verified = false` so taking-over agents never mistake it for
/// verified truth.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DistilledUnverified {
    pub summary: String,
    pub raw_log_path: String,
    pub verified: bool,
}

/// Dual `(base_sha, wip_sha)` view passed to a taking-over agent so it can
/// either continue from the isolated WIP ref or `git reset --hard base_sha`
/// if the predecessor introduced toxic changes.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WipSnapshot {
    pub wip_kind: WipKind,
    pub base_sha: String,
    pub wip_ref: String,
    pub wip_sha: String,
    pub diff_stat: String,
    pub changed_files: Vec<String>,
    pub last_failed_cmd: Option<String>,
    pub raw_log_path: Option<String>,
    pub distilled_unverified: Option<DistilledUnverified>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct UsageStats {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cached_tokens: u64,
}

impl UsageStats {
    pub fn total_tokens(&self) -> u64 {
        self.input_tokens.saturating_add(self.output_tokens)
    }
}
