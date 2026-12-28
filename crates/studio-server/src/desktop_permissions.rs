use crate::studio_runtime::{now_epoch_ms, StudioAppState};
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

pub const PERMISSION_IDS: [&str; 4] = [
    "accessibility",
    "post_event",
    "input_monitoring",
    "screen_capture",
];
pub const PROBE_SCHEMA: &str = "studio-hyperdive-permissions-probe/v1";
const PROBE_TIMEOUT: Duration = Duration::from_secs(5);
const DOCTOR_TIMEOUT: Duration = Duration::from_secs(5);

pub fn routes() -> Router<Arc<StudioAppState>> {
    Router::new()
        .route("/api/desktop/permissions", get(api_permissions))
        .route("/api/desktop/permissions/probe", post(api_probe))
        .route(
            "/api/desktop/permissions/open-settings",
            post(api_open_settings),
        )
}

#[derive(Debug, Deserialize)]
pub struct AuthQuery {
    token: Option<String>,
}

fn fail(status: StatusCode, error: &str) -> Response {
    (status, Json(json!({"ok": false, "error": error}))).into_response()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Tri {
    Yes,
    No,
    Unknown,
}

impl Tri {
    fn from_opt(v: Option<bool>) -> Self {
        match v {
            Some(true) => Self::Yes,
            Some(false) => Self::No,
            None => Self::Unknown,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Functional {
    Yes,
    No,
    Unverified,
    NotVerifiable,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PermissionState {
    pub id: &'static str,
    pub authorized: Tri,
    pub functional: Functional,
    pub functional_detail: Option<String>,
    pub functional_checked_at_ms: Option<u64>,
    pub active: Tri,
    pub active_detail: &'static str,
    pub settings_url: &'static str,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ResponsibleApp {
    pub name: String,
    pub path: String,
    pub launched_from_terminal: bool,
    pub bundle_found: bool,
}

// OS-INVARIANT: these are the public System Settings privacy anchors; sending events is governed by the Accessibility list, so both share one pane.
pub fn settings_url(id: &str) -> Option<&'static str> {
    match id {
        "accessibility" | "post_event" => {
            Some("x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility")
        }
        "input_monitoring" => {
            Some("x-apple.systempreferences:com.apple.preference.security?Privacy_ListenEvent")
        }
        "screen_capture" => {
            Some("x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture")
        }
        _ => None,
    }
}

fn doctor_key(id: &str) -> &'static str {
    match id {
        "accessibility" => "ax_trusted",
        "post_event" => "post_event_access",
        "input_monitoring" => "input_monitoring_access",
        _ => "screen_capture_access",
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbeEntry {
    pub functional: Functional,
    pub detail: Option<String>,
    pub checked_at_ms: u64,
    pub authorized_at_probe: Tri,
}

// RATIONALE: the probe is an explicit user action and its result is only valid for the authorization it ran under; the cache lives in memory and dies with the server.
type ProbeCache = Mutex<Vec<(String, ProbeEntry)>>;

fn probe_cache() -> &'static ProbeCache {
    static CACHE: OnceLock<ProbeCache> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(Vec::new()))
}

fn cache_key(workspace_bin: &Path, id: &str) -> String {
    format!("{}|{id}", workspace_bin.display())
}

// Security invariant: functional is never inferred from authorized; without a probe it is Unverified, sending events is NotVerifiable read-only, and a probe taken under a different authorization is discarded.
pub fn build_states(
    doctor_caps: Option<&Value>,
    daemon_status: Option<&Value>,
    probes: &[(String, Option<ProbeEntry>)],
) -> Vec<PermissionState> {
    PERMISSION_IDS
        .iter()
        .map(|id| {
            let authorized = Tri::from_opt(
                doctor_caps
                    .and_then(|c| c.get(doctor_key(id)))
                    .and_then(Value::as_bool),
            );
            let probe = probes
                .iter()
                .find(|(k, _)| k == id)
                .and_then(|(_, p)| p.clone())
                .filter(|p| p.authorized_at_probe == authorized);
            let (functional, functional_detail, functional_checked_at_ms) = if *id == "post_event" {
                (
                    Functional::NotVerifiable,
                    Some("post_event_not_read_only".to_string()),
                    None,
                )
            } else if let Some(p) = probe {
                (p.functional, p.detail, Some(p.checked_at_ms))
            } else {
                (Functional::Unverified, None, None)
            };
            let (active, active_detail) = active_state(id, daemon_status);
            PermissionState {
                id,
                authorized,
                functional,
                functional_detail,
                functional_checked_at_ms,
                active,
                active_detail,
                settings_url: settings_url(id).unwrap_or_default(),
            }
        })
        .collect()
}

// RATIONALE: `doctor` runs in a fresh process, so its capture_active/event_tap_active are always false; "in use right now" can only come from the running daemon.
fn active_state(id: &str, daemon: Option<&Value>) -> (Tri, &'static str) {
    let Some(d) = daemon else {
        return (Tri::No, "daemon_not_running");
    };
    match id {
        "screen_capture" => match d.get("capture_active").and_then(Value::as_bool) {
            Some(v) => (Tri::from_opt(Some(v)), "daemon_capture_active"),
            None => (Tri::Unknown, "daemon_field_missing"),
        },
        "input_monitoring" => match d.get("event_tap_active").and_then(Value::as_bool) {
            Some(v) => (Tri::from_opt(Some(v)), "daemon_event_tap_active"),
            None => (Tri::Unknown, "daemon_field_missing"),
        },
        "post_event" => match d.get("held_tickets").and_then(Value::as_u64) {
            Some(n) => (Tri::from_opt(Some(n > 0)), "daemon_held_tickets"),
            None => (Tri::Unknown, "daemon_field_missing"),
        },
        _ => match d.get("ax_in_use").and_then(Value::as_bool) {
            Some(v) => (Tri::from_opt(Some(v)), "daemon_ax_in_use"),
            None => (Tri::Unknown, "daemon_field_missing"),
        },
    }
}

// OS-INVARIANT: macOS attributes privacy grants to the responsible app; for a CLI child that is the outermost .app bundle in its parent chain (Terminal for a terminal launch, the desktop shell for a shell launch), otherwise the binary itself.
pub fn responsible_app(chain: &[String], own_binary: &Path) -> ResponsibleApp {
    let bundle = chain.iter().rev().find_map(|p| {
        let idx = p.find(".app/Contents/MacOS/")?;
        Some(p[..idx + 4].to_string())
    });
    match bundle {
        Some(path) => {
            let name = Path::new(&path)
                .file_stem()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_else(|| path.clone());
            let launched_from_terminal = is_terminal_app(&name);
            ResponsibleApp {
                name,
                path,
                launched_from_terminal,
                bundle_found: true,
            }
        }
        None => ResponsibleApp {
            name: own_binary
                .file_name()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_default(),
            path: own_binary.display().to_string(),
            launched_from_terminal: false,
            bundle_found: false,
        },
    }
}

fn is_terminal_app(name: &str) -> bool {
    matches!(
        name,
        "Terminal"
            | "iTerm"
            | "iTerm2"
            | "Warp"
            | "WezTerm"
            | "Alacritty"
            | "kitty"
            | "Ghostty"
            | "Hyper"
            | "Tabby"
    )
}

fn parent_chain() -> Vec<String> {
    let mut out = Vec::new();
    let mut pid = std::process::id();
    for _ in 0..32 {
        let Ok(o) = Command::new("/bin/ps")
            .args(["-o", "ppid=", "-o", "comm=", "-p", &pid.to_string()])
            .stdin(Stdio::null())
            .output()
        else {
            break;
        };
        let line = String::from_utf8_lossy(&o.stdout).trim().to_string();
        let mut parts = line.splitn(2, char::is_whitespace);
        let ppid: u32 = parts
            .next()
            .and_then(|v| v.trim().parse().ok())
            .unwrap_or(0);
        let comm = parts.next().unwrap_or("").trim().to_string();
        if !comm.is_empty() {
            out.push(comm);
        }
        if ppid <= 1 || ppid == pid {
            break;
        }
        pid = ppid;
    }
    out
}

fn run_with_timeout(bin: &Path, arg: &str, limit: Duration) -> Result<Vec<u8>, &'static str> {
    let mut child = Command::new(bin)
        .arg(arg)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| "desktop_permissions_spawn_failed")?;
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if start.elapsed() > limit => {
                let _ = child.kill();
                let _ = child.wait();
                return Err("desktop_permissions_probe_timeout");
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(20)),
            Err(_) => return Err("desktop_permissions_spawn_failed"),
        }
    }
    let out = child
        .wait_with_output()
        .map_err(|_| "desktop_permissions_spawn_failed")?;
    Ok(out.stdout)
}

