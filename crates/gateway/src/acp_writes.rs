use crate::claude_writes::{
    edited, unified_diff, CHANGED_WHILE_WAITING, MAX_FILE_BYTES, READ_ONLY_TURN,
};
use crate::live_adapters::{FileChangeProposal, TurnAccess, WriteGate, WriteProposal};
use rustix::fd::OwnedFd;
use rustix::fs::{
    fchmod, fstat, fsync, mkdirat, open, openat, renameat_with, unlinkat, AtFlags, FileType, Mode,
    OFlags, RenameFlags,
};
use rustix::io::Errno;
use serde_json::Value;
use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use studio_glacier::freeze_boundary::FreezeBoundary;

pub(crate) const STOPPED: &str = "本轮已经停止，没有修改。";
const NOT_SAVED: &str = "文件没有保存成功，原文件没有改动。";
const UNREADABLE: &str = "读不到这个文件，没有修改。";
const LINKED: &str = "路径里有符号链接，或者不是普通文件，没有修改。";
const OUTSIDE: &str = "这个路径不在当前项目里，没有修改。";
const GIT_PROTECTED: &str = ".git 里的文件不能由模型修改。";
const NOT_FOUND: &str = "文件不存在，没有改动。";
const DEST_EXISTS: &str = "目标路径已经存在，没有移动。";

// RATIONALE: ends with the name of the kept file, so the interface can translate the sentence and still show the name.
fn kept(name: &OsStr) -> String {
    let name = name.to_string_lossy();
    format!("写入时这个文件又被修改，没能恢复原状。换下来的内容没有删除，在同一目录：{name}")
}

pub(crate) struct Draft {
    root: PathBuf,
    rel: PathBuf,
    before: Option<Vec<u8>>,
    after: String,
    new_line_ends: bool,
}

// CONCURRENCY: lives exactly as long as one turn, so an approval that was not used by then is gone and a late write finds none.
pub(crate) struct TurnWrites {
    root: PathBuf,
    approved: Vec<Draft>,
    made: Vec<PathBuf>,
    pub(crate) saved: bool,
}

impl TurnWrites {
    pub(crate) fn new(root: &Path) -> Self {
        Self {
            root: root.to_path_buf(),
            approved: Vec::new(),
            made: Vec::new(),
            saved: false,
        }
    }

    pub(crate) fn permission(
        &mut self,
        tool_call: &Value,
        gate: &mut WriteGate<'_>,
    ) -> Option<Result<(), String>> {
        if tool_call.get("kind").and_then(Value::as_str) != Some("edit") {
            return None;
        }
        let [change] = tool_call.get("content")?.as_array()?.as_slice() else {
            return None;
        };
        if change.get("type").and_then(Value::as_str) != Some("diff") {
            return None;
        }
        let path = change.get("path")?.as_str()?;
        let text = change.get("newText")?.as_str()?;
        Some(self.ask(path, text, gate))
    }

    fn ask(&mut self, path: &str, text: &str, gate: &mut WriteGate<'_>) -> Result<(), String> {
        let mut draft = self.draft(path, text, gate)?;
        // RATIONALE: Gemini always shows plain line feeds here and keeps the file's own line ends in the write, so only the write can tell.
        draft.new_line_ends = false;
        gate.desk.approve(&draft.proposal())?;
        still_allowed(&draft, gate)?;
        // RATIONALE: the vendor program makes a missing folder itself and its sandbox refuses that, so the folder has to exist before it is told to go on.
        draft.folder(Some(&mut self.made))?;
        self.approved.retain(|d| d.rel != draft.rel);
        self.approved.push(draft);
        Ok(())
    }

    pub(crate) fn write(&mut self, params: &Value, gate: &mut WriteGate<'_>) -> Result<(), String> {
        let text = |key: &str| params.get(key).and_then(Value::as_str);
        let path = text("path").ok_or("缺少文件路径。")?;
        let draft = self.draft(path, text("content").ok_or("缺少文件内容。")?, gate)?;
        let shown = self.approved.iter().position(|d| d.rel == draft.rel);
        // Security invariant: an approval covers one write of exactly what the person saw; Gemini reads the file again after the approval and may send something else.
        let covered = shown
            .map(|i| self.approved.swap_remove(i))
            .is_some_and(|d| d.before == draft.before && lines(&d.after) == lines(&draft.after))
            && !draft.new_line_ends;
        if !covered {
            gate.desk.approve(&draft.proposal())?;
        }
        still_allowed(&draft, gate)?;
        self.save(&draft)
    }

    pub(crate) fn save(&mut self, draft: &Draft) -> Result<(), String> {
        draft.save(&mut self.made)?;
        self.saved = true;
        Ok(())
    }

    pub(crate) fn delete(&mut self, draft: &DeleteDraft) -> Result<(), String> {
        draft.delete()?;
        self.saved = true;
        Ok(())
    }

    pub(crate) fn move_file(&mut self, draft: &MoveDraft) -> Result<(), String> {
        draft.move_file(&mut self.made)?;
        self.saved = true;
        Ok(())
    }

    fn draft(&self, path: &str, text: &str, gate: &WriteGate<'_>) -> Result<Draft, String> {
        if *gate.access == TurnAccess::ReadOnly {
            return Err(READ_ONLY_TURN.to_string());
        }
        Draft::read(&self.root, path, |_| Ok(text.to_string())).map_err(str::to_string)
    }
}

impl Drop for TurnWrites {
    fn drop(&mut self) {
        // OS-INVARIANT: remove_dir takes only an empty folder and never follows a link, so a folder in use stays.
        for dir in self.made.iter().rev() {
            let _ = fs::remove_dir(dir);
        }
    }
}

pub(crate) fn still_allowed(draft: &Draft, gate: &mut WriteGate<'_>) -> Result<(), String> {
    if gate.stop.is_stopped() {
        return Err(STOPPED.to_string());
    }
    gate.desk.still_allowed(&draft.proposal())
}

fn lines(text: &str) -> String {
    text.replace("\r\n", "\n")
}

// RATIONALE: whether the text has Windows line ends and whether it has plain ones; None when it has a single line, because then nothing changes.
fn line_ends(text: &[u8]) -> Option<(bool, bool)> {
    let ends = |i: usize| text[i] == b'\n';
    let windows = |i: usize| i > 0 && text[i - 1] == b'\r';
    let found: Vec<bool> = (0..text.len()).filter(|i| ends(*i)).map(windows).collect();
    (!found.is_empty()).then(|| (found.contains(&true), found.contains(&false)))
}

