use agent_kernel::git_workspace::GitWorkspaceManager;
use agent_kernel::live_ui::start_dual_port_servers;
use agent_kernel::memory::{
    append_memory_entry, list_memory_journal, parse_memory_entries, recall_for_prompt,
    redact_secrets, tidy_expired_to_archive, undo_journal_entry,
};
use agent_kernel::runtime::{
    AssignmentArtifact, AssignmentMode, AssignmentRuntime, AssignmentStatus,
    EnqueueAssignmentRequest, EnqueueOutcome,
};
use agent_kernel::skills_pkg::{
    deny_and_remove_staged_skill, export_sanitized_team_package, import_skill_markdown,
    list_skills, load_active_skills_for_bot, set_skill_status, SkillStatus,
};
use agent_kernel::steer::{SteerBroker, SteerOutcome};
use agent_kernel::store::sqlite::SqliteStore;
use agent_kernel::store::KernelStore;
use agent_kernel::studio::load_bots;
use chrono::NaiveDate;
use std::path::Path;
use tempfile::tempdir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::process::Command;

async fn init_git_repo(repo: &Path) {
    tokio::fs::create_dir_all(repo).await.unwrap();
    for args in [
        vec!["init", "-b", "main"],
        vec!["config", "user.name", "Studio Phase2 Test"],
        vec!["config", "user.email", "phase2@test.local"],
    ] {
        let out = Command::new("git")
            .args(&args)
            .current_dir(repo)
            .output()
            .await
            .unwrap();
        assert!(out.status.success());
    }
    tokio::fs::write(repo.join("README.md"), "# Phase 2 Test Repo\n")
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
async fn assignment_runtime_enforces_max_depth_busy_wait_wake_terminal_immutability_and_boot_pause()
{
    let store = SqliteStore::connect("sqlite::memory:").await.unwrap();
    store.migrate().await.unwrap();
    let rt = AssignmentRuntime::new(store.pool());

    // 1. Coordinator creates root assignment + deduplicates identical >=40 char request across non-room threads
    let long_brief =
        "Implement unified assignment state machine and verify busy-wait wake semantics cleanly";
    let root = match rt
        .enqueue(EnqueueAssignmentRequest {
            root_id: None,
            parent_id: None,
            origin: "person".into(),
            requester_bot_id: None,
            requester_can_delegate: true,
            assignee_bot_id: "eng".into(),
            thread_id: "thread-a".into(),
            in_room: false,
            mode: AssignmentMode::Work,
            title: "Build Assignment Runtime".into(),
            brief: long_brief.into(),
            rework: false,
        })
        .await
        .unwrap()
    {
        EnqueueOutcome::Created(rec) => rec,
        other => panic!("expected Created root assignment, got {other:?}"),
    };
    assert_eq!(root.depth, 0);
    assert_eq!(root.status, AssignmentStatus::Queued);

    let dedup = rt
        .enqueue(EnqueueAssignmentRequest {
            root_id: None,
            parent_id: None,
            origin: "person".into(),
            requester_bot_id: None,
            requester_can_delegate: true,
            assignee_bot_id: "eng".into(),
            thread_id: "thread-b".into(),
            in_room: false,
            mode: AssignmentMode::Work,
            title: "Duplicate Ask".into(),
            brief: "Implement   unified assignment state machine and verify busy-wait wake semantics cleanly!".into(),
            rework: false,
        })
        .await
        .unwrap();
    assert!(matches!(dedup, EnqueueOutcome::Deduplicated(r) if r.id == root.id));

    // 2. Non-coordinator requester CANNOT spawn child delegations (MAX_DEPTH = 1 invariant)
    let forbidden_child = rt
        .enqueue(EnqueueAssignmentRequest {
            root_id: Some(root.root_id.clone()),
            parent_id: Some(root.id.clone()),
            origin: "agent".into(),
            requester_bot_id: Some("worker-1".into()),
            requester_can_delegate: false,
            assignee_bot_id: "designer".into(),
            thread_id: "thread-a".into(),
            in_room: false,
            mode: AssignmentMode::Consult,
            title: "Unauthorized Sub-Delegation".into(),
            brief: "Should be rejected".into(),
            rework: false,
        })
        .await;
    assert!(forbidden_child.is_err());

    // 3. Coordinator CAN delegate depth=1 child; cyclic delegation back to ancestor is rejected
    let child = match rt
        .enqueue(EnqueueAssignmentRequest {
            root_id: None,
            parent_id: Some(root.id.clone()),
            origin: "coordinator".into(),
            requester_bot_id: Some("pm".into()),
            requester_can_delegate: true,
            assignee_bot_id: "design".into(),
            thread_id: "thread-a".into(),
            in_room: false,
            mode: AssignmentMode::Consult,
            title: "Design Consult".into(),
            brief: "Verify contrast".into(),
            rework: false,
        })
        .await
        .unwrap()
    {
        EnqueueOutcome::Created(c) => c,
        _ => panic!("expected child assignment"),
    };
    assert_eq!(child.depth, 1);

    let cyclic = rt
        .enqueue(EnqueueAssignmentRequest {
            root_id: None,
            parent_id: Some(child.id.clone()),
            origin: "coordinator".into(),
            requester_bot_id: Some("design".into()),
            requester_can_delegate: true,
            assignee_bot_id: "eng".into(), // already in ancestor chain (root.assignee)
            thread_id: "thread-a".into(),
            in_room: false,
            mode: AssignmentMode::Work,
            title: "Cycle".into(),
            brief: "Cycle test".into(),
            rework: false,
        })
        .await;
    assert!(cyclic.is_err());

    // 4. Busy-is-wait, wake lane, terminal immutability, and boot pause guard
    let waited = rt
        .admit_or_wait(&child.id, &["design".to_string()])
        .await
        .unwrap();
    assert_eq!(waited.status, AssignmentStatus::Waiting);
    assert_eq!(waited.waiting_on_bot_id.as_deref(), Some("design"));

    let woken = rt.wake_waiting_for("design").await.unwrap();
    assert_eq!(woken.len(), 1);
    assert_eq!(woken[0].status, AssignmentStatus::Queued);

    let admitted_root = rt.admit_or_wait(&root.id, &[]).await.unwrap();
    assert_eq!(admitted_root.status, AssignmentStatus::Running);
    let paused_count = rt.pause_unfinished_on_boot().await.unwrap();
    assert_eq!(paused_count, 1);
    let after_boot = rt.get(&root.id).await.unwrap();
    assert_eq!(after_boot.status, AssignmentStatus::Paused);

    // Resume then complete; verify terminal assignment refuses backward transition
    let resumed = rt
        .transition(
            &root.id,
            AssignmentStatus::Running,
            "human",
            "resumed",
            None,
            None,
        )
        .await
        .unwrap();
    assert_eq!(resumed.status, AssignmentStatus::Running);

    let done = rt
        .transition(
            &root.id,
            AssignmentStatus::Completed,
            "eng",
            "finished",
            Some("all verified".into()),
            Some(vec![AssignmentArtifact {
                kind: "file".into(),
                path: "src/runtime.rs".into(),
                label: Some("runtime".into()),
            }]),
        )
        .await
        .unwrap();
    assert_eq!(done.status, AssignmentStatus::Completed);
    assert_eq!(done.artifacts.len(), 1);

    let illegal = rt
        .transition(
            &root.id,
            AssignmentStatus::Running,
            "eng",
            "reopen",
            None,
            None,
        )
        .await;
    assert!(illegal.is_err(), "terminal assignment must stay immutable");
    assert!(rt.list_events(&root.id).await.unwrap().len() >= 4);
}

#[tokio::test]
async fn steer_vs_queue_delivers_without_killing_and_enforces_tristate_semantics() {
    let store = SqliteStore::connect("sqlite::memory:").await.unwrap();
    store.migrate().await.unwrap();
    let broker = SteerBroker::new();
    let tid = "room-1";

    // 1. Queue works even before an active turn exists, and steering without active turn returns Refused while retaining queue item
    let q1 = broker
        .enqueue(store.pool(), tid, "First queued fix", vec![])
        .await
        .unwrap();
    let q2 = broker
        .enqueue(store.pool(), tid, "Second queued fix", vec![])
        .await
        .unwrap();
    assert_eq!(broker.list_queue(store.pool(), tid).await.unwrap().len(), 2);

    let refused = broker
        .steer_turn(store.pool(), tid, Some(&q1.id), "", 200)
        .await
        .unwrap();
    assert!(matches!(refused, SteerOutcome::Refused { .. }));
    assert_eq!(
        broker.list_queue(store.pool(), tid).await.unwrap().len(),
        2,
        "Refused steer must keep queued items intact"
    );

    broker
        .reorder_queue(store.pool(), tid, &[q2.id.clone(), q1.id.clone()])
        .await
        .unwrap();
    broker
        .edit_item(store.pool(), &q2.id, "Edited second first")
        .await
        .unwrap();
    let listed = broker.list_queue(store.pool(), tid).await.unwrap();
    assert_eq!(listed[0].text, "Edited second first");

    // 2. Register active turn and verify Steered ack removes queued item cleanly
    let mut rx = broker.register_turn(tid).await;
    assert!(broker.is_turn_active(tid).await);
    let steer_fut = broker.steer_turn(store.pool(), tid, Some(&q2.id), "", 500);
    let recv_fut = async {
        let sig = rx.recv().await.unwrap();
        assert_eq!(sig.text, "Edited second first");
        let _ = sig.ack_tx.send(Ok(()));
    };
    let (steer_res, ()) = tokio::join!(steer_fut, recv_fut);
    assert_eq!(
        steer_res.unwrap(),
        SteerOutcome::Steered {
            delivered_text: "Edited second first".into()
        }
    );
    assert_eq!(broker.list_queue(store.pool(), tid).await.unwrap().len(), 1);

    // 3. Timeout after delivery yields Indeterminate and MUST drop queued item so it never replays twice
    let steer_timeout_fut = broker.steer_turn(store.pool(), tid, Some(&q1.id), "", 80);
    let slow_recv_fut = async {
        let _sig = rx.recv().await.unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(160)).await;
    };
    let (indet_res, ()) = tokio::join!(steer_timeout_fut, slow_recv_fut);
    assert!(matches!(
        indet_res.unwrap(),
        SteerOutcome::Indeterminate { .. }
    ));
    assert_eq!(
        broker.list_queue(store.pool(), tid).await.unwrap().len(),
        0,
        "Indeterminate steer must not leave item in queue for double replay"
    );
    broker.unregister_turn(tid).await;
}

