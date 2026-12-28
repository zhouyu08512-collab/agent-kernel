use crate::git_undo::{io_err, GitUndoError};
use crate::safe_git::ask_unpinned;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{self, Read, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

const MARKER: &str = ".git";
const NO_REPOSITORY: &str = "/dev/null";
const MAX_POINTER_BYTES: u64 = 16 * 1024;

// RATIONALE: what Git meets first when it looks for the repository of a folder. A pointer file is compared by its text, a folder by its inode, so replacing either in place counts as a change.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Marker {
    path: PathBuf,
    pointer: Option<String>,
    inode: Option<u64>,
    common: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Repository {
    git_dir: PathBuf,
    work_tree: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Identity {
    marker: Option<Marker>,
    repository: Option<Repository>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Review {
    pub before: Option<Identity>,
    pub now: Identity,
    pub doubt: Option<Doubt>,
}

// RATIONALE: `Unknown` means the saved records could not be read or written, so there is nothing to compare with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Doubt {
    Changed,
    Unknown,
}

impl std::fmt::Display for Doubt {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Changed => "the repository of this folder is not the one that was recorded",
            Self::Unknown => "the recorded repositories could not be read or written",
        })
    }
}

impl std::error::Error for Doubt {}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Shelf {
    // Security invariant: once a file of records was unreadable, a folder missing from it must be confirmed by the user instead of being recorded as it is now. Saved with the records, so another restart does not lift it.
    confirm_unknown: bool,
    folders: BTreeMap<PathBuf, Identity>,
}

// RATIONALE: `loose` holds folders nobody asked to keep; `doubtful` holds those Git must not be started in until the user has confirmed them or the records can be saved.
#[derive(Debug)]
pub struct Book {
    shelves: BTreeMap<PathBuf, Shelf>,
    loose: BTreeMap<PathBuf, Identity>,
    doubtful: BTreeSet<PathBuf>,
}

static BOOK: Mutex<Book> = Mutex::new(Book::new());

fn book() -> MutexGuard<'static, Book> {
    BOOK.lock().unwrap_or_else(PoisonError::into_inner)
}

fn pointer_text(path: &Path) -> Option<String> {
    let mut text = String::new();
    fs::File::open(path)
        .ok()?
        .take(MAX_POINTER_BYTES)
        .read_to_string(&mut text)
        .ok()?;
    Some(text)
}

// OS-INVARIANT: this follows Git's own search: the folder itself, then each folder above it, skipping a `.git` folder that has no HEAD.
fn first_marker(dir: &Path) -> Option<Marker> {
    dir.ancestors().find_map(|folder| {
        let path = folder.join(MARKER);
        let meta = fs::metadata(&path).ok()?;
        let (git_dir, pointer) = if meta.is_dir() {
            fs::symlink_metadata(path.join("HEAD")).ok()?;
            let link = fs::read_link(&path).ok();
            (path.clone(), link.map(|l| l.display().to_string()))
        } else {
            let text = pointer_text(&path).unwrap_or_default();
            let named = text.trim_end().strip_prefix("gitdir:").unwrap_or_default();
            (folder.join(named.trim_start()), Some(text))
        };
        Some(Marker {
            inode: fs::metadata(&git_dir).ok().map(|m| m.ino()),
            common: pointer_text(&git_dir.join("commondir")),
            path,
            pointer,
        })
    })
}

impl Identity {
    // RATIONALE: `rev-parse` starts no program, so it is safe to ask before the answer is trusted. The search is repeated afterwards because the folder may change in between.
    pub fn look(dir: &Path) -> Result<Self, GitUndoError> {
        let marker = first_marker(dir);
        let repository = match ask_unpinned(dir, &["rev-parse", "--absolute-git-dir"]) {
            Ok(git_dir) => Some(Repository {
                git_dir: PathBuf::from(git_dir),
                work_tree: ask_unpinned(dir, &["rev-parse", "--show-toplevel"])
                    .ok()
                    .map(PathBuf::from),
            }),
            Err(GitUndoError::GitCommandFailed(said)) if said.contains("not a git repository") => {
                None
            }
            Err(err) => return Err(err),
        };
        if first_marker(dir) != marker {
            return Err(GitUndoError::RepositoryInDoubt(Doubt::Changed));
        }
        Ok(Self { marker, repository })
    }

