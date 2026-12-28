use crate::capture_broker::{
    CaptureBackend, OcrLine, OcrReport, RawSafeFrameResult, SafeFrameRequest, SecureMaskReport,
};
use crate::input_controller::{InputBackend, PhysicalEvent};
use crate::process_identity::{process_start_time_us, ProcessIdentity};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::ffi::{CStr, CString};
use std::os::raw::{c_char, c_double, c_float, c_int};
use studio_seams::{CapturePxRect, DesktopLogicalPt, LogicalRect, SecureMaskState};

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
extern "C" {
    fn hd_free_string(ptr: *mut c_char);
    fn hd_probe_capabilities() -> *mut c_char;
    fn hd_pointer_location() -> *mut c_char;
    fn hd_front_window() -> *mut c_char;
    fn hd_private_layout(pid: c_int, window: u32) -> *mut c_char;
    fn hd_probe_permissions_functional() -> *mut c_char;
    fn hd_bring_to_front(pid: c_int) -> c_int;
    fn hd_running_apps() -> *mut c_char;
    fn hd_window_state(pid: c_int) -> *mut c_char;
    fn hd_hit_owner(pid: c_int, x: c_double, y: c_double) -> c_int;
    fn hd_has_keyboard_focus(pid: c_int) -> c_int;
    fn hd_manual_controls_released() -> c_int;
    fn hd_resume_dock_point(
        pid: c_int,
        window: u32,
        bundle: *const c_char,
        x: *mut c_double,
        y: *mut c_double,
    ) -> c_int;
    fn hd_private_window_idle(pid: c_int) -> c_int;
    fn hd_private_input_clear() -> c_int;
    fn hd_set_private_web_pid(pid: c_int) -> c_int;
    fn hd_ax_secure_field_mask(pid: c_int, budget_ms: u32) -> *mut c_char;
    fn hd_content_crop_rows(
        window_height: c_double,
        content_top: c_double,
        image_height: u32,
    ) -> i64;
    fn hd_sck_capture_safe_frame(
        window_id: u32,
        max_dim: u32,
        quality: c_float,
        content_top: c_double,
        mask_rects_json: *const c_char,
        include_image: c_int,
        include_ocr: c_int,
        fast_ocr: c_int,
    ) -> *mut c_char;
    fn hd_sck_crop_roi_png_masked(
        window_id: u32,
        rx: u32,
        ry: u32,
        rw: u32,
        rh: u32,
        mask_rects_json: *const c_char,
    ) -> *mut c_char;
    fn hd_sck_stop_on_demand();
    fn hd_sck_on_demand_active() -> c_int;
    fn hd_move_pointer(x: c_double, y: c_double, source_tag: i64) -> c_int;
    fn hd_mouse_button(
        down: c_int,
        button: c_int,
        x: c_double,
        y: c_double,
        source_tag: i64,
    ) -> c_int;
    fn hd_mouse_button_clicks(
        down: c_int,
        button: c_int,
        click_count: c_int,
        x: c_double,
        y: c_double,
        source_tag: i64,
    ) -> c_int;
    fn hd_mouse_drag(button: c_int, x: c_double, y: c_double, source_tag: i64) -> c_int;
    fn hd_key_event(down: c_int, key_code: u16, source_tag: i64) -> c_int;
    fn hd_type_unicode(utf8: *const c_char, source_tag: i64) -> c_int;
    fn hd_scroll(x: c_double, y: c_double, dx: i32, dy: i32, source_tag: i64) -> c_int;
    fn hd_set_modifiers(mask: u64, source_tag: i64) -> c_int;
    fn hd_find_app_by_name(query: *const c_char) -> *mut c_char;
    fn hd_dock_point(path: *const c_char, x: *mut c_double, y: *mut c_double) -> c_int;
    fn hd_spotlight_matches(expected: *const c_char) -> c_int;
    fn hd_click_detail(image: *const c_char, x: c_int, y: c_int) -> *mut c_char;
    fn hd_open_app_by_name(query: *const c_char) -> *mut c_char;
    fn hd_event_tap_start() -> c_int;
    fn hd_event_tap_stop();
    fn hd_event_tap_is_active() -> c_int;
    fn hd_event_tap_poll() -> *mut c_char;
}

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
fn take_json(ptr: *mut c_char) -> Value {
    if ptr.is_null() {
        return json!({ "ok": false, "error": "null_ffi_string" });
    }
    // SAFETY: ptr is a NUL-terminated strdup buffer owned by caller and freed by hd_free_string.
    let raw = unsafe { CStr::from_ptr(ptr).to_string_lossy().into_owned() };
    // SAFETY: ptr was allocated via strdup in hyperdive_macos_driver.m and is freed exactly once.
    unsafe { hd_free_string(ptr) };
    serde_json::from_str(&raw)
        .unwrap_or_else(|e| json!({ "ok": false, "error": format!("ffi_json_parse:{e}") }))
}

#[cfg(target_os = "macos")]
fn map_post_rc(rc: c_int, op: &str) -> Result<(), String> {
    match rc {
        0 => Ok(()),
        -10 => Err(format!("{op}:missing_post_event_access")),
        other => Err(format!("{op}:native_error({other})")),
    }
}

