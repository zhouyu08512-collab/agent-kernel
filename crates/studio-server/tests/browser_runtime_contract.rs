use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::Router;
use http_body_util::BodyExt;
use serde_json::{json, Value};
use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread;
use studio_glacier::process_supervisor::is_process_group_dead_esrch;
use studio_server::studio_runtime::{build_studio_router, StudioAppState, StudioServerConfig};
use tower::ServiceExt;

const TOKEN: &str = "studio-dev704-contract-token-123456";
static SEQ: AtomicU64 = AtomicU64::new(0);

fn serve_page() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let mut buf = [0u8; 4096];
            if stream.read(&mut buf).unwrap_or(0) == 0 {
                continue;
            }
            let body = "<title>T</title><h1>Hi</h1><button onclick=\"document.title='done'\">Go</button><input type=password aria-label=pw>";
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    format!("http://127.0.0.1:{port}/")
}

struct Harness {
    base: PathBuf,
    state: Arc<StudioAppState>,
    app: Router,
}

impl Harness {
    fn new(tag: &str) -> Self {
        Self::watching(tag, || false)
    }

    fn watching(tag: &str, system_dialog_open: fn() -> bool) -> Self {
        let base = PathBuf::from(format!(
            "/tmp/sn-br-{tag}-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&base);
        let ws = base.join("ws");
        fs::create_dir_all(&ws).unwrap();
        for args in [
            &["init", "-q", "-b", "main"][..],
            &["config", "user.email", "t@studio-next.local"],
            &["config", "user.name", "T"],
            &["commit", "-q", "--allow-empty", "-m", "init"],
        ] {
            let out = Command::new("git").args(args).current_dir(&ws).output();
            assert!(out.unwrap().status.success());
        }
        let config = StudioServerConfig {
            workspace_root: ws,
            data_dir: base.join("data"),
            web_dir: None,
            hyperdive_bin: None,
            bearer_token: TOKEN.to_string(),
        };
        let state =
            StudioAppState::try_new_with_dialog_check(config, system_dialog_open).expect("state");
        let app = build_studio_router(state.clone());
        Self { base, state, app }
    }

    async fn call(&self, method: &str, uri: &str, body: Value) -> (StatusCode, Value) {
        let request = Request::builder()
            .method(method)
            .uri(uri)
            .header("authorization", format!("Bearer {TOKEN}"))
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

    async fn post(&self, op: &str, body: Value) -> (StatusCode, Value) {
        self.call("POST", &format!("/api/browser/{op}"), body).await
    }

    async fn mode(&self, mode: &str) {
        let thread = self.state.active_thread_id.lock().unwrap().clone();
        let (status, body) = self
            .call(
                "POST",
                &format!("/api/threads/{thread}/permission-mode"),
                json!({"permission_mode": mode}),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        self.state.browser.close();
        let _ = fs::remove_dir_all(&self.base);
    }
}

fn text(v: &Value) -> String {
    v.as_str().expect("string").to_string()
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_browser_runtime_positive_auto_mode_drives_page_and_estop_recovers() {
    let h = Harness::new("auto");
    h.mode("auto").await;
    let url = serve_page();
    let (status, open) = h.post("launch", json!({"url": url})).await;
    assert_eq!(status, StatusCode::OK, "{open}");
    let hand = text(&open["tokens"]["interact"]);
    let admin = text(&open["tokens"]["admin"]);

    let (_, status_body) = h.call("GET", "/api/browser/status", json!({})).await;
    assert_eq!(status_body["browser"]["active"], true);
    assert!(!status_body.to_string().contains(&admin));

    let (_, snap) = h
        .post(
            "snapshot",
            json!({"browser_token": hand, "screenshot": true}),
        )
        .await;
    assert_eq!(snap["snapshot"]["elements"][0]["ref_id"], "@e1");
    assert!(snap["screenshot_png_base64"].as_str().unwrap().len() > 100);
    let id = text(&snap["snapshot"]["snapshot_id"]);
    let act = |r: &str, action: &str| json!({"browser_token": hand, "snapshot_id": id, "ref": r, "action": action, "value": "x"});
    let (status, clicked) = h.post("interact", act("@e1", "click")).await;
    assert_eq!(
        (status, &clicked["page"]["title"]),
        (StatusCode::OK, &json!("done"))
    );
    let (status, refused) = h.post("interact", act("@e2", "fill")).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(refused["error"], "browser_human_required");

    let check = json!({"browser_token": hand, "only_if_ui_changed": true});
    let (_, skipped) = h.post("verify", check).await;
    assert_eq!(skipped["result"]["level"], "L0");
    fs::write(h.base.join("ws/a.css"), "a{}").unwrap();
    let check = json!({"browser_token": hand, "only_if_ui_changed": true});
    let (_, first) = h.post("verify", check).await;
    assert_eq!(first["result"]["verdict"], "baseline_saved");

    let (_, shrunk) = h.post("scope", json!({"browser_token": admin})).await;
    assert_eq!(shrunk["revoked"], 1);
    let (status, denied) = h.post("interact", act("@e1", "click")).await;
    assert_eq!(
        (status, text(&denied["error"])),
        (StatusCode::FORBIDDEN, "browser_token_invalid".to_string())
    );

    let pgid = h.state.browser.process_group().unwrap();
    h.state.estop.trigger_estop("browser_guard");
    assert!(h.state.estop.is_engaged());
    for _ in 0..100 {
        if is_process_group_dead_esrch(pgid) {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(is_process_group_dead_esrch(pgid));
    let (status, blocked) = h.post("launch", json!({"url": url})).await;
    assert_eq!(
        (status, text(&blocked["error"])),
        (StatusCode::CONFLICT, "estop_engaged".to_string())
    );
    let code = h.state.estop.issue_reset_code().unwrap();
    h.state.estop.human_reset(&code).unwrap();
    assert!(!h.state.estop.is_engaged());
    let (status, again) = h.post("launch", json!({"url": url})).await;
    assert_eq!(status, StatusCode::OK, "{again}");
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_browser_runtime_negative_plan_ask_auth_and_thread_boundaries_hold() {
    let h = Harness::new("gate");
    let url = serve_page();
    h.mode("plan").await;
    let (status, body) = h.post("launch", json!({"url": url})).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert!(h.state.browser.process_group().is_none());

    h.mode("ask").await;
    let (status, asked) = h.post("launch", json!({"url": url})).await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert!(h.state.browser.process_group().is_none());
    let approval = text(&asked["approval"]["approval_id"]);
    let (status, _) = h
        .call(
            "POST",
            &format!("/api/approvals/{approval}/allow_once"),
            json!({}),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let (status, swapped) = h
        .post(
            "launch",
            json!({"url": format!("{url}other"), "approval_id": approval}),
        )
        .await;
    assert_ne!(status, StatusCode::OK, "{swapped}");
    assert!(h.state.browser.process_group().is_none());
    let (status, open) = h
        .post("launch", json!({"url": url, "approval_id": approval}))
        .await;
    assert_eq!(status, StatusCode::OK, "{open}");

    let reader = text(&open["tokens"]["read_only"]);
    let read = json!({"browser_token": reader});
    assert_eq!(h.post("snapshot", read.clone()).await.0, StatusCode::OK);
    let own = h.state.active_thread_id.lock().unwrap().clone();
    *h.state.active_thread_id.lock().unwrap() = "another".to_string();
    let (status, other) = h.post("snapshot", read.clone()).await;
    assert_eq!(
        (status, text(&other["error"])),
        (StatusCode::CONFLICT, "browser_other_thread".to_string())
    );
    *h.state.active_thread_id.lock().unwrap() = own;

    for bad in ["file:///etc/passwd", "http://a:b@c/"] {
        let (status, _) = h.post("launch", json!({"url": bad})).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }
    let anonymous = Request::builder()
        .method("POST")
        .uri("/api/browser/close")
        .body(Body::empty())
        .unwrap();
    let resp = h.app.clone().oneshot(anonymous).await.unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
    let (_, closed) = h.post("close", json!({})).await;
    assert_eq!(closed["clean"], true);
    assert_eq!(
        h.post("snapshot", read).await.1["error"],
        "browser_not_running"
    );
}

static DIALOG: AtomicBool = AtomicBool::new(false);

#[tokio::test(flavor = "multi_thread")]
async fn contract_browser_runtime_negative_password_dialog_stops_and_refuses_the_browser() {
    let h = Harness::watching("dialog", || DIALOG.load(Ordering::SeqCst));
    h.mode("auto").await;
    let url = serve_page();
    let (status, open) = h.post("launch", json!({"url": url})).await;
    assert_eq!(status, StatusCode::OK, "{open}");
    let pgid = h.state.browser.process_group().unwrap();

    DIALOG.store(true, Ordering::SeqCst);
    for _ in 0..100 {
        if is_process_group_dead_esrch(pgid) {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(is_process_group_dead_esrch(pgid));
    let (status, refused) = h.post("launch", json!({"url": url})).await;
    assert_eq!(
        (status, text(&refused["error"])),
        (StatusCode::CONFLICT, "browser_system_dialog".to_string())
    );

    DIALOG.store(false, Ordering::SeqCst);
    let (status, again) = h.post("launch", json!({"url": url})).await;
    assert_eq!(status, StatusCode::OK, "{again}");
}
