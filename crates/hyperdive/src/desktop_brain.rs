mod navigation;
use crate::capture_broker::{CaptureBackend, CaptureBroker, SafeFrame, SafeFrameRequest};
use crate::coords::CoordSpaceTransform;
use crate::evidence::LoopRecorder;
use crate::input_controller::{InputBackend, InputController};
use crate::process_identity::{OwnerFence, ProcessIdentity};
use navigation::{Milestones, Navigation};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::time::Duration;
use studio_glacier::egress_client::sha256_hex;
use studio_glacier::kernel_store::KernelStore;
use studio_seams::{
    classify_desktop_risk, ActionId, ActionIntent, CapabilityGrant, DesktopActionRisk, DesktopMode,
    LeaseEpoch, ModelImgPx, MotionProfile, TaskId, VisualAtomicAction, VisualDecision,
    VisualTurnDisposition,
};

pub const DEFAULT_MAX_DURATION_MS: u64 = 0;

pub fn task_time_left(limit_ms: u64, elapsed_ms: u64) -> Duration {
    if limit_ms == 0 {
        Duration::MAX
    } else {
        Duration::from_millis(limit_ms.saturating_sub(elapsed_ms))
    }
}
pub const DEFAULT_MAX_WAIT_STREAK: u8 = 12;

fn default_max_duration_ms() -> u64 {
    DEFAULT_MAX_DURATION_MS
}

fn default_max_wait_streak() -> u8 {
    DEFAULT_MAX_WAIT_STREAK
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VisualLoopConfig {
    pub task_id: TaskId,
    pub root_task_id: TaskId,
    pub goal: String,
    pub mode: DesktopMode,
    /// Optional soft round limit; `0` means unlimited rounds.
    pub max_rounds: u32,
    #[serde(default = "default_max_duration_ms")]
    pub max_duration_ms: u64,
    pub max_stalled_rounds: u8,
    #[serde(default = "default_max_wait_streak")]
    pub max_wait_streak: u8,
    pub settle_ms: u64,
    pub max_turn_age_ms: u64,
    pub intent_ttl_ms: u64,
    pub cost_units_per_action: u64,
    pub content_top: f64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VisualLoopOutcome {
    pub completed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reviewed_result: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completion_summary: Option<String>,
    pub rounds_observed: u32,
    pub actions_dispatched: u32,
    pub actions_verified: u32,
    pub action_ids: Vec<String>,
    pub stop_reason: String,
}

#[derive(Debug, Clone)]
pub struct VisionTurnInput<'a> {
    pub goal: &'a str,
    pub progress: &'a str,
    pub round: u32,
    pub frame: &'a SafeFrame,
}

pub trait VisionPlanner: Send {
    fn thread_turn(&self) -> Option<usize> {
        None
    }
    fn bind_front_app(&mut self, _owner: &ProcessIdentity) -> Result<(), String> {
        Ok(())
    }
    fn plan_one_input(&mut self, _one: bool) {}
    fn note_latency(&mut self, _age_ms: u64, _limit_ms: u64) {}
    fn note_effect(&mut self, _changed: bool) {}
    fn changed_click(&mut self, _point: Option<(i32, i32)>) {}
    fn begin_click_recheck(&mut self) -> Result<bool, String> {
        Ok(false)
    }
    fn used_click_detail(&self) -> bool {
        false
    }
    fn settle_floor(&self) -> u64 {
        0
    }
    fn review_goal(
        &mut self,
        _goal: &str,
        _before: &SafeFrame,
        _after: &SafeFrame,
    ) -> Result<Option<String>, String> {
        Ok(None)
    }

    fn decide(&mut self, input: &VisionTurnInput<'_>) -> Result<VisualDecision, String>;
}

const PAUSE_SLICE_MS: u64 = 50;
const MAX_PAUSE_MS: u64 = 5_000;
const SETTLE_LOOKS: u32 = 4;
const MAX_PROGRESS_BYTES: usize = 2048;

pub struct LoopIo<'a, F: FnMut() -> u64> {
    pub recorder: &'a mut dyn LoopRecorder,
    pub now_ms: F,
}

impl<F: FnMut() -> u64> std::fmt::Debug for LoopIo<'_, F> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LoopIo").finish_non_exhaustive()
    }
}

fn picture_hash(frame: &SafeFrame) -> String {
    sha256_hex(frame.jpeg_base64.as_deref().unwrap_or("").as_bytes())
}

// Slow inference is a proposal, never a dispatch right. An expired observation
// cannot be used. Only the very next independent capture may have an identical
// visual input. Reuse no progress, proof or permissions, and only a single click.
struct StaticClick {
    source: SafeFrame,
    owner: ProcessIdentity,
    at: std::time::Instant,
    at_ms: u64,
    round: u32,
    x: i32,
    y: i32,
}

impl StaticClick {
    fn same_input(&self, frame: &SafeFrame, owner: &ProcessIdentity, now: u64) -> bool {
        let source = &self.source;
        self.owner == *owner
            && now.saturating_sub(self.at_ms) <= 15_000
            && self.at.elapsed() <= Duration::from_secs(15)
            && same_new_picture(source, frame)
    }
}

fn same_new_picture(source: &SafeFrame, frame: &SafeFrame) -> bool {
    frame.capture_attempted
        && source.capture_attempted
        && frame.frame_ts.is_finite()
        && source.frame_ts.is_finite()
        && frame.frame_ts > source.frame_ts
        && frame.image_width == source.image_width
        && frame.image_height == source.image_height
        && frame.window_bounds.is_some()
        && frame.window_bounds == source.window_bounds
        && frame.backing_scale == source.backing_scale
        && source.mask_state == studio_seams::SecureMaskState::VerifiedClear
        && frame.mask_state == source.mask_state
        && source.masked_count == 0
        && frame.masked_count == 0
        && frame.jpeg_base64.as_ref().is_some_and(|s| !s.is_empty())
        && frame.jpeg_base64 == source.jpeg_base64
}

// Timing informs the next plan in a visual Codex session, never its authority.
// Do not mix waits, goal reviews, locally confirmed frames or other tasks into this sample.
#[derive(Default)]
struct VisualPace {
    actions_ms: std::collections::VecDeque<u64>,
    unsent: Option<String>,
}

impl VisualPace {
    fn record(&mut self, age: u64) {
        if self.actions_ms.len() == 5 {
            self.actions_ms.pop_front();
        }
        self.actions_ms.push_back(age);
    }

    fn single_step(repeated: bool, unsent: bool, forecast_ms: Option<u64>, limit: u64) -> bool {
        repeated || unsent || forecast_ms.is_some_and(|ms| ms.saturating_add(1000) >= limit)
    }
    fn advise(&mut self, context: &mut String, limit: u64) -> Option<u64> {
        if let Some(idea) = self.unsent.take() {
            append_progress_note(
                context,
                &format!(" [上批零派发。仅供重看目标的旧意图：{idea}]"),
            );
        }
        if self.actions_ms.len() < 3 {
            return None;
        }
        let mut times = self.actions_ms.iter().copied().collect::<Vec<_>>();
        times.sort_unstable();
        let typical = times[(times.len() - 1) / 2].midpoint(times[times.len() / 2]);
        let size = if typical.saturating_add(1000) >= limit {
            "优先一步"
        } else {
            "稳定目标可连做两步"
        };
        append_progress_note(
            context,
            &format!(" [近期动作决策约{typical}ms，{limit}ms失效，{size}]"),
        );
        Some(typical)
    }
}

// Diagnostics only. Never store an unexecuted key or typed text.
fn pending_click(action: Option<&VisualAtomicAction>) -> Option<[i64; 2]> {
    match action {
        Some(VisualAtomicAction::Click { x, y }) if crate::macos_driver::private_web_pid() > 0 => {
            Some([i64::from(*x), i64::from(*y)])
        }
        _ => None,
    }
}