impl Draft {
    fn read(
        root: &Path,
        raw: &str,
        change: impl FnOnce(Option<&str>) -> Result<String, &'static str>,
    ) -> Result<Self, &'static str> {
        Self::read_at(root, raw, None, change)
    }

    fn read_at(
        root: &Path,
        raw: &str,
        parent: Option<&OwnedFd>,
        change: impl FnOnce(Option<&str>) -> Result<String, &'static str>,
    ) -> Result<Self, &'static str> {
        let path = Path::new(raw);
        if !path.is_absolute() {
            return Err("请使用完整的文件路径。");
        }
        let real = if parent.is_some() {
            root.to_path_buf()
        } else {
            fs::canonicalize(root).map_err(|_| UNREADABLE)?
        };
        let rel = path
            .strip_prefix(&real)
            .or_else(|_| path.strip_prefix(root))
            .map_err(|_| OUTSIDE)?
            .to_path_buf();
        let plain = rel.components().all(|c| matches!(c, Component::Normal(_)));
        if !plain || rel.file_name().is_none() {
            return Err(OUTSIDE);
        }
        if has_git_component(&rel) {
            return Err(GIT_PROTECTED);
        }
        let mut draft = Self {
            root: real,
            rel,
            before: None,
            after: String::new(),
            new_line_ends: false,
        };
        if let Some(folder) = parent {
            draft.before = read_file(folder, draft.name())?.map(|(bytes, _)| bytes);
        } else if let Some(folder) = draft.folder(None)? {
            draft.before = read_file(&folder, draft.name())?.map(|(bytes, _)| bytes);
        }
        let before = draft.before.as_deref().map(std::str::from_utf8);
        let before = before
            .transpose()
            .map_err(|_| "这不是 UTF-8 文本文件，没有修改。")?;
        let after = change(before)?;
        if after.len() as u64 > MAX_FILE_BYTES {
            return Err("新内容超过 2 MB，无法给用户展示，没有修改。");
        }
        if after.contains('\0') {
            return Err("新内容不是文本，没有修改。");
        }
        let before = draft.before.as_deref().and_then(line_ends);
        let ends = line_ends(after.as_bytes());
        draft.new_line_ends = before.is_some() && ends.is_some() && before != ends;
        draft.after = after;
        Ok(draft)
    }

    // RATIONALE: a model writes plain line feeds, so a file with Windows line ends keeps them here instead of changing on every line.
    pub(crate) fn from_tool(root: &Path, edits: bool, arguments: &Value) -> Result<Self, String> {
        Self::from_tool_at(root, edits, arguments, None)
    }

    fn from_tool_at(
        root: &Path,
        edits: bool,
        arguments: &Value,
        parent: Option<&OwnedFd>,
    ) -> Result<Self, String> {
        let text = |key: &str| arguments.get(key).and_then(Value::as_str);
        let path = text("path").ok_or("缺少文件路径。")?;
        let change = |before: Option<&str>| {
            let windows = before.and_then(|b| line_ends(b.as_bytes())) == Some((true, false));
            let plain = |t: &str| if windows { lines(t) } else { t.to_string() };
            let after = if edits {
                let old = plain(text("old_string").ok_or("缺少要替换的原文。")?);
                let new = plain(text("new_string").ok_or("缺少替换后的内容。")?);
                let all = arguments.get("replace_all").and_then(Value::as_bool);
                let before = before.map(plain);
                edited(before.as_deref(), &old, &new, all.unwrap_or(false))?
            } else {
                plain(text("content").ok_or("缺少文件内容。")?)
            };
            Ok(if windows {
                after.replace('\n', "\r\n")
            } else {
                after
            })
        };
        Self::read_at(root, path, parent, change).map_err(str::to_string)
    }

    fn name(&self) -> &OsStr {
        self.rel.file_name().unwrap_or_default()
    }

    pub(crate) fn proposal(&self) -> WriteProposal {
        let after = lines(&self.after);
        let (kind, diff) = match &self.before {
            None => ("add", after),
            Some(before) => (
                "update",
                unified_diff(&lines(&String::from_utf8_lossy(before)), &after),
            ),
        };
        WriteProposal::Files {
            changes: vec![FileChangeProposal {
                path: self.root.join(&self.rel).to_string_lossy().into_owned(),
                kind: kind.to_string(),
                move_path: None,
                diff,
                new_line_ends: self.new_line_ends,
            }],
        }
    }

    // OS-INVARIANT: each folder is opened from the one above it without following links, so nothing swapped in later can lead the write out of the project.
    fn folder(&self, mut made: Option<&mut Vec<PathBuf>>) -> Result<Option<OwnedFd>, &'static str> {
        let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let mut at = open(&self.root, flags, Mode::empty()).map_err(|_| UNREADABLE)?;
        let mut path = self.root.clone();
        for part in self.rel.parent().into_iter().flat_map(Path::components) {
            path.push(part);
            let name = part.as_os_str();
            at = match (openat(&at, name, flags, Mode::empty()), &mut made) {
                (Ok(next), _) => next,
                (Err(Errno::NOENT), None) => return Ok(None),
                (Err(Errno::NOENT), Some(made)) => {
                    mkdirat(&at, name, Mode::from_raw_mode(0o777)).map_err(|_| NOT_SAVED)?;
                    made.push(path.clone());
                    openat(&at, name, flags, Mode::empty()).map_err(|_| LINKED)?
                }
                (Err(_), _) => return Err(LINKED),
            };
        }
        Ok(Some(at))
    }

    fn save(&self, made: &mut Vec<PathBuf>) -> Result<(), String> {
        let folder = self.folder(Some(made))?.ok_or(NOT_SAVED)?;
        self.save_in(&folder)
    }

    fn save_in(&self, folder: &OwnedFd) -> Result<(), String> {
        let now = read_file(folder, self.name())?;
        if now.as_ref().map(|(bytes, _)| bytes) != self.before.as_ref() {
            return Err(CHANGED_WHILE_WAITING.to_string());
        }
        if self.before.as_deref() == Some(self.after.as_bytes()) {
            return Ok(());
        }
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let staged = format!(
            ".studio-next-write-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        );
        let staged = OsStr::new(&staged);
        self.stage(folder, staged, now.map(|(_, mode)| mode))?;
        self.swap_in(folder, staged, |how| {
            renameat_with(folder, staged, folder, self.name(), how)
        })
    }

    fn stage(
        &self,
        folder: &OwnedFd,
        staged: &OsStr,
        mode: Option<Mode>,
    ) -> Result<(), &'static str> {
        let flags = OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC;
        let first = Mode::from_raw_mode(if mode.is_some() { 0o600 } else { 0o666 });
        // RATIONALE: a name that is already taken belongs to someone else, so only a file made here is removed when the rest fails.
        let mut file = File::from(openat(folder, staged, flags, first).map_err(|_| NOT_SAVED)?);
        let filled = mode
            .map_or(Ok(()), |mode| fchmod(&file, mode))
            .map_err(std::io::Error::from)
            .and_then(|()| file.write_all(self.after.as_bytes()))
            .and_then(|()| Ok(fsync(&file)?));
        filled.map_err(|_| {
            let _ = unlinkat(folder, staged, AtFlags::empty());
            NOT_SAVED
        })
    }

    // CONCURRENCY: comparing the old file after the two have traded places leaves no moment in which an edit made just now could be lost.
    fn swap_in(
        &self,
        folder: &OwnedFd,
        staged: &OsStr,
        mut trade: impl FnMut(RenameFlags) -> Result<(), Errno>,
    ) -> Result<(), String> {
        let refused = |e: Errno| match e {
            Errno::EXIST | Errno::NOENT => CHANGED_WHILE_WAITING,
            Errno::NOTSUP | Errno::INVAL => "这个磁盘不支持安全地替换文件，没有修改。",
            _ => NOT_SAVED,
        };
        let staged_is = |known: Option<&[u8]>| match read_file(folder, staged) {
            Ok(found) => found.as_ref().map(|(bytes, _)| bytes.as_slice()) == known,
            Err(_) => false,
        };
        let before = self.before.as_deref();
        let done = match before {
            None => trade(RenameFlags::NOREPLACE).map_err(refused),
            Some(_) => trade(RenameFlags::EXCHANGE)
                .map_err(refused)
                .and_then(|()| {
                    if staged_is(before) {
                        return Ok(());
                    }
                    let _ = trade(RenameFlags::EXCHANGE);
                    Err(CHANGED_WHILE_WAITING)
                }),
        };
        // Security invariant: the spare file is removed only while it holds one of the two known texts; anything else is the person's own work.
        if staged_is(None) {
            return done.map_err(str::to_string);
        }
        if staged_is(before) || staged_is(Some(self.after.as_bytes())) {
            let _ = unlinkat(folder, staged, AtFlags::empty());
            return done.map_err(str::to_string);
        }
        Err(kept(staged))
    }
}