pub fn decode_base64(input: &str) -> Result<Vec<u8>, String> {
    let mut out = Vec::with_capacity(input.len() * 3 / 4);
    let mut buf: u32 = 0;
    let mut bits: u8 = 0;
    for b in input.bytes() {
        if b.is_ascii_whitespace() {
            continue;
        }
        if b == b'=' {
            break;
        }
        let val = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return Err("invalid_base64_byte".to_string()),
        };
        buf = (buf << 6) | u32::from(val);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buf >> bits) as u8);
            buf &= (1u32 << bits) - 1;
        }
    }
    Ok(out)
}

pub fn parse_secure_mask_value(v: &Value, target: &ProcessIdentity) -> SecureMaskReport {
    let ok = v.get("ok").and_then(Value::as_bool).unwrap_or(false);
    let state_str = v
        .get("state")
        .and_then(Value::as_str)
        .unwrap_or("unverifiable");
    let state = match (ok, state_str) {
        (true, "verified_clear") => SecureMaskState::VerifiedClear,
        (true, "masked") => SecureMaskState::Masked,
        _ => SecureMaskState::Unverifiable,
    };
    let reason = v
        .get("reason")
        .and_then(Value::as_str)
        .map(ToString::to_string);
    if state == SecureMaskState::Unverifiable {
        return SecureMaskReport {
            ok: false,
            state: SecureMaskState::Unverifiable,
            owner: Some(target.clone()),
            rects: Vec::new(),
            reason: reason.or_else(|| Some("unverifiable_mask".to_string())),
        };
    }
    let mut rects = Vec::new();
    if let Some(arr) = v.get("rects").and_then(Value::as_array) {
        for r in arr {
            let (Some(x), Some(y), Some(width), Some(height)) = (
                r.get("x").and_then(Value::as_f64),
                r.get("y").and_then(Value::as_f64),
                r.get("width").and_then(Value::as_f64),
                r.get("height").and_then(Value::as_f64),
            ) else {
                return SecureMaskReport {
                    ok: false,
                    state: SecureMaskState::Unverifiable,
                    owner: Some(target.clone()),
                    rects: Vec::new(),
                    reason: Some("malformed_mask_rect".to_string()),
                };
            };
            let rect = LogicalRect {
                x,
                y,
                width,
                height,
            };
            if rect.validate().is_err() {
                return SecureMaskReport {
                    ok: false,
                    state: SecureMaskState::Unverifiable,
                    owner: Some(target.clone()),
                    rects: Vec::new(),
                    reason: Some("invalid_mask_rect_bounds".to_string()),
                };
            }
            rects.push(rect);
        }
    }
    SecureMaskReport {
        ok: true,
        state: if rects.is_empty() {
            SecureMaskState::VerifiedClear
        } else {
            SecureMaskState::Masked
        },
        owner: Some(target.clone()),
        rects,
        reason,
    }
}

fn parse_ocr(val: Option<&Value>) -> Option<OcrReport> {
    let lines_val = val?.get("lines")?.as_array()?;
    let mut lines = Vec::with_capacity(lines_val.len());
    for item in lines_val {
        let text = item.get("text")?.as_str()?.to_string();
        let b = item.get("bounds")?;
        let bounds = LogicalRect {
            x: b.get("x")?.as_f64()?,
            y: b.get("y")?.as_f64()?,
            width: b.get("width")?.as_f64()?,
            height: b.get("height")?.as_f64()?,
        };
        let confidence = item
            .get("confidence")
            .and_then(Value::as_f64)
            .unwrap_or(0.0) as f32;
        lines.push(OcrLine {
            text,
            bounds,
            confidence,
        });
    }
    Some(OcrReport { lines })
}

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
pub fn probe_capabilities() -> Value {
    // SAFETY: read-only preflight capability probe in hyperdive_macos_driver.m returns strdup JSON.
    take_json(unsafe { hd_probe_capabilities() })
}

#[cfg(not(target_os = "macos"))]
pub fn probe_capabilities() -> Value {
    json!({ "ok": false, "error": "macos_only" })
}

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
pub fn pointer_location() -> Option<DesktopLogicalPt> {
    // SAFETY: read-only CGEventGetLocation wrapper returns strdup JSON.
    let v = take_json(unsafe { hd_pointer_location() });
    if v.get("ok").and_then(Value::as_bool) != Some(true) {
        return None;
    }
    Some(DesktopLogicalPt {
        x: v.get("x")?.as_f64()?,
        y: v.get("y")?.as_f64()?,
    })
}

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
pub fn content_crop_rows(window_height: f64, content_top: f64, image_height: u32) -> Option<u32> {
    // SAFETY: pure arithmetic on values passed by copy.
    let rows = unsafe { hd_content_crop_rows(window_height, content_top, image_height) };
    u32::try_from(rows).ok()
}

static PRIVATE_WEB: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);