    pub fn git_dir(&self) -> Option<&Path> {
        self.repository.as_ref().map(|r| r.git_dir.as_path())
    }

    // CONCURRENCY: a program can put a `.git` into the folder after it was compared and before Git starts, so Git is told which repository to use. A `.git` folder in `dir` itself needs no telling: it is found first in any case.
    pub(crate) fn pins(&self, dir: &Path) -> Vec<(&'static str, PathBuf)> {
        let Some(repository) = &self.repository else {
            return vec![("GIT_DIR", PathBuf::from(NO_REPOSITORY))];
        };
        let own_folder = self
            .marker
            .as_ref()
            .is_some_and(|m| m.pointer.is_none() && m.path.parent() == Some(dir));
        if own_folder {
            return Vec::new();
        }
        let mut pins = vec![("GIT_DIR", repository.git_dir.clone())];
        if let Some(top) = &repository.work_tree {
            pins.push(("GIT_WORK_TREE", top.clone()));
        }
        pins
    }
}

impl Shelf {
    fn load(file: &Path) -> Self {
        let read = match fs::read(file) {
            Ok(raw) => serde_json::from_slice(&raw).ok(),
            Err(err) => (err.kind() == io::ErrorKind::NotFound).then(Self::default),
        };
        read.unwrap_or(Self {
            confirm_unknown: true,
            folders: BTreeMap::new(),
        })
    }

    fn save(&self, file: &Path) -> io::Result<()> {
        let raw = serde_json::to_vec_pretty(self)?;
        let fresh = file.with_extension(format!("new-{}", std::process::id()));
        let written = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&fresh)
            .and_then(|mut out| {
                out.write_all(&raw)?;
                out.sync_all()
            })
            .and_then(|()| fs::rename(&fresh, file));
        if written.is_err() {
            let _ = fs::remove_file(&fresh);
        }
        written
    }
}

impl Default for Book {
    fn default() -> Self {
        Self::new()
    }
}

impl Book {
    const fn new() -> Self {
        Self {
            shelves: BTreeMap::new(),
            loose: BTreeMap::new(),
            doubtful: BTreeSet::new(),
        }
    }

    pub fn open(&mut self, file: &Path) {
        self.shelf(file);
    }

    fn shelf(&mut self, file: &Path) -> &mut Shelf {
        self.shelves
            .entry(file.to_path_buf())
            .or_insert_with(|| Shelf::load(file))
    }

    pub fn known(&self, dir: &Path) -> Option<&Identity> {
        self.shelves
            .values()
            .find_map(|shelf| shelf.folders.get(dir))
            .or_else(|| self.loose.get(dir))
    }

    fn is_kept_in(&self, dir: &Path, file: &Path) -> bool {
        self.shelves
            .get(file)
            .is_some_and(|shelf| shelf.folders.contains_key(dir))
    }

    // RATIONALE: `None` means this folder is seen for the first time.
    pub fn verdict(&self, dir: &Path) -> Option<Result<Identity, Doubt>> {
        if self.doubtful.contains(dir) {
            return Some(Err(Doubt::Unknown));
        }
        let known = self.known(dir)?;
        Some(if known.marker == first_marker(dir) {
            Ok(known.clone())
        } else {
            Err(Doubt::Changed)
        })
    }

    // RATIONALE: a worktree keeps its data inside the repository it belongs to, so it is saved wherever that one is.
    fn file_of_owner(&self, identity: &Identity) -> Option<PathBuf> {
        let git_dir = identity.git_dir()?;
        let owns = |known: &Identity| known.git_dir().is_some_and(|d| git_dir.starts_with(d));
        self.shelves
            .iter()
            .find(|(_, shelf)| shelf.folders.values().any(owns))
            .map(|(file, _)| file.clone())
    }

