use crate::combo::{ComboExecutionReport, ComboSequence, ComboTrackOp, HeldStateSnapshot};
use crate::input_controller::{
    is_modifier_key_name, modifier_flags_for_keys, InputBackend, InputController,
};
use crate::process_identity::OwnerFence;
use std::collections::BTreeSet;
use std::sync::Mutex;
use std::time::{Duration, Instant};
use studio_seams::DesktopMode;

/// Abstract HID injection backend so both fenced `InputController` execution and deterministic
/// hermetic recording tests run through the exact same 120Hz timeline scheduler.
pub trait HidBackend: Send + Sync {
    fn key_down(&self, key: &str, flags: u64) -> Result<(), String>;
    fn key_up(&self, key: &str, flags: u64) -> Result<(), String>;
    fn mouse_down(&self, button: &str, flags: u64) -> Result<(), String>;
    fn mouse_up(&self, button: &str, flags: u64) -> Result<(), String>;
    fn mouse_delta(&self, dx: i64, dy: i64, buttons_mask: i32, flags: u64) -> Result<(), String>;
}

/// Fenced HID backend backed by `studio-next`'s `InputController` + `OwnerFence` + E-Stop.
/// Every event is checked against the active owner fence, tagged with `HYPERDIVE_SOURCE_TAG`,
/// and tracked for zero-stuck-key `release_all` cleanup.
pub struct StudioHidBackend<'a, B: InputBackend> {
    input: &'a InputController<B>,
    fence: &'a OwnerFence,
    mode: DesktopMode,
}

impl<B: InputBackend> std::fmt::Debug for StudioHidBackend<'_, B> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StudioHidBackend")
            .field("mode", &self.mode)
            .finish_non_exhaustive()
    }
}

impl<'a, B: InputBackend> StudioHidBackend<'a, B> {
    pub fn new(input: &'a InputController<B>, fence: &'a OwnerFence, mode: DesktopMode) -> Self {
        Self { input, fence, mode }
    }
}

