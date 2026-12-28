// RATIONALE: F08-03 schedule presets; HTTP surface plus plan() for the chat sender. Ranking logic lives in studio_gateway::model_ranking.
use crate::studio_runtime::StudioAppState;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{Read, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use studio_gateway::account_vault::{
    claude_builtin_models, AccountSlotRecord, AccountVendor, DiscoveredModelEntry,
};
use studio_gateway::custom_api_adapter::is_local_loopback_host;
use studio_gateway::live_adapters::OfficialCliInventory;
use studio_gateway::model_gateway::enforce_billing_policy;
use studio_gateway::model_ranking::{
    self as ranking, AvailableModel, Plan, RankingSnapshot, SchedulePreset, ScoredModel,
};
use studio_gateway::official_quota::{is_extra_pool, pool_covers_model};
use studio_gateway::quota_and_attribution::{QuotaHierarchySnapshot, SlotDispatchDecision};
use studio_glacier::process_supervisor::ProcessGroupHandle;
use studio_seams::model_seam::{BillingPolicy, ProviderProtocol, ReasoningEffort};
use studio_seams::parse_effort_for_context;

pub const SOURCE_URL: &str = "https://artificialanalysis.ai/";

pub fn routes() -> Router<Arc<StudioAppState>> {
    Router::new()
        .route("/api/schedule", get(api_status))
        .route("/api/schedule/preset", post(api_preset))
        .route("/api/schedule/key", post(api_key))
        .route("/api/schedule/refresh", post(api_refresh))
        .route("/api/schedule/pick", post(api_pick))
}

#[derive(Debug, Clone, Serialize)]
pub struct ScheduleStatus {
    pub preset: SchedulePreset,
    pub has_key: bool,
    pub fetched_at_ms: Option<u64>,
    pub index_version: Option<String>,
    pub stale: bool,
    pub matched: Vec<ScoredModel>,
    pub unmatched: Vec<AvailableModel>,
    pub source_url: &'static str,
}

#[derive(Debug, Clone, Serialize)]
pub struct PickResponse {
    pub pick: Option<ScoredModel>,
    pub advisor: Option<ScoredModel>,
    pub candidates: Vec<ScoredModel>,
}

#[derive(Debug, Deserialize)]
pub struct AuthQuery {
    token: Option<String>,
}

#[derive(Debug, Deserialize)]
struct PresetBody {
    preset: String,
}

#[derive(Debug, Deserialize)]
struct KeyBody {
    api_key: String,
}

#[derive(Debug, Deserialize, Default)]
struct PickBody {
    preset: Option<String>,
}

const SOURCE_HOST: &str = "artificialanalysis.ai";
const API_URL: &str = "https://artificialanalysis.ai/api/v2/language/models/free";
// RATIONALE: the free tier allows 100 requests a day, so both the page count and automatic refreshes are bounded.
const MAX_PAGES: u32 = 10;
const MAX_PAGE_BYTES: u64 = 4 * 1024 * 1024;
const FETCH_LIMIT: Duration = Duration::from_secs(30);
const AUTO_REFRESH_MS: u64 = 24 * 60 * 60 * 1000;

#[derive(Debug, Serialize, Deserialize)]
struct Settings {
    preset: SchedulePreset,
    last_attempt_ms: u64,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            preset: SchedulePreset::Manual,
            last_attempt_ms: 0,
        }
    }
}

fn settings_path(dir: &Path) -> PathBuf {
    dir.join("schedule.json")
}

fn key_path(dir: &Path) -> PathBuf {
    dir.join("schedule-ranking.key")
}

fn ranking_path(dir: &Path) -> PathBuf {
    dir.join("model-ranking.json")
}

// CONCURRENCY: guards read-modify-write of the schedule files, so deleting the key cannot race a finishing refresh.
fn files_lock() -> MutexGuard<'static, ()> {
    static LOCK: Mutex<()> = Mutex::new(());
    LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

// CRASH-RECOVERY: write a private sibling then rename, so a crash never leaves a half file or a readable key.
fn write_private(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let tmp = path.with_extension("tmp");
    let fail = |_| "schedule_write_failed".to_string();
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&tmp)
        .map_err(fail)?;
    file.set_permissions(fs::Permissions::from_mode(0o600))
        .map_err(fail)?;
    file.write_all(bytes).map_err(fail)?;
    file.sync_all().map_err(fail)?;
    fs::rename(&tmp, path).map_err(fail)
}

fn load_settings(dir: &Path) -> Settings {
    fs::read(settings_path(dir))
        .ok()
        .and_then(|raw| serde_json::from_slice(&raw).ok())
        .unwrap_or_default()
}

