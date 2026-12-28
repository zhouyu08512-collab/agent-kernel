use crate::input_controller::{InputBackend, InputController};
use crate::metal_driver::{
    metal_sck_track_patch, OpticalFlowReport, PatchTrackReport, SckSessionGuard,
};
use crate::process_identity::OwnerFence;
use serde::{Deserialize, Serialize};
use std::time::Duration;
use studio_seams::{DesktopLogicalPt, DesktopMode};

/// Damped zero-overshoot 60Hz local visual servoing controller for continuous slider,
/// timeline scrubbing, and canvas drag micro-actions.
#[derive(Debug, Clone)]
pub struct VisualServoController {
    kp: f64,
    kd: f64,
    max_step_px: f64,
    tolerance_px: f64,
    prev_error: (f64, f64),
}

impl Default for VisualServoController {
    fn default() -> Self {
        Self {
            kp: 0.58,
            kd: 0.14,
            max_step_px: 48.0,
            tolerance_px: 1.0,
            prev_error: (0.0, 0.0),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ServoSimulationSummary {
    pub steps: usize,
    pub final_pos: (f64, f64),
    pub max_overshoot_px: f64,
    pub settled: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ServoDragReport {
    pub ok: bool,
    pub steps: usize,
    pub final_pos: (f64, f64),
    pub settled: bool,
    pub used_metal_feedback: bool,
    pub aborted_reason: Option<String>,
}

impl VisualServoController {
    pub fn new(kp: f64, kd: f64, max_step_px: f64, tolerance_px: f64) -> Self {
        Self {
            kp,
            kd,
            max_step_px,
            tolerance_px,
            prev_error: (0.0, 0.0),
        }
    }

    pub fn reset(&mut self) {
        self.prev_error = (0.0, 0.0);
    }

    /// Computes a single 16.6ms (60Hz) pointer delta with optional velocity damping
    /// and strict monotonic anti-overshoot clamping.
    pub fn step(
        &mut self,
        current: (f64, f64),
        target: (f64, f64),
        observed_flow: Option<&OpticalFlowReport>,
    ) -> ((f64, f64), bool) {
        if !current.0.is_finite()
            || !current.1.is_finite()
            || !target.0.is_finite()
            || !target.1.is_finite()
        {
            self.prev_error = (0.0, 0.0);
            return (current, true);
        }
        let ex = target.0 - current.0;
        let ey = target.1 - current.1;
        let dist = ex.hypot(ey);
        if dist <= self.tolerance_px {
            self.prev_error = (0.0, 0.0);
            return ((target.0, target.1), true);
        }

        let dex = ex - self.prev_error.0;
        let dey = ey - self.prev_error.1;
        self.prev_error = (ex, ey);

        let (flow_damp_x, flow_damp_y) = observed_flow
            .filter(|f| f.ok && f.mean_dx.is_finite() && f.mean_dy.is_finite())
            .map(|f| (f.mean_dx * 0.12, f.mean_dy * 0.12))
            .unwrap_or((0.0, 0.0));

        let mut vx = self.kp * ex + self.kd * dex - flow_damp_x;
        let mut vy = self.kp * ey + self.kd * dey - flow_damp_y;

        let max_step = if self.max_step_px.is_finite() && self.max_step_px > 0.0 {
            self.max_step_px
        } else {
            1.0
        };
        let vmag = vx.hypot(vy);
        if vmag > max_step {
            let scale = max_step / vmag;
            vx *= scale;
            vy *= scale;
        }

        // Strict monotonic clamping: never cross past target along either axis.
        if (ex >= 0.0 && vx > ex) || (ex < 0.0 && vx < ex) || (vx * ex < 0.0) {
            vx = ex;
        }
        if (ey >= 0.0 && vy > ey) || (ey < 0.0 && vy < ey) || (vy * ey < 0.0) {
            vy = ey;
        }

        let next = (current.0 + vx, current.1 + vy);
        let next_dist = (target.0 - next.0).hypot(target.1 - next.1);
        (next, next_dist <= self.tolerance_px)
    }

    /// Computes a single 60Hz pointer step using <2ms Metal GPU patch tracking as damping feedback.
    pub fn step_with_patch_track(
        &mut self,
        current: (f64, f64),
        target: (f64, f64),
        track: Option<&PatchTrackReport>,
    ) -> ((f64, f64), bool) {
        let synthetic = track
            .filter(|t| t.ok && t.confidence > 0.2)
            .map(|t| OpticalFlowReport {
                ok: true,
                flow_width: 0,
                flow_height: 0,
                elapsed_ms: t.gpu_ms,
                active_samples: 1,
                mean_dx: t.subpixel_dx,
                mean_dy: t.subpixel_dy,
                peak_mag: t.subpixel_dx.hypot(t.subpixel_dy),
                error: None,
            });
        self.step(current, target, synthetic.as_ref())
    }

    pub fn simulate_to_target(
        &mut self,
        start: (f64, f64),
        target: (f64, f64),
        max_frames: usize,
    ) -> ServoSimulationSummary {
        self.reset();
        let mut pos = start;
        let mut max_overshoot: f64 = 0.0;
        let dir_x = (target.0 - start.0).signum();
        let dir_y = (target.1 - start.1).signum();

        for step_idx in 1..=max_frames {
            let (next, done) = self.step(pos, target, None);
            pos = next;

            let over_x = if dir_x > 0.0 {
                (pos.0 - target.0).max(0.0)
            } else if dir_x < 0.0 {
                (target.0 - pos.0).max(0.0)
            } else {
                0.0
            };
            let over_y = if dir_y > 0.0 {
                (pos.1 - target.1).max(0.0)
            } else if dir_y < 0.0 {
                (target.1 - pos.1).max(0.0)
            } else {
                0.0
            };
            max_overshoot = max_overshoot.max(over_x.hypot(over_y));

            if done {
                return ServoSimulationSummary {
                    steps: step_idx,
                    final_pos: pos,
                    max_overshoot_px: max_overshoot,
                    settled: true,
                };
            }
        }

        ServoSimulationSummary {
            steps: max_frames,
            final_pos: pos,
            max_overshoot_px: max_overshoot,
            settled: false,
        }
    }

    pub fn simulate_moving_target<F>(
        &mut self,
        start: (f64, f64),
        mut target_fn: F,
        max_frames: usize,
    ) -> ServoSimulationSummary
    where
        F: FnMut(usize) -> (f64, f64),
    {
        self.reset();
        let mut pos = start;
        let mut last_target = start;
        for step_idx in 1..=max_frames {
            let target = target_fn(step_idx);
            last_target = target;
            let (next, done) = self.step(pos, target, None);
            pos = next;
            if done && (target.0 - pos.0).hypot(target.1 - pos.1) <= self.tolerance_px {
                return ServoSimulationSummary {
                    steps: step_idx,
                    final_pos: pos,
                    max_overshoot_px: 0.0,
                    settled: true,
                };
            }
        }
        let settled = (last_target.0 - pos.0).hypot(last_target.1 - pos.1) <= self.tolerance_px;
        ServoSimulationSummary {
            steps: max_frames,
            final_pos: pos,
            max_overshoot_px: 0.0,
            settled,
        }
    }

    /// Executes a fenced 60Hz closed-loop visual servo drag through `InputController`.
    /// When `enable_metal_sck` is true, starts on-demand `SCStream` via `SckSessionGuard` and
    /// guarantees immediate teardown + mouse-up on exit, error, or E-Stop.
    #[allow(clippy::too_many_arguments)]
    pub fn run_servo_drag<B: InputBackend>(
        &mut self,
        input: &InputController<B>,
        fence: &OwnerFence,
        from: DesktopLogicalPt,
        to: DesktopLogicalPt,
        mode: DesktopMode,
        max_frames: usize,
        frame_delay: Duration,
        enable_metal_sck: bool,
    ) -> Result<ServoDragReport, String> {
        self.reset();
        let sck_guard = if enable_metal_sck {
            Some(SckSessionGuard::start(60, &fence.expected)?)
        } else {
            None
        };
        let used_metal_feedback = sck_guard.is_some();

        struct ServoReleaseGuard<'a, B: InputBackend> {
            input: &'a InputController<B>,
            last_pt: DesktopLogicalPt,
            ticket_id: u64,
            released: bool,
        }
        impl<B: InputBackend> Drop for ServoReleaseGuard<'_, B> {
            fn drop(&mut self) {
                if !self.released {
                    let _ = self.input.end_drag(0, self.last_pt, self.ticket_id);
                    self.released = true;
                }
            }
        }

        let ticket_id = input.begin_drag(fence, 0, from, mode)?;
        let mut guard = ServoReleaseGuard {
            input,
            last_pt: from,
            ticket_id,
            released: false,
        };

        let mut pos = (from.x, from.y);
        let target = (to.x, to.y);
        let limit = max_frames.clamp(1, 300);
        let mut steps = 0usize;
        let mut settled = false;
        let mut aborted_reason = None;

        for frame_idx in 1..=limit {
            if input.is_emergency_stopped() {
                aborted_reason = Some("emergency_stop_active".to_string());
                break;
            }
            let track = if used_metal_feedback {
                Some(metal_sck_track_patch(
                    pos.0.round() as i32,
                    pos.1.round() as i32,
                    16,
                ))
            } else {
                None
            };
            let (next, done) = self.step_with_patch_track(pos, target, track.as_ref());
            let pt = DesktopLogicalPt {
                x: next.0,
                y: next.1,
            };
            if let Err(err) = input.move_drag(fence, pt) {
                aborted_reason = Some(err);
                break;
            }
            pos = next;
            guard.last_pt = pt;
            steps = frame_idx;
            if done {
                settled = true;
                break;
            }
            if !frame_delay.is_zero() {
                std::thread::sleep(frame_delay);
            }
        }

        guard.released = true;
        let end_res = input.end_drag(0, guard.last_pt, ticket_id);
        drop(sck_guard);
        end_res?;

        Ok(ServoDragReport {
            ok: aborted_reason.is_none(),
            steps,
            final_pos: pos,
            settled,
            used_metal_feedback,
            aborted_reason,
        })
    }
}
