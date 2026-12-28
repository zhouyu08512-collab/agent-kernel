use crate::studio_runtime::{
    account_vault_error_response, now_epoch_ms, AuthQuery, StudioAppState,
};
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, Weak};
use studio_gateway::account_vault::{AccountVendor, LoginMode, UpdateAccountRequest};
use studio_gateway::custom_api_adapter::{CustomApiDialect, CustomApiProfileConfig};
use studio_gateway::live_adapters::OfficialCliInventory;
use studio_gateway::official_login::{
    login_status_args, query_login_status, LoginPhase, LoginRefusal, LoginStatusDetails, LoginView,
    OfficialLogins, LOGIN_DEADLINE,
};

pub(crate) fn routes() -> Router<Arc<StudioAppState>> {
    Router::new()
        .route(
            "/api/accounts/discover-local",
            post(api_accounts_discover_local),
        )
        .route("/api/accounts/{slot_id}/update", post(api_accounts_update))
        .route(
            "/api/accounts/{slot_id}/login",
            post(api_login).delete(api_login_cancel),
        )
        .route("/api/accounts/{slot_id}/login/open", post(api_login_open))
        .route("/api/accounts/{slot_id}/login/check", post(api_login_check))
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct LoginCheck {
    signed_in: Option<bool>,
    reason: Option<&'static str>,
    checked_at_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    account_email: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    auth_method: Option<String>,
}

#[derive(Debug, Default)]
pub struct AccountLogins {
    pub(crate) sessions: OfficialLogins,
    checks: Mutex<BTreeMap<String, LoginCheck>>,
}

impl AccountLogins {
    pub(crate) fn overview(&self) -> (BTreeMap<String, LoginView>, BTreeMap<String, LoginCheck>) {
        let sessions = self.sessions.views();
        let checks = self.checks.lock().map(|c| c.clone()).unwrap_or_default();
        (
            sessions
                .into_iter()
                .map(|view| (view.slot_id.clone(), view))
                .collect(),
            checks,
        )
    }

    fn remember_check(
        &self,
        slot_id: &str,
        answer: Result<LoginStatusDetails, &'static str>,
    ) -> LoginCheck {
        let check = match answer {
            Ok(details) => LoginCheck {
                signed_in: Some(details.signed_in),
                reason: None,
                checked_at_ms: now_epoch_ms(),
                account_email: details.account_email,
                auth_method: details.auth_method,
            },
            Err(reason) => LoginCheck {
                signed_in: None,
                reason: Some(reason),
                checked_at_ms: now_epoch_ms(),
                account_email: None,
                auth_method: None,
            },
        };
        if let Ok(mut checks) = self.checks.lock() {
            checks.insert(slot_id.to_string(), check.clone());
        }
        check
    }

    pub fn end_all(&self) {
        self.sessions.shutdown();
    }

    pub(crate) fn forget(&self, slot_id: &str) {
        self.sessions.forget_ended(slot_id);
        if let Ok(mut checks) = self.checks.lock() {
            checks.remove(slot_id);
        }
    }
}

// RATIONALE: a running vendor process keeps the sign-in it started with. Dropping it from the pool lets a reply in progress finish while the next one starts with the new sign-in.
pub(crate) fn release_slot_adapter(state: &StudioAppState, slot_id: &str) {
    let key = format!("slot:{slot_id}");
    if let Ok(mut adapters) = state.live_adapters.lock() {
        adapters.remove(&key);
    }
    if let Ok(mut gateway) = state.model_gateway.lock() {
        gateway.remove_account_pool(&key);
    }
}

pub(crate) fn refuse(status: StatusCode, code: &str) -> Response {
    (status, Json(json!({"ok": false, "error": code}))).into_response()
}

pub(crate) fn login_refusal_response(refusal: LoginRefusal) -> Response {
    let status = match refusal {
        LoginRefusal::EstopEngaged => StatusCode::LOCKED,
        LoginRefusal::ShuttingDown => StatusCode::SERVICE_UNAVAILABLE,
        LoginRefusal::AlreadyRunning | LoginRefusal::AccountClosing => StatusCode::CONFLICT,
    };
    refuse(status, refusal.code())
}

// Security invariant: the address and the device code are read back through the authenticated account list only; the event carries just the phase.
fn on_login_change(state: &Weak<StudioAppState>, view: &LoginView) {
    let Some(state) = state.upgrade() else {
        return;
    };
    match (view.phase, view.reason) {
        (LoginPhase::Succeeded, _) => {
            state.logins.remember_check(
                &view.slot_id,
                Ok(LoginStatusDetails {
                    signed_in: true,
                    account_email: view.account_email.clone(),
                    auth_method: view.auth_method.clone(),
                }),
            );
            release_slot_adapter(&state, &view.slot_id);
        }
        (LoginPhase::Failed, Some("not_signed_in_after_login")) => {
            state.logins.remember_check(
                &view.slot_id,
                Ok(LoginStatusDetails {
                    signed_in: false,
                    account_email: None,
                    auth_method: None,
                }),
            );
        }
        _ => {}
    }
    state.emit_push(
        "accounts_updated",
        json!({"action": "login", "slot_id": view.slot_id, "phase": view.phase}),
    );
}

#[derive(Debug, Deserialize)]
#[serde(default)]
struct LoginBody {
    mode: String,
    launch: bool,
}

impl Default for LoginBody {
    fn default() -> Self {
        Self {
            mode: "terminal".to_string(),
            launch: false,
        }
    }
}

async fn blocking(
    state: &Arc<StudioAppState>,
    headers: &HeaderMap,
    query: &AuthQuery,
    work: impl FnOnce(&Arc<StudioAppState>) -> Response + Send + 'static,
) -> Response {
    if !state.verify_token(headers, query.token.as_deref()) {
        return refuse(StatusCode::UNAUTHORIZED, "unauthorized");
    }
    let state = Arc::clone(state);
    tokio::task::spawn_blocking(move || work(&state))
        .await
        .unwrap_or_else(|_| {
            refuse(
                StatusCode::INTERNAL_SERVER_ERROR,
                "account_login_task_failed",
            )
        })
}

fn vault_unavailable() -> Response {
    refuse(
        StatusCode::INTERNAL_SERVER_ERROR,
        "account_vault_lock_poisoned",
    )
}

async fn api_login(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    AxumPath(slot_id): AxumPath<String>,
    body: Option<Json<LoginBody>>,
) -> Response {
    let opts = body.map(|Json(b)| b).unwrap_or_default();
    blocking(&state, &headers, &q, move |state| {
        let Some(mode) = LoginMode::parse(&opts.mode) else {
            return refuse(StatusCode::BAD_REQUEST, "invalid_login_mode");
        };
        let inventory = OfficialCliInventory::discover();
        let Ok(vault) = state.account_vault.lock() else {
            return vault_unavailable();
        };
        if !opts.launch {
            return match vault.plan_official_login(&slot_id, mode, &inventory) {
                Ok(plan) => {
                    let outcome: Value = json!({"launched": false, "plan": plan});
                    Json(json!({"ok": true, "outcome": outcome})).into_response()
                }
                Err(err) => account_vault_error_response(err),
            };
        }
        let command = match vault.prepare_official_login(&slot_id, mode, &inventory) {
            Ok(command) => command,
            Err(err) => return account_vault_error_response(err),
        };
        let listener_state = Arc::downgrade(state);
        // CONCURRENCY: registered while the vault is held, so a deletion either sees this sign-in or prevents it. The vendor process itself runs without the lock.
        let begun = state.logins.sessions.begin(
            command,
            mode,
            LOGIN_DEADLINE,
            Arc::clone(&state.estop),
            Arc::new(move |view| on_login_change(&listener_state, view)),
        );
        drop(vault);
        match begun {
            Ok(login) => (
                StatusCode::ACCEPTED,
                Json(json!({"ok": true, "login": login})),
            )
                .into_response(),
            Err(refusal) => login_refusal_response(refusal),
        }
    })
    .await
}

async fn api_login_cancel(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    AxumPath(slot_id): AxumPath<String>,
) -> Response {
    blocking(&state, &headers, &q, move |state| {
        match state.logins.sessions.cancel(&slot_id) {
            Some(login) => Json(json!({"ok": true, "login": login})).into_response(),
            None => refuse(StatusCode::NOT_FOUND, "login_not_running"),
        }
    })
    .await
}

async fn api_login_open(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    AxumPath(slot_id): AxumPath<String>,
) -> Response {
    blocking(&state, &headers, &q, move |state| {
        let Some(url) = state.logins.sessions.view(&slot_id).and_then(|v| v.url) else {
            return refuse(StatusCode::CONFLICT, "login_url_not_ready");
        };
        // RATIONALE: STUDIO_LOGIN_OPENER lets tests and smoke runs record the address instead of opening the developer's browser.
        let opener = std::env::var_os("STUDIO_LOGIN_OPENER")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("/usr/bin/open"));
        let opened = Command::new(opener)
            .arg(url)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        match opened {
            Ok(status) if status.success() => Json(json!({"ok": true})).into_response(),
            _ => refuse(StatusCode::BAD_GATEWAY, "login_url_open_failed"),
        }
    })
    .await
}

