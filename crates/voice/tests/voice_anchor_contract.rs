mod support;

use serde_json::json;
use std::fs;
use std::os::unix::fs::symlink;
use std::path::PathBuf;
use studio_glacier::egress_client::sha256_hex;
use studio_seams::ComputeDevice;
use studio_voice::live_voice_daemon::{
    ExternalVoiceAssets, OfflineNdjsonVoiceDaemon, VoiceEnginePhase,
};
use studio_voice::voice_anchor::{
    verify_anchor, AnchorInspection, AnchorLock, AnchorRejection, AnchorStatus,
    ALLOWED_SAMPLE_RATES_HZ, MAX_ANCHOR_BYTES, SERENA_ANCHOR_BYTES, SERENA_ANCHOR_SHA256,
    SERENA_SAMPLE_RATE_HZ,
};
use studio_voice::voice_stage::VoiceFault;
use support::{anchor_wav, lock_for, unique_tmp_dir, MockEngines};

fn installed_serena_anchor() -> Option<PathBuf> {
    let home = std::env::var_os("HOME").map(PathBuf::from)?;
    Some(home.join(".config/agent-kernel/voice/anchors/serena_alto_anchor.wav"))
        .filter(|p| p.is_file())
}

fn non_pcm_wav(sample_rate: u32, format_tag: u16) -> Vec<u8> {
    let mut wav = anchor_wav(sample_rate);
    wav[20..22].copy_from_slice(&format_tag.to_le_bytes());
    wav
}

