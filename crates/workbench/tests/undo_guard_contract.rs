// RATIONALE: contract C08 for whole-checkpoint undo: only what sealed model turns wrote goes back; anything touched by someone else is kept and listed.
use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use studio_workbench::git_undo::{
    GitUndoError, KeptFile, WorkspaceCheckpointLedger, SNAPSHOT_MAX_FILE_BYTES,
};

static SEQ: AtomicU64 = AtomicU64::new(0);

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .expect("git");
    assert!(
        out.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn repo(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "undo-guard-{tag}-{}-{}",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("dir");
    git(&dir, &["init", "-q", "-b", "main"]);
    git(&dir, &["config", "user.email", "t@t"]);
    git(&dir, &["config", "user.name", "t"]);
    git(&dir, &["config", "core.quotepath", "false"]);
    fs::write(dir.join("a.rs"), "a0\n").expect("write");
    fs::write(dir.join("b.rs"), "b0\n").expect("write");
    fs::write(dir.join("删除.rs"), "del0\n").expect("write");
    git(&dir, &["add", "-A"]);
    git(&dir, &["commit", "-qm", "init"]);
    dir
}

fn read(dir: &Path, rel: &str) -> Option<String> {
    fs::read_to_string(dir.join(rel)).ok()
}

fn kept<'a>(list: &'a [KeptFile], rel: &str) -> Option<&'a KeptFile> {
    list.iter().find(|k| k.path == rel)
}

fn turn(
    ledger: &mut WorkspaceCheckpointLedger,
    dir: &Path,
    id: &str,
    seq: u64,
    edit: impl FnOnce(),
) {
    ledger
        .capture_scoped_checkpoint(dir, id, seq, "s")
        .expect("capture");
    edit();
    ledger.seal_checkpoint(dir, id).expect("seal");
}