    pub fn record(
        &mut self,
        dir: &Path,
        file: Option<&Path>,
        found: Identity,
    ) -> Result<Identity, Doubt> {
        let found = self.loose.get(dir).cloned().unwrap_or(found);
        let file = file
            .map(Path::to_path_buf)
            .or_else(|| self.file_of_owner(&found));
        let Some(file) = file else {
            self.loose.insert(dir.to_path_buf(), found.clone());
            return Ok(found);
        };
        let must_ask = self.shelf(&file).confirm_unknown;
        if must_ask || self.accept(dir, Some(&file), found.clone()).is_err() {
            self.doubtful.insert(dir.to_path_buf());
            return Err(Doubt::Unknown);
        }
        Ok(found)
    }

    pub fn accept(
        &mut self,
        dir: &Path,
        file: Option<&Path>,
        identity: Identity,
    ) -> io::Result<()> {
        let file = file
            .map(Path::to_path_buf)
            .or_else(|| self.file_of_owner(&identity));
        let Some(file) = file else {
            self.loose.insert(dir.to_path_buf(), identity);
            return Ok(());
        };
        let shelf = self.shelf(&file);
        let before = shelf.folders.insert(dir.to_path_buf(), identity);
        if let Err(err) = shelf.save(&file) {
            match before {
                Some(before) => shelf.folders.insert(dir.to_path_buf(), before),
                None => shelf.folders.remove(dir),
            };
            return Err(err);
        }
        self.loose.remove(dir);
        self.doubtful.remove(dir);
        Ok(())
    }

    fn forget(&mut self, dir: &Path) {
        self.loose.remove(dir);
        self.doubtful.remove(dir);
        for (file, shelf) in &mut self.shelves {
            if shelf.folders.remove(dir).is_some() {
                let _ = shelf.save(file);
            }
        }
    }
}

// Security invariant: the first use of a folder records its repository, and every later use compares with that record. Only the user can replace a record.
pub(crate) fn settle(dir: &Path) -> Result<Option<Identity>, Doubt> {
    let Ok(dir) = fs::canonicalize(dir) else {
        return Ok(None);
    };
    let known = book().verdict(&dir);
    if let Some(verdict) = known {
        return verdict.map(Some);
    }
    first_use(&dir, None)
}

fn first_use(dir: &Path, file: Option<&Path>) -> Result<Option<Identity>, Doubt> {
    match Identity::look(dir) {
        Ok(found) => {
            let mut book = book();
            let settled = match file {
                Some(file) => book.is_kept_in(dir, file),
                None => book.known(dir).is_some(),
            };
            if settled {
                return book.verdict(dir).transpose();
            }
            book.record(dir, file, found).map(Some)
        }
        Err(GitUndoError::RepositoryInDoubt(doubt)) => Err(doubt),
        // RATIONALE: Git cannot use this folder now and says why by itself on the next call.
        Err(_) => Ok(None),
    }
}

// RATIONALE: called whenever a project is opened or used, so its repository is on record, in a file that survives a restart, before any model has worked in it.
pub fn remember(dir: &Path, file: &Path) {
    let Ok(dir) = fs::canonicalize(dir) else {
        return;
    };
    let kept = {
        let mut book = book();
        book.open(file);
        book.is_kept_in(&dir, file)
    };
    if !kept {
        let _ = first_use(&dir, Some(file));
    }
}

pub fn doubt(dir: &Path) -> Option<Doubt> {
    settle(dir).err()
}

pub fn review(dir: &Path) -> Result<Review, GitUndoError> {
    let dir = fs::canonicalize(dir).map_err(|e| GitUndoError::GitCommandFailed(e.to_string()))?;
    let now = Identity::look(&dir)?;
    let doubt = settle(&dir).err();
    let before = book().known(&dir).cloned();
    Ok(Review { before, now, doubt })
}

pub fn accept(dir: &Path, file: &Path, identity: Identity) -> io::Result<()> {
    book().accept(&fs::canonicalize(dir)?, Some(file), identity)
}

// RATIONALE: a worktree Studio has just made may reuse the path of one that is gone.
pub(crate) fn adopt(dir: &Path) -> Result<(), GitUndoError> {
    let identity = Identity::look(dir)?;
    book().accept(dir, None, identity).map_err(io_err)
}

pub(crate) fn forget(dir: &Path) {
    book().forget(dir);
}
