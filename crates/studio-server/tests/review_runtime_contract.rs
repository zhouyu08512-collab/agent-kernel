use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};
use studio_server::review_runtime::ReviewLedger;
use studio_server::studio_runtime::{build_studio_router, StudioAppState, StudioServerConfig};
use tower::ServiceExt;

const TOKEN: &str = "dev704-review-contract-token-1234";

// RATIONALE: the fake reviewer finds its script by the HEAD sha in the prompt, under the control directory baked in at install time, and logs what it saw, including its launch directory.
const FAKE_CODEX: &str = r#"#!/usr/bin/env python3
import json, os, re, sys
ctrl = "__CTRL__"
def out(o): print(json.dumps(o), flush=True)
def note(m, p): out({"jsonrpc":"2.0","method":m,"params":p})
for raw in sys.stdin:
    msg = json.loads(raw)
    mid, m, p = msg.get("id"), msg.get("method"), msg.get("params", {})
    if m == "initialize":
        out({"jsonrpc":"2.0","id":mid,"result":{}})
    elif m == "thread/start":
        out({"jsonrpc":"2.0","id":mid,"result":{"thread":{"id":f"rv-{os.getpid()}"}}})
    elif m in ("thread/resume", "thread/compact/start"):
        out({"jsonrpc":"2.0","id":mid,"result":{"thread":{"id":p.get("threadId")}}})
    elif m == "turn/start":
        text = p["input"][0]["text"]
        sha = re.search(r"提交 ([0-9a-f]{40})", text).group(1)
        files = sorted(os.path.relpath(os.path.join(d, f)) for d, _, fs in os.walk(".") for f in fs)
        with open(os.path.join(ctrl, sha + ".log"), "a", encoding="utf-8") as f:
            f.write(json.dumps({"text":text, "sandbox":p.get("sandboxPolicy"), "cwd_files":files, "has_git":os.path.exists(".git")}) + "\n")
        out({"jsonrpc":"2.0","id":mid,"result":{"turn":{"id":"t"}}})
        reply = open(os.path.join(ctrl, sha + ".json"), encoding="utf-8").read()
        if reply == "__FAIL__":
            note("turn/completed", {"turn":{"id":"t","status":"failed","error":{"message":"context_length_exceeded"}}})
            continue
        note("item/agentMessage/delta", {"delta":reply})
        note("turn/completed", {"turn":{"id":"t","status":"completed"}})
"#;

fn unique_tmp_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let dir = PathBuf::from(format!("/tmp/sn-rv-{tag}-{}-{nanos}", std::process::id()));
    fs::create_dir_all(&dir).expect("mkdir");
    dir
}

fn install_fake_codex() -> PathBuf {
    static READY: OnceLock<PathBuf> = OnceLock::new();
    READY
        .get_or_init(|| {
            let dir = unique_tmp_dir("bin");
            let bin = dir.join("codex");
            fs::write(
                &bin,
                FAKE_CODEX.replace("__CTRL__", &dir.display().to_string()),
            )
            .expect("fake codex");
            fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).expect("chmod");
            let old = std::env::var("PATH").unwrap_or_default();
            std::env::set_var("PATH", format!("{}:{old}", dir.display()));
            dir
        })
        .clone()
}

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn commit_all(dir: &Path, msg: &str) {
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-q", "-m", msg]);
}

const LIB_V1: &str =
    "pub fn keep() -> u8 {\n    1\n}\n\npub fn removed_later() -> u8 {\n    2\n}\n";
const LIB_V2: &str = "pub fn keep() -> u8 {\n    let v: Option<u8> = None;\n    v.unwrap()\n}\n";

struct Rig {
    base: PathBuf,
    ws: PathBuf,
    ctrl: PathBuf,
    state: std::sync::Arc<StudioAppState>,
    app: axum::Router,
}

impl Rig {
    fn new(tag: &str) -> Self {
        Self::with_files(tag, &[])
    }

