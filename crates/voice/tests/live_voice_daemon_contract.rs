mod support;

use serde_json::json;
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use studio_glacier::estop_controller::DirectEStopController;
use studio_glacier::process_supervisor::is_process_group_dead_esrch;
use studio_seams::ComputeDevice::{CpuFallback, GpuMetal};
use studio_voice::live_voice_daemon::{
    OfflineNdjsonVoiceDaemon, TtsRequest, VoiceEnginePhase, VoiceEngineSpec,
    METAL_CACHE_CLEAR_INTERVAL,
};
use studio_voice::pcm_replay_ring::decode_base64;
use studio_voice::voice_stage::{VoiceFault, VoiceStage, VoiceStageBudget};
use support::{expected_transcript, quick_budget, utterance, MockEngines};

fn wait_until(what: &str, condition: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !condition() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        thread::sleep(Duration::from_millis(5));
    }
}

fn spoken_text(chunk_b64: &str) -> String {
    String::from_utf8(decode_base64(chunk_b64).expect("b64")).expect("utf8")
}

fn synthesize(
    daemon: &OfflineNdjsonVoiceDaemon,
    req_id: &str,
    text: &str,
) -> (Result<usize, VoiceFault>, Vec<String>) {
    let mut heard = Vec::new();
    let result = daemon.synthesize(
        &TtsRequest::sentence(req_id, text),
        GpuMetal,
        &mut |chunk| heard.push(spoken_text(&chunk.pcm_f32_b64)),
    );
    (result.map(|s| s.chunks_received), heard)
}

#[test]
fn contract_live_voice_daemon_positive_separates_protocol_ready_from_model_loaded() {
    let engines = MockEngines::new("phases", json!({"load_delay": 0.4}));
    let seen = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&seen);
    let daemon = Arc::new(
        OfflineNdjsonVoiceDaemon::new(engines.asr_spec(), None)
            .with_observer(move |s| sink.lock().expect("sink").push(s.phase)),
    );
    assert_eq!(daemon.snapshot().phase, VoiceEnginePhase::Cold);
    assert_eq!(daemon.snapshot().spawn_count, 0);

    let warming = Arc::clone(&daemon);
    let prewarm = thread::spawn(move || warming.prewarm(GpuMetal));
    wait_until("protocol_ready", || {
        daemon.snapshot().phase == VoiceEnginePhase::ProtocolReady
    });

    let first_sentence = utterance("first-sentence", 600);
    let reply = daemon
        .transcribe(&first_sentence, "Chinese", GpuMetal)
        .expect("sentence spoken during model load is kept");
    assert_eq!(reply.text, expected_transcript(&first_sentence));
    prewarm.join().expect("join").expect("prewarm");
    assert_eq!(
        *seen.lock().expect("seen"),
        [
            VoiceEnginePhase::Starting,
            VoiceEnginePhase::ProtocolReady,
            VoiceEnginePhase::ModelLoaded
        ]
    );
    let snapshot = daemon.snapshot();
    assert_eq!(
        (snapshot.spawn_count, snapshot.completed_inferences),
        (1, 1)
    );

    let pgid = daemon.active_pgid().expect("running");
    daemon.shutdown();
    assert!(is_process_group_dead_esrch(pgid));
    assert_eq!(daemon.snapshot().phase, VoiceEnginePhase::Cold);
}

