use crate::studio_runtime::{now_epoch_ms, AuthQuery, StudioAppState};
use axum::body::Body;
use axum::extract::{DefaultBodyLimit, Query, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::convert::Infallible;
use std::fmt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, RwLock, TryLockError, Weak};
use std::time::{Duration, Instant};
use studio_glacier::estop_controller::DirectEStopController;
use studio_seams::ComputeDevice;
use studio_voice::idle_unload::{IdleGate, IdleOutcome, VoiceClock, MODEL_IDLE_UNLOAD_AFTER};
use studio_voice::live_voice_daemon::{
    ExternalVoiceAssets, OfflineNdjsonVoiceDaemon, TtsAudioChunk, TtsRequest, VoiceEngineKind,
    VoiceEnginePhase, VoiceEngineSnapshot, VoiceEngineSpec, ACTIVE_REQUEST_TARGET,
    PREWARM_REQUEST_ID,
};
use studio_voice::loopback::{check_engines, LoopbackReport, LOOPBACK_PHRASE};
use studio_voice::pcm_replay_ring::{
    PcmRejection, PcmReplayRing, PcmUtterance, RetainedCapture, CAPTURE_SAMPLE_RATE_HZ,
    DEFAULT_RING_CAPACITY_BYTES,
};
use studio_voice::speech_text::{detect_tts_language, speech_sentences};
use studio_voice::submission_gate::{
    screen_audio, screen_text, CaptureBinding, HoldReason, SpokenSentences,
};
use studio_voice::voice_anchor::{verify_anchor, AnchorInspection, AnchorLock};
use studio_voice::voice_pipeline::{
    prepare_with_failover, synthesize_with_recovery, transcribe_with_failover,
    AsrTranscriptionResult, DeviceFailover, TtsStreamEvent,
};
use studio_voice::voice_stage::{estimated_cpu_transcription, VoiceFault, VoiceStageBudget};

const MAX_TRANSCRIBE_BODY_BYTES: usize = DEFAULT_RING_CAPACITY_BYTES / 3 * 4 + 64 * 1024;

const OPENING_CHUNK_SECS: f32 = 0.4;
const FOLLOWING_CHUNK_SECS: f32 = 0.65;
const REMEMBERED_READERS: usize = 64;
const BUFFERED_EVENTS: usize = 64;

static CAPTURE_SEQ: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VoiceSessionMode {
    #[default]
    Off,
    Dictation,
    Continuous,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PrewarmDecision {
    NotRequested,
    Started,
    AlreadyRunning,
    AlreadyLoaded,
}

#[derive(Debug, Clone)]
pub struct VoiceRuntimeConfig {
    pub assets: Option<ExternalVoiceAssets>,
    pub voice_anchor_path: Option<PathBuf>,
    pub anchor_lock: AnchorLock,
    pub gpu_budget: VoiceStageBudget,
    pub cpu_budget: VoiceStageBudget,
    pub replay_capacity_bytes: usize,
    pub idle_unload_after: Duration,
    pub clock: VoiceClock,
}

impl Default for VoiceRuntimeConfig {
    fn default() -> Self {
        Self {
            assets: None,
            voice_anchor_path: None,
            anchor_lock: AnchorLock::serena(),
            gpu_budget: VoiceStageBudget::gpu(),
            cpu_budget: VoiceStageBudget::cpu(),
            replay_capacity_bytes: DEFAULT_RING_CAPACITY_BYTES,
            idle_unload_after: MODEL_IDLE_UNLOAD_AFTER,
            clock: VoiceClock::default(),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct VoiceStatus {
    pub mode: VoiceSessionMode,
    pub window_id: String,
    pub session_gen: u64,
    pub assets: ExternalVoiceAssets,
    pub anchor: AnchorInspection,
    pub voice_anchor_path: Option<PathBuf>,
    pub asr: VoiceEngineSnapshot,
    pub tts: VoiceEngineSnapshot,
    pub asr_next_device: ComputeDevice,
    pub asr_fallback_reason: Option<String>,
    pub retained_captures: Vec<RetainedCapture>,
}

type EngineSlot = Mutex<Option<Arc<OfflineNdjsonVoiceDaemon>>>;
type EventSink = Box<dyn Fn(Value) + Send + Sync>;

#[derive(Debug)]
struct EngineDeck {
    config: VoiceRuntimeConfig,
    anchor_override: Mutex<Option<PathBuf>>,
    asr: EngineSlot,
    tts: EngineSlot,
    asr_failover: DeviceFailover,
    ring: Mutex<PcmReplayRing>,
    idle: IdleGate,
}

impl EngineDeck {
    fn new(config: VoiceRuntimeConfig) -> Self {
        let anchor_override = config.voice_anchor_path.clone();
        Self {
            ring: Mutex::new(PcmReplayRing::with_capacity(config.replay_capacity_bytes)),
            anchor_override: Mutex::new(anchor_override),
            asr: Mutex::new(None),
            tts: Mutex::new(None),
            asr_failover: DeviceFailover::default(),
            idle: IdleGate::new(config.idle_unload_after, config.clock.clone()),
            config,
        }
    }

    fn assets(&self) -> ExternalVoiceAssets {
        let mut assets = self
            .config
            .assets
            .clone()
            .unwrap_or_else(ExternalVoiceAssets::discover);
        if let Some(custom) = lock(&self.anchor_override).clone() {
            assets.serena_anchor_wav = Some(custom);
        }
        assets
    }

    fn voice_anchor_override(&self) -> Option<PathBuf> {
        lock(&self.anchor_override).clone()
    }

    fn running(&self) -> impl Iterator<Item = Arc<OfflineNdjsonVoiceDaemon>> {
        [lock(&self.asr).clone(), lock(&self.tts).clone()]
            .into_iter()
            .flatten()
    }
}

#[derive(Debug, Default)]
struct SessionState {
    mode: VoiceSessionMode,
    window_id: String,
    session_gen: u64,
    prewarm_epoch: u64,
    prewarming: bool,
}

pub struct VoiceRuntime {
    me: Weak<Self>,
    estop: Arc<DirectEStopController>,
    deck: RwLock<Arc<EngineDeck>>,
    session: Mutex<SessionState>,
    events: Arc<OnceLock<EventSink>>,
    idle_watch_running: Mutex<bool>,
    spoken: Mutex<SpokenSentences>,
    readings: Mutex<Vec<Arc<ReadingTicket>>>,
    readers: Mutex<VecDeque<(String, String)>>,
    self_check: Mutex<()>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionTicket {
    pub mode: VoiceSessionMode,
    pub prewarm: PrewarmDecision,
    pub session_gen: u64,
}

impl fmt::Debug for VoiceRuntime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VoiceRuntime")
            .field("deck", &self.deck())
            .field("session", &self.session)
            .finish_non_exhaustive()
    }
}

struct CaptureLease {
    deck: Arc<EngineDeck>,
    utterance: Arc<PcmUtterance>,
    delivered: bool,
}

impl Drop for CaptureLease {
    fn drop(&mut self) {
        let mut ring = lock(&self.deck.ring);
        if self.delivered {
            ring.release(self.utterance.capture_id());
        } else {
            ring.retain_for_replay(self.utterance.capture_id());
        }
    }
}

#[derive(Debug, Clone)]
pub struct Reading {
    pub req_id: String,
    pub sentences: Vec<String>,
    pub opening: bool,
    pub turn_id: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ReadingEvent {
    Sentence {
        index: usize,
        text: String,
    },
    Chunk {
        index: usize,
        #[serde(flatten)]
        chunk: TtsAudioChunk,
    },
    Restart {
        index: usize,
        reason: String,
    },
}

#[derive(Debug)]
struct ReadingTicket {
    req_id: String,
    stopped: AtomicBool,
}

struct ActiveReading<'a> {
    runtime: &'a VoiceRuntime,
    ticket: Arc<ReadingTicket>,
}

impl<'a> ActiveReading<'a> {
    fn start(runtime: &'a VoiceRuntime, req_id: &str) -> Self {
        let ticket = Arc::new(ReadingTicket {
            req_id: req_id.to_string(),
            stopped: AtomicBool::new(false),
        });
        lock(&runtime.readings).push(Arc::clone(&ticket));
        Self { runtime, ticket }
    }

    fn is_stopped(&self) -> bool {
        self.ticket.stopped.load(Ordering::SeqCst)
    }
}

impl Drop for ActiveReading<'_> {
    fn drop(&mut self) {
        lock(&self.runtime.readings).retain(|r| !Arc::ptr_eq(r, &self.ticket));
    }
}

struct EngineUse<'a> {
    runtime: &'a VoiceRuntime,
    deck: Arc<EngineDeck>,
}

impl Drop for EngineUse<'_> {
    fn drop(&mut self) {
        self.deck.idle.end_use();
        self.runtime.watch_for_idle_models();
    }
}

