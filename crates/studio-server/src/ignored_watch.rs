use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::ops::Bound;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
use studio_workbench::safe_git::{git, submodule_paths};

const RECORDS: &str = "ignored_changes.json";
const MAX_FILES: usize = 20_000;
// RATIONALE: an ignored folder larger than this is dependencies or build output. The page says such folders are not checked.
const MAX_IGNORED_FOLDER: usize = 200;
const MAX_KEPT_FILES: usize = 50;
const MAX_KEPT_FILE_BYTES: u64 = 64 * 1024;
const MAX_KEPT_BYTES: u64 = 1024 * 1024;
const MAX_TURNS: usize = 50;
const MAX_NAMED: usize = 20;
const GIT_SETTINGS: [&str; 3] = ["config", "hooks", "info"];

static SEQ: AtomicU64 = AtomicU64::new(0);

// OS-INVARIANT: a program can set the modification time back but not the change time, so an edit always shows here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Mark {
    size: u64,
    modified: (i64, i64),
    changed: (i64, i64),
    inode: u64,
    single: bool,
}

impl Mark {
    fn of(meta: &fs::Metadata) -> Self {
        Self {
            size: meta.size(),
            modified: (meta.mtime(), meta.mtime_nsec()),
            changed: (meta.ctime(), meta.ctime_nsec()),
            inode: meta.ino(),
            single: meta.is_file() && meta.nlink() == 1,
        }
    }

    fn at(path: &Path) -> Option<Self> {
        fs::symlink_metadata(path).ok().map(|m| Self::of(&m))
    }
}

// RATIONALE: files the project's Git does not record: ignored ones, and everything inside a repository of its own. `complete` is false when there were too many to look at.
#[derive(Debug, Default)]
struct Listing {
    files: BTreeMap<String, Mark>,
    complete: bool,
}

struct Kept {
    bytes: Vec<u8>,
    mode: u32,
}

// Security invariant: what is kept here is often a password file, so it stays in memory and is never written to Studio's own folder, logged or sent anywhere.
pub(crate) struct Watch {
    before: Listing,
    kept: BTreeMap<String, Kept>,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct Outcome {
    pub undoable: Vec<String>,
    pub lost: Vec<String>,
    pub added: Vec<String>,
    pub complete: bool,
}

impl Outcome {
    pub(crate) fn paths(&self) -> impl Iterator<Item = &String> {
        self.undoable.iter().chain(&self.lost).chain(&self.added)
    }

    // RATIONALE: files that are only new are left alone by an undo, so they are no reason to offer one.
    pub(crate) fn nothing_to_keep(&self) -> bool {
        self.undoable.is_empty() && self.lost.is_empty()
    }