fn hyperdive_bin(state: &StudioAppState) -> Result<PathBuf, &'static str> {
    let bin = state
        .hyperdive_bin
        .clone()
        .ok_or("hyperdive_binary_not_configured")?;
    if !bin.is_file() {
        return Err("hyperdive_binary_missing");
    }
    Ok(bin)
}

fn doctor_caps(bin: &Path) -> Result<Value, &'static str> {
    let out = run_with_timeout(bin, "doctor", DOCTOR_TIMEOUT)?;
    let v: Value =
        serde_json::from_slice(&out).map_err(|_| "desktop_permissions_doctor_unreadable")?;
    v.get("capabilities")
        .cloned()
        .filter(Value::is_object)
        .ok_or("desktop_permissions_doctor_unreadable")
}

fn snapshot(state: &StudioAppState) -> Value {
    let bin = hyperdive_bin(state);
    let (caps, doctor_error) = match &bin {
        Ok(b) => match doctor_caps(b) {
            Ok(c) => (Some(c), None),
            Err(e) => (None, Some(e)),
        },
        Err(e) => (None, Some(*e)),
    };
    let st = state.hyperdive.status();
    let daemon = st.daemon_status.as_ref().filter(|_| st.running);
    let probes: Vec<(String, Option<ProbeEntry>)> = {
        let cache = probe_cache().lock().map(|c| c.clone()).unwrap_or_default();
        PERMISSION_IDS
            .iter()
            .map(|id| {
                let key = bin.as_ref().map(|b| cache_key(b, id)).unwrap_or_default();
                (
                    id.to_string(),
                    cache
                        .iter()
                        .find(|(k, _)| *k == key)
                        .map(|(_, p)| p.clone()),
                )
            })
            .collect()
    };
    let mut items = build_states(caps.as_ref(), daemon, &probes);
    if state.desktop_gate.is_driving() {
        for item in &mut items {
            item.active = Tri::Yes;
            item.active_detail = "desktop_task_driving";
        }
    }
    let own = bin
        .clone()
        .unwrap_or_else(|_| PathBuf::from("studio-hyperdive"));
    json!({
        "ok": true,
        "platform": std::env::consts::OS,
        "checked_at_ms": now_epoch_ms(),
        "doctor_error": doctor_error,
        "daemon_running": daemon.is_some(),
        "responsible_app": responsible_app(&parent_chain(), &own),
        "items": items,
    })
}

