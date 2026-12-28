use crate::studio_runtime::{now_epoch_ms, StudioAppState};
use axum::extract::{Query, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};
use std::sync::Arc;
use studio_glacier::egress_client::sha256_hex;
use studio_glacier::kernel_store::{EfficiencyTrialKey, InsertTrialOutcome, StoredEfficiencyTrial};
use studio_orchestrator::efficiency_ledger::{
    build_report, ActiveInterval, EfficiencyTrial, TrialCondition, TrialOutcome,
};

pub fn routes() -> Router<Arc<StudioAppState>> {
    Router::new()
        .route("/api/efficiency/trials", get(api_list).post(api_record))
        .route("/api/efficiency/trials/confirm", post(api_confirm))
        .route("/api/efficiency/summary", get(api_summary))
        .route("/api/efficiency/export", get(api_export))
}

fn fail(status: StatusCode, error: &str) -> Response {
    (status, Json(json!({"ok": false, "error": error}))).into_response()
}

#[derive(Debug, Deserialize)]
pub struct EffQuery {
    token: Option<String>,
    #[serde(default)]
    simulated: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecordResult {
    Inserted,
    Duplicate,
}

fn key_for(ws: &str, t: &EfficiencyTrial) -> EfficiencyTrialKey {
    EfficiencyTrialKey {
        workspace_id: ws.to_string(),
        task_id: t.task_id.trim().to_string(),
        condition_key: t.condition.key(),
        round: t.round,
        is_simulated: t.is_simulated,
    }
}

fn canonical(t: &EfficiencyTrial) -> Result<(String, String), &'static str> {
    let s = serde_json::to_string(t).map_err(|_| "efficiency_serialize_failed")?;
    let sha = sha256_hex(s.as_bytes());
    Ok((s, sha))
}

// Security invariant: a replayed callback with identical content settles once; different content under the same key is refused, never silently overwritten.
pub fn record_trial(
    state: &StudioAppState,
    workspace_id: &str,
    mut trial: EfficiencyTrial,
) -> Result<RecordResult, &'static str> {
    trial.task_id = trial.task_id.trim().to_string();
    trial.validate().map_err(|e| e.code())?;
    // Security invariant: a real pass is a human judgement, so it can only come from confirm; failed, timed-out and cancelled may be recorded directly.
    if !trial.is_simulated && trial.outcome == TrialOutcome::Passed {
        return Err("efficiency_passed_needs_confirm");
    }
    let (payload, sha) = canonical(&trial)?;
    let now = now_epoch_ms();
    let row = StoredEfficiencyTrial {
        key: key_for(workspace_id, &trial),
        payload_json: payload,
        payload_sha256: sha.clone(),
        original_sha256: sha,
        outcome: trial.outcome.as_str().to_string(),
        source: "user".to_string(),
        created_at_ms: now,
        confirmed_at_ms: (trial.outcome != TrialOutcome::Unverified).then_some(now),
    };
    let out = state
        .kernel_store
        .lock()
        .map_err(|_| "kernel_store_lock_poisoned")?
        .insert_efficiency_trial(&row)
        .map_err(|_| "efficiency_store_failed")?;
    match out {
        InsertTrialOutcome::Inserted => {
            state.emit_push(
                "efficiency_updated",
                json!({"workspace_id": workspace_id, "task_id": trial.task_id, "is_simulated": trial.is_simulated}),
            );
            Ok(RecordResult::Inserted)
        }
        InsertTrialOutcome::Duplicate => Ok(RecordResult::Duplicate),
        InsertTrialOutcome::Conflict => Err("efficiency_trial_conflict"),
    }
}

fn load(
    state: &StudioAppState,
    ws: &str,
    simulated: bool,
) -> Result<Vec<(StoredEfficiencyTrial, EfficiencyTrial)>, &'static str> {
    let rows = state
        .kernel_store
        .lock()
        .map_err(|_| "kernel_store_lock_poisoned")?
        .list_efficiency_trials(ws, simulated)
        .map_err(|_| "efficiency_store_failed")?;
    // Security invariant: an unreadable row is reported as corrupt data, never skipped, because skipping it would quietly shrink the denominator.
    rows.into_iter()
        .map(|r| {
            let t: EfficiencyTrial =
                serde_json::from_str(&r.payload_json).map_err(|_| "efficiency_data_corrupt")?;
            Ok((r, t))
        })
        .collect()
}

