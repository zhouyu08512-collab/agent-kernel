use crate::input_controller::{InputBackend, InputController};
use crate::process_identity::OwnerFence;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use studio_seams::{DesktopLogicalPt, DesktopMode, LogicalRect, MotionProfile};

fn monotonic_now_ns() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_nanos() as u64
}

/// Three-tier real-time dispatch speed profile.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum SpeedTier {
    /// Human-visible pace (~6 clicks/s, 6ms hold).
    #[default]
    Natural,
    /// High-throughput automation (~40 clicks/s, 2.5ms hold).
    Turbo,
    /// Extreme low-overhead burst target (~140 clicks/s, 1.2ms hold).
    Extreme,
}

impl SpeedTier {
    pub fn parse_strict(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "natural" => Some(Self::Natural),
            "turbo" => Some(Self::Turbo),
            "extreme" => Some(Self::Extreme),
            _ => None,
        }
    }

    pub fn target_cps(self) -> u32 {
        match self {
            Self::Natural => 6,
            Self::Turbo => 40,
            Self::Extreme => 140,
        }
    }

    pub fn hold_us(self) -> u32 {
        match self {
            Self::Natural => 6_000,
            Self::Turbo => 2_500,
            Self::Extreme => 1_200,
        }
    }

    pub fn step_period(self) -> Duration {
        let nanos = 1_000_000_000u64 / u64::from(self.target_cps());
        Duration::from_nanos(nanos)
    }

    pub fn step_down(self) -> Self {
        match self {
            Self::Extreme => Self::Turbo,
            Self::Turbo => Self::Natural,
            Self::Natural => Self::Natural,
        }
    }

    pub fn step_up_toward(self, ceiling: Self) -> Self {
        let next = match self {
            Self::Natural => Self::Turbo,
            Self::Turbo => Self::Extreme,
            Self::Extreme => Self::Extreme,
        };
        if next.target_cps() > ceiling.target_cps() {
            ceiling
        } else {
            next
        }
    }
}

/// Adaptive closed-loop rate controller that steps down immediately on dropped
/// events, errors, or schedule lag, and recovers conservatively after 24 clean ticks.
#[derive(Debug, Clone)]
pub struct AdaptiveRateController {
    ceiling: SpeedTier,
    current: SpeedTier,
    clean_streak: u32,
    pub step_downs: u32,
    pub step_ups: u32,
    pub dropped_events: u32,
    pub lag_events: u32,
    lag_threshold: Duration,
}

impl AdaptiveRateController {
    pub fn new(requested: SpeedTier) -> Self {
        Self {
            ceiling: requested,
            current: requested,
            clean_streak: 0,
            step_downs: 0,
            step_ups: 0,
            dropped_events: 0,
            lag_events: 0,
            lag_threshold: Duration::from_millis(25),
        }
    }

    pub fn current_tier(&self) -> SpeedTier {
        self.current
    }

    pub fn ceiling_tier(&self) -> SpeedTier {
        self.ceiling
    }

    pub fn record_tick(&mut self, ok: bool, dropped: bool, schedule_lag: Duration) {
        let lagged = schedule_lag > self.lag_threshold;
        if dropped {
            self.dropped_events = self.dropped_events.saturating_add(1);
        }
        if lagged {
            self.lag_events = self.lag_events.saturating_add(1);
        }
        if !ok || dropped || lagged {
            self.clean_streak = 0;
            let down = self.current.step_down();
            if down != self.current {
                self.current = down;
                self.step_downs = self.step_downs.saturating_add(1);
            }
        } else {
            self.clean_streak = self.clean_streak.saturating_add(1);
            if self.clean_streak >= 24 && self.current != self.ceiling {
                let up = self.current.step_up_toward(self.ceiling);
                if up != self.current {
                    self.current = up;
                    self.step_ups = self.step_ups.saturating_add(1);
                    self.clean_streak = 0;
                }
            }
        }
    }
}

/// Snapshot metadata uniquely identifying the validity of cached button coordinates.
#[derive(Debug, Clone, PartialEq)]
pub struct WindowCacheKey {
    pub app_name: String,
    pub pid: i32,
    pub window_id: u32,
    pub layout_rev: u64,
    pub bounds: LogicalRect,
}

