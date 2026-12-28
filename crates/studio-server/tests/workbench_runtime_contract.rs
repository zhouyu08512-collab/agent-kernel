use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::Router;
use http_body_util::BodyExt;
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use studio_server::studio_runtime::{build_studio_router, StudioAppState, StudioServerConfig};
use tower::ServiceExt;

const TOKEN: &str = "studio-dev703-contract-token-123456";
static SEQ: AtomicU64 = AtomicU64::new(0);

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .expect("git");
    assert!(out.status.success(), "git {args:?}");
    String::from_utf8(out.stdout).unwrap()
}

fn init_repo(dir: &Path) {
    fs::create_dir_all(dir).unwrap();
    git(dir, &["init", "-q", "-b", "main"]);
    git(dir, &["config", "user.email", "t@studio-next.local"]);
    git(dir, &["config", "user.name", "T"]);
    fs::write(dir.join("主.rs"), "fn a() {\n    x();\n}\n").unwrap();
    fs::write(dir.join("other.txt"), "other\n").unwrap();
    git(dir, &["add", "."]);
    git(dir, &["commit", "-q", "-m", "init"]);
}

struct Harness {
    base: PathBuf,
    state: Arc<StudioAppState>,
    app: Router,
}

impl Harness {
    fn new(tag: &str) -> Self {
        let base = PathBuf::from(format!(
            "/tmp/sn-wb-{tag}-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&base);
        init_repo(&base.join("ws"));
        let state = StudioAppState::try_new(StudioServerConfig {
            workspace_root: base.join("ws"),
            data_dir: base.join("data"),
            web_dir: None,
            hyperdive_bin: None,
            bearer_token: TOKEN.to_string(),
        })
        .expect("state");
        let app = build_studio_router(state.clone());
        Self { base, state, app }
    }

    fn file(&self, rel: &str) -> PathBuf {
        self.base.join("ws").join(rel)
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
                    .body(Body::from(body.to_string()))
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

    async fn mode(&self, mode: &str) {
        let uri = format!(
            "/api/threads/{}/permission-mode",
            self.state.active_scope().1
        );
        let (st, res) = self
            .call("POST", &uri, json!({"permission_mode": mode}))
            .await;
        assert_eq!(st, StatusCode::OK, "{res}");
    }

    async fn entry(&self, rel: &str) -> Value {
        let (st, diff) = self.call("GET", "/api/git/diff", json!({})).await;
        assert_eq!(st, StatusCode::OK);
        diff["files"]
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["path"] == rel)
            .unwrap_or_else(|| panic!("{rel} missing from {diff}"))
            .clone()
    }

    async fn file_op(&self, op: &str, body: Value) -> (StatusCode, Value) {
        self.call("POST", &format!("/api/git/file/{op}"), body)
            .await
    }

    fn close(self) {
        self.state.shutdown_live_adapters();
        let _ = fs::remove_dir_all(&self.base);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_workbench_runtime_positive_stage_revert_and_approved_replay() {
    let h = Harness::new("pos");
    h.mode("auto").await;
    let ws = h.base.join("ws");
    let marker = h.base.join("driver-ran");
    let driver = format!("touch {}", marker.display());
    git(&ws, &["config", "diff.external", &driver]);
    git(&ws, &["config", "diff.evil.textconv", &driver]);
    fs::write(h.file(".git/info/attributes"), "* diff=evil\n").unwrap();
    fs::rename(h.file("other.txt"), h.file("renamed.txt")).unwrap();
    git(&ws, &["add", "-A"]);
    fs::write(h.file("主.rs"), "fn a() {\n    y();\n}\n").unwrap();
    fs::write(h.file("-- note.sql"), "-- a\n").unwrap();

    let main = h.entry("主.rs").await;
    assert_eq!((&main["added"], &main["removed"]), (&json!(1), &json!(1)));
    assert!(h.entry("renamed.txt").await["version"]["head"].is_null());
    assert!(h.entry("other.txt").await["version"]["index"].is_null());
    assert!(
        !marker.exists(),
        "repository-defined diff programs must not run"
    );
    git(&ws, &["config", "--unset", "diff.external"]);
    git(&ws, &["config", "--unset", "diff.evil.textconv"]);

    let (st, res) = h
        .file_op(
            "stage",
            json!({"path": "主.rs", "version": main["version"]}),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{res}");
    let (st, res) = h.file_op("stage", json!({"path": "-- note.sql"})).await;
    assert_eq!(st, StatusCode::OK, "untracked files can be staged: {res}");
    fs::write(h.file("主.rs"), "scratch\n").unwrap();

    h.mode("ask").await;
    let version = h.entry("主.rs").await["version"].clone();
    let body = json!({"path": "主.rs", "version": version});
    let (st, waiting) = h.file_op("revert", body.clone()).await;
    assert_eq!(st, StatusCode::ACCEPTED);
    assert_eq!(fs::read_to_string(h.file("主.rs")).unwrap(), "scratch\n");
    let approval_id = waiting["approval"]["approval_id"].as_str().unwrap();
    let (ws_id, thr) = h.state.active_scope();
    let (st, res) = h
        .call(
            "POST",
            &format!("/api/approvals/{approval_id}/allow_once"),
            json!({"actor_role": "human", "workspace_id": ws_id, "thread_id": thr}),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{res}");
    let mut approved = body;
    approved["approval_id"] = json!(approval_id);
    let (st, res) = h.file_op("revert", approved.clone()).await;
    assert_eq!(st, StatusCode::OK, "{res}");
    assert_eq!(
        fs::read_to_string(h.file("主.rs")).unwrap(),
        "fn a() {\n    y();\n}\n"
    );
    let kept = ws.join(res["receipt"]["recovery_path"].as_str().unwrap());
    assert_eq!(fs::read_to_string(kept).unwrap(), "scratch\n");
    let (st, _) = h.file_op("revert", approved).await;
    assert_eq!(st, StatusCode::CONFLICT, "an approval works once");
    h.close();
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_workbench_runtime_negative_stale_version_plan_mode_freeze_and_bad_input() {
    let h = Harness::new("neg");
    h.mode("auto").await;
    fs::write(h.file("主.rs"), "seen\n").unwrap();
    let version = h.entry("主.rs").await["version"].clone();
    fs::write(h.file("主.rs"), "newer\n").unwrap();
    let body = json!({"path": "主.rs", "version": version});
    let (st, res) = h.file_op("revert", body.clone()).await;
    assert_eq!(st, StatusCode::CONFLICT);
    assert_eq!(res["error"], "concurrent_edit_detected");
    assert_eq!(fs::read_to_string(h.file("主.rs")).unwrap(), "newer\n");
    let backup = h.file(res["recovery_path"].as_str().unwrap());
    assert_eq!(fs::read_to_string(backup).unwrap(), "newer\n");

    let current = h.entry("主.rs").await["version"].clone();
    let good = json!({"path": "主.rs", "version": current});
    for (op, bad, expected) in [
        ("shred", good.clone(), StatusCode::NOT_FOUND),
        ("revert", json!({"path": "主.rs"}), StatusCode::BAD_REQUEST),
        (
            "revert",
            json!({"path": "other.txt", "version": current}),
            StatusCode::BAD_REQUEST,
        ),
        (
            "stage",
            json!({"path": "../escape"}),
            StatusCode::BAD_REQUEST,
        ),
    ] {
        let (st, res) = h.file_op(op, bad).await;
        assert_eq!(st, expected, "{op}: {res}");
    }

    fs::create_dir_all(h.file("only-here")).unwrap();
    let (st, frozen) = h
        .call(
            "POST",
            "/api/workspace/freeze",
            json!({"boundary_dir": h.file("only-here")}),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{frozen}");
    let (st, res) = h.file_op("revert", good.clone()).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    assert_eq!(res["error"], "freeze_boundary_violation");
    let (st, _) = h
        .call(
            "POST",
            "/api/workspace/unfreeze",
            json!({"owner_token": frozen["owner_token"]}),
        )
        .await;
    assert_eq!(st, StatusCode::OK);

    h.mode("plan").await;
    for op in ["stage", "revert"] {
        let (st, res) = h.file_op(op, good.clone()).await;
        assert_eq!(st, StatusCode::FORBIDDEN);
        assert_eq!(res["error"], "permission_mode_plan_readonly");
    }
    assert_eq!(fs::read_to_string(h.file("主.rs")).unwrap(), "newer\n");
    assert_eq!(
        git(&h.base.join("ws"), &["diff", "--cached", "--name-only"]),
        ""
    );
    h.close();
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_diff_annotation_api_positive_persists_moves_and_builds_prompt() {
    let h = Harness::new("ann");
    fs::write(h.file("主.rs"), "fn a() {\n    y();\n}\n").unwrap();
    let oid = h.entry("主.rs").await["version"]["worktree"]["oid"].clone();
    let (st, made) = h
        .call(
            "POST",
            "/api/git/annotations",
            json!({"path": "主.rs", "line": 2, "note": " 这里\n要判空 ", "worktree_oid": oid}),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{made}");
    fs::write(h.file("主.rs"), "// new\nfn a() {\n    y();\n}\n").unwrap();
    let (_, list) = h.call("GET", "/api/git/annotations", json!({})).await;
    assert_eq!(
        list["annotations"][0]["anchor"],
        json!({"state": "moved", "line": 3})
    );
    assert_eq!(
        list["prompt"],
        "[file:主.rs#L3] 这里 要判空\n  该行原文：    y();\n"
    );

    let ids = json!([made["annotation_id"]]);
    let (_, res) = h
        .call(
            "POST",
            "/api/git/annotations/status",
            json!({"annotation_ids": ids, "status": "sent"}),
        )
        .await;
    assert_eq!(res["updated"], 1);
    let (_, list) = h.call("GET", "/api/git/annotations", json!({})).await;
    assert_eq!(list["prompt"], "", "sent notes are not sent again");
    let uri = format!(
        "/api/git/annotations/{}",
        made["annotation_id"].as_str().unwrap()
    );
    assert_eq!(h.call("DELETE", &uri, json!({})).await.0, StatusCode::OK);
    assert_eq!(
        h.call("DELETE", &uri, json!({})).await.0,
        StatusCode::NOT_FOUND
    );
    h.close();
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_diff_annotation_api_negative_missing_anchor_stale_file_and_other_project() {
    let h = Harness::new("ann-neg");
    fs::write(h.file("主.rs"), "fn a() {\n    y();\n}\n").unwrap();
    let oid = h.entry("主.rs").await["version"]["worktree"]["oid"].clone();
    let note = |line: usize, note: &str, oid: &Value| json!({"path": "主.rs", "line": line, "note": note, "worktree_oid": oid});
    for (body, expected) in [
        (note(9, "x", &oid), StatusCode::BAD_REQUEST),
        (note(2, "  ", &oid), StatusCode::BAD_REQUEST),
        (note(2, "x", &json!("0".repeat(40))), StatusCode::CONFLICT),
    ] {
        let (st, res) = h.call("POST", "/api/git/annotations", body).await;
        assert_eq!(st, expected, "{res}");
    }
    let (st, made) = h
        .call("POST", "/api/git/annotations", note(2, "改名", &oid))
        .await;
    assert_eq!(st, StatusCode::OK);
    fs::write(h.file("主.rs"), "fn a() {}\n").unwrap();
    let (_, list) = h.call("GET", "/api/git/annotations", json!({})).await;
    assert_eq!(list["annotations"][0]["anchor"]["state"], "anchor_missing");
    assert_eq!(list["prompt"], "", "a lost anchor is never sent to a model");

    let other = h.base.join("other-project");
    init_repo(&other);
    let (st, res) = h
        .call("POST", "/api/workspaces", json!({"root_path": other}))
        .await;
    assert_eq!(st, StatusCode::OK, "{res}");
    let (st, res) = h
        .call(
            "POST",
            "/api/workspaces/switch",
            json!({"workspace_id": res["workspace"]["workspace_id"]}),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{res}");
    let (_, list) = h.call("GET", "/api/git/annotations", json!({})).await;
    assert_eq!(list["annotations"], json!([]));
    let (_, res) = h
        .call(
            "POST",
            "/api/git/annotations/status",
            json!({"annotation_ids": [made["annotation_id"]], "status": "resolved"}),
        )
        .await;
    assert_eq!(res["updated"], 0, "another project cannot change the note");
    h.close();
}

#[tokio::test]
async fn contract_pty_routes_positive_resize_list_and_stream_without_persisting_output() {
    let h = Harness::new("pty");
    let (code, body) = h.call("POST", "/api/pty/spawn", json!({})).await;
    assert_eq!(code, StatusCode::OK, "{body}");
    let sid = body["session"]["session_id"].as_str().unwrap().to_string();
    let (code, body) = h.call("GET", "/api/pty/sessions", json!({})).await;
    assert_eq!(code, StatusCode::OK);
    assert_eq!(body["sessions"][0]["session_id"], sid.as_str());

    let mut rx = h.state.pty_tx.subscribe();
    let (code, _) = h
        .call(
            "POST",
            "/api/pty/resize",
            json!({"session_id": sid, "cols": 91, "rows": 27}),
        )
        .await;
    assert_eq!(code, StatusCode::OK);
    h.state
        .pty_host
        .write_command(&sid, "echo size=$(stty size)")
        .unwrap();
    let mut seen = String::new();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !seen.contains("size=27 91") && std::time::Instant::now() < deadline {
        if let Ok(Ok(studio_workbench::pty_host::PtyEvent::Output { text, .. })) =
            tokio::time::timeout(std::time::Duration::from_millis(200), rx.recv()).await
        {
            seen.push_str(&text);
        }
    }
    assert!(seen.contains("size=27 91"), "{seen}");
    let stored = h
        .state
        .kernel_store
        .lock()
        .unwrap()
        .studio_events_since(0, 500)
        .unwrap();
    assert!(stored
        .iter()
        .all(|e| !e.payload_json.contains("size=27 91")));
    h.state.pty_host.close_all();
}

#[tokio::test]
async fn contract_pty_routes_negative_reject_other_project_unknown_session_and_destructive_command()
{
    let h = Harness::new("ptyneg");
    let other = h.base.join("other");
    fs::create_dir_all(&other).unwrap();
    let foreign = h.state.pty_host.spawn_session(other).unwrap().session_id;
    for (method, uri, body) in [
        (
            "GET",
            format!("/api/pty/read?session_id={foreign}&after_seq=0"),
            json!({}),
        ),
        (
            "POST",
            "/api/pty/resize".into(),
            json!({"session_id": foreign, "cols": 80, "rows": 24}),
        ),
        (
            "POST",
            "/api/pty/interrupt".into(),
            json!({"session_id": foreign}),
        ),
        (
            "POST",
            "/api/pty/close".into(),
            json!({"session_id": foreign}),
        ),
    ] {
        let (code, body) = h.call(method, &uri, body).await;
        assert_eq!(code, StatusCode::CONFLICT, "{uri}");
        assert_eq!(body["error"], "pty_session_workspace_mismatch");
    }
    let (_, body) = h.call("GET", "/api/pty/sessions", json!({})).await;
    assert_eq!(body["sessions"], json!([]));
    let (code, _) = h
        .call(
            "POST",
            "/api/pty/resize",
            json!({"session_id": "nope", "cols": 80, "rows": 24}),
        )
        .await;
    assert_eq!(code, StatusCode::NOT_FOUND);

    let (_, body) = h.call("POST", "/api/pty/spawn", json!({})).await;
    let sid = body["session"]["session_id"].as_str().unwrap().to_string();
    let (code, _) = h
        .call(
            "POST",
            "/api/pty/write",
            json!({"session_id": sid, "command": "rm -rf /"}),
        )
        .await;
    assert_eq!(code, StatusCode::FORBIDDEN);
    h.state.pty_host.close_all();
}

impl Harness {
    async fn approved(&self, uri: &str, mut body: Value) -> (StatusCode, Value) {
        let (code, first) = self.call("POST", uri, body.clone()).await;
        let Some(id) = first["approval"]["approval_id"].as_str() else {
            return (code, first);
        };
        let (code, _) = self
            .call(
                "POST",
                &format!("/api/approvals/{id}/allow_once"),
                json!({}),
            )
            .await;
        assert_eq!(code, StatusCode::OK);
        body["approval_id"] = json!(id);
        self.call("POST", uri, body).await
    }
}

#[tokio::test]
async fn contract_worktree_api_positive_creates_preflights_and_recovers_a_lane() {
    let h = Harness::new("lane");
    // Switch explicitly to `ask` to verify the Ask-mode approval gate (new threads default to `auto`).
    let (_, thr_id) = h.state.active_scope();
    let (mode_st, _) = h
        .call(
            "POST",
            &format!("/api/threads/{thr_id}/permission-mode"),
            json!({"permission_mode": "ask"}),
        )
        .await;
    assert_eq!(mode_st, StatusCode::OK);
    let (_, first) = h
        .call(
            "POST",
            "/api/git/worktrees",
            json!({"lane_id": "fix", "planned_paths": ["other.txt"]}),
        )
        .await;
    assert_eq!(first["status"], "approval_required");
    let (_, body) = h.call("GET", "/api/git/worktrees", json!({})).await;
    assert_eq!(body["lanes"], json!([]), "nothing runs before approval");

    let (code, body) = h
        .approved(
            "/api/git/worktrees",
            json!({"lane_id": "fix", "planned_paths": ["other.txt"]}),
        )
        .await;
    assert_eq!(code, StatusCode::OK, "{body}");
    let lane = PathBuf::from(body["receipt"]["lane"]["path"].as_str().unwrap());
    fs::write(lane.join("other.txt"), "lane\n").unwrap();
    fs::write(lane.join("主.rs"), "fn b() {}\n").unwrap();
    git(&lane, &["commit", "-q", "-am", "lane"]);
    fs::write(h.file("other.txt"), "main\n").unwrap();
    git(&h.base.join("ws"), &["commit", "-q", "-am", "main"]);

    let (code, body) = h
        .call(
            "POST",
            "/api/git/preflight-merge",
            json!({"source": "studio/fix"}),
        )
        .await;
    assert_eq!(code, StatusCode::OK, "{body}");
    assert_eq!(body["preflight"]["clean"], false);
    assert_eq!(body["preflight"]["conflicts"][0]["path"], "other.txt");
    assert_eq!(body["outside_plan"], json!(["主.rs"]));

    let (code, body) = h
        .approved("/api/git/worktrees/remove", json!({"lane_id": "fix"}))
        .await;
    assert_eq!(code, StatusCode::OK, "{body}");
    assert!(!lane.exists());
}

#[tokio::test]
async fn contract_worktree_api_negative_overlap_unsaved_work_estop_and_bad_revision() {
    let h = Harness::new("laneneg");
    let (_, body) = h
        .approved(
            "/api/git/worktrees",
            json!({"lane_id": "one", "planned_paths": ["src"]}),
        )
        .await;
    let lane = PathBuf::from(body["receipt"]["lane"]["path"].as_str().unwrap());
    let (code, body) = h
        .approved(
            "/api/git/worktrees",
            json!({"lane_id": "two", "planned_paths": ["src/a.rs"]}),
        )
        .await;
    assert_eq!(code, StatusCode::CONFLICT);
    assert_eq!(body["error"], "lane_path_overlap");
    assert_eq!(body["other_lane"], "one");

    fs::write(lane.join("draft.txt"), "draft\n").unwrap();
    let (code, body) = h
        .approved("/api/git/worktrees/remove", json!({"lane_id": "one"}))
        .await;
    assert_eq!(code, StatusCode::CONFLICT);
    assert_eq!(body["paths"], json!(["draft.txt"]));
    assert!(lane.join("draft.txt").is_file());

    let (code, _) = h
        .call(
            "POST",
            "/api/git/preflight-merge",
            json!({"source": "--output=/tmp/x"}),
        )
        .await;
    assert_eq!(code, StatusCode::UNPROCESSABLE_ENTITY);
    h.state.estop.trigger_estop("test");
    let (code, _) = h
        .call(
            "POST",
            "/api/git/worktrees/remove",
            json!({"lane_id": "one"}),
        )
        .await;
    assert_eq!(code, StatusCode::CONFLICT);
}
