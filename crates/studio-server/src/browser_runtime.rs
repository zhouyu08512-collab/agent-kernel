use crate::studio_runtime::{
    active_workspace_root_or_response, begin_wal_side_effect, enforce_thread_permission_gate,
    finish_wal_side_effect_err, finish_wal_side_effect_ok, now_epoch_ms, AuthQuery,
    SideEffectIntentParams, StudioAppState,
};
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use studio_glacier::kernel_store::OutboxLane;
use studio_seams::CapabilityGrant;
use studio_workbench::browser_cdp::CdpError;
use studio_workbench::browser_controller::BrowserError;
use studio_workbench::browser_sandbox::BrowserSandboxError;
use studio_workbench::browser_session::{validate_page_url, ElementAction, PageError};

static OP_SEQ: AtomicU64 = AtomicU64::new(0);

pub(crate) fn websnap_helper() -> Option<PathBuf> {
    let helper = std::env::current_exe()
        .ok()?
        .parent()?
        .join("studio-websnap");
    helper.is_file().then_some(helper)
}

pub fn routes() -> Router<Arc<StudioAppState>> {
    Router::new()
        .route("/api/browser/status", get(api_status))
        .route("/api/browser/launch", post(api_launch))
        .route("/api/browser/navigate", post(api_navigate))
        .route("/api/browser/snapshot", post(api_snapshot))
        .route("/api/browser/interact", post(api_interact))
        .route("/api/browser/handoff", post(api_handoff))
        .route("/api/browser/scope", post(api_scope))
        .route("/api/browser/verify", post(api_verify))
        .route("/api/browser/close", post(api_close))
}

fn reply(status: StatusCode, body: Value) -> Response {
    (status, Json(body)).into_response()
}

fn authorize(
    state: &StudioAppState,
    headers: &HeaderMap,
    q: &AuthQuery,
) -> Result<(), Box<Response>> {
    if state.verify_token(headers, q.token.as_deref()) {
        Ok(())
    } else {
        Err(Box::new(reply(
            StatusCode::UNAUTHORIZED,
            json!({"error": "unauthorized"}),
        )))
    }
}

fn describe(err: &BrowserError) -> (StatusCode, &'static str, Option<String>) {
    use StatusCode as S;
    match err {
        BrowserError::UnknownToken => (S::FORBIDDEN, "browser_token_invalid", None),
        BrowserError::NoSession => (S::CONFLICT, "browser_not_running", None),
        BrowserError::SessionExists => (S::CONFLICT, "browser_already_running", None),
        BrowserError::EstopEngaged => (S::CONFLICT, "estop_engaged", None),
        BrowserError::ShuttingDown => (S::CONFLICT, "studio_shutting_down", None),
        BrowserError::Io(detail) => (
            S::INTERNAL_SERVER_ERROR,
            "browser_io_failed",
            Some(detail.clone()),
        ),
        BrowserError::Visual(detail) => (
            S::INTERNAL_SERVER_ERROR,
            "browser_image_failed",
            Some(format!("{detail:?}")),
        ),
        BrowserError::Sandbox(err) => match err {
            BrowserSandboxError::BrowserRuntimeMissing => {
                (S::SERVICE_UNAVAILABLE, "browser_missing", None)
            }
            BrowserSandboxError::UnexpectedSystemDialogStopWithoutPassword => {
                (S::CONFLICT, "browser_system_dialog", None)
            }
            BrowserSandboxError::ScopeViolation(detail)
            | BrowserSandboxError::InvalidProfile(detail)
            | BrowserSandboxError::InvalidAriaRef(detail) => (
                S::FORBIDDEN,
                "browser_scope_violation",
                Some((*detail).to_string()),
            ),
            other => (
                S::FORBIDDEN,
                "browser_scope_violation",
                Some(format!("{other:?}")),
            ),
        },
        BrowserError::Page(err) => match err {
            PageError::InvalidUrl(detail) => (
                S::BAD_REQUEST,
                "browser_url_rejected",
                Some((*detail).to_string()),
            ),
            PageError::InvalidAction(detail) => (
                S::BAD_REQUEST,
                "browser_action_rejected",
                Some((*detail).to_string()),
            ),
            PageError::HumanRequired(kind) => (
                S::FORBIDDEN,
                "browser_human_required",
                Some((*kind).to_string()),
            ),
            PageError::NavigationFailed(detail) => (
                S::BAD_GATEWAY,
                "browser_navigation_failed",
                Some(detail.clone()),
            ),
            PageError::TabGone => (S::CONFLICT, "browser_tab_gone", None),
            PageError::HumanInControl => (S::CONFLICT, "browser_human_in_control", None),
            PageError::StaleSnapshot | PageError::UnknownRef | PageError::ElementChanged => {
                (S::CONFLICT, "browser_snapshot_stale", None)
            }
            PageError::ElementDisabled => (S::CONFLICT, "browser_element_disabled", None),
            PageError::ElementNotVisible | PageError::ElementCovered => {
                (S::CONFLICT, "browser_element_unreachable", None)
            }
            PageError::Cdp(CdpError::Timeout(method)) => (
                S::GATEWAY_TIMEOUT,
                "browser_timeout",
                Some((*method).to_string()),
            ),
            PageError::Cdp(CdpError::Closed) => (S::CONFLICT, "browser_not_running", None),
            PageError::Cdp(other) => (
                S::INTERNAL_SERVER_ERROR,
                "browser_failed",
                Some(format!("{other:?}")),
            ),
        },
    }
}

