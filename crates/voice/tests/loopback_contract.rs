mod support;

use serde_json::{json, Value};
use studio_voice::live_voice_daemon::TtsAudioChunk;
use studio_voice::loopback::{
    assemble_speech, check_loopback, downsample_to_hearing_rate, LoopbackReport, LOOPBACK_PHRASE,
};
use studio_voice::pcm_replay_ring::encode_base64;
use support::MockEngines;

fn check(tag: &str, behaviour: Value) -> (LoopbackReport, MockEngines) {
    let engines = MockEngines::new(tag, behaviour);
    let report = check_loopback(
        engines.tts_spec(),
        engines.asr_spec(),
        LOOPBACK_PHRASE,
        None,
    );
    (report, engines)
}

fn chunk(chunk_idx: u32, samples: &[f32]) -> TtsAudioChunk {
    let bytes: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
    TtsAudioChunk {
        chunk_idx,
        sample_rate: 24_000,
        samples: samples.len(),
        ttfb_ms: 1,
        pcm_f32_b64: encode_base64(&bytes),
    }
}

#[test]
fn contract_loopback_positive_spoken_phrase_is_heard_back_ignoring_punctuation() {
    let heard = "今天下午我们一起去公园散步 然后回家做晚饭";
    let (report, engines) = check("loop-ok", json!({"tone": 0.3, "transcript": heard}));
    assert_eq!(report.failure, None);
    assert!(report.ok && report.engines_exited);
    assert_eq!((report.chunks, report.audio_ms), (2, 800));
    assert!((report.peak - 0.3).abs() < 0.01);
    assert_eq!(report.heard, heard);
    assert_eq!(engines.spawned_devices(), ["gpu", "gpu"]);
}

#[test]
fn contract_loopback_positive_resampling_keeps_length_and_speech_band() {
    let tone = |hz: f64| -> Vec<f32> {
        (0..24_000)
            .map(|n| (0.5 * (std::f64::consts::TAU * hz * f64::from(n) / 24_000.0).sin()) as f32)
            .collect()
    };
    let loudness = |pcm: &[u8]| -> f64 {
        let levels = pcm.as_chunks::<2>().0.iter();
        let energy: f64 = levels
            .map(|s| (f64::from(i16::from_le_bytes(*s)) / 32_768.0).powi(2))
            .sum();
        (energy / (pcm.len() / 2) as f64).sqrt()
    };
    let voice = downsample_to_hearing_rate(&tone(300.0), 24_000);
    assert_eq!(voice.len(), 32_000);
    assert!((loudness(&voice) - 0.3535).abs() < 0.01);
    let hiss = downsample_to_hearing_rate(&tone(11_000.0), 24_000);
    assert!(loudness(&hiss) < 0.1, "{}", loudness(&hiss));
}

#[test]
fn contract_loopback_negative_wrong_silent_or_broken_audio_fails_the_check() {
    let cases = [
        (
            json!({"tone": 0.3, "transcript": "今天下午我们一起去公园"}),
            "transcript_mismatch",
        ),
        (
            json!({"tone": 0.3, "transcript": "嗯。"}),
            "text_held:FillerOnly",
        ),
        (
            json!({"tone": 0.0, "transcript": LOOPBACK_PHRASE}),
            "audio_held:NoSpeech",
        ),
        (
            json!({"tone": 0.3, "skip_chunks": 1}),
            "chunk_out_of_order:1",
        ),
        (json!({"chunks": 0}), "no_audio_synthesized"),
        (
            json!({"tone": 0.3, "fault_at_infer": "bad input"}),
            "voice_engine_rejected_request:bad input",
        ),
    ];
    for (index, (behaviour, expected)) in cases.into_iter().enumerate() {
        let (report, _engines) = check(&format!("loop-bad-{index}"), behaviour);
        assert!(!report.ok);
        assert_eq!(report.failure.as_deref(), Some(expected));
        assert!(report.engines_exited, "{expected}");
    }

    let broken = assemble_speech(&[chunk(0, &[0.1, f32::NAN])]);
    assert_eq!(broken, Err("audio_not_finite".to_string()));
    let mut short = chunk(0, &[0.1, 0.2]);
    short.samples = 3;
    assert_eq!(
        assemble_speech(&[short]),
        Err("chunk_length_mismatch:0".to_string())
    );
    let mut slower = chunk(1, &[0.1]);
    slower.sample_rate = 22_050;
    assert_eq!(
        assemble_speech(&[chunk(0, &[0.1]), slower]),
        Err("unexpected_sample_rate:22050".to_string())
    );
}
