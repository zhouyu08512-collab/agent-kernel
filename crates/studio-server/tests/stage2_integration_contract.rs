use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use studio_kernel_rpc::loopback_rpc::LoopbackBindAddr;
use studio_server::studio_runtime::{
    build_studio_router, spawn_studio_server, StudioAppState, StudioServerConfig,
};
use tower::ServiceExt;

const TOKEN: &str = "stage2-integration-contract-token-987654";
static SEQ: AtomicU64 = AtomicU64::new(0);

fn unique_tmp_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = PathBuf::from(format!(
        "/tmp/sn-stage2-{tag}-{}-{nanos}-{seq}",
        std::process::id()
    ));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn init_git(ws: &std::path::Path) {
    for args in [
        &["init", "-q", "-b", "main"][..],
        &["config", "user.email", "stage2@studio-next.local"][..],
        &["config", "user.name", "Stage2"][..],
    ] {
        let out = Command::new("git")
            .args(args)
            .current_dir(ws)
            .output()
            .unwrap();
        assert!(out.status.success());
    }
    fs::write(
        ws.join("src_sample.rs"),
        "pub fn compute_total(x: i32) -> i32 { x + 1 }\n",
    )
    .unwrap();
    for args in [&["add", "-A"][..], &["commit", "-q", "-m", "init"][..]] {
        let out = Command::new("git")
            .args(args)
            .current_dir(ws)
            .output()
            .unwrap();
        assert!(out.status.success());
    }
}