impl VoiceRuntime {
    pub fn new(estop: Arc<DirectEStopController>) -> Arc<Self> {
        Arc::new_cyclic(|me| Self {
            me: me.clone(),
            estop,
            deck: RwLock::new(Arc::new(EngineDeck::new(VoiceRuntimeConfig::default()))),
            session: Mutex::new(SessionState::default()),
            events: Arc::new(OnceLock::new()),
            idle_watch_running: Mutex::new(false),
            spoken: Mutex::new(SpokenSentences::default()),
            readings: Mutex::new(Vec::new()),
            readers: Mutex::new(VecDeque::new()),
            self_check: Mutex::new(()),
        })
    }

    pub fn attach_event_sink(&self, sink: impl Fn(Value) + Send + Sync + 'static) {
        let _ = self.events.set(Box::new(sink));
    }

    pub fn reconfigure(&self, config: VoiceRuntimeConfig) {
        self.shutdown();
        *self.deck.write().unwrap_or_else(PoisonError::into_inner) =
            Arc::new(EngineDeck::new(config));
    }

    /// Sets or clears an optional custom local WAV voice anchor override.
    ///
    /// Validates the file against anchor safety rules before applying and resets any
    /// running TTS engine so the next synthesis loads the updated anchor.
    pub fn set_voice_anchor_path(
        &self,
        path: Option<PathBuf>,
    ) -> Result<AnchorInspection, VoiceFault> {
        if self.estop.is_engaged() {
            return Err(VoiceFault::EstopEngaged);
        }
        let deck = self.deck();
        let cleaned = path.filter(|p| !p.as_os_str().is_empty());
        if let Some(ref candidate) = cleaned {
            verify_anchor(candidate, &deck.config.anchor_lock)
                .map_err(VoiceFault::AnchorRejected)?;
        }
        *lock(&deck.anchor_override) = cleaned;
        if let Some(tts) = lock(&deck.tts).take() {
            tts.shutdown();
        }
        let assets = deck.assets();
        Ok(assets.inspect_anchor(&deck.config.anchor_lock))
    }

    // RATIONALE: read-only for the quit check: dictation or a continuous conversation is on.
    pub fn session_mode(&self) -> VoiceSessionMode {
        lock(&self.session).mode
    }

