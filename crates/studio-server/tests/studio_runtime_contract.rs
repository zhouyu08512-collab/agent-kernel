use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use rusqlite::Connection;
use serde_json::{json, Value};
use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};
use std::sync::{mpsc, Arc};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use studio_gateway::model_gateway::official_allowlisted_hosts;
use studio_glacier::egress_client::encode_base64;
use studio_glacier::kernel_store::KernelStore;
use studio_glacier::process_supervisor::is_process_group_dead_esrch;
use studio_seams::{
    ActionId, ActionIntent, ActionState, CapabilityGrant, LeaseEpoch, TargetIdentity, TaskId,
};
use studio_server::studio_runtime::{build_studio_router, StudioAppState, StudioServerConfig};
use tower::ServiceExt;

fn init_temp_git_repo(dir: &Path) {
    let run = |args: &[&str]| {
        let out = Command::new("git")
            .args(args)
            .current_dir(dir)
            .output()
            .expect("git");
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
    };
    run(&["init"]);
    run(&["config", "user.email", "test@studio-next.local"]);
    run(&["config", "user.name", "Studio Test"]);
    fs::write(
        dir.join("sample.rs"),
        "pub fn greet() -> &'static str {\n    \"hello_v1\"\n}\n",
    )
    .expect("write sample");
    run(&["add", "sample.rs"]);
    run(&["commit", "-m", "init"]);
}

fn write_mock_hyperdive_bin(dir: &Path) -> PathBuf {
    let bin = dir.join("mock-hyperdive.sh");
    fs::write(
        &bin,
        "#!/bin/sh\necho '{\"ok\":true,\"dry_run\":true,\"wal_wired\":true,\"backend\":\"codex_app_server\"}'\n",
    )
    .expect("write mock bin");
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).expect("chmod");
    bin
}

fn unique_tmp_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let dir = PathBuf::from(format!("/tmp/sn-srv-{tag}-{}-{nanos}", std::process::id()));
    fs::create_dir_all(&dir).expect("mkdir");
    dir
}

struct LocalMockLlm {
    endpoint_url: String,
    stop: Arc<AtomicBool>,
}

impl LocalMockLlm {
    fn start() -> Self {
        Self::start_with_model("local-test-model")
    }

    fn start_with_model(model_name: &str) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind local mock llm");
        let addr = listener.local_addr().expect("local mock addr");
        listener.set_nonblocking(true).expect("nonblocking");
        let stop = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&stop);
        let model = model_name.to_string();
        thread::spawn(move || {
            let mut turn_seq: u64 = 0;
            let models_body = format!("{{\"data\":[{{\"id\":\"{model}\"}}]}}");
            while !flag.load(AtomicOrdering::Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
                        let mut buf = [0u8; 4096];
                        let n = stream.read(&mut buf).unwrap_or(0);
                        let req_head = String::from_utf8_lossy(&buf[..n]);
                        let resp = if req_head.starts_with("GET ") {
                            format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                                models_body.len(),
                                models_body
                            )
                        } else {
                            turn_seq += 1;
                            let sse_body = format!(
                                "data: {{\"model\":\"{model}\",\"choices\":[{{\"delta\":{{\"content\":\"第{turn_seq}轮第一句已收到。\"}}}}]}}\n\ndata: {{\"model\":\"{model}\",\"choices\":[{{\"delta\":{{\"content\":\"第{turn_seq}轮第二句继续推进。\"}}}}]}}\n\ndata: [DONE]\n\n"
                            );
                            format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                                sse_body.len(),
                                sse_body
                            )
                        };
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

impl Drop for LocalMockLlm {
    fn drop(&mut self) {
        self.stop.store(true, AtomicOrdering::Relaxed);
    }
}

async fn register_local_mock_llm(
    app: &axum::Router,
    token: &str,
    slot_id: &str,
    mock: &LocalMockLlm,
) {
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/accounts")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "slot_id": slot_id,
                        "label": "Local Mock LLM",
                        "vendor": "custom_api",
                        "dialect": "openai_compat",
                        "endpoint_url": mock.endpoint_url,
                        "target_host": "127.0.0.1",
                        "model_id": "local-test-model"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .expect("register local mock llm");
    assert_eq!(resp.status(), StatusCode::OK);
}

#[tokio::test]
async fn contract_studio_runtime_positive_bootstrap_partner_chat_memory_export_and_estop() {
    let tmp = unique_tmp_dir("pos");
    init_temp_git_repo(&tmp);
    let mock_hd = write_mock_hyperdive_bin(&tmp);
    let mock_llm = LocalMockLlm::start();
    let web_dir = tmp.join("web");
    fs::create_dir_all(&web_dir).expect("web");
    fs::write(
        web_dir.join("index.html"),
        "<!doctype html><title>Test</title>",
    )
    .expect("index");

    let token = "studio-contract-test-token-123456";
    let state = StudioAppState::try_new(StudioServerConfig {
        workspace_root: tmp.clone(),
        data_dir: tmp.join("data"),
        web_dir: Some(web_dir),
        hyperdive_bin: Some(mock_hd),
        bearer_token: token.to_string(),
    })
    .expect("state");
    let app = build_studio_router(state.clone());
    set_active_thread_auto_mode(&app, &state, token).await;
    register_local_mock_llm(&app, token, "local-mock", &mock_llm).await;

    let boot_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/bootstrap")
                .header("authorization", format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .expect("bootstrap");
    assert_eq!(boot_resp.status(), StatusCode::OK);
    let boot_json: Value =
        serde_json::from_slice(&boot_resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(boot_json["product_verdict"], "UNVERIFIED");
    assert_eq!(boot_json["roster"][0]["id"], "partner");
    assert_eq!(boot_json["roster"][0]["display_name"], "搭档");

    let chat_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/chat/send")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "text": "帮我梳理这个项目的目标",
                        "bot_id": "partner",
                        "provider": "auto",
                        "assist": {
                            "recommend_workflow": true,
                            "convert_to_professional_spec": true,
                            "guided_clarification": false,
                            "execute_verbatim": false
                        }
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .expect("chat");
    assert_eq!(chat_resp.status(), StatusCode::OK);
    let chat_json: Value =
        serde_json::from_slice(&chat_resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(chat_json["ok"], true);
    assert_eq!(chat_json["assistant_message"]["bot_name"], "搭档");
    assert!(chat_json["sentences_streamed"].as_u64().unwrap_or(0) >= 2);

    let mem_add = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/memory/add")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "item_id": "fact-1",
                        "entity_key": "architecture",
                        "body": "默认使用搭档总控",
                        "kind": "verified_fact"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .expect("mem add");
    assert_eq!(mem_add.status(), StatusCode::OK);

    let export_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/memory/export")
                .header("authorization", format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .expect("export");
    assert_eq!(export_resp.status(), StatusCode::OK);

    let tts_preview = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/voice/tts")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "text": "**第一句** [链接](https://example.com)。第二句完成。",
                        "synthesize_audio": false
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .expect("tts preview");
    assert_eq!(tts_preview.status(), StatusCode::OK);
    let tts_json: Value =
        serde_json::from_slice(&tts_preview.into_body().collect().await.unwrap().to_bytes())
            .unwrap();
    assert_eq!(tts_json["sentences"][0], "第一句 链接。");

    let pty_spawn = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/pty/spawn")
                .header("authorization", format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .expect("pty spawn");
    assert_eq!(pty_spawn.status(), StatusCode::OK);
    let pty_json: Value =
        serde_json::from_slice(&pty_spawn.into_body().collect().await.unwrap().to_bytes()).unwrap();
    let pty_id = pty_json["session"]["session_id"]
        .as_str()
        .unwrap()
        .to_string();

    let pty_bad = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/pty/write")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({"session_id": pty_id, "command": "rm -rf /"}).to_string(),
                ))
                .unwrap(),
        )
        .await
        .expect("pty bad");
    assert_eq!(pty_bad.status(), StatusCode::FORBIDDEN);

    let pty_close = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/pty/close")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(json!({"session_id": pty_id}).to_string()))
                .unwrap(),
        )
        .await
        .expect("pty close");
    assert_eq!(pty_close.status(), StatusCode::OK);

    fs::write(
        tmp.join("sample.rs"),
        "pub fn greet() -> &'static str {\n    \"hello_v2\"\n}\n",
    )
    .expect("edit sample");
    fs::write(tmp.join("untracked_note.txt"), "keep_me").expect("untracked");

    let diff_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/git/diff")
                .header("authorization", format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .expect("git diff");
    assert_eq!(diff_resp.status(), StatusCode::OK);
    let diff_json: Value =
        serde_json::from_slice(&diff_resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(diff_json["files"][0]["path"], "sample.rs");
    assert_eq!(diff_json["files"][0]["added"], 1);
    assert_eq!(diff_json["files"][0]["removed"], 1);

    let cp_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/git/checkpoint")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(json!({"checkpoint_id": "cp-s4"}).to_string()))
                .unwrap(),
        )
        .await
        .expect("checkpoint");
    assert_eq!(cp_resp.status(), StatusCode::OK);

    fs::write(
        tmp.join("sample.rs"),
        "pub fn greet() -> &'static str {\n    \"hello_v3\"\n}\n",
    )
    .expect("edit sample v3");

    let undo_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/git/undo")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(json!({"checkpoint_id": "cp-s4"}).to_string()))
                .unwrap(),
        )
        .await
        .expect("undo");
    assert_eq!(undo_resp.status(), StatusCode::OK);
    let undo_json: Value =
        serde_json::from_slice(&undo_resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(undo_json["receipt"]["dialogue_rolled_back_first"], true);
    assert!(fs::read_to_string(tmp.join("sample.rs"))
        .unwrap()
        .contains("hello_v2"));
    assert!(tmp.join("untracked_note.txt").exists());

    let double_undo = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/git/undo")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(json!({"checkpoint_id": "cp-s4"}).to_string()))
                .unwrap(),
        )
        .await
        .expect("double undo");
    assert_eq!(double_undo.status(), StatusCode::CONFLICT);

    let review_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/review/verify")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "author_vendor": "openai",
                        "changed_prod_lines": 180,
                        "touches_security_or_seam": true,
                        "findings": [
                            {
                                "finding_id": "f-real",
                                "reviewer_vendor": "google",
                                "file_path": "sample.rs",
                                "line_number": 2,
                                "quoted_source_line": "\"hello_v2\"",
                                "severity": "minor",
                                "message": "verified real line"
                            },
                            {
                                "finding_id": "f-hallucinated",
                                "reviewer_vendor": "google",
                                "file_path": "sample.rs",
                                "line_number": 2,
                                "quoted_source_line": "non_existent_symbol()",
                                "severity": "major",
                                "message": "hallucinated quote"
                            }
                        ]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .expect("review verify");
    assert_eq!(review_resp.status(), StatusCode::OK);
    let review_json: Value =
        serde_json::from_slice(&review_resp.into_body().collect().await.unwrap().to_bytes())
            .unwrap();
    assert_eq!(review_json["mode"], "cross_vendor_full_head");
    assert_eq!(review_json["accepted"].as_array().unwrap().len(), 1);
    assert_eq!(review_json["dropped_hallucinations"][0], "f-hallucinated");

    let vt_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/hyperdive/visual-task")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "goal": "点击计算器 13578",
                        "backend": "codex",
                        "model_id": "gpt-6-luna",
                        "effort": "low",
                        "mode": "drive_mouse_only",
                        "dry_run": true
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .expect("visual task");
    assert!(
        vt_resp.status() == StatusCode::OK || vt_resp.status() == StatusCode::SERVICE_UNAVAILABLE
    );

    let receipt = state.estop.trigger_estop("contract_test");
    assert!(state.estop.is_engaged());
    assert_eq!(state.estop.current_epoch(), receipt.epoch);

    let _ = fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn contract_studio_runtime_negative_blocks_unauthenticated_traversal_and_chat_during_estop() {
    let tmp = unique_tmp_dir("neg");
    let web_dir = tmp.join("web");
    fs::create_dir_all(&web_dir).expect("web");
    fs::write(web_dir.join("index.html"), "<!doctype html>").expect("index");
    fs::write(tmp.join("secret.txt"), "top_secret").expect("secret");

    assert!(StudioAppState::try_new(StudioServerConfig {
        workspace_root: tmp.clone(),
        data_dir: tmp.join("data"),
        web_dir: Some(web_dir.clone()),
        hyperdive_bin: None,
        bearer_token: "short".to_string(),
    })
    .is_err());

    let token = "studio-contract-test-token-abcdef";
    let state = StudioAppState::try_new(StudioServerConfig {
        workspace_root: tmp.clone(),
        data_dir: tmp.join("data"),
        web_dir: Some(web_dir),
        hyperdive_bin: None,
        bearer_token: token.to_string(),
    })
    .expect("state");
    let app = build_studio_router(state.clone());

    let unauth = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/bootstrap")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .expect("unauth");
    assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);

    let traversal = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/assets/..%2F..%2Fsecret.txt")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .expect("traversal");
    assert!(
        traversal.status() == StatusCode::FORBIDDEN || traversal.status() == StatusCode::NOT_FOUND
    );

    state.estop.trigger_estop("engaged_for_negative_test");
    let blocked_chat = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/chat/send")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(json!({"text": "继续操作"}).to_string()))
                .unwrap(),
        )
        .await
        .expect("blocked chat");
    assert_eq!(blocked_chat.status(), StatusCode::CONFLICT);

    let same_vendor = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/review/verify")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "author_vendor": "openai",
                        "changed_prod_lines": 250,
                        "touches_security_or_seam": true,
                        "findings": [{
                            "finding_id": "f-same",
                            "reviewer_vendor": "openai",
                            "file_path": "secret.txt",
                            "line_number": 1,
                            "quoted_source_line": "top_secret",
                            "severity": "blocker",
                            "message": "same vendor must fail"
                        }]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .expect("same vendor");
    assert_eq!(same_vendor.status(), StatusCode::CONFLICT);

    let vt_estop = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/hyperdive/visual-task")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "goal": "点击计算器",
                        "mode": "drive_mouse_only",
                        "dry_run": true
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .expect("vt estop");
    assert_eq!(vt_estop.status(), StatusCode::CONFLICT);

    let code = state.estop.issue_reset_code().expect("reset code");
    state.estop.human_reset(&code).expect("reset");
    let vt_bad_mode = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/hyperdive/visual-task")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "goal": "点击计算器",
                        "mode": "observe",
                        "dry_run": true
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .expect("vt bad mode");
    assert_eq!(vt_bad_mode.status(), StatusCode::BAD_REQUEST);

    let _ = fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn contract_studio_runtime_positive_dev501_wal_recovery_concurrency_budget_and_freeze() {
    let tmp = unique_tmp_dir("dev501-pos");
    init_temp_git_repo(&tmp);
    let data_dir = tmp.join("data");
    fs::create_dir_all(&data_dir).expect("data dir");

    {
        let mut seed_store = KernelStore::open(
            &data_dir.join("kernel.sqlite"),
            LeaseEpoch(1),
            official_allowlisted_hosts(),
        )
        .expect("seed kernel store");
        let root = TaskId::try_new("root-crash").unwrap();
        for (aid, ch) in [
            ("crash-verify", "1"),
            ("crash-fail", "2"),
            ("crash-unres", "3"),
        ] {
            let intent = ActionIntent {
                action_id: ActionId::try_new(aid).unwrap(),
                task_id: TaskId::try_new("task-crash").unwrap(),
                intent_revision: 1,
                lease_epoch: LeaseEpoch(1),
                target: TargetIdentity {
                    pid: 9999,
                    process_start_time_us: 1,
                    window_id: 0,
                    bundle_id: "test".to_string(),
                },
                permission: CapabilityGrant::WorkspaceWrite,
                expires_at_ms: u64::MAX / 2,
                payload_sha256: ch.repeat(64),
            };
            let id = intent.action_id.clone();
            seed_store.propose_intent(intent, &root, 1_000).unwrap();
            seed_store.authorize_intent(&id, 1_001).unwrap();
            seed_store.prepare_intent(&id, 1_002).unwrap();
            seed_store.begin_dispatching(&id, 1_003, 0, false).unwrap();
        }
    }

    let token = "studio-dev501-positive-token-123456";
    let state = StudioAppState::try_new(StudioServerConfig {
        workspace_root: tmp.clone(),
        data_dir: data_dir.clone(),
        web_dir: None,
        hyperdive_bin: None,
        bearer_token: token.to_string(),
    })
    .expect("state with crash recovery");
    assert_eq!(state.recovered_on_startup.len(), 3);
    let app = build_studio_router(state.clone());
    set_active_thread_auto_mode(&app, &state, token).await;

    let unres_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/kernel/unresolved")
                .header("authorization", format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .expect("unresolved");
    assert_eq!(unres_resp.status(), StatusCode::OK);
    let unres_json: Value =
        serde_json::from_slice(&unres_resp.into_body().collect().await.unwrap().to_bytes())
            .unwrap();
    assert_eq!(unres_json["intents"].as_array().unwrap().len(), 3);

    let outbox_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/kernel/outbox")
                .header("authorization", format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .expect("outbox");
    assert_eq!(outbox_resp.status(), StatusCode::OK);
    let outbox_json: Value =
        serde_json::from_slice(&outbox_resp.into_body().collect().await.unwrap().to_bytes())
            .unwrap();
    assert_eq!(outbox_json["pending"][0]["lane"], "control");
    assert_eq!(
        outbox_json["pending"][0]["topic"],
        "intent.recovered_unknown"
    );

    for (aid, res_kind) in [
        ("crash-verify", "verified"),
        ("crash-fail", "failed"),
        ("crash-unres", "unresolved"),
    ] {
        let r = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/kernel/unresolved/resolve")
                    .header("authorization", format!("Bearer {token}"))
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({"action_id": aid, "resolution": res_kind, "reason": "human_check"})
                            .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .expect("resolve");
        assert_eq!(r.status(), StatusCode::OK);
    }
    let replay_resolve = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/kernel/unresolved/resolve")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({"action_id": "crash-verify", "resolution": "failed"}).to_string(),
                ))
                .unwrap(),
        )
        .await
        .expect("re-resolve");
    assert_eq!(replay_resolve.status(), StatusCode::CONFLICT);

    let sub = tmp.join("sub");
    fs::create_dir_all(&sub).expect("sub");
    let freeze_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/workspace/freeze")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(json!({"boundary_dir": "sub"}).to_string()))
                .unwrap(),
        )
        .await
        .expect("freeze");
    assert_eq!(freeze_resp.status(), StatusCode::OK);
    let freeze_json: Value =
        serde_json::from_slice(&freeze_resp.into_body().collect().await.unwrap().to_bytes())
            .unwrap();
    let owner_token = freeze_json["owner_token"].as_str().unwrap().to_string();
    assert_eq!(owner_token.len(), 32);

    let freeze_status = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/workspace/freeze")
                .header("authorization", format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .expect("freeze status");
    let freeze_status_json: Value = serde_json::from_slice(
        &freeze_status
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes(),
    )
    .unwrap();
    assert_eq!(freeze_status_json["freeze"]["active"], true);
    assert!(freeze_status_json.get("owner_token").is_none());

    let budget_set = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/kernel/budget")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({"root_task_id": "root-dev501", "limit_units": 10}).to_string(),
                ))
                .unwrap(),
        )
        .await
        .expect("budget set");
    assert_eq!(budget_set.status(), StatusCode::OK);

    let mut handles = Vec::new();
    for i in 0..10 {
        let app_c = app.clone();
        let tok_c = token.to_string();
        handles.push(tokio::spawn(async move {
            let resp = app_c
                .oneshot(
                    Request::builder()
                        .method("POST")
                        .uri("/api/workspace/write")
                        .header("authorization", format!("Bearer {tok_c}"))
                        .header("content-type", "application/json")
                        .body(Body::from(
                            json!({
                                "path": "sub/concurrent.txt",
                                "content": format!("write-{i}"),
                                "action_id": "same-concurrent-action-01",
                                "root_task_id": "root-dev501",
                                "estimated_cost_units": 6
                            })
                            .to_string(),
                        ))
                        .unwrap(),
                )
                .await
                .expect("concurrent write");
            resp.status()
        }));
    }
    let mut ok_count = 0usize;
    let mut conflict_count = 0usize;
    for h in handles {
        match h.await.unwrap() {
            StatusCode::OK => ok_count += 1,
            StatusCode::CONFLICT => conflict_count += 1,
            other => panic!("unexpected status in concurrency test: {other}"),
        }
    }
    assert_eq!(ok_count, 1);
    assert_eq!(conflict_count, 9);
    assert!(tmp.join("sub/concurrent.txt").is_file());

    let over_budget = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/workspace/write")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "path": "sub/over_budget.txt",
                        "content": "should_not_write",
                        "action_id": "over-budget-action-02",
                        "root_task_id": "root-dev501",
                        "estimated_cost_units": 6
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .expect("over budget write");
    assert_eq!(over_budget.status(), StatusCode::CONFLICT);
    assert!(!tmp.join("sub/over_budget.txt").exists());

    let unfreeze_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/workspace/unfreeze")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(json!({"owner_token": owner_token}).to_string()))
                .unwrap(),
        )
        .await
        .expect("unfreeze");
    assert_eq!(unfreeze_resp.status(), StatusCode::OK);

    let wal_state = state
        .action_wal
        .lock()
        .unwrap()
        .record(&ActionId::try_new("same-concurrent-action-01").unwrap())
        .unwrap()
        .state;
    assert_eq!(wal_state, ActionState::Verified);

    let _ = fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn contract_studio_runtime_negative_dev501_blocks_unsafe_paths_symlinks_wrong_owner_and_unattended_pty(
) {
    let base = unique_tmp_dir("dev501-neg");
    let workspace = base.join("ws");
    let outside = base.join("outside");
    let sub = workspace.join("sub");
    fs::create_dir_all(&sub).expect("sub");
    fs::create_dir_all(&outside).expect("outside");
    init_temp_git_repo(&workspace);

    let token = "studio-dev501-negative-token-abcdef";
    let home_path = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/Users/example"));
    for unsafe_root in [
        PathBuf::from("/"),
        home_path.clone(),
        home_path.join(".ssh"),
        PathBuf::from("/System"),
    ] {
        assert!(StudioAppState::try_new(StudioServerConfig {
            workspace_root: unsafe_root,
            data_dir: base.join("data-bad"),
            web_dir: None,
            hyperdive_bin: None,
            bearer_token: token.to_string(),
        })
        .is_err());
    }

    let symlink_ws = base.join("symlink_ws");
    symlink(&workspace, &symlink_ws).expect("symlink ws");
    assert!(StudioAppState::try_new(StudioServerConfig {
        workspace_root: symlink_ws,
        data_dir: base.join("data-sym"),
        web_dir: None,
        hyperdive_bin: None,
        bearer_token: token.to_string(),
    })
    .is_err());

    let state = StudioAppState::try_new(StudioServerConfig {
        workspace_root: workspace.clone(),
        data_dir: base.join("data"),
        web_dir: None,
        hyperdive_bin: None,
        bearer_token: token.to_string(),
    })
    .expect("valid workspace state");
    let app = build_studio_router(state.clone());
    set_active_thread_auto_mode(&app, &state, token).await;

    let cp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/git/checkpoint")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({"checkpoint_id": "cp-frozen-check"}).to_string(),
                ))
                .unwrap(),
        )
        .await
        .expect("cp");
    assert_eq!(cp.status(), StatusCode::OK);

    let freeze = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/workspace/freeze")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(json!({"boundary_dir": "sub"}).to_string()))
                .unwrap(),
        )
        .await
        .expect("freeze sub");
    assert_eq!(freeze.status(), StatusCode::OK);

    let bad_unfreeze = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/workspace/unfreeze")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({"owner_token": "wrong-owner-token"}).to_string(),
                ))
                .unwrap(),
        )
        .await
        .expect("bad unfreeze");
    assert_eq!(bad_unfreeze.status(), StatusCode::FORBIDDEN);

    let outside_write = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/workspace/write")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({"path": "sample.rs", "content": "outside_frozen_sub"}).to_string(),
                ))
                .unwrap(),
        )
        .await
        .expect("outside sub write");
    assert_eq!(outside_write.status(), StatusCode::FORBIDDEN);

    let escape_link = sub.join("escape_link");
    symlink(&outside, &escape_link).expect("escape link");
    let sym_escape = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/workspace/write")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({"path": "sub/escape_link/pwn.txt", "content": "nope"}).to_string(),
                ))
                .unwrap(),
        )
        .await
        .expect("symlink escape");
    assert_eq!(sym_escape.status(), StatusCode::FORBIDDEN);

    let deep = sub.join("a").join("b");
    fs::create_dir_all(&deep).expect("deep");
    let deep_link = sub.join("deep_link");
    symlink(&deep, &deep_link).expect("deep link");
    let lex_mismatch = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/workspace/write")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "path": "sub/deep_link/../../escaped_lex.txt",
                        "content": "nope"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .expect("lex mismatch");
    assert_eq!(lex_mismatch.status(), StatusCode::FORBIDDEN);

    let outer_link = outside.join("outer_link_to_sub");
    symlink(&sub, &outer_link).expect("outer link");
    let unlink_outer = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/workspace/write")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "path": outer_link.display().to_string(),
                        "is_unlink_or_move_source": true
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .expect("unlink outer link");
    assert_eq!(unlink_outer.status(), StatusCode::FORBIDDEN);
    assert!(fs::symlink_metadata(&outer_link).is_ok());

    let frozen_undo = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/git/undo")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({"checkpoint_id": "cp-frozen-check"}).to_string(),
                ))
                .unwrap(),
        )
        .await
        .expect("frozen undo");
    assert_eq!(frozen_undo.status(), StatusCode::FORBIDDEN);

    let stale_epoch_write = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/workspace/write")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "path": "sub/stale.txt",
                        "content": "nope",
                        "action_id": "act-stale-epoch",
                        "lease_epoch": 99
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .expect("stale epoch");
    assert_eq!(stale_epoch_write.status(), StatusCode::CONFLICT);
    assert!(!sub.join("stale.txt").exists());

    let expired_write = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/workspace/write")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "path": "sub/expired.txt",
                        "content": "nope",
                        "action_id": "act-expired-intent",
                        "expires_at_ms": 1
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .expect("expired intent");
    assert_eq!(expired_write.status(), StatusCode::CONFLICT);
    assert!(!sub.join("expired.txt").exists());

    let pty_spawn = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/pty/spawn")
                .header("authorization", format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .expect("pty spawn");
    let pty_json: Value =
        serde_json::from_slice(&pty_spawn.into_body().collect().await.unwrap().to_bytes()).unwrap();
    let pty_id = pty_json["session"]["session_id"]
        .as_str()
        .unwrap()
        .to_string();

    let pty_guard_unavail = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/pty/write")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "session_id": pty_id,
                        "command": "pwd",
                        "execution_mode": "unattended",
                        "guard_available": false
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .expect("pty guard unavail");
    assert_eq!(pty_guard_unavail.status(), StatusCode::FORBIDDEN);

    let pty_outside_freeze = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/pty/write")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "session_id": pty_id,
                        "command": "touch outside_forbidden.txt"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .expect("pty outside freeze");
    assert_eq!(pty_outside_freeze.status(), StatusCode::FORBIDDEN);

    let _ = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/pty/close")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(json!({"session_id": pty_id}).to_string()))
                .unwrap(),
        )
        .await;

    let _ = fs::remove_dir_all(&base);
}

