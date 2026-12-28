use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use studio_server::studio_runtime::{build_studio_router, StudioAppState, StudioServerConfig};
use tower::ServiceExt;

const TOKEN: &str = "storage-routes-contract-token-1234";

const FAKE_CODEX: &str = r#"#!/usr/bin/env python3
import json, os, sys
def out(o): print(json.dumps(o), flush=True)
for raw in sys.stdin:
    msg = json.loads(raw)
    mid, m, p = msg.get("id"), msg.get("method"), msg.get("params", {})
    if m == "initialize": out({"jsonrpc":"2.0","id":mid,"result":{}})
    elif m == "thread/start": out({"jsonrpc":"2.0","id":mid,"result":{"thread":{"id":f"t-{os.getpid()}"}}})
    elif m in ("thread/resume", "thread/compact/start"): out({"jsonrpc":"2.0","id":mid,"result":{"thread":{"id":p.get("threadId")}}})
    elif m == "turn/start":
        out({"jsonrpc":"2.0","id":mid,"result":{"turn":{"id":"t"}}})
        out({"jsonrpc":"2.0","method":"item/agentMessage/delta","params":{"delta":"ok"}})
        out({"jsonrpc":"2.0","method":"turn/completed","params":{"turn":{"id":"t","status":"completed"}}})
"#;

fn tmp(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let d = PathBuf::from(format!(
        "/tmp/sn-storage-{tag}-{}-{nanos}",
        std::process::id()
    ));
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
    assert!(Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap()
        .status
        .success());
}

// Ages every file and folder of an entry so the one-day "recent" guard does not hide the rule under test.
fn age(path: &Path) {
    let when = SystemTime::now() - Duration::from_secs(3 * 24 * 3600);
    if path.is_dir() {
        for e in fs::read_dir(path).unwrap().flatten() {
            age(&e.path());
        }
    }
    fs::File::open(path).unwrap().set_modified(when).unwrap();
}

fn png() -> Vec<u8> {
    let mut b = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    b.extend_from_slice(&[0, 0, 0, 13, b'I', b'H', b'D', b'R', 1, 1, 1]);
    b
}

struct Rig {
    data: PathBuf,
    app: axum::Router,
    _state: Arc<StudioAppState>,
}

impl Rig {
    fn new(tag: &str) -> Self {
        install_fake_codex();
        let base = tmp(tag);
        let ws = base.join("ws");
        fs::create_dir_all(&ws).unwrap();
        git(&ws, &["init", "-q"]);
        git(&ws, &["config", "user.email", "t@x"]);
        git(&ws, &["config", "user.name", "T"]);
        fs::write(ws.join("a.txt"), "a\n").unwrap();
        git(&ws, &["add", "-A"]);
        git(&ws, &["commit", "-qm", "init"]);
        let data = base.join("data");
        let state = StudioAppState::try_new(StudioServerConfig {
            workspace_root: ws,
            data_dir: data.clone(),
            web_dir: None,
            hyperdive_bin: None,
            bearer_token: TOKEN.to_string(),
        })
        .unwrap();
        let app = build_studio_router(state.clone());
        Self {
            data,
            app,
            _state: state,
        }
    }

    async fn call(
        &self,
        method: &str,
        uri: &str,
        token: Option<&str>,
        body: Vec<u8>,
        ctype: &str,
    ) -> (StatusCode, Value) {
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
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    async fn json(&self, method: &str, uri: &str, body: Value) -> (StatusCode, Value) {
        let raw = if body.is_null() {
            Vec::new()
        } else {
            body.to_string().into_bytes()
        };
        self.call(method, uri, Some(TOKEN), raw, "application/json")
            .await
    }

    async fn usage(&self, kind: &str) -> Value {
        let (st, v) = self.json("GET", "/api/storage/usage", Value::Null).await;
        assert_eq!(st, StatusCode::OK, "{v}");
        v["kinds"]
            .as_array()
            .unwrap()
            .iter()
            .find(|k| k["kind"] == kind)
            .unwrap()
            .clone()
    }

    async fn clean(&self, kind: &str, names: Value) -> (StatusCode, Value) {
        self.json(
            "POST",
            "/api/storage/cleanup",
            json!({"kind": kind, "confirmation_token": "HUMAN_CONFIRMED_CLEANUP", "names": names}),
        )
        .await
    }
}

const OLD_ATT: &str = "att-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

fn plant_old(rig: &Rig, name: &str) {
    let dir = rig.data.join("attachments").join(name);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("blob.bin"), vec![1u8; 4096]).unwrap();
    age(&dir);
}

