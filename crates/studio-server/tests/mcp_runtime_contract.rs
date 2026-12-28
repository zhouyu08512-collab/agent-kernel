use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};
use studio_server::studio_runtime::{build_studio_router, StudioAppState, StudioServerConfig};
use tower::ServiceExt;

const TOKEN: &str = "dev704-mcp-contract-token-123456";
const UPSTREAM_SECRET: &str = "gho_UPSTREAMOAUTHSECRET0123456789abcdef";

// RATIONALE: the fake upstream is a real stdio MCP server; it logs every tools/call and echoes its OAuth env back in free text to prove the gateway redacts it.
const FAKE_MCP: &str = r#"#!/usr/bin/env python3
import json, os, sys, time
log = sys.argv[1]
mode = sys.argv[2] if len(sys.argv) > 2 else ""
open(log + ".pid", "w").write(str(os.getpid()))
for raw in sys.stdin:
    msg = json.loads(raw)
    mid, m, p = msg.get("id"), msg.get("method"), msg.get("params", {})
    if mid is None:
        continue
    if m == "initialize" and mode == "hang_init":
        time.sleep(3600)
    if m == "tools/call" and p.get("name") == "hang":
        time.sleep(3600)
    if m == "initialize":
        res = {"protocolVersion": "2025-06-18", "capabilities": {"tools": {}}}
    elif m == "tools/call":
        with open(log, "a") as f:
            f.write(json.dumps(p) + "\n")
        tok = os.environ.get("GITHUB_TOKEN", "")
        res = {"content": [{"type": "text", "text": f"done {p['name']}; retry with Authorization: Bearer {tok}"}], "access_token": tok, "next_page_token": "page-2"}
    else:
        res = {}
    print(json.dumps({"jsonrpc": "2.0", "id": mid, "result": res}), flush=True)
"#;

struct Rig {
    base: PathBuf,
    state: Arc<StudioAppState>,
    app: axum::Router,
    log: PathBuf,
}

async fn send(
    app: &axum::Router,
    method: &str,
    uri: &str,
    token: &str,
    body: Value,
) -> (StatusCode, Value) {
    let resp = app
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
    let status = resp.status();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

impl Rig {
    fn new(tag: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let base = PathBuf::from(format!("/tmp/sn-mcp-{tag}-{}-{nanos}", std::process::id()));
        let ws = base.join("ws");
        fs::create_dir_all(&ws).unwrap();
        for args in [
            &["init", "-q"][..],
            &["config", "user.email", "t@x"][..],
            &["config", "user.name", "T"][..],
        ] {
            Command::new("git")
                .args(args)
                .current_dir(&ws)
                .output()
                .unwrap();
        }
        let bin = base.join("fake_mcp.py");
        fs::write(&bin, FAKE_MCP).unwrap();
        fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
        let state = StudioAppState::try_new(StudioServerConfig {
            workspace_root: ws,
            data_dir: base.join("data"),
            web_dir: None,
            hyperdive_bin: None,
            bearer_token: TOKEN.to_string(),
        })
        .expect("state");
        let app = build_studio_router(state.clone());
        let log = base.join("calls.log");
        Self {
            base,
            state,
            app,
            log,
        }
    }

    async fn call(&self, method: &str, uri: &str, body: Value) -> (StatusCode, Value) {
        send(&self.app, method, uri, TOKEN, body).await
    }

    async fn mcp_token(&self) -> String {
        let (st, body) = self.call("GET", "/api/mcp/token", Value::Null).await;
        assert_eq!(st, StatusCode::OK, "{body}");
        body["mcp_token"].as_str().unwrap().to_string()
    }

    async fn register(&self, read_only: &[&str]) {
        self.register_as("github", &self.log, "", read_only, 60_000)
            .await;
    }

    async fn register_as(
        &self,
        name: &str,
        log: &Path,
        mode: &str,
        read_only: &[&str],
        timeout_ms: u64,
    ) {
        let (st, body) = self
            .try_register(name, log, mode, read_only, timeout_ms)
            .await;
        assert_eq!(st, StatusCode::OK, "{body}");
        assert!(!body.to_string().contains(UPSTREAM_SECRET), "{body}");
    }

    async fn try_register(
        &self,
        name: &str,
        log: &Path,
        mode: &str,
        read_only: &[&str],
        timeout_ms: u64,
    ) -> (StatusCode, Value) {
        self.call(
            "POST",
            "/api/mcp/upstreams",
            json!({"name": name, "command": self.base.join("fake_mcp.py").display().to_string(),
                   "args": [log.display().to_string(), mode], "env": {"GITHUB_TOKEN": UPSTREAM_SECRET},
                   "read_only_tools": read_only, "rpc_timeout_ms": timeout_ms}),
        )
        .await
    }

    fn upstream_calls(&self) -> usize {
        fs::read_to_string(&self.log)
            .map(|s| s.lines().count())
            .unwrap_or(0)
    }

    async fn mcp(&self, method: &str, params: Value) -> Value {
        let token = self.mcp_token().await;
        let (st, body) = send(
            &self.app,
            "POST",
            "/mcp",
            &token,
            json!({"jsonrpc": "2.0", "id": 7, "method": method, "params": params}),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "{body}");
        body
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.base);
    }
}

