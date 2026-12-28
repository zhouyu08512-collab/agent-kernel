use crate::process_identity::{OwnerFence, ProcessIdentity};
use serde::{Deserialize, Serialize};
use std::fmt;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use studio_glacier::estop_controller::DirectEStopController;
use studio_seams::{DesktopLogicalPt, DesktopMode, MotionProfile};

/// Kernel-owned advisory lock for all Studio processes in this login session.
/// Closing the descriptor on a crash returns the input lease to the system.
pub fn foreground_lease() -> Result<std::fs::File, &'static str> {
    use std::os::unix::fs::OpenOptionsExt;
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .truncate(false)
        .create(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(std::env::temp_dir().join("studio-hyperdive-foreground-v1.lock"))
        .map_err(|_| "foreground_lock_unavailable")?;
    if !file.metadata().is_ok_and(|m| m.is_file()) {
        return Err("foreground_lock_invalid");
    }
    file.try_lock().map_err(|_| "foreground_input_busy")?;
    Ok(file)
}

#[test]
fn foreground_exclusive_and_recoverable() {
    let first = foreground_lease().unwrap();
    assert_eq!(foreground_lease().unwrap_err(), "foreground_input_busy");
    drop(first);
    assert!(foreground_lease().is_ok());
}

pub const HYPERDIVE_SOURCE_TAG: i64 = 0x05C7_D1FE;
pub const MAX_UNICODE_CHUNK_UTF16: usize = 8;

