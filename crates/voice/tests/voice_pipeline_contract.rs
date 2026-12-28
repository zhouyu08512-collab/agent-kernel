mod support;

use serde_json::json;
use std::sync::Mutex;
use std::time::Duration;
use studio_seams::ComputeDevice;
use studio_voice::live_voice_daemon::{
    AsrReply, OfflineNdjsonVoiceDaemon, TtsRequest, VoiceEngineSpec,
};
use studio_voice::pcm_replay_ring::{decode_base64, PcmUtterance};
use studio_voice::voice_pipeline::{
    synthesize_with_recovery, transcribe_with_failover, DeviceFailover, LocalAsrEngine,
    TtsStreamEvent,
};
use studio_voice::voice_stage::{VoiceFault, VoiceStage, VoiceStageBudget};
use support::{expected_transcript, utterance, MockEngines, GPU_OUT_OF_MEMORY};

#[derive(Debug, Default)]
struct FakeAsr {
    transcript: String,
    gpu_fault: Option<VoiceFault>,
    cpu_fault: Option<VoiceFault>,
    calls: Mutex<Vec<(ComputeDevice, String)>>,
}

impl LocalAsrEngine for FakeAsr {
    fn prepare(&self, device: ComputeDevice) -> Result<(), VoiceFault> {
        match device {
            ComputeDevice::GpuMetal => self.gpu_fault.clone().map_or(Ok(()), Err),
            ComputeDevice::CpuFallback => self.cpu_fault.clone().map_or(Ok(()), Err),
        }
    }

    fn transcribe_pcm(
        &self,
        utterance: &PcmUtterance,
        _language: &str,
        device: ComputeDevice,
    ) -> Result<AsrReply, VoiceFault> {
        self.calls
            .lock()
            .expect("calls")
            .push((device, utterance.sha256().to_string()));
        let fault = match device {
            ComputeDevice::GpuMetal => &self.gpu_fault,
            ComputeDevice::CpuFallback => &self.cpu_fault,
        };
        fault.clone().map_or_else(
            || {
                Ok(AsrReply {
                    text: self.transcript.clone(),
                    model_id: "fake".to_string(),
                    elapsed_ms: 1,
                })
            },
            Err,
        )
    }
}

fn one_minute_failover() -> DeviceFailover {
    DeviceFailover::new(Duration::from_secs(60), Duration::from_secs(600))
}

#[test]
fn contract_voice_pipeline_positive_injected_gpu_faults_yield_the_same_transcript_on_cpu() {
    let speech = utterance("sentence", 700);
    let healthy = MockEngines::new("failover-ok", json!({}));
    let reference = transcribe_with_failover(
        &OfflineNdjsonVoiceDaemon::new(healthy.asr_spec(), None),
        &one_minute_failover(),
        &speech,
        "Chinese",
        &mut |_| panic!("healthy GPU must not fall back"),
    )
    .expect("gpu");
    assert_eq!(reference.text, expected_transcript(&speech));
    assert!(!reference.fell_back_to_cpu);

    let crash = "die:libc++abi: terminating due to uncaught exception";
    let killed_by_oom = format!("die:{GPU_OUT_OF_MEMORY}");
    for (point, fault, reason) in [
        ("infer", GPU_OUT_OF_MEMORY, "voice_device_out_of_memory"),
        ("infer", &killed_by_oom, "voice_device_out_of_memory"),
        ("infer", crash, "voice_engine_crashed"),
        ("load", GPU_OUT_OF_MEMORY, "voice_device_out_of_memory"),
        ("load", crash, "voice_engine_crashed"),
    ] {
        let mut behaviour = json!({});
        behaviour[format!("gpu_fault_at_{point}")] = json!(fault);
        let engines = MockEngines::new("failover", behaviour);
        let daemon = OfflineNdjsonVoiceDaemon::new(engines.asr_spec(), None);
        let failover = one_minute_failover();
        let mut announced = Vec::new();
        let result =
            transcribe_with_failover(&daemon, &failover, &speech, "Chinese", &mut |fault| {
                announced.push(fault.code())
            })
            .expect("cpu completes the sentence");
        assert_eq!(result.text, reference.text, "{point}/{fault}");
        assert_eq!(result.device_used, ComputeDevice::CpuFallback);
        assert_eq!(result.fallback_reason.as_deref(), Some(reason));
        assert_eq!(announced, [reason]);
        assert_eq!(engines.spawned_devices(), ["gpu", "cpu"]);

        let next = utterance("next", 400);
        let result = transcribe_with_failover(&daemon, &failover, &next, "Chinese", &mut |_| {
            panic!("cooldown stays on cpu")
        })
        .expect("next sentence");
        assert_eq!(result.text, expected_transcript(&next));
        assert_eq!(engines.spawned_devices().len(), 2);
    }
}

