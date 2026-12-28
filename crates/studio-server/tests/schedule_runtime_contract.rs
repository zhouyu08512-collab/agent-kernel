use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::Command;
use std::sync::{Arc, Mutex};
use studio_gateway::account_vault::{AccountVendor, CreateAccountRequest, DiscoveredModelEntry};
use studio_gateway::custom_api_adapter::{CustomApiDialect, CustomApiProfileConfig};
use studio_gateway::live_adapters::OfficialCliInventory;
use studio_seams::model_seam::ReasoningEffort;
use studio_server::schedule_runtime::{
    resolve_auto_route, select_fallback_peer_slot, set_test_endpoint,
};
use studio_server::studio_runtime::{build_studio_router, StudioAppState, StudioServerConfig};
use tower::ServiceExt;

const TOKEN: &str = "f0803-schedule-contract-token-123456";
const KEY: &str = "aa_test_key_0123";

struct Rig {
    base: PathBuf,
    state: Arc<StudioAppState>,
    app: axum::Router,
}

impl Drop for Rig {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.base);
    }
}

impl Rig {
    fn new(tag: &str) -> Self {
        let base = PathBuf::from(format!("/tmp/sn-f0803-{}-{tag}", std::process::id()));
        let ws = base.join("ws");
        fs::create_dir_all(&ws).unwrap();
        Command::new("git")
            .args(["init", "-q"])
            .current_dir(&ws)
            .output()
            .unwrap();
        let state = StudioAppState::try_new_with_dialog_check(
            StudioServerConfig {
                workspace_root: ws,
                data_dir: base.join("data"),
                web_dir: None,
                hyperdive_bin: None,
                bearer_token: TOKEN.to_string(),
            },
            || false,
        )
        .unwrap();
        let app = build_studio_router(state.clone());
        Rig { base, state, app }
    }

    fn account(&self) {
        let mut vault = self.state.account_vault.lock().unwrap();
        vault
            .create_account(
                CreateAccountRequest {
                    slot_id: "work".into(),
                    label: "work".into(),
                    vendor: AccountVendor::Codex,
                    use_default_host_home: false,
                    custom_api: None,
                    api_key: None,
                },
                1,
            )
            .unwrap();
        let probe = vault
            .prepare_model_refresh("work", &OfficialCliInventory::discover(), None)
            .unwrap();
        let models = [DiscoveredModelEntry {
            model_id: "nova".into(),
            display_name: "Nova".into(),
            supported_efforts: vec![ReasoningEffort::High],
            default_effort: None,
            effort_model_ids: Default::default(),
        }];
        vault.store_models(&probe, &models, 2).unwrap();
    }

