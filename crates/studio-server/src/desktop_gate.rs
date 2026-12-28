use crate::studio_runtime::{
    active_thread_permission_and_bot, now_epoch_ms, AuthQuery, StudioAppState,
};
use crate::web_task_window;
use axum::extract::{Path as AxPath, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use studio_gateway::account_vault::AccountVendor;
use studio_gateway::live_adapters::OfficialCliInventory;
use studio_glacier::egress_client::{scan_payload_for_secrets, sha256_hex};
use studio_glacier::freeze_boundary::generate_owner_token_hex;
use studio_glacier::kernel_store::OutboxLane;
use studio_glacier::process_supervisor::{kill_process_group_immediate, ProcessGroupHandle};
use studio_orchestrator::governance::PermissionMode;
use studio_seams::pending_action::{
    PendingActionError, PendingActionLedger, PendingBinding, PendingState, PENDING_TTL_MS,
};
use studio_seams::task_guards::{
    guard_goal, is_valid_bundle_id, is_web_task_url, resolve_leading_zero, GoalGuard,
};
use studio_seams::{
    classify_desktop_risk, parse_effort_for_context, DesktopActionRisk, DesktopSessionLease,
};

#[path = "desktop_chat_bridge.rs"]
pub mod chat_bridge;
#[path = "desktop_continuation.rs"]
mod continuation;

const CONFIRM_RUN: &str = "确认执行";
const CONFIRM_SAVED: &str = "已保存，确认执行";
const MAX_GOAL_BYTES: usize = 1200;
pub(crate) const DEFAULT_MAX_DURATION_MS: u64 = 0;
const MIN_DURATION_MS: u64 = 10_000;
const MAX_DURATION_MS: u64 = 4 * 60 * 60 * 1_000;
const MAX_EXPLICIT_ROUNDS: u32 = 500;

pub(crate) fn routes() -> Router<Arc<StudioAppState>> {
    Router::new()
        .route("/api/hyperdive/apps", get(api_apps))
        .route("/api/hyperdive/session/{id}", get(api_dive_session))
        .route("/api/hyperdive/visual-task", post(api_visual_task))
        .route("/api/hyperdive/step", post(api_step))
        .route("/api/hyperdive/halt", post(api_hyperdive_halt))
        .route(
            "/api/hyperdive/sessions/{session_id}/stop",
            post(api_hyperdive_session_stop),
        )
        .route("/api/hyperdive/resume", post(api_hyperdive_resume))
        .route(
            "/api/hyperdive/settings",
            get(api_get_hyperdive_settings).post(api_post_hyperdive_settings),
        )
        .route(
            "/api/hyperdive/memory/clear",
            post(api_clear_hyperdive_memory),
        )
        .route(
            "/api/hyperdive/session-lease",
            get(api_get_session_lease).post(api_post_session_lease),
        )
        .route(
            "/api/hyperdive/pending/{pending_id}/confirm",
            post(api_confirm),
        )
        .route(
            "/api/hyperdive/pending/{pending_id}/cancel",
            post(api_cancel),
        )
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HyperDiveSettings {
    pub hotkey: String,
    pub model_speed: String,
    pub mouse_speed: String,
    pub custom_instructions: String,
    pub type_while_working: bool,
    pub safety_policy: String,
    pub default_execution_mode: String,
    pub multi_color_cursor: bool,
    pub max_concurrent_sessions: u8,
    pub updated_at_ms: u64,
}

impl Default for HyperDiveSettings {
    fn default() -> Self {
        Self {
            hotkey: "Option+Space".to_string(),
            model_speed: "balanced".to_string(),
            mouse_speed: "normal".to_string(),
            custom_instructions: String::new(),
            type_while_working: true,
            safety_policy: "confirm_high_risk".to_string(),
            default_execution_mode: "pure_vision".to_string(),
            multi_color_cursor: true,
            max_concurrent_sessions: 1,
            updated_at_ms: 0,
        }
    }
}

#[derive(Debug, Deserialize, Default)]
struct HyperDiveSettingsPatch {
    hotkey: Option<String>,
    model_speed: Option<String>,
    mouse_speed: Option<String>,
    custom_instructions: Option<String>,
    type_while_working: Option<bool>,
    safety_policy: Option<String>,
    default_execution_mode: Option<String>,
    multi_color_cursor: Option<bool>,
    max_concurrent_sessions: Option<u8>,
}

#[derive(Debug, Deserialize, Default)]
struct HyperDiveHaltBody {
    #[serde(default)]
    reason: String,
    #[serde(default)]
    session_id: Option<String>,
}

pub fn load_hyperdive_settings(state: &StudioAppState) -> HyperDiveSettings {
    state
        .kernel_store
        .lock()
        .ok()
        .and_then(|s| s.get_hyperdive_settings_json().ok().flatten())
        .and_then(|raw| serde_json::from_str::<HyperDiveSettings>(&raw).ok())
        .unwrap_or_default()
}

#[derive(Debug, Default)]
pub struct DesktopGate {
    pending: Mutex<Pending>,
    leases: Mutex<BTreeMap<(String, String), DesktopSessionLease>>,
    busy: Arc<AtomicBool>,
    estop_hook_installed: AtomicBool,
    hyperdive_halted: AtomicBool,
    hyperdive_halt_epoch: AtomicU64,
    active_visual_sessions: Mutex<BTreeMap<String, u32>>,
    memory_epoch: AtomicU64,
    continuation: continuation::Continuations,
}

pub(crate) fn is_dive_id(id: &str) -> bool {
    id.strip_prefix("hd-")
        .is_some_and(|v| v.len() == 36 && v.chars().all(|c| c.is_ascii_hexdigit() || c == '-'))
}

fn dive_scope(project: &str, id: &str) -> String {
    sha256_hex(format!("{project}\0{id}").as_bytes())
}

async fn api_dive_session(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    AxPath(id): AxPath<String>,
) -> Response {
    if let Err(resp) = check_token(&state, &headers, &q) {
        return resp;
    }
    if !is_dive_id(&id) {
        return fail(StatusCode::BAD_REQUEST, "invalid_dive_session");
    }
    let (project, _) = state.active_scope();
    let scope = dive_scope(&project, &id);
    let history = state
        .kernel_store
        .lock()
        .ok()
        .and_then(|store| store.dive_history(&scope).ok());
    let Some(rows) = history else {
        return fail(
            StatusCode::INTERNAL_SERVER_ERROR,
            "dive_history_unavailable",
        );
    };
    let items = rows
        .iter()
        .filter_map(|r| serde_json::from_str::<Value>(r).ok())
        .collect::<Vec<_>>();
    let stream = state.desktop_gate.live_stream(&state, Some(&scope));
    Json(json!({"ok":true,"session_id":id,"project_id":project,"history":items,"stream":stream}))
        .into_response()
}

impl DesktopGate {
    pub(crate) fn live_stream(&self, state: &StudioAppState, scope: Option<&str>) -> Option<Value> {
        if self.is_halted() || state.estop.is_engaged() {
            return None;
        }
        let now = now_epoch_ms();
        self.active_session_ids().into_iter().find_map(|id|{
            if !id.starts_with("hd-")||id.contains('/')||scope.is_some_and(|key|!id.ends_with(key)){return None;}
            let raw=std::fs::read(state.data_dir.join("visual-evidence").join(&id).join("stream.json")).ok()?;
            let m:Value=serde_json::from_slice(&raw).ok()?;
            let at=m["at_ms"].as_u64()?;
            if now.abs_diff(at)>1800 || m["frame"].as_u64()?==0 {return None;}
            Some(json!({"id":id,"frame":m["frame"],"yielding":m["yielding"]==true,"pid":m["pid"],"window_id":m["window_id"],"last_frame_ms":m["last_frame_ms"]}))
        })
    }

    pub fn is_driving(&self) -> bool {
        self.busy.load(Ordering::SeqCst)
    }

    pub fn is_halted(&self) -> bool {
        self.hyperdive_halted.load(Ordering::SeqCst)
    }

    pub fn halt_epoch(&self) -> u64 {
        self.hyperdive_halt_epoch.load(Ordering::SeqCst)
    }

    pub fn clear_halt(&self) {
        self.hyperdive_halted.store(false, Ordering::SeqCst);
    }

    pub fn register_visual_session(&self, session_id: String, pgid: u32) {
        if let Ok(mut map) = self.active_visual_sessions.lock() {
            map.insert(session_id, pgid);
        }
    }

    pub fn unregister_visual_session(&self, session_id: &str) {
        if let Ok(mut map) = self.active_visual_sessions.lock() {
            map.remove(session_id);
        }
    }

    pub fn active_session_ids(&self) -> Vec<String> {
        self.active_visual_sessions
            .try_lock()
            .map(|m| m.keys().cloned().collect())
            .unwrap_or_default()
    }

    pub fn is_waiting(&self, now_ms: u64) -> bool {
        self.pending.try_lock().is_ok_and(|pending| {
            pending.actions.keys().any(|id| {
                pending.ledger.get(id).is_some_and(|r| {
                    r.state == PendingState::AwaitingChoice && r.expires_at_ms > now_ms
                })
            })
        })
    }

    pub fn grant_session_lease(
        &self,
        workspace_id: &str,
        thread_id: &str,
        estop_epoch: u64,
        now_ms: u64,
    ) -> Result<DesktopSessionLease, String> {
        let lease_id = generate_owner_token_hex().map_err(|_| "random_unavailable".to_string())?;
        let lease = DesktopSessionLease {
            lease_id,
            workspace_id: workspace_id.to_string(),
            thread_id: thread_id.to_string(),
            granted_estop_epoch: estop_epoch,
            granted_at_ms: now_ms,
            active: true,
        };
        let mut guard = self
            .leases
            .lock()
            .map_err(|_| "desktop_gate_poisoned".to_string())?;
        guard.insert(
            (workspace_id.to_string(), thread_id.to_string()),
            lease.clone(),
        );
        Ok(lease)
    }

    pub fn revoke_session_lease(
        &self,
        workspace_id: &str,
        thread_id: &str,
    ) -> Option<DesktopSessionLease> {
        let mut guard = self.leases.lock().ok()?;
        let mut removed = guard.remove(&(workspace_id.to_string(), thread_id.to_string()))?;
        removed.active = false;
        Some(removed)
    }

    pub fn active_session_lease(
        &self,
        workspace_id: &str,
        thread_id: &str,
        current_estop_epoch: u64,
    ) -> Option<DesktopSessionLease> {
        let guard = self.leases.lock().ok()?;
        guard
            .get(&(workspace_id.to_string(), thread_id.to_string()))
            .filter(|lease| lease.is_valid(current_estop_epoch))
            .cloned()
    }

    pub fn has_valid_session_lease(
        &self,
        workspace_id: &str,
        thread_id: &str,
        current_estop_epoch: u64,
    ) -> bool {
        self.active_session_lease(workspace_id, thread_id, current_estop_epoch)
            .is_some()
    }

    pub fn has_any_valid_session_lease(&self, current_estop_epoch: u64) -> bool {
        self.leases.try_lock().is_ok_and(|guard| {
            guard
                .values()
                .any(|lease| lease.is_valid(current_estop_epoch))
        })
    }
}

/// Level-2 / Level-3 HyperDive-only Halt (J1).
///
/// Security & Isolation Invariant:
/// - Kills ONLY active HyperDive visual-task / desktop process groups (either one `session_id`
///   or all active desktop tasks) and releases held HID buttons/keys via the isolated daemon/CLI.
/// - NEVER engages Studio global E-Stop (`state.estop`).
/// - NEVER stops or blocks normal chat turns, coding tools, PTY sessions, or continuous voice.
pub fn halt_hyperdive(
    state: &Arc<StudioAppState>,
    reason: &str,
    session_id: Option<&str>,
) -> Value {
    let clean_reason = if reason.trim().is_empty() {
        "user_hyperdive_halt"
    } else {
        reason.trim()
    };
    let halt_epoch = state
        .desktop_gate
        .hyperdive_halt_epoch
        .fetch_add(1, Ordering::SeqCst)
        .saturating_add(1);

    state.desktop_gate.continuation.clear();
    let killed_sessions: Vec<String> = {
        let mut sessions = state
            .desktop_gate
            .active_visual_sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match session_id.map(str::trim).filter(|s| !s.is_empty()) {
            Some(target_sid) => {
                if let Some(pgid) = sessions.remove(target_sid) {
                    kill_process_group_immediate(pgid);
                    vec![target_sid.to_string()]
                } else {
                    Vec::new()
                }
            }
            None => {
                let drained: Vec<(String, u32)> =
                    sessions.iter().map(|(k, v)| (k.clone(), *v)).collect();
                sessions.clear();
                for (_, pgid) in &drained {
                    kill_process_group_immediate(*pgid);
                }
                drained.into_iter().map(|(k, _)| k).collect()
            }
        }
    };

    let all_halted = session_id.is_none()
        || state
            .desktop_gate
            .active_visual_sessions
            .lock()
            .map(|m| m.is_empty())
            .unwrap_or(true);

    if all_halted {
        state
            .desktop_gate
            .hyperdive_halted
            .store(true, Ordering::SeqCst);
        if let Ok(mut pending) = state.desktop_gate.pending.lock() {
            pending.actions.clear();
            pending.ledger = PendingActionLedger::default();
        }
        if let Ok(mut leases) = state.desktop_gate.leases.lock() {
            leases.clear();
        }
    }

    // Release any held mouse button / modifier key asynchronously so halt returns immediately.
    let hd = Arc::clone(&state.hyperdive);
    let bin = state.hyperdive_bin.clone();
    let release_reason = clean_reason.to_string();
    let _ = std::thread::Builder::new()
        .name("hyperdive-halt-release".to_string())
        .spawn(move || {
            let via_daemon = hd
                .emergency_stop(&release_reason)
                .is_ok_and(|val| val.get("running") != Some(&Value::Bool(false)));
            if !via_daemon {
                if let Some(bin_path) = bin.filter(|p| p.is_file()) {
                    let _ = Command::new(bin_path)
                        .arg("release-all")
                        .stdin(Stdio::null())
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .status();
                }
            }
        });

    let payload = json!({
        "ok": true,
        "halted": all_halted,
        "halt_epoch": halt_epoch,
        "session_id": session_id,
        "killed_sessions": killed_sessions,
        "reason": clean_reason,
        "estop_engaged": state.estop.is_engaged(),
        "chat_unaffected": true
    });
    state.emit_push_in_lane(OutboxLane::Control, "hyperdive_halted", payload.clone());
    state.capsule.notify_changed();
    payload
}

async fn api_hyperdive_halt(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    body: Option<Json<HyperDiveHaltBody>>,
) -> Response {
    if let Err(resp) = check_token(&state, &headers, &q) {
        return resp;
    }
    let opts = body.map(|Json(b)| b).unwrap_or_default();
    let res = halt_hyperdive(&state, &opts.reason, opts.session_id.as_deref());
    Json(res).into_response()
}

async fn api_hyperdive_session_stop(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    AxPath(session_id): AxPath<String>,
) -> Response {
    if let Err(resp) = check_token(&state, &headers, &q) {
        return resp;
    }
    let res = halt_hyperdive(&state, "stop_single_hyperdive_session", Some(&session_id));
    Json(res).into_response()
}

async fn api_hyperdive_resume(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
) -> Response {
    if let Err(resp) = check_token(&state, &headers, &q) {
        return resp;
    }
    if state.estop.is_engaged() {
        return fail(StatusCode::CONFLICT, "estop_engaged");
    }
    state.desktop_gate.clear_halt();
    let _ = state.hyperdive.reset_stop_with_human_confirmation(true);
    let payload = json!({
        "ok": true,
        "halted": false,
        "halt_epoch": state.desktop_gate.halt_epoch(),
        "estop_engaged": false
    });
    state.emit_push_in_lane(OutboxLane::Control, "hyperdive_halted", payload.clone());
    state.capsule.notify_changed();
    Json(payload).into_response()
}

async fn api_get_hyperdive_settings(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
) -> Response {
    if let Err(resp) = check_token(&state, &headers, &q) {
        return resp;
    }
    let settings = load_hyperdive_settings(&state);
    Json(json!({ "ok": true, "settings": settings })).into_response()
}

async fn api_post_hyperdive_settings(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    Json(patch): Json<HyperDiveSettingsPatch>,
) -> Response {
    if let Err(resp) = check_token(&state, &headers, &q) {
        return resp;
    }
    let mut next = load_hyperdive_settings(&state);
    if let Some(hotkey) = patch.hotkey {
        let trimmed = hotkey.trim();
        if trimmed.is_empty() || trimmed.len() > 64 {
            return fail(StatusCode::BAD_REQUEST, "invalid_hotkey");
        }
        next.hotkey = trimmed.to_string();
    }
    if let Some(model_speed) = patch.model_speed {
        match model_speed.trim() {
            "fast" | "balanced" | "accurate" => next.model_speed = model_speed.trim().to_string(),
            _ => return fail(StatusCode::BAD_REQUEST, "invalid_model_speed"),
        }
    }
    if let Some(mouse_speed) = patch.mouse_speed {
        match mouse_speed.trim() {
            "slow" | "normal" | "fast" => next.mouse_speed = mouse_speed.trim().to_string(),
            _ => return fail(StatusCode::BAD_REQUEST, "invalid_mouse_speed"),
        }
    }
    if let Some(custom) = patch.custom_instructions {
        if custom.chars().count() > 4000 {
            return fail(StatusCode::BAD_REQUEST, "custom_instructions_too_long");
        }
        next.custom_instructions = custom;
    }
    if let Some(tw) = patch.type_while_working {
        next.type_while_working = tw;
    }
    if let Some(policy) = patch.safety_policy {
        match policy.trim() {
            "confirm_high_risk" | "confirm_every_task" | "session_lease" => {
                next.safety_policy = policy.trim().to_string()
            }
            _ => return fail(StatusCode::BAD_REQUEST, "invalid_safety_policy"),
        }
    }
    if let Some(mode) = patch.default_execution_mode {
        match mode.trim() {
            "pure_vision" | "assisted_native" | "browser_enhanced" => {
                next.default_execution_mode = mode.trim().to_string()
            }
            _ => return fail(StatusCode::BAD_REQUEST, "invalid_execution_mode"),
        }
    }
    if let Some(mc) = patch.multi_color_cursor {
        next.multi_color_cursor = mc;
    }
    if let Some(max_s) = patch.max_concurrent_sessions {
        if !(1..=6).contains(&max_s) {
            return fail(StatusCode::BAD_REQUEST, "invalid_max_concurrent_sessions");
        }
        next.max_concurrent_sessions = max_s;
    }
    next.updated_at_ms = now_epoch_ms();
    let Ok(serialized) = serde_json::to_string(&next) else {
        return fail(
            StatusCode::INTERNAL_SERVER_ERROR,
            "serialize_settings_failed",
        );
    };
    let Ok(mut store) = state.kernel_store.lock() else {
        return fail(
            StatusCode::INTERNAL_SERVER_ERROR,
            "kernel_store_lock_poisoned",
        );
    };
    if let Err(err) = store.set_hyperdive_settings_json(&serialized) {
        return fail(StatusCode::INTERNAL_SERVER_ERROR, &err.to_string());
    }
    drop(store);
    state.emit_push("hyperdive_settings_updated", json!({ "settings": next }));
    Json(json!({ "ok": true, "settings": next })).into_response()
}

async fn api_clear_hyperdive_memory(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
) -> Response {
    if let Err(resp) = check_token(&state, &headers, &q) {
        return resp;
    }
    let Ok(mut store) = state.kernel_store.lock() else {
        return fail(
            StatusCode::INTERNAL_SERVER_ERROR,
            "kernel_store_lock_poisoned",
        );
    };
    let Ok(cleared) = store.clear_hyperdive_task_memory() else {
        return fail(StatusCode::INTERNAL_SERVER_ERROR, "dive_clear_failed");
    };
    state
        .desktop_gate
        .memory_epoch
        .fetch_add(1, Ordering::SeqCst);
    state.desktop_gate.continuation.clear();
    drop(store);
    state.emit_push("hyperdive_memory_cleared", json!({ "cleared": cleared }));
    Json(json!({ "ok": true, "cleared": true, "entries_removed": cleared })).into_response()
}

/// Registers an idempotent host-side release hook on `state.estop` so even if a `visual-task`
/// child is `SIGKILL`ed mid-drag or mid-hotkey, the HyperDive UDS daemon (or fallback CLI)
/// immediately releases all held buttons/modifiers so no key or button can ever stick.
pub fn register_estop_release_hook(state: &Arc<StudioAppState>) {
    if state
        .desktop_gate
        .estop_hook_installed
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return;
    }
    let hyperdive = Arc::clone(&state.hyperdive);
    let hyperdive_bin = state.hyperdive_bin.clone();
    state.estop.register_release_hook(move || {
        // CONCURRENCY: never block E-Stop atomic latch & killpg fanout on UDS or child spawn.
        let hd = Arc::clone(&hyperdive);
        let bin = hyperdive_bin.clone();
        let _ = std::thread::Builder::new()
            .name("estop-hyperdive-release".to_string())
            .spawn(move || {
                let via_daemon = hd
                    .emergency_stop("host_estop_release_hook")
                    .is_ok_and(|val| val.get("running") != Some(&Value::Bool(false)));
                if !via_daemon {
                    if let Some(bin_path) = bin.filter(|p| p.is_file()) {
                        let _ = Command::new(bin_path)
                            .arg("release-all")
                            .stdin(Stdio::null())
                            .stdout(Stdio::null())
                            .stderr(Stdio::null())
                            .status();
                    }
                }
            });
    });
}

#[derive(Debug, Default)]
struct Pending {
    ledger: PendingActionLedger,
    actions: BTreeMap<String, StoredAction>,
}

#[derive(Debug, Clone, Serialize)]
struct StoredAction {
    #[serde(skip_serializing_if = "Option::is_none")]
    after_task: Option<String>,
    target: String,
    user_words: String,
    work: Work,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "snake_case")]
