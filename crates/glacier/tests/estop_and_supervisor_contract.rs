use rusqlite::Connection;
use std::collections::BTreeMap;
use std::fs;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use studio_glacier::estop_controller::{DirectEStopController, EStopDenied, RESET_CODE_TTL};
use studio_glacier::process_supervisor::{
    is_process_group_dead_esrch, run_supervised, ProcessGroupHandle, SupervisedRunSpec,
    SupervisedStatus, TERMINAL_DONE_MARKER,
};

fn base_sh_spec(script: &str) -> SupervisedRunSpec {
    SupervisedRunSpec {
        program: "/bin/sh".to_string(),
        args: vec!["-c".to_string(), script.to_string()],
        cwd: None,
        env: BTreeMap::new(),
        require_terminal_marker: true,
        overall_timeout_ms: 4_000,
        post_eof_timeout_ms: 150,
        kill_grace_ms: 50,
    }
}

#[test]
fn contract_estop_controller_positive_allows_valid_epoch_triggers_hooks_and_human_resets() {
    let estop = DirectEStopController::new(1);
    let releases = Arc::new(AtomicUsize::new(0));
    let releases_clone = Arc::clone(&releases);
    estop.register_release_hook(move || {
        releases_clone.fetch_add(1, Ordering::SeqCst);
    });

    assert_eq!(estop.assert_dispatch_allowed(1), Ok(()));
    let receipt = estop.trigger_estop("operator_test");
    assert_eq!(receipt.epoch, 2);
    assert_eq!(receipt.hooks_invoked, 1);
    assert_eq!(releases.load(Ordering::SeqCst), 1);
    assert!(estop.is_engaged());

    let next_epoch = {
        let code = estop.issue_reset_code().unwrap();
        estop.human_reset(&code).unwrap()
    };
    assert_eq!(next_epoch, 3);
    assert!(!estop.is_engaged());
    assert_eq!(estop.assert_dispatch_allowed(3), Ok(()));
}

#[test]
fn contract_estop_controller_negative_reset_needs_a_fresh_single_use_code_for_this_stop() {
    let estop = DirectEStopController::new(1);
    assert_eq!(estop.issue_reset_code(), Err(EStopDenied::NotEngaged));
    let first = estop.trigger_estop("first").epoch;
    for guess in ["", "short", "HUMAN_CONFIRMED_RESET"] {
        assert_eq!(
            estop.human_reset(guess),
            Err(EStopDenied::HumanConfirmationRequired)
        );
    }

    let old = estop.issue_reset_code().unwrap();
    let second = estop.trigger_estop("second").epoch;
    assert_eq!(
        estop.human_reset(&old),
        Err(EStopDenied::StaleEpoch {
            expected: second,
            got: first
        })
    );
    assert!(estop.is_engaged());

    let late = estop.issue_reset_code().unwrap();
    assert_eq!(
        estop.human_reset_at(
            &late,
            Instant::now() + RESET_CODE_TTL + Duration::from_secs(1)
        ),
        Err(EStopDenied::ResetCodeExpired)
    );
    assert_eq!(
        estop.human_reset(&late),
        Err(EStopDenied::HumanConfirmationRequired)
    );

    let window = estop.issue_reset_code().unwrap();
    let capsule = estop.issue_reset_code().unwrap();
    assert_ne!(window, capsule);
    let released = estop.human_reset(&window).unwrap();
    for spent in [&window, &capsule] {
        assert_eq!(
            estop.human_reset(spent),
            Err(EStopDenied::HumanConfirmationRequired)
        );
    }
    assert_eq!(estop.assert_dispatch_allowed(released), Ok(()));
    assert_eq!(
        estop.assert_dispatch_allowed(1),
        Err(EStopDenied::StaleEpoch {
            expected: released,
            got: 1
        })
    );
}

#[test]
fn contract_estop_controller_negative_reset_never_overwrites_a_stop_that_races_it() {
    const STOPS: usize = 300_000;
    let estop = Arc::new(DirectEStopController::new(1));
    let stopping = Arc::new(AtomicBool::new(true));
    let stopper = {
        let (estop, stopping) = (Arc::clone(&estop), Arc::clone(&stopping));
        thread::spawn(move || {
            let epochs: Vec<u64> = (0..STOPS)
                .map(|_| estop.trigger_estop("race").epoch)
                .collect();
            stopping.store(false, Ordering::SeqCst);
            epochs
        })
    };
    let mut released = Vec::new();
    while stopping.load(Ordering::SeqCst) {
        if let Ok(epoch) = estop.release_epoch(estop.current_epoch()) {
            released.push(epoch);
        }
    }
    let mut seen = stopper.join().unwrap();
    let steps = seen.len() + released.len();
    assert!(released.len() > 100, "only {} resets ran", released.len());
    seen.extend(released);
    seen.sort_unstable();
    seen.dedup();
    assert_eq!(
        seen.len(),
        steps,
        "a stop and a reset must never share an epoch"
    );
    assert_eq!(estop.current_epoch(), 1 + steps as u64);
}