fn report_partial_batch(progress: &mut String, sent: usize, planned: usize) {
    append_progress_note(
        progress,
        &format!(" [画面过期，仅派发前{sent}/{planned}步，其余未执行，效果待复核]"),
    );
}

fn append_progress_note(progress: &mut String, note: &str) {
    if !progress.ends_with(note) {
        progress.push_str(note);
    }
    if progress.len() > MAX_PROGRESS_BYTES {
        let mut cut = progress.len() - MAX_PROGRESS_BYTES;
        while cut < progress.len() && !progress.is_char_boundary(cut) {
            cut += 1;
        }
        progress.drain(..cut);
    }
}

fn pause<I: InputBackend>(input: &InputController<I>, total_ms: u64) -> Result<(), String> {
    let mut left = total_ms.min(MAX_PAUSE_MS);
    while left > 0 {
        if input.is_emergency_stopped() {
            return Err("aborted:emergency_stop_active".to_string());
        }
        let step = left.min(PAUSE_SLICE_MS);
        std::thread::sleep(Duration::from_millis(step));
        left -= step;
    }
    Ok(())
}

/// Blocks unapproved mid-loop escalation into high-risk system or credential apps.
pub fn check_mid_loop_open_app_risk(app_name: &str, authorized_bundle: &str) -> Result<(), String> {
    let trimmed = app_name.trim();
    if trimmed.eq_ignore_ascii_case(authorized_bundle) {
        return Ok(());
    }
    if let (DesktopActionRisk::HighRisk, reason) = classify_desktop_risk(trimmed, trimmed) {
        return Err(format!(
            "refused_high_risk_action:{}",
            reason.unwrap_or("high_risk_open_app")
        ));
    }
    let lower = trimmed.to_ascii_lowercase();
    const HIGH_RISK_LOCALIZED_APPS: &[(&str, &str)] = &[
        ("终端", "high_risk_system_app:terminal"),
        ("terminal", "high_risk_system_app:terminal"),
        ("iterm", "high_risk_system_app:iterm"),
        ("warp", "high_risk_system_app:warp"),
        ("系统设置", "high_risk_system_app:system_settings"),
        ("系统偏好设置", "high_risk_system_app:system_settings"),
        ("system settings", "high_risk_system_app:system_settings"),
        ("system preferences", "high_risk_system_app:system_settings"),
        ("钥匙串", "high_risk_system_app:keychain"),
        ("keychain", "high_risk_system_app:keychain"),
        ("磁盘工具", "high_risk_system_app:disk_utility"),
        ("disk utility", "high_risk_system_app:disk_utility"),
        ("1password", "high_risk_system_app:password_manager"),
        ("bitwarden", "high_risk_system_app:password_manager"),
    ];
    for (needle, reason) in HIGH_RISK_LOCALIZED_APPS {
        if lower.contains(needle) {
            return Err(format!("refused_high_risk_action:{reason}"));
        }
    }
    #[cfg(target_os = "macos")]
    if let Ok(resolved) = crate::macos_driver::find_app_by_name(trimmed) {
        if !resolved.bundle_id.is_empty()
            && !resolved.bundle_id.eq_ignore_ascii_case(authorized_bundle)
        {
            if let (DesktopActionRisk::HighRisk, reason) =
                classify_desktop_risk(&resolved.bundle_id, trimmed)
            {
                return Err(format!(
                    "refused_high_risk_action:{}",
                    reason.unwrap_or("high_risk_open_app")
                ));
            }
        }
    }
    Ok(())
}

// RATIONALE: sample the action area only. A busy spinner elsewhere is not an effect.
fn result_region(
    frame: &SafeFrame,
    action: &VisualAtomicAction,
    content_top: f64,
) -> Option<studio_seams::CapturePxRect> {
    use VisualAtomicAction::*;
    let bounds = frame.window_bounds?;
    let (x, y) = match action {
        Click { x, y } | DoubleClick { x, y } | RightClick { x, y } | Scroll { x, y, .. } => {
            (*x, *y)
        }
        Drag { to_x, to_y, .. } => (*to_x, *to_y),
        Key { .. } | Hotkey { .. } | TypeText { .. } | OpenApp { .. } => return None,
    };
    let scale = frame.backing_scale;
    let width = (bounds.width * scale) as u32;
    let height = (bounds.height * scale) as u32;
    let half = 24u32;
    if width < half * 2 || height < half * 2 || frame.image_width == 0 || frame.image_height == 0 {
        return None;
    }
    let cx = width.saturating_mul(x.max(0) as u32) / frame.image_width;
    let cy = height.saturating_mul(y.max(0) as u32) / frame.image_height;
    Some(studio_seams::CapturePxRect {
        x: cx.saturating_sub(half).min(width - half * 2),
        y: cy
            .saturating_sub(half)
            .min(height - half * 2)
            .saturating_add((content_top * scale).ceil() as u32),
        width: half * 2,
        height: half * 2,
    })
}

#[derive(Default)]
struct PrivacyWait {
    since: Option<u64>,
    retries: u32,
}

impl PrivacyWait {
    // SAFETY: Retry only an interrupted scan. Never retain an image, a mask or an input.
    fn check<T, I: InputBackend>(
        &mut self,
        result: Result<T, String>,
        phase: &str,
        input: &InputController<I>,
        recorder: &mut dyn LoopRecorder,
        now: &mut impl FnMut() -> u64,
    ) -> Result<Option<T>, String> {
        if input.is_emergency_stopped() {
            return Err("aborted:emergency_stop_active".into());
        }
        match result {
            Err(err) => {
                let reason = match err.strip_prefix("refused:secure_mask_unverifiable:") {
                    Some(reason @ ("ax_timeout" | "ax_tree_changed")) => reason,
                    _ => return Err(err),
                };
                let at = now();
                self.since.get_or_insert(at);
                let delay = 300u64 << self.retries.min(4);
                self.retries = self.retries.saturating_add(1);
                recorder.event(
                    "privacy_wait",
                    json!({"phase":phase, "reason":reason, "retry":self.retries, "delay_ms":delay}),
                    at,
                )?;
                pause(input, delay)?;
                Ok(None)
            }
            Ok(value) => {
                if let Some(start) = self.since.take() {
                    let at = now();
                    recorder.event(
                        "privacy_resumed",
                        json!({"phase":phase, "retries":self.retries, "elapsed_ms":at.saturating_sub(start)}),
                        at,
                    )?;
                    self.retries = 0;
                }
                Ok(Some(value))
            }
        }
    }
}

fn local_digest<C: CaptureBackend>(
    broker: &CaptureBroker<C>,
    owner: &OwnerFence,
    rect: studio_seams::CapturePxRect,
    stop: bool,
) -> Result<Option<String>, String> {
    let same = || {
        broker.front_window().is_some_and(|w| {
            w.window_id == owner.expected.window_id
                && w.pid == owner.expected.pid
                && w.start_time_us == owner.expected.start_time_us
        })
    };
    if stop || !same() {
        return Ok(None);
    }
    let sample = match broker.crop_roi(stop, rect, 4) {
        Ok(sample) => sample,
        Err(err) if err.starts_with("refused:") || err.starts_with("frame_discarded:mask_") => {
            return Err(err)
        }
        Err(_) => return Ok(None),
    };
    Ok((!sample.png_bytes.is_empty() && same()).then(|| sha256_hex(&sample.png_bytes)))
}

