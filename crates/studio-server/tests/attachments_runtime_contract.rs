use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use studio_seams::TurnChannel;
use studio_server::studio_runtime::{
    build_studio_router, ActiveTurnControl, StudioAppState, StudioServerConfig,
};
use tower::ServiceExt;

const TOKEN: &str = "dev706-attach-contract-token-1234";

// RATIONALE: the fake Codex logs every turn/start input array under the workspace .git, so tests can see exactly which image paths reached the model.
const FAKE_CODEX: &str = r#"#!/usr/bin/env python3
import json, os, sys
def out(o): print(json.dumps(o), flush=True)
def note(m, p): out({"jsonrpc":"2.0","method":m,"params":p})
for raw in sys.stdin:
    msg = json.loads(raw)
    mid, m, p = msg.get("id"), msg.get("method"), msg.get("params", {})
    if m == "initialize":
        out({"jsonrpc":"2.0","id":mid,"result":{}})
    elif m == "thread/start":
        out({"jsonrpc":"2.0","id":mid,"result":{"thread":{"id":f"t-{os.getpid()}"}}})
    elif m in ("thread/resume", "thread/compact/start"):
        out({"jsonrpc":"2.0","id":mid,"result":{"thread":{"id":p.get("threadId")}}})
    elif m == "turn/start":
        items = p["input"]
        seen = []
        for it in items:
            if it.get("type") == "localImage":
                seen.append({"path": it["path"], "bytes": open(it["path"], "rb").read().hex()})
        with open(os.path.join(".git", "turns.log"), "a") as f:
            f.write(json.dumps({"images": seen, "types": [i.get("type") for i in items], "text": "".join(i.get("text", "") for i in items)}) + "\n")
        out({"jsonrpc":"2.0","id":mid,"result":{"turn":{"id":"t"}}})
        note("item/agentMessage/delta", {"delta": f"saw {len(seen)} image(s)"})
        note("turn/completed", {"turn":{"id":"t","status":"completed"}})
"#;

fn png_bytes(tag: u8) -> Vec<u8> {
    let mut b = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    b.extend_from_slice(&[0, 0, 0, 13, b'I', b'H', b'D', b'R', tag, tag, tag]);
    b
}

fn tmp(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let d = PathBuf::from(format!("/tmp/sn-att-{tag}-{}-{nanos}", std::process::id()));
    fs::create_dir_all(&d).unwrap();
    d
}

fn install_fake_codex() {
    static READY: OnceLock<PathBuf> = OnceLock::new();
    READY.get_or_init(|| {
        let dir = tmp("bin");
        let bin = dir.join("codex");
        fs::write(&bin, FAKE_CODEX).unwrap();
        fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
        let old = std::env::var("PATH").unwrap_or_default();
        std::env::set_var("PATH", format!("{}:{old}", dir.display()));
        dir
    });
}

fn git(dir: &Path, args: &[&str]) {
    assert!(
        Command::new("git")
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap()
            .status
            .success(),
        "{args:?}"
    );
}

struct Rig {
    base: PathBuf,
    ws: PathBuf,
    app: axum::Router,
    _state: Arc<StudioAppState>,
}

impl Rig {
    fn new(tag: &str) -> Self {
        install_fake_codex();
        let base = tmp(tag);
        let ws = base.join("ws");
        fs::create_dir_all(ws.join("src")).unwrap();
        git(&ws, &["init", "-q"]);
        git(&ws, &["config", "user.email", "t@x"]);
        git(&ws, &["config", "user.name", "T"]);
        fs::write(ws.join("src/main.rs"), "fn main() {}\n").unwrap();
        fs::write(ws.join(".gitignore"), "target/\nsecret.env\n").unwrap();
        git(&ws, &["add", "-A"]);
        git(&ws, &["commit", "-qm", "init"]);
        let state = StudioAppState::try_new(StudioServerConfig {
            workspace_root: ws.clone(),
            data_dir: base.join("data"),
            web_dir: None,
            hyperdive_bin: None,
            bearer_token: TOKEN.to_string(),
        })
        .unwrap();
        let app = build_studio_router(state.clone());
        Self {
            base,
            ws,
            app,
            _state: state,
        }
    }

