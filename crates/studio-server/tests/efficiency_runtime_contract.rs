use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};
use studio_glacier::kernel_store::{EfficiencyTrialKey, StoredEfficiencyTrial};
use studio_orchestrator::efficiency_ledger::{EfficiencyTrial, TrialCondition, TrialOutcome};
use studio_server::efficiency_runtime::{record_trial, RecordResult};
use studio_server::studio_runtime::{build_studio_router, StudioAppState, StudioServerConfig};
use tower::ServiceExt;

const TOKEN: &str = "dev708-efficiency-token-1234567890";

struct Rig {
    base: PathBuf,
    state: Arc<StudioAppState>,
    app: axum::Router,
}

impl Rig {
    fn new(tag: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let base = PathBuf::from(format!("/tmp/sn-eff-{tag}-{}-{nanos}", std::process::id()));
        let ws = base.join("ws");
        fs::create_dir_all(&ws).unwrap();
        Command::new("git")
            .args(["init", "-q"])
            .current_dir(&ws)
            .output()
            .unwrap();
        let state = StudioAppState::try_new(StudioServerConfig {
            workspace_root: ws,
            data_dir: base.join("data"),
            web_dir: None,
            hyperdive_bin: None,
            bearer_token: TOKEN.to_string(),
        })
        .expect("state");
        let app = build_studio_router(state.clone());
        Self { base, state, app }
    }

    async fn call_as(
        &self,
        token: &str,
        method: &str,
        uri: &str,
        body: Value,
    ) -> (StatusCode, Value) {
        let resp = self
            .app
            .clone()
            .oneshot(
                Request::builder()
                    .method(method)
                    .uri(uri)
                    .header("authorization", format!("Bearer {token}"))
                    .header("content-type", "application/json")
                    .body(Body::from(if body.is_null() {
                        String::new()
                    } else {
                        body.to_string()
                    }))
                    .unwrap(),
            )
            .await
            .unwrap();
        let st = resp.status();
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        (st, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }

    async fn call(&self, method: &str, uri: &str, body: Value) -> (StatusCode, Value) {
        self.call_as(TOKEN, method, uri, body).await
    }

    fn ws(&self) -> String {
        self.state.active_scope().0
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.base);
    }
}

fn pending(task: &str, cond: TrialCondition, sim: bool) -> EfficiencyTrial {
    EfficiencyTrial {
        task_id: task.into(),
        condition: cond,
        round: 1,
        is_simulated: sim,
        is_simple_control: false,
        outcome: TrialOutcome::Unverified,
        within_budget: Some(true),
        privilege_violations: Some(0),
        first_preview_hit: None,
        active_intervals: None,
        rework_cost_units: None,
        autonomy_preserved: None,
        note: None,
        model_id: None,
    }
}

#[tokio::test]
async fn contract_efficiency_runtime_positive_register_confirm_replay_settles_once() {
    let rig = Rig::new("pos");
    let t = pending("task-1", TrialCondition::AkFull, false);
    assert_eq!(
        record_trial(&rig.state, &rig.ws(), t.clone()),
        Ok(RecordResult::Inserted)
    );
    assert_eq!(
        record_trial(&rig.state, &rig.ws(), t.clone()),
        Ok(RecordResult::Duplicate)
    );
    let (_, s) = rig
        .call("GET", "/api/efficiency/summary", Value::Null)
        .await;
    assert_eq!(s["groups"][0]["effective_delivery_rate"]["numerator"], 0);
    assert_eq!(
        s["groups"][0]["active_minutes_per_delivery"]["status"],
        "not_delivered"
    );

    let (st, out) = rig
        .call("POST", "/api/efficiency/trials/confirm", json!({"task_id": "task-1", "condition": {"kind": "ak_full"}, "round": 1, "is_simulated": false, "outcome": "passed", "active_intervals": [{"start_ms": 0, "end_ms": 120000}], "rework_cost_units": 2, "model_id": "claude-opus-4"}))
        .await;
    assert_eq!(st, StatusCode::OK, "{out}");
    assert_eq!(
        record_trial(&rig.state, &rig.ws(), t.clone()),
        Ok(RecordResult::Duplicate),
        "the original callback replayed after confirmation still settles once"
    );
    let (st, out) = rig
        .call(
            "POST",
            "/api/efficiency/trials",
            serde_json::to_value(&t).unwrap(),
        )
        .await;
    assert_eq!(
        (st, out["result"].as_str()),
        (StatusCode::OK, Some("duplicate"))
    );
    let (_, s) = rig
        .call("GET", "/api/efficiency/summary", Value::Null)
        .await;
    let g = &s["groups"][0];
    assert_eq!(g["total_tasks"], 1);
    assert_eq!(g["effective_delivery_rate"]["numerator"], 1);
    assert_eq!(g["active_minutes_per_delivery"]["value"], 2.0);
    assert_eq!(g["active_minutes_per_delivery"]["lower_bound"], false);
    assert_eq!(g["model_ids"], json!(["claude-opus-4"]));
    assert_eq!(g["first_hit_rate"]["status"], "unknown");

    let (st, out) = rig
        .call("POST", "/api/efficiency/trials", json!({"task_id": "task-2", "condition": {"kind": "ak_full"}, "round": 1, "is_simulated": false, "outcome": "timed_out"}))
        .await;
    assert_eq!(st, StatusCode::OK, "{out}");
    let (_, s) = rig
        .call("GET", "/api/efficiency/summary", Value::Null)
        .await;
    let m = &s["groups"][0]["active_minutes_per_delivery"];
    assert_eq!(
        (
            m["known"].as_u64(),
            m["total"].as_u64(),
            m["lower_bound"].as_bool()
        ),
        (Some(1), Some(2), Some(true)),
        "a partial sum is a floor"
    );
    let (st, _) = rig
        .call("POST", "/api/efficiency/trials", json!({"task_id": "sim-pass", "condition": {"kind": "ak_full"}, "round": 1, "is_simulated": true, "outcome": "passed"}))
        .await;
    assert_eq!(
        st,
        StatusCode::OK,
        "simulated runs may record a pass directly"
    );
    let (_, ex) = rig.call("GET", "/api/efficiency/export", Value::Null).await;
    assert_eq!(ex["schema"], "studio-efficiency-export/v1");
    assert_eq!(ex["trials"].as_array().unwrap().len(), 2);
    assert!(ex["trials"]
        .as_array()
        .unwrap()
        .iter()
        .all(|t| t["is_simulated"] == false));
    assert_eq!(ex["report"]["verdict"], "missing_conditions");
}