impl WindowCacheKey {
    pub fn matches(&self, other: &Self) -> bool {
        self.app_name == other.app_name
            && self.pid == other.pid
            && self.window_id == other.window_id
            && self.layout_rev == other.layout_rev
            && (self.bounds.x - other.bounds.x).abs() <= 1.0
            && (self.bounds.y - other.bounds.y).abs() <= 1.0
            && (self.bounds.width - other.bounds.width).abs() <= 1.0
            && (self.bounds.height - other.bounds.height).abs() <= 1.0
    }
}

/// Per-window button/control coordinate cache that invalidates immediately whenever
/// app, pid, window_id, layout_rev, or bounds (>1pt) shifts.
#[derive(Debug, Default)]
pub struct ControlCoordCache {
    key: Option<WindowCacheKey>,
    coords: HashMap<String, (f64, f64)>,
    pub hits: u64,
    pub misses: u64,
    pub invalidations: u64,
}

impl ControlCoordCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn sync_window(&mut self, current: &WindowCacheKey) {
        match &self.key {
            Some(prev) if prev.matches(current) => {}
            Some(_) => {
                self.coords.clear();
                self.key = Some(current.clone());
                self.invalidations = self.invalidations.saturating_add(1);
            }
            None => {
                self.key = Some(current.clone());
            }
        }
    }

    pub fn get(&mut self, key: &WindowCacheKey, button_id: &str) -> Option<(f64, f64)> {
        self.sync_window(key);
        if let Some(&pos) = self.coords.get(button_id) {
            self.hits = self.hits.saturating_add(1);
            Some(pos)
        } else {
            self.misses = self.misses.saturating_add(1);
            None
        }
    }

    pub fn insert(&mut self, key: &WindowCacheKey, button_id: impl Into<String>, x: f64, y: f64) {
        self.sync_window(key);
        self.coords.insert(button_id.into(), (x, y));
    }

    pub fn clear(&mut self) {
        if !self.coords.is_empty() || self.key.is_some() {
            self.coords.clear();
            self.key = None;
            self.invalidations = self.invalidations.saturating_add(1);
        }
    }

    pub fn len(&self) -> usize {
        self.coords.len()
    }

    pub fn is_empty(&self) -> bool {
        self.coords.is_empty()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BatchStep {
    pub label: String,
    pub x: f64,
    pub y: f64,
    #[serde(default)]
    pub button: u8,
    #[serde(default = "default_clicks")]
    pub clicks: u8,
}

fn default_clicks() -> u8 {
    1
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BatchStepResult {
    pub dispatched: bool,
    pub observed_change: bool,
    pub visible_change_ns: Option<u64>,
    pub dropped: bool,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BatchExecutionReport {
    pub requested_tier: SpeedTier,
    pub final_tier: SpeedTier,
    pub planned_steps: usize,
    pub partial_downs: usize,
    pub dispatched_steps: usize,
    pub final_post_uncertain: bool,
    pub observed_steps: usize,
    pub verified_steps: usize,
    pub elapsed_ms: f64,
    pub effective_cps: f64,
    pub avg_step_ms: f64,
    pub first_visible_change_ns: Option<u64>,
    pub step_downs: u32,
    pub step_ups: u32,
    pub dropped_events: u32,
    pub lag_events: u32,
    pub cancelled: bool,
    pub cancel_latency_ms: Option<f64>,
    pub held_after: usize,
    pub blocked_reason: Option<String>,
}

pub trait RealtimeBatchBackend: Send + Sync {
    fn is_estopped(&self) -> bool;
    fn dispatch_paced_click(
        &self,
        step: &BatchStep,
        hold_us: u32,
    ) -> Result<BatchStepResult, String>;
    fn release_all(&self);
    fn held_count(&self) -> usize;
    fn partial_downs(&self) -> usize {
        0
    }
}

/// Live batch backend wired directly to `studio-next`'s `InputController` + `OwnerFence` + E-Stop.
pub struct ControlledBatchBackend<'a, B: InputBackend> {
    input: &'a InputController<B>,
    fence: &'a OwnerFence,
    mode: DesktopMode,
    profile: MotionProfile,
    partial: AtomicUsize,
}

impl<B: InputBackend> std::fmt::Debug for ControlledBatchBackend<'_, B> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ControlledBatchBackend")
            .field("mode", &self.mode)
            .field("profile", &self.profile)
            .finish_non_exhaustive()
    }
}