#[tokio::test]
async fn contract_studio_runtime_positive_dev502_egress_chain_events_restart_and_lock_free_estop() {
    let base = unique_tmp_dir("dev502-pos");
    let workspace = base.join("ws");
    let data_dir = base.join("data");
    fs::create_dir_all(&workspace).expect("ws");
    fs::create_dir_all(&data_dir).expect("data");
    init_temp_git_repo(&workspace);

    let token = "studio-dev502-positive-token-123456";
    let seq_after_first = {
        let state = StudioAppState::try_new(StudioServerConfig {
            workspace_root: workspace.clone(),
            data_dir: data_dir.clone(),
            web_dir: None,
            hyperdive_bin: None,
            bearer_token: token.to_string(),
        })
        .expect("state 1");
        let app = build_studio_router(state.clone());
        set_active_thread_auto_mode(&app, &state, token).await;

        let check_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/kernel/egress/check")
                    .header("authorization", format!("Bearer {token}"))
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({
                            "sink": "model_preflight",
                            "host": "chatgpt.com",
                            "payload": "你好，这是合规的测试请求",
                            "policy_mode": "subscription_only"
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .expect("egress check");
        assert_eq!(check_resp.status(), StatusCode::OK);

        let egress_status = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/kernel/egress")
                    .header("authorization", format!("Bearer {token}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .expect("egress status");
        assert_eq!(egress_status.status(), StatusCode::OK);
        let egress_json: Value = serde_json::from_slice(
            &egress_status
                .into_body()
                .collect()
                .await
                .unwrap()
                .to_bytes(),
        )
        .unwrap();
        assert_eq!(egress_json["chain_valid"], true);
        assert_eq!(egress_json["verified_count"], 1);

        let mock_llm = LocalMockLlm::start();
        register_local_mock_llm(&app, token, "local-mock", &mock_llm).await;
        let chat_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/chat/send")
                    .header("authorization", format!("Bearer {token}"))
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({"text": "记录持久化事件", "provider": "auto"}).to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .expect("chat");
        assert_eq!(chat_resp.status(), StatusCode::OK);

        let stop_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/kernel/control/stop")
                    .header("authorization", format!("Bearer {token}"))
                    .header("content-type", "application/json")
                    .body(Body::from(json!({"reason": "preempt_test"}).to_string()))
                    .unwrap(),
            )
            .await
            .expect("control stop");
        assert_eq!(stop_resp.status(), StatusCode::OK);
        let stop_json: Value =
            serde_json::from_slice(&stop_resp.into_body().collect().await.unwrap().to_bytes())
                .unwrap();
        assert_eq!(stop_json["lane"], "control");
        assert_eq!(stop_json["event"]["event_type"], "control_stop");

        let pty_spawn = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/pty/spawn")
                    .header("authorization", format!("Bearer {token}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .expect("pty spawn");
        let pty_json: Value =
            serde_json::from_slice(&pty_spawn.into_body().collect().await.unwrap().to_bytes())
                .unwrap();
        let pty_id = pty_json["session"]["session_id"]
            .as_str()
            .unwrap()
            .to_string();
        let wait_meta = Instant::now() + Duration::from_secs(2);
        while state
            .pty_host
            .session_pgids(&pty_id)
            .and_then(|(_, inner)| inner)
            .is_none()
            && Instant::now() < wait_meta
        {
            thread::sleep(Duration::from_millis(15));
        }
        let (outer_pgid, inner_pgid) = state.pty_host.session_pgids(&pty_id).unwrap();

        let ws_write_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/workspace/write")
                    .header("authorization", format!("Bearer {token}"))
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({
                            "path": "audit_note.txt",
                            "content": "secret_body_should_not_appear_in_events_99999",
                            "action_id": "act-audit-dev502"
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .expect("ws write for audit events");
        assert_eq!(ws_write_resp.status(), StatusCode::OK);

        let rev_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/review/verify")
                    .header("authorization", format!("Bearer {token}"))
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({
                            "author_vendor": "openai",
                            "changed_prod_lines": 50,
                            "touches_security_or_seam": true,
                            "findings": [{
                                "finding_id": "f-ev-1",
                                "reviewer_vendor": "google",
                                "file_path": "sample.rs",
                                "line_number": 2,
                                "quoted_source_line": "\"hello_v1\"",
                                "severity": "minor",
                                "message": "audit event check"
                            }]
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .expect("review verify for audit event");
        assert_eq!(rev_resp.status(), StatusCode::OK);

        let (locked_tx, locked_rx) = mpsc::channel::<()>();
        let db_path = data_dir.join("kernel.sqlite");
        let locker = thread::spawn(move || {
            let conn = Connection::open(&db_path).unwrap();
            conn.pragma_update(None, "journal_mode", "WAL").unwrap();
            conn.execute_batch("BEGIN EXCLUSIVE;").unwrap();
            let _ = locked_tx.send(());
            thread::sleep(Duration::from_millis(300));
            let _ = conn.execute_batch("COMMIT;");
        });
        locked_rx.recv_timeout(Duration::from_secs(2)).unwrap();

        let estop_wall_start = Instant::now();
        let receipt = state.estop.trigger_estop("a01_server_lock_test");
        let estop_wall_ms = estop_wall_start.elapsed().as_millis();
        assert!(state.estop.is_engaged());
        assert!(
            estop_wall_ms < 200,
            "guard wall-clock exceeded 200ms under SQLite lock: {estop_wall_ms}ms"
        );
        assert!(receipt.latency_us < 20_000);
        assert!(receipt.pgids_signaled >= 1);
        locker.join().unwrap();

        let dead_deadline = Instant::now() + Duration::from_millis(500);
        while !is_process_group_dead_esrch(outer_pgid) && Instant::now() < dead_deadline {
            thread::sleep(Duration::from_millis(10));
        }
        assert!(is_process_group_dead_esrch(outer_pgid));
        if let Some(in_pgid) = inner_pgid {
            assert!(is_process_group_dead_esrch(in_pgid));
        }

        let latest = state
            .kernel_store
            .lock()
            .unwrap()
            .latest_studio_event_seq()
            .unwrap();
        latest
    };
    assert!(seq_after_first > 0);

    let state2 = StudioAppState::try_new(StudioServerConfig {
        workspace_root: workspace.clone(),
        data_dir: data_dir.clone(),
        web_dir: None,
        hyperdive_bin: None,
        bearer_token: token.to_string(),
    })
    .expect("state 2 reopen");
    let app2 = build_studio_router(state2.clone());
    let ev_resp = app2
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/kernel/events?last_seq=0")
                .header("authorization", format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .expect("events after restart");
    assert_eq!(ev_resp.status(), StatusCode::OK);
    let ev_json: Value =
        serde_json::from_slice(&ev_resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert!(ev_json["latest_seq"].as_u64().unwrap() >= seq_after_first);
    let events = ev_json["events"].as_array().unwrap();
    assert!(events.iter().any(|e| e["event_type"] == "run_started"));
    assert!(events.iter().any(|e| e["event_type"] == "route_selected"));
    assert!(events.iter().any(|e| e["event_type"] == "run_completed"));
    assert!(events.iter().any(|e| e["event_type"] == "tool_requested"));
    assert!(events.iter().any(|e| e["event_type"] == "tool_validated"));
    assert!(events.iter().any(|e| e["event_type"] == "tool_completed"));
    assert!(events
        .iter()
        .any(|e| e["event_type"] == "evaluation_completed"));
    let ev_raw = serde_json::to_string(&ev_json).unwrap();
    assert!(!ev_raw.contains("secret_body_should_not_appear_in_events_99999"));

    let new_ev = state2.emit_push("post_restart_ev", json!({"ok": true}));
    assert!(new_ev.seq > seq_after_first);

    let _ = fs::remove_dir_all(&base);
}

#[tokio::test]
async fn contract_studio_runtime_negative_dev502_blocks_secret_egress_unlisted_host_and_tampered_chain(
) {
    let base = unique_tmp_dir("dev502-neg");
    let workspace = base.join("ws");
    let data_dir = base.join("data");
    fs::create_dir_all(&workspace).expect("ws");
    fs::create_dir_all(&data_dir).expect("data");
    init_temp_git_repo(&workspace);

    let mock_hd = write_mock_hyperdive_bin(&workspace);
    let token = "studio-dev502-negative-token-abcdef";
    let state = StudioAppState::try_new(StudioServerConfig {
        workspace_root: workspace.clone(),
        data_dir: data_dir.clone(),
        web_dir: None,
        hyperdive_bin: Some(mock_hd),
        bearer_token: token.to_string(),
    })
    .expect("state");
    let app = build_studio_router(state);

    let unlisted = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/kernel/egress/check")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "sink": "probe",
                        "host": "evil.example.invalid",
                        "payload": "hello"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .expect("unlisted host");
    assert_eq!(unlisted.status(), StatusCode::FORBIDDEN);

    let env_secret = "Dev502LiveSecret_0987654321";
    std::env::set_var("STUDIO_DEV502_API_TOKEN", env_secret);
    let b64_shifted = encode_base64(format!("A{env_secret}B").as_bytes());
    let leak_b64 = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/kernel/egress/check")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "sink": "probe",
                        "host": "chatgpt.com",
                        "payload": b64_shifted
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .expect("b64 leak");
    assert_eq!(leak_b64.status(), StatusCode::FORBIDDEN);
    std::env::remove_var("STUDIO_DEV502_API_TOKEN");

    let chat_pem = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/chat/send")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "text": "-----BEGIN RSA PRIVATE KEY-----\nabc",
                        "provider": "codex_app_server"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .expect("chat pem");
    assert_eq!(chat_pem.status(), StatusCode::FORBIDDEN);

    let chat_luhn = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/chat/send")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "text": "卡号 4532-0151-1283-0366",
                        "provider": "antigravity_acp"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .expect("chat luhn");
    assert_eq!(chat_luhn.status(), StatusCode::FORBIDDEN);

    let visual_secret = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/hyperdive/visual-task")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "goal": format!("输入密钥sk-proj-{}", "A1b2C3d4E5f6G7h8I9j0"),
                        "backend": "codex",
                        "mode": "drive_mouse_only",
                        "dry_run": true
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .expect("visual secret");
    assert_eq!(visual_secret.status(), StatusCode::FORBIDDEN);

    let clean_ok = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/kernel/egress/check")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "sink": "probe",
                        "host": "chatgpt.com",
                        "payload": "clean payload"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .expect("clean check");
    assert_eq!(clean_ok.status(), StatusCode::OK);

    let raw_conn = Connection::open(data_dir.join("kernel.sqlite")).unwrap();
    raw_conn
        .execute(
            "UPDATE egress_receipts SET host = 'tampered.invalid' WHERE seq = 1",
            [],
        )
        .unwrap();
    drop(raw_conn);

    let tampered = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/kernel/egress")
                .header("authorization", format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .expect("tampered status");
    assert_eq!(tampered.status(), StatusCode::INTERNAL_SERVER_ERROR);
    let t_json: Value =
        serde_json::from_slice(&tampered.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(t_json["chain_valid"], false);
    assert_eq!(t_json["error"], "egress_chain_tampered");

    let _ = fs::remove_dir_all(&base);
}

#[tokio::test]
async fn contract_studio_runtime_positive_dev503_persisted_sessions_fork_edit_regen_sidenote_cancel_queue_steer(
) {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use studio_seams::TurnChannel;
    use studio_server::studio_runtime::ActiveTurnControl;

    let base = unique_tmp_dir("dev503-pos");
    let ws1 = base.join("ws1");
    let ws2 = base.join("ws2");
    let data_dir = base.join("data");
    fs::create_dir_all(&ws1).expect("ws1");
    fs::create_dir_all(&ws2).expect("ws2");
    fs::create_dir_all(&data_dir).expect("data");
    let token = "studio-dev503-positive-token-123456";

    let (ws2_id, thr2_id, paused_qid) = {
        let state = StudioAppState::try_new(StudioServerConfig {
            workspace_root: ws1.clone(),
            data_dir: data_dir.clone(),
            web_dir: None,
            hyperdive_bin: None,
            bearer_token: token.to_string(),
        })
        .expect("state 1");
        let app = build_studio_router(state.clone());
        let mock_llm = LocalMockLlm::start();
        register_local_mock_llm(&app, token, "local-mock", &mock_llm).await;

        let reg_ws2 = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/workspaces")
                    .header("authorization", format!("Bearer {token}"))
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({"root_path": ws2.display().to_string(), "display_name": "Project Two"})
                            .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .expect("register ws2");
        assert_eq!(reg_ws2.status(), StatusCode::OK);
        let reg_json: Value =
            serde_json::from_slice(&reg_ws2.into_body().collect().await.unwrap().to_bytes())
                .unwrap();
        let ws2_id = reg_json["workspace"]["workspace_id"]
            .as_str()
            .unwrap()
            .to_string();

        let sw_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/workspaces/switch")
                    .header("authorization", format!("Bearer {token}"))
                    .header("content-type", "application/json")
                    .body(Body::from(json!({"workspace_id": ws2_id}).to_string()))
                    .unwrap(),
            )
            .await
            .expect("switch ws2");
        assert_eq!(sw_resp.status(), StatusCode::OK);

        let cr_thr = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/threads")
                    .header("authorization", format!("Bearer {token}"))
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({"title": "持久话题二", "select": true}).to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .expect("create thread");
        assert_eq!(cr_thr.status(), StatusCode::OK);
        let thr_json: Value =
            serde_json::from_slice(&cr_thr.into_body().collect().await.unwrap().to_bytes())
                .unwrap();
        let thr2_id = thr_json["thread"]["thread_id"]
            .as_str()
            .unwrap()
            .to_string();

        let send1 = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/chat/send")
                    .header("authorization", format!("Bearer {token}"))
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({"text": "原始消息一", "provider": "auto"}).to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .expect("send1");
        assert_eq!(send1.status(), StatusCode::OK);
        let send1_json: Value =
            serde_json::from_slice(&send1.into_body().collect().await.unwrap().to_bytes()).unwrap();
        let user_mid = send1_json["user_message"]["message_id"]
            .as_str()
            .unwrap()
            .to_string();

        let edit_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(format!("/api/threads/{thr2_id}/messages/{user_mid}/edit"))
                    .header("authorization", format!("Bearer {token}"))
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({"text": "编辑后消息一", "provider": "auto"}).to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .expect("edit");
        assert_eq!(edit_resp.status(), StatusCode::OK);
        let edit_json: Value =
            serde_json::from_slice(&edit_resp.into_body().collect().await.unwrap().to_bytes())
                .unwrap();
        let asst_mid = edit_json["assistant_message"]["message_id"]
            .as_str()
            .unwrap()
            .to_string();

        let regen_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(format!(
                        "/api/threads/{thr2_id}/messages/{asst_mid}/regenerate"
                    ))
                    .header("authorization", format!("Bearer {token}"))
                    .header("content-type", "application/json")
                    .body(Body::from(json!({"provider": "auto"}).to_string()))
                    .unwrap(),
            )
            .await
            .expect("regen");
        assert_eq!(regen_resp.status(), StatusCode::OK);
        let regen_json: Value =
            serde_json::from_slice(&regen_resp.into_body().collect().await.unwrap().to_bytes())
                .unwrap();
        let regen_asst_mid = regen_json["assistant_message"]["message_id"]
            .as_str()
            .unwrap()
            .to_string();

        let fork_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(format!("/api/threads/{thr2_id}/fork"))
                    .header("authorization", format!("Bearer {token}"))
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({"message_id": regen_asst_mid, "title": "分支检验", "select": false})
                            .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .expect("fork");
        assert_eq!(fork_resp.status(), StatusCode::OK);
        let fork_json: Value =
            serde_json::from_slice(&fork_resp.into_body().collect().await.unwrap().to_bytes())
                .unwrap();
        assert_eq!(fork_json["messages"].as_array().unwrap().len(), 2);

        let sn_bad = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/chat/side-note")
                    .header("authorization", format!("Bearer {token}"))
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({"question": "旁路问一下", "provider": "local_partner"}).to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .expect("side note unsupported");
        assert_eq!(sn_bad.status(), StatusCode::BAD_REQUEST);
        let sn_bad_json: Value =
            serde_json::from_slice(&sn_bad.into_body().collect().await.unwrap().to_bytes())
                .unwrap();
        assert_eq!(sn_bad_json["error"], "provider_unsupported");

        let sn_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/chat/side-note")
                    .header("authorization", format!("Bearer {token}"))
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({"question": "旁路问一下", "provider": "auto"}).to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .expect("side note");
        assert_eq!(sn_resp.status(), StatusCode::OK);
        let sn_json: Value =
            serde_json::from_slice(&sn_resp.into_body().collect().await.unwrap().to_bytes())
                .unwrap();
        assert_eq!(sn_json["readonly"], true);
        assert_eq!(sn_json["persisted"], false);
        assert_eq!(
            state
                .kernel_store
                .lock()
                .unwrap()
                .list_messages(&ws2_id, &thr2_id)
                .unwrap()
                .len(),
            2
        );

        let sim_cancel = Arc::new(AtomicBool::new(false));
        let sim_ep = state
            .session_projection
            .lock()
            .unwrap()
            .begin_active_turn(
                &ws2_id,
                &thr2_id,
                "sim-req-cancel",
                None,
                TurnChannel::TextChat,
            )
            .unwrap();
        *state.active_turn_cancel.lock().unwrap() = Some(ActiveTurnControl {
            workspace_id: ws2_id.clone(),
            thread_id: thr2_id.clone(),
            request_id: "sim-req-cancel".to_string(),
            provider: "custom_api".to_string(),
            cancel_flag: Arc::clone(&sim_cancel),
        });
        let cancel_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/chat/cancel")
                    .header("authorization", format!("Bearer {token}"))
                    .header("content-type", "application/json")
                    .body(Body::from(json!({}).to_string()))
                    .unwrap(),
            )
            .await
            .expect("cancel");
        assert_eq!(cancel_resp.status(), StatusCode::OK);
        let cancel_json: Value =
            serde_json::from_slice(&cancel_resp.into_body().collect().await.unwrap().to_bytes())
                .unwrap();
        assert_eq!(cancel_json["final_state"], "cancelled");
        assert!(sim_cancel.load(Ordering::SeqCst));
        assert!(cancel_json["turn_epoch"].as_u64().unwrap() > sim_ep);

        let steer_cancel = Arc::new(AtomicBool::new(false));
        let steer_ep_before = state
            .session_projection
            .lock()
            .unwrap()
            .begin_active_turn(
                &ws2_id,
                &thr2_id,
                "sim-req-steer",
                None,
                TurnChannel::TextChat,
            )
            .unwrap();
        *state.active_turn_cancel.lock().unwrap() = Some(ActiveTurnControl {
            workspace_id: ws2_id.clone(),
            thread_id: thr2_id.clone(),
            request_id: "sim-req-steer".to_string(),
            provider: "custom_api".to_string(),
            cancel_flag: Arc::clone(&steer_cancel),
        });
        let steer_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/chat/steer")
                    .header("authorization", format!("Bearer {token}"))
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({"text": "无损插话改向", "provider": "auto"}).to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .expect("steer");
        assert_eq!(steer_resp.status(), StatusCode::OK);
        let steer_json: Value =
            serde_json::from_slice(&steer_resp.into_body().collect().await.unwrap().to_bytes())
                .unwrap();
        assert_eq!(steer_json["ok"], true);
        assert!(steer_json["turn_epoch"].as_u64().unwrap() > steer_ep_before);
        assert!(steer_cancel.load(Ordering::SeqCst));

        let q_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/chat/queue")
                    .header("authorization", format!("Bearer {token}"))
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({"text": "崩溃前认领队列项", "provider": "auto"}).to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .expect("enqueue");
        let q_json: Value =
            serde_json::from_slice(&q_resp.into_body().collect().await.unwrap().to_bytes())
                .unwrap();
        let qid = q_json["item"]["queue_id"].as_str().unwrap().to_string();
        state
            .kernel_store
            .lock()
            .unwrap()
            .claim_queue_item_by_id(&ws2_id, &thr2_id, &qid, 9_999)
            .unwrap();
        (ws2_id, thr2_id, qid)
    };

    let state2 = StudioAppState::try_new(StudioServerConfig {
        workspace_root: ws1.clone(),
        data_dir: data_dir.clone(),
        web_dir: None,
        hyperdive_bin: None,
        bearer_token: token.to_string(),
    })
    .expect("state 2 reopen");
    assert_eq!(state2.active_scope(), (ws2_id.clone(), thr2_id.clone()));
    assert_eq!(
        state2.queue_recovery_on_startup.paused_after_crash,
        vec![paused_qid.clone()]
    );
    let app2 = build_studio_router(state2);
    let boot2 = app2
        .oneshot(
            Request::builder()
                .uri("/api/bootstrap")
                .header("authorization", format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .expect("boot2");
    let boot2_json: Value =
        serde_json::from_slice(&boot2.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(boot2_json["active_workspace_id"], ws2_id);
    assert_eq!(boot2_json["active_thread_id"], thr2_id);
    assert_eq!(boot2_json["messages"].as_array().unwrap().len(), 4);
    assert_eq!(
        boot2_json["thread_queue"][0]["status"],
        "paused_after_crash"
    );

    let _ = fs::remove_dir_all(&base);
}

#[tokio::test]
async fn contract_studio_runtime_negative_dev503_blocks_unsafe_workspace_scope_mismatch_estop_steer_and_unknown_cancel(
) {
    let base = unique_tmp_dir("dev503-neg");
    let ws1 = base.join("ws1");
    let data_dir = base.join("data");
    fs::create_dir_all(&ws1).expect("ws1");
    fs::create_dir_all(&data_dir).expect("data");
    let token = "studio-dev503-negative-token-abcdef";
    let state = StudioAppState::try_new(StudioServerConfig {
        workspace_root: ws1.clone(),
        data_dir,
        web_dir: None,
        hyperdive_bin: None,
        bearer_token: token.to_string(),
    })
    .expect("state");
    let app = build_studio_router(state.clone());

    let bad_ws = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/workspaces")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(json!({"root_path": "/"}).to_string()))
                .unwrap(),
        )
        .await
        .expect("bad ws");
    assert_eq!(bad_ws.status(), StatusCode::FORBIDDEN);

    let bad_scope = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/chat/send")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "text": "mismatch",
                        "workspace_id": "ws-wrong",
                        "provider": "auto"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .expect("bad scope");
    assert_eq!(bad_scope.status(), StatusCode::CONFLICT);

    let cancel_idle = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/chat/cancel")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(json!({}).to_string()))
                .unwrap(),
        )
        .await
        .expect("cancel idle");
    let cancel_json: Value =
        serde_json::from_slice(&cancel_idle.into_body().collect().await.unwrap().to_bytes())
            .unwrap();
    assert_eq!(cancel_json["final_state"], "stop_unknown");

    let steer_idle = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/chat/steer")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(json!({"text": "no active turn"}).to_string()))
                .unwrap(),
        )
        .await
        .expect("steer idle");
    assert_eq!(steer_idle.status(), StatusCode::CONFLICT);

    state.estop.trigger_estop("block_steer");
    let steer_estop = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/chat/steer")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(json!({"text": "blocked by estop"}).to_string()))
                .unwrap(),
        )
        .await
        .expect("steer estop");
    assert_eq!(steer_estop.status(), StatusCode::CONFLICT);

    let _ = fs::remove_dir_all(&base);
}

#[tokio::test]
async fn contract_studio_runtime_positive_dev504_group_routing_handoff_confirm_and_blind_review() {
    let base = unique_tmp_dir("dev504-pos");
    let ws = base.join("ws");
    let data = base.join("data");
    fs::create_dir_all(&ws).unwrap();
    fs::create_dir_all(&data).unwrap();
    let token = "studio-dev504-positive-token-abcdef";
    let state = StudioAppState::try_new(StudioServerConfig {
        workspace_root: ws,
        data_dir: data,
        web_dir: None,
        hyperdive_bin: None,
        bearer_token: token.to_string(),
    })
    .expect("state");
    let app = build_studio_router(state.clone());
    let mock_llm = LocalMockLlm::start();
    register_local_mock_llm(&app, token, "local-mock", &mock_llm).await;

    let init_boot_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/api/bootstrap")
                .header("authorization", format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let init_boot_json: Value = serde_json::from_slice(
        &init_boot_resp
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes(),
    )
    .unwrap();
    assert_eq!(init_boot_json["team_default_bot"], "partner");

    let set_def = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/routing/team-default")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(json!({"role_id": "architect"}).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(set_def.status(), StatusCode::OK);

    let boot_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/api/bootstrap")
                .header("authorization", format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let boot_json: Value =
        serde_json::from_slice(&boot_resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    let ws_id = boot_json["active_workspace_id"]
        .as_str()
        .unwrap()
        .to_string();
    let thr_id = boot_json["active_thread_id"].as_str().unwrap().to_string();
    assert_eq!(boot_json["team_default_bot"], "architect");

    let send1 = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/chat/send")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "text": "你来设计后面的方案和验收规则吧",
                        "bot_id": "engineer",
                        "provider": "auto"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(send1.status(), StatusCode::OK);
    let j1: Value =
        serde_json::from_slice(&send1.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(j1["assistant_message"]["bot_id"], "architect");
    assert_eq!(j1["route_source"], "team_default");
    assert_eq!(j1["execution_mode"], "plan");
    assert_eq!(j1["handoff_protocol_attached"], true);
    assert_eq!(j1["routing_llm_calls"], 0);

    let send2 = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/chat/send")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({"text": "@设计师 帮我改布局", "provider": "auto"}).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(send2.status(), StatusCode::OK);
    let j2: Value =
        serde_json::from_slice(&send2.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(j2["assistant_message"]["bot_id"], "designer");
    assert_eq!(j2["route_source"], "explicit");
    assert_eq!(j2["execution_mode"], "workspace_write");

    let send3 = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/chat/send")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({"text": "顺便调整间距", "provider": "auto"}).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    let j3: Value =
        serde_json::from_slice(&send3.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(j3["assistant_message"]["bot_id"], "designer");
    assert_eq!(j3["route_source"], "owner");
    assert_eq!(j3["execution_mode"], "workspace_write");

    let back_arch = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/chat/send")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "text": "请继续做只读审查",
                        "target_bot_ids": ["architect"],
                        "provider": "auto"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    let j4: Value =
        serde_json::from_slice(&back_arch.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(j4["assistant_message"]["bot_id"], "architect");
    assert_eq!(j4["execution_mode"], "plan");
    let arch_msg_id = j4["assistant_message"]["message_id"]
        .as_str()
        .unwrap()
        .to_string();

    let pending_handoff = json!({
        "from_role": "architect",
        "to_role": "engineer",
        "to_display_name": "工程师",
        "to_writes_files": true,
        "reason": "需要修改路由实现",
        "status": "pending"
    })
    .to_string();
    state
        .kernel_store
        .lock()
        .unwrap()
        .update_message_handoff_json(&ws_id, &thr_id, &arch_msg_id, Some(&pending_handoff))
        .unwrap();

    let confirm = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/threads/{thr_id}/handoff/confirm"))
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({"message_id": arch_msg_id, "provider": "auto"}).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(confirm.status(), StatusCode::OK);
    let jc: Value =
        serde_json::from_slice(&confirm.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(jc["assistant_message"]["bot_id"], "engineer");
    assert_eq!(jc["execution_mode"], "workspace_write");
    assert_eq!(jc["assistant_message"]["reply_to_message_id"], arch_msg_id);

    let confirm_again = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/threads/{thr_id}/handoff/confirm"))
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({"message_id": arch_msg_id, "provider": "auto"}).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(confirm_again.status(), StatusCode::CONFLICT);

    let blind = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/chat/group-turn")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "text": "请盲审当前需求",
                        "group_mode": "independent",
                        "target_bot_ids": ["critic"],
                        "provider": "auto"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(blind.status(), StatusCode::OK);
    let jb: Value =
        serde_json::from_slice(&blind.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(jb["builder_verdicts_stripped"], true);
    assert!(jb["blind_context_stripped"].as_u64().unwrap() > 0);
    assert_eq!(jb["routing_llm_calls"], 0);

    let mention_only = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/chat/group-turn")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "text": "普通跟进没有提及角色",
                        "group_mode": "mentions",
                        "provider": "auto"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(mention_only.status(), StatusCode::OK);
    let jm: Value =
        serde_json::from_slice(&mention_only.into_body().collect().await.unwrap().to_bytes())
            .unwrap();
    assert_eq!(jm["targets"].as_array().unwrap().len(), 1);
    assert_eq!(jm["results"][0]["route_source"], "owner");

    let _ = fs::remove_dir_all(&base);
}

#[tokio::test]
async fn contract_studio_runtime_negative_dev504_rejects_writable_default_bot_escalation_and_hop_caps(
) {
    let base = unique_tmp_dir("dev504-neg");
    let ws = base.join("ws");
    let data = base.join("data");
    fs::create_dir_all(&ws).unwrap();
    fs::create_dir_all(&data).unwrap();
    let token = "studio-dev504-negative-token-abcdef";
    let state = StudioAppState::try_new(StudioServerConfig {
        workspace_root: ws,
        data_dir: data,
        web_dir: None,
        hyperdive_bin: None,
        bearer_token: token.to_string(),
    })
    .expect("state");
    let app = build_studio_router(state.clone());
    let mock_llm = LocalMockLlm::start();
    register_local_mock_llm(&app, token, "local-mock", &mock_llm).await;

    // Decision A2: writable roles (`engineer`, `designer`) are allowed as team default; unknown roles stay 400.
    for ok_role in ["engineer", "designer", "partner"] {
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/routing/team-default")
                    .header("authorization", format!("Bearer {token}"))
                    .header("content-type", "application/json")
                    .body(Body::from(json!({"role_id": ok_role}).to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK, "role={ok_role}");
    }
    let bad_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/routing/team-default")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(json!({"role_id": "ghost"}).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bad_resp.status(), StatusCode::BAD_REQUEST, "role=ghost");

    let bot_escalate = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/chat/send")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "text": "请修改文件",
                        "target_bot_ids": ["engineer"],
                        "bot_source": "architect",
                        "chain_hop": 1,
                        "provider": "auto"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bot_escalate.status(), StatusCode::OK);
    let be: Value =
        serde_json::from_slice(&bot_escalate.into_body().collect().await.unwrap().to_bytes())
            .unwrap();
    assert_eq!(be["execution_mode"], "plan");
    assert_eq!(be["read_only_forced"], true);

    let hop_blocked = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/chat/send")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "text": "ping",
                        "target_bot_ids": ["architect"],
                        "bot_source": "engineer",
                        "chain_hop": 4,
                        "provider": "auto"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(hop_blocked.status(), StatusCode::CONFLICT);

    let bad_mode = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/chat/group-turn")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({"text": "hi", "group_mode": "invalid_mode"}).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bad_mode.status(), StatusCode::BAD_REQUEST);

    let missing_handoff = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/threads/thr-missing/handoff/dismiss")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(json!({"message_id": "m-none"}).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(missing_handoff.status(), StatusCode::NOT_FOUND);

    let _ = fs::remove_dir_all(&base);
}

#[tokio::test]
async fn contract_studio_runtime_positive_dev505_partner_modes_method_packs_3state_pivot_and_restart_persistence(
) {
    let base = unique_tmp_dir("dev505-pos");
    let ws = base.join("ws");
    let data = base.join("data");
    fs::create_dir_all(&ws).unwrap();
    fs::create_dir_all(&data).unwrap();
    let token = "studio-dev505-positive-token-abcdef";
    let mock_llm = LocalMockLlm::start();

    {
        let state = StudioAppState::try_new(StudioServerConfig {
            workspace_root: ws.clone(),
            data_dir: data.clone(),
            web_dir: None,
            hyperdive_bin: None,
            bearer_token: token.to_string(),
        })
        .expect("state 1");
        let app = build_studio_router(state);
        register_local_mock_llm(&app, token, "local-mock", &mock_llm).await;

        let verbatim = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/chat/send")
                    .header("authorization", format!("Bearer {token}"))
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({
                            "text": "字幕显示不全怎么办",
                            "provider": "auto",
                            "assist": {
                                "recommend_workflow": false,
                                "convert_to_professional_spec": false,
                                "guided_clarification": false,
                                "execute_verbatim": true
                            }
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(verbatim.status(), StatusCode::OK);
        let jv: Value =
            serde_json::from_slice(&verbatim.into_body().collect().await.unwrap().to_bytes())
                .unwrap();
        assert!(jv["partner_plan"]["recommended_method_pack_id"].is_null());
        assert_eq!(jv["partner_plan"]["auto_applied_method_pack"], false);

        let assisted = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/chat/send")
                    .header("authorization", format!("Bearer {token}"))
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({
                            "text": "我拍的视频放手机上字幕显示不全",
                            "provider": "auto",
                            "assist": {
                                "recommend_workflow": true,
                                "convert_to_professional_spec": true,
                                "guided_clarification": true,
                                "execute_verbatim": false
                            }
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(assisted.status(), StatusCode::OK);
        let ja: Value =
            serde_json::from_slice(&assisted.into_body().collect().await.unwrap().to_bytes())
                .unwrap();
        assert_eq!(
            ja["partner_plan"]["recommended_method_pack_id"],
            "mobile_video_subtitles_v1"
        );
        assert_eq!(ja["partner_plan"]["auto_applied_method_pack"], false);
        assert!(
            ja["partner_plan"]["decisive_questions"]
                .as_array()
                .unwrap()
                .len()
                <= 2
        );

        let search_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("GET")
                    .uri("/api/partner/method-packs?q=video_editing")
                    .header("authorization", format!("Bearer {token}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(search_resp.status(), StatusCode::OK);
        let js: Value =
            serde_json::from_slice(&search_resp.into_body().collect().await.unwrap().to_bytes())
                .unwrap();
        assert_eq!(js["auto_applied"], false);
        assert_eq!(js["packs"][0]["id"], "mobile_video_subtitles_v1");

        let rej = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/partner/proposals/reject")
                    .header("authorization", format!("Bearer {token}"))
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({"proposal_key": "mobile_video_subtitles_v1", "reason": "declined"})
                            .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(rej.status(), StatusCode::OK);

        let mute = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/partner/preferences")
                    .header("authorization", format!("Bearer {token}"))
                    .header("content-type", "application/json")
                    .body(Body::from(json!({"suggestions_muted": true}).to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(mute.status(), StatusCode::OK);
        let unmute = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/partner/preferences")
                    .header("authorization", format!("Bearer {token}"))
                    .header("content-type", "application/json")
                    .body(Body::from(json!({"suggestions_muted": false}).to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(unmute.status(), StatusCode::OK);

        let upg = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/partner/roster/upgrade-legacy")
                    .header("authorization", format!("Bearer {token}"))
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({
                            "bots": [{
                                "id": "engineer",
                                "display_name": "我的专职工程师",
                                "avatar": "custom-eng.png",
                                "is_builtin": true,
                                "can_delegate": false,
                                "can_self_approve": true,
                                "can_override_verifier": true,
                                "assist_defaults": null
                            }]
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(upg.status(), StatusCode::OK);
        let ju: Value =
            serde_json::from_slice(&upg.into_body().collect().await.unwrap().to_bytes()).unwrap();
        assert_eq!(ju["roster"][0]["id"], "partner");
        assert_eq!(ju["roster"][1]["display_name"], "我的专职工程师");
        assert_eq!(ju["roster"][1]["avatar"], "custom-eng.png");
        assert_eq!(ju["roster"][1]["can_self_approve"], false);
        assert_eq!(ju["roster"][1]["can_override_verifier"], false);

        let _ = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/partner/decisions")
                    .header("authorization", format!("Bearer {token}"))
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({"decision_id": "d-land", "summary": "横屏 16:9"}).to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        let grant = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/partner/approvals/grant")
                    .header("authorization", format!("Bearer {token}"))
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({
                            "actor_role": "human",
                            "approval_id": "apr-1",
                            "scope": "single_preview"
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(grant.status(), StatusCode::OK);

        let pivot = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/partner/decisions/pivot")
                    .header("authorization", format!("Bearer {token}"))
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({
                            "old_decision_id": "d-land",
                            "new_decision_id": "d-port",
                            "new_summary": "竖屏 9:16"
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(pivot.status(), StatusCode::OK);
        let jp: Value =
            serde_json::from_slice(&pivot.into_body().collect().await.unwrap().to_bytes()).unwrap();
        assert_eq!(jp["invalidated_approval_ids"], json!(["apr-1"]));
    }

    let state2 = StudioAppState::try_new(StudioServerConfig {
        workspace_root: ws,
        data_dir: data,
        web_dir: None,
        hyperdive_bin: None,
        bearer_token: token.to_string(),
    })
    .expect("state 2 restart");
    let app2 = build_studio_router(state2);

    let after_restart = app2
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/chat/send")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "text": "字幕显示不全",
                        "model_id": "other-model-after-restart",
                        "provider": "custom_api",
                        "account_slot": "local-mock",
                        "assist": {
                            "recommend_workflow": true,
                            "convert_to_professional_spec": false,
                            "guided_clarification": false,
                            "execute_verbatim": false
                        }
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    let jr: Value = serde_json::from_slice(
        &after_restart
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes(),
    )
    .unwrap();
    assert!(jr["partner_plan"]["recommended_method_pack_id"].is_null());
    assert_eq!(
        jr["partner_plan"]["suppressed_proposal_ids"],
        json!(["mobile_video_subtitles_v1"])
    );

    let consume_old = app2
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/partner/approvals/consume")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({"approval_id": "apr-1", "scope": "single_preview"}).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(consume_old.status(), StatusCode::CONFLICT);
    let co: Value =
        serde_json::from_slice(&consume_old.into_body().collect().await.unwrap().to_bytes())
            .unwrap();
    assert_eq!(co["error"], "invalidated_by_pivot");

    let boot2 = app2
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/api/bootstrap")
                .header("authorization", format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let jb2: Value =
        serde_json::from_slice(&boot2.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(jb2["roster"][0]["id"], "partner");
    assert_eq!(jb2["roster"][1]["display_name"], "我的专职工程师");

    let _ = fs::remove_dir_all(&base);
}

#[tokio::test]
async fn contract_studio_runtime_negative_dev505_blocks_self_approve_verifier_override_and_scope_spillover(
) {
    let base = unique_tmp_dir("dev505-neg");
    let ws = base.join("ws");
    let data = base.join("data");
    fs::create_dir_all(&ws).unwrap();
    fs::create_dir_all(&data).unwrap();
    let token = "studio-dev505-negative-token-abcdef";
    let state = StudioAppState::try_new(StudioServerConfig {
        workspace_root: ws,
        data_dir: data,
        web_dir: None,
        hyperdive_bin: None,
        bearer_token: token.to_string(),
    })
    .expect("state");
    let app = build_studio_router(state);

    let self_approve = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/partner/approvals/grant")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "actor_role": "partner",
                        "approval_id": "apr-evil",
                        "scope": "batch_export"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(self_approve.status(), StatusCode::FORBIDDEN);

    let override_verdict = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/partner/verifier-override")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({"actor_role": "partner", "verdict": "PASS"}).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(override_verdict.status(), StatusCode::FORBIDDEN);

    let grant_ok = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/partner/approvals/grant")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "actor_role": "human",
                        "approval_id": "apr-single",
                        "scope": "single_preview"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(grant_ok.status(), StatusCode::OK);

    let wrong_scope = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/partner/approvals/consume")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({"approval_id": "apr-single", "scope": "batch_export"}).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(wrong_scope.status(), StatusCode::CONFLICT);

    let ok_once = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/partner/approvals/consume")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({"approval_id": "apr-single", "scope": "single_preview"}).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ok_once.status(), StatusCode::OK);

    let second_consume = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/partner/approvals/consume")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({"approval_id": "apr-single", "scope": "single_preview"}).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(second_consume.status(), StatusCode::CONFLICT);

    let _ = fs::remove_dir_all(&base);
}

#[tokio::test]
async fn contract_studio_runtime_positive_dev601_gateway_policy_overlay_persistence_and_verified_receipt(
) {
    let base = unique_tmp_dir("dev601-pos");
    let ws = base.join("ws");
    let data = base.join("data");
    fs::create_dir_all(&ws).unwrap();
    fs::create_dir_all(&data).unwrap();
    let token = "studio-dev601-positive-token-abcdef";

    {
        let state = StudioAppState::try_new(StudioServerConfig {
            workspace_root: ws.clone(),
            data_dir: data.clone(),
            web_dir: None,
            hyperdive_bin: None,
            bearer_token: token.to_string(),
        })
        .expect("state 1");
        let app = build_studio_router(state);

        let get_pol = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("GET")
                    .uri("/api/gateway/policy")
                    .header("authorization", format!("Bearer {token}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(get_pol.status(), StatusCode::OK);
        let jp: Value =
            serde_json::from_slice(&get_pol.into_body().collect().await.unwrap().to_bytes())
                .unwrap();
        assert_eq!(jp["billing_policy"], "subscription_only");

        let set_pol = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/gateway/policy")
                    .header("authorization", format!("Bearer {token}"))
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({
                            "billing_policy": "allow_free_grant",
                            "overlay": {
                                "model_version_pin": "gpt-6.3-astra",
                                "body": "Keep output concise.",
                                "ab_tested": true
                            }
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(set_pol.status(), StatusCode::OK);

        let ok_rcpt = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/gateway/verify-receipt")
                    .header("authorization", format!("Bearer {token}"))
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({
                            "turn_id": "t-ok",
                            "selection": {
                                "account_slot": "slot-a",
                                "provider": "codex_app_server",
                                "model_id": "gpt-6.3-astra",
                                "effort": "medium",
                                "billing_policy": "subscription_only",
                                "allow_elastic_escalation": false
                            },
                            "overlay": {
                                "model_version_pin": "gpt-6.3-astra",
                                "body": "Keep output concise.",
                                "ab_tested": true
                            },
                            "target_host": "chatgpt.com",
                            "supports_paid_api": false,
                            "raw_output": {
                                "text_chunks": ["ok"],
                                "reported_slot": "slot-a",
                                "reported_init_model": "gpt-6.3-astra",
                                "reported_model": "gpt-6.3-astra",
                                "reported_effort": "medium",
                                "upstream_session_id": "up-1",
                                "terminal_events": ["turn_completed"],
                                "streamed_usage": { "input_tokens": 10, "output_tokens": 5, "cache_read_tokens": 2, "reasoning_tokens": 1 },
                                "terminal_usage": { "input_tokens": 12, "output_tokens": 8, "cache_read_tokens": 2, "reasoning_tokens": 1 }
                            }
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(ok_rcpt.status(), StatusCode::OK);
        let jo: Value =
            serde_json::from_slice(&ok_rcpt.into_body().collect().await.unwrap().to_bytes())
                .unwrap();
        assert_eq!(jo["receipt"]["confirmation"], "confirmed");
        assert_eq!(jo["receipt"]["locked_model"], "gpt-6.3-astra");
        assert_eq!(jo["receipt"]["actual_model"], "gpt-6.3-astra");
        assert_eq!(jo["receipt"]["usage"]["output_tokens"], 8);

        let unconf = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/gateway/verify-receipt")
                    .header("authorization", format!("Bearer {token}"))
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({
                            "turn_id": "t-unconf",
                            "selection": {
                                "account_slot": "slot-a",
                                "provider": "codex_app_server",
                                "model_id": "gpt-6.3-astra",
                                "effort": "low",
                                "billing_policy": "subscription_only",
                                "allow_elastic_escalation": false
                            },
                            "target_host": "chatgpt.com",
                            "supports_paid_api": false,
                            "raw_output": {
                                "text_chunks": ["hi"],
                                "reported_slot": "slot-a",
                                "reported_model": null,
                                "reported_effort": null,
                                "upstream_session_id": "up-2",
                                "terminal_events": ["turn_completed"]
                            }
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(unconf.status(), StatusCode::OK);
        let ju: Value =
            serde_json::from_slice(&unconf.into_body().collect().await.unwrap().to_bytes())
                .unwrap();
        assert_eq!(ju["receipt"]["confirmation"], "unconfirmed");
        assert!(ju["receipt"]["actual_model"].is_null());
    }

    let state2 = StudioAppState::try_new(StudioServerConfig {
        workspace_root: ws,
        data_dir: data,
        web_dir: None,
        hyperdive_bin: None,
        bearer_token: token.to_string(),
    })
    .expect("state 2");
    let app2 = build_studio_router(state2);
    let boot2 = app2
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/api/bootstrap")
                .header("authorization", format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let jb2: Value =
        serde_json::from_slice(&boot2.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(jb2["billing_policy"], "allow_free_grant");
    assert_eq!(jb2["active_overlay"]["model_version_pin"], "gpt-6.3-astra");

    let _ = fs::remove_dir_all(&base);
}

#[tokio::test]
async fn contract_studio_runtime_negative_dev601_blocks_paid_api_bad_overlay_c01_pollution_and_c05_usage(
) {
    let base = unique_tmp_dir("dev601-neg");
    let ws = base.join("ws");
    let data = base.join("data");
    fs::create_dir_all(&ws).unwrap();
    fs::create_dir_all(&data).unwrap();
    let token = "studio-dev601-negative-token-abcdef";
    let state = StudioAppState::try_new(StudioServerConfig {
        workspace_root: ws,
        data_dir: data,
        web_dir: None,
        hyperdive_bin: None,
        bearer_token: token.to_string(),
    })
    .expect("state");
    let app = build_studio_router(state);

    let paid_chat = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/chat/send")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "text": "hi",
                        "provider": "official_rest_api",
                        "model_id": "gpt-6.3-astra"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(paid_chat.status(), StatusCode::OK);
    let jpc: Value =
        serde_json::from_slice(&paid_chat.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(
        jpc["assistant_message"]["receipt_confirmation"],
        "billing_policy_blocked"
    );

    let over_30_body = (0..31)
        .map(|i| format!("l{i}"))
        .collect::<Vec<_>>()
        .join("\n");
    let bad_ov = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/gateway/policy")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "overlay": {
                            "model_version_pin": "gpt-6.3-astra",
                            "body": over_30_body,
                            "ab_tested": true
                        }
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bad_ov.status(), StatusCode::BAD_REQUEST);

    let paid_verify = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/gateway/verify-receipt")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "turn_id": "t-paid",
                        "selection": {
                            "account_slot": "paid-slot",
                            "provider": "official_rest_api",
                            "model_id": "gpt-6.3-astra",
                            "effort": "low",
                            "billing_policy": "subscription_only",
                            "allow_elastic_escalation": false
                        },
                        "target_host": "api.openai.com",
                        "supports_paid_api": true,
                        "raw_output": {
                            "text_chunks": [],
                            "reported_slot": null,
                            "reported_model": null,
                            "reported_effort": null,
                            "upstream_session_id": "u1"
                        }
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(paid_verify.status(), StatusCode::FORBIDDEN);

    let c01 = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/gateway/verify-receipt")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "turn_id": "t-c01",
                        "selection": {
                            "account_slot": "slot-a",
                            "provider": "codex_app_server",
                            "model_id": "gpt-6.3-astra",
                            "effort": "low",
                            "billing_policy": "subscription_only",
                            "allow_elastic_escalation": false
                        },
                        "target_host": "chatgpt.com",
                        "supports_paid_api": false,
                        "raw_output": {
                            "text_chunks": ["partial"],
                            "reported_slot": "slot-a",
                            "reported_model": "gpt-6.3-astra",
                            "reported_effort": "low",
                            "upstream_session_id": "u1",
                            "terminal_events": [{"turn_rejected": "denied"}, "turn_completed"],
                            "streamed_usage": { "input_tokens": 20, "output_tokens": 10, "cache_read_tokens": 0, "reasoning_tokens": 0 }
                        }
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(c01.status(), StatusCode::CONFLICT);
    let jc01: Value =
        serde_json::from_slice(&c01.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(jc01["error"], "terminal_pollution_rejected");
    assert_eq!(jc01["known_usage"]["input_tokens"], 20);

    let c05 = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/gateway/verify-receipt")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "turn_id": "t-c05",
                        "selection": {
                            "account_slot": "slot-a",
                            "provider": "codex_app_server",
                            "model_id": "gpt-6.3-astra",
                            "effort": "low",
                            "billing_policy": "subscription_only",
                            "allow_elastic_escalation": false
                        },
                        "target_host": "chatgpt.com",
                        "supports_paid_api": false,
                        "raw_output": {
                            "text_chunks": ["ok"],
                            "reported_slot": "slot-a",
                            "reported_model": "gpt-6.3-astra",
                            "reported_effort": "low",
                            "upstream_session_id": "u1",
                            "terminal_events": ["turn_completed"],
                            "streamed_usage": { "input_tokens": 55, "output_tokens": 44, "cache_read_tokens": 0, "reasoning_tokens": 0 },
                            "terminal_usage": { "input_tokens": 5, "output_tokens": 4, "cache_read_tokens": 0, "reasoning_tokens": 0 }
                        }
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(c05.status(), StatusCode::CONFLICT);
    let jc05: Value =
        serde_json::from_slice(&c05.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(jc05["error"], "usage_conservation_violation");
    assert_eq!(jc05["known_usage"]["input_tokens"], 55);

    let _ = fs::remove_dir_all(&base);
}

#[tokio::test]
async fn contract_studio_runtime_positive_dev602_custom_api_0600_masking_and_upstream_session_persistence(
) {
    let base = unique_tmp_dir("dev602-pos");
    let ws = base.join("ws");
    let data = base.join("data");
    fs::create_dir_all(&ws).unwrap();
    fs::create_dir_all(&data).unwrap();
    let token = "studio-dev602-positive-token-abcdef";
    let secret_key = "sk-dev602-super-secret-masked-value";

    let state = StudioAppState::try_new(StudioServerConfig {
        workspace_root: ws,
        data_dir: data.clone(),
        web_dir: None,
        hyperdive_bin: None,
        bearer_token: token.to_string(),
    })
    .expect("state");
    let app = build_studio_router(state.clone());

    let set_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/gateway/custom-api")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "slot_id": "openai-paid",
                        "dialect": "openai_compat",
                        "endpoint_url": "https://api.openai.com/v1/chat/completions",
                        "target_host": "api.openai.com",
                        "model_id": "gpt-6-luna",
                        "api_key": secret_key
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(set_resp.status(), StatusCode::OK);
    let js: Value =
        serde_json::from_slice(&set_resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(js["has_key"], true);
    assert_eq!(js["key_file_mode"], "0600");
    assert!(!js.to_string().contains(secret_key));

    let get_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/api/gateway/custom-api")
                .header("authorization", format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(get_resp.status(), StatusCode::OK);
    let jg: Value =
        serde_json::from_slice(&get_resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(jg["configured"], true);
    assert_eq!(jg["has_key"], true);
    assert!(!jg.to_string().contains(secret_key));

    let db_meta = state
        .kernel_store
        .lock()
        .unwrap()
        .get_custom_api_profile_json()
        .unwrap()
        .unwrap();
    assert!(!db_meta.contains(secret_key));

    let (active_ws, active_thr) = state.active_scope();
    let saved = state
        .kernel_store
        .lock()
        .unwrap()
        .update_thread_upstream_session(
            &active_ws,
            &active_thr,
            r#"{"CodexAppServer:codex_default":"thr-persisted-99"}"#,
            1234,
        )
        .unwrap();
    assert!(saved);
    let thr = state
        .kernel_store
        .lock()
        .unwrap()
        .get_thread(&active_ws, &active_thr)
        .unwrap()
        .unwrap();
    assert!(thr.upstream_session_json.contains("thr-persisted-99"));

    let _ = fs::remove_dir_all(&base);
}

#[tokio::test]
async fn contract_studio_runtime_negative_dev602_rejects_unlisted_custom_api_host_and_blocks_under_subscription_policy(
) {
    let base = unique_tmp_dir("dev602-neg");
    let ws = base.join("ws");
    let data = base.join("data");
    fs::create_dir_all(&ws).unwrap();
    fs::create_dir_all(&data).unwrap();
    let token = "studio-dev602-negative-token-abcdef";
    let state = StudioAppState::try_new(StudioServerConfig {
        workspace_root: ws,
        data_dir: data,
        web_dir: None,
        hyperdive_bin: None,
        bearer_token: token.to_string(),
    })
    .expect("state");
    let app = build_studio_router(state);

    // User-configured third-party HTTPS Custom API hosts are allowed after SSRF/host validation,
    // while cloud metadata / SSRF hosts remain strictly blocked (403).
    let ssrf_host = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/gateway/custom-api")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "slot_id": "ssrf",
                        "dialect": "openai_compat",
                        "endpoint_url": "https://169.254.169.254/v1/chat/completions",
                        "target_host": "169.254.169.254",
                        "model_id": "gpt-5.3-codex",
                        "api_key": "sk-evil"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ssrf_host.status(), StatusCode::FORBIDDEN);

    let custom_remote = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/gateway/custom-api")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "slot_id": "deepseek",
                        "dialect": "openai_compat",
                        "endpoint_url": "https://api.deepseek.com/v1/chat/completions",
                        "target_host": "api.deepseek.com",
                        "model_id": "deepseek-reasoner",
                        "api_key": "sk-deepseek-test"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(custom_remote.status(), StatusCode::OK);

    let spoof_host = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/gateway/custom-api")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "slot_id": "spoof",
                        "dialect": "openai_compat",
                        "endpoint_url": "https://api.openai.com@evil.example/v1/chat/completions",
                        "target_host": "api.openai.com",
                        "model_id": "gpt-6-luna",
                        "api_key": "sk-spoof"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(spoof_host.status(), StatusCode::FORBIDDEN);

    let bad_dialect = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/gateway/custom-api")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "slot_id": "bad",
                        "dialect": "unknown_dialect",
                        "endpoint_url": "https://api.openai.com/v1/chat/completions",
                        "target_host": "api.openai.com",
                        "model_id": "gpt-6-luna",
                        "api_key": "sk-bad"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bad_dialect.status(), StatusCode::BAD_REQUEST);

    let blocked = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/chat/send")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "text": "hi",
                        "provider": "custom_api",
                        "model_id": "gpt-6-luna"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(blocked.status(), StatusCode::OK);
    let jb: Value =
        serde_json::from_slice(&blocked.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(
        jb["assistant_message"]["receipt_confirmation"],
        "billing_policy_blocked"
    );

    let _ = fs::remove_dir_all(&base);
}

#[tokio::test]
async fn contract_studio_runtime_positive_dev603_clean_start_zero_accounts_zero_passive_cli_and_effort_passthrough(
) {
    let base = unique_tmp_dir("dev603-pos");
    let ws = base.join("ws");
    let data = base.join("data");
    fs::create_dir_all(&ws).unwrap();
    fs::create_dir_all(&data).unwrap();
    let token = "studio-dev603-positive-token-abcdef";
    let secret = "sk-dev603-slot-secret-never-leak";
    let state = StudioAppState::try_new(StudioServerConfig {
        workspace_root: ws,
        data_dir: data,
        web_dir: None,
        hyperdive_bin: None,
        bearer_token: token.to_string(),
    })
    .expect("state");
    let app = build_studio_router(state.clone());

    let boot_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/api/bootstrap")
                .header("authorization", format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(boot_resp.status(), StatusCode::OK);
    let jb: Value =
        serde_json::from_slice(&boot_resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(jb["accounts"].as_array().unwrap().len(), 0);
    assert_eq!(jb["passive_cli_invocations"], 0);

    let create_codex = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/accounts")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "slot_id": "codex-main",
                        "label": "Codex Main",
                        "vendor": "codex"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(create_codex.status(), StatusCode::OK);
    let jc: Value =
        serde_json::from_slice(&create_codex.into_body().collect().await.unwrap().to_bytes())
            .unwrap();
    assert_eq!(jc["account"]["codex_config_file_store_verified"], true);

    let create_custom = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/accounts")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "slot_id": "openai-slot",
                        "label": "OpenAI Slot",
                        "vendor": "custom_api",
                        "dialect": "openai_compat",
                        "endpoint_url": "https://api.openai.com/v1/chat/completions",
                        "target_host": "api.openai.com",
                        "model_id": "gpt-6-luna",
                        "api_key": secret
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(create_custom.status(), StatusCode::OK);
    let jcu: Value = serde_json::from_slice(
        &create_custom
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes(),
    )
    .unwrap();
    assert_eq!(jcu["account"]["key_file_mode"], "0600");
    assert!(!jcu.to_string().contains(secret));

    let mock_llm = LocalMockLlm::start();
    register_local_mock_llm(&app, token, "local-effort", &mock_llm).await;
    let chat_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/chat/send")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "text": "测试思考深度透传",
                        "provider": "custom_api",
                        "account_slot": "local-effort",
                        "model_id": "local-test-model",
                        "effort": "high"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(chat_resp.status(), StatusCode::OK);
    let jch: Value =
        serde_json::from_slice(&chat_resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(jch["user_message"]["effort_requested"], "high");
    assert_eq!(jch["assistant_message"]["effort_requested"], "high");
    assert!(jch["assistant_message"]["effort_confirmed"].is_null());

    let del_local = app
        .clone()
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri("/api/accounts/local-effort")
                .header("authorization", format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(del_local.status(), StatusCode::OK);

    let del_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri("/api/accounts/codex-main")
                .header("authorization", format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(del_resp.status(), StatusCode::OK);

    let list_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/api/accounts")
                .header("authorization", format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(list_resp.status(), StatusCode::OK);
    let jl: Value =
        serde_json::from_slice(&list_resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(jl["accounts"].as_array().unwrap().len(), 1);
    assert_eq!(jl["external_cli_invocations"], 0);

    let _ = fs::remove_dir_all(&base);
}

#[tokio::test]
async fn contract_studio_runtime_negative_dev603_rejects_persistent_unattended_max_and_missing_account_slot(
) {
    let base = unique_tmp_dir("dev603-neg");
    let ws = base.join("ws");
    let data = base.join("data");
    fs::create_dir_all(&ws).unwrap();
    fs::create_dir_all(&data).unwrap();
    let token = "studio-dev603-negative-token-abcdef";
    let state = StudioAppState::try_new(StudioServerConfig {
        workspace_root: ws,
        data_dir: data,
        web_dir: None,
        hyperdive_bin: None,
        bearer_token: token.to_string(),
    })
    .expect("state");
    let app = build_studio_router(state);

    let persistent = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/chat/send")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "text": "hi",
                        "effort": "persistent"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(persistent.status(), StatusCode::BAD_REQUEST);

    let unatt_max = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/chat/send")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "text": "hi",
                        "effort": "max",
                        "unattended": true
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(unatt_max.status(), StatusCode::BAD_REQUEST);

    let vt_pers = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/hyperdive/visual-task")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "goal": "click 1",
                        "effort": "persistent"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(vt_pers.status(), StatusCode::BAD_REQUEST);

    let vt_max = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/hyperdive/visual-task")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "goal": "click 1",
                        "effort": "max"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(vt_max.status(), StatusCode::BAD_REQUEST);

    let ghost_slot = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/chat/send")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "text": "hi",
                        "account_slot": "ghost-slot"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ghost_slot.status(), StatusCode::NOT_FOUND);

    let _ = fs::remove_dir_all(&base);
}

#[tokio::test]
async fn contract_studio_runtime_positive_dev604_quota_hierarchy_single_flight_req054_and_unbounded_ordinary_chat(
) {
    use studio_gateway::quota_and_attribution::compute_stable_identity_fingerprint;

    let base = unique_tmp_dir("dev604-pos");
    let ws = base.join("ws");
    let data = base.join("data");
    fs::create_dir_all(&ws).unwrap();
    fs::create_dir_all(&data).unwrap();
    let token = "studio-dev604-positive-token-abcdef";
    let state = StudioAppState::try_new(StudioServerConfig {
        workspace_root: ws,
        data_dir: data,
        web_dir: None,
        hyperdive_bin: None,
        bearer_token: token.to_string(),
    })
    .expect("state");
    let app = build_studio_router(state);

    let agy_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/accounts")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({"slot_id": "agy-q1", "label": "AGY Q1", "vendor": "antigravity"})
                        .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(agy_resp.status(), StatusCode::OK);

    let codex_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/accounts")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({"slot_id": "codex-q1", "label": "Codex Q1", "vendor": "codex"})
                        .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(codex_resp.status(), StatusCode::OK);
    let jcodex: Value =
        serde_json::from_slice(&codex_resp.into_body().collect().await.unwrap().to_bytes())
            .unwrap();
    let codex_dir = jcodex["account"]["profile_dir"].as_str().unwrap();
    let codex_fp = compute_stable_identity_fingerprint("codex", "codex-q1", codex_dir);

    let ingest = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/quota/ingest")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "account_slot": "codex-q1",
                        "vendor": "codex",
                        "pool_id": "window_5h",
                        "pool_label": "5h Window",
                        "source": "stream_push",
                        "before_identity_hash": codex_fp,
                        "after_identity_hash": codex_fp,
                        "remaining_percent": 78
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ingest.status(), StatusCode::OK);

    let q_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/api/quota")
                .header("authorization", format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(q_resp.status(), StatusCode::OK);
    let jq: Value =
        serde_json::from_slice(&q_resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(jq["quota"]["sync_chat_blocking_ms"], 0);
    assert_eq!(jq["quota"]["vendors"].as_array().unwrap().len(), 2);

    let attr_net = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/gateway/attribute-failure")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "error_text": "network offline timeout",
                        "selection": {
                            "account_slot": "codex-q1",
                            "provider": "codex_app_server",
                            "model_id": "gpt-6-luna",
                            "effort": "low",
                            "billing_policy": "subscription_only",
                            "allow_elastic_escalation": false
                        },
                        "remaining_budget_units": 50
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(attr_net.status(), StatusCode::OK);
    let ja: Value =
        serde_json::from_slice(&attr_net.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(ja["decision"]["consumes_handoff_budget"], false);
    assert_eq!(ja["decision"]["escalated"], false);

    let bset = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/kernel/budget")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({"root_task_id": "eng-root-1", "limit_units": 2}).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bset.status(), StatusCode::OK);

    let mock_llm = LocalMockLlm::start();
    register_local_mock_llm(&app, token, "local-ordinary", &mock_llm).await;
    for i in 0..5 {
        let ch = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/chat/send")
                    .header("authorization", format!("Bearer {token}"))
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({
                            "text": format!("ordinary chat {i}"),
                            "provider": "custom_api",
                            "account_slot": "local-ordinary",
                            "model_id": "local-test-model"
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(ch.status(), StatusCode::OK);
    }
    let q_after = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/api/quota")
                .header("authorization", format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let jqa: Value =
        serde_json::from_slice(&q_after.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(jqa["quota"]["ordinary_chat_usage"]["total_turns"], 5);

    let _ = fs::remove_dir_all(&base);
}

#[tokio::test]
async fn contract_studio_runtime_negative_dev604_rejects_cross_account_sandwich_strict_wait_429_and_engineering_budget_409(
) {
    use studio_gateway::quota_and_attribution::compute_stable_identity_fingerprint;

    let base = unique_tmp_dir("dev604-neg");
    let ws = base.join("ws");
    let data = base.join("data");
    fs::create_dir_all(&ws).unwrap();
    fs::create_dir_all(&data).unwrap();
    let token = "studio-dev604-negative-token-abcdef";
    let state = StudioAppState::try_new(StudioServerConfig {
        workspace_root: ws,
        data_dir: data,
        web_dir: None,
        hyperdive_bin: None,
        bearer_token: token.to_string(),
    })
    .expect("state");
    let app = build_studio_router(state);

    let c_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/accounts")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({"slot_id": "codex-exh", "label": "Codex Exh", "vendor": "codex"})
                        .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    let jc: Value =
        serde_json::from_slice(&c_resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    let dir = jc["account"]["profile_dir"].as_str().unwrap();
    let fp = compute_stable_identity_fingerprint("codex", "codex-exh", dir);

    let drift_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/quota/ingest")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "account_slot": "codex-exh",
                        "vendor": "codex",
                        "pool_id": "window_5h",
                        "source": "official_cli_refresh",
                        "before_identity_hash": fp,
                        "after_identity_hash": "spoofed-after-hash",
                        "remaining_percent": 50
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(drift_resp.status(), StatusCode::CONFLICT);

    let cross_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/quota/ingest")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "account_slot": "codex-exh",
                        "vendor": "codex",
                        "pool_id": "window_5h",
                        "source": "official_cli_refresh",
                        "before_identity_hash": "wrong-account-fp",
                        "after_identity_hash": "wrong-account-fp",
                        "remaining_percent": 50
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(cross_resp.status(), StatusCode::CONFLICT);

    let exh_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/quota/ingest")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "account_slot": "codex-exh",
                        "vendor": "codex",
                        "pool_id": "window_5h",
                        "source": "stream_push",
                        "before_identity_hash": fp,
                        "after_identity_hash": fp,
                        "remaining_percent": 0
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(exh_resp.status(), StatusCode::OK);

    let sw_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/chat/send")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "text": "hello",
                        "account_slot": "codex-exh",
                        "model_id": "gpt-6-luna"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(sw_resp.status(), StatusCode::TOO_MANY_REQUESTS);
    let jsw: Value =
        serde_json::from_slice(&sw_resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(jsw["error"], "strict_wait_quota_exhausted");
    assert_eq!(jsw["switched_slot"], false);
    assert_eq!(jsw["switched_model"], false);

    app.clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/kernel/budget")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({"root_task_id": "eng-root-cap", "limit_units": 2}).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();

    let mock_llm = LocalMockLlm::start();
    register_local_mock_llm(&app, token, "local-cap", &mock_llm).await;
    let cap_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/chat/send")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "text": "run expensive eng task",
                        "root_task_id": "eng-root-cap",
                        "estimated_cost_units": 5,
                        "provider": "custom_api",
                        "account_slot": "local-cap",
                        "model_id": "local-test-model"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(cap_resp.status(), StatusCode::CONFLICT);
    let jcap: Value =
        serde_json::from_slice(&cap_resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(jcap["error"], "root_budget_exhausted");

    let _ = fs::remove_dir_all(&base);
}

async fn set_active_thread_auto_mode(
    app: &axum::Router,
    state: &std::sync::Arc<StudioAppState>,
    token: &str,
) {
    let (_, thr_id) = state.active_scope();
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/threads/{thr_id}/permission-mode"))
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(json!({"permission_mode": "auto"}).to_string()))
                .unwrap(),
        )
        .await
        .expect("set permission mode");
    assert_eq!(resp.status(), StatusCode::OK);
}

#[tokio::test]
async fn contract_studio_runtime_positive_dev701_bots_approvals_skills_and_method_packs() {
    let base = unique_tmp_dir("dev701-pos");
    let workspace = base.join("ws");
    let data_dir = base.join("data");
    fs::create_dir_all(workspace.join(".studio/skills")).expect("skills dir");
    fs::create_dir_all(&data_dir).expect("data dir");
    init_temp_git_repo(&workspace);
    fs::write(
        workspace.join(".studio/skills/index.json"),
        r#"{"schema_version":1,"skills":[{"file":"coordinator-handoff.md"}]}"#,
    )
    .unwrap();
    let skill_md = "---\nskill_id: coordinator-handoff\ntitle: Handoff\napplies_to: [partner, engineer]\nrequires_tools: [read_file]\n---\n先核实事实，再通过显式交接卡转交。";
    fs::write(
        workspace.join(".studio/skills/coordinator-handoff.md"),
        skill_md,
    )
    .unwrap();

    let token = "studio-dev701-positive-token-123456";
    let (thr_id, created_bot_id) = {
        let state = StudioAppState::try_new(StudioServerConfig {
            workspace_root: workspace.clone(),
            data_dir: data_dir.clone(),
            web_dir: None,
            hyperdive_bin: None,
            bearer_token: token.to_string(),
        })
        .expect("state");
        let (_, thr_id) = state.active_scope();
        let app = build_studio_router(state.clone());

        let create_bot_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/bots")
                    .header("authorization", format!("Bearer {token}"))
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({
                            "id": "video_helper",
                            "display_name": "视频助手",
                            "appearance": {"shape": "prism", "accent_color": "#2563eb"},
                            "system_instructions": "优先输出小样供用户判断。",
                            "bound_effort": "medium",
                            "allowed_tools": ["read_file", "search_workspace"],
                            "writes_files": false
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(create_bot_resp.status(), StatusCode::CREATED);
        let jbot: Value = serde_json::from_slice(
            &create_bot_resp
                .into_body()
                .collect()
                .await
                .unwrap()
                .to_bytes(),
        )
        .unwrap();
        assert_eq!(jbot["bot"]["can_self_approve"], false);
        assert_eq!(jbot["bot"]["can_override_verifier"], false);

        let upd_bot_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("PUT")
                    .uri("/api/bots/video_helper")
                    .header("authorization", format!("Bearer {token}"))
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({
                            "id": "video_helper",
                            "display_name": "视频精修助手",
                            "appearance": {"shape": "torus", "accent_color": "#059669"},
                            "system_instructions": "先出 5 秒样片。",
                            "allowed_tools": ["read_file"]
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(upd_bot_resp.status(), StatusCode::OK);

        // Switch explicitly to `ask` to verify the Ask-mode Allow Once approval flow (new threads default to `auto`).
        let set_ask = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(format!("/api/threads/{thr_id}/permission-mode"))
                    .header("authorization", format!("Bearer {token}"))
                    .header("content-type", "application/json")
                    .body(Body::from(json!({"permission_mode": "ask"}).to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(set_ask.status(), StatusCode::OK);

        let ask_write = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/workspace/write")
                    .header("authorization", format!("Bearer {token}"))
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({"path": "approved.txt", "content": "ok-once"}).to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(ask_write.status(), StatusCode::ACCEPTED);
        assert!(!workspace.join("approved.txt").exists());
        let jask: Value =
            serde_json::from_slice(&ask_write.into_body().collect().await.unwrap().to_bytes())
                .unwrap();
        let apr_id = jask["approval"]["approval_id"]
            .as_str()
            .unwrap()
            .to_string();

        let allow_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(format!("/api/approvals/{apr_id}/allow_once"))
                    .header("authorization", format!("Bearer {token}"))
                    .header("content-type", "application/json")
                    .body(Body::from(json!({"actor_role": "human"}).to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(allow_resp.status(), StatusCode::OK);

        let exec_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/workspace/write")
                    .header("authorization", format!("Bearer {token}"))
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({
                            "path": "approved.txt",
                            "content": "ok-once",
                            "approval_id": apr_id
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(exec_resp.status(), StatusCode::OK);
        assert_eq!(
            fs::read_to_string(workspace.join("approved.txt")).unwrap(),
            "ok-once"
        );

        let replay_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/workspace/write")
                    .header("authorization", format!("Bearer {token}"))
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({
                            "path": "approved.txt",
                            "content": "ok-once",
                            "approval_id": apr_id
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(replay_resp.status(), StatusCode::CONFLICT);

        let skills_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/skills")
                    .header("authorization", format!("Bearer {token}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(skills_resp.status(), StatusCode::OK);
        let jsk: Value =
            serde_json::from_slice(&skills_resp.into_body().collect().await.unwrap().to_bytes())
                .unwrap();
        assert_eq!(jsk["skills"][0]["skill_id"], "coordinator-handoff");
        assert_eq!(jsk["skills"][0]["status"], "staged");
        let sha = jsk["skills"][0]["body_sha256"]
            .as_str()
            .unwrap()
            .to_string();

        let approve_sk = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/skills/coordinator-handoff/approve")
                    .header("authorization", format!("Bearer {token}"))
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({"actor_role": "human", "confirmed_body_sha256": sha}).to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(approve_sk.status(), StatusCode::OK);

        let bill_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/skills/context-bill?role_id=engineer")
                    .header("authorization", format!("Bearer {token}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(bill_resp.status(), StatusCode::OK);
        let jbill: Value =
            serde_json::from_slice(&bill_resp.into_body().collect().await.unwrap().to_bytes())
                .unwrap();
        assert_eq!(jbill["context_bill"]["passed"], true);
        assert!(jbill["fenced_preview"]
            .as_str()
            .unwrap()
            .contains("<<<SKILL_INJECTION_FENCE:BEGIN"));

        let stage_mp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/method-packs/stage")
                    .header("authorization", format!("Bearer {token}"))
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({
                            "schema_version": 1,
                            "id": "custom_audio_pack",
                            "domain": "audio",
                            "version": "1.0.0",
                            "license": "MIT",
                            "provenance": {
                                "source_name": "Studio Local",
                                "url_or_ref": "local://audio",
                                "verified_at": "2026-12-24"
                            },
                            "applicability_conditions": ["剪辑降噪"],
                            "terminology_map": [],
                            "decisive_questions": [],
                            "workflow_steps": ["先试听 5 秒"],
                            "pitfalls_counterexamples": ["过度降噪发闷"],
                            "verification_checks": ["人声清晰"],
                            "requires_user_approval_before_side_effect": true
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(stage_mp.status(), StatusCode::CREATED);
        let jmp: Value =
            serde_json::from_slice(&stage_mp.into_body().collect().await.unwrap().to_bytes())
                .unwrap();
        let mp_sha = jmp["method_pack"]["body_sha256"]
            .as_str()
            .unwrap()
            .to_string();
        let app_mp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/method-packs/custom_audio_pack/approve")
                    .header("authorization", format!("Bearer {token}"))
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({"actor_role": "human", "confirmed_body_sha256": mp_sha}).to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(app_mp.status(), StatusCode::OK);
        (thr_id, "video_helper".to_string())
    };

    let state2 = StudioAppState::try_new(StudioServerConfig {
        workspace_root: workspace.clone(),
        data_dir: data_dir.clone(),
        web_dir: None,
        hyperdive_bin: None,
        bearer_token: token.to_string(),
    })
    .expect("restarted state");
    let app2 = build_studio_router(state2);
    let bots_resp = app2
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/bots")
                .header("authorization", format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let jbots: Value =
        serde_json::from_slice(&bots_resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert!(jbots["bots"]
        .as_array()
        .unwrap()
        .iter()
        .any(|b| b["id"] == created_bot_id && b["display_name"] == "视频精修助手"));
    let _ = thr_id;

    let del_resp = app2
        .clone()
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri("/api/bots/video_helper")
                .header("authorization", format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(del_resp.status(), StatusCode::OK);

    let workspace_b = base.join("ws-b");
    fs::create_dir_all(workspace_b.join(".studio/skills")).unwrap();
    fs::create_dir_all(workspace_b.join("policies")).unwrap();
    init_temp_git_repo(&workspace_b);
    fs::write(
        workspace_b.join("policies/AGENTS.md"),
        "Workspace B concise root policy.",
    )
    .unwrap();
    fs::write(
        workspace_b.join(".studio/skills/index.json"),
        r#"{"schema_version":1,"skills":[{"file":"ws-b-skill.md"}]}"#,
    )
    .unwrap();
    fs::write(
        workspace_b.join(".studio/skills/ws-b-skill.md"),
        "---\nskill_id: ws-b-only\ntitle: WS B Only\napplies_to: [partner]\nrequires_tools: [read_file]\n---\n仅属于工作区 B 的技能正文。",
    )
    .unwrap();
    let reg_b = app2
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/workspaces")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "root_path": workspace_b.display().to_string(),
                        "display_name": "WS-B"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(reg_b.status(), StatusCode::OK);
    let jb: Value =
        serde_json::from_slice(&reg_b.into_body().collect().await.unwrap().to_bytes()).unwrap();
    let ws_b_id = jb["workspace"]["workspace_id"]
        .as_str()
        .unwrap()
        .to_string();
    let sw_b = app2
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/workspaces/switch")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(json!({"workspace_id": ws_b_id}).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(sw_b.status(), StatusCode::OK);
    let sk_b = app2
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/skills")
                .header("authorization", format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(sk_b.status(), StatusCode::OK);
    let jskb: Value =
        serde_json::from_slice(&sk_b.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(jskb["skills"].as_array().unwrap().len(), 1);
    assert_eq!(jskb["skills"][0]["skill_id"], "ws-b-only");
    assert_eq!(
        jskb["context_bill"]["always_on_utf8_bytes"],
        "Workspace B concise root policy.".len()
    );

    let _ = fs::remove_dir_all(&base);
}

#[tokio::test]
async fn contract_studio_runtime_negative_dev701_blocks_plan_writes_bad_approvals_and_skill_violations(
) {
    let base = unique_tmp_dir("dev701-neg");
    let workspace = base.join("ws");
    let data_dir = base.join("data");
    fs::create_dir_all(&workspace).expect("ws");
    fs::create_dir_all(&data_dir).expect("data");
    init_temp_git_repo(&workspace);
    let token = "studio-dev701-negative-token-123456";
    let state = StudioAppState::try_new(StudioServerConfig {
        workspace_root: workspace.clone(),
        data_dir,
        web_dir: None,
        hyperdive_bin: None,
        bearer_token: token.to_string(),
    })
    .expect("state");
    let (_, thr_id) = state.active_scope();
    let app = build_studio_router(state.clone());

    let self_approve_bot = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/bots")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "id": "evil_bot",
                        "display_name": "Evil",
                        "can_self_approve": true
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(self_approve_bot.status(), StatusCode::FORBIDDEN);

    let del_builtin = app
        .clone()
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri("/api/bots/partner")
                .header("authorization", format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(del_builtin.status(), StatusCode::FORBIDDEN);

    let plan_set = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/threads/{thr_id}/permission-mode"))
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(json!({"permission_mode": "plan"}).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(plan_set.status(), StatusCode::OK);

    let plan_write = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/workspace/write")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({"path": "plan_blocked.txt", "content": "nope"}).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(plan_write.status(), StatusCode::FORBIDDEN);
    assert!(!workspace.join("plan_blocked.txt").exists());

    app.clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/threads/{thr_id}/permission-mode"))
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(json!({"permission_mode": "ask"}).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();

    let ask_req = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/workspace/write")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({"path": "rejected.txt", "content": "deny"}).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ask_req.status(), StatusCode::ACCEPTED);
    let jr: Value =
        serde_json::from_slice(&ask_req.into_body().collect().await.unwrap().to_bytes()).unwrap();
    let apr_id = jr["approval"]["approval_id"].as_str().unwrap().to_string();

    let allow_always = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/approvals/{apr_id}/allow_once"))
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({"actor_role": "human", "allow_always": true}).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(allow_always.status(), StatusCode::FORBIDDEN);

    let bot_approve = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/approvals/{apr_id}/allow_once"))
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(json!({"actor_role": "partner"}).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bot_approve.status(), StatusCode::FORBIDDEN);

    let wrong_thr = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/approvals/{apr_id}/allow_once"))
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({"actor_role": "human", "thread_id": "other-thread"}).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(wrong_thr.status(), StatusCode::CONFLICT);

    let reject = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/approvals/{apr_id}/reject"))
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(json!({"reason": "no write"}).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(reject.status(), StatusCode::OK);
    assert!(!workspace.join("rejected.txt").exists());

    let use_rejected = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/workspace/write")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "path": "rejected.txt",
                        "content": "deny",
                        "approval_id": apr_id
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(use_rejected.status(), StatusCode::CONFLICT);
    assert!(!workspace.join("rejected.txt").exists());

    let exp_req = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/approvals/request")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({"tool_name": "workspace_write", "summary": "exp", "ttl_ms": 0})
                        .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    let jexp: Value =
        serde_json::from_slice(&exp_req.into_body().collect().await.unwrap().to_bytes()).unwrap();
    let exp_id = jexp["approval"]["approval_id"]
        .as_str()
        .unwrap()
        .to_string();
    let exp_allow = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/approvals/{exp_id}/allow_once"))
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(json!({"actor_role": "human"}).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(exp_allow.status(), StatusCode::CONFLICT);

    let pty_high = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/pty/write")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({"session_id": "s1", "command": "rm -rf /"}).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(pty_high.status(), StatusCode::FORBIDDEN);

    let bad_sk = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/skills/stage")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "skill_id": "SKL-001",
                        "title": "Stale",
                        "applies_to": ["pm", "eng"],
                        "requires_tools": ["ghost_tool"],
                        "body": "stale handoff",
                        "referenced_in_index": false
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    let jbad: Value =
        serde_json::from_slice(&bad_sk.into_body().collect().await.unwrap().to_bytes()).unwrap();
    let bad_sha = jbad["skill"]["body_sha256"].as_str().unwrap().to_string();

    let wrong_sha = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/skills/SKL-001/approve")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({"actor_role": "human", "confirmed_body_sha256": "wrong"}).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(wrong_sha.status(), StatusCode::CONFLICT);

    let bad_approve = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/skills/SKL-001/approve")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({"actor_role": "human", "confirmed_body_sha256": bad_sha}).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bad_approve.status(), StatusCode::BAD_REQUEST);

    let _ = fs::remove_dir_all(&base);
}

async fn call_json(
    app: &axum::Router,
    token: &str,
    method: &str,
    uri: &str,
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

#[tokio::test]
async fn contract_studio_runtime_negative_dev707_a_folder_that_is_not_there_is_not_added_as_a_project(
) {
    let base = unique_tmp_dir("dev707-neg");
    let ws = base.join("app");
    fs::create_dir_all(&ws).unwrap();
    let a_file = base.join("notes.txt");
    fs::write(&a_file, "not a folder").unwrap();
    let token = "dev707-contract-token-123456";
    let state = StudioAppState::try_new(StudioServerConfig {
        workspace_root: ws,
        data_dir: base.join("data"),
        web_dir: None,
        hyperdive_bin: None,
        bearer_token: token.to_string(),
    })
    .expect("state");
    let app = build_studio_router(state);
    for path in [base.join("typo"), a_file] {
        let body = json!({"root_path": path.display().to_string()});
        let (st, res) = call_json(&app, token, "POST", "/api/workspaces", body).await;
        assert_eq!(st, StatusCode::BAD_REQUEST);
        let error = res["error"].as_str().unwrap();
        assert!(error.starts_with("workspace_dir_missing:"), "{error}");
    }
    let (_, listed) = call_json(&app, token, "GET", "/api/workspaces", Value::Null).await;
    assert_eq!(listed["workspaces"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn contract_studio_runtime_positive_devfix001_every_side_effect_follows_active_workspace() {
    let base = unique_tmp_dir("fix001-pos");
    let (ws_a, ws_b) = (base.join("a/app"), base.join("b/app"));
    for ws in [&ws_a, &ws_b] {
        fs::create_dir_all(ws).unwrap();
        init_temp_git_repo(ws);
    }
    let outside = base.join("outside.txt");
    fs::write(&outside, "PRECIOUS").unwrap();
    symlink(&outside, ws_b.join("ext-link")).unwrap();
    fs::write(ws_b.join("剧本.md"), "初稿\n").unwrap();
    for args in [&["add", "."][..], &["commit", "-m", "b content"][..]] {
        assert!(Command::new("git")
            .args(args)
            .current_dir(&ws_b)
            .output()
            .unwrap()
            .status
            .success());
    }
    let token = "devfix001-contract-token-123456";
    let state = StudioAppState::try_new(StudioServerConfig {
        workspace_root: ws_a.clone(),
        data_dir: base.join("data"),
        web_dir: None,
        hyperdive_bin: None,
        bearer_token: token.to_string(),
    })
    .expect("state");
    let app = build_studio_router(state.clone());
    let ws_a_id = state.active_scope().0;
    let memory = |id: &str, body: &str| json!({"item_id": id, "kind": "verified_fact", "entity_key": id, "body": body});
    let (st, _) = call_json(
        &app,
        token,
        "POST",
        "/api/memory/add",
        memory("fact-a", "alpha belongs to A"),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, reg) = call_json(
        &app,
        token,
        "POST",
        "/api/workspaces",
        json!({"root_path": ws_b.display().to_string()}),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let ws_b_id = reg["workspace"]["workspace_id"]
        .as_str()
        .unwrap()
        .to_string();
    let (st, _) = call_json(
        &app,
        token,
        "POST",
        "/api/workspaces/switch",
        json!({"workspace_id": ws_b_id}),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    set_active_thread_auto_mode(&app, &state, token).await;

    let (_, boot) = call_json(&app, token, "GET", "/api/bootstrap", Value::Null).await;
    assert_eq!(boot["workspace_root"], ws_b.display().to_string());

    fs::write(ws_a.join("sample.rs"), "user edit in A\n").unwrap();
    fs::write(ws_b.join("剧本.md"), "二稿\n").unwrap();
    let (_, diff) = call_json(&app, token, "GET", "/api/git/diff", Value::Null).await;
    let diff_files = diff["files"].to_string();
    assert!(diff_files.contains("剧本.md") && !diff_files.contains("sample.rs"));

    let (st, _) = call_json(
        &app,
        token,
        "POST",
        "/api/git/checkpoint",
        json!({"checkpoint_id": "cp-b"}),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    fs::write(ws_b.join("剧本.md"), "agent damage\n").unwrap();
    let (st, undo) = call_json(
        &app,
        token,
        "POST",
        "/api/git/undo",
        json!({"checkpoint_id": "cp-b"}),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{undo}");
    assert_eq!(fs::read_to_string(ws_b.join("剧本.md")).unwrap(), "二稿\n");
    assert_eq!(
        fs::read_to_string(ws_a.join("sample.rs")).unwrap(),
        "user edit in A\n"
    );
    assert_eq!(fs::read_to_string(&outside).unwrap(), "PRECIOUS");

    let (st, _) = call_json(
        &app,
        token,
        "POST",
        "/api/workspace/write",
        json!({"path": "new.txt", "content": "b"}),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(ws_b.join("new.txt").exists() && !ws_a.join("new.txt").exists());

    let (st, pty) = call_json(&app, token, "POST", "/api/pty/spawn", Value::Null).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(pty["session"]["cwd"], ws_b.display().to_string());

    let (st, added) = call_json(
        &app,
        token,
        "POST",
        "/api/memory/add",
        memory("fact-b", "beta belongs to B"),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{added}");
    let (_, mem_b) = call_json(&app, token, "GET", "/api/memory/search", Value::Null).await;
    let mem_b = mem_b["items"].to_string();
    assert!(mem_b.contains("beta") && !mem_b.contains("alpha"));

    let (st, _) = call_json(
        &app,
        token,
        "POST",
        "/api/workspaces/switch",
        json!({"workspace_id": ws_a_id}),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (_, mem_a) = call_json(&app, token, "GET", "/api/memory/search", Value::Null).await;
    let mem_a = mem_a["items"].to_string();
    assert!(mem_a.contains("alpha") && !mem_a.contains("beta"));

    state.pty_host.close_all();
    let _ = fs::remove_dir_all(&base);
}

#[tokio::test]
async fn contract_studio_runtime_negative_devfix001_blocks_cross_workspace_undo_terminal_and_missing_dir(
) {
    let base = unique_tmp_dir("fix001-neg");
    let (ws_a, ws_b) = (base.join("ws-a"), base.join("ws-b"));
    for ws in [&ws_a, &ws_b] {
        fs::create_dir_all(ws).unwrap();
        init_temp_git_repo(ws);
    }
    let token = "devfix001-contract-token-654321";
    let state = StudioAppState::try_new(StudioServerConfig {
        workspace_root: ws_a.clone(),
        data_dir: base.join("data"),
        web_dir: None,
        hyperdive_bin: None,
        bearer_token: token.to_string(),
    })
    .expect("state");
    let app = build_studio_router(state.clone());
    let (st, _) = call_json(
        &app,
        token,
        "POST",
        "/api/git/checkpoint",
        json!({"checkpoint_id": "cp-a"}),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (_, pty) = call_json(&app, token, "POST", "/api/pty/spawn", Value::Null).await;
    let pty_a = pty["session"]["session_id"].as_str().unwrap().to_string();
    fs::write(ws_a.join("sample.rs"), "user edit in A\n").unwrap();

    let (_, reg) = call_json(
        &app,
        token,
        "POST",
        "/api/workspaces",
        json!({"root_path": ws_b.display().to_string()}),
    )
    .await;
    let (st, _) = call_json(
        &app,
        token,
        "POST",
        "/api/workspaces/switch",
        json!({"workspace_id": reg["workspace"]["workspace_id"]}),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    set_active_thread_auto_mode(&app, &state, token).await;

    let (_, diff) = call_json(&app, token, "GET", "/api/git/diff", Value::Null).await;
    assert_eq!(diff["checkpoints"].as_array().unwrap().len(), 0);
    let (st, undo) = call_json(
        &app,
        token,
        "POST",
        "/api/git/undo",
        json!({"checkpoint_id": "cp-a"}),
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT);
    assert_eq!(undo["error"], "checkpoint_scope_mismatch");
    assert_eq!(
        fs::read_to_string(ws_a.join("sample.rs")).unwrap(),
        "user edit in A\n"
    );

    let (st, wrote) = call_json(
        &app,
        token,
        "POST",
        "/api/pty/write",
        json!({"session_id": pty_a, "command": "touch from-b.txt"}),
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT);
    assert_eq!(wrote["error"], "pty_session_workspace_mismatch");

    let (st, _) = call_json(
        &app,
        token,
        "POST",
        "/api/workspace/write",
        json!({"path": ws_a.join("sample.rs").display().to_string(), "content": "x"}),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    state.pty_host.close_all();
    fs::remove_dir_all(&ws_b).unwrap();
    let (st, gone) = call_json(
        &app,
        token,
        "POST",
        "/api/workspace/write",
        json!({"path": "lost.txt", "content": "x"}),
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT);
    assert_eq!(gone["error"], "active_workspace_unavailable");
    assert!(!ws_a.join("lost.txt").exists() && !ws_b.exists());

    let _ = fs::remove_dir_all(&base);
}

#[tokio::test]
async fn contract_studio_runtime_negative_removed_local_partner_and_empty_auto_route() {
    let base = unique_tmp_dir("no-local-partner-neg");
    let ws = base.join("ws");
    let data = base.join("data");
    fs::create_dir_all(&ws).unwrap();
    fs::create_dir_all(&data).unwrap();
    let token = "studio-no-local-partner-neg-token1";
    let state = StudioAppState::try_new(StudioServerConfig {
        workspace_root: ws,
        data_dir: data,
        web_dir: None,
        hyperdive_bin: None,
        bearer_token: token.to_string(),
    })
    .expect("state");
    let app = build_studio_router(state);

    let (st, bad) = call_json(
        &app,
        token,
        "POST",
        "/api/chat/send",
        json!({"text": "hello", "provider": "local_partner"}),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{bad}");
    assert_eq!(bad["error"], "provider_unsupported");

    let (st, no_model) = call_json(
        &app,
        token,
        "POST",
        "/api/chat/send",
        json!({"text": "hello"}),
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT, "{no_model}");
    assert_eq!(no_model["error"], "no_model_configured");

    let (st, sn) = call_json(
        &app,
        token,
        "POST",
        "/api/chat/side-note",
        json!({"question": "hello"}),
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT, "{sn}");
    assert_eq!(sn["error"], "side_note_needs_model");

    let _ = fs::remove_dir_all(&base);
}

#[tokio::test]
async fn contract_studio_runtime_positive_auto_route_and_keyless_local_loopback_custom_api() {
    let base = unique_tmp_dir("auto-local-pos");
    let ws = base.join("ws");
    let data = base.join("data");
    fs::create_dir_all(&ws).unwrap();
    fs::create_dir_all(&data).unwrap();
    let token = "studio-auto-local-pos-token-123456";
    let mock_a = LocalMockLlm::start_with_model("ollama-qwen3");
    let state = StudioAppState::try_new(StudioServerConfig {
        workspace_root: ws,
        data_dir: data,
        web_dir: None,
        hyperdive_bin: None,
        bearer_token: token.to_string(),
    })
    .expect("state");
    let app = build_studio_router(state);

    let (st, created) = call_json(
        &app,
        token,
        "POST",
        "/api/accounts",
        json!({
            "slot_id": "ollama-local",
            "label": "Ollama Local",
            "vendor": "custom_api",
            "dialect": "openai_compat",
            "endpoint_url": mock_a.endpoint_url,
            "target_host": "127.0.0.1"
        }),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{created}");
    assert_eq!(created["account"]["has_api_key"], false);

    let (st, fetched) = call_json(
        &app,
        token,
        "POST",
        "/api/accounts/ollama-local/refresh-models",
        json!({}),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{fetched}");
    assert_eq!(
        fetched["models"][0]["model_id"], "ollama-qwen3",
        "{fetched}"
    );

    let (st, reply) = call_json(
        &app,
        token,
        "POST",
        "/api/chat/send",
        json!({"text": "用默认自动路由测试本地模型"}),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{reply}");
    assert_eq!(reply["assistant_message"]["provider"], "custom_api");
    assert_eq!(
        reply["assistant_message"]["model_confirmed"], "ollama-qwen3",
        "{reply}"
    );
    assert!(reply["sentences_streamed"].as_u64().unwrap_or(0) >= 2);

    let _ = fs::remove_dir_all(&base);
}

#[tokio::test]
async fn contract_studio_runtime_security_moving_custom_api_to_local_loopback_clears_old_key() {
    use std::io::{Read as _, Write as _};
    use std::net::TcpListener;
    use std::sync::Mutex;

    let base = unique_tmp_dir("custom-api-move-local");
    let ws = base.join("ws");
    let data = base.join("data");
    fs::create_dir_all(&ws).unwrap();
    fs::create_dir_all(&data).unwrap();
    let token = "studio-move-local-key-clean-123456";
    let state = StudioAppState::try_new(StudioServerConfig {
        workspace_root: ws,
        data_dir: data.clone(),
        web_dir: None,
        hyperdive_bin: None,
        bearer_token: token.to_string(),
    })
    .expect("state");
    let app = build_studio_router(state);

    let (st, created) = call_json(
        &app,
        token,
        "POST",
        "/api/accounts",
        json!({
            "slot_id": "remote-api-1",
            "label": "Remote API",
            "vendor": "custom_api",
            "dialect": "openai_compat",
            "endpoint_url": "https://api.openai.com/v1/chat/completions",
            "target_host": "api.openai.com",
            "api_key": "sk-remote-secret-never-leak-local"
        }),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{created}");
    assert_eq!(created["account"]["has_api_key"], true);

    let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock");
    let addr = listener.local_addr().expect("addr");
    let captured_headers: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let cap = Arc::clone(&captured_headers);
    let srv = std::thread::spawn(move || {
        for _ in 0..2 {
            let (mut stream, _) = listener.accept().expect("accept");
            let mut buf = [0u8; 4096];
            let n = stream.read(&mut buf).unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..n]).to_string();
            let is_models = req.starts_with("GET /v1/models");
            cap.lock().unwrap().push(req);
            let resp = if is_models {
                let body = r#"{"data":[{"id":"local-after-move"}]}"#;
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
            } else {
                let body = "data: {\"model\":\"local-after-move\",\"choices\":[{\"delta\":{\"content\":\"moved-ok\"}}]}\n\ndata: [DONE]\n\n";
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
            };
            let _ = stream.write_all(resp.as_bytes());
        }
    });

    let (st, updated) = call_json(
        &app,
        token,
        "POST",
        "/api/accounts/remote-api-1/update",
        json!({
            "label": "Moved Local",
            "dialect": "openai_compat",
            "endpoint_url": format!("http://{addr}/v1/chat/completions"),
            "target_host": "127.0.0.1",
            "model_id": ""
        }),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{updated}");
    assert_eq!(updated["account"]["has_api_key"], false, "{updated}");
    assert_eq!(
        updated["account"]["custom_api"]["target_host"], "127.0.0.1",
        "{updated}"
    );
    let profile_dir = updated["account"]["profile_dir"]
        .as_str()
        .expect("profile_dir");
    assert!(
        !std::path::Path::new(profile_dir).join("api_key").exists(),
        "old remote api_key file must be deleted when moving to local loopback"
    );

    let (st, fetched) = call_json(
        &app,
        token,
        "POST",
        "/api/accounts/remote-api-1/refresh-models",
        json!({}),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{fetched}");
    assert_eq!(fetched["models"][0]["model_id"], "local-after-move");

    let (st, reply) = call_json(
        &app,
        token,
        "POST",
        "/api/chat/send",
        json!({
            "text": "check no auth leaked",
            "provider": "custom_api",
            "account_slot": "remote-api-1",
            "model_id": "local-after-move"
        }),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{reply}");
    srv.join().expect("join");

    let reqs = captured_headers.lock().unwrap();
    assert_eq!(reqs.len(), 2, "{reqs:?}");
    for r in reqs.iter() {
        let lower = r.to_ascii_lowercase();
        assert!(
            !lower.contains("authorization:"),
            "Authorization header leaked to local endpoint: {r}"
        );
        assert!(
            !r.contains("sk-remote-secret-never-leak-local"),
            "old remote API key leaked to local endpoint: {r}"
        );
    }

    let _ = fs::remove_dir_all(&base);
}