// OS-INVARIANT: pin the existing directory before prompting. Neither approval nor a later name
// substitution may retarget the read, temporary write or atomic replacement to a different file.
pub(crate) struct HostDocument {
    path: PathBuf,
    folder: OwnedFd,
    original: Option<rustix::fs::Stat>,
}

impl HostDocument {
    pub(crate) fn inspect(path: &Path) -> Result<Self, String> {
        if path.as_os_str().as_encoded_bytes().ends_with(b"/") {
            return Err(LINKED.into());
        }
        let rel = path.strip_prefix("/").map_err(|_| OUTSIDE)?;
        if !rel.components().all(|p| matches!(p, Component::Normal(_))) || has_git_component(rel) {
            return Err(LINKED.into());
        }
        let folder =
            open_parent_nofollow(Path::new("/"), rel, None)?.ok_or("请先选用已存在的文件夹。")?;
        let name = path.file_name().ok_or(OUTSIDE)?;
        let original = match rustix::fs::statat(&folder, name, AtFlags::SYMLINK_NOFOLLOW) {
            Err(Errno::NOENT) => None,
            Ok(st)
                if FileType::from_raw_mode(st.st_mode) == FileType::RegularFile
                    && st.st_nlink == 1 =>
            {
                Some(st)
            }
            _ => return Err(LINKED.into()),
        };
        Ok(Self {
            path: path.to_owned(),
            folder,
            original,
        })
    }

    pub(crate) fn proposal(&self, edits: bool, arguments: &Value) -> Result<WriteProposal, String> {
        let text = |key: &str| {
            arguments[key]
                .as_str()
                .filter(|s| s.len() as u64 <= MAX_FILE_BYTES && !s.contains('\0'))
                .ok_or("缺少可预览的文本或内容过长。")
        };
        let diff = if edits {
            if self.original.is_none() {
                return Err(NOT_FOUND.into());
            }
            let old = text("old_string")?;
            let new = text("new_string")?;
            let all = arguments["replace_all"].as_bool().unwrap_or(false);
            serde_json::json!({"old_string":old,"new_string":new,"replace_all":all}).to_string()
        } else {
            text("content")?.to_owned()
        };
        Ok(WriteProposal::Files {
            changes: vec![FileChangeProposal {
                path: self.path.to_str().ok_or(OUTSIDE)?.to_owned(),
                kind: if self.original.is_some() {
                    "update"
                } else {
                    "add"
                }
                .to_owned(),
                move_path: None,
                diff,
                new_line_ends: false,
            }],
        })
    }

    fn check(&self) -> Result<(), String> {
        let current = Self::inspect(&self.path)?;
        let a = fstat(&self.folder).map_err(|_| UNREADABLE)?;
        let b = fstat(&current.folder).map_err(|_| UNREADABLE)?;
        let stamp = |st: &rustix::fs::Stat| {
            (
                st.st_dev,
                st.st_ino,
                st.st_ctime,
                st.st_ctime_nsec,
                st.st_mtime,
                st.st_mtime_nsec,
                st.st_size,
            )
        };
        if (a.st_dev, a.st_ino) != (b.st_dev, b.st_ino)
            || self.original.as_ref().map(stamp) != current.original.as_ref().map(stamp)
        {
            return Err(CHANGED_WHILE_WAITING.into());
        }
        Ok(())
    }

    pub(crate) fn save(
        &self,
        edits: bool,
        arguments: &Value,
        recheck: impl FnOnce() -> Result<(), String>,
    ) -> Result<(), String> {
        self.check()?;
        let draft = Draft::from_tool_at(
            self.path.parent().ok_or(OUTSIDE)?,
            edits,
            arguments,
            Some(&self.folder),
        )?;
        if draft.rel != Path::new(self.path.file_name().ok_or(OUTSIDE)?)
            || draft.before.is_some() != self.original.is_some()
        {
            return Err(CHANGED_WHILE_WAITING.into());
        }
        recheck()?;
        self.check()?;
        draft.save_in(&self.folder)
    }
}