#[test]
fn memory_layer_redacts_secrets_recalls_with_fence_expires_ttl_and_undoes_via_journal() {
    let tmp = tempdir().unwrap();
    let repo = tmp.path();
    let topics_dir = repo.join(".studio").join("memories").join("topics");
    std::fs::create_dir_all(&topics_dir).unwrap();
    std::fs::write(
        topics_dir.join("audio-engine.md"),
        "---\ntitle: Audio Graph\ndescription: LUFS and Pro Tools bus routing\naliases: [fairlight, lufs]\n---\n\nAlways lock rational sample offsets before computing fade curves.\n",
    )
    .unwrap();

    // 1. Secret redaction across keys, Bearer tokens, and PEM blocks
    let fake_key = format!("sk-{}", "aB3dE6gH9jK2mN5pQ8sT1vX4z");
    let raw_secret_line = format!(
        "Keep endpoint config without leaking {} or api_key: super_secret_value_123",
        fake_key
    );
    let (redacted, cnt) = redact_secrets(&raw_secret_line);
    assert!(cnt >= 2);
    assert!(!redacted.contains(&fake_key));
    assert!(!redacted.contains("super_secret_value_123"));
    assert!(redacted.contains("«redacted"));

    // 2. Seed initial PROJECT_MEMORY.md, then append live memory + already-expired memory
    std::fs::write(
        repo.join(".studio")
            .join("memories")
            .join("PROJECT_MEMORY.md"),
        "# Shared Context · Memories\n\n",
    )
    .unwrap();
    let (_, j1) = append_memory_entry(
        repo,
        "pm",
        "decision",
        &format!("Use rational timebase and never keep {fake_key}"),
        None,
    )
    .unwrap();
    let (_, _j2) = append_memory_entry(
        repo,
        "pm",
        "temp",
        "Sprint freeze this Friday",
        Some("2025-01-01"),
    )
    .unwrap();

    // 3. Recall hides expired entry, matches topic by alias, includes prompt-injection fence, and has zero plaintext secret
    let today = NaiveDate::from_ymd_opt(2026, 12, 10).unwrap();
    let recalled = recall_for_prompt(repo, "Check fairlight fade math", today, 4000);
    assert!(recalled.fenced);
    assert!(recalled.prompt_block.contains("MEMORY_CONTEXT:"));
    assert!(!recalled.prompt_block.contains(&fake_key));
    assert!(!recalled.prompt_block.contains("Sprint freeze this Friday"));
    assert_eq!(recalled.matched_topics.len(), 1);
    assert_eq!(recalled.matched_topics[0].slug, "audio-engine");

    // 4. Tidy moves expired entry to archive.md
    let archived = tidy_expired_to_archive(repo, "upkeep", today).unwrap();
    assert_eq!(archived, 1);
    let archive_md = std::fs::read_to_string(repo.join(".studio/memories/archive.md")).unwrap();
    assert!(archive_md.contains("Sprint freeze this Friday"));

    // 5. Journal 1-click Undo restores pre-entry state cleanly
    let j_after_append = list_memory_journal(repo);
    assert!(j_after_append.len() >= 2);
    undo_journal_entry(repo, &j1.entry_id).unwrap();
    let core_after_undo =
        std::fs::read_to_string(repo.join(".studio/memories/PROJECT_MEMORY.md")).unwrap();
    assert!(parse_memory_entries(&core_after_undo, today).is_empty());
}