impl<B: InputBackend> HidBackend for StudioHidBackend<'_, B> {
    fn key_down(&self, key: &str, flags: u64) -> Result<(), String> {
        self.input.hid_key_down(self.fence, key, flags, self.mode)
    }

    fn key_up(&self, key: &str, flags: u64) -> Result<(), String> {
        self.input.hid_key_up(key, flags)
    }

    fn mouse_down(&self, button: &str, _flags: u64) -> Result<(), String> {
        self.input
            .hid_mouse_down(self.fence, mouse_button_code(button), self.mode)
    }

    fn mouse_up(&self, button: &str, _flags: u64) -> Result<(), String> {
        self.input.hid_mouse_up(mouse_button_code(button))
    }

    fn mouse_delta(&self, dx: i64, dy: i64, buttons_mask: i32, flags: u64) -> Result<(), String> {
        self.input
            .hid_mouse_delta(self.fence, dx, dy, buttons_mask, flags, self.mode)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecordedHidEvent {
    KeyDown {
        key: String,
        at_us: u64,
    },
    KeyUp {
        key: String,
        at_us: u64,
    },
    MouseDown {
        button: String,
        at_us: u64,
    },
    MouseUp {
        button: String,
        at_us: u64,
    },
    MouseDelta {
        dx: i64,
        dy: i64,
        buttons_mask: i32,
        at_us: u64,
    },
}

#[derive(Debug)]
pub struct RecordingHidBackend {
    t0: Instant,
    pub events: Mutex<Vec<RecordedHidEvent>>,
}

impl Default for RecordingHidBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl RecordingHidBackend {
    pub fn new() -> Self {
        Self {
            t0: Instant::now(),
            events: Mutex::new(Vec::new()),
        }
    }

    pub fn snapshot(&self) -> Vec<RecordedHidEvent> {
        self.events
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }
}

impl HidBackend for RecordingHidBackend {
    fn key_down(&self, key: &str, _flags: u64) -> Result<(), String> {
        let at_us = self.t0.elapsed().as_micros() as u64;
        self.events
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(RecordedHidEvent::KeyDown {
                key: key.to_ascii_lowercase(),
                at_us,
            });
        Ok(())
    }

    fn key_up(&self, key: &str, _flags: u64) -> Result<(), String> {
        let at_us = self.t0.elapsed().as_micros() as u64;
        self.events
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(RecordedHidEvent::KeyUp {
                key: key.to_ascii_lowercase(),
                at_us,
            });
        Ok(())
    }

    fn mouse_down(&self, button: &str, _flags: u64) -> Result<(), String> {
        let at_us = self.t0.elapsed().as_micros() as u64;
        self.events
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(RecordedHidEvent::MouseDown {
                button: normalize_mouse_button(Some(button)),
                at_us,
            });
        Ok(())
    }

    fn mouse_up(&self, button: &str, _flags: u64) -> Result<(), String> {
        let at_us = self.t0.elapsed().as_micros() as u64;
        self.events
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(RecordedHidEvent::MouseUp {
                button: normalize_mouse_button(Some(button)),
                at_us,
            });
        Ok(())
    }

    fn mouse_delta(&self, dx: i64, dy: i64, buttons_mask: i32, _flags: u64) -> Result<(), String> {
        let at_us = self.t0.elapsed().as_micros() as u64;
        self.events
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(RecordedHidEvent::MouseDelta {
                dx,
                dy,
                buttons_mask,
                at_us,
            });
        Ok(())
    }
}

pub fn normalize_mouse_button(button: Option<&str>) -> String {
    match button
        .unwrap_or("left")
        .trim()
        .to_ascii_lowercase()
        .as_str()
    {
        "right" | "rmb" => "right".to_string(),
        "middle" | "center" | "mmb" => "middle".to_string(),
        _ => "left".to_string(),
    }
}

pub fn mouse_button_code(button: &str) -> u8 {
    match normalize_mouse_button(Some(button)).as_str() {
        "right" => 1,
        "middle" => 2,
        _ => 0,
    }
}

#[derive(Debug, Default)]
struct HeldStateInner {
    keys: BTreeSet<String>,
    mouse_buttons: BTreeSet<String>,
}

impl HeldStateInner {
    fn snapshot(&self) -> HeldStateSnapshot {
        HeldStateSnapshot {
            keys: self.keys.iter().cloned().collect(),
            mouse_buttons: self.mouse_buttons.iter().cloned().collect(),
        }
    }

    fn current_flags(&self) -> u64 {
        let list: Vec<String> = self.keys.iter().cloned().collect();
        modifier_flags_for_keys(&list)
    }

    fn current_mouse_mask(&self) -> i32 {
        let mut mask = 0;
        if self.mouse_buttons.contains("left") {
            mask |= 1;
        }
        if self.mouse_buttons.contains("right") {
            mask |= 2;
        }
        if self.mouse_buttons.contains("middle") {
            mask |= 4;
        }
        mask
    }
}

pub struct HidScheduler<'a> {
    backend: Box<dyn HidBackend + 'a>,
    held: Mutex<HeldStateInner>,
}

impl std::fmt::Debug for HidScheduler<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HidScheduler").finish_non_exhaustive()
    }
}

struct ReleaseAllGuard<'a, 'b>(&'a HidScheduler<'b>);

impl Drop for ReleaseAllGuard<'_, '_> {
    fn drop(&mut self) {
        self.0.release_all();
    }
}

impl<'a> HidScheduler<'a> {
    pub fn with_backend(backend: Box<dyn HidBackend + 'a>) -> Self {
        Self {
            backend,
            held: Mutex::new(HeldStateInner::default()),
        }
    }