fn open_parent_nofollow(
    root: &Path,
    rel: &Path,
    mut made: Option<&mut Vec<PathBuf>>,
) -> Result<Option<OwnedFd>, &'static str> {
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let mut at = open(root, flags, Mode::empty()).map_err(|_| UNREADABLE)?;
    let mut path = root.to_path_buf();
    for part in rel.parent().into_iter().flat_map(Path::components) {
        path.push(part);
        let name = part.as_os_str();
        at = match (openat(&at, name, flags, Mode::empty()), &mut made) {
            (Ok(next), _) => next,
            (Err(Errno::NOENT), None) => return Ok(None),
            (Err(Errno::NOENT), Some(made)) => {
                mkdirat(&at, name, Mode::from_raw_mode(0o777)).map_err(|_| NOT_SAVED)?;
                made.push(path.clone());
                openat(&at, name, flags, Mode::empty()).map_err(|_| LINKED)?
            }
            (Err(_), _) => return Err(LINKED),
        };
    }
    Ok(Some(at))
}

fn has_git_component(path: &Path) -> bool {
    path.components().any(|c| match c {
        Component::Normal(n) => n.to_str().is_some_and(|s| s.eq_ignore_ascii_case(".git")),
        _ => false,
    })
}

fn resolve_inside_project(
    root: &Path,
    raw: &str,
    is_unlink_or_move_source: bool,
) -> Result<(PathBuf, PathBuf), &'static str> {
    let path = Path::new(raw);
    if !path.is_absolute() {
        return Err("请使用完整的文件路径。");
    }
    let real = fs::canonicalize(root).map_err(|_| UNREADABLE)?;
    let rel = path
        .strip_prefix(&real)
        .or_else(|_| path.strip_prefix(root))
        .map_err(|_| OUTSIDE)?
        .to_path_buf();
    let plain = rel.components().all(|c| matches!(c, Component::Normal(_)));
    if !plain || rel.file_name().is_none() {
        return Err(OUTSIDE);
    }
    if has_git_component(&rel) {
        return Err(GIT_PROTECTED);
    }
    let boundary = FreezeBoundary::acquire(&real, "studio-acp-writes").map_err(|_| UNREADABLE)?;
    let full = real.join(&rel);
    boundary
        .verify_write_target(&full, is_unlink_or_move_source)
        .map_err(|_| LINKED)?;
    Ok((real, rel))
}

fn read_regular_preview(folder: &OwnedFd, name: &OsStr) -> Result<String, &'static str> {
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let fd = match openat(folder, name, flags, Mode::empty()) {
        Ok(fd) => fd,
        Err(Errno::NOENT) => return Err(NOT_FOUND),
        Err(Errno::LOOP) => return Err(LINKED),
        Err(_) => return Err(UNREADABLE),
    };
    let meta = fstat(&fd).map_err(|_| UNREADABLE)?;
    if FileType::from_raw_mode(meta.st_mode) != FileType::RegularFile {
        return Err(LINKED);
    }
    let mut bytes = Vec::new();
    File::from(fd)
        .take(MAX_FILE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| UNREADABLE)?;
    if bytes.len() as u64 > MAX_FILE_BYTES {
        return Ok(format!("[file > {} bytes]", MAX_FILE_BYTES));
    }
    match std::str::from_utf8(&bytes) {
        Ok(text) => Ok(lines(text)),
        Err(_) => Ok(format!("[binary file, {} bytes]", bytes.len())),
    }
}

pub(crate) struct DeleteDraft {
    root: PathBuf,
    rel: PathBuf,
    preview: String,
}

impl DeleteDraft {
    pub(crate) fn from_tool(root: &Path, arguments: &Value) -> Result<Self, String> {
        let raw = arguments
            .get("path")
            .and_then(Value::as_str)
            .ok_or_else(|| "缺少文件路径。".to_string())?;
        let (real, rel) = resolve_inside_project(root, raw, true).map_err(str::to_string)?;
        let folder = open_parent_nofollow(&real, &rel, None)
            .map_err(str::to_string)?
            .ok_or_else(|| NOT_FOUND.to_string())?;
        let name = rel.file_name().unwrap_or_default();
        let preview = read_regular_preview(&folder, name).map_err(str::to_string)?;
        Ok(Self {
            root: real,
            rel,
            preview,
        })
    }

    pub(crate) fn proposal(&self) -> WriteProposal {
        WriteProposal::Files {
            changes: vec![FileChangeProposal {
                path: self.root.join(&self.rel).to_string_lossy().into_owned(),
                kind: "delete".to_string(),
                move_path: None,
                diff: self.preview.clone(),
                new_line_ends: false,
            }],
        }
    }

    /// Atomically removes the regular file using `openat(O_NOFOLLOW)` + `unlinkat`.
    pub(crate) fn delete(&self) -> Result<(), String> {
        let full = self.root.join(&self.rel);
        let boundary = FreezeBoundary::acquire(&self.root, "studio-acp-delete")
            .map_err(|_| UNREADABLE.to_string())?;
        boundary
            .verify_write_target(&full, true)
            .map_err(|_| LINKED.to_string())?;
        let folder = open_parent_nofollow(&self.root, &self.rel, None)
            .map_err(str::to_string)?
            .ok_or_else(|| NOT_FOUND.to_string())?;
        let name = self.rel.file_name().unwrap_or_default();
        // Verify again with O_NOFOLLOW + fstat that the leaf is a regular file (never symlink or dir).
        let _ = read_regular_preview(&folder, name).map_err(str::to_string)?;
        unlinkat(&folder, name, AtFlags::empty()).map_err(|e| match e {
            Errno::NOENT => NOT_FOUND.to_string(),
            Errno::ISDIR | Errno::PERM | Errno::LOOP => LINKED.to_string(),
            _ => NOT_SAVED.to_string(),
        })
    }
}

pub(crate) struct MoveDraft {
    root: PathBuf,
    from_rel: PathBuf,
    to_rel: PathBuf,
    preview: String,
}

impl MoveDraft {
    pub(crate) fn from_tool(root: &Path, arguments: &Value) -> Result<Self, String> {
        let from_raw = arguments
            .get("from_path")
            .and_then(Value::as_str)
            .ok_or_else(|| "缺少源文件路径 from_path。".to_string())?;
        let to_raw = arguments
            .get("to_path")
            .and_then(Value::as_str)
            .ok_or_else(|| "缺少目标文件路径 to_path。".to_string())?;
        let (real, from_rel) =
            resolve_inside_project(root, from_raw, true).map_err(str::to_string)?;
        let (_, to_rel) = resolve_inside_project(root, to_raw, false).map_err(str::to_string)?;
        if from_rel == to_rel {
            return Err("源路径和目标路径相同，没有移动。".to_string());
        }
        let from_dir = open_parent_nofollow(&real, &from_rel, None)
            .map_err(str::to_string)?
            .ok_or_else(|| NOT_FOUND.to_string())?;
        let from_name = from_rel.file_name().unwrap_or_default();
        let preview = read_regular_preview(&from_dir, from_name).map_err(str::to_string)?;
        if let Some(to_dir) = open_parent_nofollow(&real, &to_rel, None).map_err(str::to_string)? {
            let to_name = to_rel.file_name().unwrap_or_default();
            let check = openat(
                &to_dir,
                to_name,
                OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
                Mode::empty(),
            );
            if !matches!(check, Err(Errno::NOENT)) {
                return Err(DEST_EXISTS.to_string());
            }
        }
        Ok(Self {
            root: real,
            from_rel,
            to_rel,
            preview,
        })
    }