#[tokio::test]
async fn contract_storage_routes_negative_auth_confirmation_and_estop_gate_cleanup() {
    let rig = Rig::new("gates");
    plant_old(&rig, OLD_ATT);
    let body = json!({"kind": "attachments", "confirmation_token": "HUMAN_CONFIRMED_CLEANUP", "names": [OLD_ATT]}).to_string().into_bytes();
    let (st, _) = rig
        .call(
            "POST",
            "/api/storage/cleanup",
            None,
            body.clone(),
            "application/json",
        )
        .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    let (st, _) = rig
        .call(
            "GET",
            "/api/storage/usage",
            Some("wrong-token"),
            Vec::new(),
            "application/json",
        )
        .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    let (st, v) = rig
        .json(
            "POST",
            "/api/storage/cleanup",
            json!({"kind": "attachments", "confirmation_token": "", "names": [OLD_ATT]}),
        )
        .await;
    assert_eq!(st, StatusCode::PRECONDITION_REQUIRED, "{v}");
    rig._state.estop.trigger_estop("contract");
    assert!(rig._state.estop.is_engaged());
    let (st, v) = rig.clean("attachments", json!([OLD_ATT])).await;
    assert_eq!(st, StatusCode::CONFLICT, "{v}");
    assert_eq!(v["error"], "estop_engaged");
    assert!(
        rig.data.join("attachments").join(OLD_ATT).exists(),
        "nothing was deleted behind any gate"
    );
}

#[tokio::test]
async fn contract_storage_routes_negative_named_protected_items_are_not_deleted() {
    let rig = Rig::new("named");
    plant_old(&rig, OLD_ATT);
    let draft = "att-bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    plant_old(&rig, draft);
    let fresh = "att-cccccccccccccccccccccccccccccccc";
    fs::create_dir_all(rig.data.join("attachments").join(fresh)).unwrap();
    fs::write(rig.data.join("attachments/notes.txt"), b"not ours").unwrap();
    age(&rig.data.join("attachments/notes.txt"));
    let (st, _) = rig
        .json(
            "POST",
            "/api/storage/in-use",
            json!({"client_id": "other-window", "attachment_ids": [draft]}),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    let usage = rig.usage("attachments").await;
    assert_eq!(usage["deletable"], json!([OLD_ATT]), "{usage}");
    assert_eq!(usage["kept_in_draft"], 1);
    let (st, v) = rig
        .clean(
            "attachments",
            json!([draft, fresh, "notes.txt", "../kernel.sqlite", OLD_ATT]),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["removed"], 1, "{v}");
    for kept in [draft, fresh, "notes.txt"] {
        assert!(rig.data.join("attachments").join(kept).exists(), "{kept}");
    }
    assert!(rig.data.join("kernel.sqlite").exists());
    assert!(!rig.data.join("attachments").join(OLD_ATT).exists());
}

#[tokio::test]
async fn contract_storage_routes_positive_attachment_freed_after_its_thread_is_deleted() {
    let rig = Rig::new("thread");
    let (st, v) = rig
        .call(
            "POST",
            "/api/attachments?name=shot.png",
            Some(TOKEN),
            png(),
            "image/png",
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let id = v["attachment_id"].as_str().unwrap().to_string();
    let (st, v) = rig.json("POST", "/api/chat/send", json!({"text": "看图", "provider": "codex_app_server", "model_id": "gpt-test", "target_bot_ids": ["engineer"], "attachments": [id]})).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    age(&rig.data.join("attachments").join(&id));
    let usage = rig.usage("attachments").await;
    assert_eq!(
        usage["deletable"],
        json!([]),
        "sent with a message, so it stays: {usage}"
    );
    assert_eq!(usage["kept_referenced"], 1);
    let (_, v) = rig.clean("attachments", json!([id])).await;
    assert_eq!(v["removed"], 0, "{v}");

    let (_, boot) = rig.json("GET", "/api/bootstrap", Value::Null).await;
    let thread = boot["active_thread_id"].as_str().unwrap().to_string();
    let (st, v) = rig
        .json("DELETE", &format!("/api/threads/{thread}"), Value::Null)
        .await;
    assert!(st.is_success(), "{v}");
    let usage = rig.usage("attachments").await;
    assert_eq!(
        usage["deletable"],
        json!([id.clone()]),
        "only the event log mentions it now: {usage}"
    );
    let (_, v) = rig.clean("attachments", json!([id.clone()])).await;
    assert_eq!(v["removed"], 1, "{v}");
    assert!(!rig.data.join("attachments").join(&id).exists());
}

#[tokio::test]
async fn contract_storage_routes_negative_unreadable_store_blocks_listing_and_cleanup() {
    let rig = Rig::new("broken");
    plant_old(&rig, OLD_ATT);
    fs::write(
        rig.data.join("broken_extra.sqlite"),
        b"not a database, only junk bytes here",
    )
    .unwrap();
    let usage = rig.usage("attachments").await;
    assert!(
        usage["error"]
            .as_str()
            .unwrap_or("")
            .starts_with("unreadable"),
        "{usage}"
    );
    assert_eq!(usage["deletable"], json!([]));
    let (st, v) = rig.clean("attachments", json!([OLD_ATT])).await;
    assert_eq!(st, StatusCode::CONFLICT, "{v}");
    assert_eq!(v["error"], "cannot_verify_references");
    assert!(rig.data.join("attachments").join(OLD_ATT).exists());
}