#[test]
fn contract_live_voice_daemon_positive_barge_in_is_immediate_and_keeps_the_loaded_model() {
    let engines = MockEngines::new("barge", json!({"chunks": 8, "chunk_delay": 0.4}));
    let daemon = Arc::new(OfflineNdjsonVoiceDaemon::new(engines.tts_spec(), None));
    daemon.prewarm(GpuMetal).expect("prewarm");

    let speaker = Arc::clone(&daemon);
    let first_chunk = Arc::new(Mutex::new(None));
    let mark = Arc::clone(&first_chunk);
    let speech = thread::spawn(move || {
        speaker.synthesize(
            &TtsRequest::sentence("msg-1", "旧回答"),
            GpuMetal,
            &mut |_| *mark.lock().expect("mark") = Some(Instant::now()),
        )
    });
    wait_until("first chunk", || {
        first_chunk.lock().expect("first").is_some()
    });
    let queued = Arc::clone(&daemon);
    let waiting = thread::spawn(move || synthesize(&queued, "msg-1b", "旧回答的下一句"));
    thread::sleep(Duration::from_millis(50));

    let started = Instant::now();
    assert!(daemon.cancel("active"));
    assert_eq!(speech.join().expect("join"), Err(VoiceFault::Cancelled));
    assert!(started.elapsed() < Duration::from_millis(200));
    let (queued_result, queued_audio) = waiting.join().expect("join");
    assert_eq!(queued_result, Err(VoiceFault::Cancelled));
    assert!(queued_audio.is_empty());

    let (result, heard) = synthesize(&daemon, "msg-1", "新回答");
    assert_eq!(result, Ok(8));
    assert!(heard.iter().all(|h| h.starts_with("新回答|")), "{heard:?}");
    assert_eq!(daemon.snapshot().spawn_count, 1);
    assert!(!daemon.cancel("active"), "nothing left to cancel");
}

#[test]
fn contract_live_voice_daemon_positive_clears_metal_cache_every_sixteen_requests() {
    let engines = MockEngines::new("cache", json!({"chunks": 1}));
    let daemon = OfflineNdjsonVoiceDaemon::new(engines.tts_spec(), None);
    for i in 0..METAL_CACHE_CLEAR_INTERVAL - 1 {
        synthesize(&daemon, &format!("s{i}"), "句子")
            .0
            .expect("speak");
    }
    assert!(engines.log_lines("cache.log").is_empty());
    for i in 0..=METAL_CACHE_CLEAR_INTERVAL {
        synthesize(&daemon, &format!("t{i}"), "句子")
            .0
            .expect("speak");
    }
    wait_until("second clear", || engines.log_lines("cache.log").len() == 2);
    assert!(daemon.snapshot().cache_clears >= 1);
}

#[test]
fn contract_live_voice_daemon_positive_cpu_worker_runs_in_float32_after_gpu_worker_is_gone() {
    let engines = MockEngines::new("device", json!({}));
    let daemon = OfflineNdjsonVoiceDaemon::new(engines.asr_spec(), None);
    let speech = utterance("u1", 300);
    let gpu = daemon
        .transcribe(&speech, "Chinese", GpuMetal)
        .expect("gpu");
    let gpu_pgid = daemon.active_pgid().expect("gpu running");
    let cpu = daemon
        .transcribe(&speech, "Chinese", CpuFallback)
        .expect("cpu");
    assert!(is_process_group_dead_esrch(gpu_pgid));
    assert_eq!(gpu.model_id, "mock-asr-gpu-bfloat16");
    assert_eq!(cpu.model_id, "mock-asr-cpu-float32");
    assert_eq!(gpu.text, cpu.text);
    assert_eq!(engines.spawned_devices(), ["gpu", "cpu"]);
}

