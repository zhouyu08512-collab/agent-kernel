use crate::voice_anchor::AnchorRejection;
use serde::{Deserialize, Serialize};
use std::fmt;
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VoiceStage {
    Protocol,
    ModelLoad,
    FirstInference,
    SteadyInference,
    TtsTotal,
}

impl VoiceStage {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Protocol => "protocol",
            Self::ModelLoad => "model_load",
            Self::FirstInference => "first_inference",
            Self::SteadyInference => "steady_inference",
            Self::TtsTotal => "tts_total",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VoiceStageBudget {
    pub protocol: Duration,
    pub model_load: Duration,
    pub first_inference: Duration,
    pub steady_inference: Duration,
    pub tts_total: Duration,
    pub audio_allowance_after: Duration,
    pub audio_allowance_pct: u32,
    pub inference_ceiling: Duration,
}

impl VoiceStageBudget {
    pub fn gpu() -> Self {
        // RATIONALE: 32s of speech took 3.1s on an M2, so a flat 5s steady budget would reject recordings past ~50s; only audio beyond 20s earns extra time.
        Self {
            protocol: Duration::from_secs(5),
            model_load: Duration::from_secs(30),
            first_inference: Duration::from_secs(15),
            steady_inference: Duration::from_secs(5),
            tts_total: Duration::from_secs(45),
            audio_allowance_after: Duration::from_secs(20),
            audio_allowance_pct: 25,
            inference_ceiling: Duration::from_secs(120),
        }
    }

    pub fn cpu() -> Self {
        // RATIONALE: CPU fallback runs Qwen3-ASR at roughly 5-6x realtime on an M2; the GPU budgets would discard every sentence it is meant to save.
        Self {
            first_inference: Duration::from_secs(30),
            steady_inference: Duration::from_secs(30),
            audio_allowance_after: Duration::ZERO,
            audio_allowance_pct: 1000,
            inference_ceiling: Duration::from_secs(240),
            ..Self::gpu()
        }
    }

    pub fn inference(&self, stage: VoiceStage, audio: Duration) -> Duration {
        let base = match stage {
            VoiceStage::FirstInference => self.first_inference,
            _ => self.steady_inference,
        };
        let allowance =
            audio.saturating_sub(self.audio_allowance_after) * self.audio_allowance_pct / 100;
        (base + allowance).min(self.inference_ceiling.max(base))
    }
}

impl Default for VoiceStageBudget {
    fn default() -> Self {
        Self::gpu()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeviceFaultKind {
    OutOfMemory,
    MetalError,
    ProcessCrashed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VoiceFault {
    AssetMissing(String),
    AnchorRejected(AnchorRejection),
    SpawnFailed(String),
    EngineUnavailable(String),
    StageTimeout {
        stage: VoiceStage,
        budget_ms: u64,
    },
    Device {
        kind: DeviceFaultKind,
        detail: String,
    },
    EngineRejected(String),
    ProtocolViolation(String),
    Cancelled,
    EstopEngaged,
}

impl VoiceFault {
    pub fn code(&self) -> &'static str {
        match self {
            Self::AssetMissing(_) => "missing_local_voice_asset_no_cloud_fallback",
            Self::AnchorRejected(_) => "serena_anchor_rejected",
            Self::SpawnFailed(_) => "voice_engine_spawn_failed",
            Self::EngineUnavailable(_) => "voice_engine_unavailable",
            Self::StageTimeout { stage, .. } => match stage {
                VoiceStage::Protocol => "voice_timeout_protocol",
                VoiceStage::ModelLoad => "voice_timeout_model_load",
                VoiceStage::FirstInference => "voice_timeout_first_inference",
                VoiceStage::SteadyInference => "voice_timeout_steady_inference",
                VoiceStage::TtsTotal => "voice_timeout_tts_total",
            },
            Self::Device { kind, .. } => match kind {
                DeviceFaultKind::OutOfMemory => "voice_device_out_of_memory",
                DeviceFaultKind::MetalError => "voice_device_metal_error",
                DeviceFaultKind::ProcessCrashed => "voice_engine_crashed",
            },
            Self::EngineRejected(_) => "voice_engine_rejected_request",
            Self::ProtocolViolation(_) => "voice_protocol_violation",
            Self::Cancelled => "voice_request_cancelled",
            Self::EstopEngaged => "estop_engaged",
        }
    }

    pub fn stage(&self) -> Option<VoiceStage> {
        match self {
            Self::StageTimeout { stage, .. } => Some(*stage),
            _ => None,
        }
    }

    pub fn is_device_fault(&self) -> bool {
        matches!(self, Self::Device { .. })
    }

    pub fn is_retryable_by_user(&self) -> bool {
        matches!(
            self,
            Self::StageTimeout { .. }
                | Self::Device { .. }
                | Self::ProtocolViolation(_)
                | Self::SpawnFailed(_)
                | Self::EngineUnavailable(_)
                | Self::Cancelled
        )
    }
}

impl fmt::Display for VoiceFault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::AssetMissing(detail)
            | Self::SpawnFailed(detail)
            | Self::EngineUnavailable(detail)
            | Self::EngineRejected(detail)
            | Self::ProtocolViolation(detail)
            | Self::Device { detail, .. } => write!(f, "{}:{detail}", self.code()),
            Self::AnchorRejected(rejection) => write!(f, "{}:{rejection}", self.code()),
            Self::StageTimeout { budget_ms, .. } => {
                write!(f, "{}:budget_ms={budget_ms}", self.code())
            }
            Self::Cancelled | Self::EstopEngaged => f.write_str(self.code()),
        }
    }
}

impl std::error::Error for VoiceFault {}

const OUT_OF_MEMORY_MARKERS: &[&str] = &[
    "insufficient memory",
    "out of memory",
    "outofmemory",
    "unable to allocate",
    "attempting to allocate",
    "failed to allocate",
];

const METAL_MARKERS: &[&str] = &["[metal]", "[metal::", "kiogpucommandbuffer"];

pub fn device_fault_kind(engine_output: &str) -> Option<DeviceFaultKind> {
    let lower = engine_output.to_ascii_lowercase();
    if OUT_OF_MEMORY_MARKERS.iter().any(|m| lower.contains(m)) {
        Some(DeviceFaultKind::OutOfMemory)
    } else if METAL_MARKERS.iter().any(|m| lower.contains(m)) {
        Some(DeviceFaultKind::MetalError)
    } else {
        None
    }
}

pub fn classify_engine_error(message: &str) -> VoiceFault {
    match device_fault_kind(message) {
        Some(kind) => VoiceFault::Device {
            kind,
            detail: message.to_string(),
        },
        None => VoiceFault::EngineRejected(message.to_string()),
    }
}

pub fn estimated_cpu_transcription(audio: Duration) -> Duration {
    const MEASURED_CPU_REALTIME_PCT: u32 = 600;
    audio * MEASURED_CPU_REALTIME_PCT / 100
}