enum Work {
    Visual(Box<VisualPlan>),
    Step(Value),
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct VisualPlan {
    pub(crate) goal: String,
    pub(crate) dive: Option<(String, String)>,
    pub(crate) backend: &'static str,
    pub(crate) account_slot: Option<String>,
    pub(crate) account_label: Option<String>,
    pub(crate) model_id: String,
    pub(crate) effort: String,
    pub(crate) mode: &'static str,
    pub(crate) max_rounds: u32,
    pub(crate) max_duration_ms: u64,
    pub(crate) expected_display: Option<String>,
    pub(crate) needs_saved_scene: bool,
    pub(crate) web_url: Option<String>,
    pub(crate) desktop_scope: bool,
}

#[derive(Debug)]
struct BusyGuard(Arc<AtomicBool>);

impl BusyGuard {
    fn acquire(flag: &Arc<AtomicBool>) -> Option<Self> {
        flag.compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .ok()
            .map(|_| Self(Arc::clone(flag)))
    }
}

impl Drop for BusyGuard {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

#[derive(Debug, Deserialize)]
struct VisualTaskBody {
    #[serde(default)]
    after_task: Option<String>,
    goal: String,
    #[serde(default)]
    project_id: String,
    #[serde(default)]
    session_id: String,
    #[serde(default = "default_backend")]
    backend: String,
    #[serde(default)]
    account_slot: String,
    #[serde(default = "default_model")]
    model_id: String,
    #[serde(default = "default_effort")]
    effort: String,
    #[serde(default = "default_mode")]
    mode: String,
    #[serde(default = "default_rounds")]
    max_rounds: u32,
    #[serde(default = "default_duration_ms")]
    max_duration_ms: u64,
    #[serde(default)]
    dry_run: bool,
    #[serde(default)]
    target_app: String,
    #[serde(default)]
    desktop_scope: bool,
    #[serde(default)]
    web_url: String,
    #[serde(default)]
    client_window_id: String,
}

#[derive(Debug, Deserialize)]
struct SessionLeaseQuery {
    token: Option<String>,
    workspace_id: Option<String>,
    thread_id: Option<String>,
}

#[derive(Debug, Deserialize)]
struct SessionLeaseBody {
    #[serde(default = "default_true", alias = "active")]
    grant: bool,
    #[serde(default)]
    workspace_id: String,
    #[serde(default)]
    thread_id: String,
}

fn default_true() -> bool {
    true
}
fn default_backend() -> String {
    "codex".to_string()
}
fn default_model() -> String {
    "gpt-5.3-codex".to_string()
}
fn default_effort() -> String {
    "low".to_string()
}
fn default_mode() -> String {
    "drive_mouse_only".to_string()
}
fn default_rounds() -> u32 {
    0
}
fn default_duration_ms() -> u64 {
    DEFAULT_MAX_DURATION_MS
}

pub(crate) fn is_valid_app_display_name(target: &str) -> bool {
    let trimmed = target.trim();
    !trimmed.is_empty()
        && trimmed.len() <= 128
        && !trimmed.starts_with('-')
        && !trimmed.contains('\0')
        && !trimmed.contains('/')
        && !trimmed.contains('\\')
        && !trimmed.contains("..")
        && !trimmed.contains("://")
        && !trimmed.chars().any(char::is_control)
}

/// Classifies target + goal risk across both bundle IDs / URLs and localized Chinese/English app names.
pub(crate) fn classify_target_and_goal_risk(
    resolved_target: &str,
    raw_target: &str,
    goal: &str,
) -> (DesktopActionRisk, Option<&'static str>) {
    let (r1, reason1) = classify_desktop_risk(resolved_target, goal);
    if r1 == DesktopActionRisk::HighRisk {
        return (r1, reason1);
    }
    let (r2, reason2) = classify_desktop_risk(raw_target, goal);
    if r2 == DesktopActionRisk::HighRisk {
        return (r2, reason2);
    }
    let combined = format!(
        "{} {}",
        resolved_target.to_ascii_lowercase(),
        raw_target.to_ascii_lowercase()
    );
    const HIGH_RISK_LOCALIZED_TARGETS: &[(&str, &str)] = &[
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
    for (needle, reason) in HIGH_RISK_LOCALIZED_TARGETS {
        if combined.contains(needle) {
            return (DesktopActionRisk::HighRisk, Some(reason));
        }
    }
    (DesktopActionRisk::Routine, None)
}

pub(crate) fn ensure_hyperdive_running_sync(state: &Arc<StudioAppState>) -> Result<(), String> {
    register_estop_release_hook(state);
    if state.estop.is_engaged() {
        return Err("estop_engaged".to_string());
    }
    if state.desktop_gate.is_halted() {
        return Err("hyperdive_halted".into());
    }
    if state.hyperdive.status().running {
        return Ok(());
    }
    let session = state.hyperdive.start_daemon()?;
    state.emit_push("hyperdive_state", json!(session));
    state.capsule.notify_changed();
    Ok(())
}

async fn ensure_hyperdive_running(state: &Arc<StudioAppState>) -> Result<(), Response> {
    register_estop_release_hook(state);
    if state.estop.is_engaged() {
        return Err(fail(StatusCode::CONFLICT, "estop_engaged"));
    }
    let worker = Arc::clone(state);
    let started = tokio::task::spawn_blocking(move || ensure_hyperdive_running_sync(&worker)).await;
    match started {
        Ok(Ok(())) => Ok(()),
        Ok(Err(err)) if err == "estop_engaged" => Err(fail(StatusCode::CONFLICT, &err)),
        Ok(Err(err))
            if err.contains("hyperdive_binary_missing") || err.contains("not_configured") =>
        {
            Err(fail(
                StatusCode::SERVICE_UNAVAILABLE,
                "hyperdive_binary_missing",
            ))
        }
        Ok(Err(err)) => Err(fail(
            StatusCode::CONFLICT,
            &format!("hyperdive_autostart_failed:{err}"),
        )),
        Err(err) => Err(fail(
            StatusCode::INTERNAL_SERVER_ERROR,
            &format!("join_error:{err}"),
        )),
    }
}

async fn api_get_session_lease(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<SessionLeaseQuery>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({ "error": "unauthorized" })),
        )
            .into_response();
    }
    let (active_ws, active_thr, _, _) = active_thread_permission_and_bot(&state);
    let ws = q
        .workspace_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&active_ws)
        .to_string();
    let thr = q
        .thread_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&active_thr)
        .to_string();
    let estop_engaged = state.estop.is_engaged();
    let estop_epoch = state.estop.current_epoch();
    let lease = if estop_engaged {
        None
    } else {
        state
            .desktop_gate
            .active_session_lease(&ws, &thr, estop_epoch)
    };
    Json(json!({
        "ok": true,
        "active": lease.is_some(),
        "estop_engaged": estop_engaged,
        "estop_epoch": estop_epoch,
        "workspace_id": ws,
        "thread_id": thr,
        "lease": lease,
    }))
    .into_response()
}