pub fn private_web_pid() -> i32 {
    PRIVATE_WEB.load(std::sync::atomic::Ordering::SeqCst)
}

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
pub fn bind_private_web(pid: i32) -> Result<(), String> {
    // SAFETY: the native check is limited to the bundled transient studio-desktop process.
    if unsafe { hd_set_private_web_pid(pid) } != 1 {
        return Err("private_task_window_required".into());
    }
    PRIVATE_WEB.store(pid, std::sync::atomic::Ordering::SeqCst);
    Ok(())
}

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
pub fn front_window_identity() -> Option<ProcessIdentity> {
    // SAFETY: read-only CGWindowListCopyWindowInfo wrapper returns strdup JSON.
    let v = take_json(unsafe { hd_front_window() });
    if v.get("ok").and_then(Value::as_bool) != Some(true) {
        return None;
    }
    let pid = v.get("pid")?.as_i64()? as i32;
    let start_time_us = process_start_time_us(pid)?;
    let window_id = v.get("window_id")?.as_u64()? as u32;
    let bundle_id = v
        .get("bundle_id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    if pid <= 0 || window_id == 0 {
        return None;
    }
    Some(ProcessIdentity {
        pid,
        start_time_us,
        window_id,
        bundle_id,
        epoch: 1,
        human_seq: 0,
    })
}

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
pub fn probe_permissions_functional() -> Value {
    // SAFETY: read-only probes that never request access; returns strdup JSON.
    take_json(unsafe { hd_probe_permissions_functional() })
}

#[cfg(not(target_os = "macos"))]
pub fn probe_permissions_functional() -> Value {
    json!({ "ok": false, "error": "unsupported_platform" })
}

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
pub fn bring_pid_to_front(pid: i32) -> bool {
    // SAFETY: sets the public AX frontmost attribute on a live pid; no pointers cross the boundary.
    unsafe { hd_bring_to_front(pid) == 1 }
}

#[cfg(not(target_os = "macos"))]
pub fn bring_pid_to_front(_pid: i32) -> bool {
    false
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunningApp {
    pub bundle_id: String,
    pub name: String,
    pub pid: i32,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowState {
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub edited: Option<bool>,
    #[serde(default)]
    pub dialog: bool,
}

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
pub fn running_apps() -> Vec<RunningApp> {
    // SAFETY: read-only NSWorkspace listing returns strdup JSON.
    let v = take_json(unsafe { hd_running_apps() });
    v.get("apps")
        .and_then(|a| serde_json::from_value(a.clone()).ok())
        .unwrap_or_default()
}

#[cfg(not(target_os = "macos"))]
pub fn running_apps() -> Vec<RunningApp> {
    Vec::new()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedApp {
    pub path: String,
    pub bundle_id: String,
    pub name: String,
    #[serde(default)]
    pub running_pid: i32,
}

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
pub fn find_app_by_name(query: &str) -> Result<ResolvedApp, String> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return Err("invalid_app_query".to_string());
    }
    let c_query = CString::new(trimmed).map_err(|_| "invalid_app_query".to_string())?;
    // SAFETY: c_query is a valid NUL-terminated UTF-8 string for the duration of the FFI call.
    let v = take_json(unsafe { hd_find_app_by_name(c_query.as_ptr()) });
    if v.get("ok").and_then(Value::as_bool) != Some(true) {
        return Err(v
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("app_not_found")
            .to_string());
    }
    serde_json::from_value(v).map_err(|e| format!("find_app_parse:{e}"))
}

#[cfg(not(target_os = "macos"))]
pub fn find_app_by_name(_query: &str) -> Result<ResolvedApp, String> {
    Err("find_app_unsupported".to_string())
}

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
pub fn open_app_by_name(query: &str) -> Result<ProcessIdentity, String> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return Err("invalid_app_query".to_string());
    }
    let c_query = CString::new(trimmed).map_err(|_| "invalid_app_query".to_string())?;
    // SAFETY: c_query is a valid NUL-terminated UTF-8 string for the duration of the FFI call.
    let v = take_json(unsafe { hd_open_app_by_name(c_query.as_ptr()) });
    if v.get("ok").and_then(Value::as_bool) != Some(true) {
        return Err(v
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("open_app_failed")
            .to_string());
    }
    let pid = v
        .get("pid")
        .and_then(Value::as_i64)
        .ok_or_else(|| "open_app_missing_pid".to_string())? as i32;
    let start_time_us =
        process_start_time_us(pid).ok_or_else(|| "open_app_pid_not_live".to_string())?;
    let window_id = v
        .get("window_id")
        .and_then(Value::as_u64)
        .ok_or_else(|| "open_app_missing_window_id".to_string())? as u32;
    let bundle_id = v
        .get("bundle_id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    if pid <= 0 || window_id == 0 {
        return Err("open_app_invalid_identity".to_string());
    }
    Ok(ProcessIdentity {
        pid,
        start_time_us,
        window_id,
        bundle_id,
        epoch: 1,
        human_seq: 0,
    })
}

#[cfg(not(target_os = "macos"))]
pub fn open_app_by_name(_query: &str) -> Result<ProcessIdentity, String> {
    Err("open_app_unsupported".to_string())
}

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
pub fn window_state(pid: i32) -> Result<WindowState, String> {
    // SAFETY: read-only AX attribute reads return strdup JSON.
    let v = take_json(unsafe { hd_window_state(pid) });
    if v.get("ok").and_then(Value::as_bool) != Some(true) {
        return Err(v
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("window_state_failed")
            .to_string());
    }
    serde_json::from_value(v).map_err(|e| format!("window_state_parse:{e}"))
}