fn status_of(code: &str) -> StatusCode {
    match code {
        "efficiency_trial_conflict"
        | "efficiency_trial_already_confirmed"
        | "efficiency_field_conflict" => StatusCode::CONFLICT,
        "efficiency_trial_not_found" => StatusCode::NOT_FOUND,
        "kernel_store_lock_poisoned"
        | "efficiency_store_failed"
        | "efficiency_serialize_failed"
        | "efficiency_data_corrupt" => StatusCode::INTERNAL_SERVER_ERROR,
        _ => StatusCode::BAD_REQUEST,
    }
}

async fn api_record(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<EffQuery>,
    Json(trial): Json<EfficiencyTrial>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return fail(StatusCode::UNAUTHORIZED, "unauthorized");
    }
    let (ws, _) = state.active_scope();
    match record_trial(&state, &ws, trial) {
        Ok(r) => Json(json!({"ok": true, "result": if r == RecordResult::Inserted { "inserted" } else { "duplicate" }})).into_response(),
        Err(code) => fail(status_of(code), code),
    }
}

#[derive(Debug, Deserialize)]
pub struct ConfirmBody {
    task_id: String,
    condition: TrialCondition,
    round: u32,
    is_simulated: bool,
    outcome: TrialOutcome,
    #[serde(default)]
    within_budget: Option<bool>,
    #[serde(default)]
    privilege_violations: Option<u32>,
    #[serde(default)]
    first_preview_hit: Option<bool>,
    #[serde(default)]
    active_intervals: Option<Vec<ActiveInterval>>,
    #[serde(default)]
    rework_cost_units: Option<u64>,
    #[serde(default)]
    autonomy_preserved: Option<bool>,
    #[serde(default)]
    model_id: Option<String>,
}

fn fill<T: PartialEq + Clone>(slot: &mut Option<T>, given: &Option<T>) -> Result<(), &'static str> {
    match (slot.as_ref(), given) {
        (_, None) => Ok(()),
        (None, Some(v)) => {
            *slot = Some(v.clone());
            Ok(())
        }
        (Some(old), Some(v)) if old == v => Ok(()),
        _ => Err("efficiency_field_conflict"),
    }
}

// Security invariant: confirmation is the only human step that turns an unverified trial into a delivery candidate; it happens once and may only fill unknown fields.
fn confirm(state: &StudioAppState, ws: &str, b: ConfirmBody) -> Result<(), &'static str> {
    if b.outcome == TrialOutcome::Unverified {
        return Err("efficiency_confirm_needs_outcome");
    }
    let key = EfficiencyTrialKey {
        workspace_id: ws.to_string(),
        task_id: b.task_id.trim().to_string(),
        condition_key: b.condition.key(),
        round: b.round,
        is_simulated: b.is_simulated,
    };
    let mut store = state
        .kernel_store
        .lock()
        .map_err(|_| "kernel_store_lock_poisoned")?;
    let row = store
        .get_efficiency_trial(&key)
        .map_err(|_| "efficiency_store_failed")?
        .ok_or("efficiency_trial_not_found")?;
    if row.outcome != "unverified" || row.confirmed_at_ms.is_some() {
        return Err("efficiency_trial_already_confirmed");
    }
    let mut t: EfficiencyTrial =
        serde_json::from_str(&row.payload_json).map_err(|_| "efficiency_store_failed")?;
    fill(&mut t.within_budget, &b.within_budget)?;
    fill(&mut t.privilege_violations, &b.privilege_violations)?;
    fill(&mut t.first_preview_hit, &b.first_preview_hit)?;
    fill(&mut t.active_intervals, &b.active_intervals)?;
    fill(&mut t.rework_cost_units, &b.rework_cost_units)?;
    fill(&mut t.autonomy_preserved, &b.autonomy_preserved)?;
    let model = b
        .model_id
        .as_ref()
        .map(|m| m.trim().to_string())
        .filter(|m| !m.is_empty());
    fill(&mut t.model_id, &model)?;
    t.outcome = b.outcome;
    t.validate().map_err(|e| e.code())?;
    let (payload, sha) = canonical(&t)?;
    let ok = store
        .confirm_efficiency_trial(&key, &payload, &sha, t.outcome.as_str(), now_epoch_ms())
        .map_err(|_| "efficiency_trial_already_confirmed")?;
    if !ok {
        return Err("efficiency_trial_already_confirmed");
    }
    Ok(())
}