    async fn raw(
        &self,
        method: &str,
        uri: &str,
        token: Option<&str>,
        body: Vec<u8>,
        ctype: &str,
    ) -> (StatusCode, axum::http::HeaderMap, Vec<u8>) {
        let mut b = Request::builder()
            .method(method)
            .uri(uri)
            .header("content-type", ctype);
        if let Some(t) = token {
            b = b.header("authorization", format!("Bearer {t}"));
        }
        let resp = self
            .app
            .clone()
            .oneshot(b.body(Body::from(body)).unwrap())
            .await
            .unwrap();
        let status = resp.status();
        let headers = resp.headers().clone();
        let bytes = resp
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec();
        (status, headers, bytes)
    }

    async fn json(&self, method: &str, uri: &str, body: Value) -> (StatusCode, Value) {
        let (st, _, b) = self
            .raw(
                method,
                uri,
                Some(TOKEN),
                if body.is_null() {
                    Vec::new()
                } else {
                    body.to_string().into_bytes()
                },
                "application/json",
            )
            .await;
        (st, serde_json::from_slice(&b).unwrap_or(Value::Null))
    }

    async fn upload(&self, name: &str, bytes: Vec<u8>, ctype: &str) -> (StatusCode, Value) {
        let (st, _, b) = self
            .raw(
                "POST",
                &format!("/api/attachments?name={name}"),
                Some(TOKEN),
                bytes,
                ctype,
            )
            .await;
        (st, serde_json::from_slice(&b).unwrap_or(Value::Null))
    }

    fn turns(&self) -> Vec<Value> {
        fs::read_to_string(self.ws.join(".git/turns.log"))
            .unwrap_or_default()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }

    async fn send(&self, text: &str, provider: &str, attachments: Value) -> (StatusCode, Value) {
        self.json("POST", "/api/chat/send", json!({"text": text, "provider": provider, "model_id": "gpt-test", "attachments": attachments})).await
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        let _ = Command::new("chmod")
            .args(["-R", "u+w"])
            .arg(&self.base)
            .output();
        let _ = fs::remove_dir_all(&self.base);
    }
}