fn save_settings(dir: &Path, settings: &Settings) -> Result<(), String> {
    let raw = serde_json::to_vec(settings).map_err(|_| "schedule_write_failed".to_string())?;
    write_private(&settings_path(dir), &raw)
}

fn load_key(dir: &Path) -> Option<String> {
    let raw = fs::read_to_string(key_path(dir)).ok()?;
    Some(raw.trim().to_string()).filter(|k| !k.is_empty())
}

fn load_ranking(dir: &Path) -> Option<RankingSnapshot> {
    serde_json::from_slice(&fs::read(ranking_path(dir)).ok()?).ok()
}

fn endpoints() -> &'static Mutex<BTreeMap<PathBuf, String>> {
    static ENDPOINTS: OnceLock<Mutex<BTreeMap<PathBuf, String>>> = OnceLock::new();
    ENDPOINTS.get_or_init(Default::default)
}

// Security invariant: the key can only be redirected to this computer, and only by code inside the process.
pub fn set_test_endpoint(data_dir: &Path, url: &str) -> bool {
    let local = url.starts_with("http://127.0.0.1:") && !url.contains(['"', '@', '\n']);
    if let (true, Ok(mut map)) = (local, endpoints().lock()) {
        map.insert(data_dir.to_path_buf(), url.to_string());
    }
    local
}

fn endpoint_for(dir: &Path) -> String {
    endpoints()
        .lock()
        .ok()
        .and_then(|m| m.get(dir).cloned())
        .unwrap_or_else(|| API_URL.to_string())
}

