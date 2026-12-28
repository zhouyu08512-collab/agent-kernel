use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::ffi::CStr;
use std::os::raw::{c_char, c_float, c_int};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct MetalProbeReport {
    pub ok: bool,
    #[serde(default)]
    pub device_name: String,
    #[serde(default)]
    pub tile_diff_ready: bool,
    #[serde(default)]
    pub block_match_ready: bool,
    #[serde(default)]
    pub sck_running: bool,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub struct DirtyRect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TileDiffReport {
    pub ok: bool,
    #[serde(default)]
    pub width: u32,
    #[serde(default)]
    pub height: u32,
    #[serde(default)]
    pub tiles_x: u32,
    #[serde(default)]
    pub tiles_y: u32,
    #[serde(default)]
    pub total_tiles: u32,
    #[serde(default)]
    pub dirty_tile_count: u32,
    #[serde(default)]
    pub dirty_ratio: f64,
    #[serde(default)]
    pub dirty_rect: Option<DirtyRect>,
    #[serde(default)]
    pub gpu_ms: f64,
    #[serde(default)]
    pub frame_seq: Option<u64>,
    #[serde(default)]
    pub running: Option<bool>,
    #[serde(default)]
    pub had_prev_frame: Option<bool>,
    #[serde(default)]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PatchTrackReport {
    pub ok: bool,
    #[serde(default)]
    pub dx: i32,
    #[serde(default)]
    pub dy: i32,
    #[serde(default)]
    pub subpixel_dx: f64,
    #[serde(default)]
    pub subpixel_dy: f64,
    #[serde(default)]
    pub confidence: f64,
    #[serde(default)]
    pub gpu_ms: f64,
    #[serde(default)]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct OpticalFlowReport {
    pub ok: bool,
    #[serde(default)]
    pub flow_width: u32,
    #[serde(default)]
    pub flow_height: u32,
    #[serde(default)]
    pub elapsed_ms: f64,
    #[serde(default)]
    pub active_samples: usize,
    #[serde(default)]
    pub mean_dx: f64,
    #[serde(default)]
    pub mean_dy: f64,
    #[serde(default)]
    pub peak_mag: f64,
    #[serde(default)]
    pub error: Option<String>,
}

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
extern "C" {
    fn hd_metal_free_string(ptr: *mut c_char);
    fn hd_metal_probe() -> *mut c_char;
    fn hd_metal_sck_is_running() -> c_int;
    fn hd_metal_sck_start(target_fps: u32, window_id: u32, owner_pid: i32) -> *mut c_char;
    fn hd_bound_stream_sequence() -> u64;
    fn hd_metal_sck_stop();
    fn hd_metal_sck_tile_diff(threshold: c_float) -> *mut c_char;
    fn hd_metal_sck_track_patch(ref_x: i32, ref_y: i32, search_radius: i32) -> *mut c_char;
    fn hd_metal_tile_diff_rgba(
        prev_rgba: *const u8,
        curr_rgba: *const u8,
        width: u32,
        height: u32,
        threshold: c_float,
    ) -> *mut c_char;
    fn hd_metal_track_patch_rgba(
        prev_rgba: *const u8,
        curr_rgba: *const u8,
        width: u32,
        height: u32,
        ref_x: i32,
        ref_y: i32,
        search_radius: i32,
    ) -> *mut c_char;
    fn hd_mouse_delta(dx: i64, dy: i64, buttons_mask: i32, flags: u64, source_tag: i64) -> c_int;
}

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
fn take_metal_json(ptr: *mut c_char) -> Value {
    if ptr.is_null() {
        return json!({ "ok": false, "error": "null_metal_ffi_string" });
    }
    // SAFETY: ptr is a NUL-terminated heap string allocated by hd_metal_dup_json and owned by caller.
    let raw = unsafe { CStr::from_ptr(ptr).to_string_lossy().into_owned() };
    // SAFETY: ptr is freed exactly once by its matching C allocator wrapper.
    unsafe { hd_metal_free_string(ptr) };
    serde_json::from_str(&raw)
        .unwrap_or_else(|e| json!({ "ok": false, "error": format!("metal_json_parse:{e}") }))
}

#[allow(unsafe_code)]
pub fn metal_probe() -> MetalProbeReport {
    #[cfg(target_os = "macos")]
    {
        // SAFETY: hd_metal_probe takes no pointers and returns a newly allocated JSON string.
        let v = take_metal_json(unsafe { hd_metal_probe() });
        serde_json::from_value(v).unwrap_or(MetalProbeReport {
            ok: false,
            device_name: String::new(),
            tile_diff_ready: false,
            block_match_ready: false,
            sck_running: false,
        })
    }
    #[cfg(not(target_os = "macos"))]
    {
        MetalProbeReport {
            ok: false,
            device_name: String::new(),
            tile_diff_ready: false,
            block_match_ready: false,
            sck_running: false,
        }
    }
}

#[allow(unsafe_code)]
pub fn metal_tile_diff_rgba(
    prev_rgba: &[u8],
    curr_rgba: &[u8],
    width: u32,
    height: u32,
    threshold: f32,
) -> TileDiffReport {
    let expected = (width as usize)
        .saturating_mul(height as usize)
        .saturating_mul(4);
    if width == 0 || height == 0 || prev_rgba.len() < expected || curr_rgba.len() < expected {
        return TileDiffReport {
            ok: false,
            width,
            height,
            tiles_x: 0,
            tiles_y: 0,
            total_tiles: 0,
            dirty_tile_count: 0,
            dirty_ratio: 0.0,
            dirty_rect: None,
            gpu_ms: 0.0,
            frame_seq: None,
            running: None,
            had_prev_frame: None,
            error: Some("invalid_rgba_buffer_length".to_string()),
        };
    }
    #[cfg(target_os = "macos")]
    {
        // SAFETY: both slices have verified length >= width * height * 4 for the duration of the call.
        let v = take_metal_json(unsafe {
            hd_metal_tile_diff_rgba(
                prev_rgba.as_ptr(),
                curr_rgba.as_ptr(),
                width,
                height,
                threshold,
            )
        });
        serde_json::from_value(v).unwrap_or_else(|e| TileDiffReport {
            ok: false,
            width,
            height,
            tiles_x: 0,
            tiles_y: 0,
            total_tiles: 0,
            dirty_tile_count: 0,
            dirty_ratio: 0.0,
            dirty_rect: None,
            gpu_ms: 0.0,
            frame_seq: None,
            running: None,
            had_prev_frame: None,
            error: Some(format!("decode_tile_diff:{e}")),
        })
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = threshold;
        TileDiffReport {
            ok: false,
            width,
            height,
            tiles_x: 0,
            tiles_y: 0,
            total_tiles: 0,
            dirty_tile_count: 0,
            dirty_ratio: 0.0,
            dirty_rect: None,
            gpu_ms: 0.0,
            frame_seq: None,
            running: None,
            had_prev_frame: None,
            error: Some("metal_macos_only".to_string()),
        }
    }
}

#[allow(unsafe_code)]
pub fn metal_track_patch_rgba(
    prev_rgba: &[u8],
    curr_rgba: &[u8],
    width: u32,
    height: u32,
    ref_x: i32,
    ref_y: i32,
    search_radius: i32,
) -> PatchTrackReport {
    let expected = (width as usize)
        .saturating_mul(height as usize)
        .saturating_mul(4);
    if width < 16 || height < 16 || prev_rgba.len() < expected || curr_rgba.len() < expected {
        return PatchTrackReport {
            ok: false,
            dx: 0,
            dy: 0,
            subpixel_dx: 0.0,
            subpixel_dy: 0.0,
            confidence: 0.0,
            gpu_ms: 0.0,
            error: Some("invalid_rgba_buffer_length".to_string()),
        };
    }
    #[cfg(target_os = "macos")]
    {
        // SAFETY: both slices have verified length >= width * height * 4 for the duration of the call.
        let v = take_metal_json(unsafe {
            hd_metal_track_patch_rgba(
                prev_rgba.as_ptr(),
                curr_rgba.as_ptr(),
                width,
                height,
                ref_x,
                ref_y,
                search_radius,
            )
        });
        serde_json::from_value(v).unwrap_or_else(|e| PatchTrackReport {
            ok: false,
            dx: 0,
            dy: 0,
            subpixel_dx: 0.0,
            subpixel_dy: 0.0,
            confidence: 0.0,
            gpu_ms: 0.0,
            error: Some(format!("decode_patch_track:{e}")),
        })
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (ref_x, ref_y, search_radius);
        PatchTrackReport {
            ok: false,
            dx: 0,
            dy: 0,
            subpixel_dx: 0.0,
            subpixel_dy: 0.0,
            confidence: 0.0,
            gpu_ms: 0.0,
            error: Some("metal_macos_only".to_string()),
        }
    }
}

#[allow(unsafe_code)]
pub fn metal_sck_is_running() -> bool {
    #[cfg(target_os = "macos")]
    {
        // SAFETY: thread-safe lock-protected status query in hyperdive_metal.m.
        unsafe { hd_metal_sck_is_running() != 0 }
    }
    #[cfg(not(target_os = "macos"))]
    {
        false
    }
}

#[allow(unsafe_code)]
pub fn stream_sequence() -> u64 {
    #[cfg(target_os = "macos")]
    // SAFETY: read-only snapshot under the native frame lock.
    unsafe {
        hd_bound_stream_sequence()
    }
    #[cfg(not(target_os = "macos"))]
    {
        0
    }
}

#[allow(unsafe_code)]
pub fn metal_sck_start(target_fps: u32, window_id: u32, owner_pid: i32) -> Value {
    #[cfg(target_os = "macos")]
    {
        // SAFETY: thread-safe on-demand SCStream start returning newly allocated JSON string.
        take_metal_json(unsafe { hd_metal_sck_start(target_fps, window_id, owner_pid) })
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (target_fps, window_id, owner_pid);
        json!({ "ok": false, "error": "metal_macos_only" })
    }
}

#[allow(unsafe_code)]
pub fn metal_sck_stop() {
    #[cfg(target_os = "macos")]
    {
        // SAFETY: thread-safe idempotent stop + buffer release + texture cache flush.
        unsafe { hd_metal_sck_stop() };
    }
}

#[allow(unsafe_code)]
pub fn metal_sck_tile_diff(threshold: f32) -> TileDiffReport {
    #[cfg(target_os = "macos")]
    {
        // SAFETY: reads retained CVPixelBuffer snapshot and dispatches serialized Metal kernel.
        let v = take_metal_json(unsafe { hd_metal_sck_tile_diff(threshold) });
        serde_json::from_value(v).unwrap_or_else(|e| TileDiffReport {
            ok: false,
            width: 0,
            height: 0,
            tiles_x: 0,
            tiles_y: 0,
            total_tiles: 0,
            dirty_tile_count: 0,
            dirty_ratio: 0.0,
            dirty_rect: None,
            gpu_ms: 0.0,
            frame_seq: None,
            running: None,
            had_prev_frame: None,
            error: Some(format!("decode_sck_tile_diff:{e}")),
        })
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = threshold;
        TileDiffReport {
            ok: false,
            width: 0,
            height: 0,
            tiles_x: 0,
            tiles_y: 0,
            total_tiles: 0,
            dirty_tile_count: 0,
            dirty_ratio: 0.0,
            dirty_rect: None,
            gpu_ms: 0.0,
            frame_seq: None,
            running: None,
            had_prev_frame: None,
            error: Some("metal_macos_only".to_string()),
        }
    }
}

#[allow(unsafe_code)]
pub fn metal_sck_track_patch(ref_x: i32, ref_y: i32, search_radius: i32) -> PatchTrackReport {
    #[cfg(target_os = "macos")]
    {
        // SAFETY: reads retained CVPixelBuffer snapshot and runs serialized block-match kernel.
        let v = take_metal_json(unsafe { hd_metal_sck_track_patch(ref_x, ref_y, search_radius) });
        serde_json::from_value(v).unwrap_or_else(|e| PatchTrackReport {
            ok: false,
            dx: 0,
            dy: 0,
            subpixel_dx: 0.0,
            subpixel_dy: 0.0,
            confidence: 0.0,
            gpu_ms: 0.0,
            error: Some(format!("decode_sck_patch_track:{e}")),
        })
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (ref_x, ref_y, search_radius);
        PatchTrackReport {
            ok: false,
            dx: 0,
            dy: 0,
            subpixel_dx: 0.0,
            subpixel_dy: 0.0,
            confidence: 0.0,
            gpu_ms: 0.0,
            error: Some("metal_macos_only".to_string()),
        }
    }
}

#[allow(unsafe_code)]
pub fn post_mouse_delta(
    dx: i64,
    dy: i64,
    buttons_mask: i32,
    flags: u64,
    source_tag: i64,
) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        // SAFETY: posts tagged relative CGEvent mouse delta after preflight permission check.
        match unsafe { hd_mouse_delta(dx, dy, buttons_mask, flags, source_tag) } {
            0 => Ok(()),
            -10 => Err("mouse_delta:missing_post_event_access".to_string()),
            other => Err(format!("mouse_delta:native_error({other})")),
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (dx, dy, buttons_mask, flags, source_tag);
        Err("mouse_delta:macos_only".to_string())
    }
}