impl<'a, B: InputBackend> ControlledBatchBackend<'a, B> {
    pub fn new(
        input: &'a InputController<B>,
        fence: &'a OwnerFence,
        mode: DesktopMode,
        profile: MotionProfile,
    ) -> Self {
        Self {
            input,
            fence,
            mode,
            profile,
            partial: AtomicUsize::new(0),
        }
    }
}

impl<B: InputBackend> RealtimeBatchBackend for ControlledBatchBackend<'_, B> {
    fn is_estopped(&self) -> bool {
        self.input.is_emergency_stopped()
    }

    fn dispatch_paced_click(
        &self,
        step: &BatchStep,
        _hold_us: u32,
    ) -> Result<BatchStepResult, String> {
        let pt = DesktopLogicalPt {
            x: step.x,
            y: step.y,
        };
        let res = if step.clicks >= 2 && step.button == 0 {
            self.input
                .double_click(self.fence, pt, self.mode, self.profile)
                .map(|_| ())
        } else {
            self.input
                .click_with_profile(self.fence, step.button, pt, self.mode, self.profile)
                .map(|_| ())
        };
        match res {
            Ok(()) => Ok(BatchStepResult {
                dispatched: true,
                observed_change: false,
                visible_change_ns: None,
                dropped: false,
                error: None,
            }),
            Err(err) => {
                if err.contains("mouse_up_uncertain") {
                    self.partial.fetch_add(1, Ordering::SeqCst);
                }
                Err(err)
            }
        }
    }

    fn release_all(&self) {
        let _ = self.input.release_all();
    }

    fn held_count(&self) -> usize {
        self.input.active_ticket_count()
    }

    fn partial_downs(&self) -> usize {
        self.partial.load(Ordering::SeqCst)
    }
}

/// Deterministic in-memory recording backend for hermetic tests and benchmarks.
#[derive(Debug, Default)]
pub struct RecordingBatchBackend {
    pub estopped: AtomicBool,
    pub drop_after_idx: Mutex<Option<usize>>,
    pub observe_every_step: AtomicBool,
    pub release_calls: AtomicUsize,
    pub held: AtomicUsize,
    pub events: Mutex<Vec<(String, f64, f64, u32)>>,
}

impl RecordingBatchBackend {
    pub fn new() -> Self {
        Self::default()
    }
}

impl RealtimeBatchBackend for RecordingBatchBackend {
    fn is_estopped(&self) -> bool {
        self.estopped.load(Ordering::SeqCst)
    }

    fn dispatch_paced_click(
        &self,
        step: &BatchStep,
        hold_us: u32,
    ) -> Result<BatchStepResult, String> {
        let idx = {
            let mut ev = self.events.lock().unwrap_or_else(|e| e.into_inner());
            let i = ev.len();
            ev.push((step.label.clone(), step.x, step.y, hold_us));
            i
        };
        let should_drop = self
            .drop_after_idx
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some_and(|d| idx >= d);
        if should_drop {
            return Ok(BatchStepResult {
                dispatched: true,
                observed_change: false,
                visible_change_ns: None,
                dropped: true,
                error: Some("simulated_drop".into()),
            });
        }
        let obs = self.observe_every_step.load(Ordering::SeqCst);
        Ok(BatchStepResult {
            dispatched: true,
            observed_change: obs,
            visible_change_ns: if obs { Some(monotonic_now_ns()) } else { None },
            dropped: false,
            error: None,
        })
    }

    fn release_all(&self) {
        self.release_calls.fetch_add(1, Ordering::SeqCst);
        self.held.store(0, Ordering::SeqCst);
    }

    fn held_count(&self) -> usize {
        self.held.load(Ordering::SeqCst)
    }
}

struct BatchCleanupGuard<'a> {
    backend: &'a dyn RealtimeBatchBackend,
}

impl Drop for BatchCleanupGuard<'_> {
    fn drop(&mut self) {
        self.backend.release_all();
    }
}

/// Real-time batch executor driven by monotonic absolute deadlines.
#[derive(Debug, Default)]
pub struct RealtimeBatchExecutor;

impl RealtimeBatchExecutor {
    pub fn execute_batch(
        steps: &[BatchStep],
        requested_tier: SpeedTier,
        backend: &dyn RealtimeBatchBackend,
        cancel_flag: Option<&Arc<AtomicBool>>,
        on_progress: impl FnMut(usize, usize, SpeedTier),
    ) -> BatchExecutionReport {
        Self::execute_with_budget(
            steps,
            requested_tier,
            backend,
            cancel_flag,
            None,
            on_progress,
        )
    }