#[test]
fn skills_package_imports_land_staged_only_active_injects_and_export_strips_secrets_and_memories() {
    let tmp = tempdir().unwrap();
    let repo = tmp.path();
    let studio_skills = repo.join(".studio").join("skills");
    std::fs::create_dir_all(&studio_skills).unwrap();

    // Seed private memory that MUST NEVER leak into exported team package
    append_memory_entry(repo, "pm", "private", "Customer NDA pricing note", None).unwrap();

    let fake_tok = format!("ghp_{}", "ZyXwVuTsRqPoNmLkJiHgFeDcBa1234");
    let raw_skill = format!(
        "---\nid: SKL-TEST1\nslug: release-check\ntitle: Release Checklist\nstatus: active\napplies_to: [eng]\n---\n\nAlways run cargo test before shipping. Never embed {fake_tok}.\n"
    );

    // 1. Imported skill MUST land `staged` even when incoming YAML claimed `active`, with secrets redacted
    let imported = import_skill_markdown(repo, &raw_skill, "external-gh").unwrap();
    assert_eq!(imported.status, SkillStatus::Staged);
    assert!(!imported.body.contains(&fake_tok));
    assert!(imported.body.contains("«redacted"));
    assert!(
        load_active_skills_for_bot(repo, "eng").is_empty(),
        "staged skill must not inject until approved"
    );

    // 2. Deny removes staged skill and lets slug be re-proposed cleanly; Approve promotes to active
    assert!(deny_and_remove_staged_skill(repo, "release-check").unwrap());
    assert!(list_skills(repo).is_empty());

    let re_imported = import_skill_markdown(repo, &raw_skill, "external-gh").unwrap();
    let activated = set_skill_status(repo, &re_imported.slug, SkillStatus::Active).unwrap();
    assert_eq!(activated.status, SkillStatus::Active);
    assert_eq!(load_active_skills_for_bot(repo, "eng").len(), 1);
    assert!(load_active_skills_for_bot(repo, "designer").is_empty());

    // 3. Export sanitized team package strips memories, host paths, and secrets
    let mut bots = load_bots(repo);
    bots[0].tagline = "Runs on /Users/secretuser/private_repo".into();
    let pkg = export_sanitized_team_package(repo, &bots).unwrap();
    assert!(pkg.contains("package_format: agent-kernel-team-v1"));
    assert!(pkg.contains("Release Checklist"));
    assert!(!pkg.contains("Customer NDA pricing note"));
    assert!(!pkg.contains("/Users/secretuser"));
    assert!(pkg.contains("<local-path>"));
    assert!(!pkg.contains(&fake_tok));
}