fn error_reply(err: &BrowserError) -> Response {
    let (status, code, detail) = describe(err);
    reply(
        status,
        json!({"ok": false, "error": code, "detail": detail}),
    )
}

async fn blocking(work: impl FnOnce() -> Response + Send + 'static) -> Response {
    // CONCURRENCY: page calls wait for Chrome, so they run off the async workers and cannot stall the emergency stop.
    tokio::task::spawn_blocking(work).await.unwrap_or_else(|_| {
        reply(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"ok": false, "error": "browser_failed"}),
        )
    })
}

fn owner_scope(state: &StudioAppState) -> String {
    let (ws, thread) = state.active_scope();
    format!("{ws}/{thread}")
}

fn require_owner(state: &StudioAppState) -> Result<(), Box<Response>> {
    match state.browser.status().owner_scope {
        Some(owner) if owner != owner_scope(state) => Err(Box::new(reply(
            StatusCode::CONFLICT,
            json!({"ok": false, "error": "browser_other_thread"}),
        ))),
        _ => Ok(()),
    }
}

fn without_query(url: &str) -> &str {
    url.split(['?', '#']).next().unwrap_or("")
}

struct Mutation<'a> {
    tool: &'static str,
    summary: String,
    payload: Value,
    audit: Value,
    approval_id: Option<&'a str>,
}

fn run_mutation(
    state: &Arc<StudioAppState>,
    m: &Mutation<'_>,
    run: impl FnOnce() -> Result<Value, BrowserError>,
) -> Response {
    let payload = m.payload.to_string();
    if let Err(resp) =
        enforce_thread_permission_gate(state, m.tool, &m.summary, &payload, m.approval_id)
    {
        return resp;
    }
    let params = SideEffectIntentParams {
        action_id: format!(
            "{}-{}-{}",
            m.tool,
            now_epoch_ms(),
            OP_SEQ.fetch_add(1, Ordering::Relaxed)
        ),
        task_id: "task-browser".to_string(),
        root_task_id: "root-browser".to_string(),
        lease_epoch: None,
        expires_at_ms: None,
        estimated_cost_units: 0,
        permission: CapabilityGrant::BrowserMutation,
        payload_digest_input: format!("{}|{payload}", m.tool),
    };
    let action_id = match begin_wal_side_effect(state, &params) {
        Ok(id) => id,
        Err(resp) => return resp,
    };
    let outcome = run();
    state.emit_push_in_lane(
        OutboxLane::Audit,
        "tool_completed",
        json!({
            "tool": m.tool,
            "action_id": action_id.as_str(),
            "target": m.audit,
            "ok": outcome.is_ok()
        }),
    );
    state.emit_push("browser_changed", json!({"op": m.tool}));
    match outcome {
        Ok(mut body) => {
            finish_wal_side_effect_ok(state, &action_id, &params.root_task_id, &params.task_id, 0);
            body["ok"] = json!(true);
            body["action_id"] = json!(action_id.as_str());
            reply(StatusCode::OK, body)
        }
        Err(err) => {
            finish_wal_side_effect_err(state, &action_id, describe(&err).1);
            error_reply(&err)
        }
    }
}

async fn api_status(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
) -> Response {
    if let Err(resp) = authorize(&state, &headers, &q) {
        return *resp;
    }
    let status = state.browser.status();
    let here = status
        .owner_scope
        .as_ref()
        .is_none_or(|owner| *owner == owner_scope(&state));
    reply(
        StatusCode::OK,
        json!({"ok": true, "browser": status, "owned_by_active_thread": here}),
    )
}

fn allow_by_default() -> bool {
    true
}

