#[path = "../../voice/tests/support/mod.rs"]
mod support;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::Router;
use http_body_util::BodyExt;
use serde_json::{json, Value};
use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::thread;
use std::time::{Duration, Instant};
use studio_server::studio_runtime::{build_studio_router, StudioAppState, StudioServerConfig};
use studio_server::voice_runtime::{Reading, ReadingEvent, VoiceRuntimeConfig};
use studio_voice::idle_unload::{IdleOutcome, VoiceClock, MODEL_IDLE_UNLOAD_AFTER};
use studio_voice::live_voice_daemon::ExternalVoiceAssets;
use studio_voice::loopback::LOOPBACK_PHRASE;
use studio_voice::voice_stage::{VoiceFault, VoiceStageBudget};
use support::{
    expected_transcript, fake_mlx_python, unique_tmp_dir, utterance, MockEngines, GPU_OUT_OF_MEMORY,
};
use tower::ServiceExt;

const TOKEN: &str = "voice-runtime-contract-token-123";

struct Harness {
    root: PathBuf,
    engines: MockEngines,
    state: Arc<StudioAppState>,
    app: Router,
}

impl Harness {
    fn new(tag: &str, behaviour: Value) -> Self {
        Self::with_budget(tag, behaviour, VoiceStageBudget::gpu())
    }

    fn with_budget(tag: &str, behaviour: Value, gpu_budget: VoiceStageBudget) -> Self {
        Self::build(tag, behaviour, gpu_budget, None)
    }