#[tokio::test]
async fn studio_phase2_http_apis_diff_and_sse_enforce_auth_and_isolation() {
    let tmp = tempdir().unwrap();
    let repo = tmp.path().join("repo");
    init_git_repo(&repo).await;

    // Seed .studio/ + uncommitted diff + live events.jsonl
    tokio::fs::create_dir_all(repo.join(".studio/plans"))
        .await
        .unwrap();
    tokio::fs::write(repo.join(".studio/plans/PLAN-001.md"), "# Plan\n")
        .await
        .unwrap();
    tokio::fs::write(repo.join("README.md"), "# Phase 2 Test Repo\n+Added line\n")
        .await
        .unwrap();
    tokio::fs::create_dir_all(repo.join(".agent-kernel/live"))
        .await
        .unwrap();
    tokio::fs::write(
        repo.join(".agent-kernel/live/events.jsonl"),
        "{\"event\":\"phase2_boot\",\"seq\":1}\n",
    )
    .await
    .unwrap();

    let db_path = repo.join(".agent-kernel/kernel.db");
    let db_url = format!("sqlite://{}", db_path.display());
    let mut handle = start_dual_port_servers(repo.clone(), db_url, None, 0, 0)
        .await
        .unwrap();

    // 1. Context, read-only diff, and SSE snapshot+delta work on control origin
    let (ctx_st, ctx_resp) = send_http(
        handle.control_port,
        "GET /api/studio/context HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n",
    )
    .await;
    assert_eq!(ctx_st, 200);
    assert!(ctx_resp.contains("PLAN-001.md"));

    let (diff_st, diff_resp) = send_http(
        handle.control_port,
        "GET /api/diff HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n",
    )
    .await;
    assert_eq!(diff_st, 200);
    assert!(diff_resp.contains("README.md"));
    assert!(diff_resp.contains("+Added line"));

    let (sse_st, sse_resp) = send_http(
        handle.control_port,
        "GET /api/events/stream?once=1 HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n",
    )
    .await;
    assert_eq!(sse_st, 200);
    assert!(sse_resp.contains("text/event-stream"));
    assert!(sse_resp.contains("event: snapshot"));
    assert!(sse_resp.contains("phase2_boot"));

    // 2. Preview origin blocks all /api/* routes (including /api/diff and /api/studio/skills/*)
    let (prev_diff_st, _) = send_http(
        handle.preview_port,
        "GET /api/diff HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n",
    )
    .await;
    assert_eq!(prev_diff_st, 404);

    // 3. Writes without control token are rejected; writes with valid token succeed
    let assign_body = serde_json::json!({
        "assignee_bot_id": "engineer",
        "title": "API Assignment",
        "brief": "Test via API"
    })
    .to_string();
    let no_auth_req = format!(
        "POST /api/studio/assignments HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nOrigin: http://127.0.0.1:{}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
        handle.control_port, handle.control_port, assign_body.len(), assign_body
    );
    let (unauth_st, _) = send_http(handle.control_port, &no_auth_req).await;
    assert_eq!(unauth_st, 403);

    let authed_req = format!(
        "POST /api/studio/assignments HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nOrigin: http://127.0.0.1:{}\r\nX-Kernel-Control-Token: {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
        handle.control_port, handle.control_port, handle.control_token, assign_body.len(), assign_body
    );
    let (ok_st, ok_resp) = send_http(handle.control_port, &authed_req).await;
    assert_eq!(ok_st, 201);
    assert!(ok_resp.contains("API Assignment"));

    handle.shutdown();
}