#[cfg(not(target_os = "macos"))]
pub fn window_state(_pid: i32) -> Result<WindowState, String> {
    Err("window_state_unsupported".to_string())
}

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
pub fn start_event_tap() -> Result<(), String> {
    // SAFETY: starts listen-only CGEventTap with internal os_unfair_lock synchronization.
    let rc = unsafe { hd_event_tap_start() };
    match rc {
        0 => Ok(()),
        -1 => Err("missing_input_monitoring_access".to_string()),
        other => Err(format!("event_tap_start_failed({other})")),
    }
}

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
pub fn stop_event_tap() {
    // SAFETY: stops listen-only CGEventTap RunLoop cleanly.
    unsafe { hd_event_tap_stop() };
}

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
pub fn event_tap_is_active() -> bool {
    // SAFETY: reads atomic tap active flag.
    unsafe { hd_event_tap_is_active() == 1 }
}

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
pub fn drain_physical_events() -> Vec<(PhysicalEvent, u64)> {
    // SAFETY: drains lock-protected ring buffer and returns strdup JSON.
    let v = take_json(unsafe { hd_event_tap_poll() });
    let Some(items) = v.get("events").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let kind = item.get("kind").and_then(Value::as_i64).unwrap_or(0);
        let source_tag = item.get("source_tag").and_then(Value::as_i64).unwrap_or(0);
        let ts_ms = item.get("ts_ms").and_then(Value::as_u64).unwrap_or(0);
        match kind {
            1 => {
                if let (Some(x), Some(y)) = (
                    item.get("x").and_then(Value::as_f64),
                    item.get("y").and_then(Value::as_f64),
                ) {
                    out.push((
                        PhysicalEvent::PointerMoved {
                            pt: DesktopLogicalPt { x, y },
                            source_tag,
                        },
                        ts_ms,
                    ));
                }
            }
            2 => out.push((PhysicalEvent::EscapeKeyDown { source_tag }, ts_ms)),
            3 => {
                let prev_flags = item.get("prev_flags").and_then(Value::as_u64).unwrap_or(0);
                let next_flags = item.get("next_flags").and_then(Value::as_u64).unwrap_or(0);
                out.push((
                    PhysicalEvent::FlagsChanged {
                        prev_flags,
                        next_flags,
                        source_tag,
                    },
                    ts_ms,
                ));
            }
            4 => out.push((PhysicalEvent::Scroll { source_tag }, ts_ms)),
            5 => out.push((PhysicalEvent::UserInput { source_tag }, ts_ms)),
            _ => {}
        }
    }
    out
}

#[cfg(target_os = "macos")]
#[derive(Debug, Default)]
pub struct MacosCaptureBackend {
    scan_hint: std::sync::Mutex<Option<(u32, u32)>>,
    largest_scan: std::sync::atomic::AtomicU64,
    diagnostics: std::sync::Mutex<std::collections::VecDeque<Value>>,
}

#[cfg(target_os = "macos")]
impl MacosCaptureBackend {
    pub fn scan_diagnostics(&self) -> Vec<Value> {
        self.diagnostics
            .lock()
            .map(|d| d.iter().cloned().collect())
            .unwrap_or_default()
    }
    pub fn largest_verified_scan(&self) -> u64 {
        self.largest_scan.load(std::sync::atomic::Ordering::Relaxed)
    }
}

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
impl CaptureBackend for MacosCaptureBackend {
    fn front_window(&self) -> Option<ProcessIdentity> {
        front_window_identity()
    }

    fn secure_field_mask(&self, target: &ProcessIdentity) -> SecureMaskReport {
        if private_web_pid() != 0 {
            // Only allow the ephemeral browser with no saved accounts, no file picker or autofill.
            // SAFETY: reads the public secure event input flag, without inspecting the page or an AX tree.
            let owned = private_web_pid() == target.pid && unsafe { hd_private_input_clear() == 1 };
            return SecureMaskReport {
                ok: owned,
                state: if owned {
                    SecureMaskState::VerifiedClear
                } else {
                    SecureMaskState::Unverifiable
                },
                owner: Some(target.clone()),
                rects: vec![],
                reason: Some("isolated_web_pixels_only".into()),
            };
        }
        use std::sync::atomic::Ordering::Relaxed;
        // Retain only a timing hint. Every attempt scans the current window from its root.
        let budget_ms = self
            .scan_hint
            .lock()
            .ok()
            .and_then(|hint| *hint)
            .filter(|(window, _)| *window == target.window_id)
            .map_or(150, |(_, ms)| ms);
        let began = std::time::Instant::now();
        // SAFETY: read-only AX tree scan for AXSecureTextField rects returns strdup JSON.
        let raw = take_json(unsafe { hd_ax_secure_field_mask(target.pid, budget_ms) });
        let mask = parse_secure_mask_value(&raw, target);
        // Only bounded diagnostic facts may leave the mask scanner. Never serialize AX nodes or rectangles.
        let covered = raw["covered_groups"].as_u64().unwrap_or(0);
        if !mask.ok || covered > 0 {
            let stage = raw["stage"]
                .as_str()
                .filter(|v| {
                    matches!(
                        *v,
                        "deadline"
                            | "node"
                            | "batch"
                            | "role"
                            | "subrole"
                            | "children"
                            | "bounds"
                            | "shape"
                    )
                })
                .unwrap_or("scan");
            let record = json!({"stage":stage,"code":raw["code"].as_i64(),"visited":raw["visited"].as_u64(),
                "depth":raw["depth"].as_u64(),"budget_ms":budget_ms,"elapsed_ms":began.elapsed().as_millis() as u64,
                "covered_groups":covered,"ok":mask.ok});
            if let Ok(mut history) = self.diagnostics.lock() {
                if history.len() == 8 {
                    history.pop_front();
                }
                history.push_back(record);
            }
        }
        if mask.reason.as_deref() == Some("ax_timeout") {
            if let Ok(mut hint) = self.scan_hint.lock() {
                *hint = Some((target.window_id, (budget_ms * 2).clamp(600, 2400)));
            }
        } else if mask.ok {
            if let Some(count) = raw["visited"].as_u64() {
                self.largest_scan.fetch_max(count, Relaxed);
            }
        }
        mask
    }

