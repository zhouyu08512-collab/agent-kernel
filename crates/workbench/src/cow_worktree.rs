use crate::git_undo::{
    git_path, io_err, next_seq, run_git, run_git_bytes, utf8_git_path, GitUndoError,
    WorkspaceCheckpointLedger,
};
use crate::repo_identity;
use crate::safe_git::{git, git_with, submodules};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fs::{self, OpenOptions};
use std::hash::{Hash, Hasher};
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::sync::{Mutex, PoisonError};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

const MARKER: &str = "studio-lane.json";
const PATCH_THREADS: usize = 8;
const QUIET: [&str; 3] = [
    "core.untrackedCache=false",
    "core.splitIndex=false",
    "index.skipHash=false",
];

static LANE_GUARD: Mutex<()> = Mutex::new(());

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LaneInfo {
    pub lane_id: String,
    pub branch: String,
    pub base_commit: String,
    pub planned_paths: Vec<String>,
    pub created_at_ms: u64,
    #[serde(default)]
    pub path: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LaneStatus {
    #[serde(flatten)]
    pub lane: LaneInfo,
    pub present: bool,
    pub repository_changed: bool,
    pub uncommitted: Vec<String>,
    pub submodules: Vec<String>,
    pub commits_ahead: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CopyStrategy {
    ApfsClone,
    Checkout,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LaneReceipt {
    pub lane: LaneInfo,
    pub strategy: CopyStrategy,
    pub index_entries: usize,
    pub patched_entries: usize,
    pub skipped_uncommitted: Vec<String>,
    pub submodules: Vec<String>,
    pub elapsed_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LaneError {
    Git(GitUndoError),
    InvalidLane(&'static str),
    Unsupported(&'static str),
    AlreadyExists(String),
    NotManaged(String),
    Uncommitted(Vec<String>),
}

impl From<GitUndoError> for LaneError {
    fn from(err: GitUndoError) -> Self {
        Self::Git(err)
    }
}

pub fn create_lane(
    repo_dir: &Path,
    lanes_root: &Path,
    lane_id: &str,
    planned_paths: &[String],
) -> Result<LaneReceipt, LaneError> {
    let started = Instant::now();
    let _guard = LANE_GUARD.lock().unwrap_or_else(PoisonError::into_inner);
    let valid_id = (1..=40).contains(&lane_id.len())
        && lane_id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !lane_id.starts_with('-');
    if !valid_id {
        return Err(LaneError::InvalidLane("lane_id_format"));
    }
    let planned = normalize_paths(planned_paths)?;
    let base_commit = check_source(repo_dir)?;

    let mut ledger = WorkspaceCheckpointLedger::default();
    for lane in read_lanes(repo_dir)? {
        if lane.lane_id == lane_id {
            return Err(LaneError::AlreadyExists(lane_id.to_string()));
        }
        // RATIONALE: replaying every recorded lane keeps the overlap rule effective after a restart.
        let _ = ledger.register_planned_lane(lane.lane_id, &lane.planned_paths);
    }
    ledger.register_planned_lane(lane_id, &planned)?;

    let branch = format!("studio/{lane_id}");
    let branch_ref = format!("refs/heads/{branch}");
    if run_git(repo_dir, &["rev-parse", "-q", "--verify", &branch_ref], &[]).is_ok() {
        return Err(LaneError::AlreadyExists(branch));
    }
    let home = lanes_root.join(repo_slug(repo_dir)?);
    fs::create_dir_all(&home).map_err(io_err)?;
    let home = fs::canonicalize(&home).map_err(io_err)?;
    let dest = home.join(lane_id);
    if fs::symlink_metadata(&dest).is_ok() {
        return Err(LaneError::AlreadyExists(lane_id.to_string()));
    }
    let skipped_uncommitted = uncommitted_paths(repo_dir)?;
    let repo_submodules = tree_submodule_paths(repo_dir, &base_commit)?;
    let lane = LaneInfo {
        lane_id: lane_id.to_string(),
        branch: branch.clone(),
        base_commit: base_commit.clone(),
        planned_paths: planned,
        created_at_ms: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64),
        path: dest.clone(),
    };

    let dest_arg = dest
        .to_str()
        .ok_or(LaneError::Unsupported("non_utf8_path"))?;
    quiet_git(
        repo_dir,
        &[
            "worktree",
            "add",
            "--quiet",
            "--no-checkout",
            "-b",
            &branch,
            dest_arg,
            &base_commit,
        ],
    )?;
    let filled = repo_identity::adopt(&dest)
        .map_err(LaneError::from)
        .and_then(|()| fill_lane(repo_dir, &home, &lane));
    match filled {
        Ok((strategy, index_entries, patched_entries)) => Ok(LaneReceipt {
            lane,
            strategy,
            index_entries,
            patched_entries,
            skipped_uncommitted,
            submodules: repo_submodules,
            elapsed_ms: started.elapsed().as_millis() as u64,
        }),
        Err(err) => {
            let _ = quiet_git(repo_dir, &["worktree", "remove", "--force", dest_arg]);
            repo_identity::forget(&dest);
            let _ = quiet_git(repo_dir, &["update-ref", "-d", &branch_ref, &base_commit]);
            Err(err)
        }
    }
}

pub fn list_lanes(repo_dir: &Path) -> Result<Vec<LaneStatus>, LaneError> {
    read_lanes(repo_dir)?
        .into_iter()
        .map(|lane| {
            let present = lane.path.join(".git").is_file();
            let repository_changed = present && repo_identity::doubt(&lane.path).is_some();
            let range = format!("{}..refs/heads/{}", lane.base_commit, lane.branch);
            let lane_submodules = if present && !repository_changed {
                submodules(&lane.path, &[])
                    .map(|m| {
                        m.keys()
                            .filter_map(|k| utf8_git_path(k).ok())
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default()
            } else {
                tree_submodule_paths(repo_dir, &lane.base_commit).unwrap_or_default()
            };
            Ok(LaneStatus {
                present,
                repository_changed,
                uncommitted: if present && !repository_changed {
                    uncommitted_paths(&lane.path)?
                } else {
                    Vec::new()
                },
                submodules: lane_submodules,
                commits_ahead: run_git(repo_dir, &["rev-list", "--count", &range], &[])
                    .ok()
                    .and_then(|n| n.parse().ok())
                    .unwrap_or(0),
                lane,
            })
        })
        .collect()
}

pub fn remove_lane(
    repo_dir: &Path,
    lanes_root: &Path,
    lane_id: &str,
) -> Result<LaneInfo, LaneError> {
    let _guard = LANE_GUARD.lock().unwrap_or_else(PoisonError::into_inner);
    let not_managed = || LaneError::NotManaged(lane_id.to_string());
    let lane = read_lanes(repo_dir)?
        .into_iter()
        .find(|l| l.lane_id == lane_id)
        .ok_or_else(not_managed)?;
    let root = fs::canonicalize(lanes_root).map_err(|_| not_managed())?;
    if fs::symlink_metadata(&lane.path).is_err() && lane.path.starts_with(&root) {
        let admin = lane_admins(repo_dir)?
            .into_iter()
            .find_map(|(admin, l)| (l.lane_id == lane_id).then_some(admin))
            .ok_or_else(not_managed)?;
        fs::remove_dir_all(admin).map_err(io_err)?;
        repo_identity::forget(&lane.path);
        return Ok(lane);
    }
    let path = fs::canonicalize(&lane.path).map_err(|_| not_managed())?;
    if path != lane.path || !path.starts_with(&root) {
        return Err(not_managed());
    }
    if fs::canonicalize(repo_dir).is_ok_and(|p| p.starts_with(&path)) {
        return Err(LaneError::Unsupported("lane_is_active_workspace"));
    }
    // Security invariant: the repository's own list says which data belongs to this lane; the `.git` file inside the lane may have been rewritten.
    let admin = lane_admins(repo_dir)?
        .into_iter()
        .find_map(|(admin, l)| (l.lane_id == lane_id).then_some(admin))
        .ok_or_else(not_managed)?;
    let admin = fs::canonicalize(admin).map_err(io_err)?;
    let common = common_dir(repo_dir)?;
    let backlink = fs::read_to_string(admin.join("gitdir")).map_err(io_err)?;
    if admin.parent() != Some(common.join("worktrees").as_path())
        || Path::new(backlink.trim()) != path.join(".git")
    {
        return Err(not_managed());
    }
    if admin.join("locked").exists() {
        return Err(LaneError::Unsupported("worktree_locked"));
    }
    if [
        "MERGE_HEAD",
        "rebase-merge",
        "rebase-apply",
        "CHERRY_PICK_HEAD",
    ]
    .iter()
    .any(|name| admin.join(name).exists())
    {
        return Err(LaneError::Unsupported("operation_in_progress"));
    }

    let lock = IndexLock::take(&admin)?;
    let lane_subs = require_clean(&path, &admin)?;
    let parked = root.join(format!(".removing-{}-{}", std::process::id(), next_seq()));
    fs::rename(&path, &parked).map_err(io_err)?;
    // CONCURRENCY: an edit can land between the first check and the rename, so the parked copy is checked again before anything is deleted.
    if let Err(err) = require_clean(&parked, &admin) {
        fs::rename(&parked, &path).map_err(io_err)?;
        return Err(err);
    }
    drop(lock);
    fs::remove_dir_all(&admin).map_err(io_err)?;
    for sub in &lane_subs {
        repo_identity::forget(&path.join(sub));
    }
    repo_identity::forget(&path);
    if let Ok(mut child) = Command::new("/bin/rm")
        .arg("-rf")
        .arg("--")
        .arg(&parked)
        .spawn()
    {
        let _ = std::thread::Builder::new()
            .name("lane-reaper".to_string())
            .spawn(move || child.wait());
    }
    Ok(lane)
}

pub fn covers(planned: &[String], path: &str) -> bool {
    planned.iter().any(|p| {
        p == "."
            || p.eq_ignore_ascii_case(path)
            || path
                .to_lowercase()
                .starts_with(&format!("{}/", p.to_lowercase()))
    })
}

pub fn has_uncommitted(repo_dir: &Path) -> Result<bool, LaneError> {
    Ok(!uncommitted_paths(repo_dir)?.is_empty())
}

pub(crate) fn uncommitted_paths(dir: &Path) -> Result<Vec<String>, GitUndoError> {
    parse_status(&run_git_bytes(
        dir,
        &["status", "--porcelain", "-z", "--no-renames"],
        &[],
    )?)
}

fn parse_status(raw: &[u8]) -> Result<Vec<String>, GitUndoError> {
    raw.split(|b| *b == 0)
        .filter_map(|entry| entry.get(3..))
        .map(utf8_git_path)
        .collect()
}

fn require_clean(work_tree: &Path, admin: &Path) -> Result<Vec<String>, LaneError> {
    let env = [
        ("GIT_DIR".to_string(), admin.display().to_string()),
        ("GIT_WORK_TREE".to_string(), work_tree.display().to_string()),
    ];
    let raw = run_git_bytes(
        work_tree,
        &[
            "status",
            "--porcelain",
            "-z",
            "--no-renames",
            "--untracked-files=all",
        ],
        &env,
    )?;
    let mut dirty = parse_status(&raw)?;
    // RATIONALE: repos with Git submodules (160000 entries) are allowed in lanes.
    // Because safe_git passes --ignore-submodules=dirty, inspect any initialized or
    // non-empty submodule directory directly so unsaved work inside a submodule is
    // still protected without blocking cleanup of clean/uninitialized submodules.
    let subs: Vec<String> = submodules(work_tree, &env)?
        .into_keys()
        .map(|k| utf8_git_path(&k))
        .collect::<Result<Vec<_>, _>>()?;
    for sub in &subs {
        let sub_dir = work_tree.join(sub);
        if !sub_dir.is_dir() {
            continue;
        }
        if sub_dir.join(".git").exists() {
            let sub_raw = run_git_bytes(
                &sub_dir,
                &[
                    "status",
                    "--porcelain",
                    "-z",
                    "--no-renames",
                    "--untracked-files=all",
                ],
                &[],
            )?;
            for rel in parse_status(&sub_raw)? {
                dirty.push(format!("{sub}/{rel}"));
            }
        } else if let Ok(rd) = fs::read_dir(&sub_dir) {
            for entry in rd.flatten() {
                dirty.push(format!("{sub}/{}", entry.file_name().to_string_lossy()));
            }
        }
    }
    if dirty.is_empty() {
        Ok(subs)
    } else {
        Err(LaneError::Uncommitted(dirty))
    }
}

struct IndexLock(PathBuf);

impl IndexLock {
    fn take(admin: &Path) -> Result<Self, GitUndoError> {
        let path = admin.join("index.lock");
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .map_err(|_| GitUndoError::ForeignGitLockPresent(path.clone()))?;
        Ok(Self(path))
    }
}

impl Drop for IndexLock {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

pub(crate) fn quiet_git(dir: &Path, args: &[&str]) -> Result<String, GitUndoError> {
    let out = git_with(dir, &QUIET, args).finish(&[], None)?;
    Ok(String::from_utf8_lossy(&out).trim().to_string())
}

pub(crate) fn git_dir(dir: &Path) -> Result<PathBuf, GitUndoError> {
    run_git(dir, &["rev-parse", "--absolute-git-dir"], &[]).map(PathBuf::from)
}

pub(crate) fn common_dir(dir: &Path) -> Result<PathBuf, GitUndoError> {
    let raw = run_git(dir, &["rev-parse", "--git-common-dir"], &[])?;
    fs::canonicalize(dir.join(raw)).map_err(io_err)
}

fn repo_slug(repo_dir: &Path) -> Result<String, GitUndoError> {
    let common = common_dir(repo_dir)?;
    let mut hasher = std::hash::DefaultHasher::new();
    common.hash(&mut hasher);
    Ok(format!("{:016x}", hasher.finish()))
}

fn normalize_paths(raw: &[String]) -> Result<Vec<String>, LaneError> {
    let mut out = BTreeSet::new();
    for item in raw {
        let item = item.trim();
        if item.is_empty() {
            continue;
        }
        let mut parts = Vec::new();
        for part in Path::new(item).components() {
            match part {
                Component::Normal(p) => parts.push(p.to_string_lossy().into_owned()),
                Component::CurDir => {}
                _ => return Err(LaneError::InvalidLane("planned_path_outside_project")),
            }
        }
        out.insert(if parts.is_empty() {
            ".".to_string()
        } else {
            parts.join("/")
        });
    }
    if out.is_empty() {
        return Err(LaneError::InvalidLane("planned_paths_required"));
    }
    Ok(out.into_iter().collect())
}

fn tree_submodule_paths(repo_dir: &Path, rev: &str) -> Result<Vec<String>, GitUndoError> {
    let tree = run_git_bytes(repo_dir, &["ls-tree", "-r", "-z", rev], &[])?;
    let mut paths = Vec::new();
    for entry in tree.split(|b| *b == 0) {
        if !entry.starts_with(b"160000 ") {
            continue;
        }
        if let Some(tab) = entry.iter().position(|b| *b == b'\t') {
            paths.push(utf8_git_path(&entry[tab + 1..])?);
        }
    }
    Ok(paths)
}

pub(crate) fn check_source(repo_dir: &Path) -> Result<String, LaneError> {
    if !run_git(repo_dir, &["rev-parse", "--show-prefix"], &[])?.is_empty() {
        return Err(LaneError::Unsupported("workspace_is_not_repo_root"));
    }
    let head = run_git(repo_dir, &["rev-parse", "-q", "--verify", "HEAD"], &[])
        .map_err(|_| LaneError::Unsupported("no_commit_yet"))?;
    if !run_git_bytes(repo_dir, &["ls-files", "-u", "-z"], &[])?.is_empty() {
        return Err(LaneError::Unsupported("unmerged_paths"));
    }
    Ok(head)
}

fn read_lanes(repo_dir: &Path) -> Result<Vec<LaneInfo>, GitUndoError> {
    let mut lanes: Vec<LaneInfo> = lane_admins(repo_dir)?
        .into_iter()
        .map(|(_, lane)| lane)
        .collect();
    lanes.sort_by(|a, b| a.lane_id.cmp(&b.lane_id));
    Ok(lanes)
}

fn lane_admins(repo_dir: &Path) -> Result<Vec<(PathBuf, LaneInfo)>, GitUndoError> {
    let Ok(entries) = fs::read_dir(common_dir(repo_dir)?.join("worktrees")) else {
        return Ok(Vec::new());
    };
    Ok(entries
        .flatten()
        .filter_map(|entry| {
            let admin = entry.path();
            let raw = fs::read(admin.join(MARKER)).ok()?;
            let mut lane: LaneInfo = serde_json::from_slice(&raw).ok()?;
            let link = fs::read_to_string(admin.join("gitdir")).ok()?;
            lane.path = Path::new(link.trim()).parent()?.to_path_buf();
            Some((admin, lane))
        })
        .collect())
}

fn fill_lane(
    repo_dir: &Path,
    home: &Path,
    lane: &LaneInfo,
) -> Result<(CopyStrategy, usize, usize), LaneError> {
    let admin = git_dir(&lane.path)?;
    let marker = serde_json::to_vec_pretty(lane)
        .map_err(|e| GitUndoError::GitCommandFailed(e.to_string()))?;
    fs::write(admin.join(MARKER), marker).map_err(io_err)?;
    fill_copy(repo_dir, home, &lane.path, &lane.base_commit)
}

pub(crate) fn fill_copy(
    repo_dir: &Path,
    home: &Path,
    dest: &Path,
    base_commit: &str,
) -> Result<(CopyStrategy, usize, usize), LaneError> {
    let admin = git_dir(dest)?;
    let source_index = git_path(repo_dir, "index")?;
    let index = admin.join("index");
    let cloned = source_index.is_file() && clone_entries(repo_dir, home, dest)?;
    let mut counts = (0, 0);
    if cloned {
        fs::copy(&source_index, &index).map_err(io_err)?;
        let written_at = fs::metadata(&source_index).map_err(io_err)?;
        // RATIONALE: Git itself verifies the checksum and rewrites any v2-v4 layout to v2, so only one layout is parsed here.
        quiet_git(dest, &["update-index", "--index-version", "2"])?;
        let oid_len = base_commit.len() / 2;
        counts = patch_index(
            &index,
            dest,
            oid_len,
            (written_at.mtime(), written_at.mtime_nsec()),
        )
        .map_err(io_err)?;
        let refresh = ["update-index", "-q", "--force-write-index", "--refresh"];
        if quiet_git(dest, &refresh).is_err() && !index_readable(dest) {
            // RATIONALE: Git before 2.40 rejects the zeroed checksum; dropping the index only costs a full checkout.
            fs::remove_file(&index).map_err(io_err)?;
            counts.1 = 0;
        }
    }
    quiet_git(dest, &["reset", "--quiet", "--hard", "HEAD"])?;
    if cloned {
        quiet_git(dest, &["clean", "-ffdq"])?;
    }
    let left = uncommitted_paths(dest)?;
    if !left.is_empty() {
        return Err(LaneError::Uncommitted(left));
    }
    let strategy = if cloned {
        CopyStrategy::ApfsClone
    } else {
        CopyStrategy::Checkout
    };
    Ok((strategy, counts.0, counts.1))
}

fn index_readable(dir: &Path) -> bool {
    git(dir, &["ls-files", "-z"])
        .output()
        .is_ok_and(|o| o.status.success())
}

fn clone_entries(repo_dir: &Path, home: &Path, dest: &Path) -> Result<bool, GitUndoError> {
    let repo = fs::canonicalize(repo_dir).map_err(io_err)?;
    let mut nested: Vec<PathBuf> = vec![home.to_path_buf()];
    if let Ok(subs) = tree_submodule_paths(repo_dir, "HEAD") {
        nested.extend(subs.into_iter().map(|s| repo.join(s)));
    }
    if let Ok(entries) = fs::read_dir(common_dir(repo_dir)?.join("worktrees")) {
        nested.extend(entries.flatten().filter_map(|e| {
            let link = fs::read_to_string(e.path().join("gitdir")).ok()?;
            Some(Path::new(link.trim()).parent()?.to_path_buf())
        }));
    }
    let mut any = false;
    for entry in fs::read_dir(&repo).map_err(io_err)? {
        let entry = entry.map_err(io_err)?;
        let name = entry.file_name();
        let source = entry.path();
        // OS-INVARIANT: a copied linked worktree would still point at the original's index, so entries holding one are left to checkout.
        if name == ".git"
            || name == ".agent-kernel"
            || nested.iter().any(|n| n.starts_with(&source))
        {
            continue;
        }
        match clone_one(&source, dest, &name) {
            Ok(()) => any = true,
            Err(e) if is_clone_unsupported(&e) => return Ok(false),
            // RATIONALE: one unreadable or special entry only loses the speed-up; Git restores tracked content afterwards.
            Err(_) => {}
        }
    }
    Ok(any)
}

#[cfg(target_vendor = "apple")]
fn clone_one(source: &Path, dest: &Path, name: &std::ffi::OsStr) -> std::io::Result<()> {
    use rustix::fs::{fclonefileat, open, CloneFlags, Mode, OFlags};
    let kind = fs::symlink_metadata(source)?.file_type();
    if kind.is_symlink() {
        return std::os::unix::fs::symlink(fs::read_link(source)?, dest.join(name));
    }
    if !kind.is_file() && !kind.is_dir() {
        return Err(std::io::ErrorKind::InvalidInput.into());
    }
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let from = open(source, flags, Mode::empty())?;
    let into = open(dest, flags | OFlags::DIRECTORY, Mode::empty())?;
    fclonefileat(
        &from,
        &into,
        name,
        CloneFlags::NOFOLLOW | CloneFlags::NOOWNERCOPY,
    )?;
    Ok(())
}

#[cfg(not(target_vendor = "apple"))]
fn clone_one(_source: &Path, _dest: &Path, _name: &std::ffi::OsStr) -> std::io::Result<()> {
    Err(std::io::ErrorKind::Unsupported.into())
}

fn is_clone_unsupported(err: &std::io::Error) -> bool {
    matches!(
        err.kind(),
        std::io::ErrorKind::Unsupported | std::io::ErrorKind::CrossesDevices
    )
}

fn be32(raw: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(raw.get(at..at + 4)?.try_into().ok()?))
}

fn entry_offsets(raw: &[u8], oid_len: usize) -> Option<Vec<(usize, usize, usize)>> {
    if raw.get(..4)? != b"DIRC" || !matches!(be32(raw, 4)?, 2 | 3) {
        return None;
    }
    let count = be32(raw, 8)? as usize;
    let mut at = 12;
    let mut out = Vec::with_capacity(count.min(1 << 20));
    for _ in 0..count {
        let flags = u16::from_be_bytes(
            raw.get(at + 40 + oid_len..at + 42 + oid_len)?
                .try_into()
                .ok()?,
        );
        let name_at = at + 42 + oid_len + if flags & 0x4000 != 0 { 2 } else { 0 };
        let name_len = raw.get(name_at..)?.iter().position(|b| *b == 0)?;
        out.push((at, name_at, name_len));
        at += (name_at - at + name_len + 8) & !7;
    }
    (at + oid_len <= raw.len()).then_some(out)
}

fn patch_index(
    index: &Path,
    root: &Path,
    oid_len: usize,
    written_at: (i64, i64),
) -> std::io::Result<(usize, usize)> {
    use std::os::unix::ffi::OsStrExt;
    let mut raw = fs::read(index)?;
    let Some(entries) = entry_offsets(&raw, oid_len) else {
        return Ok((0, 0));
    };
    let chunk = entries.len().div_ceil(PATCH_THREADS).max(1);
    let shared = &raw;
    let stats: Vec<(usize, [u8; 40])> = std::thread::scope(|scope| {
        let workers: Vec<_> = entries
            .chunks(chunk)
            .map(|part| {
                scope.spawn(move || {
                    part.iter()
                        .filter_map(|&(at, name_at, name_len)| {
                            let name = std::ffi::OsStr::from_bytes(
                                shared.get(name_at..name_at + name_len)?,
                            );
                            let meta = fs::symlink_metadata(root.join(name)).ok()?;
                            patched_stat(shared.get(at..at + 40)?, &meta, written_at)
                                .map(|stat| (at, stat))
                        })
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        workers
            .into_iter()
            .flat_map(|w| w.join().unwrap_or_default())
            .collect()
    });
    for (at, stat) in &stats {
        raw[*at..at + 40].copy_from_slice(stat);
    }
    for &(at, name_at, _) in &entries {
        // RATIONALE: assume-unchanged and skip-worktree describe the original directory; keeping them would hide wrong content in the lane.
        let flags_at = at + 40 + oid_len;
        raw[flags_at] &= 0x7f;
        if name_at == flags_at + 4 {
            raw[flags_at + 2] &= 0xbf;
        }
    }
    let body = raw.len() - oid_len;
    raw[body..].fill(0);
    let staged = index.with_extension("studio-patch");
    fs::write(&staged, &raw)?;
    fs::rename(&staged, index)?;
    Ok((entries.len(), stats.len()))
}

fn patched_stat(old: &[u8], meta: &fs::Metadata, written_at: (i64, i64)) -> Option<[u8; 40]> {
    let field = |i: usize| be32(old, i * 4);
    let mode = field(6)?;
    let same_kind = match mode & 0o170_000 {
        0o120_000 => meta.is_symlink(),
        0o100_000 => meta.is_file() && ((mode & 0o100 != 0) == (meta.mode() & 0o100 != 0)),
        _ => false,
    };
    let nsec = field(3)?;
    // Security invariant: an entry is marked clean only when the clone still has the size and mtime Git last verified, and that check was not racy.
    let verified = same_kind
        && field(2)? == meta.mtime() as u32
        && (nsec == 0 || i64::from(nsec) == meta.mtime_nsec())
        && field(9)? == meta.size() as u32
        && (meta.mtime(), meta.mtime_nsec()) < written_at;
    if !verified {
        return None;
    }
    let fields = [
        meta.ctime() as u32,
        meta.ctime_nsec() as u32,
        meta.mtime() as u32,
        nsec,
        meta.dev() as u32,
        meta.ino() as u32,
        mode,
        meta.uid(),
        meta.gid(),
        meta.size() as u32,
    ];
    let mut out = [0_u8; 40];
    for (slot, value) in out.as_chunks_mut::<4>().0.iter_mut().zip(fields) {
        slot.copy_from_slice(&value.to_be_bytes());
    }
    Some(out)
}