    pub fn execute_with_budget(
        steps: &[BatchStep],
        requested_tier: SpeedTier,
        backend: &dyn RealtimeBatchBackend,
        cancel_flag: Option<&Arc<AtomicBool>>,
        budget: Option<Duration>,
        mut on_progress: impl FnMut(usize, usize, SpeedTier),
    ) -> BatchExecutionReport {
        let _cleanup = BatchCleanupGuard { backend };
        let mut rate = AdaptiveRateController::new(requested_tier);
        let t0 = Instant::now();
        let mut next_deadline = t0;
        let initial_partial = backend.partial_downs();
        let deadline = budget.and_then(|d| t0.checked_add(d));
        let stopped =
            || backend.is_estopped() || cancel_flag.is_some_and(|c| c.load(Ordering::SeqCst));
        let wait_until = |until: Instant| -> bool {
            loop {
                if stopped() {
                    return false;
                }
                let remaining = until.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    return true;
                }
                std::thread::sleep(remaining.min(Duration::from_millis(2)));
            }
        };

        let mut dispatched_steps = 0usize;
        let mut observed_steps = 0usize;
        let mut verified_steps = 0usize;
        let mut first_visible_change_ns: Option<u64> = None;
        let mut cancelled = false;
        let mut cancel_latency_ms: Option<f64> = None;
        let mut final_post_uncertain = false;
        let mut blocked_reason: Option<String> = None;

        for (idx, step) in steps.iter().enumerate() {
            if !wait_until(deadline.map_or(next_deadline, |end| end.min(next_deadline)))
                || stopped()
            {
                let c0 = Instant::now();
                backend.release_all();
                cancelled = true;
                cancel_latency_ms = Some(c0.elapsed().as_secs_f64() * 1000.0);
                break;
            }
            let start_tick = Instant::now();
            if deadline.is_some_and(|end| start_tick >= end) {
                blocked_reason = Some("duration_limit_reached".into());
                break;
            }
            let sched_lag = Instant::now().saturating_duration_since(next_deadline);
            let tier = rate.current_tier();
            match backend.dispatch_paced_click(step, tier.hold_us()) {
                Ok(sr) => {
                    if sr.dispatched {
                        dispatched_steps += 1;
                    }
                    if !sr.dispatched || sr.dropped || sr.error.is_some() {
                        final_post_uncertain = sr.dispatched;
                        rate.record_tick(false, sr.dropped, sched_lag);
                        blocked_reason = Some(
                            sr.error
                                .filter(|r| !r.trim().is_empty())
                                .unwrap_or_else(|| {
                                    if sr.dropped {
                                        "event_dropped".into()
                                    } else {
                                        "dispatch_not_confirmed".into()
                                    }
                                }),
                        );
                        break;
                    }
                    if sr.observed_change {
                        observed_steps += 1;
                        verified_steps += 1;
                        if first_visible_change_ns.is_none() {
                            first_visible_change_ns = sr.visible_change_ns;
                        }
                    }
                    rate.record_tick(true, false, sched_lag);
                    on_progress(idx + 1, steps.len(), rate.current_tier());
                    next_deadline = start_tick + rate.current_tier().step_period();
                }
                Err(err) => {
                    rate.record_tick(false, false, sched_lag);
                    blocked_reason = Some(err);
                    break;
                }
            }
        }

        backend.release_all();
        let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
        let effective_cps = if elapsed_ms > 0.0 {
            (dispatched_steps as f64) * 1000.0 / elapsed_ms
        } else {
            0.0
        };
        let avg_step_ms = if dispatched_steps > 0 {
            elapsed_ms / dispatched_steps as f64
        } else {
            0.0
        };

        BatchExecutionReport {
            requested_tier,
            final_tier: rate.current_tier(),
            planned_steps: steps.len(),
            partial_downs: backend.partial_downs().saturating_sub(initial_partial),
            dispatched_steps,
            final_post_uncertain,
            observed_steps,
            verified_steps,
            elapsed_ms,
            effective_cps,
            avg_step_ms,
            first_visible_change_ns,
            step_downs: rate.step_downs,
            step_ups: rate.step_ups,
            dropped_events: rate.dropped_events,
            lag_events: rate.lag_events,
            cancelled,
            cancel_latency_ms,
            held_after: backend.held_count(),
            blocked_reason,
        }
    }
}
