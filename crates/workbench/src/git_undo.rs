use crate::repo_identity::Doubt;
use crate::safe_git::{git, stage};
use serde::{Deserialize, Serialize};
use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::ffi::OsStringExt;
use std::os::unix::fs::{symlink, OpenOptionsExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

static QUARANTINE_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckpointHandle {
    pub checkpoint_id: String,
    pub tree_oid: String,
    pub base_head_oid: String,
    pub tracked_paths: Vec<String>,
    pub dialogue_seq_at_capture: u64,
    #[serde(default)]
    pub repo_root: String,
    #[serde(default)]
    pub dialogue_scope: String,
    pub consumed: bool,
    // RATIONALE: C08 needs to know what the model itself wrote. These two trees include untracked files (temp index, add -A, .gitignore respected): one when the turn starts, one when it ends. An empty after-tree means no turn sealed this checkpoint (manual or older data).
    #[serde(default)]
    pub full_before_oid: String,
    #[serde(default)]
    pub full_after_oid: String,
    // RATIONALE: "manual" checkpoints (made by the user, or legacy callers) keep the whole-tree rollback; "turn" checkpoints always go through the C08 guard.
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub unrecorded_paths: Vec<String>,
    // RATIONALE: false means this checkpoint lives only in this run (its record or its protecting refs could not be written); the UI says it will not survive a restart.
    #[serde(default)]
    pub durable: bool,
    // RATIONALE: "" | "in_progress" | "done" | "interrupted". in_progress is written before any file is touched, so a crash mid-undo is seen after restart and never repeated or reported as success.
    #[serde(default)]
    pub undo_state: String,
    #[serde(default)]
    pub captured_at_ms: u64,
    // RATIONALE: written (and pinned) before an undo touches any file, so an interrupted undo can say what it was about to change and where the pre-undo content still is.
    #[serde(default)]
    pub pre_undo_oid: String,
    #[serde(default)]
    pub pending_paths: Vec<String>,
    // RATIONALE: set (and stored) only once the dialogue rollback has returned success; an interrupted undo without it says the dialogue "may" have been rolled back.
    #[serde(default)]
    pub dialogue_rolled_back: bool,
    // RATIONALE: true when pre_undo_oid is a full snapshot (untracked files included), so a path missing from it really did not exist before the undo.
    #[serde(default)]
    pub pre_undo_full: bool,
}

// RATIONALE: keeps restart-proof checkpoints bounded per repository; older ones lose their record and their protecting refs.
pub const CHECKPOINT_KEEP_PER_REPO: usize = 50;
pub const CHECKPOINT_KEEP_MS: u64 = 14 * 24 * 60 * 60 * 1000;
// Security invariant: the objects behind a checkpoint are kept alive only under this namespace, never under a branch or tag the user sees.
pub const CHECKPOINT_REF_PREFIX: &str = "refs/studio/checkpoints/";

// RATIONALE: one stored record: its id, when it was last written, and either the parsed handle or the reason it could not be parsed.
#[derive(Debug, Clone)]
pub struct StoredCheckpoint {
    pub id: String,
    pub updated_at_ms: u64,
    pub record: Result<CheckpointHandle, String>,
}

pub trait CheckpointStore: Send + Sync {
    // Security invariant: a stable tag for this Studio data directory; refs are namespaced by it so two data directories opening one repository never delete each other's refs.
    fn owner(&self) -> String;
    fn save(&self, handle: &CheckpointHandle) -> Result<(), String>;
    // RATIONALE: several checkpoints that change together (one undo consumes a whole chain) are written in one go, so a crash never leaves only some of them marked.
    fn save_all(&self, handles: &[CheckpointHandle]) -> Result<(), String> {
        for h in handles {
            self.save(h)?;
        }
        Ok(())
    }
    fn remove(&self, checkpoint_id: &str) -> Result<(), String>;
    fn load(&self) -> Result<Vec<StoredCheckpoint>, String>;
    // RATIONALE: the sweep after every new checkpoint needs only the ids; parsing every record (each lists all tracked files) would slow down turns in large repositories.
    fn ids(&self) -> Result<Vec<String>, String> {
        Ok(self.load()?.into_iter().map(|r| r.id).collect())
    }
}

pub const SNAPSHOT_MAX_FILE_BYTES: u64 = 8 * 1024 * 1024;
pub const SNAPSHOT_MAX_TOTAL_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeptFile {
    pub path: String,
    pub reason: String,
    pub current_oid: String,
    pub checkpoint_oid: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UndoReceipt {
    pub checkpoint_id: String,
    pub dialogue_rolled_back_first: bool,
    pub restored_files: usize,
    pub preserved_untracked_files: usize,
    #[serde(default)]
    pub pre_undo_tree_oid: String,
    #[serde(default)]
    pub removed_files: usize,
    #[serde(default)]
    pub kept_files: Vec<KeptFile>,
    #[serde(default)]
    pub guarded: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GitUndoError {
    ForeignGitLockPresent(PathBuf),
    StaleCheckpointAlreadyConsumed(String),
    UnknownCheckpoint(String),
    DialogueRollbackMustPrecedeFileRestore,
    CheckpointRepoMismatch {
        checkpoint_repo: String,
        requested_repo: String,
    },
    UnsafeRestoreTarget(String),
    GitCommandFailed(String),
    GitTimedOut(String),
    RepositoryInDoubt(Doubt),
    MergeTreeConflict(Vec<String>),
    ChangedSinceListed(String),
    CheckpointRecordCorrupt(String),
    CheckpointObjectsMissing(Vec<String>),
    CheckpointNotPersisted(String),
    CheckpointUndoInterrupted(String),
    ConcurrentLanePathOverlap {
        lane_a: String,
        lane_b: String,
        overlapping_paths: Vec<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergeTreePreflightResult {
    pub clean: bool,
    pub tree_oid: Option<String>,
    pub conflict_lines: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TreeEntry {
    pub mode: String,
    pub oid: String,
}

#[derive(Debug)]
pub(crate) enum RestoreContent {
    File { bytes: Vec<u8>, executable: bool },
    Symlink { target: Vec<u8> },
}

#[derive(Debug)]
struct RestoreStep {
    dest: PathBuf,
    content: RestoreContent,
}

#[derive(Default)]
pub struct WorkspaceCheckpointLedger {
    checkpoints: BTreeMap<String, CheckpointHandle>,
    planned_lanes: BTreeMap<String, BTreeSet<String>>,
    store: Option<Arc<dyn CheckpointStore>>,
    broken: BTreeMap<String, (String, u64)>,
    owner: String,
}

// RATIONALE: storage cleanup searches this text for attachment names, so the checkpoints themselves must be in it.
impl std::fmt::Debug for WorkspaceCheckpointLedger {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WorkspaceCheckpointLedger")
            .field("checkpoints", &self.checkpoints)
            .field("planned_lanes", &self.planned_lanes)
            .field("broken", &self.broken)
            .field("persistent", &self.store.is_some())
            .finish()
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn fnv64(raw: &str) -> u64 {
    raw.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
    })
}

// Security invariant: two different ids never share a ref name. Ids made only of [A-Za-z0-9_-] are used as they are; any other id is rewritten and gets a hash of the original, so "a.b" and "a_b" stay apart.
pub fn ref_id(raw: &str) -> String {
    let plain = !raw.is_empty()
        && raw
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    if plain {
        return raw.to_string();
    }
    let safe: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    format!("{safe}~{:016x}", fnv64(raw))
}

fn owner_prefix(owner: &str) -> String {
    let o = if owner.is_empty() { "run" } else { owner };
    format!("{CHECKPOINT_REF_PREFIX}{}/", ref_id(o))
}

fn checkpoint_ref(owner: &str, id: &str, part: &str) -> String {
    format!("{}{}/{part}", owner_prefix(owner), ref_id(id))
}

// RATIONALE: the ref that keeps the pre-undo snapshot alive; shown to the user as a way to get files back by hand.
pub fn pre_undo_ref(owner: &str, id: &str) -> String {
    checkpoint_ref(owner, id, "pre_undo")
}

const REF_PARTS: [&str; 4] = ["tracked", "before", "after", "pre_undo"];

// RATIONALE: the ref points straight at the tree object: no commit is made, so nothing shows in git log --all or history tools and no user identity is needed; the tree stays reachable through git gc.
fn pin_tree(
    repo_dir: &Path,
    owner: &str,
    id: &str,
    part: &str,
    tree: &str,
) -> Result<(), GitUndoError> {
    if tree.is_empty() {
        return Ok(());
    }
    run_git(
        repo_dir,
        &["update-ref", &checkpoint_ref(owner, id, part), tree],
        &[],
    )?;
    Ok(())
}

// RATIONALE: one `git update-ref --stdin` deletes every ref at once (deleting a ref that is already gone is not an error there). If the batch fails as a whole, each ref is tried on its own so one bad ref cannot keep the others alive. Returns false when any ref is left; the orphan sweep retries later.
fn delete_refs(repo_dir: &Path, names: &[String]) -> bool {
    if names.is_empty() {
        return true;
    }
    let mut input = String::new();
    for n in names {
        input.push_str("delete ");
        input.push_str(n);
        input.push('\n');
    }
    if run_git_stdin(repo_dir, &["update-ref", "--stdin"], input.as_bytes()).is_ok() {
        return true;
    }
    let mut ok = true;
    for n in names {
        if run_git(repo_dir, &["rev-parse", "-q", "--verify", n], &[]).is_ok()
            && run_git(repo_dir, &["update-ref", "-d", n], &[]).is_err()
        {
            ok = false;
        }
    }
    ok
}

fn refs_of(owner: &str, ids: &[String]) -> Vec<String> {
    ids.iter()
        .flat_map(|id| REF_PARTS.iter().map(move |p| checkpoint_ref(owner, id, p)))
        .collect()
}

// RATIONALE: ref deletion is git work that can take a while, so callers holding the ledger lock take this out and run it after letting go. Records are already gone when it exists.
#[must_use]
#[derive(Default)]
pub struct RefCleanup {
    owner: String,
    store: Option<Arc<dyn CheckpointStore>>,
    by_repo: BTreeMap<String, Vec<String>>,
    sweep: BTreeSet<String>,
}

impl std::fmt::Debug for RefCleanup {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RefCleanup")
            .field("by_repo", &self.by_repo)
            .field("sweep", &self.sweep)
            .finish()
    }
}

impl RefCleanup {
    pub fn is_empty(&self) -> bool {
        self.by_repo.is_empty() && self.sweep.is_empty()
    }

    // RATIONALE: returns false when some ref could not be removed (it is retried by a later sweep).
    pub fn run(self) -> bool {
        let mut ok = true;
        for (repo, ids) in &self.by_repo {
            ok &= delete_refs(Path::new(repo), &refs_of(&self.owner, ids));
        }
        if let Some(store) = self.store.as_ref() {
            for repo in &self.sweep {
                sweep_repo(Path::new(repo), &self.owner, store.as_ref());
            }
        }
        ok
    }
}

// CONCURRENCY: the refs are listed first and the record ids are read afresh from the store afterwards. A checkpoint always has its record written before its refs, so any ref in the list either has a record by then or is a real orphan; this holds across several servers sharing one data directory. If the store cannot be read nothing is deleted.
fn sweep_repo(repo_dir: &Path, owner: &str, store: &dyn CheckpointStore) -> usize {
    let prefix = owner_prefix(owner);
    let Ok(list) = run_git(
        repo_dir,
        &["for-each-ref", "--format=%(refname)", &prefix],
        &[],
    ) else {
        return 0;
    };
    if list.trim().is_empty() {
        return 0;
    }
    let Ok(ids) = store.ids() else {
        return 0;
    };
    let known: BTreeSet<String> = ids.iter().map(|id| ref_id(id)).collect();
    let doomed: Vec<String> = list
        .lines()
        .filter(|name| {
            name.strip_prefix(&prefix)
                .and_then(|rest| rest.split('/').next())
                .is_some_and(|id| !known.contains(id))
        })
        .map(str::to_string)
        .collect();
    if delete_refs(repo_dir, &doomed) {
        doomed.len()
    } else {
        0
    }
}

fn object_exists(repo_dir: &Path, oid: &str) -> bool {
    run_git(repo_dir, &["cat-file", "-e", oid], &[]).is_ok()
}

impl WorkspaceCheckpointLedger {
    // RATIONALE: Rebuilds the ledger after a restart. A record that cannot be parsed is kept as "broken" so undo can refuse it by name; an undo that was in progress is marked interrupted and can never run again.
    pub fn with_store(store: Box<dyn CheckpointStore>) -> Result<Self, String> {
        let store: Arc<dyn CheckpointStore> = Arc::from(store);
        let mut ledger = Self::default();
        let mut changed = Vec::new();
        for row in store.load()? {
            match row.record {
                // CRASH-RECOVERY: a record is written before its refs exist and marked durable afterwards. One that never got there may lack protected objects, and its later changes were never stored, so it is dropped instead of being offered.
                Ok(h) if !h.durable => {
                    let _ = store.remove(&row.id);
                }
                Ok(mut h) => {
                    if h.undo_state == "in_progress" || h.undo_state == "writing" {
                        h.consumed = true;
                        h.undo_state = "interrupted".to_string();
                        changed.push(h.clone());
                    }
                    ledger.checkpoints.insert(row.id, h);
                }
                Err(why) => {
                    ledger.broken.insert(row.id, (why, row.updated_at_ms));
                }
            }
        }
        let _ = store.save_all(&changed);
        ledger.owner = store.owner();
        ledger.store = Some(store);
        Ok(ledger)
    }

    pub fn owner(&self) -> &str {
        &self.owner
    }

    // RATIONALE: age-based retention that does not wait for a new checkpoint in the same repository: run once in the background after start. Records (fast) are removed here under the caller's lock; the git work is returned for the caller to run after letting go. A broken record expires by when it was last written.
    pub fn expire_stale(&mut self, now: u64) -> RefCleanup {
        let old = |at: u64| at > 0 && now.saturating_sub(at) > CHECKPOINT_KEEP_MS;
        let ids: Vec<String> = self
            .checkpoints
            .values()
            .filter(|c| old(c.captured_at_ms))
            .map(|c| c.checkpoint_id.clone())
            .collect();
        let mut cleanup = self.forget_deferred(&ids);
        let broken: Vec<String> = self
            .broken
            .iter()
            .filter(|(_, (_, at))| old(*at))
            .map(|(id, _)| id.clone())
            .collect();
        for id in broken {
            if let Some(store) = self.store.as_ref() {
                if store.remove(&id).is_ok() {
                    self.broken.remove(&id);
                }
            }
        }
        cleanup
            .sweep
            .extend(self.checkpoints.values().map(|c| c.repo_root.clone()));
        cleanup.sweep.extend(cleanup.by_repo.keys().cloned());
        cleanup
    }

    pub fn is_persistent(&self) -> bool {
        self.store.is_some()
    }

    // RATIONALE: Writes one checkpoint through to the store. Returns whether it is now restart-proof.
    fn persist(&mut self, id: &str) -> bool {
        let Some(store) = self.store.as_ref() else {
            return false;
        };
        let Some(h) = self.checkpoints.get_mut(id) else {
            return false;
        };
        let was = h.durable;
        h.durable = true;
        if store.save(h).is_ok() {
            return true;
        }
        h.durable = false;
        // RATIONALE: A failed write leaves any earlier record behind; it is removed so a restart never trusts a stale copy.
        if was {
            let _ = store.remove(id);
        }
        false
    }

    // RATIONALE: the record goes first, then the refs. A crash in between leaves refs without a record, which sweep_orphans removes; never a record whose objects are gone.
    fn forget(&mut self, id: &str) -> bool {
        let known = self.checkpoints.contains_key(id);
        let _ = self.forget_deferred(&[id.to_string()]).run();
        known
    }

    // RATIONALE: drops the records now and hands back the ref deletion, so it can run without the ledger lock.
    pub fn forget_deferred(&mut self, ids: &[String]) -> RefCleanup {
        let mut cleanup = RefCleanup {
            owner: self.owner.clone(),
            store: self.store.clone(),
            ..RefCleanup::default()
        };
        for id in ids {
            let Some(h) = self.checkpoints.remove(id) else {
                continue;
            };
            if let Some(store) = self.store.as_ref() {
                let _ = store.remove(id);
            }
            if self.store.is_some() {
                cleanup
                    .by_repo
                    .entry(h.repo_root.clone())
                    .or_default()
                    .push(id.clone());
            }
        }
        cleanup
    }

    // RATIONALE: Removes this data directory's refs that no longer have a record (a crash, or a ref that could not be deleted earlier). Refs of other data directories are never touched.
    pub fn sweep_orphans(&self, repo_dir: &Path) -> usize {
        match self.store.as_ref() {
            Some(store) => sweep_repo(repo_dir, &self.owner, store.as_ref()),
            None => 0,
        }
    }

    // RATIONALE: deleting a thread deletes its checkpoints and their refs, so nothing it captured outlives it.
    pub fn forget_scope(&mut self, dialogue_scope: &str) -> usize {
        let (n, cleanup) = self.forget_scope_deferred(dialogue_scope);
        let _ = cleanup.run();
        n
    }

    pub fn forget_scope_deferred(&mut self, dialogue_scope: &str) -> (usize, RefCleanup) {
        let ids: Vec<String> = self
            .checkpoints
            .values()
            .filter(|c| c.dialogue_scope == dialogue_scope)
            .map(|c| c.checkpoint_id.clone())
            .collect();
        (ids.len(), self.forget_deferred(&ids))
    }

    // RATIONALE: bounded retention: at most CHECKPOINT_KEEP_PER_REPO per repository and nothing older than CHECKPOINT_KEEP_MS; the newest one is never pruned.
    fn prune(&mut self, repo_root: &str, keep_id: &str) {
        let now = now_ms();
        let mut mine: Vec<(u64, String)> = self
            .checkpoints
            .values()
            .filter(|c| c.repo_root == repo_root && c.checkpoint_id != keep_id)
            .map(|c| (c.captured_at_ms, c.checkpoint_id.clone()))
            .collect();
        mine.sort();
        let excess = (mine.len() + 1).saturating_sub(CHECKPOINT_KEEP_PER_REPO);
        let mut drop: Vec<String> = mine.iter().take(excess).map(|(_, id)| id.clone()).collect();
        drop.extend(
            mine.iter()
                .filter(|(at, _)| *at > 0 && now.saturating_sub(*at) > CHECKPOINT_KEEP_MS)
                .map(|(_, id)| id.clone()),
        );
        drop.sort();
        drop.dedup();
        let mut cleanup = self.forget_deferred(&drop);
        cleanup.sweep.insert(repo_root.to_string());
        let _ = cleanup.run();
    }

    // RATIONALE: Everything a restarted undo needs must still exist before anything is touched.
    fn verify_objects(&self, repo_dir: &Path, ids: &[String]) -> Result<(), GitUndoError> {
        let mut missing = Vec::new();
        for id in ids {
            let Some(c) = self.checkpoints.get(id) else {
                continue;
            };
            for oid in [&c.tree_oid, &c.full_before_oid, &c.full_after_oid] {
                if !oid.is_empty() && !object_exists(repo_dir, oid) {
                    missing.push(format!("{id}:{oid}"));
                }
            }
        }
        if missing.is_empty() {
            Ok(())
        } else {
            Err(GitUndoError::CheckpointObjectsMissing(missing))
        }
    }

    pub fn register_planned_lane(
        &mut self,
        lane_id: impl Into<String>,
        planned_paths: &[String],
    ) -> Result<(), GitUndoError> {
        let new_lane = lane_id.into();
        let new_set: BTreeSet<String> = planned_paths
            .iter()
            .map(|p| p.trim_start_matches("./").to_string())
            .collect();

        for (existing_lane, existing_paths) in &self.planned_lanes {
            if existing_lane == &new_lane {
                continue;
            }
            let overlap: Vec<String> = new_set
                .iter()
                .filter(|path| {
                    existing_paths
                        .iter()
                        .any(|other| paths_overlap(path, other))
                })
                .cloned()
                .collect();
            if !overlap.is_empty() {
                return Err(GitUndoError::ConcurrentLanePathOverlap {
                    lane_a: existing_lane.clone(),
                    lane_b: new_lane,
                    overlapping_paths: overlap,
                });
            }
        }
        self.planned_lanes.insert(new_lane, new_set);
        Ok(())
    }

    pub fn release_lane(&mut self, lane_id: &str) {
        self.planned_lanes.remove(lane_id);
    }

    pub fn list_checkpoints(&self) -> Vec<CheckpointHandle> {
        self.checkpoints.values().cloned().collect()
    }

    pub fn discard_checkpoint(&mut self, checkpoint_id: &str) -> bool {
        self.forget(checkpoint_id)
    }

    pub fn capture_quarantined_checkpoint(
        &mut self,
        repo_dir: &Path,
        checkpoint_id: impl Into<String>,
        dialogue_seq_at_capture: u64,
    ) -> Result<CheckpointHandle, GitUndoError> {
        self.capture_with_kind(
            repo_dir,
            checkpoint_id,
            dialogue_seq_at_capture,
            "",
            "manual",
        )
    }

    pub fn capture_manual_checkpoint(
        &mut self,
        repo_dir: &Path,
        checkpoint_id: impl Into<String>,
        dialogue_seq_at_capture: u64,
        dialogue_scope: impl Into<String>,
    ) -> Result<CheckpointHandle, GitUndoError> {
        self.capture_with_kind(
            repo_dir,
            checkpoint_id,
            dialogue_seq_at_capture,
            dialogue_scope,
            "manual",
        )
    }

    pub fn capture_scoped_checkpoint(
        &mut self,
        repo_dir: &Path,
        checkpoint_id: impl Into<String>,
        dialogue_seq_at_capture: u64,
        dialogue_scope: impl Into<String>,
    ) -> Result<CheckpointHandle, GitUndoError> {
        self.capture_with_kind(
            repo_dir,
            checkpoint_id,
            dialogue_seq_at_capture,
            dialogue_scope,
            "turn",
        )
    }

    fn capture_with_kind(
        &mut self,
        repo_dir: &Path,
        checkpoint_id: impl Into<String>,
        dialogue_seq_at_capture: u64,
        dialogue_scope: impl Into<String>,
        kind: &str,
    ) -> Result<CheckpointHandle, GitUndoError> {
        assert_no_foreign_git_lock(repo_dir)?;
        let cp_id = checkpoint_id.into();
        let base_head_oid = run_git(repo_dir, &["rev-parse", "HEAD"], &[])?;
        let tree_oid = snapshot_tracked_tree(repo_dir)?;
        // RATIONALE: a failed full snapshot does not block the turn; it leaves the checkpoint without a record, which undo treats as "cannot tell", never as permission to overwrite.
        let (full_before_oid, unrecorded_paths) = snapshot_full_tree(repo_dir).unwrap_or_default();
        let tracked_paths = list_tree_entries(repo_dir, &tree_oid)?
            .into_keys()
            .collect();

        let handle = CheckpointHandle {
            checkpoint_id: cp_id.clone(),
            tree_oid,
            base_head_oid,
            tracked_paths,
            dialogue_seq_at_capture,
            repo_root: canonical_repo_root(repo_dir)?,
            dialogue_scope: dialogue_scope.into(),
            consumed: false,
            full_before_oid,
            full_after_oid: String::new(),
            kind: kind.to_string(),
            unrecorded_paths,
            durable: false,
            undo_state: String::new(),
            captured_at_ms: now_ms(),
            pre_undo_oid: String::new(),
            pending_paths: Vec::new(),
            dialogue_rolled_back: false,
            pre_undo_full: false,
        };
        let root = handle.repo_root.clone();
        self.checkpoints.insert(cp_id.clone(), handle);
        // RATIONALE: a checkpoint is restart-proof only if both its objects are pinned and its record is stored; either failing leaves it usable for this run only.
        let owner = self.owner.clone();
        // RATIONALE: Without a store nothing survives a restart, so nothing is written into the user's repository either.
        // CONCURRENCY: the record is written before any ref exists, so a sweep (here or in another server sharing this data directory) never sees these refs without a record.
        let recorded = self
            .store
            .as_ref()
            .is_some_and(|st| st.save(&self.checkpoints[&cp_id]).is_ok());
        let pinned = recorded
            && pin_tree(
                repo_dir,
                &owner,
                &cp_id,
                "tracked",
                &self.checkpoints[&cp_id].tree_oid,
            )
            .and_then(|()| {
                pin_tree(
                    repo_dir,
                    &owner,
                    &cp_id,
                    "before",
                    &self.checkpoints[&cp_id].full_before_oid,
                )
            })
            .is_ok();
        if pinned {
            self.persist(&cp_id);
        } else if recorded {
            if let Some(st) = self.store.as_ref() {
                let _ = st.remove(&cp_id);
            }
        }
        self.prune(&root, &cp_id);
        Ok(self.checkpoints[&cp_id].clone())
    }

    // RATIONALE: before any file is written the pre-undo tree is pinned and the record says "in progress" with the files it will touch; if that cannot be stored the undo does not start, because a crash would then be invisible after restart. If an earlier attempt in this run did not finish, its pre-undo snapshot is the user's real content and is kept; the new file list is added to the old one.
    fn begin_undo(
        &mut self,
        repo_dir: &Path,
        checkpoint_id: &str,
        chain: &[String],
        pre_undo_oid: &str,
        pre_undo_full: bool,
        paths: Vec<String>,
    ) -> Result<UndoBackup, GitUndoError> {
        let owner = self.owner.clone();
        let persistent = self.store.is_some();
        let Some(cp) = self.checkpoints.get(checkpoint_id) else {
            return Err(GitUndoError::UnknownCheckpoint(checkpoint_id.to_string()));
        };
        let durable = cp.durable;
        let unfinished = cp.undo_state == "in_progress" || cp.undo_state == "writing";
        let mut ids: Vec<String> = chain.to_vec();
        if !ids.iter().any(|i| i == checkpoint_id) {
            ids.push(checkpoint_id.to_string());
        }
        let backup = UndoBackup {
            before: ids
                .iter()
                .filter_map(|i| self.checkpoints.get(i).cloned())
                .collect(),
            // RATIONALE: an earlier checkpoint's unfinished undo marks this one too, but keeps the pre-undo snapshot itself; undoing this one next still needs its own.
            pinned_new: persistent && durable && (!unfinished || cp.pre_undo_oid.is_empty()),
        };
        if backup.pinned_new {
            pin_tree(repo_dir, &owner, checkpoint_id, "pre_undo", pre_undo_oid)
                .map_err(|_| GitUndoError::CheckpointNotPersisted(checkpoint_id.to_string()))?;
        }
        for id in &ids {
            if let Some(c) = self.checkpoints.get_mut(id) {
                if c.undo_state != "writing" {
                    c.undo_state = "in_progress".to_string();
                }
            }
        }
        if let Some(cp) = self.checkpoints.get_mut(checkpoint_id) {
            if unfinished && !cp.pre_undo_oid.is_empty() {
                let mut all: BTreeSet<String> = cp.pending_paths.drain(..).collect();
                all.extend(paths);
                cp.pending_paths = all.into_iter().collect();
            } else {
                cp.pre_undo_oid = pre_undo_oid.to_string();
                cp.pre_undo_full = pre_undo_full;
                cp.pending_paths = paths;
            }
        }
        if persistent && durable && !self.save_ids(&ids) {
            self.abort_undo(repo_dir, checkpoint_id, backup);
            return Err(GitUndoError::CheckpointNotPersisted(
                checkpoint_id.to_string(),
            ));
        }
        Ok(backup)
    }

    fn save_ids(&mut self, ids: &[String]) -> bool {
        let Some(store) = self.store.as_ref() else {
            return false;
        };
        let handles: Vec<CheckpointHandle> = ids
            .iter()
            .filter_map(|i| self.checkpoints.get(i))
            .filter(|c| c.durable)
            .cloned()
            .collect();
        store.save_all(&handles).is_ok()
    }

    // RATIONALE: the dialogue rollback failed, so no file was touched: everything goes back to how it was before this attempt, on disk too, and a pre-undo ref pinned only for this attempt is removed.
    fn abort_undo(&mut self, repo_dir: &Path, checkpoint_id: &str, backup: UndoBackup) {
        let ids: Vec<String> = backup
            .before
            .iter()
            .map(|c| c.checkpoint_id.clone())
            .collect();
        for old in backup.before {
            self.checkpoints.insert(old.checkpoint_id.clone(), old);
        }
        if backup.pinned_new {
            let pre_empty = self
                .checkpoints
                .get(checkpoint_id)
                .is_none_or(|c| c.pre_undo_oid.is_empty());
            if pre_empty {
                let _ = delete_refs(repo_dir, &[pre_undo_ref(&self.owner, checkpoint_id)]);
            }
        }
        if self.store.is_some() {
            self.save_ids(&ids);
        }
    }

    // RATIONALE: the dialogue is now really rolled back; that fact is stored before any file is written, so an interruption from here on can say so without hedging.
    fn dialogue_done(&mut self, checkpoint_id: &str, chain: &[String]) {
        let mut ids = chain.to_vec();
        ids.push(checkpoint_id.to_string());
        for id in &ids {
            if let Some(c) = self.checkpoints.get_mut(id) {
                c.undo_state = "writing".to_string();
                c.dialogue_rolled_back = true;
            }
        }
        if self.store.is_some() {
            self.save_ids(&ids);
        }
    }

    // RATIONALE: consumed checkpoints keep their refs: "restore this file too" still reads their snapshots. Refs go only when retention drops the checkpoint. Every checkpoint of one undo is marked in a single store write.
    fn finish_undo(&mut self, ids: &[String]) {
        for id in ids {
            if let Some(cp) = self.checkpoints.get_mut(id) {
                cp.consumed = true;
                cp.undo_state = "done".to_string();
                cp.pending_paths.clear();
            }
        }
        if self.store.is_some() {
            self.save_ids(ids);
        }
    }

    pub fn undo_checkpoint_once<F>(
        &mut self,
        repo_dir: &Path,
        checkpoint_id: &str,
        rollback_dialogue_first: F,
    ) -> Result<UndoReceipt, GitUndoError>
    where
        F: FnOnce(u64) -> Result<(), String>,
    {
        assert_no_foreign_git_lock(repo_dir)?;
        if let Some((why, _)) = self.broken.get(checkpoint_id) {
            return Err(GitUndoError::CheckpointRecordCorrupt(format!(
                "{checkpoint_id}:{why}"
            )));
        }
        let cp = self
            .checkpoints
            .get_mut(checkpoint_id)
            .ok_or_else(|| GitUndoError::UnknownCheckpoint(checkpoint_id.to_string()))?;
        if cp.undo_state == "interrupted" {
            return Err(GitUndoError::CheckpointUndoInterrupted(
                checkpoint_id.to_string(),
            ));
        }
        if cp.consumed {
            return Err(GitUndoError::StaleCheckpointAlreadyConsumed(
                checkpoint_id.to_string(),
            ));
        }

        let requested_repo = canonical_repo_root(repo_dir)?;
        if cp.repo_root != requested_repo {
            return Err(GitUndoError::CheckpointRepoMismatch {
                checkpoint_repo: cp.repo_root.clone(),
                requested_repo,
            });
        }

        let cp_seq = cp.dialogue_seq_at_capture;
        let cp_scope = cp.dialogue_scope.clone();
        let cp_before = cp.full_before_oid.clone();
        let cp_tree = cp.tree_oid.clone();
        let cp_manual = cp.kind != "turn";
        let cp_unrecorded = cp.unrecorded_paths.clone();
        let mut chain: Vec<&CheckpointHandle> = self
            .checkpoints
            .values()
            // RATIONALE: a turn that was already undone is no longer in the files, so it must not count as the latest state.
            .filter(|c| {
                c.kind == "turn"
                    && !c.consumed
                    && c.dialogue_scope == cp_scope
                    && c.repo_root == requested_repo
                    && c.dialogue_seq_at_capture >= cp_seq
            })
            .collect();
        chain.sort_by(|a, b| {
            (a.dialogue_seq_at_capture, &a.checkpoint_id)
                .cmp(&(b.dialogue_seq_at_capture, &b.checkpoint_id))
        });
        if !(cp_manual && chain.is_empty()) {
            let known = !cp_before.is_empty()
                && chain
                    .iter()
                    .all(|c| !c.full_before_oid.is_empty() && !c.full_after_oid.is_empty());
            let chain_trees: Vec<(String, String)> = chain
                .iter()
                .map(|c| (c.full_before_oid.clone(), c.full_after_oid.clone()))
                .collect();
            let rolled_back: Vec<String> = chain.iter().map(|c| c.checkpoint_id.clone()).collect();
            let mut needed = rolled_back.clone();
            needed.push(checkpoint_id.to_string());
            self.verify_objects(repo_dir, &needed)?;
            let mut unrecorded: BTreeSet<String> = cp_unrecorded.into_iter().collect();
            for c in &chain {
                unrecorded.extend(c.unrecorded_paths.iter().cloned());
            }
            let start = if cp_before.is_empty() {
                cp_tree.clone()
            } else {
                cp_before.clone()
            };
            let receipt = self.undo_guarded(
                repo_dir,
                checkpoint_id,
                &rolled_back,
                &GuardInputs {
                    start_tree: &start,
                    chain: &chain_trees,
                    known,
                    unrecorded,
                },
                cp_seq,
                rollback_dialogue_first,
            )?;
            let mut all = rolled_back;
            if !all.iter().any(|i| i == checkpoint_id) {
                all.push(checkpoint_id.to_string());
            }
            self.finish_undo(&all);
            return Ok(receipt);
        }
        self.verify_objects(repo_dir, &[checkpoint_id.to_string()])?;
        let untracked_before = list_untracked_files(repo_dir)?;
        let pre_undo_tree_oid = snapshot_tracked_tree(repo_dir)?;
        let steps = plan_restore(repo_dir, &cp_tree, &pre_undo_tree_oid)?;
        let paths = steps
            .iter()
            .map(|st| {
                st.dest
                    .strip_prefix(repo_dir)
                    .unwrap_or(&st.dest)
                    .display()
                    .to_string()
            })
            .collect();
        let backup = self.begin_undo(
            repo_dir,
            checkpoint_id,
            &[],
            &pre_undo_tree_oid,
            false,
            paths,
        )?;

        // RATIONALE: CORE-03 rolls dialogue back before files, so every fallible check must finish above.
        if rollback_dialogue_first(cp_seq).is_err() {
            self.abort_undo(repo_dir, checkpoint_id, backup);
            return Err(GitUndoError::DialogueRollbackMustPrecedeFileRestore);
        }
        self.dialogue_done(checkpoint_id, &[]);

        for step in &steps {
            apply_restore_step(step)?;
        }
        self.finish_undo(&[checkpoint_id.to_string()]);

        let preserved_untracked = untracked_before
            .iter()
            .filter(|rel| fs::symlink_metadata(repo_dir.join(rel)).is_ok())
            .count();

        Ok(UndoReceipt {
            checkpoint_id: checkpoint_id.to_string(),
            dialogue_rolled_back_first: true,
            restored_files: steps.len(),
            preserved_untracked_files: preserved_untracked,
            pre_undo_tree_oid,
            removed_files: 0,
            kept_files: Vec::new(),
            guarded: false,
        })
    }

    // RATIONALE: records what the workspace looked like when the turn that captured this checkpoint ended; only sealed checkpoints let undo tell the model's edits from anyone else's.
    pub fn seal_checkpoint(
        &mut self,
        repo_dir: &Path,
        checkpoint_id: &str,
    ) -> Result<(), GitUndoError> {
        let snap = snapshot_full_tree(repo_dir);
        let cp = self
            .checkpoints
            .get_mut(checkpoint_id)
            .ok_or_else(|| GitUndoError::UnknownCheckpoint(checkpoint_id.to_string()))?;
        let (after, skipped) = snap?;
        cp.full_after_oid = after.clone();
        cp.unrecorded_paths.extend(skipped);
        cp.unrecorded_paths.sort();
        cp.unrecorded_paths.dedup();
        let was_durable = cp.durable;
        let owner = self.owner.clone();
        if !was_durable {
            return Ok(());
        }
        if pin_tree(repo_dir, &owner, checkpoint_id, "after", &after).is_ok() {
            self.persist(checkpoint_id);
        } else if let Some(cp) = self.checkpoints.get_mut(checkpoint_id) {
            cp.durable = false;
            if let Some(store) = self.store.as_ref() {
                let _ = store.remove(checkpoint_id);
            }
        }
        Ok(())
    }

    fn undo_guarded<F>(
        &mut self,
        repo_dir: &Path,
        checkpoint_id: &str,
        chain_ids: &[String],
        inputs: &GuardInputs<'_>,
        cp_seq: u64,
        rollback_dialogue_first: F,
    ) -> Result<UndoReceipt, GitUndoError>
    where
        F: FnOnce(u64) -> Result<(), String>,
    {
        // RATIONALE: without a picture of the workspace right now nothing can be compared, so undo stops here, before the dialogue is touched.
        let (pre_undo_tree_oid, skipped_now) = snapshot_full_tree(repo_dir)?;
        let start = list_tree_entries(repo_dir, inputs.start_tree)?;
        let current = list_tree_entries(repo_dir, &pre_undo_tree_oid)?;
        let mut unrecorded = inputs.unrecorded.clone();
        unrecorded.extend(skipped_now);
        let plan = if inputs.known {
            let mut trees = Vec::new();
            for (before, after) in inputs.chain {
                trees.push((
                    list_tree_entries(repo_dir, before)?,
                    list_tree_entries(repo_dir, after)?,
                ));
            }
            plan_guarded(&start, &trees, &current, &unrecorded)
        } else {
            plan_unknown(&start, &current, &unrecorded)
        };
        let mut prepared = Vec::new();
        let folder = folder_in_repository(repo_dir)?;
        for step in &plan.restore {
            let dest = safe_restore_target(repo_dir, &step.path)?;
            let content = match &step.target {
                Some(entry) => Some(load_restore_content(repo_dir, &folder, &step.path, entry)?),
                None => None,
            };
            prepared.push((step, dest, content));
        }
        let paths = plan.restore.iter().map(|st| st.path.clone()).collect();
        let backup = self.begin_undo(
            repo_dir,
            checkpoint_id,
            chain_ids,
            &pre_undo_tree_oid,
            true,
            paths,
        )?;

        // RATIONALE: CORE-03 rolls dialogue back before files, so every fallible check must finish above.
        if rollback_dialogue_first(cp_seq).is_err() {
            self.abort_undo(repo_dir, checkpoint_id, backup);
            return Err(GitUndoError::DialogueRollbackMustPrecedeFileRestore);
        }
        self.dialogue_done(checkpoint_id, chain_ids);

        let mut kept = plan.kept;
        let (mut restored, mut removed) = (0usize, 0usize);
        for (step, dest, content) in prepared {
            // CONCURRENCY: the file is hashed again right before writing; if anyone touched it after planning it is kept, never overwritten.
            if current_entry(repo_dir, &step.path)? != step.expect {
                kept.push(KeptFile {
                    path: step.path.clone(),
                    reason: "changed_during_undo".to_string(),
                    current_oid: current_entry(repo_dir, &step.path)?
                        .map(|e| e.oid)
                        .unwrap_or_default(),
                    checkpoint_oid: step
                        .target
                        .as_ref()
                        .map(|e| e.oid.clone())
                        .unwrap_or_default(),
                });
                continue;
            }
            match content {
                Some(content) => {
                    apply_restore_step(&RestoreStep { dest, content })?;
                    restored += 1;
                }
                None => {
                    if fs::symlink_metadata(&dest).is_ok() {
                        fs::remove_file(&dest).map_err(io_err)?;
                    }
                    removed += 1;
                }
            }
        }
        kept.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(UndoReceipt {
            checkpoint_id: checkpoint_id.to_string(),
            dialogue_rolled_back_first: true,
            restored_files: restored,
            preserved_untracked_files: 0,
            pre_undo_tree_oid,
            removed_files: removed,
            kept_files: kept,
            guarded: true,
        })
    }

    // Security invariant: after an interrupted undo, a listed file goes back to its pre-undo content only if it still has exactly the content the user was shown. A file missing from a tracked-only pre-undo snapshot is refused (it may have been an untracked file), never deleted.
    pub fn restore_pre_undo_path(
        &mut self,
        repo_dir: &Path,
        checkpoint_id: &str,
        rel: &str,
        expected_current_oid: &str,
    ) -> Result<(), GitUndoError> {
        assert_no_foreign_git_lock(repo_dir)?;
        if let Some((why, _)) = self.broken.get(checkpoint_id) {
            return Err(GitUndoError::CheckpointRecordCorrupt(format!(
                "{checkpoint_id}:{why}"
            )));
        }
        let cp = self
            .checkpoints
            .get(checkpoint_id)
            .ok_or_else(|| GitUndoError::UnknownCheckpoint(checkpoint_id.to_string()))?;
        let requested_repo = canonical_repo_root(repo_dir)?;
        if cp.repo_root != requested_repo {
            return Err(GitUndoError::CheckpointRepoMismatch {
                checkpoint_repo: cp.repo_root.clone(),
                requested_repo,
            });
        }
        if cp.undo_state != "interrupted"
            || cp.pre_undo_oid.is_empty()
            || !cp.pending_paths.iter().any(|p| p == rel)
        {
            return Err(GitUndoError::UnknownCheckpoint(checkpoint_id.to_string()));
        }
        if !object_exists(repo_dir, &cp.pre_undo_oid) {
            return Err(GitUndoError::CheckpointObjectsMissing(vec![format!(
                "{checkpoint_id}:{}",
                cp.pre_undo_oid
            )]));
        }
        let dest = safe_restore_target(repo_dir, rel)?;
        let now = current_entry(repo_dir, rel)?
            .map(|e| e.oid)
            .unwrap_or_default();
        if now != expected_current_oid {
            return Err(GitUndoError::ChangedSinceListed(rel.to_string()));
        }
        let before = list_tree_entries(repo_dir, &cp.pre_undo_oid)?;
        match before.get(rel) {
            Some(entry) => {
                let folder = folder_in_repository(repo_dir)?;
                let content = load_restore_content(repo_dir, &folder, rel, entry)?;
                apply_restore_step(&RestoreStep { dest, content })?;
            }
            None if cp.pre_undo_full => {
                if fs::symlink_metadata(&dest).is_ok() {
                    fs::remove_file(&dest).map_err(io_err)?;
                }
            }
            None => return Err(GitUndoError::UnsafeRestoreTarget(rel.to_string())),
        }
        if let Some(cp) = self.checkpoints.get_mut(checkpoint_id) {
            cp.pending_paths.retain(|p| p != rel);
        }
        if self
            .checkpoints
            .get(checkpoint_id)
            .is_some_and(|c| c.durable)
        {
            self.save_ids(&[checkpoint_id.to_string()]);
        }
        Ok(())
    }

    // Security invariant: a kept file is only restored when it still has exactly the content the user was shown; anything newer is refused.
    pub fn restore_kept_path(
        &self,
        repo_dir: &Path,
        checkpoint_id: &str,
        rel: &str,
        expected_current_oid: &str,
    ) -> Result<(), GitUndoError> {
        assert_no_foreign_git_lock(repo_dir)?;
        if let Some((why, _)) = self.broken.get(checkpoint_id) {
            return Err(GitUndoError::CheckpointRecordCorrupt(format!(
                "{checkpoint_id}:{why}"
            )));
        }
        let cp = self
            .checkpoints
            .get(checkpoint_id)
            .ok_or_else(|| GitUndoError::UnknownCheckpoint(checkpoint_id.to_string()))?;
        let requested_repo = canonical_repo_root(repo_dir)?;
        if cp.repo_root != requested_repo {
            return Err(GitUndoError::CheckpointRepoMismatch {
                checkpoint_repo: cp.repo_root.clone(),
                requested_repo,
            });
        }
        if cp.full_before_oid.is_empty() {
            return Err(GitUndoError::UnknownCheckpoint(checkpoint_id.to_string()));
        }
        let dest = safe_restore_target(repo_dir, rel)?;
        let now = current_entry(repo_dir, rel)?
            .map(|e| e.oid)
            .unwrap_or_default();
        if now != expected_current_oid {
            return Err(GitUndoError::ChangedSinceListed(rel.to_string()));
        }
        let start = list_tree_entries(repo_dir, &cp.full_before_oid)?;
        match start.get(rel) {
            Some(entry) => {
                let folder = folder_in_repository(repo_dir)?;
                let content = load_restore_content(repo_dir, &folder, rel, entry)?;
                apply_restore_step(&RestoreStep { dest, content })
            }
            None => {
                if fs::symlink_metadata(&dest).is_ok() {
                    fs::remove_file(&dest).map_err(io_err)?;
                }
                Ok(())
            }
        }
    }
}

struct UndoBackup {
    before: Vec<CheckpointHandle>,
    pinned_new: bool,
}

struct GuardInputs<'a> {
    start_tree: &'a str,
    chain: &'a [(String, String)],
    known: bool,
    unrecorded: BTreeSet<String>,
}

// RATIONALE: (before, after) tree listings of one model turn.
type TurnTrees = (BTreeMap<String, TreeEntry>, BTreeMap<String, TreeEntry>);

fn kept(rel: &str, reason: &str, now: Option<&TreeEntry>, target: Option<&TreeEntry>) -> KeptFile {
    KeptFile {
        path: rel.to_string(),
        reason: reason.to_string(),
        current_oid: now.map(|e| e.oid.clone()).unwrap_or_default(),
        checkpoint_oid: target.map(|e| e.oid.clone()).unwrap_or_default(),
    }
}

// RATIONALE: when a snapshot is missing (capture or seal failed, turn never finished), nothing can be attributed to the model, so every difference is kept and listed.
pub fn plan_unknown(
    start: &BTreeMap<String, TreeEntry>,
    current: &BTreeMap<String, TreeEntry>,
    unrecorded: &BTreeSet<String>,
) -> GuardPlan {
    let mut plan = GuardPlan::default();
    let paths: BTreeSet<&String> = start
        .keys()
        .chain(current.keys())
        .chain(unrecorded.iter())
        .collect();
    for rel in paths {
        let (target, now) = (start.get(rel), current.get(rel));
        if unrecorded.contains(rel) {
            plan.kept.push(kept(rel, "not_recorded", now, target));
        } else if target != now
            && !target.is_some_and(|e| e.mode == "160000")
            && !now.is_some_and(|e| e.mode == "160000")
        {
            plan.kept.push(kept(rel, "no_record", now, target));
        }
    }
    plan
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuardStep {
    pub path: String,
    pub target: Option<TreeEntry>,
    pub expect: Option<TreeEntry>,
}

#[derive(Debug, Default)]
pub struct GuardPlan {
    pub restore: Vec<GuardStep>,
    pub kept: Vec<KeptFile>,
}

// RATIONALE: a path goes back to the checkpoint only if every change since then was made by sealed model turns: each turn started from what the previous one left, and nothing changed after the last one. Everything else is kept and listed so the user decides.
pub fn plan_guarded(
    start: &BTreeMap<String, TreeEntry>,
    turns: &[TurnTrees],
    current: &BTreeMap<String, TreeEntry>,
    unrecorded: &BTreeSet<String>,
) -> GuardPlan {
    let mut paths: BTreeSet<&String> = start.keys().chain(current.keys()).collect();
    for (b, a) in turns {
        paths.extend(b.keys());
        paths.extend(a.keys());
    }
    paths.extend(unrecorded.iter());
    let mut plan = GuardPlan::default();
    for rel in paths {
        let target = start.get(rel);
        let now = current.get(rel);
        // RATIONALE: a file too large to snapshot has no history, so it is never touched and always listed.
        if unrecorded.contains(rel) {
            plan.kept.push(kept(rel, "not_recorded", now, target));
            continue;
        }
        if target == now {
            continue;
        }
        if target.is_some_and(|e| e.mode == "160000") || now.is_some_and(|e| e.mode == "160000") {
            continue;
        }
        let mut prev = target;
        let mut outside = false;
        let mut model_touched = false;
        for (b, a) in turns {
            if b.get(rel) != prev {
                outside = true;
            }
            if b.get(rel) != a.get(rel) {
                model_touched = true;
            }
            prev = a.get(rel);
        }
        if now != prev {
            outside = true;
        }
        if model_touched && !outside {
            plan.restore.push(GuardStep {
                path: rel.clone(),
                target: target.cloned(),
                expect: now.cloned(),
            });
        } else {
            let reason = if model_touched {
                "edited_after_model"
            } else {
                "not_changed_by_model"
            };
            plan.kept.push(kept(rel, reason, now, target));
        }
    }
    plan
}

// RATIONALE: the same ids as current_oid for many files with one `git hash-object --stdin-paths` (which applies each path's filters like --path does), so listing thousands of files after an interrupted undo stays quick. Symlinks, odd names and anything that fails fall back to one call per file.
pub fn current_oids(repo_dir: &Path, rels: &[String]) -> Vec<String> {
    let mut out = vec![String::new(); rels.len()];
    let mut batch = Vec::new();
    for (i, rel) in rels.iter().enumerate() {
        let regular = fs::symlink_metadata(repo_dir.join(rel)).is_ok_and(|m| m.is_file());
        if regular && !rel.contains('\n') && !rel.contains('\r') {
            batch.push(i);
        } else {
            out[i] = current_oid(repo_dir, rel).unwrap_or_default();
        }
    }
    if batch.is_empty() {
        return out;
    }
    let input: String = batch.iter().map(|&i| format!("{}\n", rels[i])).collect();
    let listed =
        git(repo_dir, &["hash-object", "--stdin-paths"]).finish(&[], Some(input.as_bytes()));
    let oids: Vec<String> = match listed {
        Ok(raw) => String::from_utf8_lossy(&raw)
            .lines()
            .map(str::to_string)
            .collect(),
        // CONCURRENCY: whatever hung would hang again for every single file.
        Err(GitUndoError::GitTimedOut(_) | GitUndoError::RepositoryInDoubt(_)) => return out,
        Err(_) => Vec::new(),
    };
    if oids.len() == batch.len() {
        for (k, &i) in batch.iter().enumerate() {
            out[i] = oids[k].clone();
        }
    } else {
        for &i in &batch {
            out[i] = current_oid(repo_dir, &rels[i]).unwrap_or_default();
        }
    }
    out
}

// RATIONALE: the content id the per-file restore checks against; empty when the file does not exist.
pub fn current_oid(repo_dir: &Path, rel: &str) -> Result<String, GitUndoError> {
    Ok(current_entry(repo_dir, rel)?
        .map(|e| e.oid)
        .unwrap_or_default())
}

// RATIONALE: hashes one path the way `git add` would, so it can be compared with a tree entry without touching the index.
fn current_entry(repo_dir: &Path, rel: &str) -> Result<Option<TreeEntry>, GitUndoError> {
    let path = repo_dir.join(rel);
    let Ok(meta) = fs::symlink_metadata(&path) else {
        return Ok(None);
    };
    if meta.file_type().is_symlink() {
        let target = fs::read_link(&path).map_err(io_err)?;
        let oid = hash_bytes(repo_dir, &target.into_os_string().into_vec())?;
        return Ok(Some(TreeEntry {
            mode: "120000".to_string(),
            oid,
        }));
    }
    if !meta.is_file() {
        return Ok(None);
    }
    let path_arg = format!("--path={rel}");
    let oid = run_git(repo_dir, &["hash-object", &path_arg, "--", rel], &[])?;
    let mode = if meta.permissions().mode() & 0o111 != 0 {
        "100755"
    } else {
        "100644"
    };
    Ok(Some(TreeEntry {
        mode: mode.to_string(),
        oid,
    }))
}

fn hash_bytes(repo_dir: &Path, bytes: &[u8]) -> Result<String, GitUndoError> {
    let out = git(repo_dir, &["hash-object", "--stdin"]).finish(&[], Some(bytes))?;
    Ok(String::from_utf8_lossy(&out).trim().to_string())
}

pub fn assert_no_foreign_git_lock(repo_dir: &Path) -> Result<(), GitUndoError> {
    let lock = git_path(repo_dir, "index.lock")?;
    if lock.exists() {
        return Err(GitUndoError::ForeignGitLockPresent(lock));
    }
    Ok(())
}

pub fn preflight_merge_tree(
    repo_dir: &Path,
    branch_a: &str,
    branch_b: &str,
) -> Result<MergeTreePreflightResult, GitUndoError> {
    let found = crate::merge_preflight::preflight_merge(repo_dir, branch_a, branch_b)?;
    Ok(MergeTreePreflightResult {
        clean: found.clean,
        tree_oid: found.clean.then_some(found.tree_oid),
        conflict_lines: found
            .messages
            .into_iter()
            .filter(|m| m.contains("CONFLICT"))
            .collect(),
    })
}

fn paths_overlap(a: &str, b: &str) -> bool {
    // OS-INVARIANT: the default APFS volume ignores case, so differently cased names are the same file.
    let (a, b) = (a.to_lowercase(), b.to_lowercase());
    let inside = |outer: &str, inner: &str| {
        outer == "."
            || inner
                .strip_prefix(outer)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
    };
    inside(&a, &b) || inside(&b, &a)
}

// RATIONALE: Git names a repository inside the project as a folder. Its files are not this project's, and adding one that has no commit yet fails, which would stop the whole undo.
pub fn list_untracked_files(repo_dir: &Path) -> Result<Vec<String>, GitUndoError> {
    let raw = run_git_bytes(
        repo_dir,
        &["ls-files", "-z", "--others", "--exclude-standard"],
        &[],
    )?;
    raw.split(|b| *b == 0)
        .filter(|p| !p.is_empty() && !p.ends_with(b"/"))
        .map(utf8_git_path)
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UntrackedSnapshot(BTreeMap<String, (u64, Option<SystemTime>)>);

pub fn snapshot_untracked(repo_dir: &Path) -> Result<UntrackedSnapshot, GitUndoError> {
    let files = list_untracked_files(repo_dir)?.into_iter().map(|rel| {
        let stamp = fs::symlink_metadata(repo_dir.join(&rel))
            .map_or((0, None), |m| (m.len(), m.modified().ok()));
        (rel, stamp)
    });
    Ok(UntrackedSnapshot(files.collect()))
}

pub fn changed_paths_since(
    repo_dir: &Path,
    tree_oid: &str,
    untracked: &UntrackedSnapshot,
) -> Result<Vec<String>, GitUndoError> {
    let before = list_tree_entries(repo_dir, tree_oid)?;
    let after = list_tree_entries(repo_dir, &snapshot_tracked_tree(repo_dir)?)?;
    let now = snapshot_untracked(repo_dir)?;
    let tracked = before
        .keys()
        .chain(after.keys())
        .filter(|rel| before.get(*rel) != after.get(*rel));
    let loose = untracked
        .0
        .keys()
        .chain(now.0.keys())
        .filter(|rel| untracked.0.get(*rel) != now.0.get(*rel));
    let changed: BTreeSet<String> = tracked.chain(loose).cloned().collect();
    Ok(changed.into_iter().collect())
}

fn snapshot_tracked_tree(repo_dir: &Path) -> Result<String, GitUndoError> {
    snapshot_tree(repo_dir, &[])
}

// RATIONALE: untracked files go into the repo object store, so each one is capped at SNAPSHOT_MAX_FILE_BYTES and all of them at SNAPSHOT_MAX_TOTAL_BYTES; skipped paths are returned and undo keeps them as "not recorded". Symlinks are stored as links, never followed.
pub fn snapshot_full_tree(repo_dir: &Path) -> Result<(String, Vec<String>), GitUndoError> {
    let mut allowed = Vec::new();
    let mut skipped = Vec::new();
    let mut total = 0u64;
    for rel in list_untracked_files(repo_dir)? {
        let size = fs::symlink_metadata(repo_dir.join(&rel)).map_or(0, |m| {
            if m.file_type().is_symlink() {
                0
            } else {
                m.len()
            }
        });
        if size > SNAPSHOT_MAX_FILE_BYTES || total.saturating_add(size) > SNAPSHOT_MAX_TOTAL_BYTES {
            skipped.push(rel);
        } else {
            total += size;
            allowed.push(rel);
        }
    }
    let oid = snapshot_tree(repo_dir, &allowed)?;
    Ok((oid, skipped))
}

fn snapshot_tree(repo_dir: &Path, untracked: &[String]) -> Result<String, GitUndoError> {
    let unique = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let seq = QUARANTINE_SEQ.fetch_add(1, Ordering::Relaxed);
    let scratch = std::env::temp_dir().join(format!(
        "studio-next-git-q-{}-{unique}-{seq}",
        std::process::id()
    ));
    let quarantine_dir = scratch.join("quarantine");
    let temp_index = scratch.join("index");

    let res = (|| {
        fs::create_dir_all(&quarantine_dir).map_err(io_err)?;
        let real_index = git_path(repo_dir, "index")?;
        if real_index.is_file() {
            fs::copy(&real_index, &temp_index).map_err(io_err)?;
        }
        // OS-INVARIANT: GIT_INDEX_FILE keeps the live index untouched; blobs stay in the repo object store so undo can read them.
        let env_pairs = [
            (
                "GIT_INDEX_FILE".to_string(),
                temp_index.display().to_string(),
            ),
            (
                "GIT_QUARANTINE_PATH".to_string(),
                quarantine_dir.display().to_string(),
            ),
        ];
        let mut list = Vec::new();
        for rel in untracked {
            list.extend_from_slice(rel.as_bytes());
            list.push(0);
        }
        let mut adds: Vec<(&[&str], Option<&[u8]>)> = vec![(&["-u"], None)];
        if !list.is_empty() {
            adds.push((
                &["--pathspec-from-file=-", "--pathspec-file-nul"],
                Some(&list),
            ));
        }
        stage(repo_dir, &env_pairs, &adds)?;
        run_git(repo_dir, &["write-tree"], &env_pairs)
    })();
    let _ = fs::remove_dir_all(&scratch);
    res
}

fn list_tree_entries(
    repo_dir: &Path,
    tree_oid: &str,
) -> Result<BTreeMap<String, TreeEntry>, GitUndoError> {
    let raw = run_git_bytes(repo_dir, &["ls-tree", "-r", "-z", tree_oid], &[])?;
    let mut entries = BTreeMap::new();
    for record in raw.split(|b| *b == 0).filter(|r| !r.is_empty()) {
        let malformed = || GitUndoError::GitCommandFailed("malformed ls-tree record".to_string());
        let tab = record
            .iter()
            .position(|b| *b == b'\t')
            .ok_or_else(malformed)?;
        let meta = std::str::from_utf8(&record[..tab]).map_err(|_| malformed())?;
        let mut fields = meta.split(' ');
        let (Some(mode), Some(_kind), Some(oid)) = (fields.next(), fields.next(), fields.next())
        else {
            return Err(malformed());
        };
        entries.insert(
            utf8_git_path(&record[tab + 1..])?,
            TreeEntry {
                mode: mode.to_string(),
                oid: oid.to_string(),
            },
        );
    }
    Ok(entries)
}

fn plan_restore(
    repo_dir: &Path,
    checkpoint_tree: &str,
    current_tree: &str,
) -> Result<Vec<RestoreStep>, GitUndoError> {
    let wanted = list_tree_entries(repo_dir, checkpoint_tree)?;
    let current = list_tree_entries(repo_dir, current_tree)?;
    let mut steps = Vec::new();
    let folder = folder_in_repository(repo_dir)?;
    for (rel, entry) in &wanted {
        if current.get(rel) == Some(entry) || entry.mode == "160000" {
            continue;
        }
        let dest = safe_restore_target(repo_dir, rel)?;
        let content = load_restore_content(repo_dir, &folder, rel, entry)?;
        steps.push(RestoreStep { dest, content });
    }
    Ok(steps)
}

// OS-INVARIANT: `cat-file --path` counts from the top of the repository, while every other path here counts from the workspace.
pub(crate) fn folder_in_repository(repo_dir: &Path) -> Result<String, GitUndoError> {
    run_git(repo_dir, &["rev-parse", "--show-prefix"], &[])
}

pub(crate) fn load_restore_content(
    repo_dir: &Path,
    folder: &str,
    rel: &str,
    entry: &TreeEntry,
) -> Result<RestoreContent, GitUndoError> {
    if entry.mode == "120000" {
        return Ok(RestoreContent::Symlink {
            target: run_git_bytes(repo_dir, &["cat-file", "blob", &entry.oid], &[])?,
        });
    }
    let path_arg = format!("--path={folder}{rel}");
    Ok(RestoreContent::File {
        bytes: run_git_bytes(
            repo_dir,
            &["cat-file", "--filters", &path_arg, &entry.oid],
            &[],
        )?,
        executable: entry.mode == "100755",
    })
}

pub(crate) fn next_seq() -> u64 {
    QUARANTINE_SEQ.fetch_add(1, Ordering::Relaxed)
}

pub(crate) fn safe_restore_target(repo_dir: &Path, rel: &str) -> Result<PathBuf, GitUndoError> {
    let unsafe_target = || GitUndoError::UnsafeRestoreTarget(rel.to_string());
    let rel_path = Path::new(rel);
    if rel_path
        .components()
        .any(|c| !matches!(c, Component::Normal(_)))
    {
        return Err(unsafe_target());
    }
    let mut cursor = repo_dir.to_path_buf();
    if let Some(parent) = rel_path.parent() {
        for part in parent.components() {
            cursor.push(part);
            match fs::symlink_metadata(&cursor) {
                Ok(meta) if !meta.is_dir() => return Err(unsafe_target()),
                Ok(_) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => break,
                Err(e) => return Err(io_err(e)),
            }
        }
    }
    let dest = repo_dir.join(rel_path);
    if fs::symlink_metadata(&dest).is_ok_and(|m| m.is_dir()) {
        return Err(unsafe_target());
    }
    Ok(dest)
}

fn apply_restore_step(step: &RestoreStep) -> Result<(), GitUndoError> {
    let staged = stage_restore_content(&step.dest, &step.content)?;
    // OS-INVARIANT: rename replaces a symlink itself, whereas writing through it could clobber files outside the repo.
    fs::rename(&staged, &step.dest).map_err(|e| {
        let _ = fs::remove_file(&staged);
        io_err(e)
    })
}

pub(crate) fn stage_restore_content(
    dest: &Path,
    content: &RestoreContent,
) -> Result<PathBuf, GitUndoError> {
    let parent = dest
        .parent()
        .ok_or_else(|| GitUndoError::UnsafeRestoreTarget(dest.display().to_string()))?;
    fs::create_dir_all(parent).map_err(io_err)?;
    let staged = parent.join(format!(
        ".studio-next-undo-{}-{}",
        std::process::id(),
        next_seq()
    ));
    let res = (|| -> std::io::Result<()> {
        match content {
            RestoreContent::Symlink { target } => {
                symlink(std::ffi::OsString::from_vec(target.clone()), &staged)
            }
            RestoreContent::File { bytes, executable } => {
                let mode = restored_file_mode(dest, *executable);
                let mut file = OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .mode(0o600)
                    .open(&staged)?;
                file.write_all(bytes)?;
                file.set_permissions(fs::Permissions::from_mode(mode))
            }
        }
    })();
    if let Err(e) = res {
        let _ = fs::remove_file(&staged);
        return Err(io_err(e));
    }
    Ok(staged)
}

fn restored_file_mode(dest: &Path, executable: bool) -> u32 {
    let base = fs::symlink_metadata(dest)
        .ok()
        .filter(fs::Metadata::is_file)
        .map_or(0o644, |m| m.permissions().mode() & 0o777);
    if executable {
        base | ((base & 0o444) >> 2)
    } else {
        base & !0o111
    }
}

fn canonical_repo_root(repo_dir: &Path) -> Result<String, GitUndoError> {
    fs::canonicalize(repo_dir)
        .map(|p| p.display().to_string())
        .map_err(io_err)
}

pub(crate) fn git_path(repo_dir: &Path, name: &str) -> Result<PathBuf, GitUndoError> {
    // OS-INVARIANT: in linked worktrees `.git` is a file, so only Git can resolve per-worktree paths.
    run_git(repo_dir, &["rev-parse", "--git-path", name], &[]).map(|p| repo_dir.join(p))
}

pub(crate) fn utf8_git_path(raw: &[u8]) -> Result<String, GitUndoError> {
    String::from_utf8(raw.to_vec())
        .map_err(|_| GitUndoError::GitCommandFailed("non-UTF-8 path in repository".to_string()))
}

pub(crate) fn io_err(err: std::io::Error) -> GitUndoError {
    GitUndoError::GitCommandFailed(err.to_string())
}

pub(crate) fn run_git(
    repo_dir: &Path,
    args: &[&str],
    extra_env: &[(String, String)],
) -> Result<String, GitUndoError> {
    let out = run_git_bytes(repo_dir, args, extra_env)?;
    Ok(String::from_utf8_lossy(&out).trim().to_string())
}

fn run_git_stdin(repo_dir: &Path, args: &[&str], input: &[u8]) -> Result<(), GitUndoError> {
    git(repo_dir, args).finish(&[], Some(input)).map(|_| ())
}

thread_local! {
    static GIT_CALLS: Cell<u64> = const { Cell::new(0) };
}

// RATIONALE: lets tests check how many git processes an operation starts on this thread, without depending on timing.
pub fn git_calls_on_this_thread() -> u64 {
    GIT_CALLS.with(Cell::get)
}

pub(crate) fn count_git_call() {
    GIT_CALLS.with(|c| c.set(c.get() + 1));
}

pub(crate) fn run_git_bytes(
    repo_dir: &Path,
    args: &[&str],
    extra_env: &[(String, String)],
) -> Result<Vec<u8>, GitUndoError> {
    git(repo_dir, args).finish(extra_env, None)
}
