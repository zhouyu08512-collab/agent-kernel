use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderProtocol {
    CodexAppServer,
    ClaudeBidirectionalStream,
    AcpOfficial,
    OfficialRestApi,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BillingPolicy {
    SubscriptionOnly,
    AllowFreeGrant,
    AllowPaidApiOptIn,
}

impl BillingPolicy {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::SubscriptionOnly => "subscription_only",
            Self::AllowFreeGrant => "allow_free_grant",
            Self::AllowPaidApiOptIn => "allow_paid_api_opt_in",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim() {
            "subscription_only" => Some(Self::SubscriptionOnly),
            "allow_free_grant" => Some(Self::AllowFreeGrant),
            "allow_paid_api_opt_in" => Some(Self::AllowPaidApiOptIn),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct UsageTotals {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub reasoning_tokens: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnTerminalEvent {
    TurnCompleted,
    TurnRejected(String),
    TurnAborted(String),
    ProtocolError(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReasoningEffort {
    Low,
    Medium,
    High,
    #[serde(rename = "xhigh")]
    XHigh,
    Max,
    Ultra,
}

impl ReasoningEffort {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::XHigh => "xhigh",
            Self::Max => "max",
            Self::Ultra => "ultra",
        }
    }

    pub fn rank(self) -> u8 {
        match self {
            Self::Low => 0,
            Self::Medium => 1,
            Self::High => 2,
            Self::XHigh => 3,
            Self::Max => 4,
            Self::Ultra => 5,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReasoningEffortError {
    UnattendedPersistentForbidden,
    PersistentForbidden,
    UnattendedExceedsHighCap,
    InvalidEffort(String),
}

impl ReasoningEffortError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::UnattendedPersistentForbidden => "unattended_persistent_effort_forbidden",
            Self::PersistentForbidden => "persistent_effort_forbidden",
            Self::UnattendedExceedsHighCap => "unattended_effort_capped_at_high",
            Self::InvalidEffort(_) => "invalid_reasoning_effort",
        }
    }
}

pub fn parse_effort_for_context(
    raw: &str,
    unattended: bool,
) -> Result<ReasoningEffort, ReasoningEffortError> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "persistent" => Err(if unattended {
            ReasoningEffortError::UnattendedPersistentForbidden
        } else {
            ReasoningEffortError::PersistentForbidden
        }),
        "low" => Ok(ReasoningEffort::Low),
        "medium" => Ok(ReasoningEffort::Medium),
        "high" => Ok(ReasoningEffort::High),
        "xhigh" | "extra_high" | "extra-high" => {
            if unattended {
                Err(ReasoningEffortError::UnattendedExceedsHighCap)
            } else {
                Ok(ReasoningEffort::XHigh)
            }
        }
        "max" => {
            if unattended {
                Err(ReasoningEffortError::UnattendedExceedsHighCap)
            } else {
                Ok(ReasoningEffort::Max)
            }
        }
        "ultra" => {
            if unattended {
                Err(ReasoningEffortError::UnattendedExceedsHighCap)
            } else {
                Ok(ReasoningEffort::Ultra)
            }
        }
        _ => Err(ReasoningEffortError::InvalidEffort(raw.trim().to_string())),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelCapabilities {
    pub protocol: ProviderProtocol,
    pub supports_streaming: bool,
    pub supports_image_input: bool,
    pub supports_interrupt: bool,
    pub supports_resume: bool,
    pub supported_efforts: Vec<ReasoningEffort>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LockedModelSelection {
    pub account_slot: String,
    pub provider: ProviderProtocol,
    pub model_id: String,
    pub effort: ReasoningEffort,
    pub billing_policy: BillingPolicy,
    pub allow_elastic_escalation: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReceiptConfirmation {
    Confirmed,
    Unconfirmed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnReceipt {
    pub turn_id: String,
    pub locked_model: String,
    pub locked_effort: ReasoningEffort,
    pub requested_slot: String,
    pub requested_model: String,
    pub requested_effort: ReasoningEffort,
    pub actual_slot: Option<String>,
    pub actual_model: Option<String>,
    pub actual_effort: Option<ReasoningEffort>,
    pub confirmation: ReceiptConfirmation,
    pub mismatch_reason: Option<String>,
    pub usage: Option<UsageTotals>,
    pub terminal_polluted: bool,
    pub known_cost_retained: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FailureAttribution {
    NetworkOrRateLimit,
    QuotaExhausted,
    MissingDependency,
    CompileOrSyntaxError,
    MissingContextOrRequirement,
    WorkspaceConflict,
    ReasoningOrApproachError,
    RepeatedSameFailure,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnChannel {
    TextChat,
    VoiceCall,
    FloatingBar,
}