/// Splits a UTF-8 string into chunks whose UTF-16 length never exceeds `max_utf16_units`.
/// macOS `CGEventKeyboardSetUnicodeString` enforces a hard 20 UTF-16 unit limit; we stay <= 8.
pub fn chunk_utf16_safe(text: &str, max_utf16_units: usize) -> Vec<String> {
    let limit = max_utf16_units.max(2);
    let mut chunks = Vec::new();
    let mut cur = String::new();
    let mut cur_units = 0usize;
    for ch in text.chars() {
        let ch_units = ch.len_utf16();
        if cur_units > 0 && cur_units + ch_units > limit {
            chunks.push(std::mem::take(&mut cur));
            cur_units = 0;
        }
        cur.push(ch);
        cur_units += ch_units;
    }
    if !cur.is_empty() {
        chunks.push(cur);
    }
    chunks
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum KeyOrButton {
    MouseButton {
        button: u8,
        pressed_at: DesktopLogicalPt,
    },
    Key {
        key_code: u16,
        label: String,
    },
    Modifier {
        mask: u64,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReleaseState {
    Pending,
    Held,
    ReleaseRequested,
    VerifiedUp,
    Uncertain,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReleaseTicket {
    pub ticket_id: u64,
    pub source_tag: i64,
    pub control: KeyOrButton,
    pub state: ReleaseState,
    pub created_at_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseReport {
    pub attempted: usize,
    pub verified_up: usize,
    pub uncertain: usize,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct InputSafetyConfig {
    pub double_esc_window_ms: u64,
    pub human_takeover_radius_pt: f64,
    pub glide_steps: u32,
    pub glide_step_delay: Duration,
}

impl Default for InputSafetyConfig {
    fn default() -> Self {
        Self {
            double_esc_window_ms: 500,
            human_takeover_radius_pt: 6.0,
            glide_steps: 8,
            glide_step_delay: Duration::from_millis(2),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PhysicalEvent {
    UserInput {
        source_tag: i64,
    },
    PointerMoved {
        pt: DesktopLogicalPt,
        source_tag: i64,
    },
    EscapeKeyDown {
        source_tag: i64,
    },
    FlagsChanged {
        prev_flags: u64,
        next_flags: u64,
        source_tag: i64,
    },
    Scroll {
        source_tag: i64,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SafetySignal {
    IgnoredSynthetic,
    IgnoredUnchangedFlags,
    Normal,
    EmergencyStopped { reason: String },
}

pub fn should_ignore_flags_changed(prev_flags: u64, next_flags: u64) -> bool {
    prev_flags == next_flags
}

pub trait InputBackend: Send + Sync {
    fn current_owner(&self) -> Option<ProcessIdentity>;
    fn private_window_ready(&self, _owner: &ProcessIdentity) -> Result<bool, String> {
        Ok(true)
    }
    fn private_layout(
        &self,
        _owner: &ProcessIdentity,
    ) -> Option<crate::window_avoidance::WindowLayout> {
        None
    }
    /// Point and whether it is only a hover hint for an auto-hidden Dock.
    fn return_dock_target(
        &self,
        _owner: &ProcessIdentity,
    ) -> Result<Option<(DesktopLogicalPt, bool)>, String> {
        Ok(None)
    }
    fn private_window_idle(&self, _pid: i32) -> bool {
        false
    }
    fn physical_controls_released(&self) -> bool {
        true
    }
    fn current_pointer(&self) -> Option<DesktopLogicalPt>;
    fn move_pointer(&self, pt: DesktopLogicalPt, source_tag: i64) -> Result<(), String>;
    fn mouse_down(&self, button: u8, pt: DesktopLogicalPt, source_tag: i64) -> Result<(), String>;
    fn mouse_up(&self, button: u8, pt: DesktopLogicalPt, source_tag: i64) -> Result<(), String>;
    fn mouse_down_clicks(
        &self,
        button: u8,
        _click_count: u8,
        pt: DesktopLogicalPt,
        source_tag: i64,
    ) -> Result<(), String> {
        self.mouse_down(button, pt, source_tag)
    }
    fn mouse_up_clicks(
        &self,
        button: u8,
        _click_count: u8,
        pt: DesktopLogicalPt,
        source_tag: i64,
    ) -> Result<(), String> {
        self.mouse_up(button, pt, source_tag)
    }
    fn mouse_drag(&self, _button: u8, pt: DesktopLogicalPt, source_tag: i64) -> Result<(), String> {
        self.move_pointer(pt, source_tag)
    }
    fn mouse_delta(
        &self,
        _dx: i64,
        _dy: i64,
        _buttons_mask: i32,
        _flags: u64,
        _source_tag: i64,
    ) -> Result<(), String> {
        Err("mouse_delta_not_supported".to_string())
    }
    fn key_down(&self, key_code: u16, source_tag: i64) -> Result<(), String>;
    fn key_up(&self, key_code: u16, source_tag: i64) -> Result<(), String>;
    fn set_modifiers(&self, mask: u64, source_tag: i64) -> Result<(), String>;
    fn type_unicode(&self, _utf8_chunk: &str, _source_tag: i64) -> Result<(), String> {
        Err("type_unicode_not_supported".to_string())
    }
    fn scroll(
        &self,
        _pt: DesktopLogicalPt,
        _dx: i32,
        _dy: i32,
        _source_tag: i64,
    ) -> Result<(), String> {
        Err("scroll_not_supported".to_string())
    }
    fn open_app(&self, _query: &str) -> Result<ProcessIdentity, String> {
        Err("open_app_not_supported".to_string())
    }
    fn validate_target(
        &self,
        _owner: &ProcessIdentity,
        _point: DesktopLogicalPt,
    ) -> Result<(), String> {
        Ok(())
    }
    fn validate_keyboard(&self, _owner: &ProcessIdentity) -> Result<(), String> {
        Ok(())
    }
    fn is_attached(&self) -> bool {
        true
    }
}

#[derive(Debug, Default)]
pub struct UnavailableInputBackend;

impl InputBackend for UnavailableInputBackend {
    fn current_owner(&self) -> Option<ProcessIdentity> {
        None
    }
    fn current_pointer(&self) -> Option<DesktopLogicalPt> {
        None
    }
    fn move_pointer(&self, _pt: DesktopLogicalPt, _source_tag: i64) -> Result<(), String> {
        Err("native_input_driver_not_attached".to_string())
    }
    fn mouse_down(
        &self,
        _button: u8,
        _pt: DesktopLogicalPt,
        _source_tag: i64,
    ) -> Result<(), String> {
        Err("native_input_driver_not_attached".to_string())
    }
    fn mouse_up(&self, _button: u8, _pt: DesktopLogicalPt, _source_tag: i64) -> Result<(), String> {
        Err("native_input_driver_not_attached".to_string())
    }
    fn key_down(&self, _key_code: u16, _source_tag: i64) -> Result<(), String> {
        Err("native_input_driver_not_attached".to_string())
    }
    fn key_up(&self, _key_code: u16, _source_tag: i64) -> Result<(), String> {
        Err("native_input_driver_not_attached".to_string())
    }
    fn set_modifiers(&self, _mask: u64, _source_tag: i64) -> Result<(), String> {
        Err("native_input_driver_not_attached".to_string())
    }
    fn type_unicode(&self, _utf8_chunk: &str, _source_tag: i64) -> Result<(), String> {
        Err("native_input_driver_not_attached".to_string())
    }
    fn scroll(
        &self,
        _pt: DesktopLogicalPt,
        _dx: i32,
        _dy: i32,
        _source_tag: i64,
    ) -> Result<(), String> {
        Err("native_input_driver_not_attached".to_string())
    }
    fn open_app(&self, _query: &str) -> Result<ProcessIdentity, String> {
        Err("native_input_driver_not_attached".to_string())
    }
    fn is_attached(&self) -> bool {
        false
    }
}

const QUIET_INTERVAL: Duration = Duration::from_millis(1200);

#[derive(Debug, Default)]
struct HumanActivity {
    last: Option<std::time::Instant>,
    awaiting_owner: bool,
    // This point is only a visibility probe. It can never be posted or replayed.
    obscured: Option<DesktopLogicalPt>,
}

impl HumanActivity {
    fn busy(&self) -> bool {
        self.last.is_some_and(|at| at.elapsed() < QUIET_INTERVAL)
    }
}

#[derive(Debug)]
struct SafetyInner {
    human: HumanActivity,
    stop_reason: Option<String>,
    last_esc_ms: Option<u64>,
    human_seq: u64,
    last_synthetic_pt: Option<DesktopLogicalPt>,
    next_ticket_id: u64,
    tickets: Vec<ReleaseTicket>,
}

impl Default for SafetyInner {
    fn default() -> Self {
        Self {
            human: HumanActivity::default(),
            stop_reason: None,
            last_esc_ms: None,
            human_seq: 0,
            last_synthetic_pt: None,
            next_ticket_id: 1,
            tickets: Vec::new(),
        }
    }
}

pub struct InputController<B: InputBackend = UnavailableInputBackend> {
    backend: B,
    config: InputSafetyConfig,
    estop: Arc<DirectEStopController>,
    state: Mutex<SafetyInner>,
    desktop_return: bool,
}

impl<B: InputBackend> fmt::Debug for InputController<B> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("InputController")
            .field("attached", &self.backend.is_attached())
            .field("estop_engaged", &self.estop.is_engaged())
            .finish_non_exhaustive()
    }
}

impl<B: InputBackend> InputController<B> {
    pub fn new(backend: B, config: InputSafetyConfig, estop: Arc<DirectEStopController>) -> Self {
        Self {
            backend,
            config,
            estop,
            state: Mutex::new(SafetyInner::default()),
            desktop_return: false,
        }
    }

    pub fn with_desktop_return(mut self, enabled: bool) -> Self {
        self.desktop_return = enabled;
        self
    }

    pub fn backend(&self) -> &B {
        &self.backend
    }

    pub fn is_driver_attached(&self) -> bool {
        self.backend.is_attached()
    }

    pub fn is_emergency_stopped(&self) -> bool {
        self.estop.is_engaged()
    }

    pub fn stop_reason(&self) -> Option<String> {
        self.state.lock().ok().and_then(|s| s.stop_reason.clone())
    }

    pub fn epoch_and_human_seq(&self) -> (u64, u64) {
        let epoch = self.estop.current_epoch();
        let seq = self.state.lock().map(|s| s.human_seq).unwrap_or(u64::MAX);
        (epoch, seq)
    }

    pub fn arm_takeover_baseline(&self) -> Result<(u64, u64), String> {
        let pointer = self
            .backend
            .current_pointer()
            .ok_or_else(|| "pointer_unavailable".to_string())?;
        let mut s = self
            .state
            .lock()
            .map_err(|_| "safety_state_poisoned".to_string())?;
        s.last_synthetic_pt = Some(pointer);
        Ok((self.estop.current_epoch(), s.human_seq))
    }

    pub fn active_ticket_count(&self) -> usize {
        self.state
            .lock()
            .map(|s| {
                s.tickets
                    .iter()
                    .filter(|t| t.state != ReleaseState::VerifiedUp)
                    .count()
            })
            .unwrap_or(0)
    }

    pub fn emergency_stop(&self, reason: impl Into<String>) -> ReleaseReport {
        let reason_str = reason.into();
        let _ = self.estop.trigger_estop(reason_str.clone());
        if let Ok(mut s) = self.state.lock() {
            s.stop_reason = Some(reason_str);
        }
        self.release_all()
    }

    pub fn reset_stop(&self, user_token: &str, expected_user_token: &str) -> Result<u64, String> {
        if expected_user_token.trim().len() < 8 || user_token.trim().len() < 8 {
            return Err("reset_stop_refused:missing_user_token".to_string());
        }
        if !constant_time_eq(user_token.as_bytes(), expected_user_token.as_bytes()) {
            return Err("reset_stop_refused:invalid_user_token".to_string());
        }
        let stopped_epoch = self.estop.current_epoch();
        let report = self.release_all();
        if report.uncertain > 0 {
            return Err(format!(
                "reset_stop_refused:{}_held_controls_uncertain",
                report.uncertain
            ));
        }
        let next_epoch = self
            .estop
            .release_epoch(stopped_epoch)
            .map_err(|e| format!("reset_stop_refused:{e}"))?;
        let mut s = self
            .state
            .lock()
            .map_err(|_| "safety_state_poisoned".to_string())?;
        s.stop_reason = None;
        s.last_esc_ms = None;
        s.human = HumanActivity::default();
        Ok(next_epoch)
    }

    /// Human input invalidates the old plan. Only two deliberate Esc presses signal a physical stop.
    pub fn observe_physical_event(&self, ev: PhysicalEvent, event_ms: u64) -> SafetySignal {
        let stop = {
            let Ok(mut s) = self.state.lock() else {
                let _ = self.estop.trigger_estop("safety_state_poisoned");
                return SafetySignal::EmergencyStopped {
                    reason: "safety_state_poisoned".into(),
                };
            };
            let tag = match ev {
                PhysicalEvent::PointerMoved { source_tag, .. }
                | PhysicalEvent::Scroll { source_tag }
                | PhysicalEvent::UserInput { source_tag }
                | PhysicalEvent::EscapeKeyDown { source_tag }
                | PhysicalEvent::FlagsChanged { source_tag, .. } => source_tag,
            };
            if tag == HYPERDIVE_SOURCE_TAG {
                return SafetySignal::IgnoredSynthetic;
            }
            let mut double_esc = false;
            match ev {
                PhysicalEvent::PointerMoved { pt, .. } => {
                    if !s.human.busy()
                        && s.last_synthetic_pt.is_some_and(|last| {
                            (pt.x - last.x).hypot(pt.y - last.y)
                                <= self.config.human_takeover_radius_pt
                        })
                    {
                        return SafetySignal::Normal;
                    }
                }
                PhysicalEvent::EscapeKeyDown { .. } => {
                    double_esc = s.last_esc_ms.replace(event_ms).is_some_and(|prev| {
                        event_ms.saturating_sub(prev) <= self.config.double_esc_window_ms
                    });
                }
                PhysicalEvent::FlagsChanged {
                    prev_flags,
                    next_flags,
                    ..
                } => {
                    if should_ignore_flags_changed(prev_flags, next_flags) {
                        return SafetySignal::IgnoredUnchangedFlags;
                    }
                }
                PhysicalEvent::UserInput { .. } | PhysicalEvent::Scroll { .. } => {}
            };
            s.human_seq = s.human_seq.saturating_add(1);
            s.human.last = Some(std::time::Instant::now());
            s.human.awaiting_owner = true;
            double_esc
        };
        if stop {
            let reason = "double_escape_emergency_stop";
            let _ = self.emergency_stop(reason);
            SafetySignal::EmergencyStopped {
                reason: reason.into(),
            }
        } else {
            SafetySignal::Normal
        }
    }

    pub fn yielding_to_user(&self) -> bool {
        self.state
            .lock()
            .map(|s| s.human.busy() || s.human.awaiting_owner)
            .unwrap_or(true)
    }

    /// Only the task shell can present itself. This is never permission to post input.
    pub fn private_return_allowed(&self, owner: &ProcessIdentity) -> bool {
        if self.estop.is_engaged()
            || owner.epoch != self.estop.current_epoch()
            || !owner.is_valid_window()
        {
            return false;
        }
        let waiting = self
            .state
            .lock()
            .is_ok_and(|s| s.human.awaiting_owner && !s.human.busy());
        waiting && self.backend.private_window_idle(owner.pid) && !self.estop.is_engaged()
    }

    fn check_target(&self, fence: &OwnerFence, point: DesktopLogicalPt) -> Result<(), String> {
        self.check_fence(fence)?;
        let result = self.backend.validate_target(&fence.expected, point);
        if matches!(&result, Err(e) if e == "private_target_obscured") {
            let mut state = self.state.lock().map_err(|_| "safety_state_poisoned")?;
            state.human.obscured = Some(point);
            state.human.awaiting_owner = true;
            state.human.last = Some(std::time::Instant::now());
        }
        result
    }

    pub fn needs_reobserve(&self, fence: &OwnerFence) -> bool {
        self.state
            .lock()
            .map(|s| {
                s.human_seq != fence.expected.human_seq || s.human.busy() || s.human.awaiting_owner
            })
            .unwrap_or(true)
    }

    // A foreground transition invalidates a pending decision even without a HID event.
    pub fn focus_pending(&self, fence: &OwnerFence) -> Result<bool, String> {
        if self.backend.private_window_ready(&fence.expected)? {
            return Ok(false);
        }
        self.state
            .lock()
            .map_err(|_| "safety_state_poisoned")?
            .human
            .awaiting_owner = true;
        Ok(true)
    }

    /// Each attempt is one UTF-16 chunk or a single Return. Only an explicit refusal
    /// before the OS post can be retried. Never replay a partial address or an uncertain key.
    pub fn navigate_by_keyboard(
        &self,
        fence: &mut OwnerFence,
        url: &str,
        timeout: Duration,
    ) -> Result<(), String> {
        if !crate::task_guards::is_web_task_url(url) {
            return Err("invalid_navigate_url".into());
        }
        let start = std::time::Instant::now();
        // After focus returns, AppKit and the web view can need another event cycle
        // to agree on the first responder. Recheck before emitting each chunk.
        let mut settle_focus = true;
        let mut send = |chunk: Option<&str>| -> Result<(), String> {
            loop {
                let remaining = timeout
                    .checked_sub(start.elapsed())
                    .ok_or("aborted:task_deadline_reached")?;
                if self.needs_reobserve(fence) || self.focus_pending(fence)? {
                    self.wait_for_manual_return(fence, remaining)?;
                    settle_focus = true;
                }
                if std::mem::take(&mut settle_focus) {
                    std::thread::sleep(Duration::from_millis(180));
                    continue;
                }
                let result = if let Some(text) = chunk {
                    self.type_text(fence, text, DesktopMode::DriveMixed)
                } else {
                    self.stroke_key(fence, "return", DesktopMode::DriveMixed)
                };
                let Err(err) = result else {
                    return Ok(());
                };
                if !matches!(
                    err.as_str(),
                    "keyboard_focus_unverified:app_not_active"
                        | "keyboard_focus_unverified:window_not_front"
                        | "keyboard_focus_unverified:changed"
                        | "human_takeover_pending"
                        | "refused:front_window_unavailable"
                ) && !err.starts_with("human_takeover_detected:")
                    && !err.starts_with("owner_pid_changed:")
                    && !err.starts_with("owner_window_changed:")
                {
                    return Err(err);
                }
                self.state
                    .lock()
                    .map_err(|_| "safety_state_poisoned")?
                    .human
                    .awaiting_owner = true;
                std::thread::sleep(Duration::from_millis(60));
            }
        };
        for (index, chunk) in chunk_utf16_safe(url, MAX_UNICODE_CHUNK_UTF16)
            .into_iter()
            .enumerate()
        {
            if index > 0 {
                // Keep HID down/up pairs for one field distinct, including after a focus handoff.
                std::thread::sleep(Duration::from_millis(100));
            }
            send(Some(&chunk)).map_err(|e| format!("keyboard_navigation_type_failed:{e}"))?;
        }
        std::thread::sleep(Duration::from_millis(160));
        send(None).map_err(|e| format!("keyboard_navigation_enter_failed:{e}"))
    }

    /// Resume only the original window and epoch. The caller must discard all stale decisions.
    pub fn resume_same_window(&self, fence: &mut OwnerFence) -> Result<bool, String> {
        if self.estop.is_engaged() || self.estop.current_epoch() != fence.expected.epoch {
            return Err("refused:emergency_stop_active".into());
        }
        let (seq, obscured) = {
            let mut s = self.state.lock().map_err(|_| "safety_state_poisoned")?;
            s.human.awaiting_owner = true;
            if s.human.busy() {
                return Ok(false);
            }
            (s.human_seq, s.human.obscured)
        };
        if !self.backend.physical_controls_released() || self.focus_pending(fence)? {
            return Ok(false);
        }
        let Some(owner) = self.backend.current_owner() else {
            return Ok(false);
        };
        if crate::process_identity::verify_same_window(&fence.expected, &owner).is_err() {
            return Ok(false);
        }
        // A frontmost window can still have a covered point. If the user moved the
        // window, discard the old geometry. Every new plan gets fresh hit tests.
        if let Some(point) = obscured.filter(|_| seq == fence.expected.human_seq) {
            match self.backend.validate_target(&fence.expected, point) {
                Ok(()) => {}
                Err(e) if e == "private_target_obscured" => return Ok(false),
                Err(e) => return Err(e),
            }
        }
        let Some(pointer) = self.backend.current_pointer() else {
            return Ok(false);
        };
        let mut s = self.state.lock().map_err(|_| "safety_state_poisoned")?;
        if s.human_seq != seq || s.human.busy() {
            return Ok(false);
        }
        let mut next = fence.clone();
        next.expected.human_seq = seq;
        next.verify(&owner, self.estop.current_epoch(), s.human_seq)?;
        if self.estop.is_engaged() {
            return Err("refused:emergency_stop_active".into());
        }
        *fence = next;
        s.human.obscured = None;
        s.last_synthetic_pt = Some(pointer);
        s.human.awaiting_owner = false;
        Ok(true)
    }

    // No application input is permitted while yielded. The only exception is a
    // mouse event on an independently revalidated system Dock tile. The caller
    // still waits for resume_same_window and a fresh picture before planning.
    fn try_desktop_return(
        &self,
        owner: &ProcessIdentity,
        seq: u64,
        remaining: Duration,
    ) -> Result<bool, String> {
        let started = std::time::Instant::now();
        let ready = || {
            !self.is_emergency_stopped()
                && started.elapsed() < remaining
                && self.epoch_and_human_seq() == (owner.epoch, seq)
                && self.backend.physical_controls_released()
                && self
                    .state
                    .lock()
                    .is_ok_and(|s| s.human.awaiting_owner && !s.human.busy())
                && self.active_ticket_count() == 0
        };
        if !ready() || !owner.is_valid_window() || owner.bundle_id.is_empty() {
            return Ok(false);
        }
        let mut hovered = false;
        let mut previous: Option<DesktopLogicalPt> = None;
        while ready() && started.elapsed() < Duration::from_secs(2) {
            let Some((point, reveal)) = self.backend.return_dock_target(owner)? else {
                return Ok(false);
            };
            if !point.x.is_finite() || !point.y.is_finite() || !ready() {
                return Ok(false);
            }
            if !reveal && previous.is_some_and(|old| (old.x - point.x).hypot(old.y - point.y) <= 1.)
            {
                if !self
                    .backend
                    .current_pointer()
                    .is_some_and(|at| (at.x - point.x).hypot(at.y - point.y) <= 1.)
                    || !ready()
                {
                    return Ok(false);
                }
                self.send_click(0, point)?;
                return Ok(true);
            }
            if !reveal || !hovered {
                self.record_synthetic_pt(point);
                self.backend.move_pointer(point, HYPERDIVE_SOURCE_TAG)?;
                hovered |= reveal;
            }
            previous = (!reveal).then_some(point);
            std::thread::sleep(Duration::from_millis(80));
        }
        Ok(false)
    }

    pub(crate) fn wait_for_visual_return(
        &self,
        fence: &mut OwnerFence,
        timeout: Duration,
        title: f64,
        mode: DesktopMode,
        mut event: impl FnMut(&str, serde_json::Value) -> Result<(), String>,
    ) -> Result<(), String> {
        let start = std::time::Instant::now();
        if self.release_all().uncertain > 0 {
            return Err("manual_release_unconfirmed".into());
        }
        let mut last_probe = None::<std::time::Instant>;
        let mut attempts = 0;
        let mut returned_seq = None;
        while !self.resume_same_window(fence)? {
            if start.elapsed() >= timeout {
                return Err("aborted:task_deadline_reached".into());
            }
            if self.desktop_return
                && matches!(mode, DesktopMode::DriveMixed | DesktopMode::DriveMouseOnly)
                && last_probe.is_none_or(|t| t.elapsed() >= Duration::from_millis(500))
            {
                let seq = self.epoch_and_human_seq().1;
                if returned_seq != Some(seq) {
                    last_probe = Some(std::time::Instant::now());
                    if self.try_desktop_return(
                        &fence.expected,
                        seq,
                        timeout.saturating_sub(start.elapsed()),
                    )? {
                        returned_seq = Some(seq);
                        event(
                            "desktop_return_click",
                            serde_json::json!({"window_id":fence.expected.window_id,"input":"dock_click"}),
                        )?;
                    }
                }
            }
            if title >= 20.0 && last_probe.is_none_or(|t| t.elapsed() >= Duration::from_millis(500))
            {
                last_probe = Some(std::time::Instant::now());
                let point = {
                    let s = self.state.lock().map_err(|_| "safety_state_poisoned")?;
                    s.human
                        .obscured
                        .filter(|_| !s.human.busy() && s.human_seq == fence.expected.human_seq)
                };
                if let Some(point) = point {
                    if attempts < 3
                        && timeout.saturating_sub(start.elapsed()) > Duration::from_secs(1)
                        && self.move_clear(fence, title, mode, point, &mut event)?
                    {
                        attempts += 1;
                    }
                }
            }
            std::thread::sleep(Duration::from_millis(60));
        }
        Ok(())
    }

    fn move_clear(
        &self,
        fence: &OwnerFence,
        title: f64,
        mode: DesktopMode,
        point: DesktopLogicalPt,
        event: &mut impl FnMut(&str, serde_json::Value) -> Result<(), String>,
    ) -> Result<bool, String> {
        let owner = &fence.expected;
        if !self.private_return_allowed(owner)
            || !self.backend.private_window_ready(owner)?
            || !self.backend.physical_controls_released()
            || self.active_ticket_count() != 0
        {
            return Ok(false);
        }
        let Some(layout) = self.backend.private_layout(owner) else {
            return Ok(false);
        };
        let Some(plan) = layout.plan(point, title) else {
            return Ok(false);
        };
        if self.backend.validate_target(owner, plan.start).is_err()
            || !self.private_return_allowed(owner)
        {
            return Ok(false);
        }
        let Some(current) = self.backend.current_owner() else {
            return Ok(false);
        };
        crate::process_identity::verify_same_window(owner, &current)?;
        {
            // Resume input solely for a title-bar drag. The interrupted action is never replayed.
            let mut s = self.state.lock().map_err(|_| "safety_state_poisoned")?;
            if s.human_seq != owner.human_seq
                || s.human.busy()
                || s.human.obscured != Some(point)
                || !s.human.awaiting_owner
                || self.estop.is_engaged()
                || self.estop.current_epoch() != owner.epoch
            {
                return Ok(false);
            }
            s.human.awaiting_owner = false;
            s.human.obscured = None;
        }
        event(
            "window_drag_start",
            serde_json::json!({"window_id":owner.window_id,"input":"mouse","dx":plan.end.x-plan.start.x,"dy":plan.end.y-plan.start.y}),
        )?;
        let moved = self.drag(
            fence,
            plan.start,
            plan.end,
            mode,
            MotionProfile::SmoothGlide,
        );
        if self.release_all().uncertain > 0 {
            return Err("manual_release_unconfirmed".into());
        }
        if self.estop.is_engaged() || self.estop.current_epoch() != owner.epoch {
            return Err("aborted:emergency_stop_active".into());
        }
        if let Err(ref error) = moved {
            if !self.needs_reobserve(fence) && !self.focus_pending(fence)? {
                return Err(error.clone());
            }
        }
        std::thread::sleep(Duration::from_millis(220));
        let before = layout.window;
        let after = self
            .backend
            .private_layout(owner)
            .map(|layout| layout.window);
        let mut delta = None;
        let mut clear = false;
        let mut probe = point;
        if let Some(after) = after {
            if after.width != before.width || after.height != before.height {
                return Err("window_resized_during_recovery".into());
            }
            let dx = after.x - before.x;
            let dy = after.y - before.y;
            probe = DesktopLogicalPt {
                x: point.x + dx,
                y: point.y + dy,
            };
            delta = Some((dx, dy));
            clear = self.backend.validate_target(owner, probe).is_ok();
        }
        let uninterrupted = {
            let mut s = self.state.lock().map_err(|_| "safety_state_poisoned")?;
            let uninterrupted = s.human_seq == owner.human_seq && !s.human.busy();
            s.human.awaiting_owner = true;
            if uninterrupted && !clear {
                s.human.obscured = Some(probe);
                s.human.last = Some(std::time::Instant::now());
            }
            uninterrupted
        };
        let verified = moved.is_ok()
            && uninterrupted
            && clear
            && delta.is_some_and(|(x, y)| x.hypot(y) >= 4.0);
        event(
            "window_drag_result",
            serde_json::json!({"window_id":owner.window_id,"input":"mouse",
            "observed_delta":delta,"target_clear":clear,"verified":verified}),
        )?;
        Ok(true)
    }

    pub fn wait_for_manual_return(
        &self,
        fence: &mut OwnerFence,
        timeout: Duration,
    ) -> Result<(), String> {
        let start = std::time::Instant::now();
        if self.release_all().uncertain > 0 {
            return Err("manual_release_unconfirmed".into());
        }
        while !self.resume_same_window(fence)? {
            if start.elapsed() >= timeout {
                return Err("aborted:task_deadline_reached".into());
            }
            std::thread::sleep(Duration::from_millis(60));
        }
        Ok(())
    }

    fn check_fence(&self, fence: &OwnerFence) -> Result<(), String> {
        let epoch = self.estop.current_epoch();
        if self.estop.is_engaged() {
            let reason = self
                .stop_reason()
                .unwrap_or_else(|| "estop_engaged".to_string());
            return Err(format!("refused:emergency_stop_active({reason})"));
        }
        let human_seq = self
            .state
            .lock()
            .map_err(|_| "safety_state_poisoned".to_string())?
            .human_seq;
        let current = self
            .backend
            .current_owner()
            .ok_or_else(|| "refused:front_window_unavailable".to_string())?;
        fence.verify(&current, epoch, human_seq)?;
        if self.yielding_to_user() {
            return Err("human_takeover_pending".into());
        }
        Ok(())
    }

    fn issue_ticket(&self, control: KeyOrButton) -> Result<u64, String> {
        if self.estop.is_engaged() {
            return Err("emergency_stop_active".to_string());
        }
        let mut s = self
            .state
            .lock()
            .map_err(|_| "safety_state_poisoned".to_string())?;
        s.tickets.retain(|t| t.state != ReleaseState::VerifiedUp);
        let id = s.next_ticket_id;
        s.next_ticket_id = s.next_ticket_id.saturating_add(1);
        s.tickets.push(ReleaseTicket {
            ticket_id: id,
            source_tag: HYPERDIVE_SOURCE_TAG,
            control,
            state: ReleaseState::Pending,
            created_at_ms: now_ms(),
        });
        Ok(id)
    }

    fn set_ticket_state(&self, ticket_id: u64, next: ReleaseState) {
        if let Ok(mut s) = self.state.lock() {
            if let Some(t) = s.tickets.iter_mut().find(|t| t.ticket_id == ticket_id) {
                t.state = next;
            }
        }
    }

    fn record_synthetic_pt(&self, pt: DesktopLogicalPt) {
        if let Ok(mut s) = self.state.lock() {
            s.last_synthetic_pt = Some(pt);
        }
    }

    fn glide(
        &self,
        fence: &OwnerFence,
        target: DesktopLogicalPt,
        profile: MotionProfile,
    ) -> Result<(), String> {
        self.check_fence(fence)?;
        if profile == MotionProfile::SmoothGlide {
            let start = self.backend.current_pointer().unwrap_or(target);
            let steps = self.config.glide_steps.max(1);
            for i in 1..=steps {
                self.check_fence(fence)?;
                let t = f64::from(i) / f64::from(steps);
                let eased = t * t * (3.0 - 2.0 * t);
                let pt = DesktopLogicalPt {
                    x: start.x + (target.x - start.x) * eased,
                    y: start.y + (target.y - start.y) * eased,
                };
                self.record_synthetic_pt(pt);
                self.backend.move_pointer(pt, HYPERDIVE_SOURCE_TAG)?;
                if i < steps && !self.config.glide_step_delay.is_zero() {
                    std::thread::sleep(self.config.glide_step_delay);
                }
            }
        } else {
            self.check_fence(fence)?;
            self.record_synthetic_pt(target);
            self.backend.move_pointer(target, HYPERDIVE_SOURCE_TAG)?;
        }
        self.check_fence(fence)
    }

    pub fn click_with_profile(
        &self,
        fence: &OwnerFence,
        button: u8,
        target: DesktopLogicalPt,
        mode: DesktopMode,
        profile: MotionProfile,
    ) -> Result<u64, String> {
        if matches!(mode, DesktopMode::Observe | DesktopMode::AssistPublicAx) {
            return Err("refused:mode_does_not_allow_drive_input".to_string());
        }
        if !target.x.is_finite() || !target.y.is_finite() {
            return Err("invalid_target_point".to_string());
        }
        if profile == MotionProfile::HighSpeedDirect && mode != DesktopMode::HighSpeedBench {
            return Err("refused:high_speed_direct_requires_opt_in_bench_mode".to_string());
        }
        self.check_target(fence, target)?;
        self.glide(fence, target, profile)?;
        self.check_target(fence, target)?;
        self.check_fence(fence)?;
        self.send_click(button, target)
    }

    fn send_click(&self, button: u8, target: DesktopLogicalPt) -> Result<u64, String> {
        let ticket_id = self.issue_ticket(KeyOrButton::MouseButton {
            button,
            pressed_at: target,
        })?;
        self.record_synthetic_pt(target);
        if let Err(err) = self
            .backend
            .mouse_down(button, target, HYPERDIVE_SOURCE_TAG)
        {
            self.set_ticket_state(ticket_id, ReleaseState::Uncertain);
            return Err(err);
        }
        self.set_ticket_state(ticket_id, ReleaseState::Held);

        self.set_ticket_state(ticket_id, ReleaseState::ReleaseRequested);
        if let Err(err) = self.backend.mouse_up(button, target, HYPERDIVE_SOURCE_TAG) {
            self.set_ticket_state(ticket_id, ReleaseState::Uncertain);
            return Err(format!("mouse_up_uncertain:{err}"));
        }
        self.set_ticket_state(ticket_id, ReleaseState::VerifiedUp);
        Ok(ticket_id)
    }

    pub fn right_click(
        &self,
        fence: &OwnerFence,
        target: DesktopLogicalPt,
        mode: DesktopMode,
        profile: MotionProfile,
    ) -> Result<u64, String> {
        self.click_with_profile(fence, 1, target, mode, profile)
    }

    pub fn double_click(
        &self,
        fence: &OwnerFence,
        target: DesktopLogicalPt,
        mode: DesktopMode,
        profile: MotionProfile,
    ) -> Result<u64, String> {
        if matches!(mode, DesktopMode::Observe | DesktopMode::AssistPublicAx) {
            return Err("refused:mode_does_not_allow_drive_input".to_string());
        }
        if !target.x.is_finite() || !target.y.is_finite() {
            return Err("invalid_target_point".to_string());
        }
        if profile == MotionProfile::HighSpeedDirect && mode != DesktopMode::HighSpeedBench {
            return Err("refused:high_speed_direct_requires_opt_in_bench_mode".to_string());
        }
        self.check_target(fence, target)?;
        self.glide(fence, target, profile)?;
        let mut last_ticket = 0u64;
        for click_count in [1u8, 2u8] {
            self.check_target(fence, target)?;
            self.check_fence(fence)?;
            let ticket_id = self.issue_ticket(KeyOrButton::MouseButton {
                button: 0,
                pressed_at: target,
            })?;
            self.record_synthetic_pt(target);
            if let Err(err) =
                self.backend
                    .mouse_down_clicks(0, click_count, target, HYPERDIVE_SOURCE_TAG)
            {
                self.set_ticket_state(ticket_id, ReleaseState::Uncertain);
                return Err(err);
            }
            self.set_ticket_state(ticket_id, ReleaseState::Held);
            self.set_ticket_state(ticket_id, ReleaseState::ReleaseRequested);
            if let Err(err) =
                self.backend
                    .mouse_up_clicks(0, click_count, target, HYPERDIVE_SOURCE_TAG)
            {
                self.set_ticket_state(ticket_id, ReleaseState::Uncertain);
                return Err(format!("mouse_up_uncertain:{err}"));
            }
            self.set_ticket_state(ticket_id, ReleaseState::VerifiedUp);
            last_ticket = ticket_id;
            if click_count == 1 && !self.config.glide_step_delay.is_zero() {
                std::thread::sleep(Duration::from_millis(25));
            }
        }
        Ok(last_ticket)
    }

    pub fn stroke_key(
        &self,
        fence: &OwnerFence,
        key: &str,
        mode: DesktopMode,
    ) -> Result<(), String> {
        if !matches!(mode, DesktopMode::DriveMixed | DesktopMode::HighSpeedBench) {
            return Err("refused:keyboard_forbidden_in_current_mode".to_string());
        }
        let code = map_key_code(key).ok_or_else(|| "invalid_key".to_string())?;
        self.check_fence(fence)?;
        self.backend.validate_keyboard(&fence.expected)?;
        self.check_fence(fence)?;
        self.send_stroke(code, key)
    }

    fn send_stroke(&self, code: u16, key: &str) -> Result<(), String> {
        let id = self.issue_ticket(KeyOrButton::Key {
            key_code: code,
            label: key.to_string(),
        })?;
        if let Err(err) = self.backend.key_down(code, HYPERDIVE_SOURCE_TAG) {
            self.set_ticket_state(id, ReleaseState::Uncertain);
            return Err(err);
        }
        self.set_ticket_state(id, ReleaseState::Held);
        if let Err(err) = self.backend.key_up(code, HYPERDIVE_SOURCE_TAG) {
            self.set_ticket_state(id, ReleaseState::Uncertain);
            return Err(format!("key_up_uncertain:{err}"));
        }
        self.set_ticket_state(id, ReleaseState::VerifiedUp);
        Ok(())
    }

    pub fn type_text(
        &self,
        fence: &OwnerFence,
        text: &str,
        mode: DesktopMode,
    ) -> Result<(), String> {
        if !matches!(mode, DesktopMode::DriveMixed | DesktopMode::HighSpeedBench) {
            return Err("refused:keyboard_forbidden_in_current_mode".to_string());
        }
        if text.is_empty() || text.chars().count() > 1000 || text.contains('\0') {
            return Err("invalid_type_text".to_string());
        }
        let chunks = chunk_utf16_safe(text, MAX_UNICODE_CHUNK_UTF16);
        for chunk in chunks {
            if self.is_emergency_stopped() {
                return Err("refused:emergency_stop_active".to_string());
            }
            self.check_fence(fence)?;
            // Security invariant: refuse typing into AXSecureTextField or unverified keyboard focus.
            self.backend.validate_keyboard(&fence.expected)?;
            self.check_fence(fence)?;
            self.backend.type_unicode(&chunk, HYPERDIVE_SOURCE_TAG)?;
        }
        Ok(())
    }

    pub fn hotkey(
        &self,
        fence: &OwnerFence,
        key: &str,
        modifiers: &[String],
        mode: DesktopMode,
    ) -> Result<(), String> {
        if !matches!(mode, DesktopMode::DriveMixed | DesktopMode::HighSpeedBench) {
            return Err("refused:keyboard_forbidden_in_current_mode".to_string());
        }
        let code = map_key_code(key).ok_or_else(|| "invalid_key".to_string())?;
        if modifiers.is_empty() || modifiers.len() > 4 {
            return Err("invalid_hotkey_modifiers".to_string());
        }
        let mut resolved_mods: Vec<u64> = Vec::with_capacity(modifiers.len());
        for m in modifiers {
            let bit = map_modifier_flag(m).ok_or_else(|| "invalid_hotkey_modifiers".to_string())?;
            if !resolved_mods.contains(&bit) {
                resolved_mods.push(bit);
            }
        }

        self.check_fence(fence)?;
        self.backend.validate_keyboard(&fence.expected)?;

        let mut held_mods: Vec<(u64, u64)> = Vec::with_capacity(resolved_mods.len());
        let mut active_mask = 0u64;
        let mut first_err: Option<String> = None;

        for bit in resolved_mods {
            let ticket_id = match self.issue_ticket(KeyOrButton::Modifier { mask: bit }) {
                Ok(id) => id,
                Err(err) => {
                    first_err = Some(err);
                    break;
                }
            };
            active_mask |= bit;
            if let Err(err) = self
                .backend
                .set_modifiers(active_mask, HYPERDIVE_SOURCE_TAG)
            {
                self.set_ticket_state(ticket_id, ReleaseState::Uncertain);
                first_err = Some(err);
                break;
            }
            self.set_ticket_state(ticket_id, ReleaseState::Held);
            held_mods.push((ticket_id, bit));
        }

        if first_err.is_none() {
            match self.issue_ticket(KeyOrButton::Key {
                key_code: code,
                label: key.to_string(),
            }) {
                Ok(key_ticket) => {
                    if let Err(err) = self.backend.key_down(code, HYPERDIVE_SOURCE_TAG) {
                        self.set_ticket_state(key_ticket, ReleaseState::Uncertain);
                        first_err = Some(err);
                    } else {
                        self.set_ticket_state(key_ticket, ReleaseState::Held);
                        if let Err(err) = self.backend.key_up(code, HYPERDIVE_SOURCE_TAG) {
                            self.set_ticket_state(key_ticket, ReleaseState::Uncertain);
                            first_err = Some(format!("key_up_uncertain:{err}"));
                        } else {
                            self.set_ticket_state(key_ticket, ReleaseState::VerifiedUp);
                        }
                    }
                }
                Err(err) => first_err = Some(err),
            }
        }

        // Security invariant: release every modifier in reverse order even if key_down/key_up failed.
        let mut remaining_mask = active_mask;
        for (ticket_id, bit) in held_mods.into_iter().rev() {
            remaining_mask &= !bit;
            self.set_ticket_state(ticket_id, ReleaseState::ReleaseRequested);
            if let Err(err) = self
                .backend
                .set_modifiers(remaining_mask, HYPERDIVE_SOURCE_TAG)
            {
                self.set_ticket_state(ticket_id, ReleaseState::Uncertain);
                if first_err.is_none() {
                    first_err = Some(format!("modifier_release_uncertain:{err}"));
                }
            } else {
                self.set_ticket_state(ticket_id, ReleaseState::VerifiedUp);
            }
        }

        if let Some(err) = first_err {
            Err(err)
        } else {
            Ok(())
        }
    }

    pub fn begin_drag(
        &self,
        fence: &OwnerFence,
        button: u8,
        pressed_at: DesktopLogicalPt,
        mode: DesktopMode,
    ) -> Result<u64, String> {
        if matches!(mode, DesktopMode::Observe | DesktopMode::AssistPublicAx) {
            return Err("refused:mode_does_not_allow_drive_input".to_string());
        }
        self.check_fence(fence)?;
        self.check_target(fence, pressed_at)?;
        self.record_synthetic_pt(pressed_at);
        self.backend
            .move_pointer(pressed_at, HYPERDIVE_SOURCE_TAG)?;
        let ticket_id = self.issue_ticket(KeyOrButton::MouseButton { button, pressed_at })?;
        if let Err(err) = self
            .backend
            .mouse_down(button, pressed_at, HYPERDIVE_SOURCE_TAG)
        {
            self.set_ticket_state(ticket_id, ReleaseState::Uncertain);
            return Err(err);
        }
        self.set_ticket_state(ticket_id, ReleaseState::Held);
        Ok(ticket_id)
    }

    pub fn move_drag(&self, fence: &OwnerFence, to: DesktopLogicalPt) -> Result<(), String> {
        self.check_fence(fence)?;
        self.check_target(fence, to)?;
        self.record_synthetic_pt(to);
        self.backend.mouse_drag(0, to, HYPERDIVE_SOURCE_TAG)
    }

    pub fn end_drag(&self, button: u8, at: DesktopLogicalPt, ticket_id: u64) -> Result<(), String> {
        self.set_ticket_state(ticket_id, ReleaseState::ReleaseRequested);
        self.record_synthetic_pt(at);
        if let Err(err) = self.backend.mouse_up(button, at, HYPERDIVE_SOURCE_TAG) {
            self.set_ticket_state(ticket_id, ReleaseState::Uncertain);
            return Err(format!("mouse_up_uncertain:{err}"));
        }
        self.set_ticket_state(ticket_id, ReleaseState::VerifiedUp);
        Ok(())
    }

    pub fn drag(
        &self,
        fence: &OwnerFence,
        from: DesktopLogicalPt,
        to: DesktopLogicalPt,
        mode: DesktopMode,
        profile: MotionProfile,
    ) -> Result<u64, String> {
        if matches!(mode, DesktopMode::Observe | DesktopMode::AssistPublicAx) {
            return Err("refused:mode_does_not_allow_drive_input".to_string());
        }
        if !from.x.is_finite() || !from.y.is_finite() || !to.x.is_finite() || !to.y.is_finite() {
            return Err("invalid_target_point".to_string());
        }
        if profile == MotionProfile::HighSpeedDirect && mode != DesktopMode::HighSpeedBench {
            return Err("refused:high_speed_direct_requires_opt_in_bench_mode".to_string());
        }

        // Security invariant: RAII drop guard guarantees mouse_up fires even on early error return.
        struct DragReleaseGuard<'a, B: InputBackend> {
            ctrl: &'a InputController<B>,
            button: u8,
            last_pt: DesktopLogicalPt,
            ticket_id: u64,
            released: bool,
        }
        impl<B: InputBackend> Drop for DragReleaseGuard<'_, B> {
            fn drop(&mut self) {
                if !self.released {
                    let _ = self
                        .ctrl
                        .end_drag(self.button, self.last_pt, self.ticket_id);
                    self.released = true;
                }
            }
        }

        self.glide(fence, from, profile)?;
        let ticket_id = self.begin_drag(fence, 0, from, mode)?;
        let mut guard = DragReleaseGuard {
            ctrl: self,
            button: 0,
            last_pt: from,
            ticket_id,
            released: false,
        };

        let steps = if profile == MotionProfile::SmoothGlide {
            self.config.glide_steps.max(1)
        } else {
            1
        };
        for i in 1..=steps {
            let t = f64::from(i) / f64::from(steps);
            let eased = t * t * (3.0 - 2.0 * t);
            let pt = DesktopLogicalPt {
                x: from.x + (to.x - from.x) * eased,
                y: from.y + (to.y - from.y) * eased,
            };
            self.move_drag(fence, pt)?;
            guard.last_pt = pt;
            if i < steps && !self.config.glide_step_delay.is_zero() {
                std::thread::sleep(self.config.glide_step_delay);
            }
        }
        guard.released = true;
        self.end_drag(0, guard.last_pt, ticket_id)?;
        Ok(ticket_id)
    }

    pub fn scroll(
        &self,
        fence: &OwnerFence,
        target: DesktopLogicalPt,
        dx: i32,
        dy: i32,
        mode: DesktopMode,
        profile: MotionProfile,
    ) -> Result<(), String> {
        if matches!(mode, DesktopMode::Observe | DesktopMode::AssistPublicAx) {
            return Err("refused:mode_does_not_allow_drive_input".to_string());
        }
        if !target.x.is_finite() || !target.y.is_finite() {
            return Err("invalid_target_point".to_string());
        }
        if (dx == 0 && dy == 0) || dx.unsigned_abs() > 2000 || dy.unsigned_abs() > 2000 {
            return Err("invalid_scroll_delta".to_string());
        }
        if profile == MotionProfile::HighSpeedDirect && mode != DesktopMode::HighSpeedBench {
            return Err("refused:high_speed_direct_requires_opt_in_bench_mode".to_string());
        }
        if self.is_emergency_stopped() {
            return Err("refused:emergency_stop_active".to_string());
        }
        self.check_target(fence, target)?;
        self.glide(fence, target, profile)?;
        self.check_target(fence, target)?;
        self.check_fence(fence)?;
        self.backend.scroll(target, dx, dy, HYPERDIVE_SOURCE_TAG)
    }

    // Only the independent whole-computer session may request a change of owner.
    // Nothing is typed into the current app. The fallback is the system search UI,
    // verified before every input. An unexpected owner never inherits the old lease.
    pub fn switch_desktop_app(
        &self,
        fence: &OwnerFence,
        query: &str,
        mode: DesktopMode,
        goal: &str,
    ) -> Result<(ProcessIdentity, &'static str), String> {
        use crate::desktop_brain::check_mid_loop_open_app_risk;
        use crate::macos_driver::{
            dock_point, find_app_by_name, private_web_pid, spotlight_matches,
        };
        use studio_seams::task_guards::{guard_goal, GoalGuard};
        if private_web_pid() != 0
            || !matches!(mode, DesktopMode::DriveMouseOnly | DesktopMode::DriveMixed)
            || !crate::target_app::is_valid_app_target(query)
        {
            return Err("desktop_scope_invalid".into());
        }
        check_mid_loop_open_app_risk(query, "")?;
        let app = find_app_by_name(query)?;
        let path = std::path::Path::new(&app.path);
        let stem = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or_default();
        let exact = [&app.bundle_id[..], &app.name, stem]
            .iter()
            .any(|s| s.eq_ignore_ascii_case(query.trim()));
        if !exact
            || !path.is_absolute()
            || path.extension().is_none_or(|x| x != "app")
            || app.path.chars().any(char::is_control)
            || app.bundle_id.is_empty()
            || app.bundle_id == "com.agentkernel.studio.next.desktop"
        {
            return Err("desktop_app_identity_unknown".into());
        }
        check_mid_loop_open_app_risk(&app.bundle_id, "")?;
        check_mid_loop_open_app_risk(&app.name, "")?;
        if !matches!(
            guard_goal(&app.bundle_id, goal),
            GoalGuard::Ready {
                needs_saved_scene: false,
                ..
            }
        ) {
            return Err("desktop_app_needs_confirmation".into());
        }
        self.check_fence(fence)?;
        if app.bundle_id == fence.expected.bundle_id {
            return Err("desktop_app_already_focused".into());
        }
        let still_safe = || {
            if self.is_emergency_stopped()
                || self.needs_reobserve(fence)
                || self.epoch_and_human_seq() != (fence.expected.epoch, fence.expected.human_seq)
            {
                Err("app_switch_interrupted".to_string())
            } else {
                Ok(())
            }
        };
        let mut icon = dock_point(&app.path);
        if icon.is_none() {
            if let Some(edge) = crate::macos_driver::dock_reveal_point(&app.path) {
                self.glide(fence, edge, MotionProfile::SmoothGlide)?;
                // A moving or absent tile cannot be clicked. Re-resolve the same URL
                // on the actual Dock before using the regular click checks below.
                let until = std::time::Instant::now() + Duration::from_millis(1800);
                let mut previous: Option<DesktopLogicalPt> = None;
                while std::time::Instant::now() < until {
                    std::thread::sleep(Duration::from_millis(65));
                    self.check_fence(fence)?;
                    let current = dock_point(&app.path);
                    if let (Some(a), Some(b)) = (previous, current) {
                        if (a.x - b.x).abs() <= 1. && (a.y - b.y).abs() <= 1. {
                            icon = Some(b);
                            break;
                        }
                    }
                    previous = current;
                }
                if icon.is_none() {
                    return Err("dock_did_not_reveal".into());
                }
            }
        }
        let route = if let Some(mut point) = icon {
            self.glide(fence, point, MotionProfile::SmoothGlide)?;
            point = dock_point(&app.path).ok_or("dock_target_obscured")?;
            self.glide(fence, point, MotionProfile::SmoothGlide)?;
            self.check_fence(fence)?;
            let hit = dock_point(&app.path).ok_or("dock_target_obscured")?;
            if (hit.x - point.x).abs() > 1. || (hit.y - point.y).abs() > 1. {
                return Err("dock_target_moved".into());
            }
            self.check_fence(fence)?;
            self.send_click(0, point)?;
            "dock_click"
        } else {
            if mode != DesktopMode::DriveMixed
                || ![
                    "/Applications/",
                    "/System/Applications/",
                    "/System/Library/CoreServices/",
                ]
                .iter()
                .any(|s| app.path.starts_with(s))
            {
                return Err("application_not_on_dock".into());
            }
            self.hotkey(fence, "space", &["command".into()], mode)?;
            let wait_for = |expected: &str| -> Result<(), String> {
                for _ in 0..24 {
                    still_safe()?;
                    if spotlight_matches(expected) {
                        return Ok(());
                    }
                    std::thread::sleep(Duration::from_millis(50));
                }
                Err("desktop_spotlight_not_verified".into())
            };
            let mut text = String::new();
            for chunk in chunk_utf16_safe(&app.path, MAX_UNICODE_CHUNK_UTF16) {
                wait_for(&text)?;
                still_safe()?;
                self.backend.type_unicode(&chunk, HYPERDIVE_SOURCE_TAG)?;
                text.push_str(&chunk);
            }
            wait_for(&text)?;
            std::thread::sleep(Duration::from_millis(300));
            still_safe()?;
            if !spotlight_matches(&text) {
                return Err("desktop_search_mismatch".into());
            }
            self.send_stroke(36, "return")?;
            "spotlight_keyboard"
        };
        let until = std::time::Instant::now() + Duration::from_secs(7);
        while std::time::Instant::now() < until {
            still_safe()?;
            if let Some(mut owner) = self.backend.current_owner().filter(|w| {
                w.bundle_id == app.bundle_id
                    && w.is_valid_window()
                    && (app.running_pid <= 0 || w.pid == app.running_pid)
            }) {
                if find_app_by_name(&app.bundle_id)
                    .is_ok_and(|a| a.running_pid == owner.pid && a.path == app.path)
                {
                    owner.epoch = fence.expected.epoch;
                    owner.human_seq = fence.expected.human_seq;
                    self.check_fence(&OwnerFence::new(owner.clone())?)?;
                    return Ok((owner, route));
                }
            }
            std::thread::sleep(Duration::from_millis(75));
        }
        Err("desktop_target_not_front".into())
    }

    pub fn open_app(
        &self,
        fence: &OwnerFence,
        app_name: &str,
        mode: DesktopMode,
    ) -> Result<ProcessIdentity, String> {
        if matches!(mode, DesktopMode::Observe | DesktopMode::AssistPublicAx) {
            return Err("refused:mode_does_not_allow_drive_input".to_string());
        }
        let trimmed = app_name.trim();
        if trimmed.is_empty()
            || trimmed.len() > 128
            || trimmed.starts_with('-')
            || trimmed.contains('\0')
            || trimmed.contains('/')
            || trimmed.contains("..")
        {
            return Err("invalid_open_app_name".to_string());
        }
        if self.is_emergency_stopped() {
            return Err("refused:emergency_stop_active".to_string());
        }
        self.check_fence(fence)?;
        let mut identity = self.backend.open_app(trimmed)?;
        if self.is_emergency_stopped() {
            return Err("refused:emergency_stop_active".to_string());
        }
        let (epoch, human_seq) = self.epoch_and_human_seq();
        if epoch != fence.expected.epoch || human_seq != fence.expected.human_seq {
            return Err("refused:safety_state_changed_during_open_app".to_string());
        }
        identity.epoch = epoch;
        identity.human_seq = human_seq;
        Ok(identity)
    }

    /// Best-effort host HID cleanup for orphan child processes killed mid-drag or mid-hotkey.
    pub fn clear_orphan_hid_state(&self) {
        let _ = self.backend.set_modifiers(0, HYPERDIVE_SOURCE_TAG);
        if let Some(pt) = self.backend.current_pointer() {
            self.record_synthetic_pt(pt);
            for button in [0u8, 1u8, 2u8] {
                let _ = self.backend.mouse_up(button, pt, HYPERDIVE_SOURCE_TAG);
            }
        }
    }

    pub fn hid_key_down(
        &self,
        fence: &OwnerFence,
        key: &str,
        flags: u64,
        mode: DesktopMode,
    ) -> Result<(), String> {
        if matches!(
            mode,
            DesktopMode::Observe | DesktopMode::AssistPublicAx | DesktopMode::DriveMouseOnly
        ) {
            return Err("refused:mode_does_not_allow_keyboard_input".to_string());
        }
        let code = map_key_code(key).ok_or_else(|| format!("unknown_key:{key}"))?;
        self.check_fence(fence)?;
        self.backend.validate_keyboard(&fence.expected)?;
        if flags != 0 {
            self.backend.set_modifiers(flags, HYPERDIVE_SOURCE_TAG)?;
        }
        let ticket_id = self.issue_ticket(KeyOrButton::Key {
            key_code: code,
            label: key.to_string(),
        })?;
        if let Err(err) = self.backend.key_down(code, HYPERDIVE_SOURCE_TAG) {
            self.set_ticket_state(ticket_id, ReleaseState::Uncertain);
            return Err(err);
        }
        self.set_ticket_state(ticket_id, ReleaseState::Held);
        Ok(())
    }

    pub fn hid_key_up(&self, key: &str, flags: u64) -> Result<(), String> {
        let code = map_key_code(key).ok_or_else(|| format!("unknown_key:{key}"))?;
        let res = self.backend.key_up(code, HYPERDIVE_SOURCE_TAG);
        let _ = self.backend.set_modifiers(flags, HYPERDIVE_SOURCE_TAG);
        if let Ok(mut s) = self.state.lock() {
            for t in s.tickets.iter_mut().rev() {
                if t.state != ReleaseState::VerifiedUp
                    && matches!(&t.control, KeyOrButton::Key { key_code, .. } if *key_code == code)
                {
                    t.state = if res.is_ok() {
                        ReleaseState::VerifiedUp
                    } else {
                        ReleaseState::Uncertain
                    };
                    break;
                }
            }
        }
        res
    }

    pub fn hid_mouse_down(
        &self,
        fence: &OwnerFence,
        button: u8,
        mode: DesktopMode,
    ) -> Result<(), String> {
        if matches!(mode, DesktopMode::Observe | DesktopMode::AssistPublicAx) {
            return Err("refused:mode_does_not_allow_drive_input".to_string());
        }
        self.check_fence(fence)?;
        let pt = self
            .backend
            .current_pointer()
            .unwrap_or(DesktopLogicalPt { x: 0.0, y: 0.0 });
        self.record_synthetic_pt(pt);
        let ticket_id = self.issue_ticket(KeyOrButton::MouseButton {
            button,
            pressed_at: pt,
        })?;
        if let Err(err) = self.backend.mouse_down(button, pt, HYPERDIVE_SOURCE_TAG) {
            self.set_ticket_state(ticket_id, ReleaseState::Uncertain);
            return Err(err);
        }
        self.set_ticket_state(ticket_id, ReleaseState::Held);
        Ok(())
    }

    pub fn hid_mouse_up(&self, button: u8) -> Result<(), String> {
        let pt = self
            .backend
            .current_pointer()
            .unwrap_or(DesktopLogicalPt { x: 0.0, y: 0.0 });
        self.record_synthetic_pt(pt);
        let res = self.backend.mouse_up(button, pt, HYPERDIVE_SOURCE_TAG);
        if let Ok(mut s) = self.state.lock() {
            for t in s.tickets.iter_mut().rev() {
                if t.state != ReleaseState::VerifiedUp
                    && matches!(&t.control, KeyOrButton::MouseButton { button: b, .. } if *b == button)
                {
                    t.state = if res.is_ok() {
                        ReleaseState::VerifiedUp
                    } else {
                        ReleaseState::Uncertain
                    };
                    break;
                }
            }
        }
        res
    }

    pub fn hid_mouse_delta(
        &self,
        fence: &OwnerFence,
        dx: i64,
        dy: i64,
        buttons_mask: i32,
        flags: u64,
        mode: DesktopMode,
    ) -> Result<(), String> {
        if matches!(mode, DesktopMode::Observe | DesktopMode::AssistPublicAx) {
            return Err("refused:mode_does_not_allow_drive_input".to_string());
        }
        self.check_fence(fence)?;
        self.backend
            .mouse_delta(dx, dy, buttons_mask, flags, HYPERDIVE_SOURCE_TAG)
    }

    pub fn release_all(&self) -> ReleaseReport {
        let pending: Vec<ReleaseTicket> = {
            let Ok(mut s) = self.state.lock() else {
                return ReleaseReport {
                    attempted: 0,
                    verified_up: 0,
                    uncertain: 0,
                };
            };
            s.tickets
                .iter_mut()
                .filter(|t| t.state != ReleaseState::VerifiedUp)
                .map(|t| {
                    t.state = ReleaseState::ReleaseRequested;
                    t.clone()
                })
                .collect()
        };

        let mut verified_up = 0usize;
        let mut uncertain = 0usize;
        for ticket in pending.iter().rev() {
            let ok = match &ticket.control {
                KeyOrButton::MouseButton { button, pressed_at } => {
                    if self.yielding_to_user() {
                        let pt = self.backend.current_pointer().unwrap_or(*pressed_at);
                        self.backend
                            .mouse_up(*button, pt, HYPERDIVE_SOURCE_TAG)
                            .is_ok()
                    } else {
                        self.record_synthetic_pt(*pressed_at);
                        let moved = self
                            .backend
                            .move_pointer(*pressed_at, HYPERDIVE_SOURCE_TAG)
                            .is_ok();
                        let up = self
                            .backend
                            .mouse_up(*button, *pressed_at, HYPERDIVE_SOURCE_TAG)
                            .is_ok();
                        moved && up
                    }
                }
                KeyOrButton::Key { key_code, .. } => {
                    self.backend.key_up(*key_code, HYPERDIVE_SOURCE_TAG).is_ok()
                }
                KeyOrButton::Modifier { .. } => {
                    self.backend.set_modifiers(0, HYPERDIVE_SOURCE_TAG).is_ok()
                }
            };
            if ok {
                verified_up += 1;
                self.set_ticket_state(ticket.ticket_id, ReleaseState::VerifiedUp);
            } else {
                uncertain += 1;
                self.set_ticket_state(ticket.ticket_id, ReleaseState::Uncertain);
            }
        }
        ReleaseReport {
            attempted: pending.len(),
            verified_up,
            uncertain,
        }
    }
}

fn map_key_code(key: &str) -> Option<u16> {
    match key.to_ascii_lowercase().as_str() {
        "a" => Some(0),
        "s" => Some(1),
        "d" => Some(2),
        "f" => Some(3),
        "h" => Some(4),
        "g" => Some(5),
        "z" => Some(6),
        "x" => Some(7),
        "c" => Some(8),
        "v" => Some(9),
        "b" => Some(11),
        "q" => Some(12),
        "w" => Some(13),
        "e" => Some(14),
        "r" => Some(15),
        "y" => Some(16),
        "t" => Some(17),
        "1" => Some(18),
        "2" => Some(19),
        "3" => Some(20),
        "4" => Some(21),
        "6" => Some(22),
        "5" => Some(23),
        "=" => Some(24),
        "9" => Some(25),
        "7" => Some(26),
        "-" => Some(27),
        "8" => Some(28),
        "0" => Some(29),
        "]" => Some(30),
        "o" => Some(31),
        "u" => Some(32),
        "[" => Some(33),
        "i" => Some(34),
        "p" => Some(35),
        "return" | "enter" => Some(36),
        "l" => Some(37),
        "j" => Some(38),
        "'" => Some(39),
        "k" => Some(40),
        ";" => Some(41),
        "\\" => Some(42),
        "," => Some(43),
        "/" => Some(44),
        "n" => Some(45),
        "m" => Some(46),
        "." => Some(47),
        "tab" => Some(48),
        "space" => Some(49),
        "`" => Some(50),
        "backspace" => Some(51),
        "escape" | "esc" => Some(53),
        "command" | "cmd" | "meta" => Some(55),
        "shift" => Some(56),
        "option" | "alt" => Some(58),
        "control" | "ctrl" => Some(59),
        "f5" => Some(96),
        "f6" => Some(97),
        "f7" => Some(98),
        "f3" => Some(99),
        "f8" => Some(100),
        "f9" => Some(101),
        "f11" => Some(103),
        "f10" => Some(109),
        "f12" => Some(111),
        "home" => Some(115),
        "pageup" => Some(116),
        "delete" => Some(117),
        "f4" => Some(118),
        "end" => Some(119),
        "f2" => Some(120),
        "pagedown" => Some(121),
        "f1" => Some(122),
        "left" => Some(123),
        "right" => Some(124),
        "down" => Some(125),
        "up" => Some(126),
        _ => None,
    }
}

pub(crate) fn map_modifier_flag(modifier: &str) -> Option<u64> {
    match modifier.to_ascii_lowercase().as_str() {
        "command" | "cmd" | "meta" => Some(0x0010_0000),
        "shift" => Some(0x0002_0000),
        "option" | "alt" => Some(0x0008_0000),
        "control" | "ctrl" => Some(0x0004_0000),
        _ => None,
    }
}

pub fn is_modifier_key_name(key: &str) -> bool {
    map_modifier_flag(key.trim()).is_some()
}

pub fn modifier_flags_for_keys(keys: &[String]) -> u64 {
    let mut mask = 0u64;
    for key in keys {
        if let Some(bit) = map_modifier_flag(key.trim()) {
            mask |= bit;
        }
    }
    mask
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(all(test, target_os = "macos"))]
mod return_checks {
    use super::*;
    use crate::macos_driver::{self, MacosInputBackend};
    use crate::safety_watch::{MacosEventSource, SafetyWatch};
    use std::time::Instant;

    // Manual fixtures use only two empty native windows. No page, account,
    // model or task is involved. They must not run in normal CI.
    fn blue() -> ProcessIdentity {
        let p = macos_driver::front_window_identity().unwrap();
        assert_eq!(p.bundle_id, "org.aks.temporary.blue");
        p
    }

    #[test]
    #[ignore = "requires the two empty native fixture windows and keyboard/mouse access"]
    fn original_window_after_yield() {
        let _lease = foreground_lease().unwrap();
        let owner = blue();
        let mut fence = OwnerFence::new(owner.clone()).unwrap();
        let input = Arc::new(
            InputController::new(
                MacosInputBackend,
                InputSafetyConfig::default(),
                Arc::new(DirectEStopController::new(1)),
            )
            .with_desktop_return(true),
        );
        let _watch =
            SafetyWatch::start(input.clone(), MacosEventSource::default(), |_| {}).unwrap();
        let t = Instant::now();
        eprintln!("ready_for_switch window={}", owner.window_id);
        while t.elapsed() < Duration::from_secs(10) {
            if macos_driver::front_window_identity()
                .is_some_and(|p| p.bundle_id == "org.aks.temporary.mint")
                && input.needs_reobserve(&fence)
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(40));
        }
        assert!(input.needs_reobserve(&fence));
        assert_eq!(
            macos_driver::front_window_identity().unwrap().bundle_id,
            "org.aks.temporary.mint"
        );
        let switched = Instant::now();
        let mut reused = owner.clone();
        reused.start_time_us += 1;
        assert!(input.backend().return_dock_target(&reused).is_err());
        let mut wrong = owner.clone();
        wrong.window_id = u32::MAX;
        assert!(input.backend().return_dock_target(&wrong).is_err());
        let mut clicks = 0;
        input
            .wait_for_visual_return(
                &mut fence,
                Duration::from_secs(9),
                0.,
                DesktopMode::DriveMixed,
                |kind, data| {
                    assert_eq!(kind, "desktop_return_click");
                    assert_eq!(data["window_id"], owner.window_id);
                    assert!(switched.elapsed() >= Duration::from_millis(900));
                    clicks += 1;
                    Ok(())
                },
            )
            .unwrap();
        assert_eq!(clicks, 1);
        assert_eq!(input.active_ticket_count(), 0);
        assert!(fence.expected.human_seq > owner.human_seq);
        assert_eq!(owner.window_id, blue().window_id);
        eprintln!(
            "same_window={} after_switch_ms={} clicks={clicks}",
            owner.window_id,
            switched.elapsed().as_millis()
        );
    }

    #[test]
    #[ignore = "counts only Escape in a foreground blank fixture"]
    fn escape_press_counts() {
        let _lease = foreground_lease().unwrap();
        let first = blue();
        let input = InputController::new(
            MacosInputBackend,
            InputSafetyConfig::default(),
            Arc::new(DirectEStopController::new(1)),
        );
        macos_driver::start_event_tap().unwrap();
        macos_driver::drain_physical_events();
        eprintln!("ready_for_escape");
        let count = std::env::var("AKS_EXPECT_ESC")
            .unwrap()
            .parse::<usize>()
            .unwrap();
        let t = Instant::now();
        let mut seen = 0;
        while t.elapsed() < Duration::from_secs(4) {
            for (event, ts) in macos_driver::drain_physical_events() {
                if matches!(event, PhysicalEvent::EscapeKeyDown { .. }) {
                    seen += 1;
                    input.observe_physical_event(event, ts);
                    assert_eq!(input.is_emergency_stopped(), seen == 2);
                }
            }
            if seen >= count {
                std::thread::sleep(Duration::from_millis(180));
                seen += macos_driver::drain_physical_events()
                    .iter()
                    .filter(|(e, _)| matches!(e, PhysicalEvent::EscapeKeyDown { .. }))
                    .count();
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        macos_driver::stop_event_tap();
        assert_eq!(first.window_id, blue().window_id);
        eprintln!("escapes={seen} stopped={}", input.is_emergency_stopped());
        assert_eq!(seen, count);
        assert_eq!(input.is_emergency_stopped(), count == 2);
    }
}