    fn ensure_capture_started(&self, _target_fps: u32) -> Result<(), String> {
        Ok(())
    }

    fn stop_capture(&self) -> Result<(), String> {
        // SAFETY: clears atomic on-demand capture active flag.
        unsafe { hd_sck_stop_on_demand() };
        Ok(())
    }

    fn is_capture_active(&self) -> bool {
        // SAFETY: reads atomic on-demand capture active flag.
        unsafe { hd_sck_on_demand_active() == 1 }
    }

    fn capture_safe_frame(
        &self,
        req: &SafeFrameRequest,
        mask_rects: &[LogicalRect],
    ) -> RawSafeFrameResult {
        let Some(win) = front_window_identity() else {
            return RawSafeFrameResult {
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
                error: Some("front_window_unavailable".to_string()),
            };
        };
        let mask_json = serde_json::to_string(mask_rects).unwrap_or_else(|_| "[]".to_string());
        let Ok(c_mask) = CString::new(mask_json) else {
            return RawSafeFrameResult {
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
                error: Some("invalid_mask_cstring".to_string()),
            };
        };
        // SAFETY: c_mask is a valid NUL-terminated UTF-8 JSON string for the duration of the FFI call.
        let v = take_json(unsafe {
            hd_sck_capture_safe_frame(
                win.window_id,
                req.max_dim,
                req.quality,
                req.content_top,
                c_mask.as_ptr(),
                i32::from(req.include_image),
                i32::from(req.include_ocr),
                i32::from(req.fast_ocr),
            )
        });
        if v.get("ok").and_then(Value::as_bool) != Some(true) {
            return RawSafeFrameResult {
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
                error: v
                    .get("error")
                    .and_then(Value::as_str)
                    .map(ToString::to_string)
                    .or_else(|| Some("sck_capture_failed".to_string())),
            };
        }
        RawSafeFrameResult {
            ok: true,
            window_id: Some(win.window_id),
            masked_before_encode: v
                .get("masked_before_encode")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            frame_ts: v.get("frame_ts").and_then(Value::as_f64).unwrap_or(0.0),
            image_width: v.get("image_width").and_then(Value::as_u64).unwrap_or(0) as u32,
            image_height: v.get("image_height").and_then(Value::as_u64).unwrap_or(0) as u32,
            backing_scale: v
                .get("backing_scale")
                .and_then(Value::as_f64)
                .unwrap_or(1.0),
            window_bounds: v
                .get("window_bounds")
                .and_then(|b| serde_json::from_value(b.clone()).ok()),
            jpeg_base64: v
                .get("jpeg_base64")
                .and_then(Value::as_str)
                .map(ToString::to_string),
            ocr: parse_ocr(v.get("ocr")),
            error: None,
        }
    }

    fn crop_roi_png_masked(
        &self,
        rect: CapturePxRect,
        mask_rects: &[LogicalRect],
    ) -> Result<Vec<u8>, String> {
        let win = front_window_identity().ok_or_else(|| "front_window_unavailable".to_string())?;
        let mask_json = serde_json::to_string(mask_rects).unwrap_or_else(|_| "[]".to_string());
        let c_mask = CString::new(mask_json).map_err(|_| "invalid_mask_cstring".to_string())?;
        // SAFETY: c_mask is a valid NUL-terminated UTF-8 JSON string for the duration of the FFI call.
        let v = take_json(unsafe {
            hd_sck_crop_roi_png_masked(
                win.window_id,
                rect.x,
                rect.y,
                rect.width,
                rect.height,
                c_mask.as_ptr(),
            )
        });
        if v.get("ok").and_then(Value::as_bool) != Some(true) {
            return Err(v
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("crop_roi_failed")
                .to_string());
        }
        let b64 = v
            .get("png_base64")
            .and_then(Value::as_str)
            .ok_or_else(|| "missing_png_base64".to_string())?;
        decode_base64(b64)
    }
}

