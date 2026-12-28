// RATIONALE: checkpoints survive a restart. A shared in-memory store stands in for kernel.sqlite: building a new ledger from it is exactly what a restarted server does.
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use studio_workbench::git_undo::{
    git_calls_on_this_thread, ref_id, CheckpointHandle, CheckpointStore, GitUndoError,
    StoredCheckpoint, WorkspaceCheckpointLedger, CHECKPOINT_KEEP_MS, CHECKPOINT_KEEP_PER_REPO,
    CHECKPOINT_REF_PREFIX,
};
use studio_workbench::repo_identity::{self, Doubt};

static SEQ: AtomicU64 = AtomicU64::new(0);

fn git_out(dir: &Path, args: &[&str]) -> String {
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
    String::from_utf8_lossy(&out.stdout).to_string()
}

fn git(dir: &Path, args: &[&str]) {
    git_out(dir, args);
}

fn repo(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "cp-persist-{tag}-{}-{}",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    git(&dir, &["init", "-q", "-b", "main"]);
    git(&dir, &["config", "user.email", "t@t"]);
    git(&dir, &["config", "user.name", "t"]);
    fs::write(dir.join("a.rs"), "a0\n").unwrap();
    fs::write(dir.join(".gitignore"), "secret.env\n").unwrap();
    git(&dir, &["add", "-A"]);
    git(&dir, &["commit", "-qm", "init"]);
    dir
}

fn read(dir: &Path, rel: &str) -> Option<String> {
    fs::read_to_string(dir.join(rel)).ok()
}

type Records = Arc<Mutex<BTreeMap<String, String>>>;

#[derive(Clone)]
struct MemStore {
    owner: String,
    records: Records,
    stamps: Arc<Mutex<BTreeMap<String, u64>>>,
    batches: Arc<Mutex<Vec<Vec<String>>>>,
    fail_save: Arc<AtomicBool>,
    fail_load: Arc<AtomicBool>,
}

impl MemStore {
    fn new(owner: &str) -> Self {
        Self {
            owner: owner.to_string(),
            records: Arc::new(Mutex::new(BTreeMap::new())),
            stamps: Arc::new(Mutex::new(BTreeMap::new())),
            batches: Arc::new(Mutex::new(Vec::new())),
            fail_save: Arc::new(AtomicBool::new(false)),
            fail_load: Arc::new(AtomicBool::new(false)),
        }
    }
    fn ledger(&self) -> WorkspaceCheckpointLedger {
        WorkspaceCheckpointLedger::with_store(Box::new(self.clone())).unwrap()
    }
    fn record(&self, id: &str) -> Option<CheckpointHandle> {
        self.records
            .lock()
            .unwrap()
            .get(id)
            .and_then(|r| serde_json::from_str(r).ok())
    }
}

impl CheckpointStore for MemStore {
    fn owner(&self) -> String {
        self.owner.clone()
    }
    fn save(&self, h: &CheckpointHandle) -> Result<(), String> {
        if self.fail_save.load(Ordering::SeqCst) {
            return Err("disk full".to_string());
        }
        self.records
            .lock()
            .unwrap()
            .insert(h.checkpoint_id.clone(), serde_json::to_string(h).unwrap());
        Ok(())
    }
    fn remove(&self, id: &str) -> Result<(), String> {
        self.records.lock().unwrap().remove(id);
        Ok(())
    }
    fn save_all(&self, hs: &[CheckpointHandle]) -> Result<(), String> {
        if self.fail_save.load(Ordering::SeqCst) {
            return Err("disk full".to_string());
        }
        let mut recs = self.records.lock().unwrap();
        for h in hs {
            recs.insert(h.checkpoint_id.clone(), serde_json::to_string(h).unwrap());
        }
        self.batches.lock().unwrap().push(
            hs.iter()
                .map(|h| format!("{}={}", h.checkpoint_id, h.undo_state))
                .collect(),
        );
        Ok(())
    }
    fn load(&self) -> Result<Vec<StoredCheckpoint>, String> {
        if self.fail_load.load(Ordering::SeqCst) {
            return Err("locked".to_string());
        }
        let stamps = self.stamps.lock().unwrap();
        Ok(self
            .records
            .lock()
            .unwrap()
            .iter()
            .map(|(id, raw)| StoredCheckpoint {
                id: id.clone(),
                updated_at_ms: stamps.get(id).copied().unwrap_or(u64::MAX / 2),
                record: serde_json::from_str(raw).map_err(|e| e.to_string()),
            })
            .collect())
    }
}

fn turn(
    ledger: &mut WorkspaceCheckpointLedger,
    dir: &Path,
    id: &str,
    seq: u64,
    edit: impl FnOnce(),
) {
    ledger
        .capture_scoped_checkpoint(dir, id, seq, "ws::thr")
        .expect("capture");
    edit();
    ledger.seal_checkpoint(dir, id).expect("seal");
}