    pub fn status(&self) -> VoiceStatus {
        let deck = self.deck();
        let assets = deck.assets();
        let snapshot = |slot: &EngineSlot, kind| match lock(slot).clone() {
            Some(engine) => {
                engine.reap_if_exited_while_idle();
                engine.snapshot()
            }
            None => VoiceEngineSnapshot::cold(kind),
        };
        let asr = snapshot(&deck.asr, VoiceEngineKind::Asr);
        let tts = snapshot(&deck.tts, VoiceEngineKind::Tts);
        let retained_captures = lock(&deck.ring).captures();
        let voice_anchor_path = deck.voice_anchor_override();
        let session = lock(&self.session);
        VoiceStatus {
            mode: session.mode,
            window_id: session.window_id.clone(),
            session_gen: session.session_gen,
            anchor: assets.inspect_anchor(&deck.config.anchor_lock),
            voice_anchor_path,
            assets,
            asr,
            tts,
            asr_next_device: deck.asr_failover.preferred_device(),
            asr_fallback_reason: deck.asr_failover.active_reason(),
            retained_captures,
        }
    }

    pub fn enter_mode(
        &self,
        mode: VoiceSessionMode,
        window_id: &str,
    ) -> Result<SessionTicket, VoiceFault> {
        if mode != VoiceSessionMode::Off && self.estop.is_engaged() {
            return Err(VoiceFault::EstopEngaged);
        }
        if mode != VoiceSessionMode::Continuous {
            let ticket = self.leave_continuous(mode, window_id);
            if ticket.mode == mode {
                let deck = self.deck();
                for engine in deck.running() {
                    engine.cancel(PREWARM_REQUEST_ID);
                }
                deck.idle.restart_countdown();
                self.watch_for_idle_models();
            }
            return Ok(ticket);
        }
        let deck = self.deck();
        let engines = [self.asr_engine(&deck)?, self.tts_engine(&deck)?];
        let mut session = lock(&self.session);
        if session.mode != VoiceSessionMode::Continuous || session.window_id != window_id {
            self.switch_session(&mut session, VoiceSessionMode::Continuous, window_id);
        }
        let ticket = |prewarm| SessionTicket {
            mode,
            prewarm,
            session_gen: session.session_gen,
        };
        if session.prewarming {
            return Ok(ticket(PrewarmDecision::AlreadyRunning));
        }
        if engines
            .iter()
            .all(|e| e.snapshot().phase == VoiceEnginePhase::ModelLoaded)
        {
            return Ok(ticket(PrewarmDecision::AlreadyLoaded));
        }
        let runtime = self
            .me
            .upgrade()
            .ok_or_else(|| VoiceFault::SpawnFailed("voice_runtime_closing".to_string()))?;
        std::thread::Builder::new()
            .name("voice-prewarm".to_string())
            .spawn(move || runtime.prewarm_while_continuous())
            .map_err(|e| VoiceFault::SpawnFailed(format!("prewarm_thread:{e}")))?;
        let started = ticket(PrewarmDecision::Started);
        session.prewarming = true;
        Ok(started)
    }

    pub fn transcribe(
        &self,
        utterance: PcmUtterance,
        language: &str,
    ) -> Result<Result<AsrTranscriptionResult, VoiceFault>, PcmRejection> {
        let deck = self.deck();
        let utterance = lock(&deck.ring).begin(utterance)?;
        Ok(self.transcribe_leased(deck, utterance, language))
    }

    pub fn replay(
        &self,
        capture_id: &str,
        language: &str,
    ) -> Result<Result<AsrTranscriptionResult, VoiceFault>, PcmRejection> {
        let deck = self.deck();
        let utterance = lock(&deck.ring).begin_replay(capture_id)?;
        Ok(self.transcribe_leased(deck, utterance, language))
    }

    pub fn preview(
        &self,
        utterance: &PcmUtterance,
        language: &str,
    ) -> Result<Option<String>, VoiceFault> {
        let deck = self.deck();
        let Some(engine) = lock(&deck.asr).clone() else {
            return Ok(None);
        };
        let _in_use = self.use_engines(&deck);
        engine
            .preview(utterance, language)
            .map(|reply| reply.map(|r| r.text.trim().to_string()))
    }

    pub fn forget_capture(&self, capture_id: &str) {
        lock(&self.deck().ring).release(capture_id);
    }

    pub fn session_matches(&self, window_id: &str, session_gen: u64) -> bool {
        let session = lock(&self.session);
        session.mode != VoiceSessionMode::Off
            && session.window_id == window_id
            && session.session_gen == session_gen
    }

    pub fn hold_reason(&self, text: &str, during_playback: bool) -> Option<HoldReason> {
        let spoken = lock(&self.spoken);
        screen_text(text, during_playback.then_some(&*spoken))
    }

    pub fn may_speak(&self, window_id: &str, message_id: &str) -> bool {
        let session = lock(&self.session);
        if session.mode != VoiceSessionMode::Off
            && !session.window_id.is_empty()
            && session.window_id != window_id
        {
            return false;
        }
        if message_id.is_empty() {
            return true;
        }
        let mut readers = lock(&self.readers);
        if let Some((_, reader)) = readers.iter().find(|(m, _)| m == message_id) {
            return reader == window_id;
        }
        if readers.len() == REMEMBERED_READERS {
            readers.pop_front();
        }
        readers.push_back((message_id.to_string(), window_id.to_string()));
        true
    }