#[test]
fn contract_voice_pipeline_positive_gpu_is_retried_after_cooldown() {
    let engine = FakeAsr {
        transcript: "你好世界".to_string(),
        gpu_fault: Some(VoiceFault::Device {
            kind: studio_voice::voice_stage::DeviceFaultKind::OutOfMemory,
            detail: "oom".to_string(),
        }),
        ..FakeAsr::default()
    };
    let failover = DeviceFailover::new(Duration::from_millis(60), Duration::from_millis(80));
    let speech = utterance("u", 200);
    let run = |engine: &FakeAsr| {
        transcribe_with_failover(engine, &failover, &speech, "Chinese", &mut |_| {})
            .expect("ok")
            .device_used
    };
    assert_eq!(run(&engine), ComputeDevice::CpuFallback);
    assert_eq!(
        failover.active_reason().as_deref(),
        Some("voice_device_out_of_memory")
    );
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(failover.preferred_device(), ComputeDevice::GpuMetal);
    assert_eq!(run(&FakeAsr::default()), ComputeDevice::GpuMetal);
    assert_eq!(failover.active_reason(), None);
    let audio: Vec<String> = engine
        .calls
        .lock()
        .expect("calls")
        .iter()
        .map(|(_, sha)| sha.clone())
        .collect();
    assert_eq!(audio, [speech.sha256(), speech.sha256()]);
}

#[test]
fn contract_voice_pipeline_positive_serena_restarts_on_a_fresh_gpu_process_once() {
    let engines = MockEngines::new(
        "tts-recovery",
        json!({"chunks": 3, "fault_after_chunks": 1, "fault_at_infer": GPU_OUT_OF_MEMORY}),
    );
    let daemon = OfflineNdjsonVoiceDaemon::new(engines.tts_spec(), None);
    let mut events = Vec::new();
    let result = synthesize_with_recovery(
        &daemon,
        &TtsRequest::sentence("s", "一句话"),
        &mut |event| {
            if matches!(event, TtsStreamEvent::RestartedFromBeginning { .. }) {
                engines.set_behaviour(json!({"chunks": 3}));
            }
            events.push(match event {
                TtsStreamEvent::Chunk(chunk) => {
                    String::from_utf8(decode_base64(&chunk.pcm_f32_b64).expect("b64"))
                        .expect("utf8")
                }
                TtsStreamEvent::RestartedFromBeginning { reason } => reason,
            });
        },
    )
    .expect("recovered");
    assert_eq!(result.chunks_received, 3);
    assert_eq!(
        events,
        [
            "一句话|0",
            "voice_device_out_of_memory",
            "一句话|0",
            "一句话|1",
            "一句话|2"
        ]
    );
    assert_eq!(engines.spawned_devices(), ["gpu", "gpu"]);
}

#[test]
fn contract_voice_pipeline_negative_timeouts_and_ordinary_errors_never_replay_on_cpu() {
    let speech = utterance("u", 300);
    for fault in [
        VoiceFault::StageTimeout {
            stage: VoiceStage::SteadyInference,
            budget_ms: 5000,
        },
        VoiceFault::EngineRejected("audio_too_short".to_string()),
        VoiceFault::EstopEngaged,
        VoiceFault::Cancelled,
    ] {
        let engine = FakeAsr {
            gpu_fault: Some(fault.clone()),
            ..FakeAsr::default()
        };
        let failover = one_minute_failover();
        let outcome = transcribe_with_failover(&engine, &failover, &speech, "Chinese", &mut |_| {
            panic!("must not fall back")
        });
        assert_eq!(outcome, Err(fault));
        assert_eq!(engine.calls.lock().expect("calls").len(), 1);
        assert_eq!(failover.preferred_device(), ComputeDevice::GpuMetal);
    }

    let engines = MockEngines::new(
        "cpu-also-fails",
        json!({"fault_at_infer": GPU_OUT_OF_MEMORY}),
    );
    let daemon = OfflineNdjsonVoiceDaemon::new(engines.asr_spec(), None);
    let outcome = transcribe_with_failover(
        &daemon,
        &one_minute_failover(),
        &speech,
        "Chinese",
        &mut |_| {},
    );
    assert!(matches!(outcome, Err(ref f) if f.is_device_fault()));
    assert_eq!(engines.spawned_devices(), ["gpu", "cpu"]);

    let slow = MockEngines::new("tts-timeout", json!({"first_chunk_delay": 2}));
    let daemon = OfflineNdjsonVoiceDaemon::new(
        VoiceEngineSpec {
            gpu_budget: VoiceStageBudget {
                first_inference: Duration::from_millis(200),
                ..VoiceStageBudget::gpu()
            },
            ..slow.tts_spec()
        },
        None,
    );
    let outcome = synthesize_with_recovery(
        &daemon,
        &TtsRequest::sentence("s", "一句话"),
        &mut |event| panic!("no audio expected: {event:?}"),
    );
    assert_eq!(
        outcome.map_err(|f| f.stage()),
        Err(Some(VoiceStage::FirstInference))
    );
    assert_eq!(slow.spawned_devices().len(), 1);
}