async fn api_post_session_lease(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    Json(body): Json<SessionLeaseBody>,
) -> Response {
    if let Err(resp) = check_token(&state, &headers, &q) {
        return resp;
    }
    let (active_ws, active_thr, mode, _) = active_thread_permission_and_bot(&state);
    let ws = if body.workspace_id.trim().is_empty() {
        active_ws
    } else {
        body.workspace_id.trim().to_string()
    };
    let thr = if body.thread_id.trim().is_empty() {
        active_thr
    } else {
        body.thread_id.trim().to_string()
    };

    if !body.grant {
        let revoked = state.desktop_gate.revoke_session_lease(&ws, &thr);
        state.emit_push_in_lane(
            OutboxLane::Control,
            "desktop_session_lease",
            json!({
                "action": "revoked",
                "workspace_id": ws,
                "thread_id": thr,
                "had_lease": revoked.is_some(),
            }),
        );
        return Json(json!({
            "ok": true,
            "active": false,
            "revoked": true,
            "workspace_id": ws,
            "thread_id": thr,
            "estop_epoch": state.estop.current_epoch(),
        }))
        .into_response();
    }

    if mode == PermissionMode::Plan {
        return fail(StatusCode::FORBIDDEN, "permission_mode_plan_readonly");
    }
    if state.estop.is_engaged() {
        return fail(StatusCode::CONFLICT, "estop_engaged");
    }
    register_estop_release_hook(&state);
    let epoch = state.estop.current_epoch();
    let lease = match state
        .desktop_gate
        .grant_session_lease(&ws, &thr, epoch, now_epoch_ms())
    {
        Ok(l) => l,
        Err(err) => return fail(StatusCode::INTERNAL_SERVER_ERROR, &err),
    };
    state.emit_push_in_lane(
        OutboxLane::Control,
        "desktop_session_lease",
        json!({ "action": "granted", "lease": lease }),
    );
    Json(json!({
        "ok": true,
        "active": true,
        "estop_epoch": epoch,
        "lease": lease,
    }))
    .into_response()
}

#[derive(Debug, Deserialize)]
struct ConfirmBody {
    project_id: String,
    thread_id: String,
    client_window_id: String,
    intent_digest: String,
    choice: String,
}

#[derive(Debug, Deserialize)]
struct CancelBody {
    project_id: String,
    thread_id: String,
}

fn fail(status: StatusCode, code: &str) -> Response {
    (status, Json(json!({ "ok": false, "error": code }))).into_response()
}

