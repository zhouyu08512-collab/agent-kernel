use std::path::PathBuf;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use studio_glacier::estop_controller::DirectEStopController;
use studio_glacier::process_supervisor::is_process_group_dead_esrch;
use studio_workbench::pty_host::{HandoverTicket, PtyEvent, PtyHost, PtyHostError};

#[test]
fn contract_pty_host_positive_spawns_interactive_pty_reads_replay_ring_and_closes_cleanly() {
    let host = PtyHost::new();
    let info = host
        .spawn_session(PathBuf::from("/tmp"))
        .expect("spawn pty session");
    assert!(info.alive);

    host.resize(&info.session_id, 100, 30).expect("resize pty");
    host.write_command(&info.session_id, "echo PTY_HOST_LIVE_OK")
        .expect("write safe command");

    let deadline = Instant::now() + Duration::from_secs(3);
    let mut collected = String::new();
    let mut cursor = 0u64;
    while Instant::now() < deadline {
        let (chunks, latest, _alive) = host
            .read_since(&info.session_id, cursor)
            .expect("read replay ring");
        for c in chunks {
            collected.push_str(&c.text);
        }
        cursor = latest;
        if collected.contains("PTY_HOST_LIVE_OK") {
            break;
        }
        thread::sleep(Duration::from_millis(40));
    }
    assert!(
        collected.contains("PTY_HOST_LIVE_OK"),
        "expected marker in PTY output, got: {collected}"
    );

    let (replayed, _, _) = host
        .read_since(&info.session_id, 0)
        .expect("replay from seq 0 for hot-reconnect");
    let full: String = replayed.into_iter().map(|c| c.text).collect();
    assert!(full.contains("PTY_HOST_LIVE_OK"));

    assert!(host.close_session(&info.session_id));
}

#[test]
fn contract_pty_host_negative_blocks_destructive_bash_guard_command_and_invalid_cwd() {
    let host = PtyHost::new();
    let bad_dir = host
        .spawn_session(PathBuf::from("/nonexistent/studio-next-pty-dir"))
        .expect_err("invalid cwd must fail");
    assert!(matches!(bad_dir, PtyHostError::InvalidWorkingDir(_)));

    let info = host
        .spawn_session(PathBuf::from("/tmp"))
        .expect("spawn pty");
    let blocked = host
        .write_command(&info.session_id, "rm -rf /")
        .expect_err("HIGH polarity destructive command must be blocked by tree-sitter bash guard");
    assert!(matches!(
        blocked,
        PtyHostError::CommandBlockedByBashGuard(_)
    ));

    let missing = host
        .read_since("pty-does-not-exist", 0)
        .expect_err("unknown session must fail");
    assert!(matches!(missing, PtyHostError::SessionNotFound(_)));

    host.close_all();

    let estop = Arc::new(DirectEStopController::new(1));
    let estop_host = PtyHost::with_estop(Arc::clone(&estop));
    let sess = estop_host
        .spawn_session(PathBuf::from("/tmp"))
        .expect("spawn estop pty");
    let wait_meta = Instant::now() + Duration::from_secs(2);
    while estop_host
        .session_pgids(&sess.session_id)
        .and_then(|(_, inner)| inner)
        .is_none()
        && Instant::now() < wait_meta
    {
        thread::sleep(Duration::from_millis(15));
    }
    let (outer_pgid, inner_pgid) = estop_host
        .session_pgids(&sess.session_id)
        .expect("session pgids");
    assert!(inner_pgid.is_some());
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let marker = std::env::temp_dir().join(format!("sn-pty-estop-{nanos}.txt"));
    estop_host
        .write_command(
            &sess.session_id,
            &format!("(sleep 0.4; echo leaked > '{}') &", marker.display()),
        )
        .expect("spawn delayed grandchild");
    thread::sleep(Duration::from_millis(80));
    let receipt = estop.trigger_estop("pty_estop_kill");
    assert!(receipt.pgids_signaled >= 2);
    if let Some(in_pgid) = inner_pgid {
        let in_deadline = Instant::now() + Duration::from_millis(500);
        while !is_process_group_dead_esrch(in_pgid) && Instant::now() < in_deadline {
            thread::sleep(Duration::from_millis(10));
        }
        assert!(is_process_group_dead_esrch(in_pgid));
    }
    thread::sleep(Duration::from_millis(450));
    assert!(!marker.exists());
    estop_host.close_all();
    let dead_deadline = Instant::now() + Duration::from_millis(500);
    while !is_process_group_dead_esrch(outer_pgid) && Instant::now() < dead_deadline {
        thread::sleep(Duration::from_millis(10));
    }
    assert!(is_process_group_dead_esrch(outer_pgid));
}