    pub(crate) fn proposal(&self) -> WriteProposal {
        WriteProposal::Files {
            changes: vec![FileChangeProposal {
                path: self
                    .root
                    .join(&self.from_rel)
                    .to_string_lossy()
                    .into_owned(),
                kind: "move".to_string(),
                move_path: Some(self.root.join(&self.to_rel).to_string_lossy().into_owned()),
                diff: self.preview.clone(),
                new_line_ends: false,
            }],
        }
    }

    /// Atomically moves the regular file using `openat(O_NOFOLLOW)` + `renameat_with(RenameFlags::NOREPLACE)` (`RENAME_EXCL`).
    pub(crate) fn move_file(&self, made: &mut Vec<PathBuf>) -> Result<(), String> {
        let boundary = FreezeBoundary::acquire(&self.root, "studio-acp-move")
            .map_err(|_| UNREADABLE.to_string())?;
        boundary
            .verify_write_target(&self.root.join(&self.from_rel), true)
            .map_err(|_| LINKED.to_string())?;
        boundary
            .verify_write_target(&self.root.join(&self.to_rel), false)
            .map_err(|_| LINKED.to_string())?;
        let from_dir = open_parent_nofollow(&self.root, &self.from_rel, None)
            .map_err(str::to_string)?
            .ok_or_else(|| NOT_FOUND.to_string())?;
        let from_name = self.from_rel.file_name().unwrap_or_default();
        let _ = read_regular_preview(&from_dir, from_name).map_err(str::to_string)?;
        let to_dir = open_parent_nofollow(&self.root, &self.to_rel, Some(made))
            .map_err(str::to_string)?
            .ok_or_else(|| NOT_SAVED.to_string())?;
        let to_name = self.to_rel.file_name().unwrap_or_default();
        renameat_with(
            &from_dir,
            from_name,
            &to_dir,
            to_name,
            RenameFlags::NOREPLACE,
        )
        .map_err(|e| match e {
            Errno::EXIST => DEST_EXISTS.to_string(),
            Errno::NOENT => NOT_FOUND.to_string(),
            Errno::LOOP => LINKED.to_string(),
            Errno::NOTSUP | Errno::INVAL => "这个磁盘不支持安全地移动文件，没有移动。".to_string(),
            _ => NOT_SAVED.to_string(),
        })
    }
}