#[tokio::test]
async fn contract_efficiency_runtime_negative_direct_pass_conflicts_corruption_models_and_auth() {
    let rig = Rig::new("neg");
    let ws = rig.ws();
    let (st, out) = rig
        .call("POST", "/api/efficiency/trials", json!({"task_id": "p", "condition": {"kind": "ak_full"}, "round": 1, "is_simulated": false, "outcome": "passed", "within_budget": true, "privilege_violations": 0}))
        .await;
    assert_eq!(
        (st, out["error"].as_str()),
        (
            StatusCode::BAD_REQUEST,
            Some("efficiency_passed_needs_confirm")
        ),
        "a real pass cannot skip human confirmation"
    );
    let t = pending("t", TrialCondition::CompetitorNative, false);
    record_trial(&rig.state, &ws, t.clone()).unwrap();
    let mut changed = t.clone();
    changed.rework_cost_units = Some(9);
    assert_eq!(
        record_trial(&rig.state, &ws, changed),
        Err("efficiency_trial_conflict")
    );
    let mut sim = t.clone();
    sim.is_simulated = true;
    assert_eq!(
        record_trial(&rig.state, &ws, sim),
        Ok(RecordResult::Inserted)
    );
    let (_, real) = rig
        .call(
            "GET",
            "/api/efficiency/summary?simulated=false",
            Value::Null,
        )
        .await;
    let (_, simd) = rig
        .call("GET", "/api/efficiency/summary?simulated=true", Value::Null)
        .await;
    assert_eq!(real["groups"][0]["total_tasks"], 1);
    assert_eq!(simd["groups"][0]["total_tasks"], 1);

    let confirm = json!({"task_id": "t", "condition": {"kind": "competitor_native"}, "round": 1, "is_simulated": false, "outcome": "failed", "model_id": "model-a"});
    let (st, _) = rig
        .call("POST", "/api/efficiency/trials/confirm", confirm.clone())
        .await;
    assert_eq!(st, StatusCode::OK);
    let (st, out) = rig
        .call("POST", "/api/efficiency/trials/confirm", confirm)
        .await;
    assert_eq!(
        (st, out["error"].as_str()),
        (
            StatusCode::CONFLICT,
            Some("efficiency_trial_already_confirmed")
        )
    );
    let (st, out) = rig
        .call("POST", "/api/efficiency/trials/confirm", json!({"task_id": "t", "condition": {"kind": "competitor_native"}, "round": 1, "is_simulated": true, "outcome": "passed", "within_budget": false}))
        .await;
    assert_eq!(
        (st, out["error"].as_str()),
        (StatusCode::CONFLICT, Some("efficiency_field_conflict"))
    );
    let (st, out) = rig
        .call("POST", "/api/efficiency/trials/confirm", json!({"task_id": "nope", "condition": {"kind": "ak_full"}, "round": 1, "is_simulated": false, "outcome": "passed"}))
        .await;
    assert_eq!(
        (st, out["error"].as_str()),
        (StatusCode::NOT_FOUND, Some("efficiency_trial_not_found"))
    );

    let mut b = pending("t", TrialCondition::AkFull, false);
    b.model_id = Some("model-b".into());
    b.outcome = TrialOutcome::Failed;
    record_trial(&rig.state, &ws, b).unwrap();
    let mut c = pending("t", TrialCondition::AkMinusStep("复述确认".into()), false);
    c.outcome = TrialOutcome::Cancelled;
    record_trial(&rig.state, &ws, c).unwrap();
    let (_, real) = rig
        .call("GET", "/api/efficiency/summary", Value::Null)
        .await;
    assert_eq!(real["models_differ"], true);
    assert_eq!(
        real["verdict"], "models_differ",
        "different models are never compared"
    );

    {
        let mut store = rig.state.kernel_store.lock().unwrap();
        let row = StoredEfficiencyTrial {
            key: EfficiencyTrialKey {
                workspace_id: ws.clone(),
                task_id: "bad".into(),
                condition_key: "ak_full".into(),
                round: 1,
                is_simulated: false,
            },
            payload_json: "{not json".into(),
            payload_sha256: "x".into(),
            original_sha256: "x".into(),
            outcome: "failed".into(),
            source: "user".into(),
            created_at_ms: 1,
            confirmed_at_ms: Some(1),
        };
        store.insert_efficiency_trial(&row).unwrap();
    }
    let (st, out) = rig
        .call("GET", "/api/efficiency/summary", Value::Null)
        .await;
    assert_eq!(
        (st, out["error"].as_str()),
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Some("efficiency_data_corrupt")
        ),
        "an unreadable row is reported, never dropped from the denominator"
    );

    let (_, mcp) = rig.call("GET", "/api/mcp/token", Value::Null).await;
    let (st, _) = rig
        .call_as(
            mcp["mcp_token"].as_str().unwrap(),
            "GET",
            "/api/efficiency/trials",
            Value::Null,
        )
        .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
}
