use crate::pcm_replay_ring::PcmUtterance;
use crate::voice_anchor::{
    verify_anchor, AnchorInspection, AnchorLock, AnchorRejection, VerifiedAnchor,
};
use crate::voice_pipeline::{LocalAsrEngine, LocalTtsEngine};
use crate::voice_stage::{
    classify_engine_error, device_fault_kind, DeviceFaultKind, VoiceFault, VoiceStage,
    VoiceStageBudget,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::env;
use std::fmt;
use std::fs::{self, DirBuilder};
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::process::{ChildStderr, ChildStdin, ChildStdout, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use studio_glacier::estop_controller::DirectEStopController;
use studio_glacier::process_supervisor::ProcessGroupHandle;
use studio_glacier::tier1_sandbox::{build_tier1_sandbox_command, is_tier1_sandbox_available};
use studio_seams::ComputeDevice;

pub const METAL_CACHE_CLEAR_INTERVAL: u32 = 16;
pub const PREWARM_REQUEST_ID: &str = "prewarm";
pub const PREVIEW_REQUEST_ID: &str = "preview";
pub const ACTIVE_REQUEST_TARGET: &str = "active";

const WORKER_SHIM: &str = include_str!("../python/voice_worker_shim.py");
const INTERRUPT_POLL: Duration = Duration::from_millis(20);
const EXIT_STATUS_GRACE: Duration = Duration::from_millis(300);
const TERMINATE_GRACE_MS: u64 = 250;
const STDERR_TAIL_BYTES: usize = 4096;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExternalVoiceAssets {
    pub python_bin: PathBuf,
    pub asr_daemon_script: Option<PathBuf>,
    pub tts_daemon_script: Option<PathBuf>,
    pub serena_anchor_wav: Option<PathBuf>,
    pub hf_cache_has_qwen3_asr: bool,
    pub hf_cache_has_qwen3_tts: bool,
    pub strict_offline_sandbox_available: bool,
}

impl ExternalVoiceAssets {
    pub fn discover() -> Self {
        let home = env::var_os("HOME").map(PathBuf::from);
        let hf_home_env = env::var_os("HF_HOME").map(PathBuf::from);
        Self::discover_with_home(home.as_deref(), hf_home_env.as_deref())
    }

    /// Discovers local voice daemons, voice anchor WAV, and offline HuggingFace model caches
    /// across `$HF_HOME`, `~/.config/agent-kernel/voice/hf`, and `~/.cache/huggingface/hub`.
    pub fn discover_with_home(home: Option<&Path>, hf_home_env: Option<&Path>) -> Self {
        let adapters_dir = home.map(|h| h.join(".config/agent-kernel/adapters"));
        let asr_daemon_script = adapters_dir
            .as_ref()
            .map(|d| d.join("qwen3_asr_daemon.py"))
            .filter(|p| p.is_file());
        let tts_daemon_script = adapters_dir
            .as_ref()
            .map(|d| d.join("qwen3_tts_daemon.py"))
            .filter(|p| p.is_file());
        let serena_anchor_wav = adapters_dir
            .as_ref()
            .map(|d| d.join("serena_alto_anchor.wav"))
            .filter(|p| p.is_file())
            .or_else(|| {
                home.map(|h| h.join(".config/agent-kernel/voice/anchors/serena_alto_anchor.wav"))
                    .filter(|p| p.is_file())
            });

        let hf_search_dirs = hf_model_search_dirs(home, hf_home_env);
        let has_model = |dir_name: &str| hf_search_dirs.iter().any(|d| d.join(dir_name).is_dir());
        let hf_cache_has_qwen3_asr = has_model("models--mlx-community--Qwen3-ASR-1.7B-4bit");
        let hf_cache_has_qwen3_tts =
            has_model("models--mlx-community--Qwen3-TTS-12Hz-1.7B-Base-8bit");

        let venv_python = home
            .map(|h| h.join(".config/agent-kernel/voice/.venv/bin/python3"))
            .filter(|p| p.is_file());
        Self {
            python_bin: venv_python.unwrap_or_else(|| PathBuf::from("/usr/bin/python3")),
            asr_daemon_script,
            tts_daemon_script,
            serena_anchor_wav,
            hf_cache_has_qwen3_asr,
            hf_cache_has_qwen3_tts,
            strict_offline_sandbox_available: is_tier1_sandbox_available(),
        }
    }

    pub fn inspect_anchor(&self, lock: &AnchorLock) -> AnchorInspection {
        AnchorInspection::inspect(self.serena_anchor_wav.as_deref(), lock)
    }
}

fn hf_model_search_dirs(home: Option<&Path>, hf_home_env: Option<&Path>) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    let mut push_hf_home = |base: PathBuf| {
        dirs.push(base.join("hub"));
        dirs.push(base);
    };
    if let Some(hf_env) = hf_home_env.filter(|p| !p.as_os_str().is_empty()) {
        push_hf_home(hf_env.to_path_buf());
    }
    if let Some(h) = home {
        push_hf_home(h.join(".config/agent-kernel/voice/hf"));
        dirs.push(h.join(".cache/huggingface/hub"));
    }
    dirs
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TtsAudioChunk {
    pub chunk_idx: u32,
    pub sample_rate: u32,
    pub samples: usize,
    pub ttfb_ms: u64,
    pub pcm_f32_b64: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TtsSynthesisSummary {
    pub req_id: String,
    pub chunks_received: usize,
    pub ttfb_ms: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TtsRequest {
    pub req_id: String,
    pub text: String,
    pub language: String,
    pub turn_id: Option<String>,
    pub streaming_interval_secs: Option<f32>,
}

impl TtsRequest {
    pub fn sentence(req_id: &str, text: &str) -> Self {
        Self {
            req_id: req_id.to_string(),
            text: text.to_string(),
            language: "Chinese".to_string(),
            turn_id: None,
            streaming_interval_secs: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AsrReply {
    pub text: String,
    pub model_id: String,
    pub elapsed_ms: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VoiceEngineKind {
    Asr,
    Tts,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VoiceEnginePhase {
    Cold,
    Starting,
    ProtocolReady,
    ModelLoaded,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VoiceEngineSnapshot {
    pub engine: VoiceEngineKind,
    pub phase: VoiceEnginePhase,
    pub device: Option<ComputeDevice>,
    pub pgid: Option<u32>,
    pub spawn_count: u64,
    pub completed_inferences: u64,
    pub cache_clears: u64,
    pub last_fault: Option<String>,
}

impl VoiceEngineSnapshot {
    pub fn cold(engine: VoiceEngineKind) -> Self {
        Self {
            engine,
            phase: VoiceEnginePhase::Cold,
            device: None,
            pgid: None,
            spawn_count: 0,
            completed_inferences: 0,
            cache_clears: 0,
            last_fault: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnchorRequirement {
    pub path: PathBuf,
    pub lock: AnchorLock,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VoiceEngineSpec {
    pub kind: VoiceEngineKind,
    pub python_bin: PathBuf,
    pub script_path: PathBuf,
    pub enforce_network_sandbox: bool,
    pub anchor: Option<AnchorRequirement>,
    pub gpu_budget: VoiceStageBudget,
    pub cpu_budget: VoiceStageBudget,
}

impl VoiceEngineSpec {
    pub fn asr(python_bin: PathBuf, script_path: PathBuf) -> Self {
        Self {
            kind: VoiceEngineKind::Asr,
            python_bin,
            script_path,
            enforce_network_sandbox: true,
            anchor: None,
            gpu_budget: VoiceStageBudget::gpu(),
            cpu_budget: VoiceStageBudget::cpu(),
        }
    }

    pub fn asr_from(assets: &ExternalVoiceAssets) -> Result<Self, VoiceFault> {
        let script = required(&assets.asr_daemon_script, "qwen3_asr_daemon.py")?;
        if !assets.hf_cache_has_qwen3_asr {
            return Err(VoiceFault::AssetMissing("Qwen3-ASR-1.7B-4bit".to_string()));
        }
        Ok(Self::asr(assets.python_bin.clone(), script))
    }

    pub fn tts_from(assets: &ExternalVoiceAssets, anchor: &AnchorLock) -> Result<Self, VoiceFault> {
        let script = required(&assets.tts_daemon_script, "qwen3_tts_daemon.py")?;
        if !assets.hf_cache_has_qwen3_tts {
            return Err(VoiceFault::AssetMissing(
                "Qwen3-TTS-12Hz-1.7B-Base-8bit".to_string(),
            ));
        }
        let path = assets
            .serena_anchor_wav
            .clone()
            .ok_or(VoiceFault::AnchorRejected(AnchorRejection::Missing))?;
        verify_anchor(&path, anchor).map_err(VoiceFault::AnchorRejected)?;
        let anchor = AnchorRequirement {
            path,
            lock: anchor.clone(),
        };
        Ok(Self::tts(assets.python_bin.clone(), script, anchor))
    }

    pub fn tts(python_bin: PathBuf, script_path: PathBuf, anchor: AnchorRequirement) -> Self {
        Self {
            kind: VoiceEngineKind::Tts,
            anchor: Some(anchor),
            ..Self::asr(python_bin, script_path)
        }
    }

    fn budget(&self, device: ComputeDevice) -> &VoiceStageBudget {
        match device {
            ComputeDevice::GpuMetal => &self.gpu_budget,
            ComputeDevice::CpuFallback => &self.cpu_budget,
        }
    }
}

type PhaseObserver = Arc<dyn Fn(&VoiceEngineSnapshot) + Send + Sync>;

#[derive(Debug, Clone)]
struct RequestScope {
    ticket: u64,
    req_id: String,
    wire_id: String,
    cancelled: Arc<AtomicBool>,
    lifecycle_epoch: u64,
    estop_epoch: u64,
}

#[derive(Debug, Clone, Copy)]
struct StageDeadline {
    stage: VoiceStage,
    budget: Duration,
    at: Instant,
}

impl StageDeadline {
    fn starting_now(stage: VoiceStage, budget: Duration) -> Self {
        Self {
            stage,
            budget,
            at: Instant::now() + budget,
        }
    }

    fn capped_by(self, overall: Option<StageDeadline>) -> Self {
        match overall {
            Some(total) if total.at < self.at => total,
            _ => self,
        }
    }

    fn fault(&self) -> VoiceFault {
        VoiceFault::StageTimeout {
            stage: self.stage,
            budget_ms: self.budget.as_millis() as u64,
        }
    }
}

enum WireEvent {
    Message(Value),
    Malformed(String),
    Closed,
}

struct ScratchDir(PathBuf);

impl ScratchDir {
    fn create() -> std::io::Result<Self> {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default();
        let path = env::temp_dir().join(format!(
            "studio-voice-{}-{nanos}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::SeqCst)
        ));
        DirBuilder::new().mode(0o700).create(&path)?;
        Ok(Self(path))
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for ScratchDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct EngineSession {
    proc: ProcessGroupHandle,
    // Security invariant: the ASR worker writes the user's speech to TMPDIR; a killed worker cannot clean up, so the recording must die with this directory.
    _scratch: ScratchDir,
    inbox: Receiver<WireEvent>,
    outbox: Sender<String>,
    stderr_tail: Arc<Mutex<Vec<u8>>>,
    stderr_closed: Receiver<()>,
    device: ComputeDevice,
    expected_anchor: Option<VerifiedAnchor>,
    model_loaded: bool,
    completed_inferences: u64,
    exited: bool,
}

impl EngineSession {
    fn send(&self, payload: &Value) {
        // CONCURRENCY: a dedicated thread owns the pipe, so a worker that stops reading can never block the caller past its stage deadline.
        let _ = self.outbox.send(payload.to_string());
    }

    fn describe_exit(&mut self) -> (Option<DeviceFaultKind>, String) {
        let deadline = Instant::now() + EXIT_STATUS_GRACE;
        let status = loop {
            match self.proc.try_wait() {
                Ok(Some(status)) => break status.to_string(),
                Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(10)),
                _ => break "exit status unavailable".to_string(),
            }
        };
        let _ = self.stderr_closed.recv_timeout(EXIT_STATUS_GRACE);
        let tail = String::from_utf8_lossy(&lock(&self.stderr_tail)).into_owned();
        let last_line = tail
            .lines()
            .rev()
            .map(str::trim)
            .find(|l| !l.is_empty())
            .unwrap_or("no stderr");
        (device_fault_kind(&tail), format!("{status}; {last_line}"))
    }
}

pub struct OfflineNdjsonVoiceDaemon {
    spec: VoiceEngineSpec,
    estop: Option<Arc<DirectEStopController>>,
    observer: Option<PhaseObserver>,
    lifecycle_epoch: AtomicU64,
    ticket_seq: AtomicU64,
    requests: Mutex<Vec<RequestScope>>,
    live_outbox: Mutex<Option<Sender<String>>>,
    telemetry: Mutex<VoiceEngineSnapshot>,
    session: Mutex<Option<EngineSession>>,
}

impl fmt::Debug for OfflineNdjsonVoiceDaemon {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OfflineNdjsonVoiceDaemon")
            .field("spec", &self.spec)
            .field("snapshot", &self.snapshot())
            .finish_non_exhaustive()
    }
}

impl OfflineNdjsonVoiceDaemon {
    pub fn new(spec: VoiceEngineSpec, estop: Option<Arc<DirectEStopController>>) -> Self {
        let telemetry = VoiceEngineSnapshot::cold(spec.kind);
        Self {
            spec,
            estop,
            observer: None,
            lifecycle_epoch: AtomicU64::new(0),
            ticket_seq: AtomicU64::new(0),
            requests: Mutex::new(Vec::new()),
            live_outbox: Mutex::new(None),
            telemetry: Mutex::new(telemetry),
            session: Mutex::new(None),
        }
    }

    pub fn with_observer(
        mut self,
        observer: impl Fn(&VoiceEngineSnapshot) + Send + Sync + 'static,
    ) -> Self {
        self.observer = Some(Arc::new(observer));
        self
    }

    pub fn spec(&self) -> &VoiceEngineSpec {
        &self.spec
    }

    pub fn snapshot(&self) -> VoiceEngineSnapshot {
        lock(&self.telemetry).clone()
    }

    pub fn reap_if_exited_while_idle(&self) {
        if let Ok(mut slot) = self.session.try_lock() {
            let exited = slot
                .as_mut()
                .is_some_and(|s| !matches!(s.proc.try_wait(), Ok(None)));
            if exited {
                self.close_session(&mut slot, VoiceEnginePhase::Cold);
            }
        }
    }

    pub fn active_pgid(&self) -> Option<u32> {
        self.snapshot().pgid
    }

    pub fn prewarm(&self, device: ComputeDevice) -> Result<(), VoiceFault> {
        self.run(PREWARM_REQUEST_ID, device, |scope, session| {
            self.ensure_model_loaded(scope, session, None)
        })
    }

    pub fn transcribe(
        &self,
        utterance: &PcmUtterance,
        language: &str,
        device: ComputeDevice,
    ) -> Result<AsrReply, VoiceFault> {
        self.run(utterance.capture_id(), device, |scope, session| {
            self.ensure_model_loaded(scope, session, None)?;
            self.infer_transcript(scope, session, utterance, language)
        })
    }

    pub fn preview(
        &self,
        utterance: &PcmUtterance,
        language: &str,
    ) -> Result<Option<AsrReply>, VoiceFault> {
        let scope = self.register(PREVIEW_REQUEST_ID);
        // CONCURRENCY: a preview only uses an engine that is loaded and idle; it never queues, so previews cannot build up in front of a final transcript.
        let result = self.session.try_lock().map_or(Ok(None), |mut slot| {
            if !slot.as_mut().is_some_and(ready_for_preview) {
                return Ok(None);
            }
            self.run_in_session(
                &mut slot,
                &scope,
                ComputeDevice::GpuMetal,
                |scope, session| self.infer_transcript(scope, session, utterance, language),
            )
            .map(Some)
        });
        self.unregister(&scope);
        result
    }

    fn infer_transcript(
        &self,
        scope: &RequestScope,
        session: &mut EngineSession,
        utterance: &PcmUtterance,
        language: &str,
    ) -> Result<AsrReply, VoiceFault> {
        session.send(&json!({
            "cmd": "transcribe",
            "id": scope.wire_id,
            "pcm_base64": utterance.to_base64(),
            "sample_rate": crate::pcm_replay_ring::CAPTURE_SAMPLE_RATE_HZ,
            "language": language
        }));
        let stage = inference_stage(session);
        let deadline = StageDeadline::starting_now(
            stage,
            self.spec
                .budget(session.device)
                .inference(stage, utterance.duration()),
        );
        let reply = self.recv_for(scope, session, deadline)?;
        if reply.get("ok").and_then(Value::as_bool) != Some(true) {
            return Err(classify_engine_error(text_field(&reply, "error")));
        }
        let heard = text_field(&reply, "audio_sha256");
        if !heard.is_empty() && heard != utterance.wav_sha256() {
            return Err(VoiceFault::ProtocolViolation(
                "engine_transcribed_different_audio".to_string(),
            ));
        }
        self.count_inference(session);
        Ok(AsrReply {
            text: text_field(&reply, "text").to_string(),
            model_id: text_field(&reply, "model").to_string(),
            elapsed_ms: reply
                .get("elapsed_ms")
                .and_then(Value::as_f64)
                .unwrap_or_default() as u64,
        })
    }

    pub fn synthesize(
        &self,
        request: &TtsRequest,
        device: ComputeDevice,
        on_chunk: &mut dyn FnMut(TtsAudioChunk),
    ) -> Result<TtsSynthesisSummary, VoiceFault> {
        self.run(&request.req_id, device, |scope, session| {
            let budget = self.spec.budget(device);
            let overall = Some(StageDeadline::starting_now(
                VoiceStage::TtsTotal,
                budget.tts_total,
            ));
            self.ensure_model_loaded(scope, session, overall)?;
            let mut payload = json!({
                "type": "synthesize",
                "id": scope.wire_id,
                "text": request.text,
                "language": request.language
            });
            if let Some(turn_id) = &request.turn_id {
                payload["turn_id"] = json!(turn_id);
            }
            if let Some(interval) = request.streaming_interval_secs {
                payload["streaming_interval"] = json!(interval);
            }
            session.send(&payload);
            let mut summary = TtsSynthesisSummary {
                req_id: request.req_id.clone(),
                chunks_received: 0,
                ttfb_ms: 0,
            };
            let mut stage = inference_stage(session);
            loop {
                let deadline =
                    StageDeadline::starting_now(stage, budget.inference(stage, Duration::ZERO))
                        .capped_by(overall);
                let msg = self.recv_for(scope, session, deadline)?;
                match text_field(&msg, "type") {
                    "chunk" => {
                        let chunk = parse_tts_chunk(&msg)?;
                        if summary.chunks_received == 0 {
                            summary.ttfb_ms = chunk.ttfb_ms;
                        }
                        summary.chunks_received += 1;
                        stage = VoiceStage::SteadyInference;
                        on_chunk(chunk);
                    }
                    "done" => {
                        self.count_inference(session);
                        return Ok(summary);
                    }
                    "cancelled" => return Err(VoiceFault::Cancelled),
                    "error" => return Err(classify_engine_error(text_field(&msg, "error"))),
                    _ => {}
                }
            }
        })
    }

    pub fn cancel(&self, target: &str) -> bool {
        // CONCURRENCY: runs on control paths, so it never waits for the session lock held by an in-flight inference.
        let matched: Vec<RequestScope> = lock(&self.requests)
            .iter()
            .filter(|r| match target {
                ACTIVE_REQUEST_TARGET => r.req_id != PREWARM_REQUEST_ID,
                _ => r.req_id == target,
            })
            .cloned()
            .collect();
        for request in &matched {
            request.cancelled.store(true, Ordering::SeqCst);
            if self.spec.kind == VoiceEngineKind::Tts {
                if let Some(outbox) = lock(&self.live_outbox).as_ref() {
                    let _ =
                        outbox.send(json!({ "type": "cancel", "id": request.wire_id }).to_string());
                }
            }
        }
        !matched.is_empty()
    }

    pub fn shutdown(&self) {
        self.lifecycle_epoch.fetch_add(1, Ordering::SeqCst);
        // CONCURRENCY: a busy request observes the epoch bump within INTERRUPT_POLL and releases the session, so no signal is sent to a group it still owns.
        let mut guard = lock(&self.session);
        self.close_session(&mut guard, VoiceEnginePhase::Cold);
    }

    fn run<T>(
        &self,
        req_id: &str,
        device: ComputeDevice,
        op: impl FnOnce(&RequestScope, &mut EngineSession) -> Result<T, VoiceFault>,
    ) -> Result<T, VoiceFault> {
        let scope = self.register(req_id);
        let result = {
            let mut slot = lock(&self.session);
            self.run_in_session(&mut slot, &scope, device, op)
        };
        self.unregister(&scope);
        result
    }

    fn unregister(&self, scope: &RequestScope) {
        lock(&self.requests).retain(|r| r.ticket != scope.ticket);
    }

    fn run_in_session<T>(
        &self,
        slot: &mut Option<EngineSession>,
        scope: &RequestScope,
        device: ComputeDevice,
        op: impl FnOnce(&RequestScope, &mut EngineSession) -> Result<T, VoiceFault>,
    ) -> Result<T, VoiceFault> {
        self.interruption(scope).map_or(Ok(()), Err)?;
        let stale = slot
            .as_mut()
            .is_some_and(|s| s.device != device || !matches!(s.proc.try_wait(), Ok(None)));
        if stale {
            self.close_session(slot, VoiceEnginePhase::Cold);
        }
        let opened = match slot.as_mut() {
            Some(_) => Ok(()),
            None => self.spawn(device).map(|session| *slot = Some(session)),
        };
        let result = opened.and_then(|()| {
            let session = slot
                .as_mut()
                .ok_or_else(|| VoiceFault::SpawnFailed("session_slot_empty".to_string()))?;
            op(scope, session)
        });
        match &result {
            Ok(_) => lock(&self.telemetry).last_fault = None,
            Err(fault) => {
                let unusable = match fault {
                    VoiceFault::EngineRejected(_) => {
                        slot.as_ref().is_some_and(|s| !s.model_loaded || s.exited)
                    }
                    VoiceFault::Cancelled => {
                        self.spec.kind == VoiceEngineKind::Asr
                            || slot.as_ref().is_some_and(|s| !s.model_loaded || s.exited)
                    }
                    _ => true,
                };
                let deliberate = matches!(fault, VoiceFault::Cancelled | VoiceFault::EstopEngaged);
                lock(&self.telemetry).last_fault = (!deliberate).then(|| fault.to_string());
                if unusable {
                    let phase = if deliberate {
                        VoiceEnginePhase::Cold
                    } else {
                        VoiceEnginePhase::Failed
                    };
                    self.close_session(slot, phase);
                }
            }
        }
        result
    }

    fn register(&self, req_id: &str) -> RequestScope {
        let ticket = self.ticket_seq.fetch_add(1, Ordering::SeqCst) + 1;
        let scope = RequestScope {
            ticket,
            req_id: req_id.to_string(),
            wire_id: format!("{req_id}~{ticket}"),
            cancelled: Arc::new(AtomicBool::new(false)),
            lifecycle_epoch: self.lifecycle_epoch.load(Ordering::SeqCst),
            estop_epoch: self.estop_epoch(),
        };
        lock(&self.requests).push(scope.clone());
        scope
    }

    fn estop_epoch(&self) -> u64 {
        self.estop.as_ref().map_or(0, |e| e.current_epoch())
    }

    fn interruption(&self, scope: &RequestScope) -> Option<VoiceFault> {
        if self.estop.as_ref().is_some_and(|e| e.is_engaged())
            || self.estop_epoch() != scope.estop_epoch
        {
            Some(VoiceFault::EstopEngaged)
        } else if scope.cancelled.load(Ordering::SeqCst)
            || self.lifecycle_epoch.load(Ordering::SeqCst) != scope.lifecycle_epoch
        {
            Some(VoiceFault::Cancelled)
        } else {
            None
        }
    }

    fn spawn(&self, device: ComputeDevice) -> Result<EngineSession, VoiceFault> {
        if !self.spec.script_path.is_file() {
            return Err(VoiceFault::AssetMissing(format!(
                "voice_script:{}",
                self.spec.script_path.display()
            )));
        }
        let anchor = self
            .spec
            .anchor
            .as_ref()
            .map(|a| verify_anchor(&a.path, &a.lock))
            .transpose()
            .map_err(VoiceFault::AnchorRejected)?;
        // OS-INVARIANT: every engine runs under the glacier Seatbelt deny-network profile with cloud keys scrubbed; a missing sandbox-exec is a hard failure.
        let raw_env: BTreeMap<String, String> = env::vars().collect();
        let interval = METAL_CACHE_CLEAR_INTERVAL.to_string();
        let script = self.spec.script_path.to_string_lossy().into_owned();
        let args = [
            "-I",
            "-B",
            "-u",
            "-c",
            WORKER_SHIM,
            device_arg(device),
            &interval,
            &script,
        ];
        let (mut cmd, _) = build_tier1_sandbox_command(
            &self.spec.python_bin,
            &args,
            &raw_env,
            None,
            self.spec.enforce_network_sandbox,
        )
        .map_err(|e| VoiceFault::SpawnFailed(e.to_string()))?;
        let scratch = ScratchDir::create()
            .map_err(|e| VoiceFault::SpawnFailed(format!("scratch_dir:{e}")))?;
        cmd.stdin(Stdio::piped())
            .env("TMPDIR", scratch.path())
            .env("HF_HUB_OFFLINE", "1")
            .env("TRANSFORMERS_OFFLINE", "1")
            .env("AGENT_KERNEL_TTS_PREPARING", "1");
        if let Some(anchor) = &anchor {
            cmd.env("AGENT_KERNEL_ANCHOR_WAV", &anchor.path);
        }
        if env::var_os("HF_HOME").is_none() {
            if let Some(home) = env::var_os("HOME").map(PathBuf::from) {
                let ak_hf = home.join(".config/agent-kernel/voice/hf");
                let has_ak_models = [ak_hf.join("hub"), ak_hf.clone()].iter().any(|dir| {
                    dir.join("models--mlx-community--Qwen3-ASR-1.7B-4bit")
                        .is_dir()
                        || dir
                            .join("models--mlx-community--Qwen3-TTS-12Hz-1.7B-Base-8bit")
                            .is_dir()
                });
                if has_ak_models {
                    cmd.env("HF_HOME", &ak_hf);
                }
            }
        }
        self.publish(|t| {
            t.phase = VoiceEnginePhase::Starting;
            t.device = Some(device);
            t.spawn_count += 1;
        });
        let mut proc = ProcessGroupHandle::spawn_command(cmd, self.estop.clone())
            .map_err(|e| VoiceFault::SpawnFailed(e.to_string()))?;
        lock(&self.telemetry).pgid = Some(proc.pgid());
        let (Some(stdin), Some(stdout), Some(stderr)) =
            (proc.take_stdin(), proc.take_stdout(), proc.take_stderr())
        else {
            return Err(VoiceFault::SpawnFailed("missing_stdio_pipe".to_string()));
        };
        let stderr_tail = Arc::new(Mutex::new(Vec::new()));
        let outbox = pump_stdin(stdin)?;
        let inbox = pump_stdout(stdout)?;
        let stderr_closed = pump_stderr(stderr, Arc::clone(&stderr_tail))?;
        *lock(&self.live_outbox) = Some(outbox.clone());
        Ok(EngineSession {
            proc,
            _scratch: scratch,
            inbox,
            outbox,
            stderr_tail,
            stderr_closed,
            device,
            expected_anchor: anchor,
            model_loaded: false,
            completed_inferences: 0,
            exited: false,
        })
    }

    fn ensure_model_loaded(
        &self,
        scope: &RequestScope,
        session: &mut EngineSession,
        overall: Option<StageDeadline>,
    ) -> Result<(), VoiceFault> {
        if session.model_loaded {
            return Ok(());
        }
        let budget = self.spec.budget(session.device);
        let handshake =
            StageDeadline::starting_now(VoiceStage::Protocol, budget.protocol).capped_by(overall);
        if self.spec.kind == VoiceEngineKind::Tts {
            session.send(&json!({ "type": "ping", "id": scope.wire_id }));
        }
        let mut ready = loop {
            let msg = self.recv(scope, session, handshake)?;
            match event_name(&msg) {
                "ready" => break Some(msg),
                "pong" | "preparing" => break None,
                "fatal" => return Err(classify_startup_failure(&msg)),
                _ => {}
            }
        };
        self.publish(|t| t.phase = VoiceEnginePhase::ProtocolReady);

        let loading = StageDeadline::starting_now(VoiceStage::ModelLoad, budget.model_load)
            .capped_by(overall);
        match self.spec.kind {
            VoiceEngineKind::Asr => {
                session.send(&json!({ "cmd": "preload", "id": scope.wire_id }));
                let reply = self.recv_for(scope, session, loading)?;
                if reply.get("ok").and_then(Value::as_bool) != Some(true) {
                    return Err(classify_startup_failure(&reply));
                }
            }
            VoiceEngineKind::Tts => {
                let ready = loop {
                    if let Some(msg) = ready.take() {
                        break msg;
                    }
                    let msg = self.recv(scope, session, loading)?;
                    match event_name(&msg) {
                        "ready" => ready = Some(msg),
                        "fatal" => return Err(classify_startup_failure(&msg)),
                        _ => {}
                    }
                };
                self.confirm_anchor(session, &ready)?;
            }
        }
        session.model_loaded = true;
        self.publish(|t| t.phase = VoiceEnginePhase::ModelLoaded);
        Ok(())
    }

    fn confirm_anchor(&self, session: &EngineSession, ready: &Value) -> Result<(), VoiceFault> {
        let (Some(anchor), Some(expected)) = (&self.spec.anchor, &session.expected_anchor) else {
            return Ok(());
        };
        let reported = text_field(ready, "anchor_sha256");
        if reported != expected.sha256 {
            return Err(VoiceFault::AnchorRejected(
                AnchorRejection::EngineDisagrees(format!("sha256={reported}")),
            ));
        }
        let rate = ready.get("sample_rate").and_then(Value::as_u64);
        if rate != Some(u64::from(expected.sample_rate_hz)) {
            return Err(VoiceFault::AnchorRejected(
                AnchorRejection::EngineDisagrees(format!("sample_rate={rate:?}")),
            ));
        }
        // Security invariant: the engine reads the file itself, so re-verify after loading to reject a swap made during startup.
        let rechecked =
            verify_anchor(&anchor.path, &anchor.lock).map_err(VoiceFault::AnchorRejected)?;
        if rechecked.sha256 != expected.sha256 {
            return Err(VoiceFault::AnchorRejected(
                AnchorRejection::Sha256Mismatch {
                    got: rechecked.sha256,
                },
            ));
        }
        Ok(())
    }

    fn recv_for(
        &self,
        scope: &RequestScope,
        session: &mut EngineSession,
        deadline: StageDeadline,
    ) -> Result<Value, VoiceFault> {
        loop {
            let msg = self.recv(scope, session, deadline)?;
            if text_field(&msg, "id") == scope.wire_id
                && event_name(&msg) != "cancelled_ack"
                && event_name(&msg) != "pong"
            {
                return Ok(msg);
            }
        }
    }

    fn recv(
        &self,
        scope: &RequestScope,
        session: &mut EngineSession,
        deadline: StageDeadline,
    ) -> Result<Value, VoiceFault> {
        loop {
            if let Some(fault) = self.interruption(scope) {
                return Err(fault);
            }
            let remaining = deadline.at.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(deadline.fault());
            }
            match session.inbox.recv_timeout(remaining.min(INTERRUPT_POLL)) {
                Ok(WireEvent::Message(msg)) if event_name(&msg) == "cache_cleared" => {
                    lock(&self.telemetry).cache_clears += 1;
                }
                Ok(WireEvent::Message(msg)) => return Ok(msg),
                Ok(WireEvent::Malformed(line)) => {
                    return Err(VoiceFault::ProtocolViolation(line));
                }
                Err(RecvTimeoutError::Timeout) => {}
                Ok(WireEvent::Closed) | Err(RecvTimeoutError::Disconnected) => {
                    session.exited = true;
                    return Err(self.explain_exit(scope, session, deadline.stage));
                }
            }
        }
    }

    fn explain_exit(
        &self,
        scope: &RequestScope,
        session: &mut EngineSession,
        stage: VoiceStage,
    ) -> VoiceFault {
        // CONCURRENCY: E-Stop and shutdown bump their epoch before killing the group, so a deliberate kill is never mistaken for a crash and respawned.
        if let Some(fault) = self.interruption(scope) {
            return fault;
        }
        let (device_kind, detail) = session.describe_exit();
        match device_kind {
            Some(kind) => VoiceFault::Device { kind, detail },
            None if stage == VoiceStage::Protocol => VoiceFault::SpawnFailed(detail),
            None => VoiceFault::Device {
                kind: DeviceFaultKind::ProcessCrashed,
                detail,
            },
        }
    }

    fn count_inference(&self, session: &mut EngineSession) {
        session.completed_inferences += 1;
        lock(&self.telemetry).completed_inferences += 1;
    }

    fn close_session(&self, slot: &mut Option<EngineSession>, phase: VoiceEnginePhase) {
        *lock(&self.live_outbox) = None;
        if let Some(mut session) = slot.take() {
            let _ = session.proc.terminate_and_reap(TERMINATE_GRACE_MS);
        }
        let changed = {
            let telemetry = lock(&self.telemetry);
            telemetry.phase != phase || telemetry.pgid.is_some()
        };
        if changed {
            self.publish(|t| {
                t.phase = phase;
                t.pgid = None;
                t.device = None;
            });
        }
    }

    fn publish(&self, update: impl FnOnce(&mut VoiceEngineSnapshot)) {
        let snapshot = {
            let mut telemetry = lock(&self.telemetry);
            update(&mut telemetry);
            telemetry.clone()
        };
        if let Some(observer) = &self.observer {
            observer(&snapshot);
        }
    }
}

impl Drop for OfflineNdjsonVoiceDaemon {
    fn drop(&mut self) {
        self.observer = None;
        self.shutdown();
    }
}

impl LocalAsrEngine for OfflineNdjsonVoiceDaemon {
    fn prepare(&self, device: ComputeDevice) -> Result<(), VoiceFault> {
        self.prewarm(device)
    }

    fn transcribe_pcm(
        &self,
        utterance: &PcmUtterance,
        language: &str,
        device: ComputeDevice,
    ) -> Result<AsrReply, VoiceFault> {
        self.transcribe(utterance, language, device)
    }
}

impl LocalTtsEngine for OfflineNdjsonVoiceDaemon {
    fn synthesize_speech(
        &self,
        request: &TtsRequest,
        device: ComputeDevice,
        on_chunk: &mut dyn FnMut(TtsAudioChunk),
    ) -> Result<TtsSynthesisSummary, VoiceFault> {
        self.synthesize(request, device, on_chunk)
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn required(script: &Option<PathBuf>, name: &str) -> Result<PathBuf, VoiceFault> {
    script
        .clone()
        .ok_or_else(|| VoiceFault::AssetMissing(name.to_string()))
}

fn device_arg(device: ComputeDevice) -> &'static str {
    match device {
        ComputeDevice::GpuMetal => "gpu",
        ComputeDevice::CpuFallback => "cpu",
    }
}

fn ready_for_preview(session: &mut EngineSession) -> bool {
    session.model_loaded
        && session.device == ComputeDevice::GpuMetal
        && matches!(session.proc.try_wait(), Ok(None))
}

fn inference_stage(session: &EngineSession) -> VoiceStage {
    if session.completed_inferences == 0 {
        VoiceStage::FirstInference
    } else {
        VoiceStage::SteadyInference
    }
}

fn text_field<'a>(msg: &'a Value, key: &str) -> &'a str {
    msg.get(key).and_then(Value::as_str).unwrap_or_default()
}

fn event_name(msg: &Value) -> &str {
    match text_field(msg, "event") {
        "" => text_field(msg, "type"),
        event => event,
    }
}

fn classify_startup_failure(msg: &Value) -> VoiceFault {
    let error = text_field(msg, "error");
    if let Some(kind) = device_fault_kind(error) {
        return VoiceFault::Device {
            kind,
            detail: error.to_string(),
        };
    }
    if error.contains("serena_alto_anchor") {
        return VoiceFault::AnchorRejected(AnchorRejection::EngineDisagrees(error.to_string()));
    }
    VoiceFault::EngineUnavailable(error.to_string())
}

fn parse_tts_chunk(msg: &Value) -> Result<TtsAudioChunk, VoiceFault> {
    let number = |key: &str| msg.get(key).and_then(Value::as_u64);
    let pcm = text_field(msg, "pcm_f32_b64");
    let (Some(chunk_idx), Some(sample_rate), false) =
        (number("chunk_idx"), number("sample_rate"), pcm.is_empty())
    else {
        return Err(VoiceFault::ProtocolViolation(
            "tts_chunk_missing_fields".to_string(),
        ));
    };
    Ok(TtsAudioChunk {
        chunk_idx: chunk_idx as u32,
        sample_rate: sample_rate as u32,
        samples: number("samples").unwrap_or(0) as usize,
        ttfb_ms: number("ttfb_ms").unwrap_or(0),
        pcm_f32_b64: pcm.to_string(),
    })
}

fn spawn_pump(name: &str, body: impl FnOnce() + Send + 'static) -> Result<(), VoiceFault> {
    thread::Builder::new()
        .name(name.to_string())
        .spawn(body)
        .map(|_| ())
        .map_err(|e| VoiceFault::SpawnFailed(format!("{name}:{e}")))
}

fn pump_stdin(mut stdin: ChildStdin) -> Result<Sender<String>, VoiceFault> {
    let (tx, rx) = mpsc::channel::<String>();
    spawn_pump("voice-engine-stdin", move || {
        for line in rx {
            let sent = stdin
                .write_all(line.as_bytes())
                .and_then(|()| stdin.write_all(b"\n"))
                .and_then(|()| stdin.flush());
            if sent.is_err() {
                break;
            }
        }
    })?;
    Ok(tx)
}

fn pump_stdout(stdout: ChildStdout) -> Result<Receiver<WireEvent>, VoiceFault> {
    let (tx, rx) = mpsc::channel::<WireEvent>();
    spawn_pump("voice-engine-stdout", move || {
        for line in BufReader::new(stdout).split(b'\n').map_while(Result::ok) {
            let text = String::from_utf8_lossy(&line);
            let text = text.trim();
            // RATIONALE: native libraries may print plain text to fd 1; only lines that claim to be JSON belong to the protocol.
            if !text.starts_with('{') {
                continue;
            }
            let event = match serde_json::from_str(text) {
                Ok(msg) => WireEvent::Message(msg),
                Err(err) => WireEvent::Malformed(err.to_string()),
            };
            if tx.send(event).is_err() {
                return;
            }
        }
        let _ = tx.send(WireEvent::Closed);
    })?;
    Ok(rx)
}

fn pump_stderr(
    mut stderr: ChildStderr,
    tail: Arc<Mutex<Vec<u8>>>,
) -> Result<Receiver<()>, VoiceFault> {
    let (closed_tx, closed_rx) = mpsc::channel::<()>();
    spawn_pump("voice-engine-stderr", move || {
        let _closed = closed_tx;
        let mut buf = [0u8; 1024];
        while let Ok(n) = stderr.read(&mut buf) {
            if n == 0 {
                break;
            }
            let mut tail = lock(&tail);
            tail.extend_from_slice(&buf[..n]);
            let excess = tail.len().saturating_sub(STDERR_TAIL_BYTES);
            tail.drain(..excess);
        }
    })?;
    Ok(closed_rx)
}