// Security invariant: the key goes to curl on stdin only; -q ignores the user's curlrc and no redirect is followed.
fn fetch_page(
    state: &StudioAppState,
    url: &str,
    key: &str,
    limit: Duration,
) -> Result<String, String> {
    let failed = |_| "ranking_fetch_failed".to_string();
    let mut cmd = Command::new("/usr/bin/curl");
    cmd.args(["-q", "--silent", "--max-time"])
        .arg(limit.as_secs().max(1).to_string())
        .arg("--max-filesize")
        .arg(MAX_PAGE_BYTES.to_string())
        .args(["--write-out", "\n%{http_code}", "-K", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut proc = ProcessGroupHandle::spawn_command(cmd, Some(state.estop.clone()))
        .map_err(|_| "ranking_fetch_failed".to_string())?;
    let mut stdin = proc.take_stdin().ok_or("ranking_fetch_failed")?;
    let stdout = proc.take_stdout().ok_or("ranking_fetch_failed")?;
    let config = format!("url = \"{url}\"\nheader = \"x-api-key: {key}\"\n");
    stdin.write_all(config.as_bytes()).map_err(failed)?;
    drop(stdin);
    let mut body = Vec::new();
    stdout
        .take(MAX_PAGE_BYTES + 16)
        .read_to_end(&mut body)
        .map_err(failed)?;
    if body.len() as u64 > MAX_PAGE_BYTES + 4 {
        proc.terminate_and_reap(200);
        return Err("ranking_response_too_large".to_string());
    }
    let status = proc.wait().map_err(failed)?;
    let text = String::from_utf8(body).map_err(|_| "ranking_bad_response".to_string())?;
    let (page, code) = text.rsplit_once('\n').ok_or("ranking_fetch_failed")?;
    match code {
        "200" if status.success() => Ok(page.to_string()),
        "401" | "403" => Err("ranking_key_rejected".to_string()),
        "429" => Err("ranking_rate_limited".to_string()),
        _ if status.code() == Some(63) => Err("ranking_response_too_large".to_string()),
        _ => Err("ranking_fetch_failed".to_string()),
    }
}

fn record_egress(state: &StudioAppState, url: &str) -> Result<(), String> {
    let env: BTreeMap<String, String> = std::env::vars().collect();
    let mut store = state
        .kernel_store
        .lock()
        .map_err(|_| "egress_blocked".to_string())?;
    store
        .record_egress_before_send("model_ranking", SOURCE_HOST, url, &env, now_ms())
        .map(|_| ())
        .map_err(|_| "egress_blocked".to_string())
}

fn fetch_ranking(state: &StudioAppState, key: &str) -> Result<RankingSnapshot, String> {
    let base = endpoint_for(&state.data_dir);
    let started = Instant::now();
    let mut entries = Vec::new();
    let mut index_version = None;
    for page in 1..=MAX_PAGES {
        let left = FETCH_LIMIT
            .checked_sub(started.elapsed())
            .filter(|d| d.as_secs() >= 1)
            .ok_or("ranking_fetch_timeout")?;
        let url = format!("{base}?page={page}");
        record_egress(state, &url)?;
        let (rows, version, more) = ranking::parse_page(&fetch_page(state, &url, key, left)?)?;
        entries.extend(rows);
        index_version = index_version.or(version);
        if !more {
            break;
        }
    }
    if entries.is_empty() {
        return Err("ranking_empty".to_string());
    }
    Ok(RankingSnapshot {
        fetched_at_ms: now_ms(),
        index_version,
        entries,
    })
}

// RATIONALE: Fetch and cache; on any error the previous cache stays.
fn refresh(state: &StudioAppState) -> Result<(), String> {
    let dir = &state.data_dir;
    let key = {
        let _guard = files_lock();
        let key = load_key(dir).ok_or("ranking_no_key")?;
        let mut settings = load_settings(dir);
        settings.last_attempt_ms = now_ms();
        save_settings(dir, &settings)?;
        key
    };
    let snapshot = fetch_ranking(state, &key)?;
    let raw = serde_json::to_vec(&snapshot).map_err(|_| "schedule_write_failed".to_string())?;
    let _guard = files_lock();
    if load_key(dir).as_deref() != Some(key.as_str()) {
        return Err("ranking_key_changed".to_string());
    }
    write_private(&ranking_path(dir), &raw)
}

fn refreshing() -> &'static Mutex<BTreeSet<PathBuf>> {
    static RUNNING: OnceLock<Mutex<BTreeSet<PathBuf>>> = OnceLock::new();
    RUNNING.get_or_init(Default::default)
}

// RATIONALE: refresh only when a ranking is actually needed, at most once a day, and never make the sender wait for it.
fn refresh_if_due(state: &Arc<StudioAppState>) {
    let dir = state.data_dir.clone();
    let due = |at: u64| now_ms().saturating_sub(at) >= AUTO_REFRESH_MS;
    if load_key(&dir).is_none()
        || !due(load_settings(&dir).last_attempt_ms)
        || load_ranking(&dir).is_some_and(|r| !due(r.fetched_at_ms))
    {
        return;
    }
    // CONCURRENCY: single flight per data directory.
    let first = refreshing()
        .lock()
        .map(|mut s| s.insert(dir.clone()))
        .unwrap_or(false);
    if !first {
        return;
    }
    let owned = state.clone();
    std::thread::spawn(move || {
        let _ = refresh(&owned);
        if let Ok(mut s) = refreshing().lock() {
            s.remove(&dir);
        }
    });
}

// RATIONALE: Models the user's own accounts reported, minus paid routes the billing policy forbids and accounts known to be used up.
fn available_models(state: &StudioAppState) -> Vec<AvailableModel> {
    let accounts = state
        .account_vault
        .lock()
        .map(|v| v.list_accounts())
        .unwrap_or_default();
    let paid_allowed = state
        .kernel_store
        .lock()
        .ok()
        .and_then(|s| s.get_billing_policy().ok())
        .and_then(|r| BillingPolicy::parse(&r))
        .is_some_and(|p| {
            enforce_billing_policy(p, ProviderProtocol::OfficialRestApi, true).is_ok()
        });
    let now = now_ms();
    let Ok(quota) = state.quota_registry.lock() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for account in accounts {
        let custom = account.vendor == AccountVendor::CustomApi;
        let is_claude = account.vendor == AccountVendor::Claude;
        let local_custom = custom
            && account
                .custom_api
                .as_ref()
                .is_some_and(|p| is_local_loopback_host(&p.target_host));
        let reported = if custom {
            local_custom || (account.has_api_key && paid_allowed)
        } else if is_claude {
            // Claude CLI has no non-interactive catalog RPC; fall back to built-in catalog when unrefreshed.
            true
        } else {
            account.last_models_refreshed_ms.is_some()
        };
        if !reported {
            continue;
        }
        let builtin_claude: Vec<DiscoveredModelEntry>;
        let models: &[DiscoveredModelEntry] = if is_claude && account.discovered_models.is_empty() {
            builtin_claude = claude_builtin_models();
            &builtin_claude
        } else {
            &account.discovered_models
        };
        for model in models {
            for effort in &model.supported_efforts {
                let wire_model_id = model
                    .effort_model_ids
                    .get(effort.as_str())
                    .unwrap_or(&model.model_id);
                let decision = quota.evaluate_slot_dispatch(
                    &account.slot_id,
                    Some(wire_model_id.as_str()),
                    now,
                );
                if decision != SlotDispatchDecision::AllowDispatch {
                    continue;
                }
                out.push(AvailableModel {
                    provider: account.provider_key.clone(),
                    account_slot: account.slot_id.clone(),
                    model_id: wire_model_id.clone(),
                    effort: effort.as_str().to_string(),
                    display_name: model.display_name.clone(),
                });
            }
        }
    }
    out
}

fn plan_with(state: &Arc<StudioAppState>, preset: SchedulePreset) -> Option<Plan> {
    if preset == SchedulePreset::Manual {
        return None;
    }
    refresh_if_due(state);
    let snapshot = load_ranking(&state.data_dir)?;
    // RATIONALE: a fresh cache is usable without a key; deleting the key also deletes the cache.
    if ranking::is_stale(&snapshot, now_ms()) {
        return None;
    }
    Some(ranking::plan(
        preset,
        &snapshot,
        &available_models(state),
        now_ms(),
    ))
}

// RATIONALE: Plan for the next turn; None when preset is manual or no usable ranking exists.
pub(crate) fn plan(state: &Arc<StudioAppState>) -> Option<Plan> {
    plan_with(state, load_settings(&state.data_dir).preset)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AutoRouteChoice {
    pub provider: String,
    pub account_slot: String,
    pub model_id: String,
    pub effort: ReasoningEffort,
}

fn default_model_for_account(rec: &AccountSlotRecord) -> Option<String> {
    if let Some(first) = rec.discovered_models.first() {
        return Some(first.model_id.clone());
    }
    if let Some(ref custom) = rec.custom_api {
        let trimmed = custom.model_id.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_string());
        }
        return None;
    }
    match rec.vendor {
        AccountVendor::Codex => Some("gpt-5.3-codex".to_string()),
        AccountVendor::Antigravity => Some("gemini-2.5-pro".to_string()),
        AccountVendor::Gemini => Some("gemini-2.5-pro".to_string()),
        AccountVendor::Claude => Some("claude-sonnet-4-5".to_string()),
        AccountVendor::CustomApi => None,
    }
}