/// RAII guard guaranteeing on-demand high-speed `SCStream` stops immediately when a servo/combo
/// burst exits (normal finish, error, E-Stop, or panic) so macOS never keeps a screen-sharing dot.
#[derive(Debug)]
pub struct SckSessionGuard {
    active: bool,
}

impl SckSessionGuard {
    pub fn start(
        target_fps: u32,
        owner: &crate::process_identity::ProcessIdentity,
    ) -> Result<Self, String> {
        let res = metal_sck_start(target_fps, owner.window_id, owner.pid);
        if res["ok"] == json!(true) && stream_sequence() == 0 {
            metal_sck_stop();
            return Err("window_stream_no_frame".into());
        }
        if res["ok"] == json!(true) {
            Ok(Self { active: true })
        } else {
            Err(res["error"]
                .as_str()
                .unwrap_or("metal_sck_start_failed")
                .to_string())
        }
    }

    pub fn rebind(
        &mut self,
        fps: u32,
        owner: &crate::process_identity::ProcessIdentity,
    ) -> Result<(), String> {
        if !self.active || !owner.is_valid_window() || crate::macos_driver::private_web_pid() != 0 {
            return Err("stream_rebind_invalid".into());
        }
        metal_sck_stop();
        self.active = false;
        *self = Self::start(fps, owner)?;
        Ok(())
    }

    pub fn stop(mut self) {
        if self.active {
            metal_sck_stop();
            self.active = false;
        }
    }
}

impl Drop for SckSessionGuard {
    fn drop(&mut self) {
        if self.active {
            metal_sck_stop();
            self.active = false;
        }
    }
}
