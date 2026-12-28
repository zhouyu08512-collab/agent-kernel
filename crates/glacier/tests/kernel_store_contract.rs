use rusqlite::Connection;
use std::collections::BTreeMap;
use std::fs;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::time::{SystemTime, UNIX_EPOCH};
use studio_glacier::kernel_store::{
    KernelStore, KernelStoreError, OutboxLane, PersistedStudioEvent,
};
use studio_seams::{
    ActionId, ActionIntent, ActionState, CapabilityGrant, IntentTransitionError, LeaseEpoch,
    TargetIdentity, TaskId,
};

fn unique_db_path(tag: &str) -> std::path::PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    std::env::temp_dir().join(format!("studio-next-{tag}-{nanos}.db"))
}

fn make_intent(
    id: &str,
    task: &str,
    epoch: u64,
    expires_at_ms: u64,
    digest_char: &str,
) -> ActionIntent {
    ActionIntent {
        action_id: ActionId::try_new(id).unwrap(),
        task_id: TaskId::try_new(task).unwrap(),
        intent_revision: 1,
        lease_epoch: LeaseEpoch(epoch),
        target: TargetIdentity {
            pid: 5150,
            process_start_time_us: 1_700_000_000,
            window_id: 77,
            bundle_id: "com.apple.calculator".to_string(),
        },
        permission: CapabilityGrant::DriveRealInput,
        expires_at_ms,
        payload_sha256: digest_char.repeat(64),
    }
}