fn check_token(
    state: &StudioAppState,
    headers: &HeaderMap,
    query: &AuthQuery,
) -> Result<(), Response> {
    if state.verify_token(headers, query.token.as_deref()) {
        Ok(())
    } else {
        Err((
            StatusCode::UNAUTHORIZED,
            Json(json!({ "error": "unauthorized" })),
        )
            .into_response())
    }
}

fn check_may_act(state: &Arc<StudioAppState>) -> Result<(String, String), Response> {
    let (project_id, thread_id, mode, _) = active_thread_permission_and_bot(state);
    if mode == PermissionMode::Plan {
        return Err(fail(StatusCode::FORBIDDEN, "permission_mode_plan_readonly"));
    }
    Ok((project_id, thread_id))
}

async fn api_apps(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
) -> Response {
    if let Err(resp) = check_token(&state, &headers, &q) {
        return resp;
    }
    let Some(bin) = state.hyperdive_bin.clone().filter(|p| p.is_file()) else {
        return fail(StatusCode::SERVICE_UNAVAILABLE, "hyperdive_binary_missing");
    };
    let listed = tokio::task::spawn_blocking(move || {
        Command::new(bin)
            .arg("apps")
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
    })
    .await;
    match listed {
        Ok(Ok(out)) if out.status.success() => match serde_json::from_slice::<Value>(&out.stdout) {
            Ok(mut v) => {
                if let Some(apps) = v["apps"].as_array_mut() {
                    let mut seen = BTreeSet::new();
                    apps.retain(|a| seen.insert(a["bundle_id"].to_string()));
                }
                Json(json!({ "ok": true, "apps": v["apps"] })).into_response()
            }
            Err(_) => fail(StatusCode::BAD_GATEWAY, "apps_list_unreadable"),
        },
        _ => fail(StatusCode::BAD_GATEWAY, "apps_list_failed"),
    }
}

async fn api_visual_task(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    Json(body): Json<VisualTaskBody>,
) -> Response {
    if let Err(resp) = check_token(&state, &headers, &q) {
        return resp;
    }
    if state.estop.is_engaged() {
        return fail(StatusCode::CONFLICT, "estop_engaged");
    }
    let goal = body.goal.trim().to_string();
    if goal.is_empty() {
        return fail(StatusCode::BAD_REQUEST, "empty_goal");
    }
    if goal.len() > MAX_GOAL_BYTES {
        return fail(StatusCode::BAD_REQUEST, "goal_too_long");
    }
    // Security invariant: autonomous visual loops are unattended, so `max` and `persistent` efforts are rejected.
    let effort = match parse_effort_for_context(body.effort.trim(), true) {
        Ok(e) => e.as_str().to_string(),
        Err(err) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "ok": false, "error": err.code(), "detail": format!("{err:?}") })),
            )
                .into_response();
        }
    };
    let mode = match body.mode.as_str() {
        "drive_mouse_only" => "drive_mouse_only",
        "drive_mixed" => "drive_mixed",
        _ => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({
                    "ok": false,
                    "error": "non_drive_mode_rejected",
                    "allowed_modes": ["drive_mouse_only", "drive_mixed"]
                })),
            )
                .into_response();
        }
    };
    let backend = match body.backend.as_str() {
        "codex" | "codex_app_server" => "codex",
        "acp" | "antigravity_acp" => "acp",
        "claude" => "claude",
        "gemini" => "gemini",
        _ => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({
                    "ok": false,
                    "error": "unsupported_visual_backend",
                    "allowed_backends": ["codex", "acp", "claude", "gemini"]
                })),
            )
                .into_response();
        }
    };
    if let Err(resp) = find_programs(&state, backend) {
        return resp;
    }
    let account = match account_for(&state, backend, body.account_slot.trim()) {
        Ok(found) => found,
        Err(resp) => return resp,
    };
    let web_url = Some(body.web_url.trim().to_string()).filter(|u| !u.is_empty());
    if web_url.as_deref().is_some_and(|u| !is_web_task_url(u)) {
        return fail(StatusCode::BAD_REQUEST, "invalid_web_url");
    }
    let live_env: BTreeMap<String, String> = std::env::vars().collect();
    let outgoing = format!("{goal}\n{}", web_url.as_deref().unwrap_or_default());
    if let Err(err) = scan_payload_for_secrets(&outgoing, &live_env) {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({ "ok": false, "error": "egress_blocked", "detail": format!("{err:?}") })),
        )
            .into_response();
    }
    let max_rounds = if body.max_rounds == 0 {
        0
    } else {
        body.max_rounds.min(MAX_EXPLICIT_ROUNDS)
    };
    let max_duration_ms = if body.max_duration_ms == 0 {
        DEFAULT_MAX_DURATION_MS
    } else {
        body.max_duration_ms.clamp(MIN_DURATION_MS, MAX_DURATION_MS)
    };
    let dive = if body.session_id.is_empty() {
        None
    } else {
        if !is_dive_id(&body.session_id)
            || body.session_id != body.client_window_id
            || body.project_id != state.active_scope().0
        {
            return fail(StatusCode::CONFLICT, "dive_session_changed");
        }
        if body.model_id.trim().is_empty()
            || body.model_id.len() > 140
            || chat_bridge::model_explicitly_text_only(&body.model_id)
        {
            return fail(StatusCode::BAD_REQUEST, "visual_model_required");
        }
        Some((body.project_id.clone(), body.session_id.clone()))
    };
    if body.desktop_scope && (dive.is_none() || web_url.is_some()) {
        return fail(
            StatusCode::BAD_REQUEST,
            "desktop_scope_requires_independent_session",
        );
    }
    let mut plan = VisualPlan {
        dive,
        goal: goal.clone(),
        backend,
        account_slot: account.as_ref().map(|a| a.slot_id.clone()),
        account_label: account.map(|a| a.label),
        model_id: body.model_id.trim().to_string(),
        effort,
        mode,
        max_rounds,
        max_duration_ms,
        expected_display: None,
        needs_saved_scene: false,
        web_url: web_url.clone(),
        desktop_scope: body.desktop_scope,
    };
    if body
        .after_task
        .as_ref()
        .is_some_and(|id| body.dry_run || plan.dive.is_none() || id.is_empty() || id.len() > 160)
    {
        return fail(StatusCode::CONFLICT, "dive_followup_stale");
    }
    if body.dry_run {
        return run_visual(state, None, plan, String::new(), true, None, None).await;
    }
    let target = match web_url {
        Some(url) => url,
        None if plan.desktop_scope && body.target_app.trim().is_empty() => "Desktop".to_owned(),
        None => body.target_app.trim().to_string(),
    };
    if plan.web_url.is_none() && is_web_task_url(&target) {
        return fail(StatusCode::BAD_REQUEST, "target_app_required");
    }
    if !is_valid_bundle_id(&target)
        && !is_web_task_url(&target)
        && !is_valid_app_display_name(&target)
    {
        return fail(StatusCode::BAD_REQUEST, "target_app_required");
    }

    let independent = plan.dive.is_some();
    let (project_id, thread_id) = match &plan.dive {
        Some(scope) => scope.clone(),
        None => match check_may_act(&state) {
            Ok(scope) => scope,
            Err(resp) => return resp,
        },
    };
    if state.desktop_gate.is_halted() {
        return fail(StatusCode::CONFLICT, "hyperdive_halted");
    }
    let explicitly_enabled = state.hyperdive.status().running;
    if independent && !explicitly_enabled {
        return fail(StatusCode::CONFLICT, "hyperdive_disabled_enable_in_ui");
    }
    if let Err(resp) = ensure_hyperdive_running(&state).await {
        return resp;
    }

    // Fast path: active single-session routine lease dispatches routine tasks immediately without a per-task confirmation card.
    // High-risk targets/goals, leading-zero ambiguities, and unsaved Blender scenes ALWAYS require explicit click confirmation.
    let (risk, _risk_reason) = classify_target_and_goal_risk(&target, &target, &plan.goal);
    let current_epoch = state.estop.current_epoch();
    let policy = load_hyperdive_settings(&state).safety_policy;
    let lease_valid = !state.estop.is_engaged()
        && policy != "confirm_every_task"
        && ((independent && explicitly_enabled && policy == "confirm_high_risk")
            || state
                .desktop_gate
                .has_valid_session_lease(&project_id, &thread_id, current_epoch));
    if lease_valid && risk == DesktopActionRisk::Routine {
        match guard_goal(&target, &plan.goal) {
            GoalGuard::Refuse(code) => return fail(StatusCode::CONFLICT, code),
            GoalGuard::Ready {
                expected_display,
                needs_saved_scene: false,
            } => {
                plan.expected_display = expected_display;
                let Some(busy) = BusyGuard::acquire(&state.desktop_gate.busy) else {
                    return fail(StatusCode::CONFLICT, "desktop_task_running");
                };
                state.emit_push_in_lane(
                    OutboxLane::Control,
                    "desktop_action_lease_dispatched",
                    json!({
                        "project_id": project_id,
                        "thread_id": thread_id,
                        "target_app": target,
                        "user_words": goal,
                        "estop_epoch": current_epoch,
                    }),
                );
                return run_visual(
                    state,
                    Some(current_epoch),
                    plan,
                    target,
                    false,
                    Some(busy),
                    body.after_task,
                )
                .await;
            }
            GoalGuard::ChooseLeadingZero { .. }
            | GoalGuard::Ready {
                needs_saved_scene: true,
                ..
            } => {}
        }
    }

    propose(
        &state,
        &body.client_window_id,
        StoredAction {
            after_task: body.after_task,
            target,
            user_words: goal,
            work: Work::Visual(Box::new(plan)),
        },
    )
}

async fn api_step(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    Json(mut body): Json<Value>,
) -> Response {
    if let Err(resp) = check_token(&state, &headers, &q) {
        return resp;
    }
    if state.estop.is_engaged() {
        return fail(StatusCode::CONFLICT, "estop_engaged");
    }
    register_estop_release_hook(&state);
    if !state.hyperdive.status().running {
        return fail(StatusCode::CONFLICT, "hyperdive_daemon_not_running");
    }
    let Some(fields) = body.as_object_mut() else {
        return fail(StatusCode::BAD_REQUEST, "invalid_step");
    };
    let window = fields
        .remove("client_window_id")
        .and_then(|v| v.as_str().map(str::to_string))
        .unwrap_or_default();
    fields.insert("activate".to_string(), Value::Bool(true));
    let target = body["owner"]["bundle_id"]
        .as_str()
        .unwrap_or("")
        .to_string();
    if !is_valid_bundle_id(&target) {
        return fail(StatusCode::BAD_REQUEST, "target_app_required");
    }
    let Some(user_words) = describe_step(&body["action"]) else {
        return fail(StatusCode::BAD_REQUEST, "invalid_step");
    };
    propose(
        &state,
        &window,
        StoredAction {
            after_task: None,
            target,
            user_words,
            work: Work::Step(body),
        },
    )
}

