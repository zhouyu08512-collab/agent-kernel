use crate::git_undo::{
    assert_no_foreign_git_lock, folder_in_repository, git_path, io_err, load_restore_content,
    next_seq, run_git, run_git_bytes, safe_restore_target, stage_restore_content, utf8_git_path,
    GitUndoError, TreeEntry,
};
use crate::safe_git::git;
use rustix::fs::{renameat_with, OFlags, RenameFlags, CWD};
use rustix::io::Errno;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, DirBuilder, OpenOptions};
use std::io::{self, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub const RECOVERY_DIR: &str = ".agent-kernel/diff-recovery";
const GITLINK_MODE: &str = "160000";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlobRef {
    pub mode: String,
    pub oid: String,
}

impl BlobRef {
    fn new(mode: &str, oid: &str) -> Self {
        Self {
            mode: mode.to_string(),
            oid: oid.to_string(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileVersion {
    pub path: String,
    pub branch: String,
    pub commit: String,
    pub head: Option<BlobRef>,
    pub index: Option<BlobRef>,
    pub worktree: Option<BlobRef>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FileOpReceipt {
    pub path: String,
    pub recovery_path: Option<String>,
    pub version: FileVersion,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileOpError {
    Git(GitUndoError),
    ConcurrentEdit {
        current: Box<FileVersion>,
        recovery_path: Option<String>,
    },
    NothingToDo(String),
    Unsupported(String),
}

impl From<GitUndoError> for FileOpError {
    fn from(err: GitUndoError) -> Self {
        Self::Git(err)
    }
}

pub fn describe_file(repo_dir: &Path, rel: &str) -> Result<FileVersion, FileOpError> {
    RepoView::load(repo_dir, &[rel])?.version(rel, None)
}

pub fn describe_files(
    repo_dir: &Path,
    rels: &[String],
) -> Result<Vec<Result<FileVersion, FileOpError>>, FileOpError> {
    let refs: Vec<&str> = rels.iter().map(String::as_str).collect();
    let pathspecs: &[&str] = if refs.len() > 64 { &[] } else { &refs };
    let view = RepoView::load(repo_dir, pathspecs)?;
    let hashed = view.hash_regular_files(&refs);
    Ok(refs
        .iter()
        .map(|rel| view.version(rel, hashed.get(*rel).map(String::as_str)))
        .collect())
}

#[derive(Debug)]
struct RepoView<'a> {
    repo_dir: &'a Path,
    branch: String,
    commit: String,
    prefix: String,
    tracks_mode: bool,
    head: BTreeMap<String, BlobRef>,
    index: BTreeMap<String, BlobRef>,
    unmerged: BTreeSet<String>,
}

impl<'a> RepoView<'a> {
    fn load(repo_dir: &'a Path, rels: &[&str]) -> Result<Self, FileOpError> {
        let branch = run_git(repo_dir, &["symbolic-ref", "-q", "--short", "HEAD"], &[])
            .unwrap_or_else(|_| "detached".to_string());
        let commit =
            run_git(repo_dir, &["rev-parse", "-q", "--verify", "HEAD"], &[]).unwrap_or_default();
        let mut head = BTreeMap::new();
        if !commit.is_empty() {
            let mut args = vec!["ls-tree", "-r", "-z", commit.as_str(), "--"];
            args.extend(rels);
            for (path, fields) in parse_entries(&run_git_bytes(repo_dir, &args, &[])?)? {
                if let [mode, _, oid] = fields.as_slice() {
                    head.insert(path, BlobRef::new(mode, oid));
                }
            }
        }
        let (index, unmerged) = read_index(repo_dir, rels, &head)?;
        Ok(Self {
            repo_dir,
            branch,
            commit,
            prefix: folder_in_repository(repo_dir)?,
            tracks_mode: run_git(repo_dir, &["config", "--type=bool", "core.fileMode"], &[])
                .map_or(true, |v| v != "false"),
            head,
            index,
            unmerged,
        })
    }

    fn version(&self, rel: &str, hashed: Option<&str>) -> Result<FileVersion, FileOpError> {
        let dest = safe_restore_target(self.repo_dir, rel)?;
        if self.unmerged.contains(rel) {
            return Err(FileOpError::Unsupported("unmerged_path".to_string()));
        }
        Ok(FileVersion {
            path: rel.to_string(),
            branch: self.branch.clone(),
            commit: self.commit.clone(),
            head: self.head.get(rel).cloned(),
            index: self.index.get(rel).cloned(),
            worktree: self.worktree_entry(rel, &dest, hashed)?,
        })
    }

    fn worktree_entry(
        &self,
        rel: &str,
        leaf: &Path,
        hashed: Option<&str>,
    ) -> Result<Option<BlobRef>, FileOpError> {
        let meta = match fs::symlink_metadata(leaf) {
            Ok(meta) => meta,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(io_err(e).into()),
        };
        let known = self.index.get(rel).or_else(|| self.head.get(rel));
        let mode = if meta.is_symlink() {
            "120000"
        } else if !meta.is_file() {
            return Err(FileOpError::Unsupported("not_a_regular_file".to_string()));
        } else if !self.tracks_mode {
            known.map_or("100644", |k| k.mode.as_str())
        } else if meta.permissions().mode() & 0o100 != 0 {
            "100755"
        } else {
            "100644"
        };
        let oid = match hashed {
            Some(oid) if meta.is_file() => oid.to_string(),
            _ => hash_blob(self.repo_dir, rel, mode, &read_leaf(leaf, mode)?, false)?,
        };
        Ok(Some(BlobRef::new(mode, &oid)))
    }

    fn hash_regular_files(&self, rels: &[&str]) -> BTreeMap<String, String> {
        let batch: Vec<&str> = rels
            .iter()
            .copied()
            .filter(|rel| self.prefix.is_empty() && !rel.contains('\n') && !rel.starts_with('"'))
            .filter(|rel| {
                safe_restore_target(self.repo_dir, rel)
                    .is_ok_and(|p| fs::symlink_metadata(p).is_ok_and(|m| m.is_file()))
            })
            .collect();
        if batch.is_empty() {
            return BTreeMap::new();
        }
        let input = format!("{}\n", batch.join("\n"));
        let args = ["hash-object", "--stdin-paths"];
        let Ok(out) = git_with_input(self.repo_dir, &args, input.as_bytes(), &[]) else {
            return BTreeMap::new();
        };
        let oids: Vec<String> = String::from_utf8_lossy(&out)
            .lines()
            .map(str::to_string)
            .collect();
        if oids.len() != batch.len() {
            return BTreeMap::new();
        }
        batch.into_iter().map(str::to_string).zip(oids).collect()
    }
}

type IndexView = (BTreeMap<String, BlobRef>, BTreeSet<String>);

fn read_index(
    repo_dir: &Path,
    rels: &[&str],
    head: &BTreeMap<String, BlobRef>,
) -> Result<IndexView, FileOpError> {
    let mut args = vec!["ls-files", "-s", "-z", "--"];
    args.extend(rels);
    let mut index = BTreeMap::new();
    let mut unmerged = BTreeSet::new();
    for (path, fields) in parse_entries(&run_git_bytes(repo_dir, &args, &[])?)? {
        match fields.as_slice() {
            [mode, oid, stage] if stage == "0" => {
                index.insert(path, BlobRef::new(mode, oid));
            }
            _ => {
                unmerged.insert(path);
            }
        }
    }
    if index.keys().any(|p| !head.contains_key(p)) {
        // RATIONALE: `git add -N` records an empty placeholder; treating it as content would revert the file to empty.
        let mut args = vec!["diff", "--cached", "--name-only", "-z", "--relative", "--"];
        args.extend(rels);
        let raw = run_git_bytes(repo_dir, &args, &[])?;
        let staged: BTreeSet<String> = raw
            .split(|b| *b == 0)
            .filter(|p| !p.is_empty())
            .map(utf8_git_path)
            .collect::<Result<_, _>>()?;
        index.retain(|path, _| head.contains_key(path) || staged.contains(path));
    }
    Ok((index, unmerged))
}

fn parse_entries(raw: &[u8]) -> Result<Vec<(String, Vec<String>)>, FileOpError> {
    let mut entries = Vec::new();
    for record in raw.split(|b| *b == 0).filter(|r| !r.is_empty()) {
        let Some(tab) = record.iter().position(|b| *b == b'\t') else {
            continue;
        };
        let fields = String::from_utf8_lossy(&record[..tab])
            .split(' ')
            .map(str::to_string)
            .collect();
        entries.push((utf8_git_path(&record[tab + 1..])?, fields));
    }
    Ok(entries)
}

pub fn stage_file(repo_dir: &Path, expected: &FileVersion) -> Result<FileOpReceipt, FileOpError> {
    let rel = expected.path.as_str();
    require_unchanged(repo_dir, expected)?;
    if expected.index == expected.worktree {
        return Err(FileOpError::NothingToDo(rel.to_string()));
    }
    if let Some(ref wanted) = expected.worktree {
        let bytes = read_leaf(&safe_restore_target(repo_dir, rel)?, &wanted.mode)?;
        let written = hash_blob(repo_dir, rel, &wanted.mode, &bytes, true)?;
        if written != wanted.oid {
            return Err(conflict(repo_dir, rel, None)?);
        }
    }
    publish_index_entry(repo_dir, expected, expected.worktree.as_ref())?;
    receipt(repo_dir, rel, None)
}

pub fn unstage_file(repo_dir: &Path, expected: &FileVersion) -> Result<FileOpReceipt, FileOpError> {
    require_unchanged(repo_dir, expected)?;
    if expected.index == expected.head {
        return Err(FileOpError::NothingToDo(expected.path.clone()));
    }
    publish_index_entry(repo_dir, expected, expected.head.as_ref())?;
    receipt(repo_dir, &expected.path, None)
}

pub fn revert_file(repo_dir: &Path, expected: &FileVersion) -> Result<FileOpReceipt, FileOpError> {
    let rel = expected.path.as_str();
    assert_no_foreign_git_lock(repo_dir)?;
    let dest = safe_restore_target(repo_dir, rel)?;
    let Some(ref target) = expected.index else {
        return Err(FileOpError::Unsupported("file_not_in_index".to_string()));
    };
    if target.mode == GITLINK_MODE {
        return Err(FileOpError::Unsupported("submodule".to_string()));
    }
    let current = describe_file(repo_dir, rel)?;
    if current != *expected {
        let backup = if current.worktree == expected.worktree {
            None
        } else {
            copy_to_recovery(repo_dir, rel, &dest)?
        };
        return Err(FileOpError::ConcurrentEdit {
            current: Box::new(current),
            recovery_path: backup,
        });
    }
    if expected.worktree.as_ref() == Some(target) {
        return Err(FileOpError::NothingToDo(rel.to_string()));
    }

    let entry = TreeEntry {
        mode: target.mode.clone(),
        oid: target.oid.clone(),
    };
    let folder = folder_in_repository(repo_dir)?;
    let content = load_restore_content(repo_dir, &folder, rel, &entry)?;
    let staged = stage_restore_content(&dest, &content)?;
    let outcome = swap_in_restored(repo_dir, expected, &dest, &staged);
    let _ = fs::remove_file(&staged);
    receipt(repo_dir, rel, outcome?)
}

fn swap_in_restored(
    repo_dir: &Path,
    expected: &FileVersion,
    dest: &Path,
    staged: &Path,
) -> Result<Option<String>, FileOpError> {
    let rel = expected.path.as_str();
    let Some(ref seen) = expected.worktree else {
        return match rename_with_flags(staged, dest, RenameFlags::NOREPLACE) {
            Ok(()) => Ok(None),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                let backup = copy_to_recovery(repo_dir, rel, dest)?;
                Err(conflict(repo_dir, rel, backup)?)
            }
            Err(e) => Err(swap_error(&e)),
        };
    };
    let recovery = recovery_slot(repo_dir, rel)?;
    // CONCURRENCY: checking the file after an atomic swap leaves no window in which a newer edit could be overwritten.
    rename_with_flags(staged, dest, RenameFlags::EXCHANGE).map_err(|e| {
        if e.kind() == io::ErrorKind::NotFound {
            FileOpError::Unsupported("file_disappeared".to_string())
        } else {
            swap_error(&e)
        }
    })?;
    let displaced =
        RepoView::load(repo_dir, &[rel]).and_then(|view| view.worktree_entry(rel, staged, None));
    if !matches!(displaced, Ok(Some(ref found)) if found == seen) {
        rename_with_flags(staged, dest, RenameFlags::EXCHANGE).map_err(|e| swap_error(&e))?;
        let backup = copy_to_recovery(repo_dir, rel, dest)?;
        return Err(conflict(repo_dir, rel, backup)?);
    }
    if let Err(e) = fs::rename(staged, &recovery) {
        rename_with_flags(staged, dest, RenameFlags::EXCHANGE).map_err(|e| swap_error(&e))?;
        return Err(io_err(e).into());
    }
    Ok(Some(display_relative(repo_dir, &recovery)))
}

fn swap_error(err: &io::Error) -> FileOpError {
    if Errno::from_io_error(err) == Some(Errno::NOTSUP) {
        FileOpError::Unsupported("filesystem_without_atomic_swap".to_string())
    } else {
        GitUndoError::GitCommandFailed(err.to_string()).into()
    }
}

fn require_unchanged(repo_dir: &Path, expected: &FileVersion) -> Result<(), FileOpError> {
    assert_no_foreign_git_lock(repo_dir)?;
    let current = describe_file(repo_dir, &expected.path)?;
    if current == *expected {
        Ok(())
    } else {
        Err(FileOpError::ConcurrentEdit {
            current: Box::new(current),
            recovery_path: None,
        })
    }
}

fn conflict(
    repo_dir: &Path,
    rel: &str,
    recovery_path: Option<String>,
) -> Result<FileOpError, FileOpError> {
    Ok(FileOpError::ConcurrentEdit {
        current: Box::new(describe_file(repo_dir, rel)?),
        recovery_path,
    })
}

fn receipt(
    repo_dir: &Path,
    rel: &str,
    recovery_path: Option<String>,
) -> Result<FileOpReceipt, FileOpError> {
    Ok(FileOpReceipt {
        path: rel.to_string(),
        recovery_path,
        version: describe_file(repo_dir, rel)?,
    })
}

fn read_leaf(path: &Path, mode: &str) -> Result<Vec<u8>, FileOpError> {
    if mode == "120000" {
        let target = fs::read_link(path).map_err(io_err)?;
        return Ok(target.as_os_str().as_bytes().to_vec());
    }
    let mut file = OpenOptions::new()
        .read(true)
        .custom_flags(OFlags::NOFOLLOW.bits() as i32)
        .open(path)
        .map_err(io_err)?;
    let mut bytes = Vec::new();
    io::Read::read_to_end(&mut file, &mut bytes).map_err(io_err)?;
    Ok(bytes)
}

fn hash_blob(
    repo_dir: &Path,
    rel: &str,
    mode: &str,
    bytes: &[u8],
    write: bool,
) -> Result<String, FileOpError> {
    let path_arg = format!("--path={rel}");
    let mut args = vec!["hash-object", "--stdin"];
    args.push(if mode == "120000" {
        "--no-filters"
    } else {
        &path_arg
    });
    if write {
        args.push("-w");
    }
    let out = git_with_input(repo_dir, &args, bytes, &[])?;
    Ok(String::from_utf8_lossy(&out).trim().to_string())
}

fn git_with_input(
    repo_dir: &Path,
    args: &[&str],
    input: &[u8],
    envs: &[(&str, &Path)],
) -> Result<Vec<u8>, FileOpError> {
    let mut cmd = git(repo_dir, args);
    for (name, value) in envs {
        cmd.env(name, value);
    }
    Ok(cmd.finish(&[], Some(input))?)
}

#[derive(Debug)]
struct IndexLock {
    path: PathBuf,
    published: bool,
}

impl Drop for IndexLock {
    fn drop(&mut self) {
        if !self.published {
            let _ = fs::remove_file(&self.path);
        }
    }
}

fn publish_index_entry(
    repo_dir: &Path,
    expected: &FileVersion,
    next: Option<&BlobRef>,
) -> Result<(), FileOpError> {
    let index = git_path(repo_dir, "index")?;
    let lock_path = git_path(repo_dir, "index.lock")?;
    // CONCURRENCY: holding Git's own index.lock keeps every other Git process from publishing between recheck and rename.
    let mut lock_file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&lock_path)
        .map_err(|e| match e.kind() {
            io::ErrorKind::AlreadyExists => GitUndoError::ForeignGitLockPresent(lock_path.clone()),
            _ => io_err(e),
        })?;
    let mut lock = IndexLock {
        path: lock_path,
        published: false,
    };
    let rel = expected.path.as_str();
    if RepoView::load(repo_dir, &[rel])?.index.get(rel) != expected.index.as_ref() {
        return Err(conflict(repo_dir, rel, None)?);
    }

    let scratch = std::env::temp_dir().join(format!(
        "studio-next-index-{}-{}",
        std::process::id(),
        next_seq()
    ));
    DirBuilder::new()
        .mode(0o700)
        .create(&scratch)
        .map_err(io_err)?;
    let rebuilt = rebuild_index(repo_dir, &index, &scratch.join("index"), rel, next);
    let _ = fs::remove_dir_all(&scratch);

    lock_file.write_all(&rebuilt?).map_err(io_err)?;
    if let Ok(meta) = fs::metadata(&index) {
        lock_file
            .set_permissions(meta.permissions())
            .map_err(io_err)?;
    }
    lock_file.sync_all().map_err(io_err)?;
    fs::rename(&lock.path, &index).map_err(io_err)?;
    lock.published = true;
    Ok(())
}

fn rebuild_index(
    repo_dir: &Path,
    live_index: &Path,
    private_index: &Path,
    rel: &str,
    next: Option<&BlobRef>,
) -> Result<Vec<u8>, FileOpError> {
    if live_index.is_file() {
        fs::copy(live_index, private_index).map_err(io_err)?;
    }
    let prefix = folder_in_repository(repo_dir)?;
    let null_oid = run_git(repo_dir, &["hash-object", "--stdin"], &[])?.len();
    let record = match next {
        Some(entry) => format!("{} {} 0\t{prefix}{rel}\0", entry.mode, entry.oid),
        None => format!("0 {}\t{prefix}{rel}\0", "0".repeat(null_oid)),
    };
    git_with_input(
        repo_dir,
        &["update-index", "-z", "--index-info"],
        record.as_bytes(),
        &[("GIT_INDEX_FILE", private_index)],
    )?;
    Ok(fs::read(private_index).map_err(io_err)?)
}

fn recovery_slot(repo_dir: &Path, rel: &str) -> Result<PathBuf, FileOpError> {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis());
    let slot_rel = format!("{RECOVERY_DIR}/{stamp}-{}/{rel}", next_seq());
    let slot = safe_restore_target(repo_dir, &slot_rel)?;
    let parent = slot.parent().unwrap_or(repo_dir);
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(parent)
        .map_err(io_err)?;
    let ignore = repo_dir.join(RECOVERY_DIR).join(".gitignore");
    if fs::symlink_metadata(&ignore).is_err() {
        fs::write(&ignore, "*\n").map_err(io_err)?;
    }
    Ok(slot)
}

// RATIONALE: the project center backs up an overwritten file into the same recovery directory the diff panel uses.
pub fn backup_to_recovery(repo_dir: &Path, rel: &str) -> Result<Option<String>, FileOpError> {
    let source = safe_restore_target(repo_dir, rel)?;
    copy_to_recovery(repo_dir, rel, &source)
}

fn copy_to_recovery(
    repo_dir: &Path,
    rel: &str,
    source: &Path,
) -> Result<Option<String>, FileOpError> {
    let Ok(meta) = fs::symlink_metadata(source) else {
        return Ok(None);
    };
    let slot = recovery_slot(repo_dir, rel)?;
    if meta.is_symlink() {
        let target = fs::read_link(source).map_err(io_err)?;
        std::os::unix::fs::symlink(target, &slot).map_err(io_err)?;
    } else {
        fs::copy(source, &slot).map_err(io_err)?;
    }
    Ok(Some(display_relative(repo_dir, &slot)))
}

fn display_relative(repo_dir: &Path, path: &Path) -> String {
    path.strip_prefix(repo_dir)
        .unwrap_or(path)
        .display()
        .to_string()
}

fn rename_with_flags(from: &Path, to: &Path, flags: RenameFlags) -> io::Result<()> {
    Ok(renameat_with(CWD, from, CWD, to, flags)?)
}