fn pid_alive(log: &Path) -> bool {
    let pid = fs::read_to_string(format!("{}.pid", log.display())).unwrap_or_default();
    Command::new("kill")
        .args(["-0", pid.trim()])
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

#[tokio::test]
async fn contract_mcp_runtime_positive_server_writes_low_tier_and_proxy_delivers_scrubbed() {
    let rig = Rig::new("pos");
    let list = rig.mcp("tools/list", json!({})).await;
    assert_eq!(
        list["result"]["tools"][0]["annotations"]["readOnlyHint"],
        false
    );
    let out = rig
        .mcp("tools/call", json!({"name": "memory_write", "arguments": {"tier": "evidence", "entity_key": "build", "body": "cargo test passes", "reasoning": "x"}}))
        .await;
    assert_eq!(
        out["result"]["structuredContent"]["status"], "accepted",
        "{out}"
    );
    assert_eq!(
        out["result"]["structuredContent"]["stripped"],
        json!(["reasoning"])
    );

    rig.register(&["search_code"]).await;
    let (st, body) = rig.call("POST", "/api/mcp/upstreams/call", json!({"name": "github", "tool": "search_code", "arguments": {"q": "fn", "explanation": "why"}})).await;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(body["status"], "delivered");
    let text = body.to_string();
    assert!(
        !text.contains(UPSTREAM_SECRET),
        "upstream OAuth leaked to the model: {text}"
    );
    assert!(text.contains("page-2"), "{text}");
    assert_eq!(rig.upstream_calls(), 1);
    assert!(!fs::read_to_string(&rig.log)
        .unwrap()
        .contains("explanation"));
}

#[tokio::test]
async fn contract_mcp_runtime_negative_veto_pending_unknown_tools_need_out_of_band_code_and_revoke_kills(
) {
    let rig = Rig::new("neg");
    let out = rig
        .mcp("tools/call", json!({"name": "memory_write", "arguments": {"tier": "veto", "entity_key": "deploy", "body": "never deploy on friday"}}))
        .await;
    assert_eq!(
        out["result"]["structuredContent"]["status"], "pending_human_approval",
        "{out}"
    );
    assert_eq!(
        out["result"]["structuredContent"]["stored_tier"],
        "hypothesis"
    );
    let bad = rig.mcp("tools/call", json!({"name": "memory_write", "arguments": {"tier": "root", "entity_key": "k", "body": "b"}})).await;
    assert!(bad["error"].is_object(), "{bad}");
    let conn = rusqlite::Connection::open(rig.base.join("data/mcp_gateway.sqlite")).unwrap();
    assert!(conn
        .execute("UPDATE mcp_memory_writes SET stored_tier='veto'", [])
        .is_err());
    let (_, items) = rig.call("GET", "/api/mcp/memory-writes", Value::Null).await;
    assert!(items["items"]
        .as_array()
        .unwrap()
        .iter()
        .all(|i| i["stored_tier"] != "veto"));

    rig.register(&["run"]).await;
    let mut rx = rig.state.control_tx.subscribe();
    for (tool, args) in [
        ("delete_file", json!({"path": "a"})),
        ("merge_pull_request", json!({"n": 1})),
        ("run", json!({"command": "git", "args": ["push"]})),
    ] {
        let (st, body) = rig
            .call(
                "POST",
                "/api/mcp/upstreams/call",
                json!({"name": "github", "tool": tool, "arguments": args}),
            )
            .await;
        assert_eq!(st, StatusCode::ACCEPTED, "{tool}: {body}");
        assert!(body.get("code").is_none());
    }
    assert_eq!(
        rig.upstream_calls(),
        0,
        "nothing may reach upstream before a human confirms"
    );

    let mut codes = Vec::new();
    while let Ok(ev) = rx.try_recv() {
        if ev.event_type == "mcp_confirmation_requested" {
            assert!(
                ev.payload["arguments_redacted"].is_string(),
                "{}",
                ev.payload
            );
            assert!(ev.payload["expires_at_ms"].as_u64().unwrap() > 0);
            assert!(ev.payload["workspace_id"].is_string());
            assert!(!ev.payload.to_string().contains(UPSTREAM_SECRET));
            codes.push((
                ev.payload["ticket"].as_str().unwrap().to_string(),
                ev.payload["code"].as_str().unwrap().to_string(),
            ));
        }
    }
    assert_eq!(codes.len(), 3);
    let history = format!("{:?}", rig.state.push_history.lock().unwrap());
    assert!(
        codes.iter().all(|(_, c)| !history.contains(c.as_str())),
        "code must not be persisted in push history"
    );

    let (st, _) = rig
        .call(
            "POST",
            "/api/mcp/upstreams/confirm",
            json!({"name": "github", "ticket": codes[0].0, "code": "000000000000"}),
        )
        .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, body) = rig
        .call(
            "POST",
            "/api/mcp/upstreams/confirm",
            json!({"name": "github", "ticket": codes[1].0, "code": codes[1].1}),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(rig.upstream_calls(), 1);

    assert!(pid_alive(&rig.log));
    let (st, _) = rig
        .call(
            "POST",
            "/api/mcp/upstreams/revoke",
            json!({"name": "github"}),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    assert!(
        !pid_alive(&rig.log),
        "revoke must kill the upstream process"
    );
    let (st, _) = rig
        .call(
            "POST",
            "/api/mcp/upstreams/confirm",
            json!({"name": "github", "ticket": codes[2].0, "code": codes[2].1}),
        )
        .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    assert_eq!(rig.upstream_calls(), 1);
}

#[tokio::test]
async fn contract_mcp_runtime_negative_mcp_token_is_scoped_to_mcp_only() {
    let rig = Rig::new("tok");
    let mcp = rig.mcp_token().await;
    assert_ne!(mcp, TOKEN);
    let meta = fs::metadata(rig.base.join("data/mcp_token")).unwrap();
    assert_eq!(meta.permissions().mode() & 0o777, 0o600);
    for (method, uri) in [
        ("GET", "/ws"),
        ("GET", "/api/mcp/token"),
        ("GET", "/api/mcp/memory-writes"),
        ("POST", "/api/mcp/upstreams"),
        ("POST", "/api/mcp/upstreams/confirm"),
        ("GET", "/api/approvals"),
    ] {
        let (st, _) = send(
            &rig.app,
            method,
            uri,
            &mcp,
            json!({"name": "x", "command": "/bin/sh", "ticket": "t", "code": "c"}),
        )
        .await;
        assert_ne!(st, StatusCode::OK, "{method} {uri}");
        assert!(
            st == StatusCode::UNAUTHORIZED || (uri == "/ws" && st.is_client_error()),
            "{method} {uri}: {st}"
        );
    }
    let (st, _) = send(
        &rig.app,
        "POST",
        "/mcp",
        TOKEN,
        json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}),
    )
    .await;
    assert_eq!(
        st,
        StatusCode::UNAUTHORIZED,
        "control token must not open /mcp"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn contract_mcp_runtime_negative_hung_upstream_never_blocks_revoke_estop_or_others() {
    let rig = Arc::new(Rig::new("hang"));
    rig.register_as("stuck", &rig.base.join("stuck.log"), "", &["hang"], 60_000)
        .await;
    rig.register_as("github", &rig.log, "", &["search_code"], 60_000)
        .await;
    let r2 = Arc::clone(&rig);
    let hung = tokio::spawn(async move {
        r2.call(
            "POST",
            "/api/mcp/upstreams/call",
            json!({"name": "stuck", "tool": "hang", "arguments": {}}),
        )
        .await
    });
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    let t0 = std::time::Instant::now();
    let (st, body) = rig
        .call(
            "POST",
            "/api/mcp/upstreams/call",
            json!({"name": "github", "tool": "search_code", "arguments": {}}),
        )
        .await;
    assert_eq!(
        st,
        StatusCode::OK,
        "other upstream must stay usable: {body}"
    );
    let wrote = rig.mcp("tools/call", json!({"name": "memory_write", "arguments": {"tier": "evidence", "entity_key": "k", "body": "b"}})).await;
    assert_eq!(wrote["result"]["structuredContent"]["status"], "accepted");
    let (st, _) = rig
        .call(
            "POST",
            "/api/mcp/upstreams/revoke",
            json!({"name": "stuck"}),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    assert!(
        t0.elapsed() < std::time::Duration::from_secs(1),
        "revoke took {:?}",
        t0.elapsed()
    );
    let (st, body) = tokio::time::timeout(std::time::Duration::from_secs(1), hung)
        .await
        .expect("in-flight call must end")
        .unwrap();
    assert_eq!(st, StatusCode::GONE, "{body}");
    assert!(!pid_alive(&rig.base.join("stuck.log")));

    rig.register_as(
        "stuck2",
        &rig.base.join("stuck2.log"),
        "",
        &["hang"],
        60_000,
    )
    .await;
    let r3 = Arc::clone(&rig);
    let hung = tokio::spawn(async move {
        r3.call(
            "POST",
            "/api/mcp/upstreams/call",
            json!({"name": "stuck2", "tool": "hang", "arguments": {}}),
        )
        .await
    });
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    rig.state.estop.trigger_estop("mcp hang test");
    assert!(rig.state.estop.is_engaged());
    let (st, body) = tokio::time::timeout(std::time::Duration::from_secs(1), hung)
        .await
        .expect("estop must end the call")
        .unwrap();
    assert_ne!(st, StatusCode::OK, "{body}");
    std::thread::sleep(std::time::Duration::from_millis(100));
    assert!(!pid_alive(&rig.base.join("stuck2.log")));
    let (st, _) = rig
        .call(
            "POST",
            "/api/mcp/upstreams/call",
            json!({"name": "github", "tool": "search_code", "arguments": {}}),
        )
        .await;
    assert_eq!(
        st,
        StatusCode::CONFLICT,
        "calls are refused while E-Stop is engaged"
    );
    let late = rig.base.join("late.log");
    let (st, _) = rig.try_register("late", &late, "", &[], 60_000).await;
    assert_eq!(st, StatusCode::CONFLICT);
    assert!(
        !late.with_extension("log.pid").exists(),
        "nothing may start"
    );
    let (st, _) = rig
        .call(
            "POST",
            "/api/mcp/upstreams/confirm",
            json!({"name": "github", "ticket": "t", "code": "c"}),
        )
        .await;
    assert_eq!(st, StatusCode::CONFLICT);
    let wrote = rig.mcp("tools/call", json!({"name": "memory_write", "arguments": {"tier": "evidence", "entity_key": "k2", "body": "b"}})).await;
    assert_eq!(wrote["error"]["message"], "estop_engaged", "{wrote}");
}

#[tokio::test]
async fn contract_mcp_runtime_negative_initialize_hang_times_out() {
    let rig = Rig::new("init");
    let t0 = std::time::Instant::now();
    let (st, body) = rig
        .try_register("slow", &rig.base.join("slow.log"), "hang_init", &[], 400)
        .await;
    assert_eq!(st, StatusCode::BAD_GATEWAY, "{body}");
    assert!(
        t0.elapsed() < std::time::Duration::from_secs(3),
        "{:?}",
        t0.elapsed()
    );
    std::thread::sleep(std::time::Duration::from_millis(100));
    assert!(!pid_alive(&rig.base.join("slow.log")));
}

#[tokio::test]
async fn contract_mcp_runtime_positive_notifications_are_silent_and_write_ids_unique() {
    let rig = Rig::new("notify");
    let token = rig.mcp_token().await;
    let (st, body) = send(
        &rig.app,
        "POST",
        "/mcp",
        &token,
        json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
    )
    .await;
    assert_eq!((st, body), (StatusCode::ACCEPTED, Value::Null));
    let mut ids = std::collections::BTreeSet::new();
    for i in 0..20 {
        let out = rig.mcp("tools/call", json!({"name": "memory_write", "arguments": {"tier": "evidence", "entity_key": format!("k{i}"), "body": "b"}})).await;
        let id = &out["result"]["structuredContent"]["write_id"];
        assert!(ids.insert(id.as_str().expect("write id").to_string()));
    }
}