    pub fn read_aloud(
        &self,
        reading: &Reading,
        on_event: &mut dyn FnMut(ReadingEvent) -> bool,
    ) -> Result<(), VoiceFault> {
        let deck = self.deck();
        let _in_use = self.use_engines(&deck);
        let active = ActiveReading::start(self, &reading.req_id);
        for (index, sentence) in reading.sentences.iter().enumerate() {
            let engine = self.tts_engine(&deck)?;
            let request = TtsRequest {
                language: detect_tts_language(sentence).to_string(),
                turn_id: reading.turn_id.clone(),
                streaming_interval_secs: Some(if reading.opening && index == 0 {
                    OPENING_CHUNK_SECS
                } else {
                    FOLLOWING_CHUNK_SECS
                }),
                ..TtsRequest::sentence(&reading.req_id, sentence)
            };
            let mut forward = |event| {
                if active.is_stopped() || !on_event(event) {
                    self.stop_speaking(&reading.req_id);
                }
            };
            forward(ReadingEvent::Sentence {
                index,
                text: sentence.clone(),
            });
            if active.is_stopped() {
                return Err(VoiceFault::Cancelled);
            }
            lock(&self.spoken).remember(sentence);
            synthesize_with_recovery(engine.as_ref(), &request, &mut |event| {
                forward(match event {
                    TtsStreamEvent::Chunk(chunk) => ReadingEvent::Chunk { index, chunk },
                    TtsStreamEvent::RestartedFromBeginning { reason } => {
                        ReadingEvent::Restart { index, reason }
                    }
                });
            })?;
        }
        Ok(())
    }

    pub fn stop_speaking(&self, target: &str) -> bool {
        // CONCURRENCY: control lanes call this, so it only takes short-lived locks and never waits for synthesis.
        let mut matched = false;
        for reading in lock(&self.readings).iter() {
            if target == ACTIVE_REQUEST_TARGET || reading.req_id == target {
                reading.stopped.store(true, Ordering::SeqCst);
                matched = true;
            }
        }
        if let Some(engine) = lock(&self.deck().tts).clone() {
            engine.cancel(target);
        }
        matched
    }

    pub fn shutdown(&self) {
        self.leave_continuous(VoiceSessionMode::Off, "");
        for engine in self.deck().running() {
            engine.shutdown();
        }
    }

    pub fn unload_idle_models(&self) -> IdleOutcome {
        let deck = self.deck();
        // CONCURRENCY: holding the session lock keeps continuous mode from starting halfway through an unload.
        let session = lock(&self.session);
        if session.mode == VoiceSessionMode::Continuous || session.prewarming {
            return IdleOutcome::Busy;
        }
        deck.idle.unload_if_idle(|| {
            for engine in deck.running() {
                engine.shutdown();
            }
        })
    }

    pub fn self_check(&self) -> Result<LoopbackReport, &'static str> {
        if self.estop.is_engaged() {
            return Err("estop_engaged");
        }
        let _only_one = match self.self_check.try_lock() {
            Ok(guard) => guard,
            Err(TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
            Err(TryLockError::WouldBlock) => return Err("voice_in_use"),
        };
        let deck = self.deck();
        {
            // CONCURRENCY: same lock order as unload_idle_models, so a session cannot start between the check and the unload.
            let session = lock(&self.session);
            let free_models = || {
                for engine in deck.running() {
                    engine.shutdown();
                }
            };
            if session.mode != VoiceSessionMode::Off
                || session.prewarming
                || !deck.idle.unload_if_unused(free_models)
            {
                return Err("voice_in_use");
            }
        }
        Ok(check_engines(
            &deck.assets(),
            &deck.config.anchor_lock,
            LOOPBACK_PHRASE,
            Some(Arc::clone(&self.estop)),
        ))
    }

