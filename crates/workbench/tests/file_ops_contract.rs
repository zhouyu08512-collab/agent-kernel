use std::fs;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use studio_workbench::diff_annotations::{anchor_at, resolve_anchor, AnchorState};
use studio_workbench::file_ops::{
    describe_file, describe_files, revert_file, stage_file, unstage_file, FileOpError, RECOVERY_DIR,
};
use studio_workbench::git_undo::GitUndoError;

static SEQ: AtomicU64 = AtomicU64::new(0);

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(dir)
        .env("LC_ALL", "C")
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

fn repo(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "studio-next-fo-{tag}-{}-{}",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("源码")).unwrap();
    git(&dir, &["init", "-q", "-b", "main"]);
    git(&dir, &["config", "user.email", "t@studio-next.local"]);
    git(&dir, &["config", "user.name", "T"]);
    fs::write(dir.join("源码/主.rs"), "one\ntwo\n").unwrap();
    fs::write(dir.join("run.sh"), "echo 1\n").unwrap();
    fs::write(dir.join("other.txt"), "other\n").unwrap();
    git(&dir, &["add", "."]);
    git(&dir, &["commit", "-q", "-m", "init"]);
    dir
}

fn status(dir: &Path) -> String {
    git(
        dir,
        &["-c", "core.quotepath=false", "status", "--short", "-uall"],
    )
}