#[test]
fn contract_live_voice_daemon_negative_each_stage_times_out_on_its_own_budget() {
    let short = Duration::from_millis(250);
    let secs = Duration::from_secs(5);
    let budget = |protocol, model_load, first, steady, total| VoiceStageBudget {
        protocol,
        model_load,
        first_inference: first,
        steady_inference: steady,
        tts_total: total,
        ..quick_budget()
    };
    let asr = |behaviour, gpu_budget, warm: bool| {
        let engines = MockEngines::new("stage-asr", json!({}));
        let daemon = OfflineNdjsonVoiceDaemon::new(
            VoiceEngineSpec {
                gpu_budget,
                ..engines.asr_spec()
            },
            None,
        );
        engines.set_behaviour(behaviour);
        let speech = utterance("u", 300);
        if warm {
            daemon
                .transcribe(&speech, "Chinese", GpuMetal)
                .expect("warm inference");
        }
        let fault = daemon
            .transcribe(&speech, "Chinese", GpuMetal)
            .expect_err("timeout");
        assert_eq!(daemon.snapshot().phase, VoiceEnginePhase::Failed);
        assert_eq!(daemon.active_pgid(), None);
        for wav in engines.log_lines("tmp_wavs.log") {
            let path = PathBuf::from(wav);
            assert!(!path.exists(), "recording left behind: {path:?}");
            assert!(!path.parent().expect("scratch").exists());
        }
        fault.stage()
    };
    assert_eq!(
        asr(
            json!({"ready_delay": 3}),
            budget(short, secs, secs, secs, secs),
            false
        ),
        Some(VoiceStage::Protocol)
    );
    assert_eq!(
        asr(
            json!({"load_delay": 3}),
            budget(secs, short, secs, secs, secs),
            false
        ),
        Some(VoiceStage::ModelLoad)
    );
    assert_eq!(
        asr(
            json!({"infer_delay": 3}),
            budget(secs, secs, short, secs, secs),
            false
        ),
        Some(VoiceStage::FirstInference)
    );
    assert_eq!(
        asr(
            json!({"infer_delay": 0.6}),
            budget(secs, secs, secs, short, secs),
            true
        ),
        Some(VoiceStage::SteadyInference)
    );

    let tts = |behaviour, gpu_budget| {
        let engines = MockEngines::new("stage-tts", behaviour);
        let daemon = OfflineNdjsonVoiceDaemon::new(
            VoiceEngineSpec {
                gpu_budget,
                ..engines.tts_spec()
            },
            None,
        );
        synthesize(&daemon, "s", "一句话")
            .0
            .expect_err("timeout")
            .stage()
    };
    assert_eq!(
        tts(
            json!({"ignore_ping": true, "load_delay": 3}),
            budget(short, secs, secs, secs, secs)
        ),
        Some(VoiceStage::Protocol)
    );
    assert_eq!(
        tts(
            json!({"chunks": 5, "chunk_delay": 3}),
            budget(secs, secs, secs, short, secs)
        ),
        Some(VoiceStage::SteadyInference)
    );
    assert_eq!(
        tts(
            json!({"chunks": 50, "chunk_delay": 0.1}),
            budget(secs, secs, secs, secs, Duration::from_millis(1200))
        ),
        Some(VoiceStage::TtsTotal)
    );
}

#[test]
fn contract_live_voice_daemon_negative_estop_and_shutdown_are_not_crashes_and_never_respawn() {
    let engines = MockEngines::new("estop", json!({"infer_delay": 5}));
    let estop = Arc::new(DirectEStopController::new(1));
    let daemon = Arc::new(OfflineNdjsonVoiceDaemon::new(
        engines.asr_spec(),
        Some(Arc::clone(&estop)),
    ));
    daemon.prewarm(GpuMetal).expect("prewarm");
    assert_eq!(estop.registered_pgid_count(), 1);
    let busy = Arc::clone(&daemon);
    let speech = thread::spawn(move || busy.transcribe(&utterance("u", 300), "Chinese", GpuMetal));
    wait_until("inference", || {
        !engines.log_lines("tmp_wavs.log").is_empty()
    });
    assert_eq!(estop.trigger_estop("test").pgids_signaled, 1);
    assert_eq!(speech.join().expect("join"), Err(VoiceFault::EstopEngaged));
    assert_eq!(
        daemon.prewarm(GpuMetal),
        Err(VoiceFault::EstopEngaged),
        "an engaged E-Stop blocks new engines"
    );
    assert_eq!(engines.spawned_devices().len(), 1);
    assert_eq!(daemon.snapshot().last_fault, None);

    let code = estop.issue_reset_code().expect("code");
    estop.human_reset(&code).expect("reset");
    engines.set_behaviour(json!({"infer_delay": 5}));
    daemon.prewarm(GpuMetal).expect("usable after reset");
    let busy = Arc::clone(&daemon);
    let speech = thread::spawn(move || busy.transcribe(&utterance("u2", 300), "Chinese", GpuMetal));
    wait_until("second inference", || {
        engines.log_lines("tmp_wavs.log").len() == 2
    });
    let started = Instant::now();
    daemon.shutdown();
    assert!(started.elapsed() < Duration::from_secs(2));
    assert_eq!(speech.join().expect("join"), Err(VoiceFault::Cancelled));
    assert_eq!(engines.spawned_devices().len(), 2);
    assert_eq!(daemon.active_pgid(), None);
}