    fn use_engines(&self, deck: &Arc<EngineDeck>) -> EngineUse<'_> {
        deck.idle.begin_use();
        EngineUse {
            runtime: self,
            deck: Arc::clone(deck),
        }
    }

    fn watch_for_idle_models(&self) {
        let mut running = lock(&self.idle_watch_running);
        if *running || self.deck().running().all(|e| e.active_pgid().is_none()) {
            return;
        }
        let runtime = self.me.clone();
        // RATIONALE: the thread sleeps for exactly the remaining idle time and exits once the models are gone or back in use, so nothing polls while voice is off.
        let watch = move || {
            while let Some(remaining) = runtime.upgrade().and_then(|r| r.idle_watch_step()) {
                std::thread::sleep(remaining);
            }
        };
        *running = std::thread::Builder::new()
            .name("voice-idle-unload".to_string())
            .spawn(watch)
            .is_ok();
    }

    fn idle_watch_step(&self) -> Option<Duration> {
        let mut running = lock(&self.idle_watch_running);
        match self.unload_idle_models() {
            IdleOutcome::Wait(remaining) => Some(remaining),
            IdleOutcome::Busy | IdleOutcome::Unloaded => {
                *running = false;
                None
            }
        }
    }

    fn leave_continuous(&self, mode: VoiceSessionMode, window_id: &str) -> SessionTicket {
        let mut session = lock(&self.session);
        let is_off = session.mode == VoiceSessionMode::Off;
        let owns_session = is_off || window_id.is_empty() || session.window_id == window_id;
        if mode == VoiceSessionMode::Dictation || (!is_off && owns_session) {
            self.switch_session(&mut session, mode, window_id);
        }
        SessionTicket {
            mode: session.mode,
            prewarm: PrewarmDecision::NotRequested,
            session_gen: session.session_gen,
        }
    }

    fn switch_session(&self, session: &mut SessionState, mode: VoiceSessionMode, window_id: &str) {
        let same_conversation = session.mode != VoiceSessionMode::Off
            && mode != VoiceSessionMode::Off
            && session.window_id == window_id;
        if !same_conversation {
            session.session_gen += 1;
        }
        session.prewarm_epoch += 1;
        session.mode = mode;
        session.window_id = window_id.to_string();
        self.emit(json!({
            "mode": mode,
            "window_id": window_id,
            "session_gen": session.session_gen
        }));
    }

    fn deck(&self) -> Arc<EngineDeck> {
        Arc::clone(&self.deck.read().unwrap_or_else(PoisonError::into_inner))
    }

    fn transcribe_leased(
        &self,
        deck: Arc<EngineDeck>,
        utterance: Arc<PcmUtterance>,
        language: &str,
    ) -> Result<AsrTranscriptionResult, VoiceFault> {
        let _in_use = self.use_engines(&deck);
        let mut lease = CaptureLease {
            deck: Arc::clone(&deck),
            utterance,
            delivered: false,
        };
        let engine = self.asr_engine(&lease.deck)?;
        let result = transcribe_with_failover(
            engine.as_ref(),
            &lease.deck.asr_failover,
            &lease.utterance,
            language,
            &mut |fault| {
                self.emit(json!({
                    "engine": VoiceEngineKind::Asr,
                    "phase": VoiceEnginePhase::Starting,
                    "device": ComputeDevice::CpuFallback,
                    "reason": fault.code(),
                    "capture_id": lease.utterance.capture_id(),
                    "estimate_ms":
                        millis(estimated_cpu_transcription(lease.utterance.duration()))
                }));
            },
        );
        lease.delivered = result.is_ok();
        result
    }

    pub fn warm_serena(&self) {
        let runtime = self.me.clone();
        // RATIONALE: loading takes about five seconds, so it runs while the model is still thinking; a failure is reported when the first sentence is read.
        let warm = move || {
            let Some(runtime) = runtime.upgrade() else {
                return;
            };
            let deck = runtime.deck();
            let _in_use = runtime.use_engines(&deck);
            if let Ok(tts) = runtime.tts_engine(&deck) {
                let _ = tts.prewarm(ComputeDevice::GpuMetal);
            }
        };
        let _ = std::thread::Builder::new()
            .name("voice-warm-serena".to_string())
            .spawn(warm);
    }

    fn prewarm_while_continuous(&self) {
        loop {
            let epoch = lock(&self.session).prewarm_epoch;
            let still_wanted = || {
                let session = lock(&self.session);
                session.mode == VoiceSessionMode::Continuous && session.prewarm_epoch == epoch
            };
            let deck = self.deck();
            // RATIONALE: load one model at a time, ASR first because the user speaks before Serena does; two concurrent loads thrash a 16 GB machine.
            if still_wanted() {
                if let Ok(asr) = self.asr_engine(&deck) {
                    let _ = prepare_with_failover(asr.as_ref(), &deck.asr_failover);
                }
            }
            if still_wanted() {
                if let Ok(tts) = self.tts_engine(&deck) {
                    let _ = tts.prewarm(ComputeDevice::GpuMetal);
                }
            }
            let mut session = lock(&self.session);
            if session.mode != VoiceSessionMode::Continuous || session.prewarm_epoch == epoch {
                session.prewarming = false;
                drop(session);
                deck.idle.restart_countdown();
                self.watch_for_idle_models();
                return;
            }
        }
    }

    fn asr_engine(&self, deck: &EngineDeck) -> Result<Arc<OfflineNdjsonVoiceDaemon>, VoiceFault> {
        let mut slot = lock(&deck.asr);
        if let Some(engine) = slot.as_ref() {
            return Ok(Arc::clone(engine));
        }
        let spec = VoiceEngineSpec::asr_from(&deck.assets())?;
        Ok(Arc::clone(slot.insert(self.build_engine(deck, spec))))
    }

    fn tts_engine(&self, deck: &EngineDeck) -> Result<Arc<OfflineNdjsonVoiceDaemon>, VoiceFault> {
        let mut slot = lock(&deck.tts);
        if let Some(engine) = slot.as_ref() {
            return Ok(Arc::clone(engine));
        }
        let spec = VoiceEngineSpec::tts_from(&deck.assets(), &deck.config.anchor_lock)?;
        Ok(Arc::clone(slot.insert(self.build_engine(deck, spec))))
    }

    fn build_engine(
        &self,
        deck: &EngineDeck,
        spec: VoiceEngineSpec,
    ) -> Arc<OfflineNdjsonVoiceDaemon> {
        let events = Arc::clone(&self.events);
        let spec = VoiceEngineSpec {
            gpu_budget: deck.config.gpu_budget.clone(),
            cpu_budget: deck.config.cpu_budget.clone(),
            ..spec
        };
        Arc::new(
            OfflineNdjsonVoiceDaemon::new(spec, Some(Arc::clone(&self.estop))).with_observer(
                move |snapshot| {
                    if let Some(sink) = events.get() {
                        let reason = snapshot
                            .last_fault
                            .as_deref()
                            .and_then(|f| f.split(':').next());
                        sink(json!({
                            "engine": snapshot.engine,
                            "phase": snapshot.phase,
                            "device": snapshot.device,
                            "reason": reason
                        }));
                    }
                },
            ),
        )
    }

    fn emit(&self, payload: Value) {
        if let Some(sink) = self.events.get() {
            sink(payload);
        }
    }
}

#[derive(Debug, Deserialize)]
struct SessionBody {
    mode: VoiceSessionMode,
    #[serde(default)]
    window_id: String,
}

#[derive(Debug, Deserialize)]
struct TranscribeBody {
    #[serde(default)]
    pcm_base64: String,
    #[serde(default)]
    capture_id: String,
    #[serde(default)]
    replay_capture_id: String,
    #[serde(default = "default_sample_rate")]
    sample_rate: u32,
    #[serde(default = "default_language")]
    language: String,
    #[serde(default)]
    binding: Option<CaptureBinding>,
    #[serde(default)]
    during_playback: bool,
}