fn describe_step(action: &Value) -> Option<String> {
    match action["kind"].as_str()? {
        "click" => Some(format!(
            "点击屏幕坐标 ({}, {})",
            action["x"].as_i64()?,
            action["y"].as_i64()?
        )),
        "right_click" => Some(format!(
            "右键点击屏幕坐标 ({}, {})",
            action["x"].as_i64()?,
            action["y"].as_i64()?
        )),
        "double_click" => Some(format!(
            "双击屏幕坐标 ({}, {})",
            action["x"].as_i64()?,
            action["y"].as_i64()?
        )),
        "key" => Some(format!("按键 {}", action["key"].as_str()?)),
        "type_text" => Some(format!(
            "输入文本 ({} 字符)",
            action["text"].as_str()?.chars().count()
        )),
        "hotkey" => Some(format!("快捷键 {}", action["key"].as_str()?)),
        "drag" => Some(format!(
            "拖拽 ({}, {}) -> ({}, {})",
            action["from_x"].as_i64()?,
            action["from_y"].as_i64()?,
            action["to_x"].as_i64()?,
            action["to_y"].as_i64()?
        )),
        "scroll" => Some(format!(
            "滚动 ({}, {}) delta=({}, {})",
            action["x"].as_i64()?,
            action["y"].as_i64()?,
            action["dx"].as_i64()?,
            action["dy"].as_i64()?
        )),
        "open_app" => Some(format!("打开应用 {}", action["app_name"].as_str()?)),
        _ => None,
    }
}

fn propose(state: &Arc<StudioAppState>, window: &str, mut action: StoredAction) -> Response {
    let (project_id, thread_id) = match &action.work {
        Work::Visual(plan) if plan.dive.is_some() => plan.dive.clone().unwrap_or_default(),
        _ => match check_may_act(state) {
            Ok(scope) => scope,
            Err(resp) => return resp,
        },
    };
    let window_ok = (8..=64).contains(&window.len())
        && window
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-');
    if !window_ok {
        return fail(StatusCode::BAD_REQUEST, "client_window_id_required");
    }

    let mut choices = vec![CONFIRM_RUN.to_string()];
    let mut question = None;
    if let Work::Visual(plan) = &mut action.work {
        match guard_goal(&action.target, &plan.goal) {
            GoalGuard::Refuse(code) => return fail(StatusCode::CONFLICT, code),
            GoalGuard::ChooseLeadingZero {
                raw_token,
                choices: readings,
            } => {
                question = Some(json!({ "kind": "leading_zero", "token": raw_token }));
                choices = readings;
            }
            GoalGuard::Ready {
                expected_display,
                needs_saved_scene,
            } => {
                plan.expected_display = expected_display;
                plan.needs_saved_scene = needs_saved_scene;
                if needs_saved_scene {
                    question = Some(json!({ "kind": "saved_scene" }));
                    choices = vec![CONFIRM_SAVED.to_string()];
                }
            }
        }
    }

    let Ok(pending_id) = generate_owner_token_hex() else {
        return fail(StatusCode::INTERNAL_SERVER_ERROR, "random_unavailable");
    };
    let intent_digest = digest_of(&action);
    let now = now_epoch_ms();
    let options: Vec<Value> = choices
        .iter()
        .map(|c| {
            let literal = match &action.work {
                Work::Visual(plan) => {
                    resolve_leading_zero(&plan.goal, c).unwrap_or_else(|| plan.goal.clone())
                }
                Work::Step(_) => action.user_words.clone(),
            };
            json!({ "choice": c, "literal": literal })
        })
        .collect();
    let binding = PendingBinding {
        project_id: project_id.clone(),
        thread_id: thread_id.clone(),
        client_window_id: window.to_string(),
        intent_digest: intent_digest.clone(),
        target: action.target.clone(),
        estop_epoch: state.estop.current_epoch(),
    };

    let Ok(mut pending) = state.desktop_gate.pending.lock() else {
        return fail(StatusCode::INTERNAL_SERVER_ERROR, "desktop_gate_poisoned");
    };
    let Pending { ledger, actions } = &mut *pending;
    ledger.prune_expired(now);
    actions.retain(|id, _| ledger.get(id).is_some());
    if let Err(err) = ledger.register_bound(&pending_id, binding, &action.user_words, choices, now)
    {
        return fail(StatusCode::INTERNAL_SERVER_ERROR, error_code(&err));
    }
    let (risk, risk_reason) =
        classify_target_and_goal_risk(&action.target, &action.target, &action.user_words);
    let view = json!({
        "pending_id": pending_id,
        "project_id": project_id,
        "thread_id": thread_id,
        "client_window_id": window,
        "intent_digest": intent_digest,
        "target_app": action.target,
        "user_words": action.user_words,
        "risk": risk,
        "risk_reason": risk_reason,
        "options": options,
        "question": question,
        "plan": match &action.work {
            Work::Visual(plan) => json!(plan),
            Work::Step(_) => Value::Null,
        },
        "expires_in_ms": PENDING_TTL_MS,
    });
    actions.insert(pending_id, action);
    (
        StatusCode::ACCEPTED,
        Json(json!({ "ok": true, "executed": false, "pending": view })),
    )
        .into_response()
}

/// Stages a bound pending confirmation card on behalf of chat/capsule bridge callers.
#[allow(clippy::too_many_arguments)]
pub(crate) fn stage_pending_visual_task(
    state: &Arc<StudioAppState>,
    project_id: &str,
    thread_id: &str,
    client_window_id: &str,
    target: String,
    raw_target: &str,
    user_words: String,
    mut plan: VisualPlan,
) -> Result<Value, String> {
    let mut choices = vec![CONFIRM_RUN.to_string()];
    let mut question = None;
    match guard_goal(&target, &plan.goal) {
        GoalGuard::Refuse(code) => return Err(code.to_string()),
        GoalGuard::ChooseLeadingZero {
            raw_token,
            choices: readings,
        } => {
            question = Some(json!({ "kind": "leading_zero", "token": raw_token }));
            choices = readings;
        }
        GoalGuard::Ready {
            expected_display,
            needs_saved_scene,
        } => {
            plan.expected_display = expected_display;
            plan.needs_saved_scene = needs_saved_scene;
            if needs_saved_scene {
                question = Some(json!({ "kind": "saved_scene" }));
                choices = vec![CONFIRM_SAVED.to_string()];
            }
        }
    }
    let pending_id = generate_owner_token_hex().map_err(|_| "random_unavailable".to_string())?;
    let action = StoredAction {
        after_task: None,
        target: target.clone(),
        user_words: user_words.clone(),
        work: Work::Visual(Box::new(plan.clone())),
    };
    let intent_digest = digest_of(&action);
    let now = now_epoch_ms();
    let options: Vec<Value> = choices
        .iter()
        .map(|c| {
            let literal = resolve_leading_zero(&plan.goal, c).unwrap_or_else(|| plan.goal.clone());
            json!({ "choice": c, "literal": literal })
        })
        .collect();
    let binding = PendingBinding {
        project_id: project_id.to_string(),
        thread_id: thread_id.to_string(),
        client_window_id: client_window_id.to_string(),
        intent_digest: intent_digest.clone(),
        target: target.clone(),
        estop_epoch: state.estop.current_epoch(),
    };
    let mut pending = state
        .desktop_gate
        .pending
        .lock()
        .map_err(|_| "desktop_gate_poisoned".to_string())?;
    let Pending { ledger, actions } = &mut *pending;
    ledger.prune_expired(now);
    actions.retain(|id, _| ledger.get(id).is_some());
    ledger
        .register_bound(&pending_id, binding, &user_words, choices, now)
        .map_err(|e| error_code(&e).to_string())?;
    let (risk, risk_reason) = classify_target_and_goal_risk(&target, raw_target, &user_words);
    let view = json!({
        "pending_id": pending_id,
        "project_id": project_id,
        "thread_id": thread_id,
        "client_window_id": client_window_id,
        "intent_digest": intent_digest,
        "target_app": target,
        "display_name": raw_target,
        "user_words": user_words,
        "risk": risk,
        "risk_reason": risk_reason,
        "options": options,
        "question": question,
        "plan": json!(plan),
        "expires_in_ms": PENDING_TTL_MS,
    });
    actions.insert(pending_id, action);
    Ok(view)
}

async fn api_confirm(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    AxPath(pending_id): AxPath<String>,
    Json(body): Json<ConfirmBody>,
) -> Response {
    if let Err(resp) = check_token(&state, &headers, &q) {
        return resp;
    }
    if state.estop.is_engaged() {
        return fail(StatusCode::CONFLICT, "estop_engaged");
    }
    if state.desktop_gate.is_halted() {
        return fail(StatusCode::CONFLICT, "hyperdive_halted");
    }
    let (project_id, thread_id) =
        if is_dive_id(&body.thread_id) && body.thread_id == body.client_window_id {
            if !state.hyperdive.status().running {
                return fail(StatusCode::CONFLICT, "hyperdive_disabled_enable_in_ui");
            }
            (state.active_scope().0, body.thread_id.clone())
        } else {
            match check_may_act(&state) {
                Ok(scope) => scope,
                Err(resp) => return resp,
            }
        };
    if (&project_id, &thread_id) != (&body.project_id, &body.thread_id) {
        return fail(StatusCode::CONFLICT, "pending_scope_mismatch");
    }
    if let Err(resp) = ensure_hyperdive_running(&state).await {
        return resp;
    }
    let Some(busy) = BusyGuard::acquire(&state.desktop_gate.busy) else {
        return fail(StatusCode::CONFLICT, "desktop_task_running");
    };
    let epoch = state.estop.current_epoch();
    let taken = {
        let Ok(mut pending) = state.desktop_gate.pending.lock() else {
            return fail(StatusCode::INTERNAL_SERVER_ERROR, "desktop_gate_poisoned");
        };
        let Pending { ledger, actions } = &mut *pending;
        let Some(target) = actions.get(&pending_id).map(|a| a.target.clone()) else {
            return fail(StatusCode::NOT_FOUND, "pending_not_found");
        };
        let presented = PendingBinding {
            project_id,
            thread_id,
            client_window_id: body.client_window_id.clone(),
            intent_digest: body.intent_digest.clone(),
            target,
            estop_epoch: epoch,
        };
        ledger
            .confirm_bound(&pending_id, &presented, &body.choice, now_epoch_ms())
            .map(|_| actions.get(&pending_id).cloned())
    };
    let mut action = match taken {
        Ok(Some(action)) => action,
        Ok(None) => return fail(StatusCode::NOT_FOUND, "pending_not_found"),
        Err(err) => return fail(StatusCode::CONFLICT, error_code(&err)),
    };

    if let Work::Visual(plan) = &mut action.work {
        if let Some(goal) = resolve_leading_zero(&plan.goal, body.choice.trim()) {
            plan.goal = goal;
            match guard_goal(&action.target, &plan.goal) {
                GoalGuard::Refuse(code) => return fail(StatusCode::CONFLICT, code),
                GoalGuard::ChooseLeadingZero { .. } => {
                    drop(busy);
                    return propose(&state, &body.client_window_id, action);
                }
                GoalGuard::Ready {
                    expected_display, ..
                } => plan.expected_display = expected_display,
            }
        }
    }

    state.emit_push_in_lane(
        OutboxLane::Control,
        "desktop_action_confirmed",
        json!({
            "pending_id": pending_id,
            "target_app": action.target,
            "user_words": action.user_words,
            "choice": body.choice.trim(),
            "intent_digest": body.intent_digest,
        }),
    );
    match action.work {
        Work::Visual(plan) => {
            run_visual(
                state,
                Some(epoch),
                *plan,
                action.target,
                false,
                Some(busy),
                action.after_task,
            )
            .await
        }
        Work::Step(params) => run_step(state, epoch, params, busy).await,
    }
}