async fn api_login_check(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    AxumPath(slot_id): AxumPath<String>,
) -> Response {
    blocking(&state, &headers, &q, move |state| {
        let running = state.logins.sessions.view(&slot_id);
        if running.is_some_and(|v| v.phase.is_live()) {
            return login_refusal_response(LoginRefusal::AlreadyRunning);
        }
        let inventory = OfficialCliInventory::discover();
        let prepared = match state.account_vault.lock() {
            Ok(vault) => vault.prepare_login_check(&slot_id, &inventory),
            Err(_) => return vault_unavailable(),
        };
        let command = match prepared {
            Ok(command) => command,
            Err(err) => return account_vault_error_response(err),
        };
        let answer = query_login_status(&command, &state.estop);
        let Ok(vault) = state.account_vault.lock() else {
            return vault_unavailable();
        };
        if vault.get_record(&slot_id).is_none() {
            return refuse(StatusCode::NOT_FOUND, "account_slot_not_found");
        }
        let check = state.logins.remember_check(&slot_id, answer);
        state.logins.sessions.forget_ended(&slot_id);
        drop(vault);
        state.emit_push(
            "accounts_updated",
            json!({"action": "login_checked", "slot_id": slot_id}),
        );
        Json(json!({"ok": true, "check": check})).into_response()
    })
    .await
}