#[derive(Debug, Deserialize)]
struct TtsBody {
    text: String,
    #[serde(default)]
    request_id: String,
    #[serde(default)]
    synthesize_audio: bool,
    #[serde(default)]
    stream: bool,
    #[serde(default)]
    opening: bool,
    #[serde(default)]
    message_id: String,
    #[serde(default)]
    window_id: String,
}

#[derive(Debug, Deserialize)]
struct BargeInBody {
    #[serde(default = "default_target")]
    request_id: String,
}

#[derive(Debug, Deserialize)]
struct VoiceSettingsBody {
    #[serde(default)]
    voice_anchor_path: Option<String>,
}

fn default_sample_rate() -> u32 {
    CAPTURE_SAMPLE_RATE_HZ
}

fn default_language() -> String {
    "Chinese".to_string()
}

fn default_target() -> String {
    ACTIVE_REQUEST_TARGET.to_string()
}

pub fn routes() -> Router<Arc<StudioAppState>> {
    Router::new()
        .route("/api/voice/status", get(api_voice_status))
        .route("/api/voice/settings", post(api_voice_settings))
        .route("/api/voice/session", post(api_voice_session))
        .route(
            "/api/voice/transcribe",
            post(api_voice_transcribe).layer(DefaultBodyLimit::max(MAX_TRANSCRIBE_BODY_BYTES)),
        )
        .route(
            "/api/voice/partial",
            post(api_voice_partial).layer(DefaultBodyLimit::max(MAX_TRANSCRIBE_BODY_BYTES)),
        )
        .route("/api/voice/tts", post(api_voice_tts))
        .route("/api/voice/barge-in", post(api_voice_barge_in))
        .route("/api/voice/self-check", post(api_voice_self_check))
}

async fn api_voice_status(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
) -> Response {
    if let Some(denied) = unauthorized(&state, &headers, &q) {
        return denied;
    }
    let status = state.voice.status();
    let budgets = |b: &VoiceStageBudget| {
        json!({
            "protocol": millis(b.protocol),
            "model_load": millis(b.model_load),
            "first_inference": millis(b.first_inference),
            "steady_inference": millis(b.steady_inference),
            "tts_total": millis(b.tts_total)
        })
    };
    let config = &state.voice.deck().config;
    Json(json!({
        "ok": true,
        "screen_capture_linked": false,
        "strict_local_offline": true,
        "mode": status.mode,
        "window_id": status.window_id,
        "session_gen": status.session_gen,
        "assets": status.assets,
        "anchor": status.anchor,
        "voice_anchor_path": status.voice_anchor_path,
        "engines": { "asr": status.asr, "tts": status.tts },
        "asr_next_device": status.asr_next_device,
        "asr_fallback_reason": status.asr_fallback_reason,
        "retained_captures": status.retained_captures,
        "budgets_ms": {
            "gpu": budgets(&config.gpu_budget),
            "cpu": budgets(&config.cpu_budget)
        }
    }))
    .into_response()
}

async fn api_voice_settings(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    Json(body): Json<VoiceSettingsBody>,
) -> Response {
    if let Some(denied) = unauthorized(&state, &headers, &q) {
        return denied;
    }
    let path = body
        .voice_anchor_path
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .map(PathBuf::from);
    let voice = Arc::clone(&state.voice);
    match tokio::task::spawn_blocking(move || voice.set_voice_anchor_path(path)).await {
        Ok(Ok(anchor)) => Json(json!({
            "ok": true,
            "anchor": anchor,
            "voice_anchor_path": state.voice.status().voice_anchor_path
        }))
        .into_response(),
        Ok(Err(fault)) => fault_response(&fault, None),
        Err(err) => join_failure(&err),
    }
}

async fn api_voice_session(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    Json(body): Json<SessionBody>,
) -> Response {
    if let Some(denied) = unauthorized(&state, &headers, &q) {
        return denied;
    }
    let voice = Arc::clone(&state.voice);
    let mode = body.mode;
    match tokio::task::spawn_blocking(move || voice.enter_mode(mode, &body.window_id)).await {
        Ok(Ok(ticket)) => Json(json!({
            "ok": true,
            "mode": ticket.mode,
            "prewarm": ticket.prewarm,
            "session_gen": ticket.session_gen
        }))
        .into_response(),
        Ok(Err(fault)) => fault_response(&fault, None),
        Err(err) => join_failure(&err),
    }
}

async fn api_voice_transcribe(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    Json(body): Json<TranscribeBody>,
) -> Response {
    if let Some(denied) = unauthorized(&state, &headers, &q) {
        return denied;
    }
    let capture_id = match (&body.replay_capture_id, &body.capture_id) {
        (replay, _) if !replay.is_empty() => replay.clone(),
        (_, chosen) if !chosen.is_empty() => chosen.clone(),
        _ => format!(
            "cap-{}-{}",
            now_epoch_ms(),
            CAPTURE_SEQ.fetch_add(1, Ordering::SeqCst)
        ),
    };
    let id = capture_id.clone();
    let outcome =
        tokio::task::spawn_blocking(move || transcribe_and_screen(&state, &id, &body)).await;
    match outcome {
        Ok(Ok(FinalOutcome { result, hold })) => Json(json!({
            "ok": true,
            "is_final": true,
            "capture_id": capture_id,
            "device": result.as_ref().map(|r| r.device_used),
            "fell_back_to_cpu": result.as_ref().is_some_and(|r| r.fell_back_to_cpu),
            "fallback_reason": result.as_ref().and_then(|r| r.fallback_reason.clone()),
            "asr": {
                "text": result.as_ref().map_or("", |r| r.text.as_str()),
                "model": result.as_ref().map(|r| r.model_id.as_str()),
                "elapsed_ms": result.as_ref().map_or(0, |r| r.elapsed_ms)
            },
            "submit": { "allowed": hold.is_none(), "reason": hold }
        }))
        .into_response(),
        Ok(Err(refusal)) => refusal.into_response_for(&capture_id),
        Err(err) => join_failure(&err),
    }
}

