use crate::live_voice_daemon::{
    ExternalVoiceAssets, OfflineNdjsonVoiceDaemon, TtsAudioChunk, TtsRequest, VoiceEngineSpec,
};
use crate::pcm_replay_ring::{decode_base64, PcmUtterance};
use crate::submission_gate::{screen_audio, screen_text, spoken_words};
use crate::voice_anchor::AnchorLock;
use crate::voice_pipeline::{
    synthesize_with_recovery, transcribe_with_failover, DeviceFailover, TtsStreamEvent,
};
use crate::voice_stage::VoiceFault;
use serde::Serialize;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};
use studio_glacier::estop_controller::DirectEStopController;
use studio_glacier::process_supervisor::is_process_group_dead_esrch;
use studio_seams::ComputeDevice;

pub const LOOPBACK_PHRASE: &str = "今天下午我们一起去公园散步，然后回家做晚饭。";

const REQUEST_ID: &str = "loopback";
const HEARING_RATE_HZ: u32 = 16_000;
const EXIT_WAIT: Duration = Duration::from_secs(2);
const LIMITATION: &str =
    "只证明本地模型与协议链路完好；没有使用麦克风和扬声器，不能代替真人麦克风与蓝牙耳机实测";

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct LoopbackReport {
    pub ok: bool,
    pub failure: Option<String>,
    pub spoken: String,
    pub heard: String,
    pub chunks: usize,
    pub audio_ms: u64,
    pub peak: f32,
    pub first_chunk_ms: u64,
    pub synthesis_ms: u64,
    pub recognition_ms: u64,
    pub recognition_device: Option<ComputeDevice>,
    pub engines_exited: bool,
    pub limitation: &'static str,
}

pub fn check_installed_engines(phrase: &str) -> LoopbackReport {
    let assets = ExternalVoiceAssets::discover();
    check_engines(&assets, &AnchorLock::serena(), phrase, None)
}

pub fn check_engines(
    assets: &ExternalVoiceAssets,
    anchor_lock: &AnchorLock,
    phrase: &str,
    estop: Option<Arc<DirectEStopController>>,
) -> LoopbackReport {
    let specs = VoiceEngineSpec::tts_from(assets, anchor_lock)
        .and_then(|tts| Ok((tts, VoiceEngineSpec::asr_from(assets)?)));
    match specs {
        Ok((tts, asr)) => check_loopback(tts, asr, phrase, estop),
        Err(fault) => LoopbackReport {
            failure: Some(fault.to_string()),
            engines_exited: true,
            ..blank_report(phrase)
        },
    }
}

pub fn check_loopback(
    tts: VoiceEngineSpec,
    asr: VoiceEngineSpec,
    phrase: &str,
    estop: Option<Arc<DirectEStopController>>,
) -> LoopbackReport {
    let mut report = blank_report(phrase);
    let serena = OfflineNdjsonVoiceDaemon::new(tts, estop.clone());
    let voice = speak(&serena, phrase, &mut report);
    let serena_exited = exits_cleanly(&serena);
    let listener = OfflineNdjsonVoiceDaemon::new(asr, estop);
    let outcome = voice.and_then(|utterance| listen(&listener, &utterance, &mut report));
    report.engines_exited = exits_cleanly(&listener) && serena_exited;
    report.failure = match outcome {
        Err(failure) => Some(failure),
        Ok(()) if !report.engines_exited => Some("engine_process_left_running".to_string()),
        Ok(()) => None,
    };
    report.ok = report.failure.is_none();
    report
}

pub fn assemble_speech(chunks: &[TtsAudioChunk]) -> Result<(Vec<f32>, u32), String> {
    let rate = chunks.first().ok_or("no_audio_synthesized")?.sample_rate;
    let mut samples = Vec::new();
    for (expected, chunk) in chunks.iter().enumerate() {
        if chunk.chunk_idx as usize != expected {
            return Err(format!("chunk_out_of_order:{}", chunk.chunk_idx));
        }
        if chunk.sample_rate != rate || rate < HEARING_RATE_HZ {
            return Err(format!("unexpected_sample_rate:{}", chunk.sample_rate));
        }
        let bytes = decode_base64(&chunk.pcm_f32_b64).ok_or("chunk_not_base64")?;
        if bytes.len() != chunk.samples * 4 {
            return Err(format!("chunk_length_mismatch:{expected}"));
        }
        samples.extend(
            bytes
                .as_chunks::<4>()
                .0
                .iter()
                .map(|b| f32::from_le_bytes(*b)),
        );
    }
    if samples.iter().any(|s| !s.is_finite()) {
        return Err("audio_not_finite".to_string());
    }
    Ok((samples, rate))
}