#[cfg(target_os = "macos")]
#[derive(Debug, Default)]
pub struct MacosInputBackend;

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
impl InputBackend for MacosInputBackend {
    fn return_dock_target(
        &self,
        owner: &ProcessIdentity,
    ) -> Result<Option<(DesktopLogicalPt, bool)>, String> {
        if private_web_pid() != 0 {
            return Ok(None);
        }
        if process_start_time_us(owner.pid) != Some(owner.start_time_us) {
            return Err("desktop_return_process_changed".into());
        }
        let bundle =
            CString::new(owner.bundle_id.as_str()).map_err(|_| "desktop_return_invalid_bundle")?;
        let mut pt = DesktopLogicalPt { x: 0., y: 0. };
        // SAFETY: valid output pointers and a borrowed NUL-terminated bundle ID.
        match unsafe {
            hd_resume_dock_point(
                owner.pid,
                owner.window_id,
                bundle.as_ptr(),
                &mut pt.x,
                &mut pt.y,
            )
        } {
            1 => Ok(Some((pt, false))),
            2 => Ok(Some((pt, true))),
            -1 => Err("desktop_return_window_closed".into()),
            _ => Ok(None),
        }
    }
    fn private_window_ready(&self, owner: &ProcessIdentity) -> Result<bool, String> {
        if private_web_pid() == 0 {
            return Ok(true);
        }
        if !crate::process_identity::is_pid_alive(owner.pid)
            || crate::process_identity::process_start_time_us(owner.pid)
                != Some(owner.start_time_us)
        {
            return Err("private_window_closed".into());
        }
        match self.validate_keyboard(owner) {
            Ok(()) => Ok(true),
            Err(e)
                if matches!(
                    e.as_str(),
                    "keyboard_focus_unverified:window_not_front"
                        | "keyboard_focus_unverified:app_not_active"
                        | "keyboard_focus_unverified:changed"
                ) =>
            {
                Ok(false)
            }
            Err(e) => Err(e),
        }
    }

    fn private_layout(
        &self,
        owner: &ProcessIdentity,
    ) -> Option<crate::window_avoidance::WindowLayout> {
        if private_web_pid() != owner.pid
            || !owner.is_valid_window()
            || crate::metal_driver::stream_sequence() == 0
            || process_start_time_us(owner.pid) != Some(owner.start_time_us)
        {
            return None;
        }
        // SAFETY: copies only rectangles from a current, frontmost, bound private window's display.
        let value = take_json(unsafe { hd_private_layout(owner.pid, owner.window_id) });
        serde_json::from_value(value).ok()
    }
    fn private_window_idle(&self, pid: i32) -> bool {
        // SAFETY: the driver checks the bound private PID, secure input and aggregate idle time.
        unsafe { hd_private_window_idle(pid) == 1 }
    }

    fn physical_controls_released(&self) -> bool {
        // SAFETY: read-only aggregate pointer and modifier state.
        unsafe { hd_manual_controls_released() == 1 }
    }

    fn current_owner(&self) -> Option<ProcessIdentity> {
        front_window_identity()
    }

    fn current_pointer(&self) -> Option<DesktopLogicalPt> {
        pointer_location()
    }

    fn move_pointer(&self, pt: DesktopLogicalPt, source_tag: i64) -> Result<(), String> {
        // SAFETY: posts tagged CGEvent mouse move after preflight check inside driver.
        map_post_rc(
            unsafe { hd_move_pointer(pt.x, pt.y, source_tag) },
            "move_pointer",
        )
    }

    fn mouse_down(&self, button: u8, pt: DesktopLogicalPt, source_tag: i64) -> Result<(), String> {
        // SAFETY: posts tagged CGEvent mouse down after preflight check inside driver.
        map_post_rc(
            unsafe { hd_mouse_button(1, i32::from(button), pt.x, pt.y, source_tag) },
            "mouse_down",
        )
    }

    fn mouse_up(&self, button: u8, pt: DesktopLogicalPt, source_tag: i64) -> Result<(), String> {
        // SAFETY: posts tagged CGEvent mouse up after preflight check inside driver.
        map_post_rc(
            unsafe { hd_mouse_button(0, i32::from(button), pt.x, pt.y, source_tag) },
            "mouse_up",
        )
    }

    fn mouse_down_clicks(
        &self,
        button: u8,
        click_count: u8,
        pt: DesktopLogicalPt,
        source_tag: i64,
    ) -> Result<(), String> {
        // SAFETY: posts tagged CGEvent mouse down with explicit click state.
        map_post_rc(
            unsafe {
                hd_mouse_button_clicks(
                    1,
                    i32::from(button),
                    i32::from(click_count),
                    pt.x,
                    pt.y,
                    source_tag,
                )
            },
            "mouse_down_clicks",
        )
    }

    fn mouse_up_clicks(
        &self,
        button: u8,
        click_count: u8,
        pt: DesktopLogicalPt,
        source_tag: i64,
    ) -> Result<(), String> {
        // SAFETY: posts tagged CGEvent mouse up with explicit click state.
        map_post_rc(
            unsafe {
                hd_mouse_button_clicks(
                    0,
                    i32::from(button),
                    i32::from(click_count),
                    pt.x,
                    pt.y,
                    source_tag,
                )
            },
            "mouse_up_clicks",
        )
    }