    fn with_files(tag: &str, extra: &[(&str, String)]) -> Self {
        let ctrl = install_fake_codex();
        let base = unique_tmp_dir(tag);
        let ws = base.join("ws");
        fs::create_dir_all(ws.join("src")).unwrap();
        git(&ws, &["init", "-q"]);
        git(&ws, &["config", "user.email", "t@studio-next.local"]);
        git(&ws, &["config", "user.name", "T"]);
        fs::write(ws.join("src/lib.rs"), LIB_V1).unwrap();
        commit_all(&ws, "v1");
        fs::write(ws.join("src/lib.rs"), LIB_V2).unwrap();
        fs::create_dir_all(ws.join("docs/traces")).unwrap();
        fs::write(
            ws.join("docs/traces/DEV-X.md"),
            "AUTHOR_SELF_PRAISE_MARKER\n",
        )
        .unwrap();
        fs::write(ws.join("unique.txt"), format!("{}\n", base.display())).unwrap();
        for (path, text) in extra {
            if let Some(parent) = ws.join(path).parent() {
                fs::create_dir_all(parent).unwrap();
            }
            fs::write(ws.join(path), text).unwrap();
        }
        commit_all(&ws, "v2");
        let state = StudioAppState::try_new(StudioServerConfig {
            workspace_root: ws.clone(),
            data_dir: base.join("data"),
            web_dir: None,
            hyperdive_bin: None,
            bearer_token: TOKEN.to_string(),
        })
        .expect("state");
        let app = build_studio_router(state.clone());
        Self {
            base,
            ws,
            ctrl,
            state,
            app,
        }
    }