fn model_remaining_percent(
    hierarchy: &QuotaHierarchySnapshot,
    slot_id: &str,
    model_id: &str,
) -> Option<u8> {
    hierarchy
        .vendors
        .iter()
        .flat_map(|v| v.accounts.iter())
        .find(|a| a.slot_id == slot_id)
        .and_then(|a| {
            a.pools
                .iter()
                .filter(|p| !is_extra_pool(&p.pool_id) && pool_covers_model(&p.pool_id, model_id))
                .filter_map(|p| p.remaining_percent)
                .min()
        })
}

fn cli_installed_for(vendor: AccountVendor, cli: &OfficialCliInventory) -> bool {
    match vendor {
        AccountVendor::Codex => cli.codex.binary_path.is_some(),
        AccountVendor::Antigravity => cli.agy_acp.binary_path.is_some(),
        AccountVendor::Gemini => cli.gemini.binary_path.is_some(),
        AccountVendor::Claude => cli.claude.binary_path.is_some(),
        AccountVendor::CustomApi => true,
    }
}

// RATIONALE: Auto-routing uses the active ranking plan when ready, and otherwise routes to the highest-headroom eligible connected account without silently invoking remote paid APIs.
pub fn resolve_auto_route(
    state: &Arc<StudioAppState>,
    fallback_effort: ReasoningEffort,
    unattended: bool,
) -> Option<AutoRouteChoice> {
    let cli = OfficialCliInventory::discover();
    resolve_auto_route_with_cli(state, &[], fallback_effort, unattended, &cli)
}

/// Selects the next-best eligible peer slot when an `auto`-routed slot hits 429 or quota exhaustion.
/// Strictly respects `BillingPolicy` (never silently falls back to paid remote APIs under `SubscriptionOnly`).
pub fn select_fallback_peer_slot(
    state: &Arc<StudioAppState>,
    exclude_slots: &[&str],
    fallback_effort: ReasoningEffort,
    unattended: bool,
) -> Option<AutoRouteChoice> {
    let cli = OfficialCliInventory::discover();
    resolve_auto_route_with_cli(state, exclude_slots, fallback_effort, unattended, &cli)
}