#[test]
fn contract_undo_guard_positive_model_only_changes_go_back() {
    let dir = repo("model");
    let mut ledger = WorkspaceCheckpointLedger::default();
    turn(&mut ledger, &dir, "cp1", 1, || {
        fs::write(dir.join("a.rs"), "a-model\n").unwrap();
        fs::write(dir.join("新建 文件.rs"), "new\n").unwrap();
        fs::remove_file(dir.join("删除.rs")).unwrap();
        fs::rename(dir.join("b.rs"), dir.join("b2.rs")).unwrap();
        symlink("a.rs", dir.join("link.rs")).unwrap();
    });
    let receipt = ledger
        .undo_checkpoint_once(&dir, "cp1", |_| Ok(()))
        .expect("undo");
    assert!(receipt.guarded);
    assert!(receipt.kept_files.is_empty(), "{:?}", receipt.kept_files);
    assert_eq!(read(&dir, "a.rs").as_deref(), Some("a0\n"));
    assert_eq!(read(&dir, "删除.rs").as_deref(), Some("del0\n"));
    assert_eq!(read(&dir, "b.rs").as_deref(), Some("b0\n"));
    assert!(read(&dir, "b2.rs").is_none());
    assert!(read(&dir, "新建 文件.rs").is_none());
    assert!(fs::symlink_metadata(dir.join("link.rs")).is_err());
    assert_eq!(receipt.removed_files, 3);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn contract_undo_guard_positive_two_turns_and_listed_file_can_be_restored() {
    let dir = repo("chain");
    let mut ledger = WorkspaceCheckpointLedger::default();
    turn(&mut ledger, &dir, "cp1", 1, || {
        fs::write(dir.join("a.rs"), "a1\n").unwrap()
    });
    fs::write(dir.join("b.rs"), "b-user-between\n").unwrap();
    turn(&mut ledger, &dir, "cp2", 2, || {
        fs::write(dir.join("a.rs"), "a2\n").unwrap()
    });
    let receipt = ledger
        .undo_checkpoint_once(&dir, "cp1", |_| Ok(()))
        .expect("undo");
    assert_eq!(read(&dir, "a.rs").as_deref(), Some("a0\n"));
    assert_eq!(read(&dir, "b.rs").as_deref(), Some("b-user-between\n"));
    let b = kept(&receipt.kept_files, "b.rs").expect("b listed");
    assert_eq!(b.reason, "not_changed_by_model");
    ledger
        .restore_kept_path(&dir, "cp1", "b.rs", &b.current_oid)
        .expect("restore b");
    assert_eq!(read(&dir, "b.rs").as_deref(), Some("b0\n"));
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn contract_undo_guard_negative_user_edits_after_turn_are_kept() {
    let dir = repo("user");
    let mut ledger = WorkspaceCheckpointLedger::default();
    turn(&mut ledger, &dir, "cp1", 1, || {
        fs::write(dir.join("a.rs"), "a-model\n").unwrap();
        fs::write(dir.join("模型新建.rs"), "m\n").unwrap();
    });
    fs::write(dir.join("a.rs"), "a-model\nuser line\n").unwrap();
    fs::write(dir.join("模型新建.rs"), "m\nuser too\n").unwrap();
    fs::write(dir.join("b.rs"), "b-user\n").unwrap();
    fs::write(dir.join("用户笔记.txt"), "mine\n").unwrap();
    fs::remove_file(dir.join("删除.rs")).unwrap();
    let receipt = ledger
        .undo_checkpoint_once(&dir, "cp1", |_| Ok(()))
        .expect("undo");
    assert_eq!(read(&dir, "a.rs").as_deref(), Some("a-model\nuser line\n"));
    assert_eq!(read(&dir, "模型新建.rs").as_deref(), Some("m\nuser too\n"));
    assert_eq!(read(&dir, "b.rs").as_deref(), Some("b-user\n"));
    assert_eq!(read(&dir, "用户笔记.txt").as_deref(), Some("mine\n"));
    assert!(read(&dir, "删除.rs").is_none());
    assert_eq!(
        kept(&receipt.kept_files, "a.rs").unwrap().reason,
        "edited_after_model"
    );
    assert_eq!(
        kept(&receipt.kept_files, "模型新建.rs").unwrap().reason,
        "edited_after_model"
    );
    for rel in ["b.rs", "用户笔记.txt", "删除.rs"] {
        assert_eq!(
            kept(&receipt.kept_files, rel).unwrap().reason,
            "not_changed_by_model",
            "{rel}"
        );
    }
    let a = kept(&receipt.kept_files, "a.rs").unwrap().clone();
    fs::write(dir.join("a.rs"), "even newer\n").unwrap();
    assert_eq!(
        ledger.restore_kept_path(&dir, "cp1", "a.rs", &a.current_oid),
        Err(GitUndoError::ChangedSinceListed("a.rs".to_string()))
    );
    assert_eq!(read(&dir, "a.rs").as_deref(), Some("even newer\n"));
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn contract_undo_guard_negative_concurrent_write_during_undo_is_kept() {
    let dir = repo("race");
    let mut ledger = WorkspaceCheckpointLedger::default();
    turn(&mut ledger, &dir, "cp1", 1, || {
        fs::write(dir.join("a.rs"), "a-model\n").unwrap();
        fs::write(dir.join("b.rs"), "b-model\n").unwrap();
    });
    let receipt = ledger
        .undo_checkpoint_once(&dir, "cp1", |_| {
            fs::write(dir.join("a.rs"), "typed while undoing\n").map_err(|e| e.to_string())
        })
        .expect("undo");
    assert_eq!(read(&dir, "a.rs").as_deref(), Some("typed while undoing\n"));
    assert_eq!(read(&dir, "b.rs").as_deref(), Some("b0\n"));
    assert_eq!(
        kept(&receipt.kept_files, "a.rs").unwrap().reason,
        "changed_during_undo"
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn contract_undo_guard_negative_unsealed_turn_overwrites_nothing() {
    let dir = repo("unsealed");
    let mut ledger = WorkspaceCheckpointLedger::default();
    ledger
        .capture_scoped_checkpoint(&dir, "cp1", 1, "s")
        .expect("capture");
    fs::write(dir.join("a.rs"), "a-model-or-user\n").unwrap();
    fs::write(dir.join("新.rs"), "n\n").unwrap();
    let receipt = ledger
        .undo_checkpoint_once(&dir, "cp1", |_| Ok(()))
        .expect("undo");
    assert_eq!(read(&dir, "a.rs").as_deref(), Some("a-model-or-user\n"));
    assert_eq!(read(&dir, "新.rs").as_deref(), Some("n\n"));
    assert_eq!(
        kept(&receipt.kept_files, "a.rs").unwrap().reason,
        "no_record"
    );
    assert_eq!(receipt.restored_files + receipt.removed_files, 0);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn contract_undo_guard_negative_oversized_untracked_file_is_not_recorded() {
    let dir = repo("big");
    let mut ledger = WorkspaceCheckpointLedger::default();
    let big = vec![b'x'; (SNAPSHOT_MAX_FILE_BYTES + 1) as usize];
    turn(&mut ledger, &dir, "cp1", 1, || {
        fs::write(dir.join("huge.bin"), &big).unwrap();
        fs::write(dir.join("a.rs"), "a-model\n").unwrap();
    });
    let receipt = ledger
        .undo_checkpoint_once(&dir, "cp1", |_| Ok(()))
        .expect("undo");
    assert_eq!(read(&dir, "a.rs").as_deref(), Some("a0\n"));
    assert!(dir.join("huge.bin").exists());
    assert_eq!(
        kept(&receipt.kept_files, "huge.bin").unwrap().reason,
        "not_recorded"
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn contract_undo_guard_positive_manual_checkpoint_keeps_whole_rollback() {
    let dir = repo("manual");
    let mut ledger = WorkspaceCheckpointLedger::default();
    ledger
        .capture_manual_checkpoint(&dir, "m1", 1, "s")
        .expect("capture");
    fs::write(dir.join("a.rs"), "user\n").unwrap();
    let receipt = ledger
        .undo_checkpoint_once(&dir, "m1", |_| Ok(()))
        .expect("undo");
    assert!(!receipt.guarded);
    assert_eq!(read(&dir, "a.rs").as_deref(), Some("a0\n"));
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn contract_undo_guard_positive_turns_can_be_undone_one_after_another() {
    let dir = repo("chain");
    let mut ledger = WorkspaceCheckpointLedger::default();
    let write = |text: &str| fs::write(dir.join("a.rs"), text).unwrap();
    turn(&mut ledger, &dir, "t1", 1, || write("one\n"));
    turn(&mut ledger, &dir, "t2", 3, || write("two\n"));
    let second = ledger.undo_checkpoint_once(&dir, "t2", |_| Ok(())).unwrap();
    assert!(second.kept_files.is_empty(), "{second:?}");
    assert_eq!(read(&dir, "a.rs").as_deref(), Some("one\n"));
    let first = ledger.undo_checkpoint_once(&dir, "t1", |_| Ok(())).unwrap();
    assert!(first.kept_files.is_empty(), "{first:?}");
    assert_eq!(read(&dir, "a.rs").as_deref(), Some("a0\n"));

    turn(&mut ledger, &dir, "t3", 1, || write("three\n"));
    turn(&mut ledger, &dir, "t4", 3, || write("four\n"));
    ledger.undo_checkpoint_once(&dir, "t3", |_| Ok(())).unwrap();
    assert_eq!(read(&dir, "a.rs").as_deref(), Some("a0\n"));
    turn(&mut ledger, &dir, "t5", 1, || write("five\n"));
    let last = ledger.undo_checkpoint_once(&dir, "t5", |_| Ok(())).unwrap();
    assert!(last.kept_files.is_empty(), "{last:?}");
    assert_eq!(read(&dir, "a.rs").as_deref(), Some("a0\n"));
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn contract_undo_guard_positive_names_that_look_like_patterns_are_plain_files() {
    let dir = repo("names");
    let mut ledger = WorkspaceCheckpointLedger::default();
    let names = [":(top)x", "*.txt", "a[1].rs", ":!b.rs", "带 空格.md"];
    for name in names {
        fs::write(dir.join(name), "user\n").unwrap();
    }
    turn(&mut ledger, &dir, "t1", 1, || {
        for name in names {
            fs::write(dir.join(name), "model\n").unwrap();
        }
    });
    let done = ledger.undo_checkpoint_once(&dir, "t1", |_| Ok(())).unwrap();
    assert!(done.kept_files.is_empty(), "{done:?}");
    for name in names {
        assert_eq!(read(&dir, name).as_deref(), Some("user\n"), "{name}");
    }
    fs::remove_dir_all(dir).unwrap();
}