#[test]
fn contract_file_ops_positive_stage_unstage_and_revert_touch_one_file_only() {
    let dir = repo("pos");
    let rel = "源码/主.rs";
    fs::write(dir.join(rel), "one\nstaged\n").unwrap();
    fs::write(dir.join("other.txt"), "other edit\n").unwrap();
    stage_file(&dir, &describe_file(&dir, rel).unwrap()).unwrap();
    assert_eq!(status(&dir), " M other.txt\nM  源码/主.rs\n");
    assert_eq!(git(&dir, &["show", &format!(":{rel}")]), "one\nstaged\n");

    fs::write(dir.join(rel), "one\nscratch\n").unwrap();
    let receipt = revert_file(&dir, &describe_file(&dir, rel).unwrap()).unwrap();
    assert_eq!(
        fs::read_to_string(dir.join(rel)).unwrap(),
        "one\nstaged\n",
        "revert returns to the staged version, not to HEAD"
    );
    let kept = dir.join(receipt.recovery_path.unwrap());
    assert_eq!(fs::read_to_string(kept).unwrap(), "one\nscratch\n");
    assert_eq!(
        status(&dir),
        " M other.txt\nM  源码/主.rs\n",
        "recovery files stay out of git status"
    );

    unstage_file(&dir, &describe_file(&dir, rel).unwrap()).unwrap();
    assert_eq!(status(&dir), " M other.txt\n M 源码/主.rs\n");
    revert_file(&dir, &describe_file(&dir, rel).unwrap()).unwrap();
    assert_eq!(status(&dir), " M other.txt\n");
    assert_eq!(
        fs::read_to_string(dir.join("other.txt")).unwrap(),
        "other edit\n"
    );
    git(&dir, &["fsck", "--strict"]);
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn contract_file_ops_positive_modes_deletions_new_files_and_linked_worktrees() {
    let dir = repo("modes");
    fs::set_permissions(dir.join("run.sh"), fs::Permissions::from_mode(0o755)).unwrap();
    stage_file(&dir, &describe_file(&dir, "run.sh").unwrap()).unwrap();
    assert!(git(&dir, &["ls-files", "-s", "run.sh"]).starts_with("100755 "));
    fs::set_permissions(dir.join("run.sh"), fs::Permissions::from_mode(0o644)).unwrap();
    revert_file(&dir, &describe_file(&dir, "run.sh").unwrap()).unwrap();
    let mode = fs::metadata(dir.join("run.sh"))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o111, 0o111, "revert restores the staged file mode");

    fs::remove_file(dir.join("other.txt")).unwrap();
    let receipt = revert_file(&dir, &describe_file(&dir, "other.txt").unwrap()).unwrap();
    assert_eq!(receipt.recovery_path, None);
    assert_eq!(
        fs::read_to_string(dir.join("other.txt")).unwrap(),
        "other\n"
    );
    fs::remove_file(dir.join("other.txt")).unwrap();
    stage_file(&dir, &describe_file(&dir, "other.txt").unwrap()).unwrap();
    assert_eq!(git(&dir, &["ls-files", "other.txt"]), "");
    unstage_file(&dir, &describe_file(&dir, "other.txt").unwrap()).unwrap();
    revert_file(&dir, &describe_file(&dir, "other.txt").unwrap()).unwrap();

    fs::write(dir.join("new.txt"), "new\n").unwrap();
    stage_file(&dir, &describe_file(&dir, "new.txt").unwrap()).unwrap();
    assert!(status(&dir).contains("A  new.txt"));
    unstage_file(&dir, &describe_file(&dir, "new.txt").unwrap()).unwrap();
    assert!(status(&dir).contains("?? new.txt"));

    let linked = dir.with_extension("linked");
    git(
        &dir,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "side",
            linked.to_str().unwrap(),
        ],
    );
    fs::write(linked.join("other.txt"), "linked\n").unwrap();
    stage_file(&linked, &describe_file(&linked, "other.txt").unwrap()).unwrap();
    assert_eq!(status(&linked), "M  other.txt\n");
    assert_eq!(
        git(&dir, &["diff", "--cached", "--name-only", "other.txt"]),
        ""
    );
    fs::remove_dir_all(&linked).unwrap();
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn contract_file_ops_negative_concurrent_edits_always_win_and_are_backed_up() {
    let dir = repo("race");
    let rel = "源码/主.rs";
    fs::write(dir.join(rel), "seen\n").unwrap();
    let seen = describe_file(&dir, rel).unwrap();
    fs::write(dir.join(rel), "newer edit\n").unwrap();
    match revert_file(&dir, &seen) {
        Err(FileOpError::ConcurrentEdit {
            recovery_path: Some(p),
            current,
        }) => {
            assert_eq!(fs::read_to_string(dir.join(p)).unwrap(), "newer edit\n");
            assert_ne!(current.worktree, seen.worktree);
        }
        other => panic!("stale revert accepted: {other:?}"),
    }
    assert_eq!(fs::read_to_string(dir.join(rel)).unwrap(), "newer edit\n");
    assert!(matches!(
        stage_file(&dir, &seen),
        Err(FileOpError::ConcurrentEdit { .. })
    ));

    let before_commit = describe_file(&dir, rel).unwrap();
    git(&dir, &["commit", "-q", "--allow-empty", "-m", "moved"]);
    assert!(
        matches!(
            revert_file(&dir, &before_commit),
            Err(FileOpError::ConcurrentEdit {
                recovery_path: None,
                ..
            })
        ),
        "a moved HEAD invalidates the version the user looked at"
    );
    assert_eq!(fs::read_to_string(dir.join(rel)).unwrap(), "newer edit\n");
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn contract_file_ops_negative_locks_symlinks_and_unsupported_states_change_nothing() {
    let dir = repo("neg");
    fs::write(dir.join("other.txt"), "edit\n").unwrap();
    let version = describe_file(&dir, "other.txt").unwrap();
    let lock = dir.join(".git/index.lock");
    fs::write(&lock, "").unwrap();
    for res in [
        stage_file(&dir, &version),
        unstage_file(&dir, &version),
        revert_file(&dir, &version),
    ] {
        assert!(matches!(
            res,
            Err(FileOpError::Git(GitUndoError::ForeignGitLockPresent(_)))
        ));
    }
    assert!(lock.exists(), "a foreign lock is never deleted");
    fs::remove_file(&lock).unwrap();

    let outside = dir.with_extension("outside");
    fs::create_dir_all(&outside).unwrap();
    symlink(&outside, dir.join(".agent-kernel")).unwrap();
    assert!(revert_file(&dir, &version).is_err());
    assert_eq!(fs::read_to_string(dir.join("other.txt")).unwrap(), "edit\n");
    assert_eq!(
        fs::read_dir(&outside).unwrap().count(),
        0,
        "{RECOVERY_DIR} must not escape through a symlink"
    );
    fs::remove_file(dir.join(".agent-kernel")).unwrap();

    symlink(&outside, dir.join("link")).unwrap();
    assert!(describe_file(&dir, "link/x").is_err());
    assert!(describe_file(&dir, "../escape").is_err());

    fs::write(dir.join("later.txt"), "keep me\n").unwrap();
    git(&dir, &["add", "-N", "later.txt"]);
    assert!(matches!(
        revert_file(&dir, &describe_file(&dir, "later.txt").unwrap()),
        Err(FileOpError::Unsupported(_))
    ));
    assert_eq!(
        fs::read_to_string(dir.join("later.txt")).unwrap(),
        "keep me\n"
    );
    assert!(matches!(
        revert_file(&dir, &describe_file(&dir, "run.sh").unwrap()),
        Err(FileOpError::NothingToDo(_))
    ));
    fs::remove_dir_all(&outside).unwrap();
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn contract_file_ops_positive_batch_versions_match_single_file_versions() {
    let dir = repo("batch");
    let mut rels: Vec<String> = (0..80).map(|i| format!("f{i}.txt")).collect();
    for rel in &rels {
        fs::write(dir.join(rel), rel).unwrap();
    }
    git(&dir, &["add", "."]);
    fs::write(dir.join("f1.txt"), "changed").unwrap();
    fs::remove_file(dir.join("f2.txt")).unwrap();
    rels.extend(["源码/主.rs".to_string(), "missing".to_string()]);
    let batch = describe_files(&dir, &rels).unwrap();
    for (rel, got) in rels.iter().zip(batch) {
        assert_eq!(got.unwrap(), describe_file(&dir, rel).unwrap(), "{rel}");
    }
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn contract_diff_annotations_positive_anchor_follows_its_line() {
    let old = "fn a() {\n    x();\n}\n";
    let anchor = anchor_at(old, 2, "old").unwrap();
    assert_eq!(
        resolve_anchor(old, "old", &anchor),
        AnchorState::Current { line: 2 }
    );
    let shifted = format!("// header\n\n{old}");
    assert_eq!(
        resolve_anchor(&shifted, "new", &anchor),
        AnchorState::Moved { line: 4 }
    );
    let edited_elsewhere = format!("{old}fn b() {{}}\n");
    assert_eq!(
        resolve_anchor(&edited_elsewhere, "new", &anchor),
        AnchorState::Current { line: 2 }
    );
}

#[test]
fn contract_diff_annotations_negative_lost_or_ambiguous_anchor_is_reported() {
    let anchor = anchor_at("a\nx\nb\n", 2, "old").unwrap();
    for changed in ["a\ny\nb\n", "q\nx\nw\n", "a\nx\nb\na\nx\nb\n", ""] {
        assert_eq!(
            resolve_anchor(changed, "new", &anchor),
            AnchorState::AnchorMissing,
            "{changed:?}"
        );
    }
    assert!(anchor_at("one\n", 0, "o").is_none());
    assert!(anchor_at("one\n", 2, "o").is_none());
}

#[test]
fn contract_file_ops_negative_racing_writer_never_loses_its_last_edit() {
    let dir = repo("stress");
    let target = dir.join("other.txt");
    let attempts = Arc::new(AtomicUsize::new(0));
    let writer = std::thread::spawn({
        let (target, attempts) = (target.clone(), Arc::clone(&attempts));
        move || {
            let mut last = 0;
            while last < 400 || attempts.load(Ordering::SeqCst) < 8 {
                last += 1;
                fs::write(&target, format!("edit-{last}\n")).unwrap();
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            format!("edit-{last}\n")
        }
    });
    while !writer.is_finished() {
        if let Ok(seen) = describe_file(&dir, "other.txt") {
            let _ = revert_file(&dir, &seen);
            attempts.fetch_add(1, Ordering::SeqCst);
        }
    }
    let newest = writer.join().unwrap();
    let mut kept = vec![fs::read_to_string(&target).unwrap()];
    for slot in fs::read_dir(dir.join(RECOVERY_DIR)).unwrap() {
        if let Ok(text) = fs::read_to_string(slot.unwrap().path().join("other.txt")) {
            kept.push(text);
        }
    }
    assert!(
        kept.contains(&newest),
        "the newest edit must survive in place or in recovery"
    );
    let leftovers = fs::read_dir(&dir)
        .unwrap()
        .filter(|e| {
            let name = e.as_ref().unwrap().file_name();
            name.to_string_lossy().starts_with(".studio-next-undo")
        })
        .count();
    assert_eq!(leftovers, 0);
    fs::remove_dir_all(&dir).unwrap();
}