fn resolve_auto_route_with_cli(
    state: &Arc<StudioAppState>,
    exclude_slots: &[&str],
    fallback_effort: ReasoningEffort,
    unattended: bool,
    cli: &OfficialCliInventory,
) -> Option<AutoRouteChoice> {
    let now = now_ms();
    if let Some(p) = plan(state) {
        let quota_guard = state.quota_registry.lock().ok();
        let chosen = p.pick.into_iter().chain(p.candidates).find(|cand| {
            !exclude_slots.contains(&cand.account_slot.as_str())
                && quota_guard.as_ref().is_none_or(|q| {
                    q.evaluate_slot_dispatch(&cand.account_slot, Some(cand.model_id.as_str()), now)
                        == SlotDispatchDecision::AllowDispatch
                })
        });
        if let Some(pick) = chosen {
            let effort =
                parse_effort_for_context(&pick.effort, unattended).unwrap_or(fallback_effort);
            return Some(AutoRouteChoice {
                provider: pick.provider,
                account_slot: pick.account_slot,
                model_id: pick.model_id,
                effort,
            });
        }
    }
    let paid_allowed = state
        .kernel_store
        .lock()
        .ok()
        .and_then(|s| s.get_billing_policy().ok())
        .and_then(|r| BillingPolicy::parse(&r))
        .is_some_and(|p| {
            enforce_billing_policy(p, ProviderProtocol::OfficialRestApi, true).is_ok()
        });
    let (views, records): (_, Vec<AccountSlotRecord>) = state
        .account_vault
        .lock()
        .ok()
        .map(|v| {
            let views = v.list_accounts();
            let records = views
                .iter()
                .filter_map(|view| v.get_record(&view.slot_id))
                .collect();
            (views, records)
        })
        .unwrap_or_default();
    if records.is_empty() {
        return None;
    }
    // RATIONALE: account_vault is already dropped before locking quota_registry to match studio_runtime lock order.
    let quota_guard = state.quota_registry.lock().ok()?;
    let hierarchy = quota_guard.build_hierarchy(&views, now);
    let mut best: Option<((u8, u8, u8), AutoRouteChoice)> = None;
    for rec in records {
        if exclude_slots.contains(&rec.slot_id.as_str()) {
            continue;
        }
        if !cli_installed_for(rec.vendor, cli) {
            continue;
        }
        let is_local_custom = rec.vendor == AccountVendor::CustomApi
            && rec
                .custom_api
                .as_ref()
                .is_some_and(|p| is_local_loopback_host(&p.target_host));
        if rec.vendor == AccountVendor::CustomApi {
            let has_key =
                studio_gateway::custom_api_adapter::api_key_file_mode(&rec.profile_dir).is_some();
            if !is_local_custom && !(has_key && paid_allowed) {
                continue;
            }
        }
        let Some(base_model_id) = default_model_for_account(&rec) else {
            continue;
        };
        let entry = rec.discovered_models.first();
        let chosen_effort = entry
            .and_then(|m| m.default_effort)
            .or_else(|| entry.and_then(|m| m.supported_efforts.first().copied()))
            .unwrap_or(fallback_effort);
        let effort =
            parse_effort_for_context(chosen_effort.as_str(), unattended).unwrap_or(fallback_effort);
        let wire_model_id = entry
            .and_then(|m| m.effort_model_ids.get(effort.as_str()).cloned())
            .unwrap_or(base_model_id);
        if quota_guard.evaluate_slot_dispatch(&rec.slot_id, Some(wire_model_id.as_str()), now)
            != SlotDispatchDecision::AllowDispatch
        {
            continue;
        }
        let remaining_pct = model_remaining_percent(&hierarchy, &rec.slot_id, &wire_model_id);
        // Scoring: known remaining % uses its exact value; local loopback CustomApi (no cloud cap)
        // scores 75; unpolled healthy accounts (`None`) get neutral baseline 50 so a depleted 1%
        // account never beats healthy local or unpolled accounts.
        let effective_headroom: u8 = match remaining_pct {
            Some(pct) => pct,
            None if is_local_custom => 75,
            None => 50,
        };
        let has_discovered = u8::from(!rec.discovered_models.is_empty());
        let score = (
            effective_headroom,
            u8::from(remaining_pct.is_some()),
            has_discovered,
        );
        let choice = AutoRouteChoice {
            provider: rec.vendor.provider_key().to_string(),
            account_slot: rec.slot_id,
            model_id: wire_model_id,
            effort,
        };
        if best
            .as_ref()
            .is_none_or(|(best_score, _)| score > *best_score)
        {
            best = Some((score, choice));
        }
    }
    best.map(|(_, choice)| choice)
}