async fn api_confirm(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<EffQuery>,
    Json(body): Json<ConfirmBody>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return fail(StatusCode::UNAUTHORIZED, "unauthorized");
    }
    let (ws, _) = state.active_scope();
    let task = body.task_id.clone();
    match confirm(&state, &ws, body) {
        Ok(()) => {
            state.emit_push(
                "efficiency_updated",
                json!({"workspace_id": ws, "task_id": task}),
            );
            Json(json!({"ok": true})).into_response()
        }
        Err(code) => fail(status_of(code), code),
    }
}

fn trial_json(r: &StoredEfficiencyTrial, t: &EfficiencyTrial) -> Value {
    let mut v = serde_json::to_value(t).unwrap_or(Value::Null);
    v["condition_key"] = json!(r.key.condition_key);
    v["source"] = json!(r.source);
    v["created_at_ms"] = json!(r.created_at_ms);
    v["confirmed_at_ms"] = json!(r.confirmed_at_ms);
    v["effective_delivery"] = json!(t.is_effective_delivery());
    v["active_ms"] = json!(t.active_ms());
    v
}

async fn api_list(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<EffQuery>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return fail(StatusCode::UNAUTHORIZED, "unauthorized");
    }
    let (ws, _) = state.active_scope();
    let simulated = q.simulated.unwrap_or(false);
    match load(&state, &ws, simulated) {
        Ok(rows) => Json(json!({"ok": true, "is_simulated": simulated, "items": rows.iter().map(|(r, t)| trial_json(r, t)).collect::<Vec<_>>()})).into_response(),
        Err(code) => fail(status_of(code), code),
    }
}

fn report_json(state: &StudioAppState, ws: &str, simulated: bool) -> Result<Value, &'static str> {
    let rows = load(state, ws, simulated)?;
    let trials: Vec<EfficiencyTrial> = rows.into_iter().map(|(_, t)| t).collect();
    let report = build_report(&trials, simulated)?;
    serde_json::to_value(report).map_err(|_| "efficiency_serialize_failed")
}

async fn api_summary(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<EffQuery>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return fail(StatusCode::UNAUTHORIZED, "unauthorized");
    }
    let (ws, _) = state.active_scope();
    match report_json(&state, &ws, q.simulated.unwrap_or(false)) {
        Ok(mut v) => {
            v["ok"] = json!(true);
            Json(v).into_response()
        }
        Err(code) => fail(status_of(code), code),
    }
}

async fn api_export(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<EffQuery>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return fail(StatusCode::UNAUTHORIZED, "unauthorized");
    }
    let (ws, _) = state.active_scope();
    let simulated = q.simulated.unwrap_or(false);
    let built = load(&state, &ws, simulated).and_then(|rows| {
        let items: Vec<Value> = rows.iter().map(|(r, t)| trial_json(r, t)).collect();
        let report = report_json(&state, &ws, simulated)?;
        Ok(json!({
            "schema": "studio-efficiency-export/v1",
            "workspace_id": ws,
            "is_simulated": simulated,
            "exported_at_ms": now_epoch_ms(),
            "trials": items,
            "report": report
        }))
    });
    match built {
        Ok(v) => {
            let mut resp = Json(v).into_response();
            let name = if simulated {
                "efficiency-simulated.json"
            } else {
                "efficiency-real.json"
            };
            if let Ok(h) = HeaderValue::from_str(&format!("attachment; filename=\"{name}\"")) {
                resp.headers_mut().insert(header::CONTENT_DISPOSITION, h);
            }
            resp
        }
        Err(code) => fail(status_of(code), code),
    }
}