fn refs(dir: &Path) -> Vec<String> {
    git_out(
        dir,
        &[
            "for-each-ref",
            "--format=%(refname) %(objecttype)",
            CHECKPOINT_REF_PREFIX,
        ],
    )
    .lines()
    .map(str::to_string)
    .collect()
}

// Everything a user looks at in git must be identical with and without Studio's refs.
fn user_view(dir: &Path) -> String {
    [
        git_out(dir, &["log", "--all", "--oneline", "--decorate"]),
        git_out(dir, &["branch", "-a"]),
        git_out(dir, &["tag"]),
        git_out(dir, &["status", "--porcelain=v1", "--ignored"]),
        git_out(dir, &["ls-files", "-s"]),
        git_out(dir, &["stash", "list"]),
    ]
    .join("\n---\n")
}

#[test]
fn contract_checkpoint_persist_positive_survives_restart_and_gc_without_touching_user_view() {
    let dir = repo("restart");
    let store = MemStore::new("dA");
    {
        let mut ledger = store.ledger();
        turn(&mut ledger, &dir, "cp1", 1, || {
            fs::write(dir.join("a.rs"), "a-model\n").unwrap();
            fs::write(dir.join("新文件.rs"), "n\n").unwrap();
        });
        let h = ledger.list_checkpoints().pop().unwrap();
        assert!(h.durable, "stored and pinned");
    }
    let pinned = refs(&dir);
    assert_eq!(pinned.len(), 3, "{pinned:?}");
    assert!(
        pinned.iter().all(|r| r.ends_with(" tree")),
        "refs point at trees, not commits: {pinned:?}"
    );
    assert!(pinned
        .iter()
        .all(|r| r.starts_with(&format!("{CHECKPOINT_REF_PREFIX}dA/"))));
    assert_eq!(
        git_out(&dir, &["log", "--all", "--oneline"]),
        git_out(&dir, &["log", "--oneline"])
    );
    assert!(git_out(&dir, &["branch", "-a"]).trim() == "* main");
    assert!(git_out(&dir, &["tag"]).trim().is_empty());
    let fsck = Command::new("git")
        .args(["fsck", "--strict"])
        .current_dir(&dir)
        .output()
        .unwrap();
    assert!(
        fsck.status.success(),
        "{}",
        String::from_utf8_lossy(&fsck.stderr)
    );
    git(&dir, &["gc", "--prune=now", "-q"]);

    // Restart: a fresh ledger from the same store.
    let mut ledger = store.ledger();
    let receipt = ledger
        .undo_checkpoint_once(&dir, "cp1", |_| Ok(()))
        .expect("undo after restart and gc");
    assert!(receipt.guarded);
    assert_eq!(read(&dir, "a.rs").as_deref(), Some("a0\n"));
    assert!(read(&dir, "新文件.rs").is_none());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn contract_checkpoint_persist_positive_view_identical_with_only_studio_refs() {
    let dir = repo("view");
    let store = MemStore::new("dA");
    let before = user_view(&dir);
    let mut ledger = store.ledger();
    ledger
        .capture_scoped_checkpoint(&dir, "cp1", 1, "ws::thr")
        .unwrap();
    ledger.seal_checkpoint(&dir, "cp1").unwrap();
    assert_eq!(refs(&dir).len(), 3);
    assert_eq!(
        user_view(&dir),
        before,
        "log --all, branches, tags, status, index and stash unchanged"
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn contract_checkpoint_persist_negative_ignored_files_never_enter_snapshots() {
    let dir = repo("ignored");
    fs::write(dir.join("secret.env"), "TOKEN=sk-live-123\n").unwrap();
    fs::write(dir.join("note.txt"), "untracked but not ignored\n").unwrap();
    let store = MemStore::new("dA");
    let mut ledger = store.ledger();
    let h = ledger
        .capture_scoped_checkpoint(&dir, "cp1", 1, "ws::thr")
        .unwrap();
    let listing = git_out(&dir, &["ls-tree", "-r", "--name-only", &h.full_before_oid]);
    assert!(listing.contains("note.txt"));
    assert!(!listing.contains("secret.env"), "{listing}");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn contract_checkpoint_persist_positive_consumed_stays_consumed_after_restart() {
    let dir = repo("consumed");
    let store = MemStore::new("dA");
    {
        let mut ledger = store.ledger();
        turn(&mut ledger, &dir, "cp1", 1, || {
            fs::write(dir.join("a.rs"), "m\n").unwrap()
        });
        ledger
            .undo_checkpoint_once(&dir, "cp1", |_| Ok(()))
            .unwrap();
    }
    let rec = store.record("cp1").unwrap();
    assert!(rec.consumed && rec.undo_state == "done");
    assert_eq!(
        refs(&dir).len(),
        4,
        "refs stay for per-file restore, plus pre_undo"
    );
    let mut ledger = store.ledger();
    assert_eq!(
        ledger.undo_checkpoint_once(&dir, "cp1", |_| Ok(())),
        Err(GitUndoError::StaleCheckpointAlreadyConsumed(
            "cp1".to_string()
        ))
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn contract_checkpoint_persist_negative_crash_mid_undo_is_interrupted_not_repeated() {
    let dir = repo("crash");
    let store = MemStore::new("dA");
    {
        let mut ledger = store.ledger();
        turn(&mut ledger, &dir, "cp1", 1, || {
            fs::write(dir.join("a.rs"), "m\n").unwrap()
        });
        // The process dies after the dialogue rollback started and before files were written.
        let crashed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _ = ledger.undo_checkpoint_once(&dir, "cp1", |_| panic!("power cut"));
        }));
        assert!(crashed.is_err());
    }
    let rec = store.record("cp1").unwrap();
    assert_eq!(rec.undo_state, "in_progress");
    assert_eq!(rec.pending_paths, vec!["a.rs".to_string()]);
    assert!(!rec.pre_undo_oid.is_empty());
    assert!(
        refs(&dir).iter().any(|r| r.contains("/cp1/pre_undo ")),
        "pre-undo content is pinned"
    );

    let mut ledger = store.ledger();
    let h = ledger.list_checkpoints().pop().unwrap();
    assert!(h.consumed && h.undo_state == "interrupted");
    assert_eq!(
        ledger.undo_checkpoint_once(&dir, "cp1", |_| Ok(())),
        Err(GitUndoError::CheckpointUndoInterrupted("cp1".to_string()))
    );
    assert_eq!(
        read(&dir, "a.rs").as_deref(),
        Some("m\n"),
        "not resumed automatically"
    );
    let pre = git_out(
        &dir,
        &["cat-file", "-p", &format!("{}:a.rs", rec.pre_undo_oid)],
    );
    assert_eq!(pre, "m\n", "the pre-undo content is still there");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn contract_checkpoint_persist_negative_moved_replaced_missing_or_corrupt_is_refused() {
    // Moved project folder.
    let dir = repo("moved");
    let store = MemStore::new("dA");
    {
        let mut ledger = store.ledger();
        turn(&mut ledger, &dir, "cp1", 1, || {
            fs::write(dir.join("a.rs"), "m\n").unwrap()
        });
    }
    let moved = dir.with_extension("moved");
    fs::rename(&dir, &moved).unwrap();
    let mut ledger = store.ledger();
    assert!(matches!(
        ledger.undo_checkpoint_once(&moved, "cp1", |_| Ok(())),
        Err(GitUndoError::CheckpointRepoMismatch { .. })
    ));
    assert_eq!(read(&moved, "a.rs").as_deref(), Some("m\n"));
    let _ = fs::remove_dir_all(&moved);

    // Same path, a different repository: the objects are gone.
    let dir = repo("replaced");
    let store = MemStore::new("dA");
    {
        let mut ledger = store.ledger();
        turn(&mut ledger, &dir, "cp1", 1, || {
            fs::write(dir.join("a.rs"), "m\n").unwrap()
        });
    }
    fs::remove_dir_all(dir.join(".git")).unwrap();
    git(&dir, &["init", "-q", "-b", "main"]);
    let mut dialogue_touched = false;
    let mut ledger = store.ledger();
    let got = ledger.undo_checkpoint_once(&dir, "cp1", |_| panic!("dialogue"));
    assert_eq!(
        got.err(),
        Some(GitUndoError::RepositoryInDoubt(Doubt::Changed))
    );
    let now = repo_identity::review(&dir).unwrap().now;
    repo_identity::accept(&dir, &dir.with_extension("json"), now).unwrap();
    let got = ledger.undo_checkpoint_once(&dir, "cp1", |_| {
        dialogue_touched = true;
        Ok(())
    });
    assert!(
        matches!(got, Err(GitUndoError::CheckpointObjectsMissing(_))),
        "{got:?}"
    );
    assert!(
        !dialogue_touched,
        "refused before the dialogue is rolled back"
    );
    assert_eq!(read(&dir, "a.rs").as_deref(), Some("m\n"));
    let _ = fs::remove_file(dir.with_extension("json"));
    let _ = fs::remove_dir_all(&dir);

    // Corrupt record.
    let dir = repo("corrupt");
    let store = MemStore::new("dA");
    store
        .records
        .lock()
        .unwrap()
        .insert("cp9".to_string(), "{not json".to_string());
    let mut ledger = store.ledger();
    assert!(matches!(
        ledger.undo_checkpoint_once(&dir, "cp9", |_| Ok(())),
        Err(GitUndoError::CheckpointRecordCorrupt(_))
    ));
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn contract_checkpoint_persist_negative_failed_write_is_not_durable_but_still_usable_now() {
    let dir = repo("nowrite");
    let store = MemStore::new("dA");
    store.fail_save.store(true, Ordering::SeqCst);
    let mut ledger = store.ledger();
    turn(&mut ledger, &dir, "cp1", 1, || {
        fs::write(dir.join("a.rs"), "m\n").unwrap()
    });
    let h = ledger.list_checkpoints().pop().unwrap();
    assert!(!h.durable, "the UI must say it will not survive a restart");
    assert!(store.record("cp1").is_none());
    ledger
        .undo_checkpoint_once(&dir, "cp1", |_| Ok(()))
        .expect("still works in this run");
    assert_eq!(read(&dir, "a.rs").as_deref(), Some("a0\n"));
    assert!(
        store.ledger().list_checkpoints().is_empty(),
        "gone after restart, as announced"
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn contract_checkpoint_persist_positive_retention_and_orphans_stay_within_this_data_dir() {
    let dir = repo("retain");
    let store = MemStore::new("dA");
    let other = MemStore::new("dB");
    {
        let mut theirs = other.ledger();
        theirs
            .capture_scoped_checkpoint(&dir, "theirs", 1, "ws::other")
            .unwrap();
    }
    let theirs_refs = refs(&dir).iter().filter(|r| r.contains("/dB/")).count();
    assert_eq!(theirs_refs, 2);
    // An orphan of our own: a ref without a record.
    let tree = git_out(&dir, &["write-tree"]).trim().to_string();
    git(
        &dir,
        &[
            "update-ref",
            &format!("{CHECKPOINT_REF_PREFIX}dA/ghost/tracked"),
            &tree,
        ],
    );
    let mut ledger = store.ledger();
    for i in 0..(CHECKPOINT_KEEP_PER_REPO + 2) {
        ledger
            .capture_scoped_checkpoint(&dir, format!("cp{i:03}"), i as u64, "ws::thr")
            .unwrap();
    }
    let ours: Vec<String> = ledger
        .list_checkpoints()
        .into_iter()
        .map(|c| c.checkpoint_id)
        .collect();
    assert_eq!(ours.len(), CHECKPOINT_KEEP_PER_REPO);
    assert!(!ours.contains(&"cp000".to_string()) && !ours.contains(&"cp001".to_string()));
    let all = refs(&dir);
    assert!(
        !all.iter()
            .any(|r| r.contains("/dA/cp000/") || r.contains("/dA/ghost/")),
        "dropped and orphan refs removed"
    );
    assert_eq!(
        all.iter().filter(|r| r.contains("/dB/")).count(),
        2,
        "another data dir's refs untouched"
    );
    assert_eq!(
        store.records.lock().unwrap().len(),
        CHECKPOINT_KEEP_PER_REPO
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn contract_checkpoint_persist_positive_old_checkpoints_expire() {
    let dir = repo("expire");
    let store = MemStore::new("dA");
    {
        let mut ledger = store.ledger();
        ledger
            .capture_scoped_checkpoint(&dir, "old", 1, "ws::thr")
            .unwrap();
    }
    {
        let mut recs = store.records.lock().unwrap();
        let mut h: CheckpointHandle = serde_json::from_str(&recs["old"]).unwrap();
        h.captured_at_ms = 1;
        recs.insert("old".to_string(), serde_json::to_string(&h).unwrap());
    }
    let mut ledger = store.ledger();
    ledger
        .capture_scoped_checkpoint(&dir, "new", 2, "ws::thr")
        .unwrap();
    let ids: Vec<String> = ledger
        .list_checkpoints()
        .into_iter()
        .map(|c| c.checkpoint_id)
        .collect();
    assert_eq!(ids, vec!["new".to_string()]);
    assert!(!refs(&dir).iter().any(|r| r.contains("/old/")));
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn contract_checkpoint_persist_positive_thread_delete_removes_records_and_shared_worktree_refs() {
    let dir = repo("scope");
    let wt = dir.with_extension("wt");
    let _ = fs::remove_dir_all(&wt);
    git(
        &dir,
        &["worktree", "add", "-q", wt.to_str().unwrap(), "-b", "side"],
    );
    let store = MemStore::new("dA");
    let mut ledger = store.ledger();
    ledger
        .capture_scoped_checkpoint(&wt, "in-wt", 1, "ws::gone")
        .unwrap();
    ledger
        .capture_scoped_checkpoint(&dir, "keep", 2, "ws::stays")
        .unwrap();
    assert!(
        refs(&dir).iter().any(|r| r.contains("/in-wt/")),
        "worktree refs are shared with the main repository"
    );
    assert_eq!(ledger.forget_scope("ws::gone"), 1);
    assert!(!refs(&dir).iter().any(|r| r.contains("/in-wt/")));
    assert!(!refs(&wt).iter().any(|r| r.contains("/in-wt/")));
    assert!(refs(&dir).iter().any(|r| r.contains("/keep/")));
    assert!(store.record("in-wt").is_none() && store.record("keep").is_some());
    git(
        &dir,
        &["worktree", "remove", "--force", wt.to_str().unwrap()],
    );
    let _ = fs::remove_dir_all(&dir);
}

fn exists(dir: &Path, oid: &str) -> bool {
    Command::new("git")
        .args(["cat-file", "-e", oid])
        .current_dir(dir)
        .status()
        .unwrap()
        .success()
}

#[test]
fn contract_checkpoint_persist_negative_failed_dialogue_rollback_leaves_no_trace() {
    let dir = repo("p1");
    let st = MemStore::new("d1");
    let mut l = st.ledger();
    turn(&mut l, &dir, "cp-1", 1, || {
        fs::write(dir.join("a.rs"), "model\n").unwrap()
    });
    let r = l.undo_checkpoint_once(&dir, "cp-1", |_| Err("busy".into()));
    assert_eq!(r, Err(GitUndoError::DialogueRollbackMustPrecedeFileRestore));
    assert_eq!(read(&dir, "a.rs").as_deref(), Some("model\n"));
    let rec = st.record("cp-1").unwrap();
    assert_eq!(rec.undo_state, "", "state is cleared on disk too");
    assert!(!rec.consumed && rec.pending_paths.is_empty() && rec.pre_undo_oid.is_empty());
    assert!(
        !refs(&dir).iter().any(|r| r.contains("/pre_undo")),
        "the pre-undo ref pinned for the failed attempt is gone"
    );
    let mut l2 = st.ledger();
    assert!(l2.undo_checkpoint_once(&dir, "cp-1", |_| Ok(())).is_ok());
    assert_eq!(read(&dir, "a.rs").as_deref(), Some("a0\n"));
}

#[test]
fn contract_checkpoint_persist_positive_interrupted_record_says_whether_dialogue_was_rolled_back() {
    let dir = repo("phase");
    let st = MemStore::new("dP");
    let mut l = st.ledger();
    turn(&mut l, &dir, "cp-1", 1, || {
        fs::write(dir.join("a.rs"), "model\n").unwrap()
    });
    // Crash inside the dialogue rollback: it may or may not have happened.
    let st2 = st.clone();
    let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _ = l.undo_checkpoint_once(&dir, "cp-1", |_| panic!("killed"));
    }));
    assert!(caught.is_err());
    let rec = st2.record("cp-1").unwrap();
    assert_eq!(rec.undo_state, "in_progress");
    assert!(
        !rec.dialogue_rolled_back,
        "not confirmed, so only \"maybe\""
    );
    let l2 = st2.ledger();
    let cp = l2.list_checkpoints().pop().unwrap();
    assert_eq!(cp.undo_state, "interrupted");
    assert!(!cp.dialogue_rolled_back);
    assert!(!cp.pre_undo_oid.is_empty() && exists(&dir, &cp.pre_undo_oid));
}

#[test]
fn contract_checkpoint_persist_negative_retry_after_partial_write_keeps_first_pre_undo() {
    use std::os::unix::fs::PermissionsExt;
    let dir = repo("p2");
    fs::create_dir_all(dir.join("z")).unwrap();
    fs::write(dir.join("z/b.rs"), "b0\n").unwrap();
    git(&dir, &["add", "-A"]);
    git(&dir, &["commit", "-qm", "two"]);
    let st = MemStore::new("d2");
    let mut l = st.ledger();
    l.capture_manual_checkpoint(&dir, "cp-m", 1, "ws::thr")
        .unwrap();
    fs::write(dir.join("a.rs"), "user edit\n").unwrap();
    fs::write(dir.join("z/b.rs"), "user edit b\n").unwrap();
    fs::set_permissions(dir.join("z"), fs::Permissions::from_mode(0o555)).unwrap();
    let r = l.undo_checkpoint_once(&dir, "cp-m", |_| Ok(()));
    assert!(
        r.is_err(),
        "the read-only folder makes the second file fail"
    );
    let first = st.record("cp-m").unwrap();
    assert_eq!(first.undo_state, "writing");
    assert!(first.dialogue_rolled_back);
    fs::set_permissions(dir.join("z"), fs::Permissions::from_mode(0o755)).unwrap();
    let r = l.undo_checkpoint_once(&dir, "cp-m", |_| Ok(()));
    assert!(r.is_ok(), "{r:?}");
    let second = st.record("cp-m").unwrap();
    assert_eq!(
        second.pre_undo_oid, first.pre_undo_oid,
        "the earliest pre-undo snapshot is kept"
    );
    git(&dir, &["reflog", "expire", "--expire=now", "--all"]);
    git(&dir, &["gc", "-q", "--prune=now"]);
    assert!(
        exists(&dir, &first.pre_undo_oid),
        "the user's edits survive gc"
    );
    let tree = git_out(&dir, &["ls-tree", "-r", &first.pre_undo_oid]);
    let blob = tree
        .lines()
        .find(|l| l.ends_with("\ta.rs"))
        .and_then(|l| l.split_whitespace().nth(2))
        .unwrap()
        .to_string();
    assert_eq!(git_out(&dir, &["cat-file", "-p", &blob]), "user edit\n");
}

#[test]
fn contract_checkpoint_persist_negative_retry_unions_pending_paths() {
    use std::os::unix::fs::PermissionsExt;
    let dir = repo("union");
    fs::create_dir_all(dir.join("z")).unwrap();
    fs::write(dir.join("z/b.rs"), "b0\n").unwrap();
    git(&dir, &["add", "-A"]);
    git(&dir, &["commit", "-qm", "two"]);
    let st = MemStore::new("dU");
    let mut l = st.ledger();
    l.capture_manual_checkpoint(&dir, "cp-m", 1, "ws::thr")
        .unwrap();
    fs::write(dir.join("a.rs"), "e\n").unwrap();
    fs::write(dir.join("z/b.rs"), "e\n").unwrap();
    fs::set_permissions(dir.join("z"), fs::Permissions::from_mode(0o555)).unwrap();
    let _ = l.undo_checkpoint_once(&dir, "cp-m", |_| Ok(()));
    // Before the retry the user puts a.rs back by hand, so the second plan only has z/b.rs.
    fs::set_permissions(dir.join("z"), fs::Permissions::from_mode(0o755)).unwrap();
    fs::write(dir.join("c.rs"), "x\n").unwrap();
    let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _ = l.undo_checkpoint_once(&dir, "cp-m", |_| panic!("killed"));
    }));
    assert!(caught.is_err());
    let rec = st.record("cp-m").unwrap();
    assert!(
        rec.pending_paths.contains(&"a.rs".to_string()),
        "{:?}",
        rec.pending_paths
    );
    assert!(
        rec.pending_paths.contains(&"z/b.rs".to_string()),
        "{:?}",
        rec.pending_paths
    );
    fs::set_permissions(dir.join("z"), fs::Permissions::from_mode(0o755)).unwrap();
}

#[test]
fn contract_checkpoint_persist_negative_second_server_never_sweeps_live_refs() {
    let dir = repo("p3");
    let st = MemStore::new("d3");
    let mut a = st.ledger();
    let mut b = st.ledger();
    turn(&mut a, &dir, "cp-a", 1, || {
        fs::write(dir.join("a.rs"), "model\n").unwrap()
    });
    let before = refs(&dir).iter().filter(|r| r.contains("cp-a")).count();
    turn(&mut b, &dir, "cp-b", 2, || {
        fs::write(dir.join("a.rs"), "model2\n").unwrap()
    });
    let left = refs(&dir).iter().filter(|r| r.contains("cp-a")).count();
    assert_eq!(left, before, "server B must not remove server A's refs");
    assert!(st.record("cp-a").unwrap().durable);
    // A store that cannot be read deletes nothing.
    git(
        &dir,
        &[
            "update-ref",
            &format!("{CHECKPOINT_REF_PREFIX}d3/ghost/tracked"),
            &st.record("cp-a").unwrap().tree_oid,
        ],
    );
    st.fail_load.store(true, Ordering::SeqCst);
    assert_eq!(a.sweep_orphans(&dir), 0);
    assert!(refs(&dir).iter().any(|r| r.contains("/ghost/")));
    st.fail_load.store(false, Ordering::SeqCst);
    assert_eq!(a.sweep_orphans(&dir), 1);
    assert!(!refs(&dir).iter().any(|r| r.contains("/ghost/")));
}

#[test]
fn contract_checkpoint_persist_negative_broken_record_keeps_its_refs_until_it_expires() {
    let dir = repo("p4");
    let st = MemStore::new("d4");
    let mut a = st.ledger();
    turn(&mut a, &dir, "cp-x", 1, || {
        fs::write(dir.join("a.rs"), "model\n").unwrap()
    });
    st.records
        .lock()
        .unwrap()
        .insert("cp-x".into(), "{broken".into());
    let mut b = st.ledger();
    turn(&mut b, &dir, "cp-y", 2, || {
        fs::write(dir.join("a.rs"), "m2\n").unwrap()
    });
    assert!(
        refs(&dir).iter().any(|r| r.contains("cp-x")),
        "a broken record still counts as known"
    );
    assert!(st.records.lock().unwrap().contains_key("cp-x"));
    // The broken record was last written long ago; the idle-repo checkpoint is older than the limit.
    st.stamps.lock().unwrap().insert("cp-x".into(), 1);
    let mut h = st.record("cp-y").unwrap();
    h.captured_at_ms = 1;
    st.records
        .lock()
        .unwrap()
        .insert("cp-y".into(), serde_json::to_string(&h).unwrap());
    let mut c = st.ledger();
    let cleanup = c.expire_stale(CHECKPOINT_KEEP_MS * 4);
    assert!(cleanup.run());
    assert!(c.list_checkpoints().is_empty());
    assert!(
        st.records.lock().unwrap().is_empty(),
        "both records are gone"
    );
    assert!(refs(&dir).is_empty(), "and their refs: {:?}", refs(&dir));
}

#[test]
fn contract_checkpoint_persist_positive_thread_delete_is_one_batch_of_git_calls() {
    let dir = repo("p5");
    let st = MemStore::new("d5");
    let mut a = st.ledger();
    for i in 0..12 {
        turn(&mut a, &dir, &format!("cp-{i}"), i, || {
            fs::write(dir.join("a.rs"), format!("m{i}\n")).unwrap()
        });
    }
    // One ref of the batch is already gone: the batch must still succeed.
    git(
        &dir,
        &[
            "update-ref",
            "-d",
            &format!("{CHECKPOINT_REF_PREFIX}d5/cp-3/after"),
        ],
    );
    let (n, cleanup) = a.forget_scope_deferred("ws::thr");
    assert_eq!(n, 12);
    assert!(
        st.records.lock().unwrap().is_empty(),
        "records go first, under the lock"
    );
    let before = git_calls_on_this_thread();
    assert!(cleanup.run());
    let calls = git_calls_on_this_thread() - before;
    assert!(
        calls <= 4,
        "one update-ref --stdin plus the sweep, not one per ref: {calls}"
    );
    assert!(refs(&dir).is_empty(), "{:?}", refs(&dir));
}

#[test]
fn contract_checkpoint_persist_positive_one_undo_marks_the_whole_chain_in_one_write() {
    let dir = repo("chain");
    let st = MemStore::new("dC");
    let mut l = st.ledger();
    turn(&mut l, &dir, "cp-1", 1, || {
        fs::write(dir.join("a.rs"), "m1\n").unwrap()
    });
    turn(&mut l, &dir, "cp-2", 2, || {
        fs::write(dir.join("a.rs"), "m2\n").unwrap()
    });
    st.batches.lock().unwrap().clear();
    l.undo_checkpoint_once(&dir, "cp-1", |_| Ok(())).unwrap();
    let batches = st.batches.lock().unwrap().clone();
    let done: Vec<&Vec<String>> = batches
        .iter()
        .filter(|b| b.iter().any(|x| x.ends_with("=done")))
        .collect();
    assert_eq!(done.len(), 1, "{batches:?}");
    assert_eq!(done[0].len(), 2, "{batches:?}");
    assert!(st.record("cp-1").unwrap().consumed && st.record("cp-2").unwrap().consumed);
}

#[test]
fn contract_checkpoint_persist_negative_similar_ids_never_share_refs() {
    assert_ne!(ref_id("a.b"), ref_id("a_b"));
    assert_eq!(ref_id("cp-1_x"), "cp-1_x");
    let dir = repo("ids");
    let st = MemStore::new("dI");
    let mut l = st.ledger();
    l.capture_manual_checkpoint(&dir, "a.b", 1, "ws::one")
        .unwrap();
    l.capture_manual_checkpoint(&dir, "a_b", 2, "ws::two")
        .unwrap();
    l.forget_scope("ws::one");
    let left = refs(&dir);
    assert!(left.iter().any(|r| r.contains("/a_b/")), "{left:?}");
    assert!(!left.iter().any(|r| r.contains("a_b~")), "{left:?}");
}

#[test]
fn contract_checkpoint_persist_positive_interrupted_file_goes_back_to_pre_undo() {
    let dir = repo("back");
    let st = MemStore::new("dB");
    let mut l = st.ledger();
    turn(&mut l, &dir, "cp-1", 1, || {
        fs::write(dir.join("a.rs"), "model\n").unwrap();
        fs::write(dir.join("n.rs"), "new\n").unwrap();
    });
    let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _ = l.undo_checkpoint_once(&dir, "cp-1", |_| panic!("killed"));
    }));
    assert!(caught.is_err());
    // Simulate a half-done write after the crash.
    fs::write(dir.join("a.rs"), "half\n").unwrap();
    let mut l2 = st.ledger();
    let oid = git_out(&dir, &["hash-object", "a.rs"]).trim().to_string();
    assert!(matches!(
        l2.restore_pre_undo_path(&dir, "cp-1", "a.rs", "stale"),
        Err(GitUndoError::ChangedSinceListed(_))
    ));
    l2.restore_pre_undo_path(&dir, "cp-1", "a.rs", &oid)
        .unwrap();
    assert_eq!(read(&dir, "a.rs").as_deref(), Some("model\n"));
    let rec = st.record("cp-1").unwrap();
    assert!(!rec.pending_paths.contains(&"a.rs".to_string()));
    assert!(
        matches!(
            l2.restore_pre_undo_path(&dir, "cp-1", "a.rs", &oid),
            Err(GitUndoError::UnknownCheckpoint(_))
        ),
        "a file not on the list is refused"
    );
}

#[test]
fn contract_checkpoint_persist_positive_batch_hashes_match_single_hashes() {
    let dir = repo("oids");
    fs::write(dir.join("b.rs"), "b\n").unwrap();
    std::os::unix::fs::symlink("a.rs", dir.join("ln")).unwrap();
    let rels: Vec<String> = ["a.rs", "b.rs", "ln", "missing"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let before = git_calls_on_this_thread();
    let batch = studio_workbench::git_undo::current_oids(&dir, &rels);
    assert!(
        git_calls_on_this_thread() - before <= 2,
        "regular files go in one call"
    );
    let single: Vec<String> = rels
        .iter()
        .map(|r| studio_workbench::git_undo::current_oid(&dir, r).unwrap())
        .collect();
    assert_eq!(batch, single);
    assert_eq!(batch[3], "");
}

#[test]
fn contract_checkpoint_persist_negative_undoing_a_later_turn_after_a_failed_chain_pins_its_own_snapshot(
) {
    use std::os::unix::fs::PermissionsExt;
    let dir = repo("member");
    fs::create_dir_all(dir.join("z")).unwrap();
    fs::write(dir.join("z/b.rs"), "b0\n").unwrap();
    git(&dir, &["add", "-A"]);
    git(&dir, &["commit", "-qm", "two"]);
    let st = MemStore::new("dM");
    let mut l = st.ledger();
    turn(&mut l, &dir, "cp1", 1, || {
        fs::write(dir.join("z/b.rs"), "b1\n").unwrap()
    });
    turn(&mut l, &dir, "cp2", 2, || {
        fs::write(dir.join("a.rs"), "a2\n").unwrap();
        fs::write(dir.join("z/b.rs"), "b2\n").unwrap();
    });
    fs::set_permissions(dir.join("z"), fs::Permissions::from_mode(0o555)).unwrap();
    assert!(l.undo_checkpoint_once(&dir, "cp1", |_| Ok(())).is_err());
    fs::set_permissions(dir.join("z"), fs::Permissions::from_mode(0o755)).unwrap();
    assert!(st.record("cp2").unwrap().pre_undo_oid.is_empty());

    l.undo_checkpoint_once(&dir, "cp2", |_| Ok(())).unwrap();
    let own = st.record("cp2").unwrap().pre_undo_oid;
    assert!(!own.is_empty());
    assert!(
        refs(&dir).iter().any(|r| r.contains("/cp2/pre_undo ")),
        "{:?}",
        refs(&dir)
    );
    git(&dir, &["gc", "-q", "--prune=now"]);
    assert!(exists(&dir, &own));
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn contract_checkpoint_persist_negative_a_half_stored_checkpoint_is_not_offered_after_restart() {
    let dir = repo("half");
    let st = MemStore::new("dH");
    {
        let mut l = st.ledger();
        turn(&mut l, &dir, "cp1", 1, || {
            fs::write(dir.join("a.rs"), "m\n").unwrap()
        });
    }
    let mut half = st.record("cp1").unwrap();
    half.durable = false;
    st.records
        .lock()
        .unwrap()
        .insert("cp1".into(), serde_json::to_string(&half).unwrap());
    let mut l = st.ledger();
    assert!(l.list_checkpoints().is_empty());
    assert!(st.record("cp1").is_none());
    assert_eq!(
        l.undo_checkpoint_once(&dir, "cp1", |_| Ok(())),
        Err(GitUndoError::UnknownCheckpoint("cp1".to_string()))
    );
    assert!(l.sweep_orphans(&dir) > 0);
    assert!(refs(&dir).is_empty());
    let _ = fs::remove_dir_all(&dir);
}