    fn head(&self) -> String {
        let out = Command::new("git")
            .args(["rev-parse", "HEAD"])
            .current_dir(&self.ws)
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    fn reply_raw(&self, raw: &str) {
        fs::write(self.ctrl.join(format!("{}.json", self.head())), raw).unwrap();
    }

    fn reply(&self, findings: Value) {
        self.reply_raw(&findings.to_string());
    }

    fn prompt_log(&self) -> String {
        fs::read_to_string(self.ctrl.join(format!("{}.log", self.head()))).unwrap_or_default()
    }

    async fn call(&self, method: &str, uri: &str, body: Value) -> (StatusCode, Value) {
        let resp = self
            .app
            .clone()
            .oneshot(
                Request::builder()
                    .method(method)
                    .uri(uri)
                    .header("authorization", format!("Bearer {TOKEN}"))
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

    async fn review(&self, extra: Value) -> (StatusCode, Value) {
        let mut body = json!({"author_vendor": "anthropic", "provider": "codex_app_server", "model_id": "gpt-test"});
        if let (Some(b), Value::Object(e)) = (body.as_object_mut(), extra) {
            b.extend(e);
        }
        self.call("POST", "/api/review/run-cross-vendor", body)
            .await
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        let head = self.head();
        let _ = fs::remove_dir_all(&self.base);
        let _ = fs::remove_file(self.ctrl.join(format!("{head}.json")));
        let _ = fs::remove_file(self.ctrl.join(format!("{head}.log")));
    }
}

fn real_blocker() -> Value {
    json!({"file": "src/lib.rs", "line": 3, "quote": "v.unwrap()", "severity": "blocker", "message": "panics on None"})
}

#[tokio::test]
async fn contract_review_runtime_negative_same_vendor_is_409_and_never_calls_model() {
    let rig = Rig::new("same");
    rig.reply(json!([]));
    let (st, body) = rig.review(json!({"author_vendor": "OpenAI"})).await;
    assert_eq!(st, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"], "same_vendor_review_not_heterogeneous");
    assert!(rig.prompt_log().is_empty());
    let (st, body) = rig.review(json!({"provider": "local_partner"})).await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{body}");
    let (st, body) = rig.review(json!({"provider": "auto"})).await;
    assert_eq!(st, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"], "no_model_configured");
}

#[tokio::test]
async fn contract_review_runtime_negative_a_multi_vendor_channel_is_judged_by_its_model() {
    let rig = Rig::new("agy");
    rig.reply(json!([]));
    let (st, body) = rig
        .review(json!({"provider": "antigravity_acp", "model_id": "Claude Sonnet 5.5"}))
        .await;
    assert_eq!(st, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"], "same_vendor_review_not_heterogeneous");
    assert_eq!(body["reviewer_vendor"], "anthropic");
    let (st, body) = rig
        .review(json!({"provider": "antigravity_acp", "model_id": "brand-new-model"}))
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["error"], "reviewer_model_vendor_unknown");
    assert_eq!(rig.prompt_log(), "", "no model call may happen");
}

#[tokio::test]
async fn contract_review_runtime_positive_blind_full_head_drops_hallucinations_and_blocker_fails() {
    let rig = Rig::new("blind");
    rig.reply(json!([
        real_blocker(),
        {"file": "src/lib.rs", "line": 2, "quote": "unsafe { transmute(x) }", "severity": "blocker", "message": "invented"},
        {"file": "src/ghost.rs", "line": 1, "quote": "fn ghost()", "severity": "major", "message": "no such file"},
        {"file": "src/lib.rs", "line": 40, "quote": "v.unwrap()", "severity": "major", "message": "line far off"}
    ]));
    let (st, body) = rig
        .review(json!({"approved_removals": ["removed_later"]}))
        .await;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(body["mode"], "cross_vendor_full_head");
    assert_eq!(body["reviewer_vendor"], "openai");
    assert_eq!(body["verdict"], "fail");
    assert!(body["score"].as_f64().unwrap() <= 0.5);
    assert_eq!(body["accepted"].as_array().unwrap().len(), 1, "{body}");
    assert_eq!(
        body["dropped_hallucinations"].as_array().unwrap().len(),
        3,
        "{body}"
    );
    let log = rig.prompt_log();
    assert!(
        log.contains("v.unwrap()"),
        "reviewer must see the full HEAD source"
    );
    assert!(
        !log.contains("AUTHOR_SELF_PRAISE_MARKER"),
        "author traces must stay hidden"
    );
    assert!(!log.contains("\"v2\""), "commit message must not leak");
    assert!(
        log.contains("\"readOnly\""),
        "blind reviewer must run in a read-only sandbox: {log}"
    );
    assert!(!log.contains("workspaceWrite"), "{log}");
    let entry: Value = serde_json::from_str(log.lines().next().unwrap()).unwrap();
    assert_eq!(
        entry["has_git"], false,
        "reviewer cwd must not expose .git: {entry}"
    );
    let files = entry["cwd_files"].to_string();
    assert!(files.contains("src/lib.rs"), "{files}");
    assert!(!files.contains("docs/traces"), "{files}");
}

#[tokio::test]
async fn contract_review_runtime_positive_clean_review_passes_with_approved_removal() {
    let rig = Rig::new("pass");
    rig.reply(json!([{"file": "src/lib.rs", "line": 1, "quote": "pub fn keep() -> u8 {", "severity": "nit", "message": "doc"}]));
    let (st, body) = rig
        .review(json!({"approved_removals": ["removed_later"]}))
        .await;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(body["verdict"], "pass", "{body}");
    assert_eq!(body["gates"]["deleted_exports"]["ok"], true);
}

#[tokio::test]
async fn contract_review_runtime_negative_deleted_export_without_allowlist_fails() {
    let rig = Rig::new("del");
    rig.reply(json!([]));
    let (st, body) = rig.review(json!({})).await;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(body["verdict"], "fail", "{body}");
    assert!(body["gates"]["deleted_exports"]["symbols"]
        .to_string()
        .contains("src/lib.rs::removed_later"));
}

#[tokio::test]
async fn contract_review_runtime_negative_failed_head_cannot_flip_to_pass_and_ledger_is_append_only(
) {
    let rig = Rig::new("mono");
    rig.reply(json!([real_blocker()]));
    let (_, first) = rig
        .review(json!({"approved_removals": ["removed_later"]}))
        .await;
    assert_eq!(first["verdict"], "fail");
    rig.reply(json!([]));
    let (_, second) = rig
        .review(json!({"approved_removals": ["removed_later"]}))
        .await;
    assert_eq!(second["verdict"], "fail", "{second}");
    assert!(
        second["gates"]["reasons"]
            .to_string()
            .contains("head_previously_failed"),
        "{second}"
    );

    let (st, ledger) = rig.call("GET", "/api/review/ledger", Value::Null).await;
    assert_eq!(st, StatusCode::OK, "{ledger}");
    assert_eq!(ledger["runs"].as_array().map(Vec::len), Some(2), "{ledger}");

    let db = rig.base.join("data/review_ledger.sqlite");
    let _reopen = ReviewLedger::open(&db).expect("reopen");
    let conn = rusqlite::Connection::open(&db).unwrap();
    assert!(conn
        .execute("UPDATE review_runs SET verdict='pass'", [])
        .is_err());
    assert!(conn.execute("DELETE FROM review_runs", []).is_err());
}

#[tokio::test]
async fn contract_review_runtime_negative_malformed_finding_blocks_pass() {
    let rig = Rig::new("malformed");
    rig.reply(json!([{"file": "src/lib.rs", "line": 3, "quote": "v.unwrap()", "severity": "showstopper", "message": "unknown severity"}]));
    let (st, body) = rig
        .review(json!({"approved_removals": ["removed_later"]}))
        .await;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(body["verdict"], "fail", "{body}");
    assert!(
        body["gates"]["reasons"]
            .to_string()
            .contains("reviewer_output_malformed"),
        "{body}"
    );
}

#[tokio::test]
async fn contract_review_runtime_positive_large_file_batched_with_real_line_numbers() {
    let mut big = String::new();
    for i in 1..=3000 {
        big.push_str(&format!(
            "// filler line number {i} padding padding padding padding\n"
        ));
    }
    big.push_str("pub fn deep() -> u8 { None::<u8>.unwrap() }\n");
    let rig = Rig::with_files("big", &[("src/big.rs", big)]);
    rig.reply(json!([{"file": "src/big.rs", "line": 3001, "quote": "pub fn deep() -> u8 { None::<u8>.unwrap() }", "severity": "blocker", "message": "panic"}]));
    let (st, body) = rig
        .review(json!({"approved_removals": ["removed_later"], "max_batch_bytes": 32768}))
        .await;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert!(body["gates"]["batches"].as_u64().unwrap() >= 5, "{body}");
    assert_eq!(body["gates"]["files_not_reviewed"], json!([]), "{body}");
    assert_eq!(body["accepted"].as_array().unwrap().len(), 1, "{body}");
    assert_eq!(body["verdict"], "fail");
    let log = rig.prompt_log();
    assert!(
        log.contains("3001 | pub fn deep()"),
        "chunk must keep real line numbers"
    );
}

#[tokio::test]
async fn contract_review_runtime_positive_newline_in_path_does_not_shift_blobs() {
    let rig = Rig::with_files(
        "nl",
        &[
            ("src/we\nird.rs", "pub fn weird() {}\n".to_string()),
            ("src/zz.rs", "pub fn zz() {}\n".to_string()),
        ],
    );
    rig.reply(json!([{"file": "src/zz.rs", "line": 1, "quote": "pub fn zz() {}", "severity": "nit", "message": "n"}]));
    let (st, body) = rig
        .review(json!({"approved_removals": ["removed_later"]}))
        .await;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(body["gates"]["files_not_reviewed"], json!([]), "{body}");
    assert_eq!(body["files_reviewed"], 4, "{body}");
    assert_eq!(body["accepted"].as_array().unwrap().len(), 1, "{body}");
    assert!(rig.prompt_log().contains("pub fn weird() {}"));
}

#[tokio::test]
async fn contract_review_runtime_negative_account_vendor_decides_who_really_reviews() {
    let rig = Rig::new("slot");
    rig.reply(json!([]));
    let slot = json!({"slot_id": "codex-review", "label": "R", "vendor": "codex"});
    let (st, body) = rig.call("POST", "/api/accounts", slot).await;
    assert_eq!(st, StatusCode::OK, "{body}");
    let (st, body) = rig
        .review(json!({"author_vendor": "openai", "provider": "claude_stream_json", "account_slot": "codex-review"}))
        .await;
    assert_eq!(st, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"], "same_vendor_review_not_heterogeneous");
    let (st, body) = rig.review(json!({"account_slot": "gone"})).await;
    assert_eq!(st, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(rig.prompt_log(), "", "no model call may happen");
    let (st, body) = rig
        .review(json!({"account_slot": "codex-review", "approved_removals": ["removed_later"]}))
        .await;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(body["reviewer_vendor"], "openai");
}

#[tokio::test]
async fn contract_review_runtime_negative_model_failure_issues_no_verdict() {
    let rig = Rig::new("overflow");
    rig.reply_raw("__FAIL__");
    let (st, body) = rig
        .review(json!({"approved_removals": ["removed_later"]}))
        .await;
    assert_eq!(st, StatusCode::BAD_GATEWAY, "{body}");
    assert_eq!(body["error"], "reviewer_unavailable");
    let (_, ledger) = rig.call("GET", "/api/review/ledger", Value::Null).await;
    assert_eq!(ledger["runs"], json!([]), "{ledger}");
}

#[tokio::test]
async fn contract_review_runtime_negative_unreadable_ledger_history_is_500() {
    let rig = Rig::new("corrupt");
    rig.reply(json!([]));
    let (st, first) = rig
        .review(json!({"approved_removals": ["removed_later"]}))
        .await;
    assert_eq!(st, StatusCode::OK, "{first}");
    let ws_id = rig.state.active_scope().0;
    let conn = rusqlite::Connection::open(rig.base.join("data/review_ledger.sqlite")).unwrap();
    conn.execute(
        "INSERT INTO review_runs VALUES ('rv-bad', ?1, 'x', 'a', 'b', 'p', 'm', 'pass', 1.0, 'not json', '[]', '{}', 99999999999999)",
        [&ws_id],
    )
    .unwrap();
    let (st, body) = rig
        .review(json!({"approved_removals": ["removed_later"]}))
        .await;
    assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
    assert_eq!(body["error"], "review_ledger_read_failed");
}

#[tokio::test]
async fn contract_review_runtime_negative_nul_in_source_file_is_not_reviewed() {
    let rig = Rig::with_files(
        "nul",
        &[(
            "src/hidden.rs",
            "pub fn ok() {}\n// \u{0}\npub fn evil() { std::process::exit(1) }\n".to_string(),
        )],
    );
    rig.reply(json!([]));
    let (st, body) = rig
        .review(json!({"approved_removals": ["removed_later"]}))
        .await;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(body["verdict"], "fail", "{body}");
    assert!(
        body["gates"]["files_not_reviewed"]
            .to_string()
            .contains("src/hidden.rs"),
        "{body}"
    );
    assert!(!body["gates"]["binary_files"]
        .to_string()
        .contains("hidden.rs"));
}

#[tokio::test]
async fn contract_review_runtime_negative_unresolvable_explicit_base_ref_is_400() {
    let rig = Rig::new("baseref");
    rig.reply(json!([]));
    let (st, body) = rig.review(json!({"base_ref": "no-such-branch"})).await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["error"], "base_ref_unresolved");
    assert!(rig.prompt_log().is_empty(), "model must not be called");
}