    fn mouse_drag(&self, button: u8, pt: DesktopLogicalPt, source_tag: i64) -> Result<(), String> {
        // SAFETY: posts tagged CGEvent mouse drag after preflight check inside driver.
        map_post_rc(
            unsafe { hd_mouse_drag(i32::from(button), pt.x, pt.y, source_tag) },
            "mouse_drag",
        )
    }

    fn mouse_delta(
        &self,
        dx: i64,
        dy: i64,
        buttons_mask: i32,
        flags: u64,
        source_tag: i64,
    ) -> Result<(), String> {
        crate::metal_driver::post_mouse_delta(dx, dy, buttons_mask, flags, source_tag)
    }

    fn key_down(&self, key_code: u16, source_tag: i64) -> Result<(), String> {
        // SAFETY: posts tagged CGEvent key down after preflight check inside driver.
        map_post_rc(unsafe { hd_key_event(1, key_code, source_tag) }, "key_down")
    }

    fn key_up(&self, key_code: u16, source_tag: i64) -> Result<(), String> {
        // SAFETY: posts tagged CGEvent key up after preflight check inside driver.
        map_post_rc(unsafe { hd_key_event(0, key_code, source_tag) }, "key_up")
    }

    fn set_modifiers(&self, mask: u64, source_tag: i64) -> Result<(), String> {
        // SAFETY: posts tagged CGEvent flags changed after preflight check inside driver.
        map_post_rc(
            unsafe { hd_set_modifiers(mask, source_tag) },
            "set_modifiers",
        )
    }

    fn type_unicode(&self, utf8_chunk: &str, source_tag: i64) -> Result<(), String> {
        let c_text = CString::new(utf8_chunk).map_err(|_| "invalid_type_unicode".to_string())?;
        // SAFETY: c_text is NUL-terminated UTF-8 for the duration of the FFI call.
        map_post_rc(
            unsafe { hd_type_unicode(c_text.as_ptr(), source_tag) },
            "type_unicode",
        )
    }

    fn scroll(
        &self,
        pt: DesktopLogicalPt,
        dx: i32,
        dy: i32,
        source_tag: i64,
    ) -> Result<(), String> {
        // SAFETY: posts tagged CGEvent scroll wheel event after preflight check inside driver.
        map_post_rc(
            unsafe { hd_scroll(pt.x, pt.y, dx, dy, source_tag) },
            "scroll",
        )
    }

    fn open_app(&self, query: &str) -> Result<ProcessIdentity, String> {
        open_app_by_name(query)
    }

    fn validate_target(
        &self,
        owner: &ProcessIdentity,
        point: DesktopLogicalPt,
    ) -> Result<(), String> {
        if private_web_pid() != 0 && crate::metal_driver::stream_sequence() == 0 {
            return Err("capture_stopped".into());
        }
        // SAFETY: the dedicated window uses the compositor's stacking order; native apps use AX.
        if unsafe { hd_hit_owner(owner.pid, point.x, point.y) } != 1 {
            if private_web_pid() > 0 && owner.pid == private_web_pid() {
                return Err("private_target_obscured".into());
            }
            return Err("target_outside_window_or_obscured".to_string());
        }
        Ok(())
    }

    fn validate_keyboard(&self, owner: &ProcessIdentity) -> Result<(), String> {
        if private_web_pid() != 0 && crate::metal_driver::stream_sequence() == 0 {
            return Err("capture_stopped".into());
        }
        // SAFETY: the dedicated window uses only process, window and secure-input status.
        match unsafe { hd_has_keyboard_focus(owner.pid) } {
            1 => Ok(()),
            -2 => Err("keyboard_focus_unverified:private_owner".to_string()),
            -3 => Err("keyboard_focus_unverified:secure_input".to_string()),
            -4 => Err("keyboard_focus_unverified:window_not_front".to_string()),
            -5 => Err("keyboard_focus_unverified:app_not_active".to_string()),
            -6 => Err("keyboard_focus_unverified:changed".to_string()),
            _ => Err("keyboard_focus_unverified".to_string()),
        }
    }

    fn is_attached(&self) -> bool {
        true
    }
}

#[allow(unsafe_code)]
pub(crate) fn click_detail(image: &str, x: i32, y: i32) -> Option<String> {
    #[cfg(target_os = "macos")]
    if let Ok(src) = CString::new(image) {
        // SAFETY: src is a masked in-memory frame and lives through the synchronous crop.
        let v = take_json(unsafe { hd_click_detail(src.as_ptr(), x, y) });
        return v["png"]
            .as_str()
            .filter(|p| !p.is_empty())
            .map(str::to_owned);
    }
    let _ = (image, x, y);
    None
}