fn status(state: &StudioAppState) -> ScheduleStatus {
    let snapshot = load_ranking(&state.data_dir);
    let report = snapshot
        .as_ref()
        .map(|s| ranking::match_models(s, &available_models(state)));
    let (matched, unmatched) = match report {
        Some(r) => (r.matched, r.unmatched),
        None => (Vec::new(), available_models(state)),
    };
    ScheduleStatus {
        preset: load_settings(&state.data_dir).preset,
        has_key: load_key(&state.data_dir).is_some(),
        fetched_at_ms: snapshot.as_ref().map(|s| s.fetched_at_ms),
        index_version: snapshot.as_ref().and_then(|s| s.index_version.clone()),
        stale: snapshot
            .as_ref()
            .is_some_and(|s| ranking::is_stale(s, now_ms())),
        matched,
        unmatched,
        source_url: SOURCE_URL,
    }
}

fn set_key(dir: &Path, raw: &str) -> Result<(), &'static str> {
    let key = raw.trim();
    let _guard = files_lock();
    if key.is_empty() {
        for path in [key_path(dir), ranking_path(dir)] {
            match fs::remove_file(path) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                    return Err("schedule_write_failed")
                }
                _ => {}
            }
        }
        return Ok(());
    }
    // Security invariant: only characters that cannot break out of the quoted curl config line.
    if key.len() > 256
        || !key
            .bytes()
            .all(|b| b.is_ascii_graphic() && b != b'"' && b != b'\\')
    {
        return Err("invalid_api_key");
    }
    write_private(&key_path(dir), key.as_bytes()).map_err(|_| "schedule_write_failed")?;
    let mut settings = load_settings(dir);
    settings.last_attempt_ms = 0;
    save_settings(dir, &settings).map_err(|_| "schedule_write_failed")
}

fn unauthorized() -> Response {
    (
        StatusCode::UNAUTHORIZED,
        Json(json!({"ok": false, "error": "unauthorized"})),
    )
        .into_response()
}

fn server_error(code: &str) -> Response {
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        Json(json!({"ok": false, "error": code})),
    )
        .into_response()
}

fn bad_request(code: &str) -> Response {
    (
        StatusCode::BAD_REQUEST,
        Json(json!({"ok": false, "error": code})),
    )
        .into_response()
}

async fn api_status(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return unauthorized();
    }
    Json(status(&state)).into_response()
}

async fn api_preset(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    Json(body): Json<PresetBody>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return unauthorized();
    }
    let Some(preset) = SchedulePreset::parse(&body.preset) else {
        return bad_request("invalid_preset");
    };
    let saved = {
        let _guard = files_lock();
        let mut settings = load_settings(&state.data_dir);
        settings.preset = preset;
        save_settings(&state.data_dir, &settings)
    };
    if saved.is_err() {
        return server_error("schedule_write_failed");
    }
    Json(status(&state)).into_response()
}

async fn api_key(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    Json(body): Json<KeyBody>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return unauthorized();
    }
    if let Err(code) = set_key(&state.data_dir, &body.api_key) {
        return bad_request(code);
    }
    Json(status(&state)).into_response()
}

async fn api_refresh(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return unauthorized();
    }
    let owned = state.clone();
    match tokio::task::spawn_blocking(move || refresh(&owned)).await {
        Ok(Ok(())) => Json(status(&state)).into_response(),
        Ok(Err(code)) if code == "ranking_no_key" => bad_request(&code),
        Ok(Err(code)) => (
            StatusCode::BAD_GATEWAY,
            Json(json!({"ok": false, "error": code})),
        )
            .into_response(),
        Err(_) => server_error("ranking_fetch_failed"),
    }
}

async fn api_pick(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    body: Option<Json<PickBody>>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return unauthorized();
    }
    let body = body.map(|Json(b)| b).unwrap_or_default();
    let preset = match body.preset.as_deref() {
        Some(raw) => match SchedulePreset::parse(raw) {
            Some(p) => p,
            None => return bad_request("invalid_preset"),
        },
        None => load_settings(&state.data_dir).preset,
    };
    let plan = plan_with(&state, preset);
    Json(match plan {
        Some(p) => PickResponse {
            pick: p.pick,
            advisor: p.advisor,
            candidates: p.candidates,
        },
        None => PickResponse {
            pick: None,
            advisor: None,
            candidates: Vec::new(),
        },
    })
    .into_response()
}

#[cfg(test)]
mod tests {
    use super::model_remaining_percent;
    use studio_gateway::quota_and_attribution::{
        OrdinaryChatUsageStats, QuotaAccountNode, QuotaHierarchySnapshot, QuotaPoolBucketView,
        QuotaSignalSource, QuotaVendorGroup, SlotAvailability,
    };