#[test]
fn contract_estop_controller_negative_succeeds_under_20ms_while_sqlite_exclusive_lock_held() {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let db_path = std::env::temp_dir().join(format!("studio-next-a01-lock-{nanos}.db"));
    {
        let conn = Connection::open(&db_path).unwrap();
        conn.pragma_update(None, "journal_mode", "WAL").unwrap();
        conn.execute("CREATE TABLE lock_test (id INTEGER PRIMARY KEY)", [])
            .unwrap();
    }

    let (locked_tx, locked_rx) = mpsc::channel::<()>();
    let db_path_clone = db_path.clone();
    let locker = thread::spawn(move || {
        let conn = Connection::open(&db_path_clone).unwrap();
        conn.execute_batch("BEGIN EXCLUSIVE; INSERT INTO lock_test (id) VALUES (1);")
            .unwrap();
        let _ = locked_tx.send(());
        thread::sleep(Duration::from_millis(350));
        let _ = conn.execute_batch("COMMIT;");
    });

    locked_rx.recv_timeout(Duration::from_secs(2)).unwrap();

    let estop = DirectEStopController::new(1);
    let released = Arc::new(AtomicBool::new(false));
    let released_clone = Arc::clone(&released);
    estop.register_release_hook(move || {
        released_clone.store(true, Ordering::SeqCst);
    });

    let receipt = estop.trigger_estop("a01_under_sqlite_write_lock");
    assert!(
        receipt.latency_us < 20_000,
        "A01 violated: estop took {}us under SQLite write lock",
        receipt.latency_us
    );
    assert!(released.load(Ordering::SeqCst));
    assert_eq!(
        estop.assert_dispatch_allowed(receipt.epoch),
        Err(EStopDenied::EstopEngaged {
            current_epoch: receipt.epoch
        })
    );
    assert_eq!(
        estop.human_reset(""),
        Err(EStopDenied::HumanConfirmationRequired)
    );

    locker.join().unwrap();
    let _ = fs::remove_file(&db_path);
    let _ = fs::remove_file(format!("{}-wal", db_path.display()));
    let _ = fs::remove_file(format!("{}-shm", db_path.display()));
}

#[test]
fn contract_process_supervisor_positive_single_terminal_done_and_zero_exit_allows_downstream() {
    let spec = base_sh_spec(&format!("echo hello; echo {TERMINAL_DONE_MARKER}; exit 0"));
    let out = run_supervised(&spec, None, None);
    assert_eq!(out.status, SupervisedStatus::Completed);
    assert_eq!(out.exit_code, Some(0));
    assert_eq!(out.terminal_done_count, 1);
    assert!(out.allow_downstream());
}

#[test]
fn contract_process_supervisor_negative_blocks_done_exit17_duplicate_missing_hang_and_cancel_leak()
{
    let done_exit_17 = base_sh_spec(&format!("echo {TERMINAL_DONE_MARKER}; exit 17"));
    let out_17 = run_supervised(&done_exit_17, None, None);
    assert_eq!(out_17.status, SupervisedStatus::FailedNonZeroExit);
    assert_eq!(out_17.exit_code, Some(17));
    assert!(!out_17.allow_downstream());

    let dup_done = base_sh_spec(&format!(
        "echo {TERMINAL_DONE_MARKER}; echo {TERMINAL_DONE_MARKER}; exit 0"
    ));
    let out_dup = run_supervised(&dup_done, None, None);
    assert_eq!(out_dup.status, SupervisedStatus::FailedDuplicateTerminal);
    assert!(!out_dup.allow_downstream());

    let missing_done = base_sh_spec("echo only_body; exit 0");
    let out_missing = run_supervised(&missing_done, None, None);
    assert_eq!(out_missing.status, SupervisedStatus::FailedMissingTerminal);
    assert!(!out_missing.allow_downstream());

    let hang_after_eof = base_sh_spec(&format!("echo {TERMINAL_DONE_MARKER}; exec 1>&-; sleep 10"));
    let out_hang = run_supervised(&hang_after_eof, None, None);
    assert_eq!(out_hang.status, SupervisedStatus::FailedHungAfterEof);
    assert!(!out_hang.allow_downstream());

    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let leak_marker = std::env::temp_dir().join(format!("studio-next-cancel-leak-{nanos}.txt"));
    let _ = fs::remove_file(&leak_marker);
    let cancel_flag = Arc::new(AtomicBool::new(false));
    let cancel_trigger = Arc::clone(&cancel_flag);
    let cancel_thread = thread::spawn(move || {
        thread::sleep(Duration::from_millis(60));
        cancel_trigger.store(true, Ordering::SeqCst);
    });

    let delayed_write_script = format!(
        "(sleep 0.35; echo leaked > '{}') & wait",
        leak_marker.display()
    );
    let out_cancel = run_supervised(
        &base_sh_spec(&delayed_write_script),
        Some(cancel_flag),
        None,
    );
    cancel_thread.join().unwrap();
    assert_eq!(out_cancel.status, SupervisedStatus::Cancelled);
    assert!(!out_cancel.allow_downstream());

    thread::sleep(Duration::from_millis(450));
    assert!(
        !leak_marker.exists(),
        "CORE-01 violated: cancelled grandchild wrote delayed marker file"
    );

    let estop = Arc::new(DirectEStopController::new(1));
    let mut cmd = std::process::Command::new("/bin/sh");
    cmd.args(["-c", "(sleep 5) & sleep 5"]);
    let mut handle = ProcessGroupHandle::spawn_command(cmd, Some(Arc::clone(&estop))).unwrap();
    let pgid = handle.pgid();
    assert_eq!(estop.registered_pgid_count(), 1);
    let receipt = estop.trigger_estop("kill_handle_pgid");
    assert_eq!(receipt.pgids_signaled, 1);
    assert!(receipt.latency_us < 20_000);
    assert!(handle.terminate_and_reap(150));
    assert!(handle.is_reaped());
    assert!(handle.terminate_and_reap(150));
    assert!(is_process_group_dead_esrch(pgid));
    assert_eq!(estop.registered_pgid_count(), 0);
}