#[test]
fn contract_voice_anchor_positive_accepts_default_serena_and_valid_custom_wavs() {
    let lock = AnchorLock::serena();
    assert_eq!(lock.sha256, SERENA_ANCHOR_SHA256);
    assert_eq!(
        (lock.byte_len, lock.sample_rate_hz),
        (SERENA_ANCHOR_BYTES, SERENA_SAMPLE_RATE_HZ)
    );
    assert_eq!(
        (SERENA_ANCHOR_BYTES, SERENA_SAMPLE_RATE_HZ),
        (253_484, 24_000)
    );

    let dir = unique_tmp_dir("anchor-pos");
    let path = dir.join("anchor.wav");
    let bytes = anchor_wav(24_000);
    fs::write(&path, &bytes).expect("write");
    let verified = verify_anchor(&path, &lock_for(&bytes, 24_000)).expect("verified");
    assert_eq!(verified.sample_rate_hz, 24_000);
    assert_eq!(verified.status, AnchorStatus::DefaultSerena);
    assert!(verified.warning.is_none());
    let inspection = AnchorInspection::inspect(Some(&path), &lock_for(&bytes, 24_000));
    assert!(inspection.verified);
    assert_eq!(inspection.status, AnchorStatus::DefaultSerena);
    assert!(inspection.warning.is_none() && inspection.rejection.is_none());

    // Custom local PCM WAVs with any supported sample rate and different SHA-256 succeed as CustomVoice.
    for rate in ALLOWED_SAMPLE_RATES_HZ {
        let mut custom = anchor_wav(rate);
        *custom.last_mut().expect("byte") ^= 0x55;
        let custom_path = dir.join(format!("custom-{rate}.wav"));
        fs::write(&custom_path, &custom).expect("write custom");
        let verified = verify_anchor(&custom_path, &lock).expect("custom voice allowed");
        assert_eq!(verified.sample_rate_hz, rate);
        assert_eq!(verified.status, AnchorStatus::CustomVoice);
        assert!(verified
            .warning
            .as_deref()
            .is_some_and(|w| w.contains("custom_voice_anchor")));
        let inspect = AnchorInspection::inspect(Some(&custom_path), &lock);
        assert!(inspect.verified);
        assert_eq!(inspect.status, AnchorStatus::CustomVoice);
        assert_eq!(inspect.sample_rate_hz, rate);
        assert_eq!(inspect.actual_sha256, Some(sha256_hex(&custom)));
        assert!(inspect.warning.is_some() && inspect.rejection.is_none());
    }

    if let Some(real) = installed_serena_anchor() {
        let verified = verify_anchor(&real, &lock).expect("installed Serena anchor is authentic");
        assert_eq!(verified.status, AnchorStatus::DefaultSerena);
    }
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn contract_voice_anchor_negative_rejects_unsafe_files_invalid_wavs_and_bad_rates() {
    let dir = unique_tmp_dir("anchor-neg");
    let path = dir.join("anchor.wav");
    let bytes = anchor_wav(24_000);
    let lock = lock_for(&bytes, 24_000);

    assert_eq!(verify_anchor(&path, &lock), Err(AnchorRejection::Missing));

    // Directory & symlink must still be rejected.
    let sub = dir.join("subdir");
    fs::create_dir_all(&sub).expect("mkdir");
    assert_eq!(
        verify_anchor(&sub, &lock),
        Err(AnchorRejection::NotRegularFile)
    );
    let link = dir.join("link.wav");
    fs::write(&path, &bytes).expect("write");
    symlink(&path, &link).expect("symlink");
    assert_eq!(
        verify_anchor(&link, &lock),
        Err(AnchorRejection::NotRegularFile)
    );

    // Unsupported sample rates must be rejected.
    for bad_rate in [8_000u32, 11_025, 32_000, 96_000] {
        let bad = anchor_wav(bad_rate);
        fs::write(&path, &bad).expect("write bad rate");
        assert_eq!(
            verify_anchor(&path, &lock),
            Err(AnchorRejection::UnsupportedSampleRate { got: bad_rate })
        );
    }

    // Non-PCM WAV (IEEE float format=3) and corrupted headers must be rejected.
    fs::write(&path, non_pcm_wav(24_000, 3)).expect("write float wav");
    assert_eq!(verify_anchor(&path, &lock), Err(AnchorRejection::NotPcmWav));

    let not_audio = b"RIFF0000WAVEjunk".to_vec();
    fs::write(&path, &not_audio).expect("write junk");
    assert_eq!(verify_anchor(&path, &lock), Err(AnchorRejection::NotPcmWav));

    // Files exceeding 20 MiB must be rejected before loading.
    let oversized_path = dir.join("too_big.wav");
    let file = fs::File::create(&oversized_path).expect("create");
    file.set_len(MAX_ANCHOR_BYTES + 1).expect("truncate");
    assert_eq!(
        verify_anchor(&oversized_path, &lock),
        Err(AnchorRejection::TooLarge {
            max: MAX_ANCHOR_BYTES,
            got: MAX_ANCHOR_BYTES + 1,
        })
    );
    let inspect = AnchorInspection::inspect(Some(&oversized_path), &lock);
    assert!(!inspect.verified);
    assert_eq!(inspect.status, AnchorStatus::Rejected);
    assert_eq!(inspect.rejection.as_deref(), Some("too_large"));

    let _ = fs::remove_dir_all(dir);
}

#[test]
fn contract_voice_anchor_positive_and_negative_startup_checks_allow_custom_and_block_toctou_swap() {
    let engines = MockEngines::new("anchor-start", json!({}));

    // Invalid (non-PCM) anchor stops startup before spawning Python.
    fs::write(engines.anchor_path(), b"not-a-wav").expect("corrupt");
    let daemon = OfflineNdjsonVoiceDaemon::new(engines.tts_spec(), None);
    let fault = daemon
        .prewarm(ComputeDevice::GpuMetal)
        .expect_err("invalid wav");
    assert!(matches!(
        fault,
        VoiceFault::AnchorRejected(AnchorRejection::NotPcmWav)
    ));
    assert!(engines.spawned_devices().is_empty());
    assert_eq!(daemon.snapshot().spawn_count, 0);

    // Custom local PCM WAV (44.1 kHz, different SHA-256) starts cleanly when engine reports matching sha+rate.
    let mut custom = anchor_wav(44_100);
    custom[500] ^= 0x01;
    let custom_sha = sha256_hex(&custom);
    fs::write(engines.anchor_path(), &custom).expect("write custom");
    engines.set_behaviour(json!({"anchor_sha256": custom_sha, "sample_rate": 44_100}));
    daemon
        .prewarm(ComputeDevice::GpuMetal)
        .expect("custom voice anchor starts cleanly");
    daemon.shutdown();

    // Mid-load TOCTOU file swap is still detected and fails the engine.
    fs::write(engines.anchor_path(), anchor_wav(24_000)).expect("restore");
    engines.set_behaviour(json!({"touch_anchor_during_load": true}));
    let fault = daemon
        .prewarm(ComputeDevice::GpuMetal)
        .expect_err("anchor swapped while loading");
    assert!(matches!(
        fault,
        VoiceFault::AnchorRejected(AnchorRejection::Sha256Mismatch { .. })
    ));
    assert_eq!(daemon.snapshot().phase, VoiceEnginePhase::Failed);
    assert_eq!(daemon.active_pgid(), None);

    // Engine reporting wrong SHA-256 or wrong sample rate is still rejected.
    fs::write(engines.anchor_path(), anchor_wav(24_000)).expect("restore");
    for disagreement in [
        json!({"anchor_sha256": "0".repeat(64)}),
        json!({"sample_rate": 16_000}),
    ] {
        engines.set_behaviour(disagreement);
        assert!(matches!(
            daemon.prewarm(ComputeDevice::GpuMetal),
            Err(VoiceFault::AnchorRejected(
                AnchorRejection::EngineDisagrees(_)
            ))
        ));
    }

    engines.set_behaviour(json!({}));
    daemon
        .prewarm(ComputeDevice::GpuMetal)
        .expect("genuine anchor starts");
    assert_eq!(
        engines.log_lines("anchor.log").last().map(String::as_str),
        engines.anchor_path().to_str()
    );
}

#[test]
fn contract_voice_assets_discover_searches_ak_hf_home_and_huggingface_hub() {
    let dir = unique_tmp_dir("hf-discover");
    let ak_hf = dir.join(".config/agent-kernel/voice/hf");
    fs::create_dir_all(ak_hf.join("hub/models--mlx-community--Qwen3-ASR-1.7B-4bit")).expect("asr");
    fs::create_dir_all(ak_hf.join("models--mlx-community--Qwen3-TTS-12Hz-1.7B-Base-8bit"))
        .expect("tts");

    let discovered = ExternalVoiceAssets::discover_with_home(Some(&dir), None);
    assert!(discovered.hf_cache_has_qwen3_asr);
    assert!(discovered.hf_cache_has_qwen3_tts);

    // Also verifies explicit HF_HOME override when home has no cached models.
    let empty_home = unique_tmp_dir("hf-empty-home");
    let custom_hf = unique_tmp_dir("hf-env");
    fs::create_dir_all(custom_hf.join("hub/models--mlx-community--Qwen3-ASR-1.7B-4bit"))
        .expect("env asr");
    let env_discovered =
        ExternalVoiceAssets::discover_with_home(Some(&empty_home), Some(&custom_hf));
    assert!(env_discovered.hf_cache_has_qwen3_asr);
    assert!(!env_discovered.hf_cache_has_qwen3_tts);

    // And legacy ~/.cache/huggingface/hub continues to work.
    let legacy_home = unique_tmp_dir("hf-legacy");
    fs::create_dir_all(
        legacy_home
            .join(".cache/huggingface/hub/models--mlx-community--Qwen3-TTS-12Hz-1.7B-Base-8bit"),
    )
    .expect("legacy tts");
    let legacy = ExternalVoiceAssets::discover_with_home(Some(&legacy_home), None);
    assert!(!legacy.hf_cache_has_qwen3_asr);
    assert!(legacy.hf_cache_has_qwen3_tts);

    let _ = fs::remove_dir_all(dir);
    let _ = fs::remove_dir_all(empty_home);
    let _ = fs::remove_dir_all(custom_hf);
    let _ = fs::remove_dir_all(legacy_home);
}