async fn api_cancel(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    AxPath(pending_id): AxPath<String>,
    Json(body): Json<CancelBody>,
) -> Response {
    if let Err(resp) = check_token(&state, &headers, &q) {
        return resp;
    }
    let Ok(mut pending) = state.desktop_gate.pending.lock() else {
        return fail(StatusCode::INTERNAL_SERVER_ERROR, "desktop_gate_poisoned");
    };
    match pending
        .ledger
        .cancel(&pending_id, &body.project_id, &body.thread_id)
    {
        Ok(()) => Json(json!({ "ok": true, "cancelled": true })).into_response(),
        Err(err) => fail(StatusCode::CONFLICT, error_code(&err)),
    }
}

fn digest_of(action: &StoredAction) -> String {
    sha256_hex(serde_json::to_string(action).unwrap_or_default().as_bytes())
}

fn error_code(err: &PendingActionError) -> &'static str {
    match err {
        PendingActionError::NotFound => "pending_not_found",
        PendingActionError::DuplicateId => "pending_duplicate",
        PendingActionError::ScopeMismatch => "pending_scope_mismatch",
        PendingActionError::AmbiguousResponseNotAllowed => "pending_ambiguous_reply",
        PendingActionError::InvalidChoice => "pending_invalid_choice",
        PendingActionError::AlreadyConsumed => "pending_already_used",
        PendingActionError::Cancelled => "pending_cancelled",
        PendingActionError::Expired => "pending_expired",
        PendingActionError::WindowMismatch => "pending_window_mismatch",
        PendingActionError::IntentMismatch => "pending_intent_mismatch",
        PendingActionError::StaleEstopEpoch => "pending_stale_estop",
    }
}

fn find_programs(state: &StudioAppState, backend: &str) -> Result<(PathBuf, PathBuf), Response> {
    let Some(hd_bin) = state.hyperdive_bin.clone().filter(|p| p.is_file()) else {
        return Err(fail(
            StatusCode::SERVICE_UNAVAILABLE,
            "hyperdive_binary_missing",
        ));
    };
    let cli = OfficialCliInventory::discover();
    let cli_path = match backend {
        "codex" => cli.codex.binary_path,
        "claude" => cli.claude.binary_path,
        "gemini" => cli.gemini.binary_path,
        _ => cli.agy_acp.binary_path,
    };
    let Some(cli_bin) = cli_path else {
        return Err(fail(
            StatusCode::SERVICE_UNAVAILABLE,
            &format!("official_cli_missing_for_{backend}_no_silent_fallback"),
        ));
    };
    Ok((hd_bin, cli_bin))
}

#[derive(Debug)]
struct TaskAccount {
    slot_id: String,
    label: String,
    env: BTreeMap<String, String>,
}

// Security invariant: a task runs with the account shown on the confirmation card. An account that is gone or belongs to another vendor stops the task; it never falls back to the login of the system.
fn account_for(
    state: &StudioAppState,
    backend: &str,
    slot: &str,
) -> Result<Option<TaskAccount>, Response> {
    if slot.is_empty() {
        return Ok(None);
    }
    let vendor = match backend {
        "codex" => AccountVendor::Codex,
        "claude" => AccountVendor::Claude,
        "gemini" => AccountVendor::Gemini,
        _ => AccountVendor::Antigravity,
    };
    let Ok(vault) = state.account_vault.lock() else {
        return Err(fail(
            StatusCode::INTERNAL_SERVER_ERROR,
            "account_vault_unavailable",
        ));
    };
    let Some(rec) = vault.get_record(slot).filter(|r| r.vendor == vendor) else {
        return Err(fail(StatusCode::NOT_FOUND, "account_slot_not_found"));
    };
    let _ = vault.ensure_isolated_keychain_unlocked(&rec);
    Ok(Some(TaskAccount {
        env: vault.isolation_env_for(&rec),
        slot_id: rec.slot_id,
        label: rec.label,
    }))
}

async fn run_step(
    state: Arc<StudioAppState>,
    epoch: u64,
    params: Value,
    busy: BusyGuard,
) -> Response {
    let worker = Arc::clone(&state);
    let done = tokio::task::spawn_blocking(move || {
        let _busy = busy;
        worker
            .estop
            .assert_dispatch_allowed(epoch)
            .map_err(|_| "estop_engaged".to_string())?;
        worker.hyperdive.execute_atomic_action(params)
    })
    .await;
    match done {
        Ok(Ok(res)) => Json(json!({ "ok": true, "result": res })).into_response(),
        Ok(Err(err)) => fail(StatusCode::CONFLICT, &err),
        Err(err) => fail(
            StatusCode::INTERNAL_SERVER_ERROR,
            &format!("join_error:{err}"),
        ),
    }
}

// Only numeric timing feedback crosses sessions. Never reuse text, commands or proof.
fn timing_scope(project: &str, plan: &VisualPlan, target: &str) -> Option<String> {
    let surface = if let Some(url) = &plan.web_url {
        let uri = url.parse::<axum::http::Uri>().ok()?;
        format!(
            "{}://{}",
            uri.scheme_str()?,
            uri.authority()?.as_str().to_ascii_lowercase()
        )
    } else {
        if plan.desktop_scope {
            format!("desktop:{target}")
        } else {
            format!("app:{target}")
        }
    };
    let key = serde_json::to_vec(&(
        project,
        plan.backend,
        &plan.account_slot,
        &plan.model_id,
        &plan.effort,
        plan.mode,
        surface,
    ))
    .ok()?;
    Some(format!("timing-v1-{}", sha256_hex(&key)))
}

fn checked_timing(value: &Value) -> Option<String> {
    let v = value.as_object()?;
    if v.len() != 4 {
        return None;
    }
    for (key, limit) in [
        ("turns", u32::MAX),
        ("checks", u32::MAX),
        ("late_per_mille", 1000),
        ("missed_per_mille", 1000),
    ] {
        if v.get(key)?.as_u64()? > u64::from(limit) {
            return None;
        }
    }
    Some(value.to_string())
}