#[test]
fn contract_kernel_store_positive_sqlite_wal_intent_budget_and_egress_chain_persist_across_reopen()
{
    let db_path = unique_db_path("ks-pos");
    let root = TaskId::try_new("root-1").unwrap();
    let child = TaskId::try_new("child-1").unwrap();
    let intent = make_intent("act-wal-1", "child-1", 1, 50_000, "a");
    let id = intent.action_id.clone();

    {
        let mut store =
            KernelStore::open(&db_path, LeaseEpoch(1), vec!["api.openai.com".to_string()]).unwrap();
        assert_eq!(store.journal_mode().unwrap().to_ascii_lowercase(), "wal");
        #[cfg(unix)]
        {
            let mode = fs::metadata(&db_path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
        store
            .enqueue_outbox("ob-t", OutboxLane::Telemetry, "tel.tick", "{}", 1_000)
            .unwrap();
        store
            .enqueue_outbox("ob-a", OutboxLane::Audit, "audit.log", "{}", 1_001)
            .unwrap();
        let ctrl_ob = store
            .enqueue_outbox("ob-c", OutboxLane::Control, "ctrl.stop", "{}", 1_002)
            .unwrap();
        let pending = store.list_pending_outbox(10).unwrap();
        assert_eq!(pending[0].lane, OutboxLane::Control);
        assert_eq!(pending[0].action_id, "ob-c");
        assert!(store.ack_outbox(ctrl_ob.outbox_id).unwrap());
        let after_ack = store.list_pending_outbox(10).unwrap();
        assert_eq!(after_ack[0].lane, OutboxLane::Audit);
        store.set_root_budget(&root, 100).unwrap();
        let snap = store.record_child_cost(&root, &child, 30, 1_000).unwrap();
        assert_eq!(snap.spent_units, 30);

        let ev1 = store.propose_intent(intent, &root, 1_100).unwrap();
        let ev2 = store.authorize_intent(&id, 1_200).unwrap();
        let ev3 = store.prepare_intent(&id, 1_300).unwrap();
        let ev4 = store.begin_dispatching(&id, 1_400, 20, false).unwrap();
        let ev5 = store.mark_dispatched(&id, 1_500).unwrap();
        let ev6 = store.mark_verified(&id, 1_600).unwrap();
        assert!(
            ev1.seq < ev2.seq
                && ev2.seq < ev3.seq
                && ev3.seq < ev4.seq
                && ev4.seq < ev5.seq
                && ev5.seq < ev6.seq
        );

        let env_vars = BTreeMap::new();
        store
            .record_egress_before_send("model", "api.openai.com", "hello world 1", &env_vars, 1_700)
            .unwrap();
        store
            .record_egress_before_send("model", "api.openai.com", "hello world 2", &env_vars, 1_800)
            .unwrap();
        store
            .append_studio_event(&PersistedStudioEvent {
                seq: 1,
                lane: OutboxLane::Audit,
                event_type: "run_started".to_string(),
                payload_json: "{\"ok\":true}".to_string(),
                ts_ms: 1_810,
            })
            .unwrap();
        store
            .append_studio_event(&PersistedStudioEvent {
                seq: 2,
                lane: OutboxLane::Control,
                event_type: "control_stop".to_string(),
                payload_json: "{\"reason\":\"test\"}".to_string(),
                ts_ms: 1_820,
            })
            .unwrap();
    }

    let reopened =
        KernelStore::open(&db_path, LeaseEpoch(1), vec!["api.openai.com".to_string()]).unwrap();
    let stored = reopened.get_intent(&id).unwrap().unwrap();
    assert_eq!(stored.state, ActionState::Verified);
    assert_eq!(reopened.events_since(0, 50).unwrap().len(), 6);
    assert_eq!(reopened.events_since(4, 50).unwrap().len(), 2);
    assert_eq!(reopened.verify_egress_chain().unwrap(), 2);
    assert_eq!(reopened.list_egress_receipts(10).unwrap().len(), 2);
    assert_eq!(reopened.latest_studio_event_seq().unwrap(), 2);
    assert_eq!(reopened.studio_events_since(1, 10).unwrap().len(), 1);
    assert_eq!(
        reopened.studio_events_since(1, 10).unwrap()[0].lane,
        OutboxLane::Control
    );
    assert_eq!(reopened.list_all_intents().unwrap().len(), 1);
    assert!(reopened.list_unresolved_or_unknown().unwrap().is_empty());

    let mut reopened_mut = reopened;
    assert!(matches!(
        reopened_mut.mark_failed(&id, "cannot_fail_verified", 2_000),
        Err(KernelStoreError::Transition(
            IntentTransitionError::InvalidTransition {
                from: ActionState::Verified,
                to: ActionState::Failed
            }
        ))
    ));

    let _ = fs::remove_file(&db_path);
    let _ = fs::remove_file(format!("{}-wal", db_path.display()));
    let _ = fs::remove_file(format!("{}-shm", db_path.display()));
}

#[test]
fn contract_kernel_store_negative_crash_recovery_budget_exhaustion_zombie_and_egress_tamper() {
    let db_path = unique_db_path("ks-neg");
    let root = TaskId::try_new("root-budget").unwrap();
    let child = TaskId::try_new("child-budget").unwrap();
    let crash_intent = make_intent("act-crash-disk", "child-budget", 1, 50_000, "b");
    let crash_id = crash_intent.action_id.clone();

    {
        let mut store =
            KernelStore::open(&db_path, LeaseEpoch(1), vec!["api.openai.com".to_string()]).unwrap();
        store.set_root_budget(&root, 50).unwrap();
        store.record_child_cost(&root, &child, 40, 1_000).unwrap();

        store.propose_intent(crash_intent, &root, 1_100).unwrap();
        store.authorize_intent(&crash_id, 1_200).unwrap();
        store.prepare_intent(&crash_id, 1_300).unwrap();
        store.begin_dispatching(&crash_id, 1_400, 5, false).unwrap();

        let env_vars = BTreeMap::new();
        store
            .record_egress_before_send("model", "api.openai.com", "clean 1", &env_vars, 1_500)
            .unwrap();
        store
            .record_egress_before_send("model", "api.openai.com", "clean 2", &env_vars, 1_600)
            .unwrap();
    }

    let mut recovered_store =
        KernelStore::open(&db_path, LeaseEpoch(1), vec!["api.openai.com".to_string()]).unwrap();
    let recovered = recovered_store.recover_after_crash(2_000).unwrap();
    assert_eq!(recovered, vec![crash_id.clone()]);
    assert_eq!(
        recovered_store
            .get_intent(&crash_id)
            .unwrap()
            .unwrap()
            .state,
        ActionState::Unknown
    );
    assert!(matches!(
        recovered_store.begin_dispatching(&crash_id, 2_100, 1, false),
        Err(KernelStoreError::Transition(
            IntentTransitionError::AutoReplayForbidden(ActionState::Unknown)
        ))
    ));
    recovered_store
        .mark_unresolved_for_human(&crash_id, "target_closed", 2_200)
        .unwrap();
    assert_eq!(
        recovered_store
            .get_intent(&crash_id)
            .unwrap()
            .unwrap()
            .state,
        ActionState::Unresolved
    );

    let over_budget = make_intent("act-over-budget", "child-budget", 1, 50_000, "c");
    let ob_id = over_budget.action_id.clone();
    recovered_store
        .propose_intent(over_budget, &root, 2_300)
        .unwrap();
    recovered_store.authorize_intent(&ob_id, 2_400).unwrap();
    recovered_store.prepare_intent(&ob_id, 2_500).unwrap();
    assert!(matches!(
        recovered_store.begin_dispatching(&ob_id, 2_600, 20, false),
        Err(KernelStoreError::BudgetExhausted { .. })
    ));
    assert_eq!(recovered_store.child_cost_total(&root).unwrap(), 40);

    let stale = make_intent("act-zombie-epoch", "child-budget", 1, 50_000, "d");
    let stale_id = stale.action_id.clone();
    recovered_store.propose_intent(stale, &root, 2_700).unwrap();
    recovered_store.authorize_intent(&stale_id, 2_800).unwrap();
    recovered_store.prepare_intent(&stale_id, 2_900).unwrap();
    recovered_store.advance_epoch().unwrap();
    assert!(matches!(
        recovered_store.begin_dispatching(&stale_id, 3_000, 1, false),
        Err(KernelStoreError::Transition(
            IntentTransitionError::StaleLeaseEpoch { .. }
        ))
    ));

    let raw_conn = Connection::open(&db_path).unwrap();
    raw_conn
        .execute(
            "UPDATE egress_receipts SET host = 'tampered.invalid' WHERE seq = 1",
            [],
        )
        .unwrap();
    drop(raw_conn);
    assert!(matches!(
        recovered_store.verify_egress_chain(),
        Err(KernelStoreError::EgressChainTampered { seq: 1 })
    ));

    let _ = fs::remove_file(&db_path);
    let _ = fs::remove_file(format!("{}-wal", db_path.display()));
    let _ = fs::remove_file(format!("{}-shm", db_path.display()));
}

#[test]
fn contract_kernel_store_positive_dev503_persisted_sessions_fork_rollback_and_queue_recovery() {
    use studio_glacier::kernel_store::{NewQueueItem, NewStoredMessage};

    let db_path = unique_db_path("dev503-pos");
    {
        let mut store = KernelStore::open(&db_path, LeaseEpoch(1), vec!["chatgpt.com".to_string()])
            .expect("open");
        store
            .upsert_workspace("ws-a", "/tmp/ws-a", "ws-a", 1_000)
            .expect("ws a");
        store
            .create_thread("ws-a", "thr-1", "team", "主话题", "partner", 1_001)
            .expect("thr 1");
        store
            .set_active_scope("ws-a", "thr-1")
            .expect("active scope");

        let mk =
            |mid: &str, role: &str, body: &str, claim: Option<&str>, ts: u64| NewStoredMessage {
                message_id: mid.to_string(),
                workspace_id: "ws-a".to_string(),
                thread_id: "thr-1".to_string(),
                role: role.to_string(),
                bot_id: "partner".to_string(),
                bot_name: if role == "user" { "你" } else { "搭档" }.to_string(),
                content: body.to_string(),
                channel: "text".to_string(),
                attachments_json: "[]".to_string(),
                model_requested: "gpt-test".to_string(),
                model_confirmed: None,
                effort_requested: "low".to_string(),
                effort_confirmed: None,
                receipt_confirmation: "confirmed".to_string(),
                route_source: "explicit".to_string(),
                execution_mode: "plan".to_string(),
                read_only_forced: false,
                reply_to_message_id: None,
                question_id: None,
                quoted_question_snapshot: None,
                selected_choice: None,
                bot_source: None,
                handoff_json: None,
                activity_steps_json: "[]".to_string(),
                assist_summary_json: None,
                claim_token: claim.map(str::to_string),
                latency_ms: 0,
                created_at_ms: ts,
                provider: None,
                account_label: None,
            };
        let m1 = store
            .append_message(&mk("m1", "user", "第一问", None, 1_010))
            .expect("m1");
        let m2 = store
            .append_message(&mk("m2", "assistant", "第一答", Some("claim-done"), 1_011))
            .expect("m2");
        store
            .append_message(&mk("m3", "user", "第二问", None, 1_012))
            .expect("m3");

        let forked = store
            .fork_thread_at_message("ws-a", "thr-1", "m2", "thr-fork", "分叉话题", 1_020)
            .expect("fork")
            .expect("forked exists");
        assert_eq!(forked.forked_from_thread_id.as_deref(), Some("thr-1"));
        assert_eq!(forked.forked_from_message_id.as_deref(), Some("m2"));
        assert_eq!(store.list_messages("ws-a", "thr-fork").unwrap().len(), 2);

        let rolled = store
            .rollback_thread_messages_after_seq("ws-a", "thr-1", m2.seq)
            .expect("rollback");
        assert_eq!(rolled, 1);
        assert_eq!(store.list_messages("ws-a", "thr-1").unwrap().len(), 2);
        assert!(m1.seq < m2.seq);

        for (qid, tok) in [
            ("q-done", "claim-done"),
            ("q-orphan", "claim-orphan"),
            ("q-wait", "claim-wait"),
        ] {
            store
                .enqueue_thread_item(&NewQueueItem {
                    queue_id: qid.to_string(),
                    workspace_id: "ws-a".to_string(),
                    thread_id: "thr-1".to_string(),
                    claim_token: tok.to_string(),
                    prompt: format!("prompt-{qid}"),
                    bot_id: "partner".to_string(),
                    channel: "text".to_string(),
                    provider: "auto".to_string(),
                    model_id: String::new(),
                    assist_json: "{}".to_string(),
                    auto_speak: false,
                    created_at_ms: 1_030,
                    attachments_json: "[]".to_string(),
                    target_bot_ids: Vec::new(),
                    account_slot: None,
                    effort: None,
                    follow_bot_binding: false,
                })
                .expect("enqueue");
        }
        store
            .claim_queue_item_by_id("ws-a", "thr-1", "q-done", 1_031)
            .expect("claim done");
        store
            .claim_queue_item_by_id("ws-a", "thr-1", "q-orphan", 1_032)
            .expect("claim orphan");
    }

    let mut reopened = KernelStore::open(&db_path, LeaseEpoch(1), vec!["chatgpt.com".to_string()])
        .expect("reopen");
    assert_eq!(
        reopened.get_active_scope().unwrap(),
        Some(("ws-a".to_string(), "thr-1".to_string()))
    );
    let rec = reopened.recover_persisted_queues(2_000).expect("recover");
    assert_eq!(rec.completed_from_history, vec!["q-done".to_string()]);
    assert_eq!(rec.paused_after_crash, vec!["q-orphan".to_string()]);
    assert_eq!(rec.pending_queued, 1);
    assert_eq!(
        reopened.get_queue_item("q-done").unwrap().unwrap().status,
        "completed"
    );
    assert_eq!(
        reopened.get_queue_item("q-orphan").unwrap().unwrap().status,
        "paused_after_crash"
    );
    assert_eq!(
        reopened.get_queue_item("q-wait").unwrap().unwrap().status,
        "queued"
    );

    let _ = fs::remove_file(&db_path);
    let _ = fs::remove_file(format!("{}-wal", db_path.display()));
    let _ = fs::remove_file(format!("{}-shm", db_path.display()));
}

#[test]
fn contract_kernel_store_negative_dev503_rejects_fk_violation_and_duplicate_claim_token() {
    use studio_glacier::kernel_store::NewQueueItem;

    let db_path = unique_db_path("dev503-neg");
    let mut store =
        KernelStore::open(&db_path, LeaseEpoch(1), vec!["chatgpt.com".to_string()]).expect("open");
    assert!(store
        .create_thread("ws-missing", "thr-x", "team", "bad", "partner", 1)
        .is_err());

    store
        .upsert_workspace("ws-ok", "/tmp/ws-ok", "ws-ok", 10)
        .expect("ws ok");
    store
        .create_thread("ws-ok", "thr-ok", "team", "ok", "partner", 11)
        .expect("thr ok");
    assert!(store
        .append_message(&studio_glacier::kernel_store::NewStoredMessage {
            message_id: "m-fk".to_string(),
            workspace_id: "ws-ok".to_string(),
            thread_id: "thr-missing".to_string(),
            role: "user".to_string(),
            bot_id: "partner".to_string(),
            bot_name: "你".to_string(),
            content: "x".to_string(),
            channel: "text".to_string(),
            attachments_json: "[]".to_string(),
            model_requested: "m".to_string(),
            model_confirmed: None,
            effort_requested: "low".to_string(),
            effort_confirmed: None,
            receipt_confirmation: "confirmed".to_string(),
            route_source: "explicit".to_string(),
            execution_mode: "plan".to_string(),
            read_only_forced: false,
            reply_to_message_id: None,
            question_id: None,
            quoted_question_snapshot: None,
            selected_choice: None,
            bot_source: None,
            handoff_json: None,
            activity_steps_json: "[]".to_string(),
            assist_summary_json: None,
            claim_token: None,
            latency_ms: 0,
            created_at_ms: 12,
            provider: None,
            account_label: None,
        })
        .is_err());

    let mk_q = |qid: &str, tok: &str| NewQueueItem {
        queue_id: qid.to_string(),
        workspace_id: "ws-ok".to_string(),
        thread_id: "thr-ok".to_string(),
        claim_token: tok.to_string(),
        prompt: "p".to_string(),
        bot_id: "partner".to_string(),
        channel: "text".to_string(),
        provider: "auto".to_string(),
        model_id: String::new(),
        assist_json: "{}".to_string(),
        auto_speak: false,
        created_at_ms: 13,
        attachments_json: "[]".to_string(),
        target_bot_ids: Vec::new(),
        account_slot: None,
        effort: None,
        follow_bot_binding: false,
    };
    store.enqueue_thread_item(&mk_q("q1", "dup-tok")).unwrap();
    assert!(store.enqueue_thread_item(&mk_q("q2", "dup-tok")).is_err());

    let _ = fs::remove_file(&db_path);
    let _ = fs::remove_file(format!("{}-wal", db_path.display()));
    let _ = fs::remove_file(format!("{}-shm", db_path.display()));
}

#[test]
fn contract_kernel_store_positive_dev701_permission_mode_approvals_and_governed_skills() {
    use studio_glacier::kernel_store::{
        StoredApprovalTicket, StoredGovernedMethodPack, StoredGovernedSkill,
    };

    let db_path = unique_db_path("dev701-pos");
    let mut store =
        KernelStore::open(&db_path, LeaseEpoch(1), vec!["chatgpt.com".to_string()]).expect("open");
    store
        .upsert_workspace("ws-g", "/tmp/ws-g", "ws-g", 10)
        .unwrap();
    let t = store
        .create_thread("ws-g", "thr-g", "team", "gov", "partner", 11)
        .unwrap();
    assert_eq!(t.permission_mode, "auto");
    let t_plan = store
        .update_thread_permission_mode("ws-g", "thr-g", "plan", 12)
        .unwrap()
        .unwrap();
    assert_eq!(t_plan.permission_mode, "plan");

    let ticket = StoredApprovalTicket {
        approval_id: "apr-cas-1".to_string(),
        workspace_id: "ws-g".to_string(),
        thread_id: "thr-g".to_string(),
        bot_id: "engineer".to_string(),
        tool_name: "workspace_write".to_string(),
        summary: "write x.txt".to_string(),
        payload_json: "{}".to_string(),
        payload_sha256: "a".repeat(64),
        status: "pending".to_string(),
        created_at_ms: 20,
        expires_at_ms: 120_020,
        decided_at_ms: None,
        decision_reason: None,
    };
    store.insert_approval_ticket(&ticket).unwrap();
    assert!(store
        .update_approval_ticket_status("apr-cas-1", "pending", "approved_once", 25, Some("ok"))
        .unwrap());
    assert!(!store
        .update_approval_ticket_status("apr-cas-1", "pending", "approved_once", 26, Some("dup"))
        .unwrap());
    assert!(store
        .update_approval_ticket_status("apr-cas-1", "approved_once", "consumed", 30, None)
        .unwrap());
    assert!(!store
        .update_approval_ticket_status("apr-cas-1", "approved_once", "consumed", 31, None)
        .unwrap());
    assert_eq!(
        store
            .get_approval_ticket("apr-cas-1")
            .unwrap()
            .unwrap()
            .status,
        "consumed"
    );

    let sk = StoredGovernedSkill {
        workspace_id: "ws-g".to_string(),
        skill_id: "coordinator-handoff".to_string(),
        title: "Handoff".to_string(),
        applies_to_json: r#"["partner","engineer"]"#.to_string(),
        requires_tools_json: r#"["read_file"]"#.to_string(),
        body: "handoff guidance".to_string(),
        body_sha256: "b".repeat(64),
        referenced_in_index: true,
        status: "staged".to_string(),
        source_path: Some(".studio/skills/coordinator-handoff.md".to_string()),
        approved_body_sha256: None,
        created_at_ms: 40,
        updated_at_ms: 40,
    };
    store.upsert_governed_skill(&sk).unwrap();
    assert_eq!(store.list_governed_skills("ws-g").unwrap().len(), 1);

    let mp = StoredGovernedMethodPack {
        workspace_id: "ws-g".to_string(),
        pack_id: "pack-1".to_string(),
        pack_json: "{}".to_string(),
        body_sha256: "c".repeat(64),
        is_builtin: false,
        status: "staged".to_string(),
        approved_body_sha256: None,
        created_at_ms: 41,
        updated_at_ms: 41,
    };
    store.upsert_governed_method_pack(&mp).unwrap();
    assert_eq!(store.list_governed_method_packs("ws-g").unwrap().len(), 1);

    let _ = fs::remove_file(&db_path);
    let _ = fs::remove_file(format!("{}-wal", db_path.display()));
    let _ = fs::remove_file(format!("{}-shm", db_path.display()));
}

// RATIONALE: A02 at the library level with a real SIGKILL. A child copy of this test binary opens the store, reaches Dispatching, reports ready and then sits with the connection open; the parent kills it with SIGKILL, so no destructor, flush or close ever runs, and reopening must still find the action and refuse to replay it.
const CRASH_CHILD_ENV: &str = "STUDIO_KS_SIGKILL_CHILD_DB";

#[test]
fn contract_kernel_store_positive_sigkill_child_mid_dispatch_recovers_unknown_without_replay() {
    if let Ok(path) = std::env::var(CRASH_CHILD_ENV) {
        let mut store =
            KernelStore::open(std::path::Path::new(&path), LeaseEpoch(1), vec![]).unwrap();
        let root = TaskId::try_new("root-kill").unwrap();
        let intent = make_intent("act-kill", "child-kill", 1, 50_000, "d");
        let id = intent.action_id.clone();
        store.propose_intent(intent, &root, 1_100).unwrap();
        store.authorize_intent(&id, 1_200).unwrap();
        store.prepare_intent(&id, 1_300).unwrap();
        store.begin_dispatching(&id, 1_400, 5, false).unwrap();
        fs::write(format!("{path}.ready"), "").unwrap();
        loop {
            std::thread::park();
        }
    }
    let db_path = unique_db_path("ks-sigkill");
    let ready = format!("{}.ready", db_path.display());
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "contract_kernel_store_positive_sigkill_child_mid_dispatch_recovers_unknown_without_replay",
            "--nocapture",
        ])
        .env(CRASH_CHILD_ENV, &db_path)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let began = std::time::Instant::now();
    while !std::path::Path::new(&ready).exists() {
        assert!(child.try_wait().unwrap().is_none(), "child died early");
        assert!(
            began.elapsed().as_secs() < 30,
            "child never reached Dispatching"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let killed = std::process::Command::new("/bin/kill")
        .args(["-9", &child.id().to_string()])
        .status()
        .unwrap();
    assert!(killed.success());
    let status = child.wait().unwrap();
    use std::os::unix::process::ExitStatusExt;
    assert_eq!(status.signal(), Some(9), "really killed, not exited");

    let id = ActionId::try_new("act-kill").unwrap();
    let mut store = KernelStore::open(&db_path, LeaseEpoch(1), vec![]).unwrap();
    assert_eq!(
        store.get_intent(&id).unwrap().unwrap().state,
        ActionState::Dispatching,
        "the Dispatching row survived the kill"
    );
    assert_eq!(store.recover_after_crash(2_000).unwrap(), vec![id.clone()]);
    assert_eq!(
        store.get_intent(&id).unwrap().unwrap().state,
        ActionState::Unknown
    );
    assert!(matches!(
        store.begin_dispatching(&id, 2_100, 1, false),
        Err(KernelStoreError::Transition(
            IntentTransitionError::AutoReplayForbidden(ActionState::Unknown)
        ))
    ));
    drop(store);
    for suffix in ["", "-wal", "-shm", ".ready"] {
        let _ = fs::remove_file(format!("{}{suffix}", db_path.display()));
    }
}

#[test]
fn contract_kernel_store_positive_a_queue_from_an_older_version_opens_and_keeps_its_messages() {
    use studio_glacier::kernel_store::NewQueueItem;
    let db_path = unique_db_path("old-queue");
    let open = || KernelStore::open(&db_path, LeaseEpoch(1), vec![]).unwrap();
    let item = |id: &str| NewQueueItem {
        queue_id: id.to_string(),
        workspace_id: "ws-q".to_string(),
        thread_id: "thr-q".to_string(),
        claim_token: format!("claim-{id}"),
        prompt: format!("prompt {id}"),
        bot_id: "partner".to_string(),
        channel: "text".to_string(),
        provider: "auto".to_string(),
        model_id: String::new(),
        assist_json: "{}".to_string(),
        auto_speak: false,
        created_at_ms: 5,
        attachments_json: "[]".to_string(),
        target_bot_ids: vec!["critic".to_string(), "engineer".to_string()],
        account_slot: Some("work".to_string()),
        effort: Some("high".to_string()),
        follow_bot_binding: true,
    };
    let mut store = open();
    store
        .upsert_workspace("ws-q", "/tmp/ws-q", "ws-q", 1)
        .unwrap();
    store
        .create_thread("ws-q", "thr-q", "team", "t", "partner", 2)
        .unwrap();
    store.enqueue_thread_item(&item("q-old")).unwrap();
    drop(store);
    let raw = rusqlite::Connection::open(&db_path).unwrap();
    for column in [
        "target_bot_ids_json",
        "account_slot",
        "effort",
        "follow_bot_binding",
    ] {
        raw.execute(
            &format!("ALTER TABLE thread_queues DROP COLUMN {column}"),
            [],
        )
        .unwrap();
    }
    drop(raw);

    let mut store = open();
    store.enqueue_thread_item(&item("q-new")).unwrap();
    drop(store);
    let list = open().list_thread_queue("ws-q", "thr-q").unwrap();
    let by_id = |id: &str| list.iter().find(|q| q.queue_id == id).unwrap();
    assert_eq!(by_id("q-old").prompt, "prompt q-old");
    assert!(by_id("q-old").target_bot_ids.is_empty());
    assert_eq!(by_id("q-old").account_slot, None);
    assert!(
        !by_id("q-old").follow_bot_binding,
        "a message queued by an older version keeps the model it was queued with"
    );
    assert!(by_id("q-new").follow_bot_binding);
    assert_eq!(by_id("q-new").target_bot_ids, ["critic", "engineer"]);
    assert_eq!(by_id("q-new").account_slot.as_deref(), Some("work"));
    assert_eq!(by_id("q-new").effort.as_deref(), Some("high"));

    // J6: Q&A citation columns survive reload & fork; J5: HyperDive settings persist cleanly.
    let mut store = open();
    store
        .upsert_workspace("ws-qa", "/tmp/ws-qa", "ws-qa", 200)
        .unwrap();
    store
        .create_thread("ws-qa", "thr-qa", "team", "QA", "partner", 201)
        .unwrap();
    store
        .append_message(&studio_glacier::kernel_store::NewStoredMessage {
            message_id: "m-ask".to_string(),
            workspace_id: "ws-qa".to_string(),
            thread_id: "thr-qa".to_string(),
            role: "assistant".to_string(),
            bot_id: "partner".to_string(),
            bot_name: "搭档".to_string(),
            content: "你希望我怎么处理备用算力？".to_string(),
            channel: "text".to_string(),
            attachments_json: "[]".to_string(),
            model_requested: "m".to_string(),
            model_confirmed: Some("m".to_string()),
            effort_requested: "low".to_string(),
            effort_confirmed: None,
            receipt_confirmation: "confirmed".to_string(),
            route_source: "default".to_string(),
            execution_mode: "plan".to_string(),
            read_only_forced: false,
            reply_to_message_id: None,
            question_id: None,
            quoted_question_snapshot: None,
            selected_choice: None,
            bot_source: None,
            handoff_json: None,
            activity_steps_json: "[]".to_string(),
            assist_summary_json: None,
            claim_token: None,
            latency_ms: 10,
            created_at_ms: 202,
            provider: None,
            account_label: None,
        })
        .unwrap();
    store
        .append_message(&studio_glacier::kernel_store::NewStoredMessage {
            message_id: "m-ans".to_string(),
            workspace_id: "ws-qa".to_string(),
            thread_id: "thr-qa".to_string(),
            role: "user".to_string(),
            bot_id: "partner".to_string(),
            bot_name: "你".to_string(),
            content: "使用已有的GPU吧，然后新开一个Colab会话".to_string(),
            channel: "text".to_string(),
            attachments_json: "[]".to_string(),
            model_requested: "m".to_string(),
            model_confirmed: None,
            effort_requested: "low".to_string(),
            effort_confirmed: None,
            receipt_confirmation: "user_input".to_string(),
            route_source: "default".to_string(),
            execution_mode: "plan".to_string(),
            read_only_forced: false,
            reply_to_message_id: Some("m-ask".to_string()),
            question_id: Some("q-gpu-1".to_string()),
            quoted_question_snapshot: Some("你希望我怎么处理备用算力？".to_string()),
            selected_choice: Some("使用已有的GPU吧".to_string()),
            bot_source: None,
            handoff_json: None,
            activity_steps_json: "[]".to_string(),
            assist_summary_json: None,
            claim_token: None,
            latency_ms: 0,
            created_at_ms: 203,
            provider: None,
            account_label: None,
        })
        .unwrap();
    store
        .fork_thread_at_message("ws-qa", "thr-qa", "m-ans", "thr-qa-fork", "QA Fork", 204)
        .unwrap();
    store
        .set_hyperdive_settings_json("{\"model_speed\":\"fast\"}")
        .unwrap();
    drop(store);

    let reloaded = open();
    let forked = reloaded.list_messages("ws-qa", "thr-qa-fork").unwrap();
    assert_eq!(forked.len(), 2);
    assert_eq!(forked[1].question_id.as_deref(), Some("q-gpu-1"));
    assert_eq!(
        forked[1].quoted_question_snapshot.as_deref(),
        Some("你希望我怎么处理备用算力？")
    );
    assert_eq!(
        forked[1].selected_choice.as_deref(),
        Some("使用已有的GPU吧")
    );
    assert_eq!(
        reloaded.get_hyperdive_settings_json().unwrap().as_deref(),
        Some("{\"model_speed\":\"fast\"}")
    );

    for suffix in ["", "-wal", "-shm"] {
        let _ = fs::remove_file(format!("{}{suffix}", db_path.display()));
    }
}