#[derive(Debug, Deserialize)]
struct LaunchBody {
    url: String,
    #[serde(default = "allow_by_default")]
    allow_interact: bool,
    #[serde(default)]
    approval_id: Option<String>,
}

async fn api_launch(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    Json(body): Json<LaunchBody>,
) -> Response {
    if let Err(resp) = authorize(&state, &headers, &q) {
        return *resp;
    }
    blocking(move || {
        let url = match validate_page_url(&body.url) {
            Ok(url) => url,
            Err(err) => return error_reply(&err.into()),
        };
        let status = state.browser.status();
        if !status.available {
            return error_reply(&BrowserSandboxError::BrowserRuntimeMissing.into());
        }
        if status.active {
            return error_reply(&BrowserError::SessionExists);
        }
        if state.estop.is_engaged() {
            return error_reply(&BrowserError::EstopEngaged);
        }
        let m = Mutation {
            tool: "browser_launch",
            summary: format!("用隔离浏览器打开：{url}"),
            payload: json!({"url": url, "allow_interact": body.allow_interact}),
            audit: json!(without_query(&url)),
            approval_id: body.approval_id.as_deref(),
        };
        run_mutation(&state, &m, || {
            let (session_id, tokens, page) =
                state
                    .browser
                    .launch(&url, &owner_scope(&state), body.allow_interact)?;
            Ok(json!({"session_id": session_id, "tokens": tokens, "page": page}))
        })
    })
    .await
}

#[derive(Debug, Deserialize)]
struct NavigateBody {
    browser_token: String,
    url: String,
    #[serde(default)]
    approval_id: Option<String>,
}

async fn api_navigate(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    Json(body): Json<NavigateBody>,
) -> Response {
    if let Err(resp) = authorize(&state, &headers, &q) {
        return *resp;
    }
    blocking(move || {
        if let Err(resp) = require_owner(&state) {
            return *resp;
        }
        let url = match state
            .browser
            .check_navigation(&body.browser_token, &body.url)
        {
            Ok(url) => url,
            Err(err) => return error_reply(&err),
        };
        let m = Mutation {
            tool: "browser_navigate",
            summary: format!("隔离浏览器转到：{url}"),
            payload: json!({"url": url}),
            audit: json!(without_query(&url)),
            approval_id: body.approval_id.as_deref(),
        };
        run_mutation(&state, &m, || {
            let page = state.browser.navigate(&body.browser_token, &url)?;
            Ok(json!({"page": page}))
        })
    })
    .await
}

#[derive(Debug, Deserialize)]
struct SnapshotBody {
    browser_token: String,
    #[serde(default)]
    screenshot: bool,
}

async fn api_snapshot(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    Json(body): Json<SnapshotBody>,
) -> Response {
    if let Err(resp) = authorize(&state, &headers, &q) {
        return *resp;
    }
    blocking(move || {
        if let Err(resp) = require_owner(&state) {
            return *resp;
        }
        match state.browser.snapshot(&body.browser_token, body.screenshot) {
            Ok((snapshot, png)) => reply(
                StatusCode::OK,
                json!({"ok": true, "snapshot": snapshot, "screenshot_png_base64": png}),
            ),
            Err(err) => error_reply(&err),
        }
    })
    .await
}

#[derive(Debug, Deserialize)]
struct InteractBody {
    browser_token: String,
    snapshot_id: String,
    #[serde(rename = "ref")]
    ref_id: String,
    #[serde(flatten)]
    action: ElementAction,
    #[serde(default)]
    approval_id: Option<String>,
}