#[derive(Debug, Deserialize)]
struct UpdateAccountBody {
    label: Option<String>,
    dialect: Option<String>,
    endpoint_url: Option<String>,
    target_host: Option<String>,
    model_id: Option<String>,
    api_key: Option<String>,
}

async fn api_accounts_update(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    AxumPath(slot_id): AxumPath<String>,
    Json(body): Json<UpdateAccountBody>,
) -> Response {
    blocking(&state, &headers, &q, move |state| {
        let Ok(mut vault) = state.account_vault.lock() else {
            return vault_unavailable();
        };
        let Some(existing) = vault.get_record(&slot_id) else {
            return refuse(StatusCode::NOT_FOUND, "account_slot_not_found");
        };
        let custom_api = if existing.vendor == AccountVendor::CustomApi
            && (body.dialect.is_some()
                || body.endpoint_url.is_some()
                || body.target_host.is_some()
                || body.model_id.is_some())
        {
            let prev = existing.custom_api.clone();
            let dialect = match body.dialect.as_deref() {
                Some(raw) => match CustomApiDialect::parse(raw) {
                    Some(parsed) => parsed,
                    None => return refuse(StatusCode::BAD_REQUEST, "invalid_custom_api_dialect"),
                },
                None => match prev.as_ref() {
                    Some(p) => p.dialect,
                    None => return refuse(StatusCode::BAD_REQUEST, "missing_custom_api_dialect"),
                },
            };
            let endpoint_url = body
                .endpoint_url
                .or_else(|| prev.as_ref().map(|p| p.endpoint_url.clone()))
                .unwrap_or_default()
                .trim()
                .to_string();
            let target_host = body
                .target_host
                .or_else(|| prev.as_ref().map(|p| p.target_host.clone()))
                .unwrap_or_default()
                .trim()
                .to_string();
            let model_id = body
                .model_id
                .or_else(|| prev.as_ref().map(|p| p.model_id.clone()))
                .unwrap_or_default()
                .trim()
                .to_string();
            if endpoint_url.is_empty() || target_host.is_empty() {
                return refuse(StatusCode::BAD_REQUEST, "missing_custom_api_field");
            }
            Some(CustomApiProfileConfig {
                slot_id: slot_id.clone(),
                dialect,
                endpoint_url,
                target_host,
                model_id,
            })
        } else {
            None
        };
        let updated_custom = custom_api.is_some()
            || body
                .api_key
                .as_deref()
                .is_some_and(|k| !k.trim().is_empty());
        let req = UpdateAccountRequest {
            label: body.label,
            custom_api,
            api_key: body.api_key,
        };
        match vault.update_account(&slot_id, req) {
            Ok(account) => {
                drop(vault);
                if updated_custom {
                    release_slot_adapter(state, &slot_id);
                }
                state.emit_push(
                    "accounts_updated",
                    json!({"action": "updated", "slot_id": account.slot_id}),
                );
                Json(json!({"ok": true, "account": account})).into_response()
            }
            Err(err) => account_vault_error_response(err),
        }
    })
    .await
}

#[derive(Debug, Serialize)]
struct DiscoveredLocalAccount {
    vendor: &'static str,
    installed: bool,
    binary_name: &'static str,
    can_check_login: bool,
    signed_in: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    account_email: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    auth_method: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<&'static str>,
    already_connected_slot_id: Option<String>,
    suggested_slot_id: String,
    suggested_label: String,
}