async fn run_visual(
    state: Arc<StudioAppState>,
    epoch: Option<u64>,
    plan: VisualPlan,
    target: String,
    dry_run: bool,
    busy: Option<BusyGuard>,
    after_task: Option<String>,
) -> Response {
    let (hd_bin, cli_bin) = match find_programs(&state, plan.backend) {
        Ok(found) => found,
        Err(resp) => return resp,
    };
    let account = plan.account_slot.as_deref().unwrap_or_default();
    let account_env = match account_for(&state, plan.backend, account) {
        Ok(found) => found.map(|a| a.env).unwrap_or_default(),
        Err(resp) => return resp,
    };
    let scope = plan
        .dive
        .as_ref()
        .map(|(project, id)| dive_scope(project, id));
    let halt_epoch_at_start = state.desktop_gate.halt_epoch();
    let memory_epoch = state.desktop_gate.memory_epoch.load(Ordering::SeqCst);
    let stage_epoch = epoch.unwrap_or_default();
    let lineage = continuation::key(&plan, (stage_epoch, halt_epoch_at_start, memory_epoch));
    let eligible = !dry_run && continuation::eligible(&plan, &target);
    let prior = if let Some(scope) = scope.as_deref().filter(|_| !dry_run) {
        if state.estop.is_engaged()
            || state.desktop_gate.is_halted()
            || state.estop.current_epoch() != stage_epoch
            || plan
                .dive
                .as_ref()
                .is_none_or(|(ws, _)| *ws != state.active_scope().0)
            || !state.hyperdive.status().running
        {
            return fail(StatusCode::CONFLICT, "dive_session_changed");
        }
        match state
            .desktop_gate
            .continuation
            .take(scope, &lineage, after_task.as_deref())
        {
            Ok(datum) => datum.filter(|_| eligible),
            Err(()) => return fail(StatusCode::CONFLICT, "dive_followup_stale"),
        }
    } else {
        None
    };
    let used_context = prior.is_some();
    let outgoing = match prior.as_deref() {
        Some(s) => format!("{}\n{s}", plan.goal),
        None => plan.goal.clone(),
    };
    let visual_host = match plan.backend {
        "codex" => "chatgpt.com",
        "claude" => "api.anthropic.com",
        "gemini" => "generativelanguage.googleapis.com",
        _ => "antigravity.google",
    };
    let live_env: BTreeMap<String, String> = std::env::vars().collect();
    let Ok(recorded) = state.kernel_store.lock().map(|mut store| {
        store.record_egress_before_send_with_policy(
            "hyperdive_visual_task",
            visual_host,
            "subscription_only",
            &outgoing,
            &live_env,
            now_epoch_ms(),
        )
    }) else {
        return fail(
            StatusCode::INTERNAL_SERVER_ERROR,
            "kernel_store_lock_poisoned",
        );
    };
    if let Err(err) = recorded {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({ "ok": false, "error": "egress_blocked", "detail": err.to_string() })),
        )
            .into_response();
    }

    let badge = plan
        .dive
        .as_ref()
        .map(|(_, id)| id.get(3..7).unwrap_or("0000"))
        .unwrap_or("0000");
    let session_id = format!(
        "hd-{}-{badge}-{}",
        now_epoch_ms(),
        scope.as_deref().unwrap_or("legacy")
    );
    let evidence_dir = state.data_dir.join("visual-evidence").join(&session_id);
    let estop = Arc::clone(&state.estop);
    let gate_for_task = Arc::clone(&state);
    let expects_result = plan.expected_display.is_some();
    let profile = plan
        .dive
        .as_ref()
        .filter(|_| !dry_run)
        .and_then(|(project, _)| timing_scope(project, &plan, &target));
    let mut seed = None;
    let journal=scope.filter(|_|!dry_run).map(|key|(key, session_id.clone(),json!({
        "goal":plan.goal,"model":plan.model_id,"effort":plan.effort,"at_ms":now_epoch_ms(),"state":"requested"
    })));
    if let Some((scope, id, item)) = &journal {
        let Ok(mut store) = state.kernel_store.lock() else {
            return fail(StatusCode::INTERNAL_SERVER_ERROR, "dive_journal_failed");
        };
        if memory_epoch != state.desktop_gate.memory_epoch.load(Ordering::SeqCst) {
            return fail(StatusCode::CONFLICT, "dive_memory_reset");
        }
        seed = profile
            .as_deref()
            .and_then(|key| store.dive_history(key).ok()?.pop())
            .and_then(|raw| checked_timing(&serde_json::from_str(&raw).ok()?));
        if store.record_dive(scope, id, &item.to_string()).is_err() {
            return fail(StatusCode::INTERNAL_SERVER_ERROR, "dive_journal_failed");
        }
    }
    // CONCURRENCY: keep the gate until the receipt is committed, and until child exit on request cancellation.
    let retained = eligible.then(|| plan.clone());
    let hold_until_recorded = busy.map(Arc::new);
    let worker_busy = hold_until_recorded.clone();
    let outcome = tokio::task::spawn_blocking(move || {
        let _busy = worker_busy;
        let mut cmd = Command::new(&hd_bin);
        cmd.args(["visual-task", "--goal", &plan.goal])
            .args(["--backend", plan.backend])
            .arg("--cli")
            .arg(&cli_bin)
            .args(["--model", &plan.model_id, "--effort", &plan.effort])
            .arg("--evidence-dir")
            .arg(&evidence_dir)
            .args(["--max-rounds", &plan.max_rounds.to_string()])
            .args(["--max-duration-ms", &plan.max_duration_ms.to_string()])
            .args(["--mode", plan.mode])
            .envs(&account_env);
        cmd.env_remove("STUDIO_HD_TIMING");
        if let Some(seed) = seed {
            cmd.env("STUDIO_HD_TIMING", seed);
        }
        let mut page = None;
        if dry_run {
            cmd.arg("--dry-run");
        } else if let Some(url) = &plan.web_url {
            if let Some(epoch) = epoch {
                estop
                    .assert_dispatch_allowed(epoch)
                    .map_err(|_| "estop_engaged".to_string())?;
            }
            let shell = web_task_window::shell_beside(&hd_bin).ok_or("web_window_unavailable")?;
            let window = web_task_window::open(&shell, url, &estop, &evidence_dir)?;
            cmd.args(["--target-pid", &window.pid.to_string()])
                .args(["--content-top", &window.content_top.to_string()]);
            if window.address_ready {
                cmd.args(["--navigate-url", url]);
            }
            page = Some(window);
        } else {
            if plan.desktop_scope {
                cmd.arg("--desktop");
            }
            if !plan.desktop_scope || target != "Desktop" {
                cmd.args(["--target", &target]);
            }
            if let Some(expected) = &plan.expected_display {
                cmd.args(["--expect-display", expected]);
            }
            if plan.needs_saved_scene {
                cmd.arg("--require-saved");
            }
        }
        if prior.is_some() {
            cmd.arg("--previous-turn-stdin");
        }
        cmd.stdin(if prior.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
        if let Some(epoch) = epoch {
            estop
                .assert_dispatch_allowed(epoch)
                .map_err(|_| "estop_engaged".to_string())?;
        }
        if gate_for_task.desktop_gate.halt_epoch() != halt_epoch_at_start {
            return Err("hyperdive_halted".to_string());
        }
        let mut proc = ProcessGroupHandle::spawn_command(cmd, Some(Arc::clone(&estop)))
            .map_err(|e| format!("spawn_hyperdive_visual_task_failed:{e}"))?;
        gate_for_task
            .desktop_gate
            .register_visual_session(session_id.clone(), proc.pgid());
        // CONCURRENCY: a halt or emergency stop between the check above and process registration would miss this child.
        if epoch.is_some_and(|e| estop.assert_dispatch_allowed(e).is_err()) {
            gate_for_task
                .desktop_gate
                .unregister_visual_session(&session_id);
            proc.terminate_and_reap(0);
            return Err("estop_engaged".to_string());
        }
        if gate_for_task.desktop_gate.halt_epoch() != halt_epoch_at_start {
            gate_for_task
                .desktop_gate
                .unregister_visual_session(&session_id);
            proc.terminate_and_reap(0);
            return Err("hyperdive_halted".to_string());
        }
        if let Some(data) = prior {
            use std::io::Write;
            if gate_for_task
                .desktop_gate
                .memory_epoch
                .load(Ordering::SeqCst)
                != memory_epoch
                || !proc
                    .take_stdin()
                    .is_some_and(|mut stdin| stdin.write_all(data.as_bytes()).is_ok())
            {
                gate_for_task
                    .desktop_gate
                    .unregister_visual_session(&session_id);
                proc.terminate_and_reap(0);
                return Err("dive_followup_stale".to_string());
            }
        }
        // Drain both pipes together so diagnostics cannot deadlock input release.
        let reader = proc.take_stderr().map(|mut pipe| {
            std::thread::spawn(move || {
                let mut buf = Vec::new();
                let _ = pipe.read_to_end(&mut buf);
                buf
            })
        });
        let mut stdout_buf = Vec::new();
        if let Some(mut pipe) = proc.take_stdout() {
            let _ = pipe.read_to_end(&mut stdout_buf);
        }
        let stderr_buf = reader.and_then(|r| r.join().ok()).unwrap_or_default();
        let status = proc
            .wait()
            .map_err(|e| format!("wait_hyperdive_visual_task_failed:{e}"));
        gate_for_task
            .desktop_gate
            .unregister_visual_session(&session_id);
        let status = status?;
        if status.code().is_none() {
            let _ = Command::new(&hd_bin)
                .arg("release-all")
                .stdin(Stdio::null())
                .output();
        }
        drop(page);
        let audit = if dry_run {
            Value::Null
        } else {
            Command::new(&hd_bin)
                .arg("audit-evidence")
                .arg(&evidence_dir)
                .stdin(Stdio::null())
                .stderr(Stdio::null())
                .output()
                .ok()
                .and_then(|out| serde_json::from_slice(&out.stdout).ok())
                .unwrap_or_default()
        };
        Ok::<_, String>((
            status.success(),
            stdout_buf,
            stderr_buf,
            evidence_dir,
            audit,
        ))
    })
    .await;

    match outcome {
        Ok(Ok((ran, stdout, stderr, ev_dir, audit))) => {
            let result: Value = serde_json::from_slice(&stdout).unwrap_or_else(|_| {
                json!({
                    "raw_stdout": String::from_utf8_lossy(&stdout).trim(),
                    "raw_stderr": String::from_utf8_lossy(&stderr).trim()
                })
            });
            let display_ok =
                dry_run || !expects_result || result["display_check"]["matched"] == json!(true);
            // Security invariant: a task whose own record contradicts itself is not reported as done.
            let record_broken = ran && !dry_run && audit["ok"] != json!(true);
            let mut payload = json!({
                "ok": ran && display_ok && !record_broken,
                "evidence_audit": audit,
                "isolated_process": true,
                "evidence_dir": ev_dir.display().to_string(),
                "result": result
            });
            if !ran {
                payload["error"] = json!(last_error(&stderr));
            } else if !display_ok {
                payload["error"] = json!("result_not_verified");
            } else if record_broken {
                payload["error"] = json!("evidence_inconsistent");
            }
            if let Some((scope, id, mut item)) = journal {
                item["state"] = json!(if payload["ok"] == true
                    && result["outcome"]["completed"] == true
                {
                    "completed"
                } else {
                    "unverified"
                });
                item["steps"] = audit["dispatched_steps"].clone();
                item["error"] = payload["error"].clone();
                item["confirmed_model"] = result["confirmed_model"].clone();
                if let Ok(mut store) = state.kernel_store.lock() {
                    if memory_epoch == state.desktop_gate.memory_epoch.load(Ordering::SeqCst) {
                        if audit["ok"] == true
                            && audit["finished"] == true
                            && audit["unconfirmed_releases"] == 0
                            && result["confirmed_model"] == item["model"]
                            && result["experience"]["turns"]
                                .as_u64()
                                .is_some_and(|n| n > 0)
                        {
                            if let (Some(profile), Some(raw)) =
                                (&profile, checked_timing(&result["experience"]))
                            {
                                if store.record_dive(profile, "summary", &raw).is_ok() {
                                    item["timing_turns"] = result["experience"]["turns"].clone();
                                }
                            }
                        }
                        item["context_used"] = json!(used_context);
                        payload["context_used"] = json!(used_context);
                        if store.record_dive(&scope, &id, &item.to_string()).is_err() {
                            payload["journal_error"] = json!(true);
                        } else if eligible
                            && state.estop.current_epoch() == stage_epoch
                            && !state.estop.is_engaged()
                            && state.desktop_gate.halt_epoch() == halt_epoch_at_start
                            && !state.desktop_gate.is_halted()
                        {
                            if let Some(next) = retained
                                .as_ref()
                                .and_then(|p| continuation::summary(p, &payload))
                            {
                                payload["continuation_ready"] = json!(state
                                    .desktop_gate
                                    .continuation
                                    .put(&scope, &lineage, &id, next));
                            }
                        }
                    }
                }
                payload["dive_id"] = json!(id);
            }
            if !dry_run {
                state.local_log.dive(&ev_dir, &payload);
            }
            state.emit_push("hyperdive_visual_task", payload.clone());
            if ran {
                Json(payload).into_response()
            } else {
                (StatusCode::BAD_GATEWAY, Json(payload)).into_response()
            }
        }
        Ok(Err(err)) if err == "estop_engaged" => fail(StatusCode::CONFLICT, &err),
        Ok(Err(err)) => fail(StatusCode::BAD_GATEWAY, &err),
        Err(err) => fail(
            StatusCode::INTERNAL_SERVER_ERROR,
            &format!("join_error:{err}"),
        ),
    }
}

