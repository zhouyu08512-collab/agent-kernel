use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VoiceBackendMode {
    LocalStrictOffline,
    FutureEndToEndSpeech,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ComputeDevice {
    GpuMetal,
    CpuFallback,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AudioInputSource {
    WavFixture,
    LiveMicrophone,
    TextInjection,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VoiceSessionBinding {
    pub project_id: String,
    pub thread_id: String,
    pub request_id: String,
    pub turn_epoch: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserAudioTurn {
    pub binding: VoiceSessionBinding,
    pub source: AudioInputSource,
    pub sample_rate_hz: u32,
    pub sample_count: usize,
    pub pcm_sha256: String,
    pub transcript: String,
    pub is_echo_during_playback: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VoiceControlCommand {
    pub kind: VoiceControlKind,
    pub target_request_id: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VoiceControlKind {
    Stop,
    Queue,
    Steer,
}
