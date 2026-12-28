use crate::live_voice_daemon::{AsrReply, TtsAudioChunk, TtsRequest, TtsSynthesisSummary};
use crate::pcm_replay_ring::PcmUtterance;
use crate::voice_stage::VoiceFault;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};
use studio_seams::ComputeDevice;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AsrTranscriptionResult {
    pub text: String,
    pub device_used: ComputeDevice,
    pub fell_back_to_cpu: bool,
    pub fallback_reason: Option<String>,
    pub model_id: String,
    pub elapsed_ms: u64,
}

pub trait LocalAsrEngine: Send + Sync {
    fn prepare(&self, device: ComputeDevice) -> Result<(), VoiceFault>;
    fn transcribe_pcm(
        &self,
        utterance: &PcmUtterance,
        language: &str,
        device: ComputeDevice,
    ) -> Result<AsrReply, VoiceFault>;
}

pub trait LocalTtsEngine: Send + Sync {
    fn synthesize_speech(
        &self,
        request: &TtsRequest,
        device: ComputeDevice,
        on_chunk: &mut dyn FnMut(TtsAudioChunk),
    ) -> Result<TtsSynthesisSummary, VoiceFault>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TtsStreamEvent {
    Chunk(TtsAudioChunk),
    RestartedFromBeginning { reason: String },
}

#[derive(Debug, Default)]
struct FailoverState {
    consecutive_gpu_faults: u32,
    cpu_until: Option<Instant>,
    reason: Option<String>,
}

#[derive(Debug)]
pub struct DeviceFailover {
    first_cooldown: Duration,
    max_cooldown: Duration,
    state: Mutex<FailoverState>,
}

impl DeviceFailover {
    pub fn new(first_cooldown: Duration, max_cooldown: Duration) -> Self {
        Self {
            first_cooldown,
            max_cooldown,
            state: Mutex::new(FailoverState::default()),
        }
    }

    pub fn preferred_device(&self) -> ComputeDevice {
        match self.state().cpu_until {
            Some(until) if Instant::now() < until => ComputeDevice::CpuFallback,
            _ => ComputeDevice::GpuMetal,
        }
    }

    pub fn active_reason(&self) -> Option<String> {
        let state = self.state();
        state
            .cpu_until
            .filter(|until| Instant::now() < *until)
            .and_then(|_| state.reason.clone())
    }

    fn record_gpu_fault(&self, fault: &VoiceFault) {
        let mut state = self.state();
        let doublings = state.consecutive_gpu_faults.min(16);
        state.consecutive_gpu_faults = state.consecutive_gpu_faults.saturating_add(1);
        let cooldown = self
            .first_cooldown
            .saturating_mul(1 << doublings)
            .min(self.max_cooldown);
        state.cpu_until = Some(Instant::now() + cooldown);
        state.reason = Some(fault.code().to_string());
    }

    fn record_gpu_success(&self) {
        *self.state() = FailoverState::default();
    }

    fn state(&self) -> MutexGuard<'_, FailoverState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Default for DeviceFailover {
    fn default() -> Self {
        // RATIONALE: Metal OOM is usually transient while CPU inference is ~30x slower, so retry the GPU after a minute and back off only if it keeps failing.
        Self::new(Duration::from_secs(60), Duration::from_secs(600))
    }
}

pub fn prepare_with_failover<E: LocalAsrEngine + ?Sized>(
    engine: &E,
    failover: &DeviceFailover,
) -> Result<ComputeDevice, VoiceFault> {
    let device = failover.preferred_device();
    match engine.prepare(device) {
        Err(fault) if device == ComputeDevice::GpuMetal && fault.is_device_fault() => {
            failover.record_gpu_fault(&fault);
            engine
                .prepare(ComputeDevice::CpuFallback)
                .map(|()| ComputeDevice::CpuFallback)
        }
        outcome => outcome.map(|()| device),
    }
}

pub fn transcribe_with_failover<E: LocalAsrEngine + ?Sized>(
    engine: &E,
    failover: &DeviceFailover,
    utterance: &PcmUtterance,
    language: &str,
    on_fallback: &mut dyn FnMut(&VoiceFault),
) -> Result<AsrTranscriptionResult, VoiceFault> {
    let on_cpu = |reason: Option<String>| {
        let reply = engine.transcribe_pcm(utterance, language, ComputeDevice::CpuFallback)?;
        Ok(AsrTranscriptionResult {
            text: reply.text.trim().to_string(),
            device_used: ComputeDevice::CpuFallback,
            fell_back_to_cpu: true,
            fallback_reason: reason,
            model_id: reply.model_id,
            elapsed_ms: reply.elapsed_ms,
        })
    };
    if failover.preferred_device() == ComputeDevice::CpuFallback {
        return on_cpu(failover.active_reason());
    }
    match engine.transcribe_pcm(utterance, language, ComputeDevice::GpuMetal) {
        Ok(reply) => {
            failover.record_gpu_success();
            Ok(AsrTranscriptionResult {
                text: reply.text.trim().to_string(),
                device_used: ComputeDevice::GpuMetal,
                fell_back_to_cpu: false,
                fallback_reason: None,
                model_id: reply.model_id,
                elapsed_ms: reply.elapsed_ms,
            })
        }
        Err(fault) if fault.is_device_fault() => {
            failover.record_gpu_fault(&fault);
            on_fallback(&fault);
            on_cpu(Some(fault.code().to_string()))
        }
        Err(fault) => Err(fault),
    }
}

pub fn synthesize_with_recovery<E: LocalTtsEngine + ?Sized>(
    engine: &E,
    request: &TtsRequest,
    on_event: &mut dyn FnMut(TtsStreamEvent),
) -> Result<TtsSynthesisSummary, VoiceFault> {
    // RATIONALE: Serena on CPU did not finish its warm-up within 110s on an M2, so CPU can never meet the 45s budget; a fresh process releases all Metal memory instead.
    let attempt = |on_event: &mut dyn FnMut(TtsStreamEvent)| {
        engine.synthesize_speech(request, ComputeDevice::GpuMetal, &mut |chunk| {
            on_event(TtsStreamEvent::Chunk(chunk));
        })
    };
    match attempt(on_event) {
        Err(fault) if fault.is_device_fault() => {
            on_event(TtsStreamEvent::RestartedFromBeginning {
                reason: fault.code().to_string(),
            });
            attempt(on_event)
        }
        outcome => outcome,
    }
}
