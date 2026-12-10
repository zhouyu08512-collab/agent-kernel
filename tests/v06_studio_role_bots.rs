use agent_kernel::git_workspace::GitWorkspaceManager;
use agent_kernel::live_ui::start_dual_port_servers;
use agent_kernel::studio::{
    append_chat_message, clear_chat_history, delete_bot, list_workspace_files, load_bots,
    load_chat_history, read_workspace_file, resolve_mentioned_bots, save_bot,
    save_uploaded_attachment, ChatMessage, RoleBot,
};
use chrono::Utc;
use std::path::Path;
use tempfile::tempdir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::process::Command;

async fn init_git_repo(repo: &Path) {
    tokio::fs::create_dir_all(repo).await.unwrap();
    for args in [
        vec!["init", "-b", "main"],
        vec!["config", "user.name", "Studio Test"],
        vec!["config", "user.email", "studio@test.local"],
    ] {
        let out = Command::new("git")
            .args(&args)
            .current_dir(repo)
            .output()
            .await
            .unwrap();
        assert!(out.status.success());
    }
    tokio::fs::write(repo.join("README.md"), "# Studio Test Repo\n")
        .await
        .unwrap();
    GitWorkspaceManager::commit_all(repo, "init").await.unwrap();
}

async fn send_http(port: u16, raw_req: &str) -> (u16, String) {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    stream.write_all(raw_req.as_bytes()).await.unwrap();
    let mut buf = Vec::new();
    stream.read_to_end(&mut buf).await.unwrap();
    let resp = String::from_utf8_lossy(&buf).to_string();
    let status_code = resp
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse::<u16>().ok())
        .unwrap_or(0);
    (status_code, resp)
}

#[tokio::test]
async fn studio_role_bots_seed_customize_delete_and_team_routing() {
    let tmp = tempdir().unwrap();
    let repo = tmp.path().join("repo");
    init_git_repo(&repo).await;

    let seeded = load_bots(&repo);
    assert_eq!(seeded.len(), 5);
    assert_eq!(seeded[0].id, "researcher");
    assert_eq!(seeded[4].id, "critic");

    // Customize & delete custom RoleBot
    let custom = RoleBot {
        id: "audio-pro".into(),
        name: "混音专家".into(),
        avatar: "🎛".into(),
        tagline: "LUFS / Bus / Aux 设计".into(),
        persona_prompt: "Design Pro Tools grade audio routing.".into(),
        subtask_kind: "architect".into(),
        preferred_slot: Some("codex-local".into()),
        model: Some("gpt-5.3-codex".into()),
        reasoning_effort: Some("high".into()),
        avoid_same_vendor_as: None,
        can_delegate: false,
        built_in: false,
    };
    let after_add = save_bot(&repo, custom).unwrap();
    assert_eq!(after_add.len(), 6);

    // Built-in bot cannot be deleted; custom bot can
    assert!(delete_bot(&repo, "engineer").is_err());
    let after_del = delete_bot(&repo, "audio-pro").unwrap();
    assert_eq!(after_del.len(), 5);

    // Multi-bot @mention resolution in Team Room preserves mention order
    let bots = load_bots(&repo);
    let routed = resolve_mentioned_bots("team", "先让 @工程师 改好，再让 @验收官 实测", &bots);
    assert_eq!(routed.len(), 2);
    assert_eq!(routed[0].id, "engineer");
    assert_eq!(routed[1].id, "critic");

    // Chat persistence, attachment decode, and safe file reads
    append_chat_message(
        &repo,
        &ChatMessage {
            id: "m1".into(),
            thread_id: "team".into(),
            role: "user".into(),
            bot_id: None,
            bot_name: "你".into(),
            bot_avatar: "🧑".into(),
            text: "你好".into(),
            attachments: vec![],
            slot_used: None,
            model_used: None,
            effort_used: None,
            tokens: None,
            checkpoint_sha: None,
            changed_files: vec![],
            created_at: Utc::now(),
        },
    )
    .unwrap();
    assert_eq!(load_chat_history(&repo, "team").len(), 1);
    clear_chat_history(&repo, "team").unwrap();
    assert!(load_chat_history(&repo, "team").is_empty());

    let att_rel =
        save_uploaded_attachment(&repo, "ref.png", "data:image/png;base64,SGVsbG8=").unwrap();
    assert!(repo.join(&att_rel).is_file());
    assert!(read_workspace_file(&repo, "README.md")
        .unwrap()
        .contains("Studio Test Repo"));
    assert!(read_workspace_file(&repo, ".git/config").is_err());
    assert!(read_workspace_file(&repo, "../secret").is_err());
}