pub fn downsample_to_hearing_rate(samples: &[f32], rate: u32) -> Vec<u8> {
    let step = f64::from(rate) / f64::from(HEARING_RATE_HZ);
    let count = (samples.len() as f64 / step) as usize;
    (0..count)
        .flat_map(|n| {
            let centre = n as f64 * step;
            let from = (centre - step).ceil().max(0.0) as usize;
            let (mut sum, mut weights) = (0.0, 0.0);
            for (at, sample) in samples.iter().enumerate().skip(from) {
                let weight = 1.0 - (at as f64 - centre).abs() / step;
                if weight <= 0.0 && at as f64 > centre {
                    break;
                }
                sum += f64::from(*sample) * weight.max(0.0);
                weights += weight.max(0.0);
            }
            let level = (sum / weights).clamp(-1.0, 1.0);
            ((level * f64::from(i16::MAX)) as i16).to_le_bytes()
        })
        .collect()
}

fn blank_report(phrase: &str) -> LoopbackReport {
    LoopbackReport {
        spoken: phrase.to_string(),
        limitation: LIMITATION,
        ..LoopbackReport::default()
    }
}

fn speak(
    serena: &OfflineNdjsonVoiceDaemon,
    phrase: &str,
    report: &mut LoopbackReport,
) -> Result<PcmUtterance, String> {
    let describe = |fault: VoiceFault| fault.to_string();
    serena.prewarm(ComputeDevice::GpuMetal).map_err(describe)?;
    let started = Instant::now();
    let mut chunks = Vec::new();
    let request = TtsRequest::sentence(REQUEST_ID, phrase);
    let summary = synthesize_with_recovery(serena, &request, &mut |event| match event {
        TtsStreamEvent::Chunk(chunk) => chunks.push(chunk),
        TtsStreamEvent::RestartedFromBeginning { .. } => chunks.clear(),
    })
    .map_err(describe)?;
    report.synthesis_ms = started.elapsed().as_millis() as u64;
    report.first_chunk_ms = summary.ttfb_ms;
    report.chunks = chunks.len();
    let (samples, rate) = assemble_speech(&chunks)?;
    report.audio_ms = samples.len() as u64 * 1000 / u64::from(rate);
    report.peak = samples.iter().fold(0.0, |peak, s| peak.max(s.abs()));
    let pcm = downsample_to_hearing_rate(&samples, rate);
    PcmUtterance::try_from_pcm16(REQUEST_ID, pcm, HEARING_RATE_HZ)
        .map_err(|rejection| rejection.code().to_string())
}

fn listen(
    listener: &OfflineNdjsonVoiceDaemon,
    utterance: &PcmUtterance,
    report: &mut LoopbackReport,
) -> Result<(), String> {
    if let Some(hold) = screen_audio(utterance) {
        return Err(format!("audio_held:{hold:?}"));
    }
    let failover = DeviceFailover::default();
    let heard = transcribe_with_failover(listener, &failover, utterance, "Chinese", &mut |_| {})
        .map_err(|fault| fault.to_string())?;
    report.recognition_ms = heard.elapsed_ms;
    report.recognition_device = Some(heard.device_used);
    report.heard = heard.text;
    if let Some(hold) = screen_text(&report.heard, None) {
        return Err(format!("text_held:{hold:?}"));
    }
    if spoken_words(&report.heard) != spoken_words(&report.spoken) {
        return Err("transcript_mismatch".to_string());
    }
    Ok(())
}

fn exits_cleanly(engine: &OfflineNdjsonVoiceDaemon) -> bool {
    let group = engine.active_pgid();
    engine.shutdown();
    let deadline = Instant::now() + EXIT_WAIT;
    while !group.is_none_or(is_process_group_dead_esrch) {
        if Instant::now() >= deadline {
            return false;
        }
        thread::sleep(Duration::from_millis(10));
    }
    true
}