async fn api_voice_partial(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    Json(body): Json<TranscribeBody>,
) -> Response {
    if let Some(denied) = unauthorized(&state, &headers, &q) {
        return denied;
    }
    let capture_id = body.capture_id.clone();
    let outcome = tokio::task::spawn_blocking(move || preview_speech(&state, &body)).await;
    match outcome {
        Ok(Ok(text)) => Json(json!({
            "ok": true,
            "is_final": false,
            "capture_id": capture_id,
            "skipped": text.is_none(),
            "text": text.unwrap_or_default()
        }))
        .into_response(),
        Ok(Err(refusal)) => refusal.into_response_for(&capture_id),
        Err(err) => join_failure(&err),
    }
}

struct FinalOutcome {
    result: Option<AsrTranscriptionResult>,
    hold: Option<HoldReason>,
}

enum CaptureRefusal {
    ScopeChanged,
    Audio(PcmRejection),
    Engine(VoiceFault),
}

impl From<PcmRejection> for CaptureRefusal {
    fn from(rejection: PcmRejection) -> Self {
        Self::Audio(rejection)
    }
}

impl CaptureRefusal {
    fn into_response_for(self, capture_id: &str) -> Response {
        let refuse = |status: StatusCode, error: &str| {
            (
                status,
                Json(json!({
                    "ok": false,
                    "error": error,
                    "capture_id": capture_id,
                    "retryable": false
                })),
            )
                .into_response()
        };
        match self {
            Self::ScopeChanged => refuse(StatusCode::CONFLICT, "voice_scope_changed"),
            Self::Engine(fault) => fault_response(&fault, Some(capture_id)),
            Self::Audio(rejection) => {
                let status = match rejection {
                    PcmRejection::CaptureInFlight(_) => StatusCode::CONFLICT,
                    PcmRejection::CaptureNotRetained(_) => StatusCode::NOT_FOUND,
                    PcmRejection::RingFullOfInFlightCaptures => StatusCode::SERVICE_UNAVAILABLE,
                    PcmRejection::ExceedsRingCapacity { .. } => StatusCode::PAYLOAD_TOO_LARGE,
                    _ => StatusCode::BAD_REQUEST,
                };
                refuse(status, rejection.code())
            }
        }
    }
}

fn transcribe_and_screen(
    state: &StudioAppState,
    capture_id: &str,
    body: &TranscribeBody,
) -> Result<FinalOutcome, CaptureRefusal> {
    let voice = &state.voice;
    if !body.replay_capture_id.is_empty() {
        let result = voice
            .replay(capture_id, &body.language)?
            .map_err(CaptureRefusal::Engine)?;
        return Ok(FinalOutcome {
            result: Some(result),
            hold: Some(HoldReason::ManualReplay),
        });
    }
    let still_bound = || match &body.binding {
        Some(binding) if !binding_is_current(state, binding) => Err(CaptureRefusal::ScopeChanged),
        _ => Ok(()),
    };
    still_bound()?;
    let utterance = PcmUtterance::try_from_base64(capture_id, &body.pcm_base64, body.sample_rate)?;
    if let Some(reason) = screen_audio(&utterance) {
        return Ok(FinalOutcome {
            result: None,
            hold: Some(reason),
        });
    }
    let transcribed = voice.transcribe(utterance, &body.language)?;
    // Security invariant: words spoken in one topic must never reach another, so the scope is checked again after the slow part and a failed recording from the old scope is dropped too.
    still_bound().inspect_err(|_| voice.forget_capture(capture_id))?;
    let result = transcribed.map_err(CaptureRefusal::Engine)?;
    let hold = match body.binding {
        None => Some(HoldReason::Unbound),
        Some(_) => voice.hold_reason(&result.text, body.during_playback),
    };
    Ok(FinalOutcome {
        result: Some(result),
        hold,
    })
}

fn preview_speech(
    state: &StudioAppState,
    body: &TranscribeBody,
) -> Result<Option<String>, CaptureRefusal> {
    let current = || {
        body.binding
            .as_ref()
            .is_some_and(|binding| binding_is_current(state, binding))
    };
    if !current() {
        return Err(CaptureRefusal::ScopeChanged);
    }
    let utterance =
        PcmUtterance::try_from_base64(&body.capture_id, &body.pcm_base64, body.sample_rate)?;
    if screen_audio(&utterance).is_some() {
        return Ok(None);
    }
    let text = state
        .voice
        .preview(&utterance, &body.language)
        .map_err(CaptureRefusal::Engine)?;
    if !current() {
        return Err(CaptureRefusal::ScopeChanged);
    }
    Ok(text)
}

fn binding_is_current(state: &StudioAppState, binding: &CaptureBinding) -> bool {
    let (workspace_id, thread_id) = state.active_scope();
    binding.workspace_id == workspace_id
        && (if crate::desktop_gate::is_dive_id(&binding.window_id) {
            crate::desktop_gate::is_dive_id(&binding.thread_id)
                && state.hyperdive.status().running
                && !state.desktop_gate.is_halted()
        } else {
            binding.thread_id == thread_id
        })
        && state
            .voice
            .session_matches(&binding.window_id, binding.session_gen)
}