#[tokio::test]
async fn contract_attachments_runtime_positive_sniffed_upload_private_storage_and_safe_download() {
    let rig = Rig::new("up");
    let (st, img) = rig.upload("photo.svg", png_bytes(7), "text/html").await;
    assert_eq!(st, StatusCode::OK, "{img}");
    assert_eq!(img["kind"], "image");
    assert_eq!(img["mime"], "image/png");
    assert_eq!(img["size"], 19);
    assert_eq!(img["sha256"].as_str().unwrap().len(), 64);
    let id = img["attachment_id"].as_str().unwrap();
    let dir = rig.base.join("data/attachments").join(id);
    assert_eq!(
        fs::metadata(rig.base.join("data/attachments"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o700
    );
    assert_eq!(
        fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
        0o700
    );
    for f in fs::read_dir(&dir).unwrap() {
        assert_eq!(
            f.unwrap().metadata().unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    let (st, h, body) = rig
        .raw(
            "GET",
            &format!("/api/attachments/{id}"),
            Some(TOKEN),
            Vec::new(),
            "",
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(h["content-type"], "image/png");
    assert_eq!(h["x-content-type-options"], "nosniff");
    assert!(h.get("content-disposition").is_none());
    assert_eq!(body, png_bytes(7));

    let (_, svg) = rig
        .upload(
            "evil.png",
            b"<svg xmlns='http://www.w3.org/2000/svg'><script>alert(1)</script></svg>".to_vec(),
            "image/png",
        )
        .await;
    assert_eq!(
        svg["kind"], "file",
        "SVG must never be treated as an image: {svg}"
    );
    let sid = svg["attachment_id"].as_str().unwrap();
    let (_, h, _) = rig
        .raw(
            "GET",
            &format!("/api/attachments/{sid}"),
            Some(TOKEN),
            Vec::new(),
            "",
        )
        .await;
    assert_eq!(h["content-type"], "application/octet-stream");
    assert!(h["content-disposition"]
        .to_str()
        .unwrap()
        .starts_with("attachment"));
    assert_eq!(h["x-content-type-options"], "nosniff");
}

#[tokio::test]
async fn contract_attachments_runtime_negative_auth_size_and_bad_ids() {
    let rig = Rig::new("neg");
    let (st, _, _) = rig
        .raw(
            "POST",
            "/api/attachments?name=a.png",
            None,
            png_bytes(1),
            "image/png",
        )
        .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    let (st, _) = rig
        .upload(
            "big.bin",
            vec![b'a'; 10 * 1024 * 1024 + 1],
            "application/octet-stream",
        )
        .await;
    assert_eq!(st, StatusCode::PAYLOAD_TOO_LARGE);
    let (_, img) = rig.upload("a.png", png_bytes(2), "image/png").await;
    let id = img["attachment_id"].as_str().unwrap();
    let (st, _, _) = rig
        .raw(
            "GET",
            &format!("/api/attachments/{id}"),
            None,
            Vec::new(),
            "",
        )
        .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    for bad in ["att-..%2F..%2Fmcp_token", "att-0000", "../../etc/passwd"] {
        let (st, _, _) = rig
            .raw(
                "GET",
                &format!("/api/attachments/{bad}"),
                Some(TOKEN),
                Vec::new(),
                "",
            )
            .await;
        assert!(
            st == StatusCode::NOT_FOUND || st == StatusCode::BAD_REQUEST,
            "{bad}: {st}"
        );
    }
}

#[tokio::test]
async fn contract_attachments_runtime_positive_workspace_files_respect_gitignore_and_root() {
    let rig = Rig::new("files");
    fs::create_dir_all(rig.ws.join("target")).unwrap();
    fs::write(rig.ws.join("target/out.rs"), "x").unwrap();
    fs::write(rig.ws.join("secret.env"), "x").unwrap();
    fs::write(rig.ws.join("src/new_untracked.rs"), "x").unwrap();
    symlink("/etc/hosts", rig.ws.join("src/escape_link.rs")).unwrap();
    symlink(
        rig.ws.join("src/main.rs"),
        rig.ws.join("src/inside_link.rs"),
    )
    .unwrap();
    for i in 0..60 {
        fs::write(rig.ws.join(format!("src/gen_{i}.rs")), "x").unwrap();
    }
    let (st, body) = rig
        .json("GET", "/api/workspace/files?q=&limit=500", Value::Null)
        .await;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(body["files"].as_array().unwrap().len(), 50);
    assert_eq!(body["truncated"], true);
    let (_, body) = rig
        .json("GET", "/api/workspace/files?q=.rs&limit=50", Value::Null)
        .await;
    let all = body.to_string();
    let (_, body) = rig
        .json("GET", "/api/workspace/files?q=link&limit=50", Value::Null)
        .await;
    let links = body.to_string();
    assert!(links.contains("src/inside_link.rs"), "{links}");
    assert!(
        !links.contains("escape_link"),
        "symlink leaving the workspace must be hidden: {links}"
    );
    let (_, body) = rig
        .json("GET", "/api/workspace/files?q=untracked", Value::Null)
        .await;
    assert!(body.to_string().contains("src/new_untracked.rs"));
    for hidden in ["target/out.rs", "secret.env", ".git/"] {
        assert!(!all.contains(hidden), "{hidden} leaked: {all}");
    }
    let (_, body) = rig
        .json("GET", "/api/workspace/files?q=main", Value::Null)
        .await;
    assert_eq!(body["files"][0]["path"], "src/main.rs");
    assert_eq!(body["truncated"], false);
}

#[tokio::test]
async fn contract_attachments_runtime_positive_image_reaches_codex_and_survives_edit_regenerate_fork(
) {
    let rig = Rig::new("turn");
    let (_, img) = rig.upload("shot.png", png_bytes(9), "image/png").await;
    let id = img["attachment_id"].as_str().unwrap().to_string();
    let (st, out) = rig
        .send("what is in the picture", "codex_app_server", json!([id]))
        .await;
    assert_eq!(st, StatusCode::OK, "{out}");
    let user = &out["user_message"];
    assert_eq!(user["attachments"][0]["attachment_id"], id.as_str());
    assert_eq!(user["attachments"][0]["kind"], "image");
    assert!(
        user["attachments"][0].get("blob").is_none()
            && user["attachments"][0].get("sha256").is_none()
    );
    assert_eq!(out["assistant_message"]["provider"], "codex_app_server");
    assert_eq!(out["assistant_message"]["account_label"], Value::Null);
    let turns = rig.turns();
    assert_eq!(turns.len(), 1);
    assert_eq!(
        turns[0]["images"][0]["bytes"],
        hex(&png_bytes(9)),
        "the real image bytes must reach the model"
    );

    let thread = user["thread_id"].as_str().unwrap().to_string();
    let umid = user["message_id"].as_str().unwrap().to_string();
    let (st, out) = rig
        .json(
            "POST",
            &format!("/api/threads/{thread}/messages/{umid}/edit"),
            json!({"text": "edited", "provider": "codex_app_server", "model_id": "gpt-test"}),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{out}");
    assert_eq!(rig.turns().len(), 2);
    assert_eq!(
        rig.turns()[1]["images"].as_array().unwrap().len(),
        1,
        "edit must keep the attachment"
    );
    let amid = out["assistant_message"]["message_id"]
        .as_str()
        .unwrap()
        .to_string();
    let (st, out) = rig
        .json(
            "POST",
            &format!("/api/threads/{thread}/messages/{amid}/regenerate"),
            json!({"provider": "codex_app_server", "model_id": "gpt-test"}),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{out}");
    assert_eq!(
        rig.turns()[2]["images"].as_array().unwrap().len(),
        1,
        "regenerate must keep the attachment"
    );
    let last = out["assistant_message"]["message_id"]
        .as_str()
        .unwrap()
        .to_string();
    let (st, fork) = rig
        .json(
            "POST",
            &format!("/api/threads/{thread}/fork"),
            json!({"message_id": last}),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{fork}");
    assert!(
        fork.to_string().contains(&id),
        "fork must keep attachments: {fork}"
    );
}

struct LocalSseStub {
    endpoint_url: String,
    stop: Arc<AtomicBool>,
}

impl LocalSseStub {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        listener.set_nonblocking(true).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&stop);
        thread::spawn(move || {
            let body = "data: {\"model\":\"local-stub\",\"choices\":[{\"delta\":{\"content\":\"ok\"}}]}\n\ndata: [DONE]\n\n";
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            while !flag.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
                        let mut buf = [0u8; 4096];
                        let _ = stream.read(&mut buf);
                        let _ = stream.write_all(resp.as_bytes());
                        let _ = stream.flush();
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });
        Self {
            endpoint_url: format!("http://127.0.0.1:{}/v1/chat/completions", addr.port()),
            stop,
        }
    }
}

impl Drop for LocalSseStub {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

#[tokio::test]
async fn contract_attachments_runtime_negative_unsupported_channel_or_file_is_refused_not_dropped()
{
    let rig = Rig::new("refuse");
    let (_, img) = rig.upload("a.png", png_bytes(3), "image/png").await;
    let (_, txt) = rig
        .upload("notes.txt", b"hello".to_vec(), "text/plain")
        .await;
    let (st, body) = rig
        .send("look", "custom_api", json!([img["attachment_id"]]))
        .await;
    assert_eq!(st, StatusCode::UNSUPPORTED_MEDIA_TYPE, "{body}");
    assert_eq!(body["error"], "provider_does_not_accept_images");
    let (st, body) = rig
        .send("read", "codex_app_server", json!([txt["attachment_id"]]))
        .await;
    assert_eq!(st, StatusCode::UNSUPPORTED_MEDIA_TYPE, "{body}");
    let (st, _) = rig
        .send(
            "ghost",
            "codex_app_server",
            json!(["att-00000000000000000000000000000000"]),
        )
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert!(rig.turns().is_empty(), "no model call may happen");
    let (_, snap) = rig.json("GET", "/api/threads", Value::Null).await;
    assert!(!snap.to_string().contains("\"look\""));
}

#[tokio::test]
async fn contract_attachments_runtime_positive_queued_message_carries_image() {
    let rig = Rig::new("queue");
    let (_, img) = rig.upload("q.png", png_bytes(5), "image/png").await;
    let (st, q) = rig
        .json("POST", "/api/chat/queue", json!({"text": "later", "provider": "codex_app_server", "model_id": "gpt-test", "attachments": [img["attachment_id"]]}))
        .await;
    assert_eq!(st, StatusCode::OK, "{q}");
    let qid = q["item"]["queue_id"]
        .as_str()
        .or(q["queue_id"].as_str())
        .unwrap()
        .to_string();
    let (st, out) = rig
        .json(
            "POST",
            &format!("/api/chat/queue/{qid}/dispatch"),
            json!({}),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{out}");
    assert_eq!(rig.turns()[0]["images"][0]["bytes"], hex(&png_bytes(5)));
}

fn history(rig: &Rig) -> Vec<(String, String)> {
    let (ws, thr) = rig._state.active_scope();
    let store = rig._state.kernel_store.lock().unwrap();
    store
        .list_messages(&ws, &thr)
        .unwrap()
        .into_iter()
        .map(|m| (m.message_id, m.content))
        .collect()
}

#[tokio::test]
async fn contract_attachments_runtime_negative_refused_edit_or_regenerate_keeps_the_thread() {
    let rig = Rig::new("keep");
    let (_, img) = rig.upload("a.png", png_bytes(4), "image/png").await;
    let (st, out) = rig
        .send("first", "codex_app_server", json!([img["attachment_id"]]))
        .await;
    assert_eq!(st, StatusCode::OK, "{out}");
    let (st, _) = rig.send("second", "codex_app_server", json!([])).await;
    assert_eq!(st, StatusCode::OK);
    let thread = out["user_message"]["thread_id"].as_str().unwrap();
    let umid = out["user_message"]["message_id"].as_str().unwrap();
    let amid = out["assistant_message"]["message_id"].as_str().unwrap();
    let before = history(&rig);
    assert_eq!(before.len(), 4);
    let refusals = [
        (json!({"provider": "custom_api"}), 415),
        (json!({"effort": "warp-speed"}), 400),
        (json!({"account_slot": "slot-gone"}), 404),
        (json!({"target_bot_ids": ["nobody"]}), 400),
    ];
    for (extra, want) in refusals {
        for (mid, action) in [(umid, "edit"), (amid, "regenerate")] {
            if action == "regenerate" && extra.get("target_bot_ids").is_some() {
                continue;
            }
            let mut body =
                json!({"text": "changed", "provider": "codex_app_server", "model_id": "gpt-test"});
            for (k, v) in extra.as_object().unwrap() {
                body[k] = v.clone();
            }
            let (st, out) = rig
                .json(
                    "POST",
                    &format!("/api/threads/{thread}/messages/{mid}/{action}"),
                    body,
                )
                .await;
            assert_eq!(st.as_u16(), want, "{action} {extra}: {out}");
            assert_eq!(history(&rig), before, "{action} {extra} lost messages");
        }
    }
    assert_eq!(rig.turns().len(), 2, "no model call may happen");
}

#[tokio::test]
async fn contract_attachments_runtime_negative_refused_steer_leaves_the_reply_running() {
    let rig = Rig::new("steer");
    let stub = LocalSseStub::start();
    let (st, created) = rig
        .json(
            "POST",
            "/api/accounts",
            json!({
                "slot_id": "local-steer",
                "label": "Local Steer",
                "vendor": "custom_api",
                "dialect": "openai_compat",
                "endpoint_url": stub.endpoint_url,
                "target_host": "127.0.0.1",
                "model_id": "local-stub"
            }),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{created}");
    let (_, img) = rig.upload("a.png", png_bytes(6), "image/png").await;
    let (ws, thr) = rig._state.active_scope();
    let epoch = rig
        ._state
        .session_projection
        .lock()
        .unwrap()
        .begin_active_turn(&ws, &thr, "running", None, TurnChannel::TextChat)
        .unwrap();
    let cancel = Arc::new(AtomicBool::new(false));
    *rig._state.active_turn_cancel.lock().unwrap() = Some(ActiveTurnControl {
        workspace_id: ws.clone(),
        thread_id: thr.clone(),
        request_id: "running".to_string(),
        provider: "custom_api".to_string(),
        cancel_flag: Arc::clone(&cancel),
    });
    let steer = |attachments: Value| {
        json!({
            "text": "turn left",
            "provider": "custom_api",
            "account_slot": "local-steer",
            "model_id": "local-stub",
            "attachments": attachments
        })
    };
    let (st, out) = rig
        .json(
            "POST",
            "/api/chat/steer",
            steer(json!([img["attachment_id"]])),
        )
        .await;
    assert_eq!(st, StatusCode::UNSUPPORTED_MEDIA_TYPE, "{out}");
    assert!(!cancel.load(Ordering::SeqCst), "the reply was stopped");
    assert!(rig._state.active_turn_cancel.lock().unwrap().is_some());
    let (st, out) = rig.json("POST", "/api/chat/steer", steer(json!([]))).await;
    assert_eq!(st, StatusCode::OK, "{out}");
    assert!(cancel.load(Ordering::SeqCst));
    assert_eq!(
        out["turn_epoch"].as_u64().unwrap(),
        epoch + 1,
        "the refused steer must not have used an epoch"
    );
}

#[tokio::test]
async fn contract_attachments_runtime_positive_image_without_text_is_sent_and_receipted() {
    let rig = Rig::new("bare");
    let (_, img) = rig.upload("a.png", png_bytes(8), "image/png").await;
    let (st, out) = rig
        .send("  ", "codex_app_server", json!([img["attachment_id"]]))
        .await;
    assert_eq!(st, StatusCode::OK, "{out}");
    assert_eq!(out["user_message"]["content"], "");
    let turn = rig.turns().remove(0);
    assert_eq!(turn["images"].as_array().unwrap().len(), 1);
    let sent = turn["text"].as_str().unwrap();
    assert!(sent.contains("用户只发来图片"), "{sent}");
    let covered = format!(
        "{sent}\n[image image/png sha256:{}]",
        img["sha256"].as_str().unwrap()
    );
    let receipts = {
        let store = rig._state.kernel_store.lock().unwrap();
        store.list_egress_receipts(10).unwrap()
    };
    assert!(
        receipts.iter().any(|r| r.payload_bytes == covered.len()),
        "the receipt must cover the image: {receipts:?}"
    );
    let (st, out) = rig.send("  ", "codex_app_server", json!([])).await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{out}");
}

#[tokio::test]
async fn contract_attachments_runtime_negative_refused_queue_item_returns_to_the_queue() {
    let rig = Rig::new("requeue");
    let (_, img) = rig.upload("q.png", png_bytes(5), "image/png").await;
    let id = img["attachment_id"].as_str().unwrap();
    let queued = |provider: &str| json!({"text": "later", "provider": provider, "model_id": "gpt-test", "attachments": [id]});
    let (st, _) = rig
        .json("POST", "/api/chat/queue", queued("custom_api"))
        .await;
    assert_eq!(
        st,
        StatusCode::UNSUPPORTED_MEDIA_TYPE,
        "refuse at once, not when the turn comes up"
    );
    let (st, q) = rig
        .json("POST", "/api/chat/queue", queued("codex_app_server"))
        .await;
    assert_eq!(st, StatusCode::OK, "{q}");
    let qid = q["item"]["queue_id"].as_str().unwrap().to_string();
    let dir = rig.base.join("data/attachments").join(id);
    let aside = rig.base.join("aside");
    fs::rename(&dir, &aside).unwrap();
    let uri = format!("/api/chat/queue/{qid}/dispatch");
    let (st, out) = rig.json("POST", &uri, json!({})).await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{out}");
    let status = || {
        let store = rig._state.kernel_store.lock().unwrap();
        store.get_queue_item(&qid).unwrap().unwrap().status
    };
    assert_eq!(status(), "queued");
    fs::rename(&aside, &dir).unwrap();
    let (st, out) = rig.json("POST", &uri, json!({})).await;
    assert_eq!(st, StatusCode::OK, "{out}");
    assert_eq!(status(), "completed");
    assert_eq!(rig.turns().len(), 1);
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}