fn pick_unique_local_slot(vendor: AccountVendor, used: &BTreeSet<String>) -> String {
    let base = format!("{}-local", vendor.as_str());
    if !used.contains(&base) {
        return base;
    }
    for n in 2..=99 {
        let candidate = format!("{base}-{n}");
        if !used.contains(&candidate) {
            return candidate;
        }
    }
    format!("{base}-slot")
}

fn default_local_label(vendor: AccountVendor, email: Option<&str>) -> String {
    if let Some(local) = email
        .and_then(|e| e.split('@').next())
        .filter(|s| !s.is_empty())
    {
        return local.to_string();
    }
    match vendor {
        AccountVendor::Codex => "Codex (Local)".to_string(),
        AccountVendor::Antigravity => "Antigravity (Local)".to_string(),
        AccountVendor::Claude => "Claude (Local)".to_string(),
        AccountVendor::Gemini => "Gemini (Local)".to_string(),
        AccountVendor::CustomApi => "Custom API".to_string(),
    }
}

async fn api_accounts_discover_local(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
) -> Response {
    blocking(&state, &headers, &q, move |state| {
        if state.estop.is_engaged() {
            return refuse(StatusCode::LOCKED, "estop_engaged");
        }
        let inventory = OfficialCliInventory::discover();
        let vendors = [
            (
                AccountVendor::Codex,
                "codex",
                inventory.codex.binary_path.is_some(),
            ),
            (
                AccountVendor::Antigravity,
                "agy",
                inventory.agy_acp.binary_path.is_some(),
            ),
            (
                AccountVendor::Claude,
                "claude",
                inventory.claude.binary_path.is_some(),
            ),
            (
                AccountVendor::Gemini,
                "gemini",
                inventory.gemini.binary_path.is_some(),
            ),
        ];
        // CONCURRENCY: snapshot vault metadata and prepare CLI commands before dropping the lock so no subprocess runs while holding the vault.
        let (used_slots, connected_by_vendor, commands) = {
            let Ok(vault) = state.account_vault.lock() else {
                return vault_unavailable();
            };
            let accounts = vault.list_accounts();
            let used: BTreeSet<String> = accounts.iter().map(|a| a.slot_id.clone()).collect();
            let mut connected = BTreeMap::new();
            for acc in &accounts {
                if acc.use_default_host_home {
                    connected
                        .entry(acc.vendor)
                        .or_insert_with(|| acc.slot_id.clone());
                }
            }
            let cmds: BTreeMap<AccountVendor, _> = vendors
                .iter()
                .filter_map(|(vendor, _, installed)| {
                    installed
                        .then(|| {
                            vault
                                .prepare_host_status_command(*vendor, &inventory)
                                .map(|c| (*vendor, c))
                        })
                        .flatten()
                })
                .collect();
            (used, connected, cmds)
        };

        let mut discovered = Vec::with_capacity(vendors.len());
        let mut remembered_any = false;
        for (vendor, binary_name, installed) in vendors {
            let can_check_login = login_status_args(vendor).is_some();
            let already_connected_slot_id = connected_by_vendor.get(&vendor).cloned();
            let (signed_in, account_email, auth_method, reason) = if !installed {
                (None, None, None, Some("official_cli_missing"))
            } else if let Some(cmd) = commands.get(&vendor) {
                let answer = query_login_status(cmd, &state.estop);
                if let Some(ref connected_slot) = already_connected_slot_id {
                    state.logins.remember_check(connected_slot, answer.clone());
                    remembered_any = true;
                }
                match answer {
                    Ok(details) => (
                        Some(details.signed_in),
                        details.account_email,
                        details.auth_method,
                        None,
                    ),
                    Err(why) => (None, None, None, Some(why)),
                }
            } else {
                (None, None, None, None)
            };
            let suggested_slot_id = pick_unique_local_slot(vendor, &used_slots);
            let suggested_label = default_local_label(vendor, account_email.as_deref());
            discovered.push(DiscoveredLocalAccount {
                vendor: vendor.as_str(),
                installed,
                binary_name,
                can_check_login,
                signed_in,
                account_email,
                auth_method,
                reason,
                already_connected_slot_id,
                suggested_slot_id,
                suggested_label,
            });
        }
        if remembered_any {
            state.emit_push(
                "accounts_updated",
                json!({"action": "discover_local_checked"}),
            );
        }
        Json(json!({
            "ok": true,
            "checked_at_ms": now_epoch_ms(),
            "discovered": discovered
        }))
        .into_response()
    })
    .await
}