    pub(crate) fn cannot_undo(&mut self) {
        self.lost.append(&mut self.undoable);
        self.lost.sort();
    }
}

// RATIONALE: a repository downloaded into the project brings thousands of files. Then the folders that hold them are named instead, so the list stays readable and nothing is left out.
pub(crate) fn in_short(paths: &[String]) -> Vec<String> {
    let cut = |path: &String, depth: usize| match path.match_indices('/').nth(depth) {
        Some((at, _)) => path[..=at].to_string(),
        None => path.clone(),
    };
    let deepest = paths.iter().map(|p| p.matches('/').count()).max();
    let mut depth = deepest.unwrap_or(0);
    loop {
        let named: BTreeSet<String> = paths.iter().map(|p| cut(p, depth)).collect();
        if named.len() <= MAX_NAMED || depth == 0 {
            return named.into_iter().collect();
        }
        depth -= 1;
    }
}

fn listed(ws_root: &Path, more: &[&str]) -> Option<BTreeSet<String>> {
    let args = [&["ls-files", "-z", "--others", "--exclude-standard"], more].concat();
    let out = git(ws_root, &args).output().ok()?;
    out.status.success().then(|| {
        String::from_utf8_lossy(&out.stdout)
            .split('\0')
            .filter(|rel| !rel.is_empty())
            .map(str::to_string)
            .collect()
    })
}

// Security invariant: links are recorded as links and never followed, so nothing outside the project is looked at.
fn walk(ws_root: &Path, folder: &str, limit: usize) -> Option<Vec<(String, Mark)>> {
    let mut found = Vec::new();
    let mut waiting = vec![folder.to_string()];
    let mut seen = 0;
    while let Some(at) = waiting.pop() {
        let Ok(entries) = fs::read_dir(ws_root.join(&at)) else {
            continue;
        };
        let in_git = Path::new(&at).file_name().is_some_and(|n| n == ".git");
        for entry in entries.flatten() {
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            if in_git && !GIT_SETTINGS.contains(&name.as_str()) {
                continue;
            }
            if name.ends_with(".sample") && at.ends_with(".git/hooks") {
                continue;
            }
            seen += 1;
            if seen > limit {
                return None;
            }
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            let rel = format!("{at}/{name}");
            if meta.is_dir() {
                waiting.push(rel);
            } else {
                found.push((rel, Mark::of(&meta)));
            }
        }
    }
    Some(found)
}

fn list(ws_root: &Path, most: usize) -> Option<Listing> {
    let ignored = listed(ws_root, &["--ignored", "--directory"])?;
    let loose = listed(ws_root, &[])?;
    let mut found = Listing {
        files: BTreeMap::new(),
        complete: true,
    };
    for rel in &ignored {
        let Some(folder) = rel.strip_suffix('/') else {
            if found.files.len() >= most {
                found.complete = false;
                break;
            }
            let mark = Mark::at(&ws_root.join(rel));
            found.files.extend(mark.map(|m| (rel.clone(), m)));
            continue;
        };
        // OS-INVARIANT: Git names a folder that merely contains ignored files together with those files, and a folder that is ignored itself alone.
        let after = (Bound::Excluded(rel.as_str()), Bound::Unbounded);
        let named_with_files = ignored
            .range::<str, _>(after)
            .next()
            .is_some_and(|next| next.starts_with(rel.as_str()));
        if !named_with_files {
            let inside = walk(ws_root, folder, MAX_IGNORED_FOLDER);
            found.files.extend(inside.into_iter().flatten());
        }
    }
    let repositories = loose
        .into_iter()
        .filter_map(|rel| rel.strip_suffix('/').map(str::to_string))
        .chain(submodule_paths(ws_root));
    for folder in repositories {
        let room = most.saturating_sub(found.files.len());
        match walk(ws_root, &folder, room) {
            Some(inside) => found.files.extend(inside),
            None => found.complete = false,
        }
    }
    Some(found)
}

// Security invariant: a folder on the way may have become a link to somewhere else, so each one is looked at before a file is read or written through it.
fn inside(ws_root: &Path, rel: &str) -> Option<PathBuf> {
    let rel = Path::new(rel);
    if !rel.components().all(|c| matches!(c, Component::Normal(_))) {
        return None;
    }
    let real = rel
        .ancestors()
        .skip(1)
        .filter(|a| !a.as_os_str().is_empty())
        .all(|a| match fs::symlink_metadata(ws_root.join(a)) {
            Ok(meta) => meta.is_dir(),
            Err(error) => error.kind() == io::ErrorKind::NotFound,
        });
    real.then(|| ws_root.join(rel))
}

fn read_small(ws_root: &Path, rel: &str, expected: Mark) -> Option<Kept> {
    if !expected.single || expected.size > MAX_KEPT_FILE_BYTES {
        return None;
    }
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(inside(ws_root, rel)?)
        .ok()?;
    let meta = file.metadata().ok()?;
    if Mark::of(&meta) != expected {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(MAX_KEPT_FILE_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    (bytes.len() as u64 == expected.size).then(|| Kept {
        bytes,
        mode: meta.mode() & 0o7777,
    })
}

impl Watch {
    // RATIONALE: `None` means Git gave no list; the turn then reports that nothing could be compared, as it does for the other files.
    pub(crate) fn start(ws_root: &Path) -> Option<Self> {
        let before = list(ws_root, MAX_FILES)?;
        let mut order: Vec<(&String, &Mark)> = before.files.iter().collect();
        // RATIONALE: there is room for a few files only, and the ones people edit by hand sit near the top of a project.
        order.sort_by_key(|(rel, mark)| (rel.matches('/').count(), mark.size));
        let mut kept = BTreeMap::new();
        let mut total = 0;
        for (rel, mark) in order {
            if kept.len() >= MAX_KEPT_FILES {
                break;
            }
            if total + mark.size > MAX_KEPT_BYTES {
                continue;
            }
            if let Some(content) = read_small(ws_root, rel, *mark) {
                total += mark.size;
                kept.insert(rel.clone(), content);
            }
        }
        Some(Self { before, kept })
    }

    pub(crate) fn finish(mut self, ws_root: &Path) -> Option<(Outcome, Backup)> {
        let mut outcome = Outcome::default();
        let mut backup = Backup::default();
        let after = list(ws_root, MAX_FILES)?;
        outcome.complete = self.before.complete && after.complete;
        let names: BTreeSet<&String> = self.before.files.keys().chain(after.files.keys()).collect();
        for rel in names {
            let (was, now) = (self.before.files.get(rel), after.files.get(rel));
            if was == now {
                continue;
            }
            let Some(content) = self.kept.remove(rel) else {
                let list = if was.is_some() || !self.before.complete {
                    &mut outcome.lost
                } else {
                    &mut outcome.added
                };
                list.push(rel.clone());
                continue;
            };
            let same = now
                .and_then(|mark| read_small(ws_root, rel, *mark))
                .is_some_and(|c| c.bytes == content.bytes && c.mode == content.mode);
            if !same {
                let after = now.copied();
                // RATIONALE: a file can also be gone because something else took its place, and then there is nothing to put it back into.
                if inside(ws_root, rel).is_none_or(|path| Mark::at(&path) != after) {
                    outcome.lost.push(rel.clone());
                    continue;
                }
                outcome.undoable.push(rel.clone());
                let before = self.before.files[rel];
                let edited_between = false;
                let saved = Saved {
                    content,
                    before,
                    after,
                    edited_between,
                };
                backup.0.insert(rel.clone(), saved);
            }
        }
        Some((outcome, backup))
    }
}

struct Saved {
    content: Kept,
    before: Mark,
    after: Option<Mark>,
    // RATIONALE: someone else edited the file between two of the turns being undone, so putting the oldest content back would lose that edit.
    edited_between: bool,
}

#[derive(Default)]
pub(crate) struct Backup(BTreeMap<String, Saved>);

struct Turn {
    checkpoint_id: String,
    backup: Backup,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Names {
    undoable: Vec<String>,
    lost: Vec<String>,
}

#[derive(Default)]
struct Shelf {
    turns: Vec<Turn>,
    names: BTreeMap<String, Names>,
    file: Option<PathBuf>,
}

#[derive(Default)]
pub(crate) struct IgnoredBackups(Mutex<Shelf>);

#[derive(Debug, Default, PartialEq, Eq, Serialize)]
pub(crate) struct Undoable {
    undoable: Vec<String>,
    lost: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct Left {
    path: String,
    reason: &'static str,
}

#[derive(Debug, Default, PartialEq, Eq, Serialize)]
pub(crate) struct Restored {
    pub restored: Vec<String>,
    pub kept: Vec<Left>,
}

// Security invariant: printing the state of the server must not print what the files held.
impl std::fmt::Debug for IgnoredBackups {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("IgnoredBackups")
    }
}

impl IgnoredBackups {
    // RATIONALE: only the names are saved, so that after a restart the page can still say which files a checkpoint can no longer bring back.
    pub(crate) fn open(data_dir: &Path) -> Self {
        let file = data_dir.join(RECORDS);
        let names = fs::read(&file)
            .ok()
            .and_then(|raw| serde_json::from_slice(&raw).ok())
            .unwrap_or_default();
        Self(Mutex::new(Shelf {
            turns: Vec::new(),
            names,
            file: Some(file),
        }))
    }

    fn shelf(&self) -> MutexGuard<'_, Shelf> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    // RATIONALE: `existing` are the checkpoints the user can still see; whatever belongs to any other is dropped.
    pub(crate) fn keep(
        &self,
        checkpoint_id: &str,
        existing: &BTreeSet<String>,
        outcome: &Outcome,
        backup: Backup,
    ) {
        let mut shelf = self.shelf();
        let names = Names {
            undoable: outcome.undoable.clone(),
            lost: in_short(&outcome.lost),
        };
        shelf.names.insert(checkpoint_id.to_string(), names);
        shelf.turns.push(Turn {
            checkpoint_id: checkpoint_id.to_string(),
            backup,
        });
        shelf.names.retain(|id, _| existing.contains(id));
        shelf.turns.retain(|t| existing.contains(&t.checkpoint_id));
        let extra = shelf.turns.len().saturating_sub(MAX_TURNS);
        shelf.turns.drain(..extra);
        shelf.save();
    }

    pub(crate) fn view(&self, checkpoint_id: &str) -> Undoable {
        let shelf = self.shelf();
        let Some(names) = shelf.names.get(checkpoint_id) else {
            return Undoable::default();
        };
        let held = shelf
            .turns
            .iter()
            .find(|t| t.checkpoint_id == checkpoint_id);
        let (undoable, gone) = names
            .undoable
            .iter()
            .cloned()
            .partition(|path| held.is_some_and(|t| t.backup.0.contains_key(path)));
        Undoable {
            undoable,
            lost: [gone, names.lost.clone()].concat(),
        }
    }

    // RATIONALE: going back to a checkpoint also undoes the turns after it, so the oldest content of each file is put back, and only if the file is still as the newest of those turns left it.
    pub(crate) fn restore(&self, ws_root: &Path, undone: &BTreeSet<String>) -> Restored {
        let mut shelf = self.shelf();
        let (turns, rest): (Vec<Turn>, Vec<Turn>) = shelf
            .turns
            .drain(..)
            .partition(|t| undone.contains(&t.checkpoint_id));
        shelf.turns = rest;
        let mut named: BTreeSet<String> = BTreeSet::new();
        for id in undone {
            let names = shelf.names.remove(id).unwrap_or_default();
            named.extend(names.undoable.into_iter().chain(names.lost));
        }
        shelf.save();
        drop(shelf);
        let mut wanted: BTreeMap<String, Saved> = BTreeMap::new();
        for (path, saved) in turns.into_iter().flat_map(|t| t.backup.0) {
            match wanted.get_mut(&path) {
                Some(first) => {
                    first.edited_between |= first.after != Some(saved.before);
                    first.after = saved.after;
                }
                None => {
                    wanted.insert(path, saved);
                }
            }
        }
        let mut done = Restored::default();
        for path in named {
            match wanted
                .get(&path)
                .map(|saved| put_back(ws_root, &path, saved))
            {
                Some(Ok(())) => done.restored.push(path),
                Some(Err(reason)) => done.kept.push(Left { path, reason }),
                None => done.kept.push(Left {
                    path,
                    reason: "no_backup",
                }),
            }
        }
        done
    }
}

impl Shelf {
    fn save(&self) {
        let (Some(file), Ok(raw)) = (&self.file, serde_json::to_vec(&self.names)) else {
            return;
        };
        let fresh = file.with_extension(format!("new-{}", std::process::id()));
        if write_new(&fresh, &raw, 0o600)
            .and_then(|()| fs::rename(&fresh, file))
            .is_err()
        {
            let _ = fs::remove_file(&fresh);
        }
    }
}

fn write_new(path: &Path, bytes: &[u8], mode: u32) -> io::Result<()> {
    let _ = fs::remove_file(path);
    let mut out = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?;
    out.write_all(bytes)?;
    File::set_permissions(&out, fs::Permissions::from_mode(mode))?;
    out.sync_all()
}

fn put_back(ws_root: &Path, rel: &str, saved: &Saved) -> Result<(), &'static str> {
    let path = inside(ws_root, rel).ok_or("folder_changed")?;
    if saved.edited_between || Mark::at(&path) != saved.after {
        return Err("changed_after_turn");
    }
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder).map_err(|_| "write_failed")?;
    }
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let fresh = path.with_file_name(format!(".{name}.studio-{}-{seq}", std::process::id()));
    write_new(&fresh, &saved.content.bytes, saved.content.mode)
        .and_then(|()| fs::rename(&fresh, &path))
        .map_err(|_| {
            let _ = fs::remove_file(&fresh);
            "write_failed"
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    struct Project {
        root: PathBuf,
        shelf: IgnoredBackups,
    }

    impl Drop for Project {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(self.root.parent().unwrap());
        }
    }

    fn git_in(dir: &Path, args: &[&str]) {
        let done = Command::new("git").args(args).current_dir(dir).status();
        assert!(done.unwrap().success(), "{args:?}");
    }

    fn set(paths: &[&str]) -> BTreeSet<String> {
        paths.iter().map(ToString::to_string).collect()
    }

    impl Project {
        fn new(tag: &str) -> Self {
            let top = std::env::temp_dir().join(format!("sn-ignored-{tag}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&top);
            fs::create_dir_all(top.join("ws/lib")).unwrap();
            fs::create_dir_all(top.join("data")).unwrap();
            let top = fs::canonicalize(&top).unwrap();
            let project = Self {
                root: top.join("ws"),
                shelf: IgnoredBackups::open(&top.join("data")),
            };
            git_in(&project.root, &["init", "-q"]);
            git_in(&project.root.join("lib"), &["init", "-q"]);
            project.write(".gitignore", ".env*\nbig/\nsmall/\n");
            project.write(".env", "KEY=1\n");
            project.write("lib/a.txt", "one\n");
            project.write("small/x.json", "{}\n");
            project.write("conf/.env.y", "Y=1\n");
            project.write("conf/plain", "p\n");
            project
        }

        fn at(&self, rel: &str) -> PathBuf {
            self.root.join(rel)
        }

        fn write(&self, rel: &str, text: &str) {
            let path = self.at(rel);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }

        fn read(&self, rel: &str) -> String {
            fs::read_to_string(self.at(rel)).unwrap_or_else(|e| format!("{:?}", e.kind()))
        }

        fn turn(&self, id: &str, existing: &[&str], edit: impl FnOnce(&Self)) -> Outcome {
            let watch = Watch::start(&self.root).unwrap();
            edit(self);
            let (outcome, backup) = watch.finish(&self.root).unwrap();
            self.shelf.keep(id, &set(existing), &outcome, backup);
            outcome
        }

        fn left(&self) -> Vec<String> {
            let mut names: Vec<String> = fs::read_dir(&self.root)
                .unwrap()
                .map(|e| e.unwrap().file_name().into_string().unwrap())
                .filter(|n| n.contains("studio-"))
                .collect();
            names.sort();
            names
        }
    }

    fn kept(result: &Restored) -> Vec<(&str, &str)> {
        result
            .kept
            .iter()
            .map(|l| (l.path.as_str(), l.reason))
            .collect()
    }

    #[test]
    fn contract_ignored_watch_positive_puts_back_what_a_turn_changed() {
        let p = Project::new("back");
        fs::set_permissions(p.at(".env"), fs::Permissions::from_mode(0o640)).unwrap();
        let quiet = p.turn("quiet", &["quiet"], |p| {
            p.write("README", "tracked by Git\n");
            p.write("conf/plain", "q\n");
            git_in(&p.at("lib"), &["add", "a.txt"]);
        });
        assert!(
            quiet.complete && quiet.paths().next().is_none(),
            "{quiet:?}"
        );
        let outcome = p.turn("one", &["one"], |p| {
            let was = fs::metadata(p.at(".env")).unwrap().modified().unwrap();
            p.write(".env", "KEY=2\n");
            let file = OpenOptions::new().write(true).open(p.at(".env"));
            file.unwrap().set_modified(was).unwrap();
            p.write("lib/a.txt", "two\n");
            p.write("lib/.git/hooks/pre-commit", "#!/bin/sh\n");
            fs::remove_dir_all(p.at("small")).unwrap();
            p.write(".env.new", "NEW=1\n");
        });
        assert_eq!(outcome.undoable, [".env", "lib/a.txt", "small/x.json"]);
        assert_eq!(outcome.added, [".env.new", "lib/.git/hooks/pre-commit"]);
        assert!(outcome.lost.is_empty() && outcome.complete);
        assert_eq!(p.shelf.view("one").undoable, outcome.undoable);
        assert_eq!(p.shelf.view("other"), Undoable::default());

        p.turn("two", &["one", "two"], |p| p.write(".env", "KEY=3\n"));
        let done = p.shelf.restore(&p.root, &set(&["one", "two"]));
        assert_eq!(done.restored, [".env", "lib/a.txt", "small/x.json"]);
        assert!(done.kept.is_empty(), "{done:?}");
        assert_eq!(p.read(".env"), "KEY=1\n");
        assert_eq!(p.read("lib/a.txt"), "one\n");
        assert_eq!(p.read("small/x.json"), "{}\n");
        assert_eq!(p.read(".env.new"), "NEW=1\n");
        let mode = fs::metadata(p.at(".env")).unwrap().mode() & 0o7777;
        assert_eq!(mode, 0o640);
        assert_eq!(p.shelf.view("one"), Undoable::default());
        assert!(p.left().is_empty(), "{:?}", p.left());
    }

    #[test]
    fn contract_ignored_watch_negative_never_overwrites_a_later_edit() {
        let p = Project::new("later");
        p.turn("one", &["one"], |p| p.write(".env", "KEY=2\n"));
        p.write(".env", "MINE=1\n");
        let done = p.shelf.restore(&p.root, &set(&["one"]));
        assert_eq!(kept(&done), [(".env", "changed_after_turn")]);
        assert_eq!(p.read(".env"), "MINE=1\n");

        p.turn("two", &["two"], |p| p.write(".env", "KEY=3\n"));
        p.write(".env", "MINE=2\n");
        p.turn("three", &["two", "three"], |p| p.write(".env", "KEY=4\n"));
        let done = p.shelf.restore(&p.root, &set(&["two", "three"]));
        assert_eq!(kept(&done), [(".env", "changed_after_turn")]);
        assert_eq!(p.read(".env"), "KEY=4\n");

        p.turn("four", &["four"], |p| {
            fs::remove_file(p.at("small/x.json")).unwrap()
        });
        fs::remove_dir(p.at("small")).unwrap();
        let outside = p.root.parent().unwrap().join("data");
        std::os::unix::fs::symlink(&outside, p.at("small")).unwrap();
        let done = p.shelf.restore(&p.root, &set(&["four"]));
        assert_eq!(kept(&done), [("small/x.json", "folder_changed")]);
        assert!(!outside.join("x.json").exists());
    }

    #[test]
    fn contract_ignored_watch_negative_names_what_it_could_not_keep() {
        let p = Project::new("lost");
        p.write(".env.big", &"x".repeat(70_000));
        p.write(".env.twin", "a\n");
        fs::hard_link(p.at(".env.twin"), p.at(".env.other")).unwrap();
        std::os::unix::fs::symlink("lib/a.txt", p.at(".env.link")).unwrap();
        for n in 0..=MAX_IGNORED_FOLDER {
            p.write(&format!("big/{n}"), "1");
        }
        let outcome = p.turn("one", &["one"], |p| {
            p.write(".env.big", &"y".repeat(70_000));
            p.write(".env.twin", "b\n");
            fs::remove_file(p.at(".env.link")).unwrap();
            std::os::unix::fs::symlink("README", p.at(".env.link")).unwrap();
            p.write("big/0", "2");
            fs::remove_file(p.at("lib/a.txt")).unwrap();
            fs::create_dir(p.at("lib/a.txt")).unwrap();
        });
        let lost = [
            ".env.big",
            ".env.link",
            ".env.other",
            ".env.twin",
            "lib/a.txt",
        ];
        assert_eq!(outcome.lost, lost);
        assert!(outcome.undoable.is_empty() && outcome.added.is_empty() && outcome.complete);
        assert_eq!(p.shelf.view("one").lost, lost);
        let done = p.shelf.restore(&p.root, &set(&["one"]));
        assert!(done.restored.is_empty() && done.kept.iter().all(|l| l.reason == "no_backup"));
        assert_eq!(p.read(".env.twin"), "b\n");
        assert!(walk(&p.root, "lib", 1).is_none());
        assert!(inside(&p.root, "../data/x").is_none() && inside(&p.root, "/etc/hosts").is_none());
    }

    #[test]
    fn contract_ignored_watch_negative_keeps_only_a_few_small_files() {
        let p = Project::new("limits");
        let name = |n: usize| {
            if n < 5 {
                format!(".env.{n}")
            } else {
                format!("small/{n}")
            }
        };
        let all = |p: &Project, text: &str| (0..60).for_each(|n| p.write(&name(n), text));
        all(&p, "1");
        let outcome = p.turn("many", &["many"], |p| all(p, "2"));
        // RATIONALE: the unchanged `.env` holds one of the 50 places.
        assert_eq!((outcome.undoable.len(), outcome.lost.len()), (49, 11));
        assert!((0..5).all(|n| outcome.undoable.contains(&name(n))));

        all(&p, &"1".repeat(60_000));
        let outcome = p.turn("large", &["large"], |p| all(p, "2"));
        assert_eq!((outcome.undoable.len(), outcome.lost.len()), (17, 43));

        assert!(list(&p.root, 100).unwrap().complete);
        for most in [3, 63] {
            assert!(!list(&p.root, most).unwrap().complete, "{most}");
        }
    }

    #[test]
    fn contract_ignored_watch_positive_a_long_list_names_the_folders() {
        let few: Vec<String> = ["a", "lib/x/1", "lib/x/2"].map(String::from).to_vec();
        assert_eq!(in_short(&few), few);
        let mut many: Vec<String> = (0..300)
            .map(|n| format!("lib/src/{}/{n}", n % 30))
            .collect();
        many.extend(["lib/README".to_string(), ".env".to_string()]);
        assert_eq!(in_short(&many), [".env", "lib/README", "lib/src/"]);
        assert!(in_short(&[]).is_empty());
    }

    #[test]
    fn contract_ignored_watch_negative_a_restart_leaves_names_but_no_content() {
        let p = Project::new("restart");
        p.turn("one", &["one"], |p| p.write(".env", "SECRET=2\n"));
        let data = p.root.parent().unwrap().join("data");
        let saved = fs::read_to_string(data.join(RECORDS)).unwrap();
        assert!(saved.contains(".env") && !saved.contains("KEY=1") && !saved.contains("SECRET"));
        assert_eq!(
            fs::metadata(data.join(RECORDS)).unwrap().mode() & 0o777,
            0o600
        );
        assert_eq!(fs::read_dir(&data).unwrap().count(), 1);
        let again = IgnoredBackups::open(&data);
        let view = again.view("one");
        assert!(view.undoable.is_empty());
        assert_eq!(view.lost, [".env"]);
        let done = again.restore(&p.root, &set(&["one"]));
        assert_eq!(kept(&done), [(".env", "no_backup")]);
        assert_eq!(p.read(".env"), "SECRET=2\n");

        p.turn("two", &["two"], |p| p.write(".env", "KEY=5\n"));
        assert_eq!(p.shelf.view("one"), Undoable::default());
        assert_eq!(p.shelf.shelf().turns.len(), 1);
        fs::write(data.join(RECORDS), "not a list").unwrap();
        assert_eq!(IgnoredBackups::open(&data).view("two"), Undoable::default());
    }
}