async fn api_permissions(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return fail(StatusCode::UNAUTHORIZED, "unauthorized");
    }
    let s = state.clone();
    match tokio::task::spawn_blocking(move || snapshot(&s)).await {
        Ok(v) => Json(v).into_response(),
        Err(_) => fail(
            StatusCode::INTERNAL_SERVER_ERROR,
            "desktop_permissions_failed",
        ),
    }
}

// RATIONALE: the probe output is a versioned contract; anything else (an older binary that only prints usage) means the probe is not wired yet and every item stays Unverified.
pub type ProbeAnswer = (String, Functional, Option<String>);

pub fn parse_probe(out: &[u8]) -> Result<Vec<ProbeAnswer>, &'static str> {
    let v: Value =
        serde_json::from_slice(out).map_err(|_| "desktop_permissions_probe_unsupported")?;
    if v.get("schema").and_then(Value::as_str) != Some(PROBE_SCHEMA) {
        return Err("desktop_permissions_probe_unsupported");
    }
    let mut res = Vec::new();
    for id in ["accessibility", "input_monitoring", "screen_capture"] {
        let e = v.get(id);
        let f = match e.and_then(|e| e.get("ok")).and_then(Value::as_bool) {
            Some(true) => Functional::Yes,
            Some(false) => Functional::No,
            None => Functional::Unverified,
        };
        let detail = e
            .and_then(|e| e.get("detail"))
            .and_then(Value::as_str)
            .map(|s| s.chars().take(200).collect());
        res.push((id.to_string(), f, detail));
    }
    Ok(res)
}

