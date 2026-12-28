use crate::ActionIntent;
use serde::{Deserialize, Serialize};

pub const RPC_SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RpcRequestEnvelope {
    pub schema_version: u32,
    pub request_id: String,
    pub payload: RpcRequestPayload,
}

impl RpcRequestEnvelope {
    pub fn validate(&self) -> Result<(), RpcErrorCode> {
        if self.schema_version != RPC_SCHEMA_VERSION {
            return Err(RpcErrorCode::UnsupportedSchemaVersion);
        }
        if self.request_id.trim().is_empty() || self.request_id.len() > 128 {
            return Err(RpcErrorCode::InvalidRequestId);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "method", rename_all = "snake_case")]
pub enum RpcRequestPayload {
    Health,
    GetEventsSince { last_seq: u64, limit: u32 },
    SubmitIntent { intent: ActionIntent },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KernelEventRecord {
    pub seq: u64,
    pub event_type: String,
    pub task_id: String,
    pub action_id: Option<String>,
    pub payload_json: String,
    pub created_at_ms: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum RpcErrorCode {
    UnsupportedSchemaVersion,
    InvalidRequestId,
    Unauthorized,
    InvalidTransition,
    BudgetExhausted,
    EstopEngaged,
    InternalError,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RpcResponseEnvelope {
    pub schema_version: u32,
    pub request_id: String,
    pub ok: bool,
    pub error_code: Option<RpcErrorCode>,
    pub message: Option<String>,
    pub events: Vec<KernelEventRecord>,
    pub estop_epoch: Option<u64>,
}