    #[test]
    fn model_remaining_percent_filters_to_covering_pools() {
        let pool = |id: &str, pct: u8| QuotaPoolBucketView {
            pool_id: id.to_string(),
            pool_label: id.to_string(),
            remaining_percent: Some(pct),
            reset_epoch_ms: None,
            source: QuotaSignalSource::OfficialCliRefresh,
            observed_at_ms: Some(1),
            estimated_tokens_used: 0,
            exhausted: false,
        };
        let hierarchy = QuotaHierarchySnapshot {
            schema_version: 1,
            sync_chat_blocking_ms: 0,
            healthy_ttl_ms: 1,
            failed_backoff_ms: 1,
            vendors: vec![QuotaVendorGroup {
                vendor: "antigravity".to_string(),
                display_name: "Antigravity".to_string(),
                accounts: vec![QuotaAccountNode {
                    slot_id: "agy-1".to_string(),
                    label: "AGY".to_string(),
                    vendor: "antigravity".to_string(),
                    availability: SlotAvailability::Healthy,
                    identity_bound: true,
                    refresh_in_flight: false,
                    last_healthy_refresh_ms: Some(1),
                    last_failed_refresh_ms: None,
                    last_refresh_error: None,
                    pools: vec![
                        pool("gemini_models", 80),
                        pool("claude_gpt", 10),
                        pool("extra:promo", 5),
                    ],
                }],
            }],
            ordinary_chat_usage: OrdinaryChatUsageStats::default(),
        };
        assert_eq!(
            model_remaining_percent(&hierarchy, "agy-1", "gemini-4-hydrogen-low"),
            Some(80)
        );
        assert_eq!(
            model_remaining_percent(&hierarchy, "agy-1", "claude-sonnet-5-5"),
            Some(10)
        );
    }

    #[test]
    fn default_models_use_real_ids_not_fictional_placeholders() {
        use super::default_model_for_account;
        use std::path::PathBuf;
        use studio_gateway::account_vault::{AccountSlotRecord, AccountVendor};

        let make = |vendor: AccountVendor| AccountSlotRecord {
            slot_id: "s".into(),
            label: "s".into(),
            vendor,
            profile_dir: PathBuf::from("/tmp/s"),
            use_default_host_home: false,
            custom_api: None,
            discovered_models: Vec::new(),
            last_models_refreshed_ms: None,
            created_at_ms: 1,
        };
        assert_eq!(
            default_model_for_account(&make(AccountVendor::Codex)).as_deref(),
            Some("gpt-5.3-codex")
        );
        assert_eq!(
            default_model_for_account(&make(AccountVendor::Antigravity)).as_deref(),
            Some("gemini-2.5-pro")
        );
        assert_eq!(
            default_model_for_account(&make(AccountVendor::Gemini)).as_deref(),
            Some("gemini-2.5-pro")
        );
        assert_eq!(
            default_model_for_account(&make(AccountVendor::Claude)).as_deref(),
            Some("claude-sonnet-4-5")
        );
    }