#[test]
fn contract_pty_stream_positive_pushes_ordered_whole_characters_resizes_and_interrupts() {
    let host = PtyHost::new();
    let (tx, rx) = std::sync::mpsc::channel();
    let tx = std::sync::Mutex::new(tx);
    host.set_sink(move |ev| {
        let _ = tx.lock().unwrap().send(ev);
    });
    let info = host.spawn_session(PathBuf::from("/tmp")).expect("spawn");
    let sid = info.session_id.clone();
    let mut seen = String::new();
    let mut last = 0u64;
    let mut wait_for = |needle: &str, secs: u64| {
        let deadline = Instant::now() + Duration::from_secs(secs);
        while !seen.contains(needle) && Instant::now() < deadline {
            if let Ok(PtyEvent::Output { seq, text, .. }) =
                rx.recv_timeout(Duration::from_millis(100))
            {
                assert_eq!(seq, last + 1, "stream sequence must be gapless");
                last = seq;
                seen.push_str(&text);
            }
        }
        assert!(seen.contains(needle), "missing {needle}");
        std::mem::take(&mut seen)
    };

    host.write_command(
        &sid,
        "python3 -c \"print('x' + '中文终端' * 6000); print('WIDE' + '_DONE')\"",
    )
    .expect("wide output");
    let wide = wait_for("WIDE_DONE", 10);
    assert!(
        !wide.contains('\u{fffd}'),
        "split characters must be rejoined"
    );
    assert_eq!(wide.matches('端').count(), 6000 + 1);

    host.resize(&sid, 97, 31).expect("resize");
    host.write_command(&sid, "echo size=$(stty size)")
        .expect("stty");
    wait_for("size=31 97", 5);

    host.write_command(&sid, "sleep 30").expect("sleep");
    thread::sleep(Duration::from_millis(300));
    let started = Instant::now();
    host.interrupt(&sid).expect("interrupt");
    host.write_command(&sid, "echo AFTER_$((40+2))")
        .expect("after");
    wait_for("AFTER_42", 5);
    assert!(started.elapsed() < Duration::from_secs(5));
    assert!(host.close_session(&sid));
}

#[test]
fn contract_pty_handover_negative_rejects_unprepared_replayed_and_stale_controllers() {
    let host = PtyHost::new();
    let sid = host
        .spawn_session(PathBuf::from("/tmp"))
        .expect("spawn")
        .session_id;
    let forged = HandoverTicket {
        session_id: sid.clone(),
        next_epoch: 2,
        latest_seq: 0,
    };
    assert!(matches!(
        host.claim_controller(&forged),
        Err(PtyHostError::HandoverNotPrepared(_))
    ));
    let ticket = host.prepare_handover(&sid).expect("prepare");
    assert_eq!(host.claim_controller(&ticket), Ok(2));
    assert!(matches!(
        host.claim_controller(&ticket),
        Err(PtyHostError::HandoverNotPrepared(_))
    ));
    assert_eq!(host.assert_controller(&sid, 2), Ok(()));
    assert_eq!(
        host.assert_controller(&sid, 1),
        Err(PtyHostError::StaleController { current_epoch: 2 })
    );
    host.close_all();
}

#[test]
fn contract_pty_raw_human_input_and_interactive_zsh_mode_positive_and_negative() {
    let host = PtyHost::new();
    let info = host
        .spawn_interactive_session(PathBuf::from("/tmp"))
        .expect("spawn interactive human session");
    assert!(info.alive);

    // Send raw partial keystrokes WITHOUT forcing '\n' between chunks, then press Enter.
    host.write_raw_human_input(&info.session_id, "echo ")
        .expect("partial 1");
    host.write_raw_human_input(&info.session_id, "RAW_HUMAN_")
        .expect("partial 2");
    host.write_raw_human_input(&info.session_id, "OK_FLAGS=$-")
        .expect("partial 3");
    host.write_raw_human_input(&info.session_id, "\r")
        .expect("enter");

    let deadline = Instant::now() + Duration::from_secs(5);
    let mut collected = String::new();
    let mut cursor = 0u64;
    while Instant::now() < deadline {
        let (chunks, latest, _) = host.read_since(&info.session_id, cursor).unwrap();
        for c in chunks {
            collected.push_str(&c.text);
        }
        cursor = latest;
        if collected.contains("RAW_HUMAN_OK_FLAGS=") {
            break;
        }
        thread::sleep(Duration::from_millis(40));
    }
    assert!(
        collected.contains("RAW_HUMAN_OK_FLAGS="),
        "expected raw human output, got: {collected}"
    );
    // In interactive zsh mode, '-f' (norcs) must NOT be forced on the user.
    if let Some(flags_line) = collected
        .lines()
        .find(|l| l.contains("RAW_HUMAN_OK_FLAGS=") && !l.contains("echo "))
    {
        let flags = flags_line
            .split("RAW_HUMAN_OK_FLAGS=")
            .nth(1)
            .unwrap_or_default()
            .trim();
        assert!(
            flags.contains('i') && !flags.contains('f'),
            "interactive zsh should include 'i' and omit '-f', got flags={flags:?}"
        );
    }

    // Raw human input is not blocked by AI BashGuard (e.g. typing a quoted string or Ctrl+C),
    // while AI `write_command` STILL blocks destructive commands.
    host.write_raw_human_input(&info.session_id, "echo 'rm -rf /'\r")
        .expect("human raw input not blocked");
    assert!(matches!(
        host.write_command(&info.session_id, "rm -rf /"),
        Err(PtyHostError::CommandBlockedByBashGuard(_))
    ));
    assert!(matches!(
        host.write_raw_human_input("pty-missing", "ls\r"),
        Err(PtyHostError::SessionNotFound(_))
    ));

    assert!(host.close_session(&info.session_id));
}