#[tokio::test]
async fn studio_http_api_and_live_workspace_preview_security() {
    let tmp = tempdir().unwrap();
    let repo = tmp.path().join("repo");
    init_git_repo(&repo).await;

    // Create an untracked live HTML prototype inside workspace
    tokio::fs::create_dir_all(repo.join("design"))
        .await
        .unwrap();
    tokio::fs::write(
        repo.join("design/live.html"),
        "<!doctype html><h1>Live Interactive Stage</h1>",
    )
    .await
    .unwrap();

    let db_url = format!(
        "sqlite://{}",
        repo.join(".agent-kernel/studio.db").display()
    );
    let mut handle = start_dual_port_servers(repo.clone(), db_url, None, 0, 0)
        .await
        .unwrap();

    let (root_code, root_resp) = send_http(
        handle.control_port,
        "GET / HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n",
    )
    .await;
    assert_eq!(root_code, 200);
    assert!(root_resp.contains("Agent Kernel Studio"));

    let (bots_code, bots_resp) = send_http(
        handle.control_port,
        "GET /api/studio/bots HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n",
    )
    .await;
    assert_eq!(bots_code, 200);
    assert!(bots_resp.contains("researcher"));

    let (files_code, files_resp) = send_http(
        handle.control_port,
        "GET /api/studio/files HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n",
    )
    .await;
    assert_eq!(files_code, 200);
    assert!(files_resp.contains("design/live.html"));

    // Untracked live HTML is immediately served on preview origin with exact frame-ancestors CSP
    let (prev_code, prev_resp) = send_http(
        handle.preview_port,
        "GET /design/live.html HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n",
    )
    .await;
    assert_eq!(prev_code, 200);
    assert!(prev_resp.contains("Live Interactive Stage"));
    assert!(prev_resp.contains(&format!(
        "frame-ancestors http://127.0.0.1:{}",
        handle.control_port
    )));

    // Sensitive paths remain blocked on both preview and file API
    let (git_prev_code, _) = send_http(
        handle.preview_port,
        "GET /.git/config HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n",
    )
    .await;
    assert_ne!(git_prev_code, 200);

    let (git_api_code, _) = send_http(
        handle.control_port,
        "GET /api/studio/file?path=.git/config HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n",
    )
    .await;
    assert_eq!(git_api_code, 400);

    // Control write routes still reject missing token
    let body = r#"{"id":"my-bot","name":"测试员","avatar":"🔎","tagline":"t","persona_prompt":"p","subtask_kind":"investigate"}"#;
    let (unauth_code, _) = send_http(
        handle.control_port,
        &format!(
            "POST /api/studio/bots HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        ),
    )
    .await;
    assert_eq!(unauth_code, 403);

    let (auth_code, auth_resp) = send_http(
        handle.control_port,
        &format!(
            "POST /api/studio/bots HTTP/1.1\r\nHost: 127.0.0.1\r\nOrigin: {}\r\nX-Kernel-Control-Token: {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            handle.control_origin,
            handle.control_token,
            body.len()
        ),
    )
    .await;
    assert_eq!(auth_code, 200);
    assert!(auth_resp.contains("my-bot"));

    let files_after = list_workspace_files(&repo);
    assert!(files_after
        .preview_html_files
        .contains(&"design/live.html".to_string()));
    handle.shutdown();
}