    pub fn for_studio<B: InputBackend + 'a>(
        input: &'a InputController<B>,
        fence: &'a OwnerFence,
        mode: DesktopMode,
    ) -> Self {
        Self::with_backend(Box::new(StudioHidBackend::new(input, fence, mode)))
    }

    pub fn held_snapshot(&self) -> HeldStateSnapshot {
        self.held
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .snapshot()
    }

    pub fn press_key_down(&self, key: &str) -> Result<(), String> {
        let norm = key.trim().to_ascii_lowercase();
        let mut held = self.held.lock().unwrap_or_else(|e| e.into_inner());
        let inserted = held.keys.insert(norm.clone());
        if let Err(e) = self.backend.key_down(&norm, held.current_flags()) {
            if inserted {
                held.keys.remove(&norm);
            }
            return Err(e);
        }
        Ok(())
    }

    pub fn release_key(&self, key: &str) -> Result<(), String> {
        let norm = key.trim().to_ascii_lowercase();
        let mut held = self.held.lock().unwrap_or_else(|e| e.into_inner());
        let existed = held.keys.remove(&norm);
        if let Err(e) = self.backend.key_up(&norm, held.current_flags()) {
            if existed {
                held.keys.insert(norm);
            }
            return Err(e);
        }
        Ok(())
    }

    pub fn press_keys_combo(&self, keys: &[String]) -> Result<(), String> {
        if keys.is_empty() {
            return Err("press_keys requires at least one key".into());
        }
        let mut mods = Vec::new();
        let mut primaries = Vec::new();
        for k in keys {
            let norm = k.trim().to_ascii_lowercase();
            if is_modifier_key_name(&norm) {
                mods.push(norm);
            } else {
                primaries.push(norm);
            }
        }
        let mut pushed = Vec::new();
        let result = (|| {
            for key in &mods {
                self.press_key_down(key)?;
                pushed.push(key);
            }
            if primaries.is_empty() {
                std::thread::sleep(Duration::from_millis(12));
            }
            for key in &primaries {
                self.press_key_down(key)?;
                std::thread::sleep(Duration::from_millis(8));
                self.release_key(key)?;
            }
            Ok(())
        })();
        let mut released = Ok(());
        for key in pushed.into_iter().rev() {
            released = released.and(self.release_key(key));
        }
        result.and(released)
    }

    pub fn press_mouse_down(&self, button: Option<&str>) -> Result<(), String> {
        let btn = normalize_mouse_button(button);
        let mut held = self.held.lock().unwrap_or_else(|e| e.into_inner());
        self.backend.mouse_down(&btn, held.current_flags())?;
        held.mouse_buttons.insert(btn);
        Ok(())
    }

    pub fn release_mouse(&self, button: Option<&str>) -> Result<(), String> {
        let btn = normalize_mouse_button(button);
        let mut held = self.held.lock().unwrap_or_else(|e| e.into_inner());
        self.backend.mouse_up(&btn, held.current_flags())?;
        held.mouse_buttons.remove(&btn);
        Ok(())
    }

    /// Releases every held mouse button and key in reverse order; failed releases stay retryable.
    pub fn release_all(&self) -> HeldStateSnapshot {
        let mut held = self.held.lock().unwrap_or_else(|e| e.into_inner());
        for button in held.mouse_buttons.clone().into_iter().rev() {
            if self.backend.mouse_up(&button, 0).is_ok() {
                held.mouse_buttons.remove(&button);
            }
        }
        for key in held.keys.clone().into_iter().rev() {
            if self.backend.key_up(&key, 0).is_ok() {
                held.keys.remove(&key);
            }
        }
        held.snapshot()
    }

    /// Computes exact zero-drift per-tick integer mouse deltas over `steps` frames.
    pub fn plan_delta_ticks(
        dx: f64,
        dy: f64,
        steps: usize,
        easing: Option<&str>,
    ) -> Vec<(i64, i64)> {
        let n = steps.max(1);
        let ease_out = easing
            .unwrap_or("linear")
            .trim()
            .eq_ignore_ascii_case("ease_out");
        let smooth = easing
            .unwrap_or("linear")
            .trim()
            .eq_ignore_ascii_case("smooth");

        let mut out = Vec::with_capacity(n);
        let mut emitted_x: i64 = 0;
        let mut emitted_y: i64 = 0;
        let target_x = dx.round() as i64;
        let target_y = dy.round() as i64;

        for i in 1..=n {
            let t = i as f64 / n as f64;
            let weight = if i == n {
                1.0
            } else if ease_out {
                1.0 - (1.0 - t).powi(2)
            } else if smooth {
                t * t * (3.0 - 2.0 * t)
            } else {
                t
            };
            let desired_x = if i == n {
                target_x
            } else {
                (dx * weight).round() as i64
            };
            let desired_y = if i == n {
                target_y
            } else {
                (dy * weight).round() as i64
            };
            let step_x = desired_x - emitted_x;
            let step_y = desired_y - emitted_y;
            emitted_x = desired_x;
            emitted_y = desired_y;
            out.push((step_x, step_y));
        }
        out
    }

    pub fn run_mouse_delta_sweep(
        &self,
        dx: f64,
        dy: f64,
        duration_ms: u64,
        easing: Option<&str>,
        estop_check: &dyn Fn() -> bool,
    ) -> Result<usize, String> {
        let tick_ms = 8.333_333_f64;
        let steps = if duration_ms <= 8 {
            1usize
        } else {
            ((duration_ms as f64 / tick_ms).round() as usize).clamp(1, 720)
        };
        let deltas = Self::plan_delta_ticks(dx, dy, steps, easing);
        let start = Instant::now();
        for (idx, (sx, sy)) in deltas.iter().enumerate() {
            if estop_check() {
                self.release_all();
                return Err("emergency_stop_during_mouse_delta_sweep".into());
            }
            let target_us = ((idx as f64) * (duration_ms as f64 * 1000.0) / (deltas.len() as f64))
                .round() as u64;
            let now_us = start.elapsed().as_micros() as u64;
            if target_us > now_us {
                std::thread::sleep(Duration::from_micros(target_us - now_us));
            }
            let (mask, flags) = {
                let g = self.held.lock().unwrap_or_else(|e| e.into_inner());
                (g.current_mouse_mask(), g.current_flags())
            };
            if *sx != 0 || *sy != 0 || deltas.len() == 1 {
                self.backend.mouse_delta(*sx, *sy, mask, flags)?;
            }
        }
        Ok(deltas.len())
    }

    /// Executes an overlapping multi-track keyboard + mouse + 3D delta combo sequence
    /// using a sorted micro-event timeline. Always cleans up held state via RAII guard.
    pub fn run_combo(
        &self,
        combo: &ComboSequence,
        estop_check: &dyn Fn() -> bool,
    ) -> ComboExecutionReport {
        #[derive(Clone)]
        enum ExpandedOp {
            KeyDown(String),
            KeyUp(String),
            MouseDown(String),
            MouseUp(String),
            MouseDelta(i64, i64),
            ReleaseAll,
        }
        struct ScheduledItem {
            at_us: u64,
            order: usize,
            op: ExpandedOp,
        }

        let _guard = ReleaseAllGuard(self);
        let tick_hz = combo.tick_hz.clamp(30, 240);
        let tick_us = 1_000_000.0 / f64::from(tick_hz);
        let max_total_us = combo.max_total_ms.clamp(50, 15_000) * 1000;

        let mut items: Vec<ScheduledItem> = Vec::new();
        let mut seq = 0usize;
        for ev in &combo.events {
            let base_us = ev.at_ms.saturating_mul(1000);
            if base_us > max_total_us {
                continue;
            }
            match &ev.action {
                ComboTrackOp::KeyDown { key } => {
                    items.push(ScheduledItem {
                        at_us: base_us,
                        order: seq,
                        op: ExpandedOp::KeyDown(key.clone()),
                    });
                    seq += 1;
                }
                ComboTrackOp::KeyUp { key } => {
                    items.push(ScheduledItem {
                        at_us: base_us,
                        order: seq,
                        op: ExpandedOp::KeyUp(key.clone()),
                    });
                    seq += 1;
                }
                ComboTrackOp::KeyTap { key, hold_ms } => {
                    let hold_us = hold_ms.unwrap_or(30).clamp(6, 1000) * 1000;
                    items.push(ScheduledItem {
                        at_us: base_us,
                        order: seq,
                        op: ExpandedOp::KeyDown(key.clone()),
                    });
                    seq += 1;
                    items.push(ScheduledItem {
                        at_us: (base_us + hold_us).min(max_total_us),
                        order: seq,
                        op: ExpandedOp::KeyUp(key.clone()),
                    });
                    seq += 1;
                }
                ComboTrackOp::MouseDown { button } => {
                    items.push(ScheduledItem {
                        at_us: base_us,
                        order: seq,
                        op: ExpandedOp::MouseDown(normalize_mouse_button(button.as_deref())),
                    });
                    seq += 1;
                }
                ComboTrackOp::MouseUp { button } => {
                    items.push(ScheduledItem {
                        at_us: base_us,
                        order: seq,
                        op: ExpandedOp::MouseUp(normalize_mouse_button(button.as_deref())),
                    });
                    seq += 1;
                }
                ComboTrackOp::MouseBurst {
                    button,
                    count,
                    interval_ms,
                    hold_ms,
                } => {
                    let btn = normalize_mouse_button(button.as_deref());
                    let cnt = (*count).clamp(1, 50);
                    let interval_us = (*interval_ms).max(15) * 1000;
                    let hold_us = hold_ms.unwrap_or(24).clamp(6, 1000) * 1000;
                    for i in 0..cnt {
                        let down_us = base_us + u64::from(i) * interval_us;
                        if down_us > max_total_us {
                            break;
                        }
                        let up_us = (down_us + hold_us).min(max_total_us);
                        items.push(ScheduledItem {
                            at_us: down_us,
                            order: seq,
                            op: ExpandedOp::MouseDown(btn.clone()),
                        });
                        seq += 1;
                        items.push(ScheduledItem {
                            at_us: up_us,
                            order: seq,
                            op: ExpandedOp::MouseUp(btn.clone()),
                        });
                        seq += 1;
                    }
                }
                ComboTrackOp::MouseDelta {
                    dx,
                    dy,
                    duration_ms,
                    easing,
                } => {
                    let dur_us = (*duration_ms).max(1) * 1000;
                    let steps = ((dur_us as f64 / tick_us).round() as usize).clamp(1, 720);
                    let ticks = Self::plan_delta_ticks(*dx, *dy, steps, easing.as_deref());
                    for (idx, (sx, sy)) in ticks.iter().enumerate() {
                        if *sx == 0 && *sy == 0 && ticks.len() > 1 {
                            continue;
                        }
                        let t_us = base_us + ((idx as u64) * dur_us) / (ticks.len() as u64);
                        if t_us <= max_total_us {
                            items.push(ScheduledItem {
                                at_us: t_us,
                                order: seq,
                                op: ExpandedOp::MouseDelta(*sx, *sy),
                            });
                            seq += 1;
                        }
                    }
                }
                ComboTrackOp::ReleaseAll => {
                    items.push(ScheduledItem {
                        at_us: base_us,
                        order: seq,
                        op: ExpandedOp::ReleaseAll,
                    });
                    seq += 1;
                }
            }
        }

        items.sort_by_key(|it| (it.at_us, it.order));

        let t0 = Instant::now();
        let mut emitted = 0usize;
        let mut jitters_ms: Vec<f64> = Vec::with_capacity(items.len());
        let mut aborted = false;
        let mut abort_reason: Option<String> = None;

        for item in items {
            if estop_check() {
                aborted = true;
                abort_reason = Some("emergency_stop_during_combo".into());
                break;
            }
            let elapsed_us = t0.elapsed().as_micros() as u64;
            if item.at_us > elapsed_us {
                let wait_us = item.at_us - elapsed_us;
                if wait_us > 1500 {
                    std::thread::sleep(Duration::from_micros(wait_us - 1000));
                }
                while (t0.elapsed().as_micros() as u64) < item.at_us {
                    if estop_check() {
                        aborted = true;
                        abort_reason = Some("emergency_stop_while_waiting".into());
                        break;
                    }
                    std::hint::spin_loop();
                }
                if aborted {
                    break;
                }
            }
            let actual_us = t0.elapsed().as_micros() as f64;
            jitters_ms.push((actual_us - item.at_us as f64).abs() / 1000.0);

            let res = match item.op {
                ExpandedOp::KeyDown(k) => self.press_key_down(&k),
                ExpandedOp::KeyUp(k) => self.release_key(&k),
                ExpandedOp::MouseDown(b) => self.press_mouse_down(Some(&b)),
                ExpandedOp::MouseUp(b) => self.release_mouse(Some(&b)),
                ExpandedOp::MouseDelta(dx, dy) => {
                    let (mask, flags) = {
                        let g = self.held.lock().unwrap_or_else(|e| e.into_inner());
                        (g.current_mouse_mask(), g.current_flags())
                    };
                    self.backend.mouse_delta(dx, dy, mask, flags)
                }
                ExpandedOp::ReleaseAll => {
                    self.release_all();
                    Ok(())
                }
            };
            if let Err(err) = res {
                aborted = true;
                abort_reason = Some(err);
                break;
            }
            emitted += 1;
        }

        let held_after = self.release_all();
        jitters_ms.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let p50 = if jitters_ms.is_empty() {
            0.0
        } else {
            jitters_ms[jitters_ms.len() / 2]
        };
        let p95 = if jitters_ms.is_empty() {
            0.0
        } else {
            let idx = ((jitters_ms.len() as f64 * 0.95).floor() as usize)
                .min(jitters_ms.len().saturating_sub(1));
            jitters_ms[idx]
        };

        ComboExecutionReport {
            ok: !aborted,
            combo_name: combo.name.clone(),
            events_emitted: emitted,
            elapsed_ms: t0.elapsed().as_secs_f64() * 1000.0,
            jitter_p50_ms: p50,
            jitter_p95_ms: p95,
            aborted,
            abort_reason,
            held_after,
        }
    }
}