async fn api_voice_tts(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    Json(body): Json<TtsBody>,
) -> Response {
    if let Some(denied) = unauthorized(&state, &headers, &q) {
        return denied;
    }
    let sentences = speech_sentences(&body.text);
    if !body.synthesize_audio {
        return Json(json!({
            "ok": true,
            "mode": "sentence_split_preview",
            "spoken_text": sentences.concat(),
            "sentences": sentences,
            "chunks": []
        }))
        .into_response();
    }
    let refuse = |status: StatusCode, error: &str| {
        let body = json!({ "ok": false, "error": error, "retryable": false });
        (status, Json(body)).into_response()
    };
    if sentences.is_empty() {
        return refuse(StatusCode::BAD_REQUEST, "nothing_to_speak");
    }
    if !state.voice.may_speak(&body.window_id, &body.message_id) {
        return refuse(StatusCode::CONFLICT, "spoken_elsewhere");
    }
    let req_id = match body.request_id.trim() {
        "" => format!("tts-{}", now_epoch_ms()),
        given => given.to_string(),
    };
    let reading = Reading {
        req_id: req_id.clone(),
        sentences: sentences.clone(),
        opening: body.opening,
        turn_id: Some(body.message_id).filter(|id| !id.is_empty()),
    };
    let voice = Arc::clone(&state.voice);
    if body.stream {
        return stream_reading(voice, reading);
    }
    let outcome = tokio::task::spawn_blocking(move || {
        let mut chunks: Vec<ReadingEvent> = Vec::new();
        voice
            .read_aloud(&reading, &mut |event| {
                match event {
                    ReadingEvent::Sentence { .. } => {}
                    ReadingEvent::Chunk { .. } => chunks.push(event),
                    ReadingEvent::Restart { index, .. } => chunks.retain(
                        |c| !matches!(c, ReadingEvent::Chunk { index: i, .. } if *i == index),
                    ),
                }
                true
            })
            .map(|()| chunks)
    })
    .await;
    match outcome {
        Ok(Ok(chunks)) => Json(json!({
            "ok": true,
            "mode": "full_text",
            "req_id": req_id,
            "sentences": sentences,
            "chunks": chunks
        }))
        .into_response(),
        Ok(Err(fault)) => fault_response(&fault, None),
        Err(err) => join_failure(&err),
    }
}

fn stream_reading(voice: Arc<VoiceRuntime>, reading: Reading) -> Response {
    let (lines, mut unread) = tokio::sync::mpsc::channel::<String>(BUFFERED_EVENTS);
    // CONCURRENCY: a closed response drops the receiver, so the next event fails to send and read_aloud stops the synthesis.
    tokio::task::spawn_blocking(move || {
        let send = |event: Value| lines.blocking_send(format!("{event}\n")).is_ok();
        let outcome = voice.read_aloud(&reading, &mut |event| send(json!(event)));
        send(match outcome {
            Ok(()) => json!({ "type": "done" }),
            Err(fault) => json!({
                "type": "error",
                "error": fault.code(),
                "retryable": fault.is_retryable_by_user()
            }),
        });
    });
    let body =
        futures_util::stream::poll_fn(move |cx| unread.poll_recv(cx)).map(Ok::<String, Infallible>);
    (
        [(header::CONTENT_TYPE, "application/x-ndjson")],
        Body::from_stream(body),
    )
        .into_response()
}

async fn api_voice_barge_in(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    Json(body): Json<BargeInBody>,
) -> Response {
    if let Some(denied) = unauthorized(&state, &headers, &q) {
        return denied;
    }
    let started = Instant::now();
    let cancelled = state.voice.stop_speaking(&body.request_id);
    let latency_us = started.elapsed().as_micros() as u64;
    state.emit_push(
        "voice_barge_in",
        json!({"request_id": body.request_id, "latency_us": latency_us}),
    );
    Json(json!({"ok": true, "cancelled": cancelled, "latency_us": latency_us})).into_response()
}

async fn api_voice_self_check(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
) -> Response {
    if let Some(denied) = unauthorized(&state, &headers, &q) {
        return denied;
    }
    let voice = Arc::clone(&state.voice);
    match tokio::task::spawn_blocking(move || voice.self_check()).await {
        Ok(Ok(report)) => Json(json!({"ok": true, "report": report})).into_response(),
        Ok(Err(refusal)) => (
            StatusCode::CONFLICT,
            Json(json!({"ok": false, "error": refusal})),
        )
            .into_response(),
        Err(err) => join_failure(&err),
    }
}

fn unauthorized(state: &StudioAppState, headers: &HeaderMap, q: &AuthQuery) -> Option<Response> {
    (!state.verify_token(headers, q.token.as_deref())).then(|| {
        (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        )
            .into_response()
    })
}

fn fault_response(fault: &VoiceFault, capture_id: Option<&str>) -> Response {
    let status = match fault {
        VoiceFault::AssetMissing(_)
        | VoiceFault::AnchorRejected(_)
        | VoiceFault::EngineUnavailable(_) => StatusCode::SERVICE_UNAVAILABLE,
        VoiceFault::StageTimeout { .. } => StatusCode::GATEWAY_TIMEOUT,
        VoiceFault::Cancelled | VoiceFault::EstopEngaged => StatusCode::CONFLICT,
        VoiceFault::SpawnFailed(_)
        | VoiceFault::Device { .. }
        | VoiceFault::EngineRejected(_)
        | VoiceFault::ProtocolViolation(_) => StatusCode::BAD_GATEWAY,
    };
    (
        status,
        Json(json!({
            "ok": false,
            "error": fault.code(),
            "detail": fault.to_string(),
            "stage": fault.stage(),
            "retryable": fault.is_retryable_by_user(),
            "capture_id": capture_id
        })),
    )
        .into_response()
}

fn join_failure(err: &tokio::task::JoinError) -> Response {
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        Json(json!({"ok": false, "error": format!("join_error:{err}"), "retryable": true})),
    )
        .into_response()
}

fn millis(duration: Duration) -> u64 {
    duration.as_millis() as u64
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