fn probe(state: &StudioAppState) -> Result<Value, &'static str> {
    let bin = hyperdive_bin(state)?;
    let caps = doctor_caps(&bin)?;
    let out = run_with_timeout(&bin, "permissions-probe", PROBE_TIMEOUT)?;
    let parsed = parse_probe(&out)?;
    let now = now_epoch_ms();
    let mut cache = probe_cache()
        .lock()
        .map_err(|_| "desktop_permissions_failed")?;
    for (id, f, detail) in parsed {
        let key = cache_key(&bin, &id);
        let authorized = Tri::from_opt(caps.get(doctor_key(&id)).and_then(Value::as_bool));
        cache.retain(|(k, _)| *k != key);
        cache.push((
            key,
            ProbeEntry {
                functional: f,
                detail,
                checked_at_ms: now,
                authorized_at_probe: authorized,
            },
        ));
    }
    Ok(json!({"ok": true}))
}

async fn api_probe(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return fail(StatusCode::UNAUTHORIZED, "unauthorized");
    }
    let s = state.clone();
    match tokio::task::spawn_blocking(move || probe(&s).map(|_| snapshot(&s))).await {
        Ok(Ok(v)) => Json(v).into_response(),
        Ok(Err(code)) => {
            let status = match code {
                "desktop_permissions_probe_unsupported"
                | "hyperdive_binary_not_configured"
                | "hyperdive_binary_missing" => StatusCode::NOT_IMPLEMENTED,
                "desktop_permissions_probe_timeout" => StatusCode::GATEWAY_TIMEOUT,
                _ => StatusCode::BAD_GATEWAY,
            };
            fail(status, code)
        }
        Err(_) => fail(
            StatusCode::INTERNAL_SERVER_ERROR,
            "desktop_permissions_failed",
        ),
    }
}

#[derive(Debug, Deserialize)]
pub struct OpenBody {
    item: String,
}

// Security invariant: only the four allowlisted System Settings anchors can be opened, and only on an explicit click; nothing here requests a permission or shows a system prompt.
async fn api_open_settings(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    Json(body): Json<OpenBody>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return fail(StatusCode::UNAUTHORIZED, "unauthorized");
    }
    let Some(url) = settings_url(&body.item) else {
        return fail(StatusCode::BAD_REQUEST, "desktop_permissions_unknown_item");
    };
    // RATIONALE: STUDIO_SETTINGS_OPENER lets tests and smoke runs record the call instead of opening System Settings on the developer's Mac.
    let opener = std::env::var_os("STUDIO_SETTINGS_OPENER")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/usr/bin/open"));
    if std::env::var_os("STUDIO_SETTINGS_OPENER").is_none() && std::env::consts::OS != "macos" {
        return fail(
            StatusCode::NOT_IMPLEMENTED,
            "desktop_permissions_macos_only",
        );
    }
    match Command::new(opener)
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
    {
        Ok(s) if s.success() => Json(json!({"ok": true, "url": url})).into_response(),
        _ => fail(StatusCode::BAD_GATEWAY, "desktop_permissions_open_failed"),
    }
}