fn last_error(stderr: &[u8]) -> String {
    let text = String::from_utf8_lossy(stderr);
    let line = text.trim().lines().last().unwrap_or("").trim();
    serde_json::from_str::<Value>(line)
        .ok()
        .and_then(|v| v["error"].as_str().map(str::to_string))
        .unwrap_or_else(|| {
            if line.is_empty() {
                "hyperdive_task_failed".to_string()
            } else {
                line.chars().take(300).collect()
            }
        })
}

/// Blocking visual task runner shared with `desktop_chat_bridge` for lease-authorized routine execution.
pub(crate) fn execute_visual_task_blocking(
    state: &Arc<StudioAppState>,
    epoch: u64,
    plan: VisualPlan,
    target: String,
) -> Result<Value, String> {
    let _busy = BusyGuard::acquire(&state.desktop_gate.busy)
        .ok_or_else(|| "desktop_task_running".to_string())?;
    let hd_bin = state
        .hyperdive_bin
        .clone()
        .filter(|p| p.is_file())
        .ok_or_else(|| "hyperdive_binary_missing".to_string())?;
    let cli = OfficialCliInventory::discover();
    let cli_bin = match plan.backend {
        "codex" => cli.codex.binary_path,
        "claude" => cli.claude.binary_path,
        "gemini" => cli.gemini.binary_path,
        _ => cli.agy_acp.binary_path,
    }
    .ok_or_else(|| {
        format!(
            "official_cli_missing_for_{}_no_silent_fallback",
            plan.backend
        )
    })?;

    let visual_host = match plan.backend {
        "codex" => "chatgpt.com",
        "claude" => "api.anthropic.com",
        "gemini" => "generativelanguage.googleapis.com",
        _ => "antigravity.google",
    };
    let live_env: BTreeMap<String, String> = std::env::vars().collect();
    state
        .kernel_store
        .lock()
        .map_err(|_| "kernel_store_lock_poisoned".to_string())?
        .record_egress_before_send_with_policy(
            "hyperdive_visual_task",
            visual_host,
            "subscription_only",
            &plan.goal,
            &live_env,
            now_epoch_ms(),
        )
        .map_err(|err| format!("egress_blocked:{err}"))?;

    let account_env = match plan.account_slot.as_deref() {
        Some(slot) if !slot.trim().is_empty() => {
            let vendor = match plan.backend {
                "codex" => AccountVendor::Codex,
                "claude" => AccountVendor::Claude,
                "gemini" => AccountVendor::Gemini,
                _ => AccountVendor::Antigravity,
            };
            let vault = state
                .account_vault
                .lock()
                .map_err(|_| "account_vault_unavailable".to_string())?;
            let rec = vault
                .get_record(slot)
                .filter(|r| r.vendor == vendor)
                .ok_or_else(|| "account_slot_not_found".to_string())?;
            let _ = vault.ensure_isolated_keychain_unlocked(&rec);
            vault.isolation_env_for(&rec)
        }
        _ => BTreeMap::new(),
    };

    let scope = plan
        .dive
        .as_ref()
        .map(|(project, id)| dive_scope(project, id));
    let session_id = format!(
        "hd-{}-{}",
        now_epoch_ms(),
        scope.as_deref().unwrap_or("legacy")
    );
    let evidence_dir = state.data_dir.join("visual-evidence").join(&session_id);
    let estop = Arc::clone(&state.estop);
    let halt_epoch_at_start = state.desktop_gate.halt_epoch();
    let expects_result = plan.expected_display.is_some();

    let mut cmd = Command::new(&hd_bin);
    cmd.args(["visual-task", "--goal", &plan.goal])
        .args(["--backend", plan.backend])
        .arg("--cli")
        .arg(&cli_bin)
        .args(["--model", &plan.model_id, "--effort", &plan.effort])
        .arg("--evidence-dir")
        .arg(&evidence_dir)
        .args(["--max-rounds", &plan.max_rounds.to_string()])
        .args(["--max-duration-ms", &plan.max_duration_ms.to_string()])
        .args(["--mode", plan.mode])
        .envs(&account_env);

    let mut page = None;
    if let Some(url) = &plan.web_url {
        estop
            .assert_dispatch_allowed(epoch)
            .map_err(|_| "estop_engaged".to_string())?;
        let shell = web_task_window::shell_beside(&hd_bin).ok_or("web_window_unavailable")?;
        let window = web_task_window::open(&shell, url, &estop, &evidence_dir)?;
        cmd.args(["--target-pid", &window.pid.to_string()])
            .args(["--content-top", &window.content_top.to_string()]);
        if window.address_ready {
            cmd.args(["--navigate-url", url]);
        }
        page = Some(window);
    } else {
        if plan.desktop_scope {
            cmd.arg("--desktop");
        }
        if !plan.desktop_scope || target != "Desktop" {
            cmd.args(["--target", &target]);
        }
        if let Some(expected) = &plan.expected_display {
            cmd.args(["--expect-display", expected]);
        }
        if plan.needs_saved_scene {
            cmd.arg("--require-saved");
        }
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    estop
        .assert_dispatch_allowed(epoch)
        .map_err(|_| "estop_engaged".to_string())?;
    if state.desktop_gate.halt_epoch() != halt_epoch_at_start {
        return Err("hyperdive_halted".to_string());
    }
    let mut proc = ProcessGroupHandle::spawn_command(cmd, Some(Arc::clone(&estop)))
        .map_err(|e| format!("spawn_hyperdive_visual_task_failed:{e}"))?;
    state
        .desktop_gate
        .register_visual_session(session_id.clone(), proc.pgid());
    if estop.assert_dispatch_allowed(epoch).is_err() {
        state.desktop_gate.unregister_visual_session(&session_id);
        proc.terminate_and_reap(0);
        return Err("estop_engaged".to_string());
    }
    if state.desktop_gate.halt_epoch() != halt_epoch_at_start {
        state.desktop_gate.unregister_visual_session(&session_id);
        proc.terminate_and_reap(0);
        return Err("hyperdive_halted".to_string());
    }
    // Drain both pipes together so diagnostics cannot deadlock input release.
    let reader = proc.take_stderr().map(|mut pipe| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = pipe.read_to_end(&mut buf);
            buf
        })
    });
    let mut stdout_buf = Vec::new();
    if let Some(mut pipe) = proc.take_stdout() {
        let _ = pipe.read_to_end(&mut stdout_buf);
    }
    let stderr_buf = reader.and_then(|r| r.join().ok()).unwrap_or_default();
    let status = proc
        .wait()
        .map_err(|e| format!("wait_hyperdive_visual_task_failed:{e}"));
    state.desktop_gate.unregister_visual_session(&session_id);
    let status = status?;
    if status.code().is_none() {
        let _ = Command::new(&hd_bin)
            .arg("release-all")
            .stdin(Stdio::null())
            .output();
    }
    drop(page);
    let ran = status.success();
    let audit: Value = Command::new(&hd_bin)
        .arg("audit-evidence")
        .arg(&evidence_dir)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()
        .and_then(|out| serde_json::from_slice(&out.stdout).ok())
        .unwrap_or_default();
    let result: Value = serde_json::from_slice(&stdout_buf).unwrap_or_else(|_| {
        json!({
            "raw_stdout": String::from_utf8_lossy(&stdout_buf).trim(),
            "raw_stderr": String::from_utf8_lossy(&stderr_buf).trim()
        })
    });
    let display_ok = !expects_result || result["display_check"]["matched"] == json!(true);
    let record_broken = ran && audit["ok"] != json!(true);
    let mut payload = json!({
        "ok": ran && display_ok && !record_broken,
        "evidence_audit": audit,
        "isolated_process": true,
        "evidence_dir": evidence_dir.display().to_string(),
        "result": result,
    });
    if !ran {
        payload["error"] = json!(last_error(&stderr_buf));
    } else if !display_ok {
        payload["error"] = json!("result_not_verified");
    } else if record_broken {
        payload["error"] = json!("evidence_inconsistent");
    }
    state.local_log.dive(&evidence_dir, &payload);
    state.emit_push("hyperdive_visual_task", payload.clone());
    Ok(payload)
}

#[cfg(test)]
mod timing_contract {
    use super::*;
    #[test]
    fn scoped_numeric_feedback_survives_reopen_and_clears_with_history() {
        let mut plan = VisualPlan {
            goal: "local change".into(),
            dive: None,
            backend: "codex",
            account_slot: Some("one".into()),
            account_label: None,
            model_id: "a".into(),
            effort: "medium".into(),
            mode: "drive_mixed",
            max_rounds: 0,
            max_duration_ms: 0,
            expected_display: None,
            needs_saved_scene: false,
            web_url: Some("https://example.test/a".into()),
            desktop_scope: false,
        };
        let id = timing_scope("first", &plan, "").unwrap();
        plan.web_url = Some("https://example.test/b".into());
        assert_eq!(id, timing_scope("first", &plan, "").unwrap());
        assert_ne!(id, timing_scope("other", &plan, "").unwrap());
        for variant in ["account", "origin", "effort", "model"] {
            let mut other = plan.clone();
            match variant {
                "account" => other.account_slot = Some("two".into()),
                "origin" => other.web_url = Some("https://other.test/b".into()),
                "effort" => other.effort = "high".into(),
                _ => other.model_id = "b".into(),
            }
            assert_ne!(id, timing_scope("first", &other, "").unwrap());
        }
        let mut sample =
            json!({"turns":12,"checks":10,"late_per_mille":240,"missed_per_mille":120});
        let safe = checked_timing(&sample).unwrap();
        sample["turns"] = json!("untrusted");
        assert!(checked_timing(&sample).is_none());
        sample["turns"] = json!(12);
        sample["goal"] = json!("other text");
        assert!(checked_timing(&sample).is_none());
        let tmp = std::env::temp_dir().join(format!(
            "hd-timing-{}-{}",
            std::process::id(),
            now_epoch_ms()
        ));
        std::fs::create_dir(&tmp).unwrap();
        let open = || {
            studio_glacier::kernel_store::KernelStore::open(
                &tmp.join("test.sqlite"),
                studio_seams::LeaseEpoch(1),
                vec![],
            )
            .unwrap()
        };
        open().record_dive(&id, "summary", &safe).unwrap();
        {
            let mut store = open();
            assert_eq!(store.dive_history(&id).unwrap(), vec![safe]);
            assert!(store.dive_history("other").unwrap().is_empty());
            assert_eq!(store.clear_hyperdive_task_memory().unwrap(), 1);
        }
        assert!(open().dive_history(&id).unwrap().is_empty());
        std::fs::remove_dir_all(tmp).unwrap();
    }
}
