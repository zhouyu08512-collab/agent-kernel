use crate::process_identity::{verify_same_window, OwnerFence, ProcessIdentity};
use serde::{Deserialize, Serialize};
use std::fmt;
use std::sync::Mutex;
use std::time::{Duration, Instant};
use studio_seams::{CapturePxRect, LogicalRect, SecureMaskState};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SecureMaskReport {
    pub ok: bool,
    pub state: SecureMaskState,
    pub owner: Option<ProcessIdentity>,
    pub rects: Vec<LogicalRect>,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SafeFrameRequest {
    pub include_image: bool,
    pub include_ocr: bool,
    pub max_dim: u32,
    pub quality: f32,
    pub fast_ocr: bool,
    pub target_fps: u32,
    #[serde(default)]
    pub content_top: f64,
}

impl Default for SafeFrameRequest {
    fn default() -> Self {
        Self {
            include_image: false,
            include_ocr: false,
            max_dim: 1280,
            quality: 0.75,
            fast_ocr: true,
            target_fps: 4,
            content_top: 0.0,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OcrLine {
    pub text: String,
    pub bounds: LogicalRect,
    pub confidence: f32,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct OcrReport {
    pub lines: Vec<OcrLine>,
}

#[derive(Debug, Clone)]
pub struct RawSafeFrameResult {
    pub ok: bool,
    pub window_id: Option<u32>,
    pub masked_before_encode: bool,
    pub frame_ts: f64,
    pub image_width: u32,
    pub image_height: u32,
    pub backing_scale: f64,
    pub window_bounds: Option<LogicalRect>,
    pub jpeg_base64: Option<String>,
    pub ocr: Option<OcrReport>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SafeFrame {
    pub capture_attempted: bool,
    pub mask_state: SecureMaskState,
    pub mask_reason: Option<String>,
    pub masked_count: usize,
    pub frame_ts: f64,
    pub image_width: u32,
    pub image_height: u32,
    pub backing_scale: f64,
    pub window_bounds: Option<LogicalRect>,
    pub jpeg_base64: Option<String>,
    pub ocr: Option<OcrReport>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SafeRoiPng {
    pub mask_state: SecureMaskState,
    pub masked_count: usize,
    pub png_bytes: Vec<u8>,
}

pub trait CaptureBackend: Send + Sync {
    fn front_window(&self) -> Option<ProcessIdentity>;
    fn secure_field_mask(&self, target: &ProcessIdentity) -> SecureMaskReport;
    fn ensure_capture_started(&self, target_fps: u32) -> Result<(), String>;
    fn stop_capture(&self) -> Result<(), String>;
    fn is_capture_active(&self) -> bool;
    fn capture_safe_frame(
        &self,
        req: &SafeFrameRequest,
        mask_rects: &[LogicalRect],
    ) -> RawSafeFrameResult;
    fn crop_roi_png_masked(
        &self,
        rect: CapturePxRect,
        mask_rects: &[LogicalRect],
    ) -> Result<Vec<u8>, String>;
}

#[derive(Debug, Default)]
pub struct UnavailableCaptureBackend;

impl CaptureBackend for UnavailableCaptureBackend {
    fn front_window(&self) -> Option<ProcessIdentity> {
        None
    }

    fn secure_field_mask(&self, _target: &ProcessIdentity) -> SecureMaskReport {
        SecureMaskReport {
            ok: false,
            state: SecureMaskState::Unverifiable,
            owner: None,
            rects: Vec::new(),
            reason: Some("native_capture_driver_not_attached".to_string()),
        }
    }

    fn ensure_capture_started(&self, _target_fps: u32) -> Result<(), String> {
        Err("native_capture_driver_not_attached".to_string())
    }

    fn stop_capture(&self) -> Result<(), String> {
        Ok(())
    }

    fn is_capture_active(&self) -> bool {
        false
    }

    fn capture_safe_frame(
        &self,
        _req: &SafeFrameRequest,
        _mask_rects: &[LogicalRect],
    ) -> RawSafeFrameResult {
        RawSafeFrameResult {
            ok: false,
            window_id: None,
            masked_before_encode: false,
            frame_ts: 0.0,
            image_width: 0,
            image_height: 0,
            backing_scale: 1.0,
            window_bounds: None,
            jpeg_base64: None,
            ocr: None,
            error: Some("native_capture_driver_not_attached".to_string()),
        }
    }

    fn crop_roi_png_masked(
        &self,
        _rect: CapturePxRect,
        _mask_rects: &[LogicalRect],
    ) -> Result<Vec<u8>, String> {
        Err("native_capture_driver_not_attached".to_string())
    }
}

pub struct CaptureBroker<B: CaptureBackend = UnavailableCaptureBackend> {
    backend: B,
    last_used: Mutex<Option<Instant>>,
}

impl<B: CaptureBackend> fmt::Debug for CaptureBroker<B> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CaptureBroker")
            .field("active", &self.backend.is_capture_active())
            .finish_non_exhaustive()
    }
}

impl<B: CaptureBackend> CaptureBroker<B> {
    pub fn new(backend: B) -> Self {
        Self {
            backend,
            last_used: Mutex::new(None),
        }
    }

    pub fn backend(&self) -> &B {
        &self.backend
    }

    pub fn is_capture_active(&self) -> bool {
        self.backend.is_capture_active()
    }

    pub fn front_window(&self) -> Option<ProcessIdentity> {
        self.backend.front_window()
    }

    pub fn stop_capture(&self) -> Result<(), String> {
        if let Ok(mut g) = self.last_used.lock() {
            *g = None;
        }
        self.backend.stop_capture()
    }

    pub fn reap_if_idle(&self, idle_timeout: Duration) -> bool {
        if !self.backend.is_capture_active() {
            return false;
        }
        let expired = self
            .last_used
            .lock()
            .ok()
            .and_then(|g| *g)
            .is_none_or(|ts| ts.elapsed() >= idle_timeout);
        if expired {
            let _ = self.stop_capture();
            return true;
        }
        false
    }

    fn touch_used(&self) {
        if let Ok(mut g) = self.last_used.lock() {
            *g = Some(Instant::now());
        }
    }

    fn validate_mask_for_owner(&self, owner: &ProcessIdentity) -> Result<SecureMaskReport, String> {
        let mask = self.backend.secure_field_mask(owner);
        if !mask.ok || mask.state == SecureMaskState::Unverifiable {
            let reason = mask
                .reason
                .unwrap_or_else(|| "unknown_mask_failure".to_string());
            return Err(format!("refused:secure_mask_unverifiable:{reason}"));
        }
        for rect in &mask.rects {
            rect.validate()
                .map_err(|e| format!("refused:invalid_mask_rect:{e}"))?;
        }
        if let Some(ref mask_owner) = mask.owner {
            verify_same_window(owner, mask_owner)
                .map_err(|e| format!("frame_discarded:mask_{e}"))?;
        }
        Ok(mask)
    }

    pub fn observe(
        &self,
        emergency_stopped: bool,
        req: &SafeFrameRequest,
    ) -> Result<SafeFrame, String> {
        self.observe_window(emergency_stopped, req, None)
    }

    // Security invariant: a running task may only look at the window it was approved for; switching apps must never send another app's screen to a model.
    pub fn observe_owned(
        &self,
        emergency_stopped: bool,
        req: &SafeFrameRequest,
        fence: &OwnerFence,
    ) -> Result<SafeFrame, String> {
        self.observe_window(emergency_stopped, req, Some(&fence.expected))
    }

    fn observe_window(
        &self,
        emergency_stopped: bool,
        req: &SafeFrameRequest,
        expected: Option<&ProcessIdentity>,
    ) -> Result<SafeFrame, String> {
        if emergency_stopped {
            let _ = self.stop_capture();
            return Err("refused:emergency_stop_active".to_string());
        }
        if !req.include_image && !req.include_ocr {
            return Ok(SafeFrame {
                capture_attempted: false,
                mask_state: SecureMaskState::VerifiedClear,
                mask_reason: Some("no_visual_output_requested".to_string()),
                masked_count: 0,
                frame_ts: 0.0,
                image_width: 0,
                image_height: 0,
                backing_scale: 1.0,
                window_bounds: None,
                jpeg_base64: None,
                ocr: None,
            });
        }

        let before = self
            .backend
            .front_window()
            .ok_or_else(|| "refused:front_window_unavailable".to_string())?;
        if let Some(owner) = expected {
            verify_same_window(owner, &before).map_err(|e| format!("aborted:focus_lost:{e}"))?;
        }
        let mask = self.validate_mask_for_owner(&before)?;

        if !(0.0..=200.0).contains(&req.content_top) {
            return Err("refused:invalid_content_top".to_string());
        }
        self.backend.ensure_capture_started(req.target_fps.max(1))?;
        self.touch_used();
        let raw = self.backend.capture_safe_frame(req, &mask.rects);
        if !raw.ok {
            return Err(raw
                .error
                .unwrap_or_else(|| "safe_frame_capture_failed".to_string()));
        }
        if raw.window_id.is_some_and(|id| id != before.window_id) {
            return Err("aborted:focus_lost:captured_another_window".to_string());
        }
        if !raw.masked_before_encode {
            return Err("frame_discarded:mask_not_applied_before_encode".to_string());
        }

        let after = self
            .backend
            .front_window()
            .ok_or_else(|| "frame_discarded:front_window_lost_during_capture".to_string())?;
        verify_same_window(&before, &after).map_err(|e| format!("frame_discarded:{e}"))?;

        Ok(SafeFrame {
            capture_attempted: true,
            mask_state: mask.state,
            mask_reason: mask.reason,
            masked_count: mask.rects.len(),
            frame_ts: raw.frame_ts,
            image_width: raw.image_width,
            image_height: raw.image_height,
            backing_scale: if raw.backing_scale.is_finite() && raw.backing_scale > 0.0 {
                raw.backing_scale
            } else {
                1.0
            },
            window_bounds: raw.window_bounds,
            jpeg_base64: if req.include_image {
                raw.jpeg_base64
            } else {
                None
            },
            ocr: if req.include_ocr { raw.ocr } else { None },
        })
    }

    pub fn crop_roi(
        &self,
        emergency_stopped: bool,
        rect: CapturePxRect,
        target_fps: u32,
    ) -> Result<SafeRoiPng, String> {
        if emergency_stopped {
            let _ = self.stop_capture();
            return Err("refused:emergency_stop_active".to_string());
        }
        if rect.width == 0 || rect.height == 0 {
            return Err("invalid_roi_size".to_string());
        }
        let before = self
            .backend
            .front_window()
            .ok_or_else(|| "refused:front_window_unavailable".to_string())?;
        let mask = self.validate_mask_for_owner(&before)?;

        self.backend.ensure_capture_started(target_fps.max(1))?;
        self.touch_used();
        let png_bytes = self.backend.crop_roi_png_masked(rect, &mask.rects)?;

        let after = self
            .backend
            .front_window()
            .ok_or_else(|| "roi_discarded:front_window_lost_during_capture".to_string())?;
        verify_same_window(&before, &after).map_err(|e| format!("roi_discarded:{e}"))?;

        Ok(SafeRoiPng {
            mask_state: mask.state,
            masked_count: mask.rects.len(),
            png_bytes,
        })
    }
}