    // RATIONALE: F02-01 R07 needs the real HyperDive daemon next to the fake voice engines, so the daemon binary is linked under this test's own folder and can be found and killed by that unique path.
    fn with_real_hyperdive(tag: &str) -> (Self, PathBuf) {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
        let bin = std::env::var_os("CARGO_TARGET_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| root.join("target"))
            .join("debug/studio-hyperdive");
        if !bin.is_file() {
            let built = std::process::Command::new("cargo")
                .args(["build", "-q", "--bin", "studio-hyperdive"])
                .current_dir(&root)
                .status()
                .expect("cargo");
            assert!(built.success());
        }
        let link = std::env::temp_dir().join(format!("hd-r07-{}-{tag}", std::process::id()));
        let _ = fs::remove_file(&link);
        std::os::unix::fs::symlink(&bin, &link).expect("link hyperdive");
        let h = Self::build(tag, json!({}), VoiceStageBudget::gpu(), Some(link.clone()));
        (h, link)
    }

    fn build(
        tag: &str,
        behaviour: Value,
        gpu_budget: VoiceStageBudget,
        hyperdive_bin: Option<PathBuf>,
    ) -> Self {
        let root = unique_tmp_dir(tag);
        let engines = MockEngines::new(tag, behaviour);
        let state = StudioAppState::try_new(StudioServerConfig {
            workspace_root: root.clone(),
            data_dir: root.join("data"),
            web_dir: None,
            hyperdive_bin,
            bearer_token: TOKEN.to_string(),
        })
        .expect("state");
        let harness = Self {
            app: build_studio_router(Arc::clone(&state)),
            root,
            engines,
            state,
        };
        harness.configure(gpu_budget, true);
        harness
    }

    fn configure(&self, gpu_budget: VoiceStageBudget, models_installed: bool) {
        self.state
            .voice
            .reconfigure(self.config(gpu_budget, models_installed));
    }

    fn with_fake_time(tag: &str, behaviour: Value) -> (Self, Arc<AtomicU64>) {
        let harness = Self::new(tag, behaviour);
        let elapsed_secs = Arc::new(AtomicU64::new(0));
        let base = Instant::now();
        let source = Arc::clone(&elapsed_secs);
        harness.state.voice.reconfigure(VoiceRuntimeConfig {
            clock: VoiceClock::from_fn(move || {
                base + Duration::from_secs(source.load(Ordering::SeqCst))
            }),
            ..harness.config(VoiceStageBudget::gpu(), true)
        });
        (harness, elapsed_secs)
    }

    fn config(&self, gpu_budget: VoiceStageBudget, models_installed: bool) -> VoiceRuntimeConfig {
        VoiceRuntimeConfig {
            assets: Some(ExternalVoiceAssets {
                python_bin: fake_mlx_python(),
                asr_daemon_script: Some(self.engines.dir.join("mock_asr.py")),
                tts_daemon_script: Some(self.engines.dir.join("mock_tts.py")),
                serena_anchor_wav: Some(self.engines.anchor_path()),
                hf_cache_has_qwen3_asr: models_installed,
                hf_cache_has_qwen3_tts: models_installed,
                strict_offline_sandbox_available: true,
            }),
            anchor_lock: self.engines.anchor_lock(),
            gpu_budget,
            ..VoiceRuntimeConfig::default()
        }
    }

    async fn hear(&self, capture_id: &str) -> Value {
        let (body, transcript) = speech_body(capture_id, 400);
        let (status, heard) = self.call("POST", "/api/voice/transcribe", body).await;
        assert_eq!(status, StatusCode::OK, "{heard}");
        assert_eq!(heard["asr"]["text"], transcript);
        heard
    }

    async fn set_mode(&self, mode: &str) -> Value {
        self.set_window_mode(mode, "").await
    }

    async fn set_window_mode(&self, mode: &str, window_id: &str) -> Value {
        let body = json!({ "mode": mode, "window_id": window_id });
        let (status, session) = self.call("POST", "/api/voice/session", body).await;
        assert_eq!(status, StatusCode::OK, "{session}");
        session
    }

    async fn start_listening(&self, window_id: &str) -> Value {
        let session = self.set_window_mode("continuous", window_id).await;
        self.wait_for_phase("tts", "model_loaded").await;
        let (workspace_id, thread_id) = self.state.active_scope();
        json!({
            "workspace_id": workspace_id,
            "thread_id": thread_id,
            "window_id": window_id,
            "session_gen": session["session_gen"]
        })
    }

    async fn final_for(&self, capture_id: &str, binding: &Value) -> (StatusCode, Value) {
        let (mut body, _) = speech_body(capture_id, 500);
        body["binding"] = binding.clone();
        self.call("POST", "/api/voice/transcribe", body).await
    }

    async fn switch_topic_during_recognition(&self, binding: &Value) {
        while self.engines.log_lines("tmp_wavs.log").is_empty() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let topic = json!({"title": "另一个话题", "select": true});
        let (status, _) = self.call("POST", "/api/threads", topic).await;
        assert_eq!(status, StatusCode::OK);
        let (_, threads) = self.call("GET", "/api/threads", json!({})).await;
        let other = threads["threads"]
            .as_array()
            .expect("threads")
            .iter()
            .filter_map(|t| t["thread_id"].as_str())
            .find(|id| *id != binding["thread_id"])
            .expect("new topic");
        self.call("POST", &format!("/api/threads/{other}/select"), json!({}))
            .await;
    }

    async fn message_count(&self) -> usize {
        let (_, boot) = self.call("GET", "/api/bootstrap", json!({})).await;
        boot["messages"].as_array().map_or(0, Vec::len)
    }

    async fn call(&self, method: &str, path: &str, body: Value) -> (StatusCode, Value) {
        let request = Request::builder()
            .method(method)
            .uri(path)
            .header("authorization", format!("Bearer {TOKEN}"))
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .expect("request");
        let response = self.app.clone().oneshot(request).await.expect("response");
        let status = response.status();
        let bytes = response.into_body().collect().await.expect("body");
        let json = serde_json::from_slice(&bytes.to_bytes()).unwrap_or(Value::Null);
        (status, json)
    }

    async fn status(&self) -> Value {
        let (status, body) = self.call("GET", "/api/voice/status", json!({})).await;
        assert_eq!(status, StatusCode::OK);
        body
    }

    async fn wait_for_phase(&self, engine: &str, phase: &str) -> Value {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let status = self.status().await;
            if status["engines"][engine]["phase"] == phase {
                return status;
            }
            assert!(Instant::now() < deadline, "{engine}!={phase}: {status}");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    fn engine_events(&self) -> Vec<Value> {
        self.state
            .push_history
            .lock()
            .expect("history")
            .iter()
            .filter(|e| e.event_type == "voice_engine_state")
            .map(|e| e.payload.clone())
            .collect()
    }

    fn sentence_events(&self) -> Vec<(String, bool)> {
        let history = self.state.push_history.lock().expect("history");
        history
            .iter()
            .filter(|e| e.event_type == "voice_sentence_ready")
            .map(|e| {
                let sentence = e.payload["sentence"].as_str().unwrap_or_default();
                (sentence.to_string(), e.payload["auto_speak"] == true)
            })
            .collect()
    }

    fn synthesized(&self) -> Vec<Value> {
        self.engines
            .log_lines("jobs.log")
            .iter()
            .map(|line| serde_json::from_str(line).expect("job"))
            .collect()
    }

    async fn open_reading(&self, request_id: &str, text: &str) -> Body {
        let body = json!({
            "text": text, "request_id": request_id, "synthesize_audio": true, "stream": true,
            "opening": true, "message_id": request_id, "window_id": "w1"
        });
        let request = Request::builder()
            .method("POST")
            .uri("/api/voice/tts")
            .header("authorization", format!("Bearer {TOKEN}"))
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .expect("request");
        let response = self.app.clone().oneshot(request).await.expect("response");
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()["content-type"], "application/x-ndjson");
        response.into_body()
    }

    fn mode_events(&self) -> Vec<Value> {
        self.engine_events()
            .iter()
            .filter_map(|e| e.get("mode").cloned())
            .collect()
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        self.state.voice.shutdown();
        let _ = fs::remove_dir_all(&self.root);
    }
}

const THREE_SENTENCES: &str = "这是开头的第一句完整语音测试内容，用来验证首句快速出声。这是中间的第二句完整语音测试内容，用来验证连续朗读衔接。这是最后的第三句完整语音测试内容，用来验证整段收尾结束。";

fn install_fake_claude() {
    static READY: OnceLock<()> = OnceLock::new();
    READY.get_or_init(|| {
        let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("voice-bin");
        fs::create_dir_all(&dir).expect("mkdir");
        let staged = dir.join(format!("claude-{}", std::process::id()));
        fs::write(&staged, include_str!("fixtures/fake_claude.py")).expect("fake claude");
        fs::set_permissions(&staged, fs::Permissions::from_mode(0o755)).expect("chmod");
        fs::rename(&staged, dir.join("claude")).expect("install fake claude");
        let old = std::env::var("PATH").unwrap_or_default();
        std::env::set_var("PATH", format!("{}:{old}", dir.display()));
    });
}

async fn read_events(body: Body) -> Vec<Value> {
    let bytes = body.collect().await.expect("body").to_bytes();
    String::from_utf8_lossy(&bytes)
        .lines()
        .map(|line| serde_json::from_str(line).expect("event"))
        .collect()
}

fn event_kinds(events: &[Value]) -> Vec<String> {
    events
        .iter()
        .map(|e| match e["index"].as_u64() {
            Some(index) => format!("{}{index}", e["type"].as_str().unwrap_or_default()),
            None => e["type"].as_str().unwrap_or_default().to_string(),
        })
        .collect()
}

fn speech_body(capture_id: &str, millis: usize) -> (Value, String) {
    let spoken = utterance(capture_id, millis);
    (
        json!({"pcm_base64": spoken.to_base64(), "capture_id": capture_id}),
        expected_transcript(&spoken),
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn contract_voice_runtime_positive_passive_queries_and_dictation_never_start_serena() {
    let h = Harness::new("passive", json!({}));
    for _ in 0..5 {
        let status = h.status().await;
        assert_eq!(status["mode"], "off");
        assert_eq!(status["anchor"]["verified"], true);
        assert_eq!(status["engines"]["asr"]["phase"], "cold");
        assert_eq!(status["budgets_ms"]["gpu"]["protocol"], 5_000);
        assert_eq!(status["budgets_ms"]["gpu"]["model_load"], 30_000);
        assert_eq!(status["budgets_ms"]["gpu"]["first_inference"], 15_000);
        assert_eq!(status["budgets_ms"]["gpu"]["steady_inference"], 5_000);
        assert_eq!(status["budgets_ms"]["gpu"]["tts_total"], 45_000);
    }
    let (status, _) = h.call("GET", "/api/bootstrap", json!({})).await;
    assert_eq!(status, StatusCode::OK);
    let (_, preview) = h
        .call(
            "POST",
            "/api/voice/tts",
            json!({"text": "**这是第一句。**接着是后面的第二句。", "synthesize_audio": false}),
        )
        .await;
    assert_eq!(
        preview["sentences"],
        json!(["这是第一句。", "接着是后面的第二句。"])
    );
    assert!(h.engines.spawned_devices().is_empty());

    let (_, session) = h
        .call("POST", "/api/voice/session", json!({"mode": "dictation"}))
        .await;
    assert_eq!(session["prewarm"], "not_requested");
    let (body, transcript) = speech_body("cap-1", 500);
    let (status, heard) = h.call("POST", "/api/voice/transcribe", body).await;
    assert_eq!(status, StatusCode::OK, "{heard}");
    assert_eq!(heard["asr"]["text"], transcript);
    assert_eq!(heard["device"], "gpu_metal");
    let status = h.status().await;
    assert_eq!(status["engines"]["asr"]["spawn_count"], 1);
    assert_eq!(status["engines"]["tts"]["spawn_count"], 0);
    assert_eq!(status["retained_captures"], json!([]));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn contract_voice_runtime_positive_continuous_mode_prewarms_without_blocking_or_losing_speech(
) {
    let h = Harness::new("prewarm", json!({"load_delay": 0.4}));
    let started = Instant::now();
    let (status, session) = h
        .call("POST", "/api/voice/session", json!({"mode": "continuous"}))
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(session["prewarm"], "started");
    assert!(started.elapsed() < Duration::from_millis(300));
    let (_, again) = h
        .call("POST", "/api/voice/session", json!({"mode": "continuous"}))
        .await;
    assert_eq!(again["prewarm"], "already_running");

    let (body, transcript) = speech_body("first", 600);
    let (status, heard) = h.call("POST", "/api/voice/transcribe", body).await;
    assert_eq!(status, StatusCode::OK, "{heard}");
    assert_eq!(heard["asr"]["text"], transcript);

    h.wait_for_phase("tts", "model_loaded").await;
    let (_, loaded) = h
        .call("POST", "/api/voice/session", json!({"mode": "continuous"}))
        .await;
    assert_eq!(loaded["prewarm"], "already_loaded");
    let (status, speech) = h
        .call(
            "POST",
            "/api/voice/tts",
            json!({"text": "你好。", "synthesize_audio": true}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{speech}");
    assert_eq!(speech["chunks"].as_array().map(Vec::len), Some(2));
    let status = h.status().await;
    assert_eq!(status["engines"]["asr"]["spawn_count"], 1);
    assert_eq!(status["engines"]["tts"]["spawn_count"], 1);
    let phases: Vec<String> = h
        .engine_events()
        .iter()
        .filter(|e| e.get("engine").is_some())
        .map(|e| format!("{}:{}", e["engine"], e["phase"]).replace('"', ""))
        .collect();
    assert_eq!(
        phases,
        [
            "asr:starting",
            "asr:protocol_ready",
            "asr:model_loaded",
            "tts:starting",
            "tts:protocol_ready",
            "tts:model_loaded"
        ]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn contract_voice_runtime_positive_gpu_oom_finishes_the_same_sentence_on_cpu() {
    let h = Harness::new("oom", json!({"gpu_fault_at_infer": GPU_OUT_OF_MEMORY}));
    let (body, transcript) = speech_body("oom-sentence", 1000);
    let (status, heard) = h.call("POST", "/api/voice/transcribe", body).await;
    assert_eq!(status, StatusCode::OK, "{heard}");
    assert_eq!(heard["asr"]["text"], transcript);
    assert_eq!(heard["fell_back_to_cpu"], true);
    assert_eq!(heard["device"], "cpu_fallback");
    assert_eq!(heard["fallback_reason"], "voice_device_out_of_memory");
    assert_eq!(h.engines.spawned_devices(), ["gpu", "cpu"]);
    let notice = h
        .engine_events()
        .into_iter()
        .find(|e| e["capture_id"] == "oom-sentence")
        .expect("user is told about the slower path");
    assert_eq!(notice["reason"], "voice_device_out_of_memory");
    assert_eq!(notice["estimate_ms"], 6000);
    let status = h.status().await;
    assert_eq!(status["asr_next_device"], "cpu_fallback");
    assert_eq!(status["asr_fallback_reason"], "voice_device_out_of_memory");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn contract_voice_runtime_positive_timed_out_sentence_is_kept_for_manual_replay_only() {
    let h = Harness::with_budget(
        "replay",
        json!({"infer_delay": 2}),
        VoiceStageBudget {
            first_inference: Duration::from_millis(300),
            ..VoiceStageBudget::gpu()
        },
    );
    let (body, transcript) = speech_body("slow", 500);
    let (status, failure) = h.call("POST", "/api/voice/transcribe", body).await;
    assert_eq!(status, StatusCode::GATEWAY_TIMEOUT, "{failure}");
    assert_eq!(failure["error"], "voice_timeout_first_inference");
    assert_eq!(failure["stage"], "first_inference");
    assert_eq!(failure["retryable"], true);
    assert_eq!(h.engines.log_lines("tmp_wavs.log").len(), 1);
    let status = h.status().await;
    assert_eq!(status["retained_captures"][0]["capture_id"], "slow");
    assert_eq!(status["retained_captures"][0]["in_flight"], false);

    h.engines.set_behaviour(json!({}));
    let (status, heard) = h
        .call(
            "POST",
            "/api/voice/transcribe",
            json!({"replay_capture_id": "slow"}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{heard}");
    assert_eq!(heard["asr"]["text"], transcript);
    assert_eq!(h.status().await["retained_captures"], json!([]));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn contract_voice_runtime_positive_barge_in_does_not_wait_for_synthesis() {
    let h = Harness::new("barge", json!({"chunks": 20, "chunk_delay": 0.2}));
    let speak = h.call(
        "POST",
        "/api/voice/tts",
        json!({"text": "很长的一句话。", "request_id": "msg-1", "synthesize_audio": true}),
    );
    let interrupt = async {
        h.wait_for_phase("tts", "model_loaded").await;
        tokio::time::sleep(Duration::from_millis(300)).await;
        let started = Instant::now();
        let (_, receipt) = h
            .call(
                "POST",
                "/api/voice/barge-in",
                json!({"request_id": "active"}),
            )
            .await;
        (started, receipt)
    };
    let ((status, body), (started, receipt)) = tokio::join!(speak, interrupt);
    assert!(started.elapsed() < Duration::from_millis(200));
    assert_eq!(receipt["cancelled"], true);
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["error"], "voice_request_cancelled");
    assert_eq!(h.status().await["engines"]["tts"]["phase"], "model_loaded");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn contract_voice_runtime_positive_reads_every_sentence_in_order_as_it_is_synthesized() {
    let h = Harness::new("read-all", json!({}));
    let events = read_events(h.open_reading("m1", THREE_SENTENCES).await).await;
    let kinds = [
        "sentence0",
        "chunk0",
        "chunk0",
        "sentence1",
        "chunk1",
        "chunk1",
        "sentence2",
        "chunk2",
        "chunk2",
        "done",
    ];
    assert_eq!(event_kinds(&events), kinds);
    let jobs = h.synthesized();
    let spoken: String = jobs.iter().filter_map(|j| j["text"].as_str()).collect();
    assert_eq!(spoken, THREE_SENTENCES);
    let intervals: Vec<f64> = jobs
        .iter()
        .filter_map(|j| j["streaming_interval"].as_f64())
        .map(|secs| (secs * 100.0).round() / 100.0)
        .collect();
    assert_eq!(intervals, [0.4, 0.65, 0.65]);
    assert!(jobs.iter().all(|j| j["turn_id"] == "m1"));

    let body = json!({"text": THREE_SENTENCES, "synthesize_audio": true});
    let (status, whole) = h.call("POST", "/api/voice/tts", body).await;
    assert_eq!(status, StatusCode::OK);
    let indexes: Vec<u64> = whole["chunks"]
        .as_array()
        .expect("chunks")
        .iter()
        .filter_map(|c| c["index"].as_u64())
        .collect();
    assert_eq!(indexes, [0, 0, 1, 1, 2, 2]);

    h.engines
        .set_behaviour(json!({"infer_delay": 0, "chunk_delay": 0.5}));
    let mut live = h.open_reading("m2", "先听到的这一句。").await;
    let started = Instant::now();
    while started.elapsed() < Duration::from_secs(5) {
        let frame = live.frame().await.expect("stream").expect("frame");
        let line = frame.into_data().expect("data");
        if String::from_utf8_lossy(&line).contains("chunk_idx") {
            break;
        }
    }
    assert!(
        started.elapsed() < Duration::from_millis(400),
        "the first chunk is forwarded before the sentence is finished"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn contract_voice_runtime_positive_gpu_fault_restarts_only_the_current_sentence() {
    let h = Harness::new("read-restart", json!({}));
    read_events(h.open_reading("warm", "先把模型准备好。").await).await;
    h.engines.set_behaviour(
        json!({"fault_at_infer": format!("die:{GPU_OUT_OF_MEMORY}"), "fault_after_chunks": 1}),
    );
    let mut live = h.open_reading("m1", THREE_SENTENCES).await;
    let mut seen = String::new();
    while !seen.contains("restart") {
        let frame = live.frame().await.expect("stream").expect("frame");
        seen.push_str(&String::from_utf8_lossy(&frame.into_data().expect("data")));
        if seen.contains("chunk_idx") {
            h.engines.set_behaviour(json!({}));
        }
    }
    seen.push_str(&String::from_utf8_lossy(
        &live.collect().await.expect("rest").to_bytes(),
    ));
    let events: Vec<Value> = seen
        .lines()
        .map(|line| serde_json::from_str(line).expect("event"))
        .collect();
    let kinds = [
        "sentence0",
        "chunk0",
        "restart0",
        "chunk0",
        "chunk0",
        "sentence1",
        "chunk1",
        "chunk1",
        "sentence2",
        "chunk2",
        "chunk2",
        "done",
    ];
    assert_eq!(event_kinds(&events), kinds);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn contract_voice_runtime_negative_interrupted_or_abandoned_reading_stops_for_good() {
    let h = Harness::new("read-stop", json!({"chunks": 20, "chunk_delay": 0.05}));
    let reading = async { read_events(h.open_reading("m1", THREE_SENTENCES).await).await };
    let interrupt = async {
        while h.synthesized().is_empty() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let body = json!({"request_id": "m1"});
        h.call("POST", "/api/voice/barge-in", body).await.1
    };
    let (events, receipt) = tokio::join!(reading, interrupt);
    assert_eq!(receipt["cancelled"], true);
    let last = events.last().expect("last event");
    assert_eq!(last["type"], "error");
    assert_eq!(last["error"], "voice_request_cancelled");
    assert_eq!(h.synthesized().len(), 1);

    h.engines.set_behaviour(json!({}));
    let voice = Arc::clone(&h.state.voice);
    let between_sentences = tokio::task::spawn_blocking(move || {
        let reading = Reading {
            req_id: "m1b".to_string(),
            sentences: vec!["已经读完的一句。".into(), "不该再读的一句。".into()],
            opening: true,
            turn_id: None,
        };
        voice.read_aloud(&reading, &mut |event| {
            if matches!(event, ReadingEvent::Sentence { index: 1, .. }) {
                voice.stop_speaking("m1b");
            }
            true
        })
    });
    let outcome = between_sentences.await.expect("reading");
    assert_eq!(outcome, Err(VoiceFault::Cancelled));
    assert_eq!(h.synthesized().len(), 2);
    h.engines
        .set_behaviour(json!({"chunks": 20, "chunk_delay": 0.05}));

    let mut abandoned = h.open_reading("m2", THREE_SENTENCES).await;
    abandoned.frame().await.expect("stream").expect("frame");
    drop(abandoned);
    let (_, after) = h
        .call(
            "POST",
            "/api/voice/tts",
            json!({"text": "轮到下一位说话。", "synthesize_audio": true}),
        )
        .await;
    assert_eq!(after["ok"], true, "{after}");
    let texts: Vec<Value> = h.synthesized().iter().map(|j| j["text"].clone()).collect();
    assert!(
        texts.len() <= 4,
        "abandoned text is not synthesized: {texts:?}"
    );
    assert_eq!(texts.last(), Some(&json!("轮到下一位说话。")));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn contract_voice_runtime_negative_only_one_window_reads_a_reply_aloud() {
    let h = Harness::new("one-reader", json!({}));
    let read = |window: &str, message: &str| {
        let body = json!({"text": "只应该听到一遍。", "synthesize_audio": true, "window_id": window, "message_id": message});
        h.call("POST", "/api/voice/tts", body)
    };
    assert_eq!(read("w1", "m1").await.0, StatusCode::OK);
    assert_eq!(read("w1", "m1").await.0, StatusCode::OK);
    let (status, refused) = read("w2", "m1").await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(refused["error"], "spoken_elsewhere");
    assert_eq!(read("w2", "m2").await.0, StatusCode::OK);
    h.set_window_mode("dictation", "w1").await;
    assert_eq!(read("w2", "m3").await.0, StatusCode::CONFLICT);
    assert_eq!(read("w1", "m3").await.0, StatusCode::OK);
}

struct LocalVoiceLlmStub {
    endpoint_url: String,
    stop: Arc<AtomicBool>,
}

impl LocalVoiceLlmStub {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind local voice llm stub");
        let addr = listener.local_addr().expect("addr");
        listener.set_nonblocking(true).expect("nonblocking");
        let stop = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&stop);
        thread::spawn(move || {
            let body = "data: {\"model\":\"local-voice-llm\",\"choices\":[{\"delta\":{\"content\":\"切换模型后已收到。\"}}]}\n\ndata: [DONE]\n\n";
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            while !flag.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
                        let mut buf = [0u8; 4096];
                        let _ = stream.read(&mut buf);
                        let _ = stream.write_all(resp.as_bytes());
                        let _ = stream.flush();
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });
        Self {
            endpoint_url: format!("http://127.0.0.1:{}/v1/chat/completions", addr.port()),
            stop,
        }
    }
}

impl Drop for LocalVoiceLlmStub {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn contract_voice_runtime_positive_only_model_replies_are_spoken_and_providers_share_engines()
{
    install_fake_claude();
    let stub = LocalVoiceLlmStub::start();
    let h = Harness::new("providers", json!({}));
    let (status, created) = h
        .call(
            "POST",
            "/api/accounts",
            json!({
                "slot_id": "local-voice-api",
                "label": "Local Voice API",
                "vendor": "custom_api",
                "dialect": "openai_compat",
                "endpoint_url": stub.endpoint_url,
                "target_host": "127.0.0.1",
                "model_id": "local-voice-llm"
            }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{created}");
    let send = |provider: &str, text: &str, auto_speak: bool, slot: Option<&str>| {
        let mut body = json!({
            "text": text,
            "provider": provider,
            "model_id": if provider == "custom_api" { "local-voice-llm" } else { "claude-test" },
            "auto_speak": auto_speak,
            "channel": "voice"
        });
        if let Some(s) = slot {
            body["account_slot"] = json!(s);
        }
        h.call("POST", "/api/chat/send", body)
    };
    let (status, refused) = send("local_partner", "你好", true, None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{refused}");
    assert_eq!(refused["error"], "provider_unsupported");
    assert_eq!(h.status().await["engines"]["tts"]["phase"], "cold");

    let (status, silent) = send("claude_stream_json", "你好", false, None).await;
    assert_eq!(status, StatusCode::OK, "{silent}");
    let quiet = h.sentence_events();
    assert!(!quiet.is_empty());
    assert!(quiet.iter().all(|(_, speak)| !speak), "{quiet:?}");
    assert_eq!(h.status().await["engines"]["tts"]["phase"], "cold");

    let (status, reply) = send("claude_stream_json", "【读】**好的**，三件事都做完了。\n```\n代码。\n```\n请看[报告](http://a.b/c)。\n<<handoff:engineer|请接手。>>【完】", true, None).await;
    assert_eq!(status, StatusCode::OK, "{reply}");
    let spoken = h.sentence_events().split_off(quiet.len());
    let expected = ["好的，三件事都做完了。", "代码已整理好。请看报告。"];
    assert_eq!(spoken, expected.map(|s| (s.to_string(), true)));

    let started = Instant::now();
    while h.status().await["engines"]["tts"]["phase"] != "model_loaded" {
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "Serena warms up during the reply"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(h.synthesized().is_empty());
    for _ in 0..2 {
        for (text, _) in &spoken {
            read_events(h.open_reading("m1", text).await).await;
        }
        h.hear("between-turns").await;
        let (st, switched) = send("custom_api", "换一个模型", true, Some("local-voice-api")).await;
        assert_eq!(st, StatusCode::OK, "{switched}");
    }
    let status = h.status().await;
    assert_eq!(status["engines"]["tts"]["spawn_count"], 1);
    assert_eq!(status["engines"]["asr"]["spawn_count"], 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn contract_voice_runtime_positive_idle_models_unload_after_leaving_and_reload_on_demand() {
    let (h, elapsed_secs) = Harness::with_fake_time("idle", json!({}));
    let idle_limit = MODEL_IDLE_UNLOAD_AFTER.as_secs();
    h.set_mode("continuous").await;
    h.wait_for_phase("tts", "model_loaded").await;
    h.set_mode("off").await;

    elapsed_secs.fetch_add(idle_limit - 1, Ordering::SeqCst);
    h.hear("resets-the-countdown").await;
    elapsed_secs.fetch_add(idle_limit - 1, Ordering::SeqCst);
    assert_eq!(
        h.state.voice.unload_idle_models(),
        IdleOutcome::Wait(Duration::from_secs(1))
    );
    let status = h.status().await;
    assert_eq!(status["engines"]["asr"]["phase"], "model_loaded");
    assert_eq!(status["engines"]["tts"]["phase"], "model_loaded");

    elapsed_secs.fetch_add(1, Ordering::SeqCst);
    assert_eq!(h.state.voice.unload_idle_models(), IdleOutcome::Unloaded);
    let status = h.status().await;
    for engine in ["asr", "tts"] {
        assert_eq!(status["engines"][engine]["phase"], "cold");
        assert_eq!(status["engines"][engine]["pgid"], Value::Null);
        assert_eq!(status["engines"][engine]["last_fault"], Value::Null);
    }

    h.hear("after-unload").await;
    let status = h.status().await;
    assert_eq!(status["engines"]["asr"]["spawn_count"], 2);
    assert_eq!(status["engines"]["tts"]["phase"], "cold");
    assert_eq!(h.set_mode("continuous").await["prewarm"], "started");
    h.wait_for_phase("tts", "model_loaded").await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn contract_voice_runtime_positive_single_dictation_model_unloads_by_itself() {
    let h = Harness::new("idle-timer", json!({}));
    h.state.voice.reconfigure(VoiceRuntimeConfig {
        idle_unload_after: Duration::from_millis(400),
        ..h.config(VoiceStageBudget::gpu(), true)
    });
    for capture_id in ["one", "two"] {
        h.hear(capture_id).await;
        h.wait_for_phase("asr", "cold").await;
    }
    assert_eq!(h.status().await["engines"]["asr"]["spawn_count"], 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn contract_voice_runtime_negative_idle_unload_spares_continuous_mode_and_running_requests() {
    let (h, elapsed_secs) = Harness::with_fake_time("idle-busy", json!({"infer_delay": 0.6}));
    let long_after = 10 * MODEL_IDLE_UNLOAD_AFTER.as_secs();
    let voice = Arc::clone(&h.state.voice);
    let jump_during_inference = async {
        h.wait_for_phase("asr", "model_loaded").await;
        elapsed_secs.fetch_add(long_after, Ordering::SeqCst);
        voice.unload_idle_models()
    };
    let (_, outcome) = tokio::join!(h.hear("still-speaking"), jump_during_inference);
    assert_eq!(outcome, IdleOutcome::Busy);

    h.set_mode("continuous").await;
    h.wait_for_phase("tts", "model_loaded").await;
    elapsed_secs.fetch_add(long_after, Ordering::SeqCst);
    assert_eq!(h.state.voice.unload_idle_models(), IdleOutcome::Busy);
    assert_eq!(
        h.status().await["engines"]["asr"]["phase"],
        "model_loaded",
        "continuous mode keeps the models"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn contract_voice_runtime_positive_self_check_frees_idle_models_and_leaves_nothing_running() {
    let h = Harness::new(
        "self-check",
        json!({"tone": 0.3, "transcript": LOOPBACK_PHRASE}),
    );
    let (body, _) = speech_body("before-the-check", 400);
    let (status, _) = h.call("POST", "/api/voice/transcribe", body).await;
    assert_eq!(status, StatusCode::OK);

    let (status, checked) = h.call("POST", "/api/voice/self-check", json!({})).await;
    assert_eq!(status, StatusCode::OK, "{checked}");
    assert_eq!(checked["report"]["failure"], Value::Null);
    assert_eq!(checked["report"]["ok"], true);
    assert_eq!(checked["report"]["heard"], LOOPBACK_PHRASE);
    assert_eq!(checked["report"]["engines_exited"], true);
    let status = h.status().await;
    assert_eq!(status["mode"], "off");
    assert_eq!(status["engines"]["asr"]["phase"], "cold");

    h.configure(VoiceStageBudget::gpu(), false);
    let (_, missing) = h.call("POST", "/api/voice/self-check", json!({})).await;
    assert_eq!(missing["report"]["ok"], false);
    assert!(missing["report"]["failure"].is_string(), "{missing}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn contract_voice_runtime_negative_self_check_never_interrupts_voice_and_obeys_estop() {
    let h = Harness::new(
        "self-check-busy",
        json!({"tone": 0.3, "transcript": LOOPBACK_PHRASE, "chunk_delay": 0.6}),
    );
    let refused = |answer: (StatusCode, Value), reason: &str| {
        assert_eq!(answer.0, StatusCode::CONFLICT, "{}", answer.1);
        assert_eq!(answer.1["error"], reason);
    };
    h.set_mode("continuous").await;
    refused(
        h.call("POST", "/api/voice/self-check", json!({})).await,
        "voice_in_use",
    );
    h.wait_for_phase("asr", "model_loaded").await;
    h.wait_for_phase("tts", "model_loaded").await;
    // RATIONALE: the loading flag clears just after both phases show, and the conversation alone must be enough to refuse.
    tokio::time::sleep(Duration::from_millis(200)).await;
    refused(
        h.call("POST", "/api/voice/self-check", json!({})).await,
        "voice_in_use",
    );
    h.set_mode("off").await;

    let sentence = json!({"text": "先把这句话读完。", "synthesize_audio": true});
    let during_reading = async {
        while h.synthesized().is_empty() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        h.call("POST", "/api/voice/self-check", json!({})).await
    };
    let ((status, read), answer) =
        tokio::join!(h.call("POST", "/api/voice/tts", sentence), during_reading);
    assert_eq!(status, StatusCode::OK, "{read}");
    refused(answer, "voice_in_use");

    let spoken_before = h.synthesized().len();
    let second_then_estop = async {
        while h.synthesized().len() == spoken_before {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let second = h.call("POST", "/api/voice/self-check", json!({})).await;
        h.state.estop.trigger_estop("voice_guard");
        assert!(h.state.estop.is_engaged());
        second
    };
    let ((status, first), second) = tokio::join!(
        h.call("POST", "/api/voice/self-check", json!({})),
        second_then_estop
    );
    refused(second, "voice_in_use");
    assert_eq!(status, StatusCode::OK, "{first}");
    assert_eq!(first["report"]["ok"], false, "{first}");
    assert_eq!(first["report"]["engines_exited"], true);
    refused(
        h.call("POST", "/api/voice/self-check", json!({})).await,
        "estop_engaged",
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn contract_voice_runtime_positive_previews_change_nothing_and_yield_to_finals() {
    let h = Harness::new("preview", json!({}));
    let binding = h.start_listening("w1").await;
    let messages = h.message_count().await;
    let (mut body, transcript) = speech_body("growing", 600);
    body["binding"] = binding.clone();
    let events = h.engine_events().len();
    let (status, preview) = h.call("POST", "/api/voice/partial", body.clone()).await;
    assert_eq!(status, StatusCode::OK, "{preview}");
    assert_eq!(preview["is_final"], false);
    assert_eq!(preview["text"], transcript);
    assert_eq!(preview["submit"], Value::Null);
    let status = h.status().await;
    assert_eq!(status["retained_captures"], json!([]));
    assert_eq!(h.engine_events().len(), events);
    assert_eq!(h.message_count().await, messages);

    h.engines.set_behaviour(json!({"infer_delay": 0.5}));
    let preview_while_final_runs = async {
        while h.engines.log_lines("tmp_wavs.log").len() < 2 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let started = Instant::now();
        let (_, preview) = h.call("POST", "/api/voice/partial", body.clone()).await;
        (started.elapsed(), preview)
    };
    let ((status, heard), (waited, preview)) =
        tokio::join!(h.final_for("sealed", &binding), preview_while_final_runs);
    assert_eq!(status, StatusCode::OK, "{heard}");
    assert_eq!(heard["submit"], json!({"allowed": true, "reason": null}));
    assert_eq!(preview["skipped"], true);
    assert!(waited < Duration::from_millis(200));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn contract_voice_runtime_positive_failed_segment_does_not_end_listening() {
    let h = Harness::with_budget(
        "rotate",
        json!({}),
        VoiceStageBudget {
            first_inference: Duration::from_millis(400),
            steady_inference: Duration::from_millis(400),
            ..VoiceStageBudget::gpu()
        },
    );
    let binding = h.start_listening("w1").await;
    h.engines.set_behaviour(json!({"infer_delay": 2}));
    let (status, failed) = h.final_for("segment-1", &binding).await;
    assert_eq!(status, StatusCode::GATEWAY_TIMEOUT, "{failed}");
    h.engines.set_behaviour(json!({}));

    let (status, next) = h.final_for("segment-2", &binding).await;
    assert_eq!(status, StatusCode::OK, "{next}");
    assert_eq!(next["submit"]["allowed"], true);
    let status = h.status().await;
    assert_eq!(status["mode"], "continuous");
    assert_eq!(status["session_gen"], binding["session_gen"]);
    assert_eq!(status["retained_captures"][0]["capture_id"], "segment-1");

    let (_, replayed) = h
        .call(
            "POST",
            "/api/voice/transcribe",
            json!({"replay_capture_id": "segment-1", "binding": binding}),
        )
        .await;
    assert_eq!(
        replayed["submit"],
        json!({"allowed": false, "reason": "manual_replay"}),
        "a failed segment is never sent on its own"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn contract_voice_runtime_negative_noise_fillers_echo_and_unbound_speech_are_not_submitted() {
    let h = Harness::new("holds", json!({}));
    let binding = h.start_listening("w1").await;
    let runs = h.engines.log_lines("tmp_wavs.log").len();
    let (mut click, _) = speech_body("click", 200);
    click["binding"] = binding.clone();
    let (_, held) = h.call("POST", "/api/voice/transcribe", click).await;
    assert_eq!(held["submit"]["reason"], "audio_too_short");
    assert_eq!(held["asr"]["text"], "");
    assert_eq!(h.engines.log_lines("tmp_wavs.log").len(), runs);

    h.engines.set_behaviour(json!({"transcript": "嗯。"}));
    let (_, held) = h.final_for("filler", &binding).await;
    assert_eq!(
        held["submit"],
        json!({"allowed": false, "reason": "filler_only"})
    );

    h.engines
        .set_behaviour(json!({"transcript": "今天有三个会议"}));
    let mut reply = json!({"text": "今天有三个会议。", "synthesize_audio": true});
    let (status, _) = h.call("POST", "/api/voice/tts", reply.clone()).await;
    assert_eq!(
        status,
        StatusCode::CONFLICT,
        "the caller is not the listening window"
    );
    reply["window_id"] = json!("w1");
    let (status, _) = h.call("POST", "/api/voice/tts", reply).await;
    assert_eq!(status, StatusCode::OK);
    let (mut echo, _) = speech_body("echo", 500);
    echo["binding"] = binding.clone();
    echo["during_playback"] = json!(true);
    let (_, held) = h.call("POST", "/api/voice/transcribe", echo).await;
    assert_eq!(held["submit"]["reason"], "playback_echo");
    let (_, repeated) = h.final_for("after-playback", &binding).await;
    assert_eq!(repeated["submit"]["allowed"], true);

    let (unbound, _) = speech_body("unbound", 500);
    let (_, held) = h.call("POST", "/api/voice/transcribe", unbound).await;
    assert_eq!(held["submit"]["reason"], "unbound");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn contract_voice_runtime_negative_speech_never_crosses_topics_windows_or_sessions() {
    let h = Harness::new("scope", json!({}));
    let binding = h.start_listening("w1").await;
    let changed = |mut b: Value, key: &str, value: Value| {
        b[key] = value;
        b
    };
    let generation = binding["session_gen"].as_u64().expect("generation");
    for stale in [
        changed(binding.clone(), "workspace_id", json!("other")),
        changed(binding.clone(), "thread_id", json!("other")),
        changed(binding.clone(), "window_id", json!("w2")),
        changed(binding.clone(), "session_gen", json!(generation + 1)),
    ] {
        for path in ["/api/voice/transcribe", "/api/voice/partial"] {
            let (mut body, transcript) = speech_body("stale", 500);
            body["binding"] = stale.clone();
            let (status, refused) = h.call("POST", path, body).await;
            assert_eq!(status, StatusCode::CONFLICT, "{path} {stale}");
            assert_eq!(refused["error"], "voice_scope_changed");
            assert!(!refused.to_string().contains(&transcript));
        }
    }
    let (body, _) = speech_body("preview-unbound", 500);
    let (status, _) = h.call("POST", "/api/voice/partial", body).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(
        h.engines.log_lines("tmp_wavs.log").is_empty(),
        "speech from elsewhere never reaches the engine"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn contract_voice_runtime_negative_switching_topic_mid_recognition_forgets_the_sentence() {
    let succeeds = json!({"infer_delay": 0.5});
    let fails = json!({"infer_delay": 0.5, "hears_other_audio": true});
    for (tag, behaviour) in [("switch-ok", succeeds), ("switch-fail", fails)] {
        let h = Harness::new(tag, behaviour);
        let binding = h.start_listening("w1").await;
        let ((status, refused), ()) = tokio::join!(
            h.final_for("mid-switch", &binding),
            h.switch_topic_during_recognition(&binding)
        );
        assert_eq!(status, StatusCode::CONFLICT, "{refused}");
        assert_eq!(refused["error"], "voice_scope_changed");
        assert_eq!(h.status().await["retained_captures"], json!([]));
    }
}

#[tokio::test]
async fn contract_voice_runtime_negative_group_turn_refuses_speech_bound_to_another_topic() {
    install_fake_claude();
    let harness = Harness::new("group-scope", json!({}));
    let (_, boot) = harness.call("GET", "/api/bootstrap", Value::Null).await;
    let workspace = &boot["active_workspace_id"];
    let thread = &boot["active_thread_id"];
    let turn = |workspace_id: Value, thread_id: Value| {
        json!({
            "text": "@partner 看一下",
            "provider": "claude_stream_json",
            "model_id": "claude-test",
            "workspace_id": workspace_id,
            "thread_id": thread_id,
        })
    };
    for elsewhere in [
        turn(json!("ws-other"), thread.clone()),
        turn(workspace.clone(), json!("thread-other")),
    ] {
        let (status, refused) = harness
            .call("POST", "/api/chat/group-turn", elsewhere)
            .await;
        assert_eq!(status, StatusCode::CONFLICT, "{refused}");
        assert_eq!(refused["error"], "scope_mismatch");
    }
    assert_eq!(harness.message_count().await, 0);

    let here = turn(workspace.clone(), thread.clone());
    let (status, accepted) = harness.call("POST", "/api/chat/group-turn", here).await;
    assert_eq!(status, StatusCode::OK, "{accepted}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn contract_voice_runtime_negative_only_the_owning_window_can_end_the_session() {
    let h = Harness::new("windows", json!({}));
    let first = h.start_listening("w1").await;
    let ignored = h.set_window_mode("off", "w2").await;
    assert_eq!(ignored["mode"], "continuous");
    assert_eq!(h.status().await["session_gen"], first["session_gen"]);

    let second = h.start_listening("w2").await;
    let (status, refused) = h.final_for("old-window", &first).await;
    assert_eq!(status, StatusCode::CONFLICT, "{refused}");
    let (status, _) = h.final_for("new-window", &second).await;
    assert_eq!(status, StatusCode::OK);
    let single = h.set_window_mode("dictation", "w2").await;
    assert_eq!(
        single["session_gen"], second["session_gen"],
        "switching between one sentence and continuous keeps pending speech valid"
    );
    h.set_window_mode("continuous", "w2").await;
    let takeover = h.engine_events().pop().expect("mode event");
    assert_eq!(takeover["window_id"], "w2");
    assert_eq!(takeover["session_gen"], second["session_gen"]);

    assert_eq!(h.set_window_mode("off", "w2").await["mode"], "off");
    let (status, _) = h.final_for("after-end", &second).await;
    assert_eq!(status, StatusCode::CONFLICT);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn contract_voice_runtime_negative_invalid_anchor_is_refused_while_dictation_still_works() {
    let h = Harness::new("tamper", json!({}));
    fs::write(h.engines.anchor_path(), b"RIFF0000WAVEcorrupted").expect("corrupt wav");
    assert_eq!(h.status().await["anchor"]["rejection"], "not_pcm_wav");
    assert_eq!(h.status().await["anchor"]["status"], "rejected");
    for (path, body) in [
        ("/api/voice/session", json!({"mode": "continuous"})),
        (
            "/api/voice/tts",
            json!({"text": "你好。", "synthesize_audio": true}),
        ),
    ] {
        let (status, refused) = h.call("POST", path, body).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{refused}");
        assert_eq!(refused["error"], "serena_anchor_rejected");
        assert_eq!(refused["retryable"], false);
    }
    assert!(h.engines.spawned_devices().is_empty());
    assert_eq!(h.status().await["mode"], "off");
    let (body, transcript) = speech_body("cap", 400);
    let (_, heard) = h.call("POST", "/api/voice/transcribe", body).await;
    assert_eq!(heard["asr"]["text"], transcript);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn contract_voice_runtime_negative_leaving_continuous_mode_aborts_prewarm() {
    let h = Harness::new("leave", json!({"load_delay": 1.5}));
    h.call("POST", "/api/voice/session", json!({"mode": "continuous"}))
        .await;
    h.wait_for_phase("asr", "protocol_ready").await;
    let (_, left) = h
        .call("POST", "/api/voice/session", json!({"mode": "off"}))
        .await;
    assert_eq!(left["prewarm"], "not_requested");
    h.wait_for_phase("asr", "cold").await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(h.engines.spawned_devices().len(), 1, "Serena never started");
    assert_eq!(h.mode_events(), [json!("continuous"), json!("off")]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn contract_voice_runtime_negative_rejects_unauthorized_malformed_missing_and_estopped() {
    let h = Harness::new("reject", json!({}));
    for (method, path) in [
        ("GET", "/api/voice/status"),
        ("POST", "/api/voice/session"),
        ("POST", "/api/voice/transcribe"),
        ("POST", "/api/voice/partial"),
        ("POST", "/api/voice/tts"),
        ("POST", "/api/voice/barge-in"),
        ("POST", "/api/voice/self-check"),
    ] {
        let request = Request::builder()
            .method(method)
            .uri(path)
            .header("content-type", "application/json")
            .body(Body::from(
                json!({"mode": "off", "text": "", "request_id": ""}).to_string(),
            ))
            .expect("request");
        let response = h.app.clone().oneshot(request).await.expect("response");
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED, "{path}");
    }

    let good = speech_body("cap", 400).0["pcm_base64"].clone();
    for (body, expected_status, error) in [
        (
            json!({"pcm_base64": "not base64!"}),
            StatusCode::BAD_REQUEST,
            "invalid_pcm_base64",
        ),
        (
            json!({"pcm_base64": "AAAA"}),
            StatusCode::BAD_REQUEST,
            "pcm_not_16bit_aligned",
        ),
        (
            json!({"pcm_base64": good, "sample_rate": 48_000}),
            StatusCode::BAD_REQUEST,
            "unsupported_sample_rate",
        ),
        (
            json!({"pcm_base64": good, "capture_id": "../../etc"}),
            StatusCode::BAD_REQUEST,
            "invalid_capture_id",
        ),
        (
            json!({"replay_capture_id": "unknown"}),
            StatusCode::NOT_FOUND,
            "capture_not_retained",
        ),
    ] {
        let (status, rejected) = h.call("POST", "/api/voice/transcribe", body).await;
        assert_eq!(
            (status, &rejected["error"]),
            (expected_status, &json!(error))
        );
    }
    let (status, _) = h
        .call(
            "POST",
            "/api/voice/tts",
            json!({"text": "**", "synthesize_audio": true}),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    h.configure(VoiceStageBudget::gpu(), false);
    let (body, _) = speech_body("cap", 400);
    let (status, missing) = h.call("POST", "/api/voice/transcribe", body.clone()).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        missing["error"],
        "missing_local_voice_asset_no_cloud_fallback"
    );

    h.configure(VoiceStageBudget::gpu(), true);
    h.state.estop.trigger_estop("voice_guard");
    assert!(h.state.estop.is_engaged());
    let (status, stopped) = h.call("POST", "/api/voice/transcribe", body).await;
    assert_eq!(
        (status, &stopped["error"]),
        (StatusCode::CONFLICT, &json!("estop_engaged"))
    );
    let (status, _) = h
        .call("POST", "/api/voice/session", json!({"mode": "continuous"}))
        .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(h.engines.spawned_devices().is_empty());
}

// RATIONALE: F02-01 R07. HyperDive is only the desktop-action helper; when it is killed with SIGKILL, chat, settings and voice must keep working and the status must report it as off rather than hang.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn contract_voice_runtime_positive_chat_settings_and_voice_outlive_a_killed_hyperdive() {
    install_fake_claude();
    let (h, link) = Harness::with_real_hyperdive("r07");
    let (status, started) = h.call("POST", "/api/hyperdive/start", json!({})).await;
    assert_eq!(status, StatusCode::OK, "{started}");
    assert!(h.state.hyperdive.is_alive());
    let killed = std::process::Command::new("pkill")
        .args(["-9", "-f", &link.display().to_string()])
        .status()
        .expect("pkill");
    assert!(killed.success(), "the real daemon was found and killed");
    let began = Instant::now();
    while h.state.hyperdive.is_alive() {
        assert!(
            began.elapsed() < Duration::from_secs(3),
            "death not noticed"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let (status, hd) = h.call("GET", "/api/hyperdive/status", json!({})).await;
    assert_eq!(status, StatusCode::OK, "{hd}");
    assert_eq!(hd["session"]["running"], false, "{hd}");

    install_fake_claude();
    let body = json!({"text": "你好", "provider": "claude_stream_json", "model_id": "claude-test"});
    let (status, reply) = tokio::time::timeout(
        Duration::from_secs(20),
        h.call("POST", "/api/chat/send", body),
    )
    .await
    .expect("chat must not wait for HyperDive");
    assert_eq!(status, StatusCode::OK, "{reply}");
    assert_ne!(reply["ok"], false, "{reply}");

    let (status, prefs) = h
        .call(
            "POST",
            "/api/partner/preferences",
            json!({"suggestions_muted": true}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{prefs}");

    h.set_mode("dictation").await;
    let heard = h.hear("r07-cap").await;
    assert_eq!(heard["device"], "gpu_metal");
    assert_eq!(h.status().await["mode"], "dictation");
    let _ = fs::remove_file(&link);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn contract_voice_runtime_positive_and_negative_custom_anchor_path_override_and_auto_speak() {
    let h = Harness::new("custom-anchor", json!({}));

    // Create a custom local 44.1kHz PCM WAV with a distinct SHA-256.
    let mut custom_wav = support::anchor_wav(44_100);
    custom_wav[400] ^= 0x42;
    let custom_sha = studio_glacier::egress_client::sha256_hex(&custom_wav);
    let custom_path = h.root.join("my_voice.wav");
    fs::write(&custom_path, &custom_wav).expect("write custom wav");

    // Reject invalid non-WAV override cleanly before mutating state.
    let bad_path = h.root.join("bad.wav");
    fs::write(&bad_path, b"not a wav file").expect("write bad");
    let (status, denied) = h
        .call(
            "POST",
            "/api/voice/settings",
            json!({"voice_anchor_path": bad_path.display().to_string()}),
        )
        .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{denied}");
    assert_eq!(denied["error"], "serena_anchor_rejected");

    // Accept valid custom WAV override and verify status reports CustomVoice + warning.
    let (status, ok) = h
        .call(
            "POST",
            "/api/voice/settings",
            json!({"voice_anchor_path": custom_path.display().to_string()}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{ok}");
    assert_eq!(ok["anchor"]["verified"], true);
    assert_eq!(ok["anchor"]["status"], "custom_voice");
    assert_eq!(ok["anchor"]["sample_rate_hz"], 44_100);
    assert_eq!(ok["anchor"]["actual_sha256"], custom_sha);
    assert!(ok["anchor"]["warning"].as_str().is_some());

    // Synthesize using the custom voice anchor in continuous mode (including English clause detection).
    h.engines
        .set_behaviour(json!({"anchor_sha256": custom_sha, "sample_rate": 44_100}));
    h.set_mode("continuous").await;
    let (status, speech) = h
        .call(
            "POST",
            "/api/voice/tts",
            json!({
                "text": "Hello from continuous voice.",
                "synthesize_audio": true,
                "window_id": "w-auto",
                "message_id": "m-auto-1"
            }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{speech}");
    let jobs = h.synthesized();
    assert_eq!(jobs.last().unwrap()["language"], "English");

    // Clearing the override restores the default anchor.
    let (status, cleared) = h
        .call(
            "POST",
            "/api/voice/settings",
            json!({"voice_anchor_path": null}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{cleared}");
    assert_eq!(cleared["anchor"]["status"], "default_serena");
    assert!(cleared["voice_anchor_path"].is_null());
}