async fn call_json(
    app: &axum::Router,
    method: &str,
    uri: &str,
    body: Value,
) -> (StatusCode, Value) {
    let raw = if body.is_null() {
        String::new()
    } else {
        body.to_string()
    };
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(method)
                .uri(uri)
                .header("authorization", format!("Bearer {TOKEN}"))
                .header("content-type", "application/json")
                .body(Body::from(raw))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = resp.status();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

#[tokio::test]
async fn contract_stage2_partner_prompt_injection_and_real_memory_export_decisions() {
    let base = unique_tmp_dir("partner-prompt");
    let ws = base.join("ws");
    fs::create_dir_all(&ws).unwrap();
    init_git(&ws);

    let captured_prompt = Arc::new(Mutex::new(String::new()));
    let captured_bg = Arc::clone(&captured_prompt);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            let mut buf = vec![0u8; 32768];
            let n = stream.read(&mut buf).unwrap_or(0);
            let req_text = String::from_utf8_lossy(&buf[..n]).to_string();
            *captured_bg.lock().unwrap() = req_text;
            let sse = format!(
                "data: {}\n\ndata: [DONE]\n\n",
                json!({
                    "model": "qwen2.5-local",
                    "choices": [{"delta": {"content": "收到，按你的决定推进。"}, "finish_reason": "stop"}]
                })
            );
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                sse.len(),
                sse
            );
            let _ = stream.write_all(resp.as_bytes());
        }
    });

    let state = StudioAppState::try_new(StudioServerConfig {
        workspace_root: ws.clone(),
        data_dir: base.join("data"),
        web_dir: None,
        hyperdive_bin: None,
        bearer_token: TOKEN.to_string(),
    })
    .unwrap();
    let app = build_studio_router(state.clone());

    // 0 decisions initially -> memory export should have 0 active_decisions (no hardcoded ADR-024 string).
    let (st0, exp0) = call_json(
        &app,
        "POST",
        "/api/memory/export",
        json!({"share_scope": "private_local_backup"}),
    )
    .await;
    assert_eq!(st0, StatusCode::OK, "{exp0}");
    assert_eq!(exp0["manifest"]["active_decisions_count"], 0, "{exp0}");
    assert_eq!(
        exp0["manifest"]["share_scope"], "private_local_backup",
        "{exp0}"
    );

    // Record real habit + decision via Partner APIs.
    let (st, _) = call_json(
        &app,
        "POST",
        "/api/partner/preferences",
        json!({"upsert_habit": ["language_style", "先给结论再给步骤"]}),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = call_json(
        &app,
        "POST",
        "/api/partner/decisions",
        json!({"decision_id": "dec-s2", "summary": "优先用轻量原生方案"}),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // Re-export -> real decision is exported!
    let (st1, exp1) = call_json(&app, "POST", "/api/memory/export", Value::Null).await;
    assert_eq!(st1, StatusCode::OK, "{exp1}");
    assert_eq!(exp1["manifest"]["active_decisions_count"], 1, "{exp1}");

    // Register local loopback custom API slot and send a chat turn.
    let (st, acc) = call_json(
        &app,
        "POST",
        "/api/accounts",
        json!({
            "slot_id": "local-stage2",
            "label": "Local Stage2",
            "vendor": "custom_api",
            "dialect": "openai_compat",
            "endpoint_url": format!("http://127.0.0.1:{port}/v1/chat/completions"),
            "target_host": "127.0.0.1",
            "model_id": "qwen2.5-local"
        }),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{acc}");

    let (st, chat) = call_json(
        &app,
        "POST",
        "/api/chat/send",
        json!({
            "text": "帮我把手机视频字幕显示不全的问题整理一下",
            "provider": "custom_api",
            "account_slot": "local-stage2",
            "model_id": "qwen2.5-local",
            "assist": {
                "recommend_workflow": true,
                "convert_to_professional_spec": true,
                "guided_clarification": true,
                "execute_verbatim": false
            }
        }),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{chat}");
    let sent = captured_prompt.lock().unwrap().clone();
    assert!(
        sent.contains("[USER_HABITS]") && sent.contains("先给结论再给步骤"),
        "expected injected user habits in prompt: {sent}"
    );
    assert!(
        sent.contains("[ACTIVE_DECISIONS") && sent.contains("优先用轻量原生方案"),
        "expected injected active decisions in prompt: {sent}"
    );
    assert!(
        sent.contains("[ROLE_GUIDANCE role=partner]"),
        "expected partner default guidance in prompt: {sent}"
    );

    let _ = fs::remove_dir_all(&base);
}

#[tokio::test]
async fn contract_stage2_interactive_pty_raw_input_preview_dev_url_review_advisory_and_lease_alias()
{
    let base = unique_tmp_dir("glue");
    let ws = base.join("ws");
    fs::create_dir_all(&ws).unwrap();
    init_git(&ws);

    let state = StudioAppState::try_new(StudioServerConfig {
        workspace_root: ws.clone(),
        data_dir: base.join("data"),
        web_dir: None,
        hyperdive_bin: None,
        bearer_token: TOKEN.to_string(),
    })
    .unwrap();
    let handle = spawn_studio_server(
        LoopbackBindAddr::try_new("127.0.0.1:0".parse().unwrap()).unwrap(),
        state.clone(),
    )
    .await
    .unwrap();
    let app = build_studio_router(state.clone());

    // 1. Preview dev-url GET -> POST -> GET -> clear -> reject non-loopback & control port.
    let (st, g0) = call_json(&app, "GET", "/api/preview/dev-url", Value::Null).await;
    assert_eq!(st, StatusCode::OK, "{g0}");
    assert!(g0["url"].is_null(), "{g0}");

    let (st, p1) = call_json(
        &app,
        "POST",
        "/api/preview/dev-url",
        json!({"url": "http://127.0.0.1:5173/app"}),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{p1}");
    assert_eq!(p1["url"], "http://127.0.0.1:5173/app");

    let (st, g1) = call_json(&app, "GET", "/api/preview/dev-url", Value::Null).await;
    assert_eq!(st, StatusCode::OK, "{g1}");
    assert_eq!(g1["url"], "http://127.0.0.1:5173/app");

    let (st, cleared) = call_json(&app, "POST", "/api/preview/dev-url", json!({"url": ""})).await;
    assert_eq!(st, StatusCode::OK, "{cleared}");
    assert_eq!(cleared["url"], "");

    let (st, bad_ctrl) = call_json(
        &app,
        "POST",
        "/api/preview/dev-url",
        json!({"url": format!("http://127.0.0.1:{}/", handle.local_addr.port())}),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN, "{bad_ctrl}");

    let (st, bad_scheme) = call_json(
        &app,
        "POST",
        "/api/preview/dev-url",
        json!({"url": "https://example.com/"}),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{bad_scheme}");

    let (st, bad_remote) = call_json(
        &app,
        "POST",
        "/api/preview/dev-url",
        json!({"url": "http://example.com:5173/"}),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN, "{bad_remote}");

    // 2. Interactive PTY spawn + raw human input.
    let (st, spawned) =
        call_json(&app, "POST", "/api/pty/spawn", json!({"interactive": true})).await;
    assert_eq!(st, StatusCode::OK, "{spawned}");
    let sid = spawned["session"]["session_id"]
        .as_str()
        .unwrap()
        .to_string();
    let (st, raw_ok) = call_json(
        &app,
        "POST",
        "/api/pty/raw-input",
        json!({"session_id": sid, "data": "echo stage2_raw_ok\n"}),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{raw_ok}");
    let mut saw_marker = false;
    for _ in 0..25 {
        tokio::time::sleep(Duration::from_millis(80)).await;
        let (_, read) = call_json(
            &app,
            "GET",
            &format!("/api/pty/read?session_id={sid}&after_seq=0"),
            Value::Null,
        )
        .await;
        if read.to_string().contains("stage2_raw_ok") {
            saw_marker = true;
            break;
        }
    }
    assert!(saw_marker, "interactive PTY should echo raw human input");

    // 3. Review verify same-vendor advisory opt-in vs strict rejection by default.
    let same_vendor_finding = json!({
        "finding_id": "f-1",
        "file_path": "src_sample.rs",
        "line_number": 1,
        "quoted_source_line": "pub fn compute_total(x: i32) -> i32 { x + 1 }",
        "severity": "major",
        "message": "overflow check",
        "reviewer_vendor": "openai"
    });
    let (st, strict_reject) = call_json(
        &app,
        "POST",
        "/api/review/verify",
        json!({
            "author_vendor": "openai",
            "changed_prod_lines": 500,
            "touches_security_or_seam": true,
            "findings": [same_vendor_finding.clone()]
        }),
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT, "{strict_reject}");

    let (st, advisory_ok) = call_json(
        &app,
        "POST",
        "/api/review/verify",
        json!({
            "author_vendor": "openai",
            "changed_prod_lines": 500,
            "touches_security_or_seam": true,
            "allow_same_vendor_advisory": true,
            "findings": [same_vendor_finding]
        }),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{advisory_ok}");
    assert_eq!(advisory_ok["same_vendor_advisory"], true, "{advisory_ok}");
    assert_eq!(
        advisory_ok["advisory_stamp"], "same_vendor_advisory:openai",
        "{advisory_ok}"
    );

    // 4. Session lease `active` alias (frontend compatibility) grants & revokes cleanly.
    let (st, granted) = call_json(
        &app,
        "POST",
        "/api/hyperdive/session-lease",
        json!({"active": true}),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{granted}");
    assert_eq!(granted["active"], true, "{granted}");
    let (st, revoked) = call_json(
        &app,
        "POST",
        "/api/hyperdive/session-lease",
        json!({"active": false}),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{revoked}");
    assert_eq!(revoked["active"], false, "{revoked}");

    // 5. Third-party CustomApi account registers validated host in kernel_store allowlist.
    let (st, created) = call_json(
        &app,
        "POST",
        "/api/accounts",
        json!({
            "slot_id": "openrouter-s2",
            "label": "OpenRouter",
            "vendor": "custom_api",
            "dialect": "openai_compat",
            "endpoint_url": "https://openrouter.ai/api/v1/chat/completions",
            "target_host": "openrouter.ai",
            "model_id": "anthropic/claude-sonnet-4",
            "api_key": "sk-or-test-value"
        }),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{created}");
    {
        let mut store = state.kernel_store.lock().unwrap();
        let rcpt = store.record_egress_before_send(
            "custom_api_models",
            "openrouter.ai",
            "https://openrouter.ai/api/v1/models",
            &std::collections::BTreeMap::new(),
            1,
        );
        assert!(
            rcpt.is_ok(),
            "user-configured validated host should be allowlisted: {rcpt:?}"
        );
    }

    handle.shutdown();
    let _ = fs::remove_dir_all(&base);
}