pub(crate) fn dock_point(path: &str) -> Option<DesktopLogicalPt> {
    dock_position(path, 1)
}
pub(crate) fn dock_reveal_point(path: &str) -> Option<DesktopLogicalPt> {
    dock_position(path, 2)
}
#[allow(unsafe_code)]
fn dock_position(path: &str, expected: i32) -> Option<DesktopLogicalPt> {
    #[cfg(target_os = "macos")]
    {
        let app = CString::new(path).ok()?;
        let mut pt = DesktopLogicalPt { x: 0., y: 0. };
        // SAFETY: valid pointers for the synchronous lookup. A reveal hint (2)
        // never satisfies the exact URL and hit-test requirement for clicking (1).
        if unsafe { hd_dock_point(app.as_ptr(), &mut pt.x, &mut pt.y) } == expected
            && pt.x.is_finite()
            && pt.y.is_finite()
        {
            return Some(pt);
        }
    }
    let _ = (path, expected);
    None
}
#[allow(unsafe_code)]
pub(crate) fn spotlight_matches(expected: &str) -> bool {
    #[cfg(target_os = "macos")]
    if let Ok(s) = CString::new(expected) {
        // SAFETY: no retained pointer or returned text. The system process must own the field.
        return unsafe { hd_spotlight_matches(s.as_ptr()) == 1 };
    }
    let _ = expected;
    false
}

/// Validate a foreground task entry without sending any input or changing the active window.
pub fn verify_foreground_entry(
    expected: &crate::process_identity::OwnerFence,
    current: &ProcessIdentity,
    safety: (u64, u64),
    query: &str,
    goal: &str,
    app: &ResolvedApp,
) -> Result<(), String> {
    use crate::desktop_brain::check_mid_loop_open_app_risk;
    use studio_seams::task_guards::{guard_goal, GoalGuard};

    expected.verify(current, safety.0, safety.1)?;
    let path = std::path::Path::new(&app.path);
    let stem = path
        .file_stem()
        .and_then(|n| n.to_str())
        .unwrap_or_default();
    if private_web_pid() != 0
        || !crate::target_app::is_valid_app_target(query)
        || ![app.name.as_str(), app.bundle_id.as_str(), stem]
            .iter()
            .any(|name| name.eq_ignore_ascii_case(query.trim()))
        || !path.is_absolute()
        || path.extension().is_none_or(|ext| ext != "app")
        || app.path.chars().any(char::is_control)
        || app.bundle_id.is_empty()
        || app.bundle_id == "com.agentkernel.studio.next.desktop"
        || app.bundle_id != current.bundle_id
        || app.bundle_id != expected.expected.bundle_id
        || app.running_pid != current.pid
    {
        return Err("desktop_target_not_front".into());
    }
    for name in [query, &app.name, &app.bundle_id] {
        check_mid_loop_open_app_risk(name, "")?;
    }
    if !matches!(
        guard_goal(&app.bundle_id, goal),
        GoalGuard::Ready {
            needs_saved_scene: false,
            ..
        }
    ) {
        return Err("desktop_app_needs_confirmation".into());
    }
    Ok(())
}

#[cfg(test)]
mod foreground_entry_tests {
    use super::*;
    use crate::process_identity::OwnerFence;
    #[test]
    fn reuse_requires_exact_target_and_stable_owner() {
        let app = ResolvedApp {
            path: "/System/Applications/Notes.app".into(),
            bundle_id: "com.apple.Notes".into(),
            name: "备忘录".into(),
            running_pid: 41,
        };
        let original = ProcessIdentity {
            pid: 41,
            start_time_us: 123,
            window_id: 71,
            bundle_id: app.bundle_id.clone(),
            epoch: 3,
            human_seq: 8,
        };
        let first = OwnerFence::new(original.clone()).unwrap();
        let valid = |current: &ProcessIdentity, query: &str| {
            verify_foreground_entry(&first, current, (3, 8), query, "新建一条笔记", &app)
        };
        for query in ["com.apple.Notes", "Notes", "备忘录"] {
            valid(&original, query).unwrap();
        }
        for query in ["Note", "Safari", ""] {
            assert!(valid(&original, query).is_err());
        }
        for changed in [
            ProcessIdentity {
                bundle_id: "com.apple.Safari".into(),
                ..original.clone()
            },
            ProcessIdentity {
                bundle_id: String::new(),
                ..original.clone()
            },
            ProcessIdentity {
                pid: 42,
                ..original.clone()
            },
            ProcessIdentity {
                start_time_us: 456,
                ..original.clone()
            },
            ProcessIdentity {
                window_id: 72,
                ..original.clone()
            },
        ] {
            assert!(valid(&changed, "Notes").is_err());
        }
        assert!(verify_foreground_entry(&first, &original, (3, 9), "Notes", "继续", &app).is_err());
        assert!(verify_foreground_entry(&first, &original, (4, 8), "Notes", "继续", &app).is_err());
        let unsafe_app = ResolvedApp {
            name: "Terminal".into(),
            ..app.clone()
        };
        assert!(
            verify_foreground_entry(&first, &original, (3, 8), "Notes", "继续", &unsafe_app)
                .is_err()
        );
        let wrong_pid = ResolvedApp {
            running_pid: 42,
            ..app
        };
        assert!(
            verify_foreground_entry(&first, &original, (3, 8), "Notes", "继续", &wrong_pid)
                .is_err()
        );
    }
}