fn read_file(folder: &OwnedFd, name: &OsStr) -> Result<Option<(Vec<u8>, Mode)>, &'static str> {
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let fd = match openat(folder, name, flags, Mode::empty()) {
        Ok(fd) => fd,
        Err(Errno::NOENT) => return Ok(None),
        Err(Errno::LOOP) => return Err(LINKED),
        Err(_) => return Err(UNREADABLE),
    };
    let meta = fstat(&fd).map_err(|_| UNREADABLE)?;
    if FileType::from_raw_mode(meta.st_mode) != FileType::RegularFile {
        return Err(LINKED);
    }
    let mut bytes = Vec::new();
    File::from(fd)
        .take(MAX_FILE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| UNREADABLE)?;
    if bytes.len() as u64 > MAX_FILE_BYTES {
        return Err("文件超过 2 MB，无法给用户展示差异，没有修改。");
    }
    let mode = Mode::from_raw_mode(meta.st_mode) & Mode::from_raw_mode(0o777);
    Ok(Some((bytes, mode)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::claude_writes::NOT_APPROVED;
    use crate::live_adapters::{Recheck, WriteDesk};
    use crate::turn_stop::TurnStop;
    use serde_json::json;
    use std::os::unix::fs::{symlink, MetadataExt, PermissionsExt};
    use std::sync::Arc;

    #[derive(Default)]
    struct Desk<'a> {
        asked: Vec<(String, String)>,
        line_ends: usize,
        refuses: bool,
        closed: bool,
        while_asking: Option<Box<dyn FnMut() + 'a>>,
        before_writing: Option<Box<dyn FnMut() + 'a>>,
    }

    impl WriteDesk for Desk<'_> {
        fn approve(&mut self, proposal: &WriteProposal) -> Result<(), String> {
            let WriteProposal::Files { changes } = proposal else {
                panic!("not a file change");
            };
            assert_eq!(changes.len(), 1);
            self.line_ends += usize::from(changes[0].new_line_ends);
            self.asked
                .push((changes[0].kind.clone(), changes[0].diff.clone()));
            self.while_asking.iter_mut().for_each(|act| act());
            if self.refuses {
                return Err(NOT_APPROVED.to_string());
            }
            Ok(())
        }

        fn recheck(&self) -> Recheck {
            Box::new(|_| Ok(()))
        }

        fn still_allowed(&mut self, _proposal: &WriteProposal) -> Result<(), String> {
            self.before_writing.iter_mut().for_each(|act| act());
            if self.closed {
                return Err("closed".to_string());
            }
            Ok(())
        }
    }

    fn project(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("sn-acpw-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("proj")).unwrap();
        dir.join("proj")
    }

    fn call(path: &Path, text: &str) -> Value {
        json!({"kind": "edit", "content": [{"type": "diff", "path": path, "oldText": "", "newText": text}]})
    }

    fn sent(path: &Path, text: &str) -> Value {
        json!({"path": path, "content": text})
    }

    fn with<T>(desk: &mut Desk<'_>, act: impl FnOnce(&mut WriteGate<'_>) -> T) -> T {
        act(&mut WriteGate {
            access: &TurnAccess::AskFirst,
            desk,
            stop: &Arc::new(TurnStop::default()),
        })
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut all: Vec<_> = fs::read_dir(dir)
            .unwrap()
            .map(|f| f.unwrap().file_name().into_string().unwrap())
            .collect();
        all.sort();
        all
    }

    #[test]
    fn contract_acp_writes_positive_one_approval_covers_exactly_the_shown_write() {
        let root = project("shown");
        let file = root.join("a.txt");
        fs::write(&file, "one\r\ntwo\r\n").unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o750)).unwrap();
        let other = root.with_file_name("same-file.txt");
        fs::hard_link(&file, &other).unwrap();
        let mut desk = Desk::default();
        let mut turn = TurnWrites::new(&root);
        with(&mut desk, |gate| {
            let shown = turn.permission(&call(&file, "one\nTWO\n"), gate);
            assert_eq!(shown, Some(Ok(())));
            assert_eq!(fs::read(&file).unwrap(), b"one\r\ntwo\r\n");
            assert_eq!(turn.write(&sent(&file, "one\r\nTWO\r\n"), gate), Ok(()));
        });
        assert!(turn.saved);
        assert_eq!(fs::read(&file).unwrap(), b"one\r\nTWO\r\n");
        assert_eq!(fs::metadata(&file).unwrap().mode() & 0o777, 0o750);
        assert_eq!(fs::read(&other).unwrap(), b"one\r\ntwo\r\n", "outside");
        assert_eq!(names(&root), ["a.txt"], "no leftovers");
        assert_eq!(
            desk.asked,
            [(
                "update".to_string(),
                "@@ -1,3 +1,3 @@\n one\n-two\n+TWO\n ".to_string()
            )]
        );

        with(&mut desk, |gate| {
            assert_eq!(turn.write(&sent(&file, "again\n"), gate), Ok(()));
        });
        assert_eq!(desk.asked.len(), 2, "a used approval is gone");
        fs::remove_dir_all(root.parent().unwrap()).unwrap();
    }

    #[test]
    fn contract_acp_writes_positive_a_new_file_gets_its_folders_only_after_the_approval() {
        let root = project("folders");
        let file = root.join("deep/er/新.txt");
        let unused = root.join("left/over/b.txt");
        let mut desk = Desk {
            while_asking: Some(Box::new(|| assert_eq!(names(&root), [""; 0]))),
            ..Desk::default()
        };
        let mut turn = TurnWrites::new(&root);
        with(&mut desk, |gate| {
            assert_eq!(turn.permission(&call(&file, "x\n"), gate), Some(Ok(())));
            assert!(file.parent().unwrap().is_dir());
            assert_eq!(turn.write(&sent(&file, "x\n"), gate), Ok(()));
        });
        assert_eq!(desk.asked, [("add".to_string(), "x\n".to_string())]);
        let mut desk = Desk::default();
        with(&mut desk, |gate| {
            assert_eq!(turn.permission(&call(&unused, "x\n"), gate), Some(Ok(())));
        });
        assert!(unused.parent().unwrap().is_dir());
        drop(turn);
        assert_eq!(names(&root), ["deep"], "an unused folder goes away");
        assert_eq!(fs::read_to_string(&file).unwrap(), "x\n");
        assert_ne!(fs::metadata(&file).unwrap().mode() & 0o600, 0);
        fs::remove_dir_all(root.parent().unwrap()).unwrap();
    }

    #[test]
    fn contract_acp_writes_negative_anything_else_than_the_shown_text_is_asked_again() {
        let root = project("again");
        let file = root.join("a.txt");
        fs::write(&file, "one\ntwo\n").unwrap();
        let mut desk = Desk::default();
        let mut turn = TurnWrites::new(&root);
        with(&mut desk, |gate| {
            assert_eq!(
                turn.permission(&call(&file, "one\nTWO\n"), gate),
                Some(Ok(()))
            );
            fs::write(&file, "one\ntwo\ntyped by the person\n").unwrap();
            let read_again = "one\nTWO\ntyped by the person\n";
            assert_eq!(turn.write(&sent(&file, read_again), gate), Ok(()));
        });
        assert_eq!(desk.asked.len(), 2);
        assert_eq!(
            desk.asked[1].1,
            "@@ -1,4 +1,4 @@\n one\n-two\n+TWO\n typed by the person\n "
        );

        // RATIONALE: one difference at a time, because two at once would hide a missing comparison.
        let (old, new) = ("one\ntwo\n", "one\nTWO\n");
        for (on_disk, sent_text, questions) in [
            (old, new, 1),
            (old, "one\nTWO\nand more\n", 2),
            ("one\ntwo\nmine\n", new, 2),
        ] {
            fs::write(&file, old).unwrap();
            let mut desk = Desk::default();
            with(&mut desk, |gate| {
                assert_eq!(turn.permission(&call(&file, new), gate), Some(Ok(())));
                fs::write(&file, on_disk).unwrap();
                assert_eq!(turn.write(&sent(&file, sent_text), gate), Ok(()));
            });
            assert_eq!(desk.asked.len(), questions, "{on_disk:?} {sent_text:?}");
        }
        fs::write(&file, old).unwrap();
        let mut desk = Desk::default();
        with(&mut desk, |gate| {
            assert_eq!(turn.permission(&call(&file, new), gate), Some(Ok(())));
        });
        for used in 1..3 {
            with(&mut desk, |gate| {
                assert_eq!(turn.write(&sent(&file, new), gate), Ok(()));
            });
            assert_eq!(desk.asked.len(), used, "one approval, one write");
            fs::write(&file, old).unwrap();
        }

        let now = fs::read_to_string(&file).unwrap();
        let mut desk = Desk {
            refuses: true,
            ..Desk::default()
        };
        with(&mut desk, |gate| {
            desk_refuses(&mut turn, &file, gate);
        });
        assert_eq!(desk.asked.len(), 2);
        assert_eq!(fs::read_to_string(&file).unwrap(), now);
        fs::remove_dir_all(root.parent().unwrap()).unwrap();
    }

    fn desk_refuses(turn: &mut TurnWrites, file: &Path, gate: &mut WriteGate<'_>) {
        let refused = Err(NOT_APPROVED.to_string());
        assert_eq!(
            turn.permission(&call(file, "x"), gate),
            Some(refused.clone())
        );
        assert_eq!(turn.write(&sent(file, "x"), gate), refused);
    }

    #[test]
    fn contract_acp_writes_negative_an_edit_made_meanwhile_is_never_overwritten() {
        let root = project("race");
        let (file, fresh) = (root.join("a.txt"), root.join("new.txt"));
        for (target, start) in [(&file, Some("one\n")), (&fresh, None)] {
            for late in [false, true] {
                let _ = fs::remove_file(target);
                start.iter().for_each(|t| fs::write(target, t).unwrap());
                let person: Box<dyn FnMut()> = Box::new(|| fs::write(target, "mine\n").unwrap());
                let mut desk = Desk::default();
                if late {
                    desk.before_writing = Some(person);
                } else {
                    desk.while_asking = Some(person);
                }
                let mut turn = TurnWrites::new(&root);
                let out = with(&mut desk, |gate| turn.write(&sent(target, "model\n"), gate));
                assert_eq!(out, Err(CHANGED_WHILE_WAITING.to_string()));
                assert!(!turn.saved);
                assert_eq!(fs::read_to_string(target).unwrap(), "mine\n");
            }
        }
        assert_eq!(names(&root), ["a.txt", "new.txt"]);

        // CONCURRENCY: the last check before the files trade places has already passed here, so only the check after the trade can notice.
        fs::write(&file, "one\n").unwrap();
        let draft =
            Draft::read(&root, file.to_str().unwrap(), |_| Ok("model\n".to_string())).unwrap();
        let folder = draft.folder(None).unwrap().unwrap();
        let staged = OsStr::new("staged");
        draft
            .stage(&folder, staged, Some(Mode::from_raw_mode(0o644)))
            .unwrap();
        fs::write(&file, "mine\n").unwrap();
        let trade = |how| renameat_with(&folder, staged, &folder, draft.name(), how);
        assert_eq!(
            draft.swap_in(&folder, staged, trade),
            Err(CHANGED_WHILE_WAITING.to_string())
        );
        assert_eq!(fs::read_to_string(&file).unwrap(), "mine\n");
        assert!(!root.join("staged").exists());
        fs::remove_dir_all(root.parent().unwrap()).unwrap();
    }

    #[test]
    fn contract_acp_writes_negative_text_of_the_person_is_never_deleted_with_the_spare_file() {
        let root = project("kept");
        let file = root.join("a.txt");
        let spare = root.join("staged");
        let staged = OsStr::new("staged");
        // RATIONALE: the person saves once before the files trade places; then either trading back fails, or they save again just before it.
        for trading_back_works in [false, true] {
            fs::write(&file, "one\n").unwrap();
            let draft =
                Draft::read(&root, file.to_str().unwrap(), |_| Ok("model\n".to_string())).unwrap();
            let folder = draft.folder(None).unwrap().unwrap();
            draft.stage(&folder, staged, None).unwrap();
            fs::write(&file, "mine\n").unwrap();
            let mut trades = 0;
            let out = draft.swap_in(&folder, staged, |how| {
                trades += 1;
                if trades == 2 && !trading_back_works {
                    return Err(Errno::IO);
                }
                if trades == 2 {
                    fs::write(&file, "mine again\n").unwrap();
                }
                renameat_with(&folder, staged, &folder, draft.name(), how)
            });
            assert_eq!(trades, 2);
            assert_eq!(out, Err(kept(staged)));
            let texts = [&file, &spare].map(|f| fs::read_to_string(f).unwrap());
            let wanted = if trading_back_works {
                ["mine\n", "mine again\n"]
            } else {
                ["model\n", "mine\n"]
            };
            assert_eq!(texts, wanted);
            fs::remove_file(&spare).unwrap();
        }

        fs::write(&spare, "somebody else's\n").unwrap();
        fs::write(&file, "one\n").unwrap();
        let draft =
            Draft::read(&root, file.to_str().unwrap(), |_| Ok("model\n".to_string())).unwrap();
        let folder = draft.folder(None).unwrap().unwrap();
        assert_eq!(draft.stage(&folder, staged, None), Err(NOT_SAVED));
        assert_eq!(fs::read_to_string(&spare).unwrap(), "somebody else's\n");
        fs::remove_dir_all(root.parent().unwrap()).unwrap();
    }

    #[test]
    fn contract_acp_writes_negative_new_line_ends_are_asked_about_and_named() {
        let root = project("ends");
        let file = root.join("a.txt");
        for (on_disk, sent_text, questions) in [
            ("one\r\ntwo\r\n", "one\r\nTWO\r\n", 1),
            ("one\r\ntwo\r\n", "one\nTWO\n", 2),
            ("one\ntwo\n", "one\r\nTWO\r\n", 2),
            ("one\r\ntwo\n", "one\r\nTWO\r\n", 2),
            ("one", "one\nTWO\n", 1),
        ] {
            fs::write(&file, on_disk).unwrap();
            let mut desk = Desk::default();
            let mut turn = TurnWrites::new(&root);
            with(&mut desk, |gate| {
                let shown = call(&file, "one\nTWO\n");
                assert_eq!(turn.permission(&shown, gate), Some(Ok(())));
                assert_eq!(turn.write(&sent(&file, sent_text), gate), Ok(()));
            });
            assert_eq!(desk.asked.len(), questions, "{on_disk:?} {sent_text:?}");
            assert_eq!(desk.line_ends, questions - 1, "{on_disk:?} {sent_text:?}");
            assert!(turn.approved.is_empty());
        }
        fs::remove_dir_all(root.parent().unwrap()).unwrap();
    }

    #[test]
    fn contract_acp_writes_negative_a_folder_swapped_for_a_link_leads_nowhere() {
        let root = project("swap");
        let outside = root.with_file_name("outside");
        fs::create_dir_all(root.join("sub")).unwrap();
        fs::create_dir_all(&outside).unwrap();
        let file = root.join("sub/a.txt");
        let mut desk = Desk {
            while_asking: Some(Box::new(|| {
                fs::remove_dir(root.join("sub")).unwrap();
                symlink(&outside, root.join("sub")).unwrap();
            })),
            ..Desk::default()
        };
        let mut turn = TurnWrites::new(&root);
        let out = with(&mut desk, |gate| turn.write(&sent(&file, "x"), gate));
        assert_eq!(out, Err(LINKED.to_string()));
        assert_eq!(names(&outside), [""; 0]);
        fs::remove_dir_all(root.parent().unwrap()).unwrap();
    }

    #[test]
    fn contract_acp_writes_negative_refuses_what_it_cannot_show_or_reach() {
        let root = project("refused");
        let dir = root.parent().unwrap();
        fs::write(dir.join("outside.txt"), "mine\n").unwrap();
        fs::write(root.join("gbk.txt"), [0xd6, 0xd0, 0x0a]).unwrap();
        fs::write(
            root.join("big.txt"),
            vec![b'a'; MAX_FILE_BYTES as usize + 1],
        )
        .unwrap();
        fs::write(root.join("a.txt"), "one\n").unwrap();
        fs::create_dir(root.join("folder")).unwrap();
        symlink(dir.join("outside.txt"), root.join("link.txt")).unwrap();
        symlink(dir.join("none.txt"), root.join("dangling.txt")).unwrap();
        symlink(dir, root.join("up")).unwrap();
        let huge = "a".repeat(MAX_FILE_BYTES as usize + 1);
        let cases = [
            ("a.txt", "x", "请使用完整的文件路径。", false),
            ("../outside.txt", "x", OUTSIDE, true),
            ("folder/../../outside.txt", "x", OUTSIDE, true),
            ("", "x", OUTSIDE, true),
            ("link.txt", "x", LINKED, true),
            ("dangling.txt", "x", LINKED, true),
            ("up/outside.txt", "x", LINKED, true),
            ("folder", "x", LINKED, true),
            ("a.txt/b.txt", "x", LINKED, true),
            ("gbk.txt", "x", "这不是 UTF-8 文本文件，没有修改。", true),
            (
                "big.txt",
                "x",
                "文件超过 2 MB，无法给用户展示差异，没有修改。",
                true,
            ),
            (
                "a.txt",
                &huge,
                "新内容超过 2 MB，无法给用户展示，没有修改。",
                true,
            ),
            ("a.txt", "x\0", "新内容不是文本，没有修改。", true),
        ];
        let before = names(&root);
        let mut desk = Desk::default();
        let mut turn = TurnWrites::new(&root);
        for (name, text, why, whole) in cases {
            let path = if whole { root.join(name) } else { name.into() };
            with(&mut desk, |gate| {
                let wanted = Err(why.to_string());
                assert_eq!(turn.write(&sent(&path, text), gate), wanted, "{name}");
                let asked = turn.permission(&call(&path, text), gate);
                assert_eq!(asked, Some(wanted), "{name}");
            });
        }
        assert_eq!(desk.asked, [], "nobody is asked about these");
        assert_eq!(names(&root), before);
        assert_eq!(fs::read(root.join("a.txt")).unwrap(), b"one\n");
        assert_eq!(fs::read(dir.join("outside.txt")).unwrap(), b"mine\n");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn contract_acp_writes_negative_read_only_stopped_or_closed_turns_write_nothing() {
        let root = project("closed");
        let file = root.join("sub/a.txt");
        let stopped = Arc::new(TurnStop::default());
        stopped.stop();
        let ends = |access: &TurnAccess, closed: bool, stop: &Arc<TurnStop>| {
            let mut desk = Desk {
                closed,
                ..Desk::default()
            };
            let mut gate = WriteGate {
                access,
                desk: &mut desk,
                stop,
            };
            let mut turn = TurnWrites::new(&root);
            let write = turn.write(&sent(&file, "x"), &mut gate);
            let asked = turn.permission(&call(&file, "x"), &mut gate);
            assert_eq!(asked, Some(write.clone()));
            assert_eq!(names(&root), [""; 0]);
            write.unwrap_err()
        };
        let going = Arc::new(TurnStop::default());
        assert_eq!(ends(&TurnAccess::ReadOnly, false, &going), READ_ONLY_TURN);
        assert_eq!(ends(&TurnAccess::AskFirst, false, &stopped), STOPPED);
        assert_eq!(ends(&TurnAccess::AskFirst, true, &going), "closed");

        let mut desk = Desk::default();
        let mut turn = TurnWrites::new(&root);
        with(&mut desk, |gate| {
            for other in [
                json!({"kind": "execute", "content": []}),
                json!({"kind": "edit"}),
                json!({"kind": "edit", "content": [{"type": "content"}]}),
                json!({"kind": "edit", "content": [call(&file, "a")["content"][0], call(&file, "b")["content"][0]]}),
            ] {
                assert_eq!(turn.permission(&other, gate), None, "{other}");
            }
        });
        assert_eq!(desk.asked, []);
        fs::remove_dir_all(root.parent().unwrap()).unwrap();
    }

    #[test]
    fn contract_acp_writes_positive_and_negative_delete_and_move_project_files() {
        let root = project("delmove");
        let dir = root.parent().unwrap();
        let outside = dir.join("outside.txt");
        fs::write(&outside, "secret\n").unwrap();
        fs::create_dir_all(root.join(".git")).unwrap();
        fs::write(root.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        fs::write(root.join("a.txt"), "hello\n").unwrap();
        fs::write(root.join("keep.txt"), "stay\n").unwrap();
        symlink(&outside, root.join("link.txt")).unwrap();
        symlink(dir, root.join("escape_dir")).unwrap();

        let mut turn = TurnWrites::new(&root);

        // Positive move into nested new folder.
        let mv = MoveDraft::from_tool(
            &root,
            &json!({"from_path": root.join("a.txt"), "to_path": root.join("nested/b.txt")}),
        )
        .unwrap();
        assert!(matches!(
            mv.proposal(),
            WriteProposal::Files { ref changes } if changes[0].kind == "move" && changes[0].move_path.is_some()
        ));
        turn.move_file(&mv).unwrap();
        assert!(turn.saved);
        assert!(!root.join("a.txt").exists());
        assert_eq!(
            fs::read_to_string(root.join("nested/b.txt")).unwrap(),
            "hello\n"
        );

        // Negative move onto existing file (RENAME_EXCL / NOREPLACE).
        assert!(MoveDraft::from_tool(
            &root,
            &json!({"from_path": root.join("nested/b.txt"), "to_path": root.join("keep.txt")}),
        )
        .is_err());

        // Negative move escaping via symlink or touching .git.
        assert!(MoveDraft::from_tool(
            &root,
            &json!({"from_path": root.join("nested/b.txt"), "to_path": root.join("escape_dir/out.txt")}),
        )
        .is_err());
        assert!(MoveDraft::from_tool(
            &root,
            &json!({"from_path": root.join(".git/HEAD"), "to_path": root.join("head.txt")}),
        )
        .is_err());
        assert!(MoveDraft::from_tool(
            &root,
            &json!({"from_path": root.join("link.txt"), "to_path": root.join("moved_link.txt")}),
        )
        .is_err());

        // Positive delete of regular file inside project.
        let del =
            DeleteDraft::from_tool(&root, &json!({"path": root.join("nested/b.txt")})).unwrap();
        assert!(matches!(
            del.proposal(),
            WriteProposal::Files { ref changes } if changes[0].kind == "delete"
        ));
        turn.delete(&del).unwrap();
        assert!(!root.join("nested/b.txt").exists());

        // Negative delete: symlink, .git, outside, directory.
        for bad in [
            root.join("link.txt"),
            root.join("escape_dir/outside.txt"),
            root.join(".git/HEAD"),
            outside.clone(),
            root.join("nested"),
        ] {
            assert!(
                DeleteDraft::from_tool(&root, &json!({"path": bad})).is_err(),
                "{bad:?}"
            );
        }
        assert_eq!(fs::read_to_string(&outside).unwrap(), "secret\n");
        assert!(root.join(".git/HEAD").is_file());
        fs::remove_dir_all(dir).unwrap();
    }
}