    async fn call(&self, method: &str, uri: &str, token: &str, body: Value) -> (StatusCode, Value) {
        let request = Request::builder()
            .method(method)
            .uri(uri)
            .header("authorization", format!("Bearer {token}"))
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        let resp = self.app.clone().oneshot(request).await.unwrap();
        let status = resp.status();
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    async fn post(&self, uri: &str, body: Value) -> (StatusCode, Value) {
        self.call("POST", uri, TOKEN, body).await
    }

    async fn status(&self) -> Value {
        self.call("GET", "/api/schedule", TOKEN, Value::Null)
            .await
            .1
    }

    fn data(&self, name: &str) -> PathBuf {
        self.base.join("data").join(name)
    }
}

// A local stand-in for the leaderboard: answers each request with the next reply and keeps the request text.
fn fake(replies: Vec<(u16, String)>) -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!(
        "http://127.0.0.1:{}/models",
        listener.local_addr().unwrap().port()
    );
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    std::thread::spawn(move || {
        for (code, body) in replies {
            let Ok((mut conn, _)) = listener.accept() else {
                return;
            };
            let mut head = Vec::new();
            let mut byte = [0u8; 1];
            while !head.ends_with(b"\r\n\r\n") && conn.read(&mut byte).unwrap_or(0) == 1 {
                head.push(byte[0]);
            }
            log.lock()
                .unwrap()
                .push(String::from_utf8_lossy(&head).into_owned());
            let _ = write!(
                conn,
                "HTTP/1.1 {code} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    (url, seen)
}

fn page(name: &str, more: bool) -> (u16, String) {
    let body = json!({"intelligence_index_version": 9, "pagination": {"has_more": more}, "data": [{
        "name": name, "slug": "x",
        "evaluations": {"artificial_analysis_intelligence_index": 40},
        "artificial_analysis_intelligence_index_cost": {"cost_per_task": {"total_cost": 2}},
        "performance_v3": {"mean_output_tokens_per_second": 100, "mean_time_to_first_answer_token_seconds": 1}}]});
    (200, body.to_string())
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_schedule_runtime_positive_fetches_with_the_users_key_and_picks() {
    let rig = Rig::new("pick");
    rig.account();
    let (url, seen) = fake(vec![page("Nova (High)", true), page("Other", false)]);
    assert!(set_test_endpoint(&rig.base.join("data"), &url));
    let (st, v) = rig
        .post("/api/schedule/preset", json!({"preset": "quality"}))
        .await;
    assert_eq!(
        (st, v["preset"].clone()),
        (StatusCode::OK, json!("quality"))
    );
    let (st, v) = rig.post("/api/schedule/key", json!({"api_key": KEY})).await;
    assert_eq!((st, v["has_key"].clone()), (StatusCode::OK, json!(true)));
    assert!(!v.to_string().contains(KEY), "the key is never sent back");
    let mode = fs::metadata(rig.data("schedule-ranking.key"))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600);
    let (st, v) = rig.post("/api/schedule/refresh", json!({})).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["index_version"], "9");
    assert_eq!(v["matched"][0]["model_id"], "nova");
    let requests = seen.lock().unwrap().clone();
    assert_eq!(requests.len(), 2);
    assert!(requests[0].starts_with("GET /models?page=1 "));
    assert!(requests[1].starts_with("GET /models?page=2 "));
    assert!(requests[0].contains(&format!("x-api-key: {KEY}")));
    let (_, v) = rig.post("/api/schedule/pick", json!({})).await;
    assert_eq!(v["pick"]["model_id"], "nova");
    assert_eq!(v["pick"]["seconds"], 11.0);
    // the preset and cache survive a restart
    let again = build_studio_router(rig.state.clone());
    drop(again);
    assert_eq!(rig.status().await["preset"], "quality");
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_schedule_runtime_negative_failures_keep_old_data_and_leak_nothing() {
    let rig = Rig::new("fail");
    assert!(
        !set_test_endpoint(&rig.base.join("data"), "http://example.com/x"),
        "the key can only be redirected to this computer"
    );
    let (st, v) = rig.post("/api/schedule/refresh", json!({})).await;
    assert_eq!(
        (st, v["error"].clone()),
        (StatusCode::BAD_REQUEST, json!("ranking_no_key"))
    );
    for bad in ["a\nurl = x", "quote\"d", "back\\slash"] {
        let (st, v) = rig.post("/api/schedule/key", json!({"api_key": bad})).await;
        assert_eq!(
            (st, v["error"].clone()),
            (StatusCode::BAD_REQUEST, json!("invalid_api_key")),
            "{bad:?}"
        );
    }
    let (url, _) = fake(vec![
        page("Nova", false),
        (401, "{}".into()),
        (429, "{}".into()),
        (200, "not json".into()),
    ]);
    assert!(set_test_endpoint(&rig.base.join("data"), &url));
    rig.post("/api/schedule/key", json!({"api_key": KEY})).await;
    assert_eq!(
        rig.post("/api/schedule/refresh", json!({})).await.0,
        StatusCode::OK
    );
    let kept = fs::read(rig.data("model-ranking.json")).unwrap();
    for code in [
        "ranking_key_rejected",
        "ranking_rate_limited",
        "ranking_bad_response",
    ] {
        let (st, v) = rig.post("/api/schedule/refresh", json!({})).await;
        assert_eq!(
            (st, v["error"].clone()),
            (StatusCode::BAD_GATEWAY, json!(code))
        );
        assert!(!v.to_string().contains(KEY));
        assert_eq!(fs::read(rig.data("model-ranking.json")).unwrap(), kept);
    }
    let (st, _) = rig
        .call(
            "GET",
            "/api/schedule",
            "wrong-token-wrong-token",
            Value::Null,
        )
        .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    let (st, v) = rig
        .post("/api/schedule/preset", json!({"preset": "cheap"}))
        .await;
    assert_eq!(
        (st, v["error"].clone()),
        (StatusCode::BAD_REQUEST, json!("invalid_preset"))
    );
    let (_, v) = rig.post("/api/schedule/key", json!({"api_key": ""})).await;
    assert_eq!(v["has_key"], false);
    assert!(!rig.data("schedule-ranking.key").exists());
    assert!(!rig.data("model-ranking.json").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_schedule_runtime_positive_refreshes_when_needed_and_skips_paid_routes() {
    let rig = Rig::new("auto");
    rig.account();
    rig.state
        .account_vault
        .lock()
        .unwrap()
        .create_account(
            CreateAccountRequest {
                slot_id: "paid".into(),
                label: "paid".into(),
                vendor: AccountVendor::CustomApi,
                use_default_host_home: false,
                custom_api: Some(CustomApiProfileConfig {
                    slot_id: "paid".into(),
                    dialect: CustomApiDialect::OpenAiCompat,
                    target_host: "api.openai.com".into(),
                    endpoint_url: "https://api.openai.com/v1/chat/completions".into(),
                    model_id: "nova".into(),
                }),
                api_key: Some("sk-test-paid-route".into()),
            },
            3,
        )
        .unwrap();
    let (url, seen) = fake(vec![page("Nova (High)", false), page("Nova (High)", false)]);
    assert!(set_test_endpoint(&rig.base.join("data"), &url));
    rig.post("/api/schedule/key", json!({"api_key": KEY})).await;
    rig.post("/api/schedule/preset", json!({"preset": "balanced"}))
        .await;
    assert!(
        seen.lock().unwrap().is_empty(),
        "saving settings stays offline"
    );
    rig.post("/api/schedule/pick", json!({})).await;
    for _ in 0..200 {
        if rig.data("model-ranking.json").exists() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    let (_, v) = rig.post("/api/schedule/pick", json!({})).await;
    assert_eq!(v["pick"]["account_slot"], "work", "{v}");
    // a wrongly started background refresh needs a moment to reach the server
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    assert_eq!(seen.lock().unwrap().len(), 1, "once a day at most");
    let listed = rig.status().await;
    let slots: Vec<_> = listed["matched"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["account_slot"].clone())
        .collect();
    assert_eq!(
        slots,
        [json!("work")],
        "the paid route is off under the default policy"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_schedule_runtime_positive_exposes_wire_model_ids_for_grouped_acp_efforts() {
    use std::collections::BTreeMap;

    let rig = Rig::new("grouped-acp");
    {
        let mut vault = rig.state.account_vault.lock().unwrap();
        vault
            .create_account(
                CreateAccountRequest {
                    slot_id: "agy-work".into(),
                    label: "AGY Work".into(),
                    vendor: AccountVendor::Antigravity,
                    use_default_host_home: false,
                    custom_api: None,
                    api_key: None,
                },
                10,
            )
            .unwrap();
        let probe = vault
            .prepare_model_refresh("agy-work", &OfficialCliInventory::discover(), None)
            .unwrap();
        let mut effort_model_ids = BTreeMap::new();
        effort_model_ids.insert("low".into(), "gemini-4-hydrogen-low".into());
        effort_model_ids.insert("xhigh".into(), "gemini-4-hydrogen-xhigh".into());
        let models = [DiscoveredModelEntry {
            model_id: "gemini-4-hydrogen-high".into(),
            display_name: "Gemini Hydrogen".into(),
            supported_efforts: vec![ReasoningEffort::Low, ReasoningEffort::XHigh],
            default_effort: Some(ReasoningEffort::XHigh),
            effort_model_ids,
        }];
        vault.store_models(&probe, &models, 11).unwrap();
    }
    let status = rig.status().await;
    let unmatched = status["unmatched"].as_array().expect("unmatched array");
    let pairs: Vec<(String, String)> = unmatched
        .iter()
        .filter(|m| m["account_slot"] == "agy-work")
        .map(|m| {
            (
                m["effort"].as_str().unwrap_or("").to_string(),
                m["model_id"].as_str().unwrap_or("").to_string(),
            )
        })
        .collect();
    assert_eq!(
        pairs,
        vec![
            ("low".to_string(), "gemini-4-hydrogen-low".to_string()),
            ("xhigh".to_string(), "gemini-4-hydrogen-xhigh".to_string()),
        ]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_schedule_runtime_positive_claude_builtin_catalog_and_peer_failover() {
    let rig = Rig::new("claude-and-failover");
    {
        let mut vault = rig.state.account_vault.lock().unwrap();
        vault
            .create_account(
                CreateAccountRequest {
                    slot_id: "claude-work".into(),
                    label: "Claude Work".into(),
                    vendor: AccountVendor::Claude,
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
                    slot_id: "ollama-a".into(),
                    label: "Ollama A".into(),
                    vendor: AccountVendor::CustomApi,
                    use_default_host_home: false,
                    custom_api: Some(CustomApiProfileConfig {
                        slot_id: "ollama-a".into(),
                        dialect: CustomApiDialect::OpenAiCompat,
                        target_host: "127.0.0.1".into(),
                        endpoint_url: "http://127.0.0.1:11434/v1/chat/completions".into(),
                        model_id: "llama3".into(),
                    }),
                    api_key: None,
                },
                2,
            )
            .unwrap();
        vault
            .create_account(
                CreateAccountRequest {
                    slot_id: "ollama-b".into(),
                    label: "Ollama B".into(),
                    vendor: AccountVendor::CustomApi,
                    use_default_host_home: false,
                    custom_api: Some(CustomApiProfileConfig {
                        slot_id: "ollama-b".into(),
                        dialect: CustomApiDialect::OpenAiCompat,
                        target_host: "127.0.0.1".into(),
                        endpoint_url: "http://127.0.0.1:11435/v1/chat/completions".into(),
                        model_id: "qwen2.5-coder".into(),
                    }),
                    api_key: None,
                },
                3,
            )
            .unwrap();
        vault
            .create_account(
                CreateAccountRequest {
                    slot_id: "paid-remote".into(),
                    label: "Paid Remote".into(),
                    vendor: AccountVendor::CustomApi,
                    use_default_host_home: false,
                    custom_api: Some(CustomApiProfileConfig {
                        slot_id: "paid-remote".into(),
                        dialect: CustomApiDialect::OpenAiCompat,
                        target_host: "api.openai.com".into(),
                        endpoint_url: "https://api.openai.com/v1/chat/completions".into(),
                        model_id: "gpt-4o".into(),
                    }),
                    api_key: Some("sk-paid-must-not-auto-route".into()),
                },
                4,
            )
            .unwrap();
    }

    // Claude account must appear in /api/schedule available models via built-in catalog fallback.
    let status = rig.status().await;
    let claude_models: Vec<String> = status["unmatched"]
        .as_array()
        .expect("unmatched array")
        .iter()
        .filter(|m| m["account_slot"] == "claude-work")
        .filter_map(|m| m["model_id"].as_str().map(str::to_string))
        .collect();
    assert!(
        claude_models.iter().any(|m| m == "claude-sonnet-4-5"),
        "Claude account must expose built-in catalog in schedule status: {claude_models:?}"
    );
    assert!(
        claude_models.iter().any(|m| m == "claude-opus-4-1"),
        "Claude account must expose claude-opus-4-1: {claude_models:?}"
    );

    // Auto-route selects an eligible local/official slot, and peer fallback skips the failed slot
    // without ever falling back to paid-remote under default SubscriptionOnly policy.
    let first = resolve_auto_route(&rig.state, ReasoningEffort::Medium, false)
        .expect("at least one local slot is eligible");
    assert_ne!(first.account_slot, "paid-remote");

    let second = select_fallback_peer_slot(
        &rig.state,
        &[first.account_slot.as_str()],
        ReasoningEffort::Medium,
        false,
    )
    .expect("peer slot should be selected after excluding first slot");
    assert_ne!(second.account_slot, first.account_slot);
    assert_ne!(second.account_slot, "paid-remote");

    // Excluding all non-paid slots returns None (never paid-remote!).
    let exhausted = select_fallback_peer_slot(
        &rig.state,
        &["claude-work", "ollama-a", "ollama-b"],
        ReasoningEffort::Medium,
        false,
    );
    assert!(
        exhausted.is_none(),
        "must not silently fall back to paid-remote: {exhausted:?}"
    );
}