#[test]
fn contract_live_voice_daemon_negative_reports_broken_engines_and_foreign_audio() {
    let engines = MockEngines::new("broken", json!({"hears_other_audio": true}));
    let daemon = OfflineNdjsonVoiceDaemon::new(engines.asr_spec(), None);
    let speech = utterance("u", 300);
    assert!(matches!(
        daemon.transcribe(&speech, "Chinese", GpuMetal),
        Err(VoiceFault::ProtocolViolation(_))
    ));

    engines.set_behaviour(json!({"exit_before_ready": "ModuleNotFoundError: mlx_audio"}));
    match daemon.transcribe(&speech, "Chinese", GpuMetal) {
        Err(VoiceFault::SpawnFailed(detail)) => {
            assert!(detail.contains("ModuleNotFoundError"), "{detail}");
        }
        other => panic!("unexpected {other:?}"),
    }

    let missing = OfflineNdjsonVoiceDaemon::new(
        VoiceEngineSpec::asr(
            PathBuf::from("/usr/bin/python3"),
            engines.dir.join("missing.py"),
        ),
        None,
    );
    assert!(matches!(
        missing.transcribe(&speech, "Chinese", GpuMetal),
        Err(VoiceFault::AssetMissing(_))
    ));
    assert_eq!(missing.snapshot().spawn_count, 0);
}

#[test]
fn contract_live_voice_daemon_negative_sandbox_blocks_network_for_every_worker() {
    let engines = MockEngines::new("network", json!({}));
    fs::write(
        engines.dir.join("mock_asr.py"),
        r#"
import json, socket, sys
print(json.dumps({"event": "ready"}), flush=True)
for raw in sys.stdin:
    req = json.loads(raw)
    try:
        socket.create_connection(("1.1.1.1", 443), timeout=1).close()
        print(json.dumps({"id": req["id"], "ok": True}), flush=True)
    except OSError as exc:
        print(json.dumps({"id": req["id"], "ok": False, "error": f"network_blocked:{exc.errno}"}), flush=True)
"#,
    )
    .expect("write probe");
    let daemon = OfflineNdjsonVoiceDaemon::new(engines.asr_spec(), None);
    assert_eq!(
        daemon.prewarm(GpuMetal),
        Err(VoiceFault::EngineUnavailable(
            "network_blocked:1".to_string()
        ))
    );
}

#[test]
fn contract_live_voice_daemon_positive_preview_uses_only_a_loaded_idle_engine() {
    let engines = MockEngines::new("preview", json!({}));
    let daemon = Arc::new(OfflineNdjsonVoiceDaemon::new(engines.asr_spec(), None));
    let speech = utterance("growing", 500);
    assert_eq!(daemon.preview(&speech, "Chinese"), Ok(None));
    assert!(
        engines.spawned_devices().is_empty(),
        "a preview never starts Python"
    );

    daemon.prewarm(GpuMetal).expect("prewarm");
    let heard = daemon
        .preview(&speech, "Chinese")
        .expect("preview")
        .expect("engine is idle");
    assert_eq!(heard.text, expected_transcript(&speech));

    engines.set_behaviour(json!({"infer_delay": 0.6}));
    let final_run = {
        let daemon = Arc::clone(&daemon);
        thread::spawn(move || daemon.transcribe(&utterance("final", 700), "Chinese", GpuMetal))
    };
    wait_until("final inference", || {
        engines.log_lines("tmp_wavs.log").len() == 2
    });
    let started = Instant::now();
    assert_eq!(daemon.preview(&speech, "Chinese"), Ok(None));
    assert!(
        started.elapsed() < Duration::from_millis(200),
        "a preview never queues behind a final"
    );
    assert!(final_run.join().expect("join").is_ok());
    assert_eq!(daemon.snapshot().spawn_count, 1);
}

#[test]
fn contract_live_voice_daemon_negative_preview_never_runs_on_the_slow_cpu_worker() {
    let engines = MockEngines::new("preview-cpu", json!({}));
    let daemon = OfflineNdjsonVoiceDaemon::new(engines.asr_spec(), None);
    daemon.prewarm(CpuFallback).expect("cpu worker");
    assert_eq!(
        daemon.preview(&utterance("growing", 500), "Chinese"),
        Ok(None)
    );
    assert_eq!(engines.spawned_devices(), ["cpu"]);
    assert!(engines.log_lines("tmp_wavs.log").is_empty());
}
