#![forbid(unsafe_code)]

pub mod action_intent;
pub mod desktop_seam;
pub mod memory_seam;
pub mod model_seam;
pub mod orchestration_seam;
pub mod partner;
pub mod pending_action;
pub mod release_seam;
pub mod rpc_envelope;
pub mod safe_path;
pub mod task_guards;
pub mod voice_seam;
pub mod workbench_seam;

pub use action_intent::{
    ActionId, ActionIntent, ActionState, CapabilityGrant, IntentTransitionError, LeaseEpoch,
    TargetIdentity, TaskId,
};
pub use desktop_seam::{
    classify_desktop_risk, CapturePx, CapturePxRect, DesktopActionRisk, DesktopLogicalPt,
    DesktopMode, DesktopSessionLease, LogicalRect, ModelImgPx, MotionProfile, SecureMaskState,
    VisualAtomicAction, VisualDecision, VisualTurnDisposition, WindowLocalPt,
};
pub use memory_seam::{
    ExportShareScope, MemoryItemInput, MemoryRecallHit, MemoryRecordKind, PortableManifest,
    RedactedDeletionAudit, RepoTrustState,
};
pub use model_seam::{
    parse_effort_for_context, BillingPolicy, FailureAttribution, LockedModelSelection,
    ModelCapabilities, ProviderProtocol, ReasoningEffort, ReasoningEffortError,
    ReceiptConfirmation, TurnChannel, TurnReceipt, TurnTerminalEvent, UsageTotals,
};
pub use orchestration_seam::{
    BotAppearance3D, BotProfile, DecisiveQuestion, DelegationPermission, ExecutionIntentKind,
    MethodPackProvenance, MethodPackV1, TerminologyMapping,
};
pub use partner::{PartnerAssistSelection, PartnerMode, RoleId};
pub use release_seam::{
    ArtifactBundleHashes, DirectoryInventory, FileInventoryEntry, FourDigestKey, ReleaseAction,
    ReleaseAuthStatus, ReleaseDecision, ReleaseGateInput, ReleaseVerdict, RollbackPhase,
    SigningTrustClass,
};
pub use rpc_envelope::{
    KernelEventRecord, RpcErrorCode, RpcRequestEnvelope, RpcRequestPayload, RpcResponseEnvelope,
    RPC_SCHEMA_VERSION,
};
pub use safe_path::{SafeRepoPath, SafeRepoPathError};
pub use voice_seam::{
    AudioInputSource, ComputeDevice, UserAudioTurn, VoiceBackendMode, VoiceControlCommand,
    VoiceControlKind, VoiceSessionBinding,
};
pub use workbench_seam::{
    AriaElementRef, BrowserTokenScope, IsolatedBrowserProfile, ReviewFinding, ReviewSeverity,
};
