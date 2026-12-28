use serde::{Deserialize, Serialize};
use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ActionId(String);

impl ActionId {
    pub fn try_new(raw: impl Into<String>) -> Result<Self, &'static str> {
        let s = raw.into();
        if s.trim().is_empty() || s.len() > 128 {
            return Err("invalid_action_id");
        }
        Ok(Self(s))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct TaskId(String);

impl TaskId {
    pub fn try_new(raw: impl Into<String>) -> Result<Self, &'static str> {
        let s = raw.into();
        if s.trim().is_empty() || s.len() > 128 {
            return Err("invalid_task_id");
        }
        Ok(Self(s))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct LeaseEpoch(pub u64);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TargetIdentity {
    pub pid: u32,
    pub process_start_time_us: u64,
    pub window_id: u64,
    pub bundle_id: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CapabilityGrant {
    Observe,
    AssistPublicAx,
    DriveRealInput,
    WorkspaceWrite,
    BrowserMutation,
    Release,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ActionState {
    Proposed,
    Authorized,
    Prepared,
    Dispatching,
    Dispatched,
    Verified,
    Failed,
    Unknown,
    Unresolved,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActionIntent {
    pub action_id: ActionId,
    pub task_id: TaskId,
    pub intent_revision: u64,
    pub lease_epoch: LeaseEpoch,
    pub target: TargetIdentity,
    pub permission: CapabilityGrant,
    pub expires_at_ms: u64,
    pub payload_sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IntentTransitionError {
    InvalidTransition {
        from: ActionState,
        to: ActionState,
    },
    AutoReplayForbidden(ActionState),
    StaleLeaseEpoch {
        expected: LeaseEpoch,
        got: LeaseEpoch,
    },
    IntentExpired {
        now_ms: u64,
        expires_at_ms: u64,
    },
    ConflictingPayloadDigest,
    UnknownActionId,
}

impl fmt::Display for IntentTransitionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for IntentTransitionError {}