    #[test]
    fn auto_route_scoring_prefers_local_or_unpolled_over_one_percent_and_supports_peer_fallback() {
        use super::resolve_auto_route_with_cli;
        use crate::studio_runtime::{StudioAppState, StudioServerConfig};
        use std::fs;
        use std::path::PathBuf;
        use studio_gateway::account_vault::{AccountVendor, CreateAccountRequest};
        use studio_gateway::custom_api_adapter::{CustomApiDialect, CustomApiProfileConfig};
        use studio_gateway::live_adapters::{DiscoveredOfficialCli, OfficialCliInventory};
        use studio_gateway::official_quota::PoolReading;
        use studio_gateway::quota_and_attribution::QuotaSignalSource;
        use studio_seams::model_seam::{ProviderProtocol, ReasoningEffort};

        let base = PathBuf::from(format!("/tmp/sn-auto-score-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let ws = base.join("ws");
        fs::create_dir_all(&ws).unwrap();
        let state = StudioAppState::try_new_with_dialog_check(
            StudioServerConfig {
                workspace_root: ws,
                data_dir: base.join("data"),
                web_dir: None,
                hyperdive_bin: None,
                bearer_token: "auto-route-score-test-token-1234".to_string(),
            },
            || false,
        )
        .unwrap();

        let all_cli = OfficialCliInventory {
            codex: DiscoveredOfficialCli {
                protocol: ProviderProtocol::CodexAppServer,
                binary_path: Some(PathBuf::from("/usr/bin/true")),
                available: true,
            },
            agy_acp: DiscoveredOfficialCli {
                protocol: ProviderProtocol::AcpOfficial,
                binary_path: Some(PathBuf::from("/usr/bin/true")),
                available: true,
            },
            claude: DiscoveredOfficialCli {
                protocol: ProviderProtocol::ClaudeBidirectionalStream,
                binary_path: Some(PathBuf::from("/usr/bin/true")),
                available: true,
            },
            gemini: DiscoveredOfficialCli {
                protocol: ProviderProtocol::AcpOfficial,
                binary_path: Some(PathBuf::from("/usr/bin/true")),
                available: true,
            },
        };

        {
            let mut vault = state.account_vault.lock().unwrap();
            vault
                .create_account(
                    CreateAccountRequest {
                        slot_id: "codex-low".into(),
                        label: "Codex Low".into(),
                        vendor: AccountVendor::Codex,
                        use_default_host_home: false,
                        custom_api: None,
                        api_key: None,
                    },
                    1,
                )
                .unwrap();
            vault
                .create_account(
                    CreateAccountRequest {
                        slot_id: "claude-unpolled".into(),
                        label: "Claude".into(),
                        vendor: AccountVendor::Claude,
                        use_default_host_home: false,
                        custom_api: None,
                        api_key: None,
                    },
                    2,
                )
                .unwrap();
            vault
                .create_account(
                    CreateAccountRequest {
                        slot_id: "ollama-local".into(),
                        label: "Ollama".into(),
                        vendor: AccountVendor::CustomApi,
                        use_default_host_home: false,
                        custom_api: Some(CustomApiProfileConfig {
                            slot_id: "ollama-local".into(),
                            dialect: CustomApiDialect::OpenAiCompat,
                            target_host: "127.0.0.1".into(),
                            endpoint_url: "http://127.0.0.1:11434/v1/chat/completions".into(),
                            model_id: "llama3".into(),
                        }),
                        api_key: None,
                    },
                    3,
                )
                .unwrap();
            // Paid remote API must NEVER be auto-routed under default SubscriptionOnly policy.
            vault
                .create_account(
                    CreateAccountRequest {
                        slot_id: "paid-remote".into(),
                        label: "Paid".into(),
                        vendor: AccountVendor::CustomApi,
                        use_default_host_home: false,
                        custom_api: Some(CustomApiProfileConfig {
                            slot_id: "paid-remote".into(),
                            dialect: CustomApiDialect::OpenAiCompat,
                            target_host: "api.openai.com".into(),
                            endpoint_url: "https://api.openai.com/v1/chat/completions".into(),
                            model_id: "gpt-4o".into(),
                        }),
                        api_key: Some("sk-paid-secret".into()),
                    },
                    4,
                )
                .unwrap();
        }
        // Mark codex-low at 1% remaining quota.
        {
            let mut q = state.quota_registry.lock().unwrap();
            q.ingest_readings(
                "codex-low",
                "codex",
                QuotaSignalSource::OfficialCliRefresh,
                vec![PoolReading {
                    pool_id: "session_5h".into(),
                    pool_label: "5h".into(),
                    remaining_percent: Some(1),
                    reset_epoch_ms: None,
                }],
                super::now_ms(),
            );
        }

        // Local Ollama (75) beats unpolled Claude (50) and depleted 1% Codex (1).
        let pick1 =
            resolve_auto_route_with_cli(&state, &[], ReasoningEffort::Medium, false, &all_cli)
                .unwrap();
        assert_eq!(pick1.account_slot, "ollama-local");

        // Excluding local Ollama falls back to unpolled healthy Claude (50), still beating 1% Codex (1).
        let pick2 = resolve_auto_route_with_cli(
            &state,
            &["ollama-local"],
            ReasoningEffort::Medium,
            false,
            &all_cli,
        )
        .unwrap();
        assert_eq!(pick2.account_slot, "claude-unpolled");
        assert_eq!(pick2.model_id, "claude-sonnet-4-5");

        // Excluding both falls back to codex-low (1%), and NEVER touches paid-remote under SubscriptionOnly.
        let pick3 = resolve_auto_route_with_cli(
            &state,
            &["ollama-local", "claude-unpolled"],
            ReasoningEffort::Medium,
            false,
            &all_cli,
        )
        .unwrap();
        assert_eq!(pick3.account_slot, "codex-low");

        // Excluding all eligible subscription/local slots returns None (never paid-remote!).
        let pick4 = resolve_auto_route_with_cli(
            &state,
            &["ollama-local", "claude-unpolled", "codex-low"],
            ReasoningEffort::Medium,
            false,
            &all_cli,
        );
        assert_eq!(pick4, None);

        let _ = fs::remove_dir_all(&base);
    }
}