pub fn run_visual_autonomy_loop<C, I, P, F>(
    cfg: &VisualLoopConfig,
    fence: &OwnerFence,
    broker: &CaptureBroker<C>,
    input: &InputController<I>,
    store: &mut KernelStore,
    planner: &mut P,
    io: LoopIo<'_, F>,
) -> Result<VisualLoopOutcome, String>
where
    C: CaptureBackend,
    I: InputBackend,
    P: VisionPlanner,
    F: FnMut() -> u64,
{
    run_scoped_visual_loop(cfg, fence, broker, input, store, (planner, None), io)
}

pub type AppSwitch<'a> =
    dyn FnMut(&OwnerFence, &str) -> Result<(ProcessIdentity, &'static str), String> + 'a;

pub fn run_scoped_visual_loop<
    C: CaptureBackend,
    I: InputBackend,
    P: VisionPlanner,
    F: FnMut() -> u64,
>(
    cfg: &VisualLoopConfig,
    fence: &OwnerFence,
    broker: &CaptureBroker<C>,
    input: &InputController<I>,
    store: &mut KernelStore,
    session: (&mut P, Option<&mut AppSwitch<'_>>),
    io: LoopIo<'_, F>,
) -> Result<VisualLoopOutcome, String> {
    let (planner, mut switch) = session;
    let LoopIo {
        recorder,
        mut now_ms,
    } = io;
    if cfg.goal.trim().is_empty() || cfg.goal.len() > 1200 {
        return Err("invalid_goal".to_string());
    }
    if matches!(cfg.mode, DesktopMode::Observe | DesktopMode::AssistPublicAx) {
        return Err("visual_loop_requires_drive_mode".to_string());
    }

    let started_ms = now_ms();
    let remaining = |at: u64| task_time_left(cfg.max_duration_ms, at.saturating_sub(started_ms));
    let round_cap = if cfg.max_rounds == 0 {
        u32::MAX
    } else {
        cfg.max_rounds
    };
    let max_stalled = cfg.max_stalled_rounds.max(1);
    let max_wait_streak = if cfg.max_wait_streak == 0 {
        DEFAULT_MAX_WAIT_STREAK
    } else {
        cfg.max_wait_streak
    };

    let mut active_fence = fence.clone();
    let mut rounds_observed = 0u32;
    let mut actions_dispatched = 0u32;
    let mut actions_verified = 0u32;
    let mut action_ids = Vec::new();
    let mut progress = String::new();
    let mut premature_completion = false;
    let opening_only =
        switch.is_some() && crate::desktop_entry::only_open(&cfg.goal, &fence.expected.bundle_id);
    let keep_window = switch.is_some() && crate::desktop_entry::bound_creation(&cfg.goal);
    let mut last_action_fingerprint = String::new();
    let mut stalled_repeats = 0u8;
    let mut wait_streak = 0u8;
    let mut observed: Vec<(ActionId, String, u32, u64)> = Vec::new();
    let mut confirmed_frame: Option<(SafeFrame, u32, u64)> = None;
    let mut source_picture = None;
    let mut checkpoints = Milestones::default();
    let mut navigation = Navigation::default();
    // Time, not a frame count, controls expiry. A missing reference must never authorize input.
    let mut references = std::collections::VecDeque::new();
    let mut last_region = None;
    let mut proposal: Option<StaticClick> = None;
    let adaptive_timing = (switch.is_some() || crate::macos_driver::private_web_pid() > 0)
        && planner.thread_turn().is_some();
    let mut pace = VisualPace::default();
    let mut previous_change: Option<(i32, i32)> = None;
    let mut obstructed_rounds = 0u8;
    let mut privacy = PrivacyWait::default();

    let frame_req = SafeFrameRequest {
        include_image: true,
        include_ocr: false,
        max_dim: 1280,
        quality: 0.75,
        fast_ocr: true,
        target_fps: 4,
        content_top: cfg.content_top,
    };

    'observe: while rounds_observed < round_cap {
        let round = rounds_observed + 1;
        if input.is_emergency_stopped() {
            let _ = broker.stop_capture();
            return Err("aborted:emergency_stop_active".to_string());
        }
        if remaining(now_ms()).is_zero() {
            let _ = broker.stop_capture();
            return Err("aborted:task_deadline_reached".to_string());
        }

        if input.needs_reobserve(&active_fence) || input.focus_pending(&active_fence)? {
            recorder.event("user_yield", json!({"round":round}), now_ms())?;
            let elapsed = now_ms().saturating_sub(started_ms);
            input.wait_for_visual_return(
                &mut active_fence,
                task_time_left(cfg.max_duration_ms, elapsed),
                cfg.content_top,
                cfg.mode,
                |kind, data| recorder.event(kind, data, now_ms()),
            )?;
            // No action or completion may be inferred from what happened under manual control.
            observed.clear();
            source_picture = None;
            checkpoints = Milestones::default();
            navigation = Navigation::default();
            references.clear();
            proposal = None;
            pace.unsent = None;
            planner.changed_click(None);
            previous_change = None;
            last_region = None;
            last_action_fingerprint.clear();
            confirmed_frame = None;
            stalled_repeats = 0;
            wait_streak = 0;
            append_progress_note(
                &mut progress,
                " [用户刚查看过窗口。重看画面，丢弃上批未执行动作，不重复已生效操作。]",
            );
            recorder.event(
                "user_return",
                json!({"round":round,"window_id":active_fence.expected.window_id}),
                now_ms(),
            )?;
        }
        let observed_at = std::time::Instant::now();
        let sample = broker.observe_owned(input.is_emergency_stopped(), &frame_req, &active_fence);
        if input.needs_reobserve(&active_fence) || input.focus_pending(&active_fence)? {
            continue 'observe;
        }
        let Some(frame) = privacy.check(sample, "observe", input, recorder, &mut now_ms)? else {
            proposal = None;
            continue 'observe;
        };
        references.push_back((round, observed_at, active_fence.expected.clone()));
        while references.front().is_some_and(|(_, at, _)| {
            at.elapsed() > Duration::from_millis(cfg.max_turn_age_ms.max(5000))
        }) {
            references.pop_front();
        }
        rounds_observed = round;
        let seen_at = now_ms();
        recorder.frame("observe", &frame, seen_at)?;
        if remaining(seen_at).is_zero() {
            let _ = broker.stop_capture();
            return Err("aborted:task_deadline_reached".to_string());
        }

        // The entry itself can prove an exact activation request only. No internal action is invented.
        if keep_window
            && crate::process_identity::verify_same_window(&fence.expected, &active_fence.expected)
                .is_err()
        {
            return Err("desktop_resume_target_changed".into());
        }
        if opening_only {
            let owner = broker.front_window().ok_or("desktop_target_not_front")?;
            let (epoch, seq) = input.epoch_and_human_seq();
            if input.is_emergency_stopped()
                || input.needs_reobserve(&active_fence)
                || input.focus_pending(&active_fence)?
                || owner.bundle_id != fence.expected.bundle_id
                || fence.verify(&owner, epoch, seq).is_err()
                || frame.image_width == 0
                || frame.image_height == 0
                || frame.jpeg_base64.as_deref().is_none_or(str::is_empty)
            {
                return Err("desktop_target_not_front".into());
            }
            recorder.event(
                "entry_verified",
                json!({"owner":crate::desktop_entry::WindowBinding::from_owner(&owner),
                "captured_us":(frame.frame_ts*1e6).round() as i64}),
                now_ms(),
            )?;
            return Ok(VisualLoopOutcome {
                completed: true,
                reviewed_result: None,
                completion_summary: None,
                rounds_observed,
                actions_dispatched,
                actions_verified,
                action_ids,
                stop_reason: "foreground_verified".into(),
            });
        }
        let mut on_screen = picture_hash(&frame);
        let mut context = progress.clone();
        if switch.is_some() && actions_dispatched == 0 {
            append_progress_note(
                &mut context,
                if premature_completion {
                    " [上次完成判断缺少操作证据，已驳回。先用新画面重新核实。没有执行任何应用内操作。不要把原有内容当成新建结果。只做用户要求的下一步，无法安全执行则 blocked。]"
                } else {
                    " [已经到达目标窗口，尚未进行应用内操作。打开应用只完成了准备。需新建、修改或查找时，用当前画面选择第一步，不得把原有内容当成本次结果。]"
                },
            );
        }
        if keep_window {
            append_progress_note(&mut context," [本次新建只在已经确认的当前应用窗口中完成，不切换应用，不为未指定内容编造正文。请通过界面实际执行新建，后续看图核实。]");
        }
        if let Some(notes) = checkpoints.context() {
            append_progress_note(&mut context, &notes);
        }
        let feedback = navigation.feedback(&on_screen);
        if let Some(ref feedback) = feedback {
            append_progress_note(&mut context, feedback);
        }
        let relook = pace.unsent.is_some();
        let forecast_ms = pace.advise(&mut context, cfg.max_turn_age_ms);
        let one_input = switch.is_some()
            && VisualPace::single_step(
                feedback.is_some(),
                relook,
                forecast_ms,
                cfg.max_turn_age_ms,
            );
        planner.plan_one_input(one_input);
        let turn_in = VisionTurnInput {
            goal: &cfg.goal,
            progress: &context,
            round,
            frame: &frame,
        };
        if input.needs_reobserve(&active_fence) || input.focus_pending(&active_fence)? {
            continue 'observe;
        }
        let mut planner_ms = None;
        let planned = if let Some(click) = proposal.take().filter(|candidate| {
            candidate.round.checked_add(1) == Some(round)
                && candidate.same_input(&frame, &active_fence.expected, seen_at)
        }) {
            recorder.event("same_visual_input",json!({"proposal_round":click.round,"round":round,"fresh_capture":frame.frame_ts,"old_capture":click.source.frame_ts,"image":on_screen,"point":[click.x,click.y]}),seen_at)?;
            Ok(VisualDecision {
                status: VisualTurnDisposition::Act,
                actions: vec![VisualAtomicAction::Click {
                    x: click.x,
                    y: click.y,
                }],
                observation: "新采集的同一窗口画面与上一轮逐字节一致".into(),
                progress: "依据新采集的相同画面执行本次点击，下一轮重新核对效果。".into(),
                milestone: String::new(),
                pause_ms: 100,
            })
        } else {
            planner.bind_front_app(&active_fence.expected)?;
            let launched = std::time::Instant::now();
            let response = planner.decide(&turn_in);
            planner_ms = Some(launched.elapsed().as_millis() as u64);
            response
        };
        // A refused tool event must not be consumed as an ordinary lost-focus turn.
        let decision = planned?;
        if keep_window
            && decision.actions.iter().any(|a| match a {
                VisualAtomicAction::OpenApp { .. } => true,
                // The only system-modified shortcut needed to create an empty item in place.
                VisualAtomicAction::Hotkey { key, modifiers } => {
                    !(key.eq_ignore_ascii_case("n")
                        && modifiers.len() == 1
                        && matches!(
                            modifiers[0].to_ascii_lowercase().as_str(),
                            "cmd" | "command" | "meta"
                        ))
                }
                _ => false,
            })
        {
            return Err("desktop_resume_target_changed".into());
        }
        if input.needs_reobserve(&active_fence) || input.focus_pending(&active_fence)? {
            recorder.event(
                "plan_discarded",
                json!({"round":round,"reason":"user_input","planner_ms":planner_ms,"thread_turn":planner_ms.and_then(|_|planner.thread_turn())}),
                now_ms(),
            )?;
            continue 'observe;
        }
        decision
            .validate(frame.image_width, frame.image_height)
            .map_err(str::to_string)?;

        if crate::macos_driver::private_web_pid() != 0 {
            for action in &decision.actions {
                match action {
                    VisualAtomicAction::OpenApp { .. } => {
                        return Err("pure_vision_no_app_activation".into())
                    }
                    VisualAtomicAction::Hotkey { modifiers, .. }
                        if modifiers.iter().any(|k| {
                            matches!(
                                k.to_ascii_lowercase().as_str(),
                                "cmd" | "command" | "meta" | "control" | "ctrl"
                            )
                        }) =>
                    {
                        return Err("pure_vision_no_system_shortcut".into())
                    }
                    _ => {}
                }
            }
        }
        // A fresh interpretation is cheaper than toggling a changed control back and forth.
        // Only the immediately following coordinate is considered, once per changed click.
        if let (Some((px, py)), Some(VisualAtomicAction::Click { x, y })) =
            (previous_change.take(), decision.actions.first())
        {
            if planner.used_click_detail()
                && px.abs_diff(*x) <= 3
                && py.abs_diff(*y) <= 3
                && planner.begin_click_recheck()?
            {
                recorder.event(
                    "click_reconsidered",
                    json!({"round":round,"planner_ms":planner_ms}),
                    now_ms(),
                )?;
                planner.changed_click(Some((px, py)));
                append_progress_note(
                    &mut progress,
                    " [刚才点击后局部已改变，重复点击尚未发出。请独立辨认新图的状态，避免撤销。]",
                );
                continue 'observe;
            }
        }
        let decided_at = now_ms();
        let answer_ms = decided_at
            .saturating_sub(seen_at)
            .max(observed_at.elapsed().as_millis() as u64);
        if adaptive_timing && planner_ms.is_some() && !decision.actions.is_empty() {
            pace.record(answer_ms);
        }
        // A wait includes time spent looking at the snapshot. A pause following an input
        // still starts after that input. Never reduce the physical settle/recheck delay.
        let wait_ms = if adaptive_timing && decision.status == VisualTurnDisposition::Wait {
            decision
                .pause_ms
                .saturating_sub(answer_ms)
                .min(MAX_PAUSE_MS)
        } else {
            decision.pause_ms
        };
        recorder.event(
            "decision",
            json!({
                "round": round,
                "status": decision.status,
                "observation": decision.observation,
                "progress": decision.progress,
                "milestone": decision.milestone,
                "planned_actions": decision.actions.len(),
                "answer_ms": answer_ms,
                "max_turn_age_ms": cfg.max_turn_age_ms,
                "planner_ms": planner_ms,
                "forecast_ms": forecast_ms,
                "one_input": one_input,
                "click_detail": planner.used_click_detail(),
                "relook": relook && planner_ms.is_some(),
                "pause_ms": decision.pause_ms,
                "wait_remaining_ms": (decision.status == VisualTurnDisposition::Wait).then_some(wait_ms),
                "thread_turn": planner_ms.and_then(|_| planner.thread_turn()),
            }),
            decided_at,
        )?;

        if remaining(decided_at).is_zero() {
            return Err("aborted:task_deadline_reached".into());
        }
        planner.note_latency(answer_ms, cfg.max_turn_age_ms);
        let mut confirmed_change = false;
        // A partial milestone is evidence of a step only. Unmarked milestones
        // retain the full review path, including for older model responses.
        let milestone = decision.milestone.trim();
        let partial = milestone.strip_prefix("step|");
        let evidence = partial.unwrap_or(milestone).trim();
        let has_visual_proof = !evidence.is_empty() && !decision.observation.trim().is_empty();
        if switch.is_some()
            && decision.status == VisualTurnDisposition::Done
            && actions_dispatched == 0
            && !premature_completion
            && round < round_cap
        {
            premature_completion = true;
            recorder.event(
                "completion_replan",
                json!({"round":round,"cause":"no_application_action"}),
                decided_at,
            )?;
            proposal = None;
            progress.clear();
            continue 'observe;
        }
        if partial.is_some() && decision.status == VisualTurnDisposition::Done {
            return Err("refused_done:partial_milestone".into());
        }
        // No old decision can authorize input. A read-only result may be bound to
        // a fresh identical observation while its own operation is still recent.
        let late_result =
            decision.status == VisualTurnDisposition::Done && answer_ms > cfg.max_turn_age_ms;
        // One more read of a verified result may supply the final comparison.
        // Its observation cannot renew the age or the identity of the underlying input.
        let carried = |at| {
            confirmed_frame
                .as_ref()
                .is_some_and(|(last, from, checked)| {
                    same_new_picture(last, &frame)
                        && crate::evidence::recent_effect(
                            (*from).into(),
                            *checked,
                            round.into(),
                            at,
                        )
                })
        };
        let mut proof_at = decided_at;
        if late_result {
            if !has_visual_proof
                || !decision.actions.is_empty()
                || (!carried(decided_at)
                    && !observed.iter().any(|(_, before, from, at)| {
                        before != &on_screen
                            && crate::evidence::recent_effect(
                                (*from).into(),
                                *at,
                                round.into(),
                                decided_at,
                            )
                    }))
            {
                return Err("refused_done:no_verified_operation_evidence".into());
            }
            let sample =
                broker.observe_owned(input.is_emergency_stopped(), &frame_req, &active_fence);
            if input.needs_reobserve(&active_fence) || input.focus_pending(&active_fence)? {
                continue 'observe;
            }
            let Some(fresh) =
                privacy.check(sample, "completion_check", input, recorder, &mut now_ms)?
            else {
                // Never turn a delayed decision into success across an observation gap.
                continue 'observe;
            };
            if input.is_emergency_stopped() {
                return Err("aborted:emergency_stop_active".into());
            }
            if input.needs_reobserve(&active_fence) || input.focus_pending(&active_fence)? {
                continue 'observe;
            }
            proof_at = now_ms();
            if remaining(proof_at).is_zero() {
                return Err("aborted:task_deadline_reached".into());
            }
            recorder.frame("completion_check", &fresh, proof_at)?;
            if !same_new_picture(&frame, &fresh) {
                return Err("refused_done:result_changed".into());
            }
        }
        let same_verified_result = carried(proof_at);
        if (answer_ms <= cfg.max_turn_age_ms || late_result)
            && has_visual_proof
            && decision.status != VisualTurnDisposition::Blocked
        {
            for (id, before, from_round, checked_at) in observed.drain(..) {
                if before == on_screen
                    || !crate::evidence::recent_effect(
                        u64::from(from_round),
                        checked_at,
                        u64::from(round),
                        proof_at,
                    )
                {
                    continue;
                }
                store
                    .mark_verified(&id, proof_at)
                    .map_err(|e| e.to_string())?;
                recorder.event(
                    "effective",
                    json!({"step":id.as_str(),"proof":evidence,"round":round}),
                    proof_at,
                )?;
                actions_verified += 1;
                if decision.status == VisualTurnDisposition::Wait {
                    match confirmed_frame.as_mut() {
                        Some((_, from, at)) => {
                            *from = from_round;
                            *at = checked_at;
                        }
                        None => confirmed_frame = Some((frame.clone(), from_round, checked_at)),
                    }
                }
                confirmed_change = true;
            }
        }
        let mut verdict = None;
        if confirmed_change {
            checkpoints.remember(evidence);
            if partial.is_none()
                && (keep_window
                    || matches!(
                        decision.status,
                        VisualTurnDisposition::Act | VisualTurnDisposition::Wait
                    ))
            {
                if let Some(before) = source_picture.take() {
                    let review = planner.review_goal(&cfg.goal, &before, &frame)?;
                    let reviewed_at = now_ms();
                    if remaining(reviewed_at).is_zero() {
                        return Err("aborted:task_deadline_reached".into());
                    }
                    if input.is_emergency_stopped() {
                        return Err("aborted:emergency_stop_active".into());
                    }
                    if input.needs_reobserve(&active_fence) || input.focus_pending(&active_fence)? {
                        continue 'observe;
                    }
                    if let Some(proof) = review.filter(|p| !p.trim().is_empty() && p.len() <= 1024)
                    {
                        recorder.event(
                            "goal_review",
                            json!({"round":round,"before_us":(before.frame_ts*1e6).round() as i64,
                            "after_us":(frame.frame_ts*1e6).round() as i64,"proof":proof}),
                            reviewed_at,
                        )?;
                        verdict = Some(proof);
                    }
                }
            }
        }
        match if verdict.is_some() {
            VisualTurnDisposition::Done
        } else {
            decision.status
        } {
            VisualTurnDisposition::Done => {
                if input.is_emergency_stopped() {
                    return Err("aborted:emergency_stop_active".into());
                }
                if input.needs_reobserve(&active_fence) || input.focus_pending(&active_fence)? {
                    continue 'observe;
                }
                if !has_visual_proof || !(confirmed_change || same_verified_result) {
                    return Err("refused_done:no_verified_operation_evidence".to_string());
                }
                // A newly selected existing item can look like a new, empty one. A
                // later identical frame cannot override a missing or negative review.
                if keep_window && verdict.is_none() {
                    return Err("refused_done:creation_not_verified".into());
                }
                recorder.event(
                    "completed",
                    json!({"round":round,"proof":verdict.as_deref().unwrap_or(&decision.observation),"milestone":evidence,"reviewed":verdict.is_some(),"rechecked":late_result,"same_verified_result":same_verified_result}),
                    now_ms(),
                )?;
                return Ok(VisualLoopOutcome {
                    completed: true,
                    completion_summary: verdict.is_none().then(|| evidence.to_owned()),
                    reviewed_result: verdict,
                    rounds_observed,
                    actions_dispatched,
                    actions_verified,
                    action_ids,
                    stop_reason: "done_with_observation".to_string(),
                });
            }
            VisualTurnDisposition::Blocked => {
                return Err(format!("visual_planner_blocked:{}", decision.observation));
            }
            VisualTurnDisposition::Wait => {
                progress = decision.progress;
                if answer_ms > cfg.max_turn_age_ms {
                    recorder.event(
                        "expired",
                        json!({
                            "round": round,
                            "age_ms": answer_ms,
                            "max_turn_age_ms": cfg.max_turn_age_ms,
                        }),
                        decided_at,
                    )?;
                    append_progress_note(&mut progress, " [本批未执行，画面已过期]");
                    continue;
                }
                wait_streak = wait_streak.saturating_add(1);
                if wait_streak > max_wait_streak {
                    return Err("aborted:wait_streak_exceeded".to_string());
                }
                if let Some(rect) = last_region {
                    // A local repaint can wake a wait early. Animation elsewhere cannot.
                    let before =
                        local_digest(broker, &active_fence, rect, input.is_emergency_stopped());
                    let mut remain = wait_ms;
                    while remain > 0 {
                        let step = remain.min(300);
                        pause(input, step)?;
                        remain -= step;
                        if remain > 0
                            && local_digest(
                                broker,
                                &active_fence,
                                rect,
                                input.is_emergency_stopped(),
                            ) != before
                        {
                            break;
                        }
                    }
                } else {
                    pause(input, wait_ms)?;
                }
                continue;
            }
            VisualTurnDisposition::Act => {}
        }

        // Stale turn recovery: log `expired`, note it in `progress`, and re-observe cleanly instead of killing the task.
        if answer_ms > cfg.max_turn_age_ms {
            // No reuse for keyboard, drag, batch, native apps, or a missing reference.
            if let [VisualAtomicAction::Click { x, y }] = decision.actions.as_slice() {
                if crate::macos_driver::private_web_pid() != 0
                    && answer_ms <= 15_000
                    && references.back().is_some_and(|(n, at, owner)| {
                        *n == round && *owner == active_fence.expected && *at == observed_at
                    })
                {
                    proposal = Some(StaticClick {
                        source: frame,
                        owner: active_fence.expected.clone(),
                        at: observed_at,
                        at_ms: seen_at,
                        round,
                        x: *x,
                        y: *y,
                    });
                }
            }
            if adaptive_timing {
                // The previous plan is not an observation of progress. Keep it separate
                // for one fresh frame. Do not pass the previous input object.
                pace.unsent = Some(decision.progress.chars().take(60).collect());
            } else {
                progress = decision.progress;
                append_progress_note(&mut progress, " [本批未执行，画面已过期]");
            }
            recorder.event(
                "expired",
                json!({
                    "round": round,
                    "age_ms": answer_ms,
                    "max_turn_age_ms": cfg.max_turn_age_ms,
                    "pending_click": pending_click(decision.actions.first()),
                }),
                decided_at,
            )?;
            continue;
        }

        wait_streak = 0;
        let serialized_actions =
            serde_json::to_string(&decision.actions).map_err(|e| e.to_string())?;
        let action_fingerprint = format!("{on_screen}:{serialized_actions}");
        // Retain the exact-repeat ceiling independently of the per-input return detector.
        stalled_repeats = if action_fingerprint == last_action_fingerprint {
            stalled_repeats.saturating_add(1)
        } else {
            0
        };
        if stalled_repeats >= max_stalled {
            return Err("aborted:no_progress_screen_unchanged".to_string());
        }
        last_action_fingerprint = action_fingerprint;
        if let Some(count) = navigation.reject_repeat(&on_screen, &decision.actions[0], false) {
            recorder.event(
                "navigation_replan",
                json!({"round":round,"withheld":decision.actions.len(),"attempt":count}),
                decided_at,
            )?;
            if count >= max_stalled {
                return Err("aborted:no_progress_screen_unchanged".into());
            }
            continue 'observe;
        }

        let bounds = frame
            .window_bounds
            .ok_or_else(|| "aborted:window_bounds_unavailable".to_string())?;
        let coords = CoordSpaceTransform::new(
            bounds,
            frame.backing_scale,
            None,
            f64::from(frame.image_width),
            f64::from(frame.image_height),
        )
        .map_err(str::to_string)?;

        let batch_start = actions_dispatched;
        let prior = if adaptive_timing {
            Some(std::mem::take(&mut progress))
        } else {
            None
        };
        progress = decision.progress;

        observed.clear();
        source_picture = Some(frame.clone());
        confirmed_frame = None;
        for (idx, action) in decision.actions.iter().enumerate() {
            if input.needs_reobserve(&active_fence) || input.focus_pending(&active_fence)? {
                continue 'observe;
            }
            if idx > 0 && navigation.reject_repeat(&on_screen, action, true).is_some() {
                recorder.event(
                    "navigation_replan",
                    json!({"round":round,"sent":idx,"withheld":decision.actions.len()-idx}),
                    now_ms(),
                )?;
                append_progress_note(
                    &mut progress,
                    &format!(" [已派发前{idx}步，画面重复，余下动作未执行。]"),
                );
                continue 'observe;
            }
            let rect = result_region(&frame, action, cfg.content_top);
            last_region = rect;
            if !references.iter().any(|(n, at, owner)| {
                *n == round
                    && *owner == active_fence.expected
                    && at.elapsed() <= Duration::from_millis(cfg.max_turn_age_ms)
            }) {
                recorder.event(
                    "expired",
                    json!({"round":round,"reason":"frame_reference_unavailable","step_index":idx,"planned_actions":decision.actions.len(),"pending_click":pending_click(Some(action))}),
                    now_ms(),
                )?;
                report_partial_batch(&mut progress, idx, decision.actions.len());
                if idx == 0 && !adaptive_timing {
                    continue 'observe;
                }
                break;
            }
            if let VisualAtomicAction::TypeText { text } = action {
                if classify_desktop_risk("", text).0 == DesktopActionRisk::HighRisk {
                    return Err("refused_high_risk_action:sensitive_input".into());
                }
            }
            let local_before = if let Some(r) = rect {
                let digest = local_digest(broker, &active_fence, r, input.is_emergency_stopped());
                if input.needs_reobserve(&active_fence) || input.focus_pending(&active_fence)? {
                    continue 'observe;
                }
                let Some(sample) =
                    privacy.check(digest, "before_input", input, recorder, &mut now_ms)?
                else {
                    report_partial_batch(&mut progress, idx, decision.actions.len());
                    continue 'observe;
                };
                sample
            } else {
                None
            };
            let step_ms = now_ms();
            if remaining(step_ms).is_zero() {
                let _ = broker.stop_capture();
                return Err("aborted:task_deadline_reached".to_string());
            }
            if step_ms
                .saturating_sub(seen_at)
                .max(observed_at.elapsed().as_millis() as u64)
                > cfg.max_turn_age_ms
            {
                recorder.event(
                    "expired",
                    json!({
                        "round": round,
                        "step_index": idx,
                        "age_ms": step_ms.saturating_sub(seen_at),
                        "pending_click":pending_click(Some(action)),
                        "max_turn_age_ms": cfg.max_turn_age_ms,
                    }),
                    step_ms,
                )?;
                report_partial_batch(&mut progress, idx, decision.actions.len());
                if idx == 0 && !adaptive_timing {
                    continue 'observe;
                }
                break;
            }
            if let VisualAtomicAction::OpenApp { app_name } = action {
                check_mid_loop_open_app_risk(app_name, &active_fence.expected.bundle_id)?;
            }

            let store_epoch = store.current_epoch().map_err(|e| e.to_string())?;
            let action_id_str = format!("{}:r{round}:a{idx}", cfg.task_id.as_str());
            let action_id = ActionId::try_new(action_id_str.clone()).map_err(str::to_string)?;
            let payload_digest = sha256_hex(
                serde_json::to_string(action)
                    .map_err(|e| e.to_string())?
                    .as_bytes(),
            );

            let intent = build_desktop_intent(
                action_id.clone(),
                cfg.task_id.clone(),
                store_epoch,
                &active_fence.expected,
                step_ms.saturating_add(cfg.intent_ttl_ms),
                payload_digest,
            );

            // CRASH-RECOVERY: every physical desktop action writes Dispatching to SQLite WAL before HID execution.
            store
                .propose_intent(intent, &cfg.root_task_id, step_ms)
                .map_err(|e| e.to_string())?;
            store
                .authorize_intent(&action_id, step_ms)
                .map_err(|e| e.to_string())?;
            store
                .prepare_intent(&action_id, step_ms)
                .map_err(|e| e.to_string())?;
            store
                .begin_dispatching(
                    &action_id,
                    step_ms,
                    cfg.cost_units_per_action,
                    input.is_emergency_stopped(),
                )
                .map_err(|e| e.to_string())?;

            let mut switched_window = false;
            let mut switch_path = None;
            let exec_res: Result<(), String> = match action {
                VisualAtomicAction::Click { x, y } => coords
                    .model_to_logical(ModelImgPx {
                        x: f64::from(*x),
                        y: f64::from(*y),
                    })
                    .map_err(str::to_string)
                    .and_then(|pt| {
                        input
                            .click_with_profile(
                                &active_fence,
                                0,
                                pt,
                                cfg.mode,
                                MotionProfile::SmoothGlide,
                            )
                            .map(|_| ())
                    }),
                VisualAtomicAction::RightClick { x, y } => coords
                    .model_to_logical(ModelImgPx {
                        x: f64::from(*x),
                        y: f64::from(*y),
                    })
                    .map_err(str::to_string)
                    .and_then(|pt| {
                        input
                            .right_click(&active_fence, pt, cfg.mode, MotionProfile::SmoothGlide)
                            .map(|_| ())
                    }),
                VisualAtomicAction::DoubleClick { x, y } => coords
                    .model_to_logical(ModelImgPx {
                        x: f64::from(*x),
                        y: f64::from(*y),
                    })
                    .map_err(str::to_string)
                    .and_then(|pt| {
                        input
                            .double_click(&active_fence, pt, cfg.mode, MotionProfile::SmoothGlide)
                            .map(|_| ())
                    }),
                VisualAtomicAction::Key { key } => input.stroke_key(&active_fence, key, cfg.mode),
                VisualAtomicAction::TypeText { text } => {
                    input.type_text(&active_fence, text, cfg.mode)
                }
                VisualAtomicAction::Hotkey { key, modifiers } => {
                    input.hotkey(&active_fence, key, modifiers, cfg.mode)
                }
                VisualAtomicAction::Drag {
                    from_x,
                    from_y,
                    to_x,
                    to_y,
                } => {
                    let from = coords
                        .model_to_logical(ModelImgPx {
                            x: f64::from(*from_x),
                            y: f64::from(*from_y),
                        })
                        .map_err(str::to_string);
                    let to = coords
                        .model_to_logical(ModelImgPx {
                            x: f64::from(*to_x),
                            y: f64::from(*to_y),
                        })
                        .map_err(str::to_string);
                    from.and_then(|f| to.map(|t| (f, t))).and_then(|(f, t)| {
                        input
                            .drag(&active_fence, f, t, cfg.mode, MotionProfile::SmoothGlide)
                            .map(|_| ())
                    })
                }
                VisualAtomicAction::Scroll { x, y, dx, dy } => coords
                    .model_to_logical(ModelImgPx {
                        x: f64::from(*x),
                        y: f64::from(*y),
                    })
                    .map_err(str::to_string)
                    .and_then(|pt| {
                        input.scroll(
                            &active_fence,
                            pt,
                            *dx,
                            *dy,
                            cfg.mode,
                            MotionProfile::SmoothGlide,
                        )
                    }),
                VisualAtomicAction::OpenApp { app_name } => {
                    let next = if let Some(launch) = switch.as_deref_mut() {
                        launch(&active_fence, app_name).map(|(owner, path)| {
                            switch_path = Some(path);
                            owner
                        })
                    } else {
                        input.open_app(&active_fence, app_name, cfg.mode)
                    };
                    next.and_then(|next_owner| {
                        active_fence = OwnerFence::new(next_owner)?;
                        switched_window = true;
                        Ok(())
                    })
                }
            };

            if let Err(err) = exec_res {
                let release = input.release_all();
                if switch.is_some() && matches!(action, VisualAtomicAction::OpenApp { .. }) {
                    store
                        .mark_failed(&action_id, "app_switch_unconfirmed", now_ms())
                        .map_err(|e| e.to_string())?;
                    return Err(format!("dispatch_aborted({action_id_str}):{err}"));
                }
                if !input.is_emergency_stopped()
                    && (input.needs_reobserve(&active_fence)
                        || input.focus_pending(&active_fence)?)
                    && release.uncertain == 0
                {
                    let reason = if err == "private_target_obscured" {
                        "private_target_obscured"
                    } else {
                        "manual_interruption_effect_unknown"
                    };
                    store
                        .mark_failed(&action_id, reason, now_ms())
                        .map_err(|e| e.to_string())?;
                    recorder.event(
                        "interrupted",
                        json!({"step":action_id_str,"reason":reason}),
                        now_ms(),
                    )?;
                    continue 'observe;
                }
                // A native target can be covered by a window excluded from the
                // captured pixels. Single clicks and scrolls perform both hit
                // checks before posting. A double click or drag may already
                // have sent input and must never enter this recovery path.
                if err == "target_outside_window_or_obscured"
                    && release.uncertain == 0
                    && !input.is_emergency_stopped()
                {
                    let point = match action {
                        VisualAtomicAction::Click { x, y }
                        | VisualAtomicAction::RightClick { x, y }
                        | VisualAtomicAction::Scroll { x, y, .. } => Some([*x, *y]),
                        _ => None,
                    };
                    if let Some([x, y]) = point {
                        store
                            .mark_failed(&action_id, &err, now_ms())
                            .map_err(|e| e.to_string())?;
                        recorder.event(
                            "interrupted",
                            json!({"step":action_id_str,"reason":err,
                            "point":[x,y],"round":round,"posted":false,"previous_steps":idx}),
                            now_ms(),
                        )?;
                        obstructed_rounds = obstructed_rounds.saturating_add(1);
                        if obstructed_rounds >= max_stalled {
                            return Err(format!("aborted:{err}"));
                        }
                        observed.clear();
                        source_picture = None;
                        previous_change = None;
                        planner.changed_click(None);
                        if let Some(previous) = prior {
                            progress = previous;
                        } else {
                            progress.clear();
                        }
                        append_progress_note(&mut progress,&format!(" [前{idx}步已派发，效果待核。({x},{y})归属不明或被遮挡，此步和后续未执行。重新观察，另选可见入口或等效键盘操作。]"));
                        continue 'observe;
                    }
                }
                return Err(format!("dispatch_aborted({action_id_str}):{err}"));
            }

            let done_ms = now_ms();
            store
                .mark_dispatched(&action_id, done_ms)
                .map_err(|e| e.to_string())?;
            actions_dispatched += 1;
            navigation.record(&on_screen, action);
            recorder.event(
                "dispatched",
                json!({ "step": action_id_str, "action": action, "window_id": active_fence.expected.window_id }),
                done_ms,
            )?;
            if let Some(path) = switch_path {
                recorder.event("window_rebound",json!({"step":action_id_str,"input":path,"pid":active_fence.expected.pid,"window_id":active_fence.expected.window_id,"application":active_fence.expected.bundle_id}),done_ms)?;
                references.clear();
                navigation = Navigation::default();
                last_region = None;
                proposal = None;
                observed.clear();
                source_picture = None;
                confirmed_frame = None;
                last_action_fingerprint.clear();
            }
            // Do not return a frame cached before dispatch. A still window falls back
            // to a new capture of this same window after the native 250 ms cache lifetime.
            let committed = crate::metal_driver::stream_sequence();
            if committed != 0 {
                for _ in 0..13 {
                    pause(input, 20)?;
                    if crate::metal_driver::stream_sequence() != committed {
                        break;
                    }
                }
                if let Some(region) = rect {
                    let local = crate::metal_driver::metal_sck_track_patch(
                        (region.x + region.width / 2) as i32,
                        (region.y + region.height / 2) as i32,
                        8,
                    );
                    if local.ok {
                        recorder.event("local_motion",json!({"step":action_id_str,"dx":local.dx,"dy":local.dy,"confidence":local.confidence,"gpu_ms":local.gpu_ms}),now_ms())?;
                    }
                }
            }
            // RATIONALE: a click can take a moment to show; look again a few times before deciding that nothing changed.
            if input.needs_reobserve(&active_fence) || input.focus_pending(&active_fence)? {
                continue 'observe;
            }
            let extra = planner.settle_floor();
            if extra > 0 && rect.is_some() {
                pause(input, extra.min(180))?;
            }
            if input.needs_reobserve(&active_fence) || input.focus_pending(&active_fence)? {
                continue 'observe;
            }
            // SAFETY: The dispatch is already committed. Only repeat observation and
            // discard any remaining inputs if the privacy check had to wait.
            let mut waited = false;
            let mut looks = 0;
            let (after, after_hash, local_after) = loop {
                if waited {
                    if input.is_emergency_stopped()
                        || input.needs_reobserve(&active_fence)
                        || input.focus_pending(&active_fence)?
                    {
                        continue 'observe;
                    }
                    if remaining(now_ms()).is_zero() {
                        return Err("aborted:task_deadline_reached".into());
                    }
                }
                let sample =
                    broker.observe_owned(input.is_emergency_stopped(), &frame_req, &active_fence);
                if input.needs_reobserve(&active_fence) || input.focus_pending(&active_fence)? {
                    continue 'observe;
                }
                let pair = sample.and_then(|frame| {
                    let hash = picture_hash(&frame);
                    if hash == on_screen && looks + 1 < SETTLE_LOOKS {
                        return Ok((frame, hash, None));
                    }
                    let digest = match rect {
                        Some(r) => {
                            local_digest(broker, &active_fence, r, input.is_emergency_stopped())?
                        }
                        None => None,
                    };
                    Ok((frame, hash, digest))
                });
                if input.needs_reobserve(&active_fence) || input.focus_pending(&active_fence)? {
                    continue 'observe;
                }
                let Some(checked) = privacy.check(pair, "check", input, recorder, &mut now_ms)?
                else {
                    waited = true;
                    continue;
                };
                looks += 1;
                if checked.1 != on_screen || looks >= SETTLE_LOOKS {
                    break checked;
                }
                pause(input, cfg.settle_ms)?;
            };
            let checked_ms = now_ms();
            if remaining(checked_ms).is_zero() {
                return Err("aborted:task_deadline_reached".into());
            }
            recorder.frame("check", &after, checked_ms)?;
            let screen_changed = after_hash != on_screen;
            let local_change = if rect.is_some() {
                local_before.zip(local_after).is_some_and(|(a, b)| a != b)
            } else {
                // Keyboard effects may be outside the cursor. Require later visual corroboration.
                matches!(
                    action,
                    VisualAtomicAction::Key { .. }
                        | VisualAtomicAction::TypeText { .. }
                        | VisualAtomicAction::Hotkey { .. }
                ) || switched_window
            };
            let local_change =
                local_change && (!waited || checked_ms.saturating_sub(done_ms) <= 15_000);
            recorder.event(
                "checked",
                json!({"step":action_id_str,"screen_changed":screen_changed,
               "target_changed":local_change && screen_changed,"region":rect}),
                checked_ms,
            )?;
            planner.note_effect(local_change && screen_changed);
            // Only the final changed click in a native desktop window gets a
            // closer look. Never carry a point through a switch or a takeover.
            let focus = match action {
                VisualAtomicAction::Click { x, y }
                    if switch.is_some() && local_change && screen_changed && !switched_window =>
                {
                    Some((*x, *y))
                }
                _ => None,
            };
            planner.changed_click(focus);
            previous_change = focus;
            if local_change && screen_changed {
                observed.push((action_id, on_screen, round, checked_ms));
            }
            on_screen = after_hash;
            action_ids.push(action_id_str);
            if waited {
                report_partial_batch(&mut progress, idx + 1, decision.actions.len());
                continue 'observe;
            }
            // A wheel or page key changes the coordinate space, including during inertia.
            if idx + 1 < decision.actions.len()
                && (matches!(action, VisualAtomicAction::Scroll { .. })
                    || matches!(action,VisualAtomicAction::Key{key} if matches!(key.to_ascii_lowercase().as_str(),"pageup"|"pagedown")))
            {
                recorder.event(
                    "viewport_reobserve",
                    json!({"round":round,"sent":idx+1,"withheld":decision.actions.len()-idx-1}),
                    checked_ms,
                )?;
                append_progress_note(
                    &mut progress,
                    &format!(
                        " [已派发前{}步，翻页后已取消剩余动作。请按新画面定位。]",
                        idx + 1
                    ),
                );
                continue 'observe;
            }
            if switched_window {
                // Re-observe on next round to calibrate coordinates to the newly opened window.
                break;
            }
        }
        obstructed_rounds = 0;
        if let Some(previous) = prior {
            let sent = (actions_dispatched - batch_start) as usize;
            if sent < decision.actions.len() {
                if sent == 0 {
                    pace.unsent = Some(progress.chars().take(60).collect());
                    progress = previous;
                }
                // Do not wait out a pause intended for the undispatched final step.
                continue 'observe;
            }
            append_progress_note(&mut progress, &format!(" [已派发{sent}步，效果看新图]"));
        }
        pause(input, decision.pause_ms)?;
    }

    Err("aborted:max_rounds_reached".to_string())
}

fn build_desktop_intent(
    action_id: ActionId,
    task_id: TaskId,
    lease_epoch: LeaseEpoch,
    owner: &ProcessIdentity,
    expires_at_ms: u64,
    payload_sha256: String,
) -> ActionIntent {
    ActionIntent {
        action_id,
        task_id,
        intent_revision: 1,
        lease_epoch,
        target: owner.to_target_identity(),
        permission: CapabilityGrant::DriveRealInput,
        expires_at_ms,
        payload_sha256,
    }
}

#[cfg(test)]
mod same_screen_tests {
    use super::*;
    #[test]
    fn k385_recoveries_and_short_deadlines_only_shorten_the_current_plan() {
        assert!(VisualPace::single_step(true, false, None, 5000));
        assert!(VisualPace::single_step(false, true, None, 5000));
        assert!(VisualPace::single_step(false, false, Some(4010), 5000));
        assert!(!VisualPace::single_step(false, false, Some(1600), 5000));
        assert!(!VisualPace::single_step(false, false, None, 5000));
    }
    #[test]
    fn manual_owner_change_replayed_timestamp_motion_mask_and_timeout_invalidate_static_proposal() {
        let owner = ProcessIdentity {
            pid: 6,
            start_time_us: 12,
            window_id: 3,
            bundle_id: "internal".into(),
            epoch: 1,
            human_seq: 10,
        };
        let frame = SafeFrame {
            capture_attempted: true,
            mask_state: studio_seams::SecureMaskState::VerifiedClear,
            mask_reason: None,
            masked_count: 0,
            frame_ts: 1.,
            image_width: 1024,
            image_height: 720,
            backing_scale: 1.,
            window_bounds: Some(studio_seams::LogicalRect {
                x: 0.,
                y: 0.,
                width: 1024.,
                height: 720.,
            }),
            jpeg_base64: Some("same image".into()),
            ocr: None,
        };
        let c = StaticClick {
            source: frame.clone(),
            owner: owner.clone(),
            round: 1,
            at: std::time::Instant::now(),
            at_ms: 1,
            x: 100,
            y: 80,
        };
        assert!(!c.same_input(&frame, &owner, 6001));
        let next = SafeFrame {
            frame_ts: 2.,
            ..frame
        };
        assert!(c.same_input(&next, &owner, 6001));
        assert!(!c.same_input(&next, &owner, 15002));
        assert!(!c.same_input(
            &next,
            &ProcessIdentity {
                human_seq: 11,
                ..owner.clone()
            },
            6001
        ));
        assert!(!c.same_input(
            &next,
            &ProcessIdentity {
                window_id: 23,
                ..owner.clone()
            },
            6001
        ));
        assert!(!c.same_input(
            &SafeFrame {
                jpeg_base64: Some("other image".into()),
                ..next.clone()
            },
            &owner,
            6001
        ));
        assert!(!c.same_input(
            &SafeFrame {
                backing_scale: 2.,
                ..next.clone()
            },
            &owner,
            6001
        ));
        assert!(!c.same_input(
            &SafeFrame {
                masked_count: 1,
                ..next
            },
            &owner,
            6001
        ));
    }
}
