mod support;

use std::time::Duration;
use studio_voice::voice_stage::{
    classify_engine_error, device_fault_kind, estimated_cpu_transcription, DeviceFaultKind,
    VoiceFault, VoiceStage, VoiceStageBudget,
};

#[test]
fn contract_voice_stage_positive_budgets_match_spec_and_scale_only_with_long_audio() {
    let gpu = VoiceStageBudget::gpu();
    assert_eq!(gpu.protocol, Duration::from_secs(5));
    assert_eq!(gpu.model_load, Duration::from_secs(30));
    assert_eq!(gpu.first_inference, Duration::from_secs(15));
    assert_eq!(gpu.steady_inference, Duration::from_secs(5));
    assert_eq!(gpu.tts_total, Duration::from_secs(45));

    let secs = Duration::from_secs;
    assert_eq!(
        gpu.inference(VoiceStage::SteadyInference, secs(20)),
        secs(5)
    );
    assert_eq!(gpu.inference(VoiceStage::FirstInference, secs(8)), secs(15));
    assert_eq!(
        gpu.inference(VoiceStage::SteadyInference, secs(60)),
        secs(15)
    );
    assert_eq!(
        gpu.inference(VoiceStage::SteadyInference, secs(3600)),
        secs(120)
    );

    let cpu = VoiceStageBudget::cpu();
    for audio in [secs(1), secs(5), secs(20)] {
        assert!(
            cpu.inference(VoiceStage::SteadyInference, audio) > estimated_cpu_transcription(audio)
        );
    }
}

#[test]
fn contract_voice_stage_positive_recognizes_real_mlx_device_failures() {
    for (message, expected) in [
        (support::GPU_OUT_OF_MEMORY, DeviceFaultKind::OutOfMemory),
        (
            "[metal::malloc] Attempting to allocate 9663676416 bytes which is greater than the maximum allowed buffer size",
            DeviceFaultKind::OutOfMemory,
        ),
        (
            "[malloc_or_wait] Unable to allocate 1048576 bytes.",
            DeviceFaultKind::OutOfMemory,
        ),
        (
            "[METAL] Command buffer execution failed: Caused GPU Timeout Error (00000002:kIOGPUCommandBufferCallbackErrorTimeout)",
            DeviceFaultKind::MetalError,
        ),
    ] {
        assert_eq!(device_fault_kind(message), Some(expected), "{message}");
        assert!(classify_engine_error(message).is_device_fault());
    }
}

#[test]
fn contract_voice_stage_negative_ordinary_errors_never_count_as_device_faults() {
    for message in [
        "audio_too_short",
        "missing_audio",
        "Repository Not Found",
        "argument of type 'NoneType' is not iterable",
    ] {
        assert_eq!(device_fault_kind(message), None, "{message}");
        assert_eq!(
            classify_engine_error(message),
            VoiceFault::EngineRejected(message.to_string())
        );
    }
    let timeout = VoiceFault::StageTimeout {
        stage: VoiceStage::SteadyInference,
        budget_ms: 5000,
    };
    assert!(!timeout.is_device_fault() && timeout.is_retryable_by_user());
    assert_eq!(timeout.code(), "voice_timeout_steady_inference");
    assert_eq!(timeout.stage(), Some(VoiceStage::SteadyInference));
    assert!(!VoiceFault::EstopEngaged.is_device_fault());
    assert!(!VoiceFault::EstopEngaged.is_retryable_by_user());
}