async fn api_interact(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    Json(body): Json<InteractBody>,
) -> Response {
    if let Err(resp) = authorize(&state, &headers, &q) {
        return *resp;
    }
    blocking(move || {
        if let Err(resp) = require_owner(&state) {
            return *resp;
        }
        let token = &body.browser_token;
        let (snapshot, ref_id, action) = (&body.snapshot_id, &body.ref_id, &body.action);
        let element = match state.browser.precheck(token, snapshot, ref_id, action) {
            Ok(element) => element,
            Err(err) => return error_reply(&err),
        };
        let what = match action {
            ElementAction::Click => "点击".to_string(),
            ElementAction::Fill { value } => format!("填入「{value}」到"),
            ElementAction::Press { value } => format!("按 {value} 键于"),
            ElementAction::Select { value } => format!("选择「{value}」于"),
        };
        let m = Mutation {
            tool: "browser_interact",
            summary: format!(
                "隔离浏览器{what} {}「{}」",
                element.role, element.accessible_name
            ),
            payload: json!({"snapshot_id": snapshot, "element": element, "action": action}),
            audit: json!({"ref": ref_id, "role": element.role}),
            approval_id: body.approval_id.as_deref(),
        };
        run_mutation(&state, &m, || {
            let page = state.browser.interact(token, snapshot, ref_id, action)?;
            Ok(json!({"page": page}))
        })
    })
    .await
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
enum HandoffStep {
    Start,
    Resume,
}

#[derive(Debug, Deserialize)]
struct HandoffBody {
    browser_token: String,
    step: HandoffStep,
    #[serde(default = "allow_by_default")]
    allow_interact: bool,
    #[serde(default)]
    approval_id: Option<String>,
}

async fn api_handoff(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    Json(body): Json<HandoffBody>,
) -> Response {
    if let Err(resp) = authorize(&state, &headers, &q) {
        return *resp;
    }
    blocking(move || {
        if let Err(resp) = require_owner(&state) {
            return *resp;
        }
        let token = &body.browser_token;
        match body.step {
            HandoffStep::Start => match state.browser.hand_to_human(token) {
                Ok(receipt) => {
                    state.emit_push("browser_changed", json!({"op": "browser_handoff"}));
                    reply(
                        StatusCode::OK,
                        json!({
                            "ok": true,
                            "active_url": receipt.active_url,
                            "headed": receipt.headed_for_human,
                            "credentials_imported": receipt.credentials_imported_from_other_browsers
                        }),
                    )
                }
                Err(err) => error_reply(&err),
            },
            HandoffStep::Resume => {
                if let Err(err) = state.browser.check_handed_off(token) {
                    return error_reply(&err);
                }
                let m = Mutation {
                    tool: "browser_resume",
                    summary: "把已登录的隔离浏览器交还给搭档".to_string(),
                    payload: json!({"allow_interact": body.allow_interact}),
                    audit: json!("resume"),
                    approval_id: body.approval_id.as_deref(),
                };
                run_mutation(&state, &m, || {
                    let (tokens, page) = state.browser.take_back(token, body.allow_interact)?;
                    Ok(json!({"tokens": tokens, "page": page}))
                })
            }
        }
    })
    .await
}

#[derive(Debug, Deserialize)]
struct ScopeBody {
    browser_token: String,
}

async fn api_scope(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    Json(body): Json<ScopeBody>,
) -> Response {
    if let Err(resp) = authorize(&state, &headers, &q) {
        return *resp;
    }
    blocking(
        move || match state.browser.shrink_to_read_only(&body.browser_token) {
            Ok(revoked) => {
                state.emit_push("browser_changed", json!({"op": "browser_scope"}));
                reply(StatusCode::OK, json!({"ok": true, "revoked": revoked}))
            }
            Err(err) => error_reply(&err),
        },
    )
    .await
}

fn changed_paths(ws_root: &Path) -> Option<Vec<String>> {
    let status = ["status", "--porcelain=v1", "-z", "--untracked-files=all"];
    let out = studio_workbench::safe_git::git(ws_root, &status)
        .output()
        .ok()
        .filter(|o| o.status.success())?;
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    Some(
        text.split('\0')
            .filter(|p| !p.is_empty())
            .map(|p| p.get(3..).unwrap_or(p).to_string())
            .collect(),
    )
}

#[derive(Debug, Deserialize)]
struct VerifyBody {
    browser_token: String,
    #[serde(default)]
    set_baseline: bool,
    #[serde(default)]
    only_if_ui_changed: bool,
}

async fn api_verify(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    Json(body): Json<VerifyBody>,
) -> Response {
    if let Err(resp) = authorize(&state, &headers, &q) {
        return *resp;
    }
    blocking(move || {
        if let Err(resp) = require_owner(&state) {
            return *resp;
        }
        let paths = if body.only_if_ui_changed {
            match active_workspace_root_or_response(&state) {
                Ok(root) => changed_paths(&root),
                Err(resp) => return resp,
            }
        } else {
            None
        };
        match state.browser.verify_visual(
            &body.browser_token,
            &state.active_scope().0,
            paths.as_deref(),
            body.set_baseline,
        ) {
            Ok(verdict) => reply(StatusCode::OK, json!({"ok": true, "result": verdict})),
            Err(err) => error_reply(&err),
        }
    })
    .await
}

async fn api_close(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
) -> Response {
    if let Err(resp) = authorize(&state, &headers, &q) {
        return *resp;
    }
    blocking(move || {
        let clean = state.browser.close();
        state.emit_push("browser_changed", json!({"op": "browser_close"}));
        reply(StatusCode::OK, json!({"ok": clean, "clean": clean}))
    })
    .await
}
