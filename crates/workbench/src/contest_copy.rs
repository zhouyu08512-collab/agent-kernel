use crate::cow_worktree::{
    check_source, common_dir, fill_copy, quiet_git, CopyStrategy, LaneError,
};
use crate::git_undo::{io_err, run_git_bytes, utf8_git_path};
use crate::repo_identity;
use crate::safe_git::{git, stage};
use serde::Serialize;
use std::fs;
use std::path::{Component, Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ContestCopy {
    pub path: PathBuf,
    pub base_commit: String,
    pub strategy: CopyStrategy,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ContestPatch {
    pub patch: Vec<u8>,
    pub files: Vec<String>,
}

pub fn head_commit(repo_dir: &Path) -> Result<String, LaneError> {
    check_source(repo_dir)
}

// RATIONALE: copies are detached and carry no lane marker, so rivals editing the same files never trip the planned-path overlap rule.
pub fn create_contest_copy(
    repo_dir: &Path,
    home: &Path,
    name: &str,
    base_commit: &str,
) -> Result<ContestCopy, LaneError> {
    let valid = !name.is_empty()
        && name.len() <= 40
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    if !valid {
        return Err(LaneError::InvalidLane("contest_name_format"));
    }
    if check_source(repo_dir)? != base_commit {
        return Err(LaneError::Unsupported("base_commit_moved"));
    }
    fs::create_dir_all(home).map_err(io_err)?;
    let home = fs::canonicalize(home).map_err(io_err)?;
    let path = home.join(name);
    if fs::symlink_metadata(&path).is_ok() {
        return Err(LaneError::AlreadyExists(name.to_string()));
    }
    let dest = path
        .to_str()
        .ok_or(LaneError::Unsupported("non_utf8_path"))?;
    quiet_git(
        repo_dir,
        &[
            "worktree",
            "add",
            "--quiet",
            "--detach",
            "--no-checkout",
            dest,
            base_commit,
        ],
    )?;
    let filled = repo_identity::adopt(&path)
        .map_err(LaneError::from)
        .and_then(|()| fill_copy(repo_dir, &home, &path, base_commit));
    match filled {
        Ok((strategy, _, _)) => Ok(ContestCopy {
            path,
            base_commit: base_commit.to_string(),
            strategy,
        }),
        Err(err) => {
            let _ = quiet_git(repo_dir, &["worktree", "remove", "--force", dest]);
            repo_identity::forget(&path);
            Err(err)
        }
    }
}

pub fn collect_contest_patch(
    repo_dir: &Path,
    copy: &ContestCopy,
) -> Result<ContestPatch, LaneError> {
    let admin = registered_admin(repo_dir, &copy.path)?;
    let index = admin.join("contest-index");
    fs::copy(admin.join("index"), &index).map_err(io_err)?;
    // Security invariant: Git is pinned to the recorded admin directory, so a rewritten `.git` file inside the copy cannot redirect it.
    let env: Vec<(String, String)> = [
        ("GIT_DIR", admin.as_path()),
        ("GIT_WORK_TREE", copy.path.as_path()),
        ("GIT_INDEX_FILE", index.as_path()),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), v.to_string_lossy().into_owned()))
    .collect();
    let collected = (|| {
        stage(&copy.path, &env, &[(&["-A"], None)])?;
        let raw = [
            "diff-index",
            "--cached",
            "--raw",
            "-z",
            "--no-renames",
            &copy.base_commit,
        ];
        let raw = run_git_bytes(&copy.path, &raw, &env)?;
        let files = changed_files(&raw)?;
        let patch = [
            "diff-index",
            "--cached",
            "--patch",
            "--binary",
            "--full-index",
            "--no-renames",
            &copy.base_commit,
        ];
        let patch = run_git_bytes(&copy.path, &patch, &env)?;
        Ok(ContestPatch { patch, files })
    })();
    let _ = fs::remove_file(&index);
    collected
}

fn changed_files(raw: &[u8]) -> Result<Vec<String>, LaneError> {
    let mut files = Vec::new();
    let mut fields = raw.split(|b| *b == 0).filter(|f| !f.is_empty());
    while let (Some(meta), Some(path)) = (fields.next(), fields.next()) {
        let modes: Vec<&[u8]> = meta.split(|b| *b == b' ').take(2).collect();
        // Security invariant: a link or nested repository could reach outside the project once applied, so such a patch is refused as a whole.
        if modes
            .iter()
            .any(|m| m.ends_with(b"120000") || m.ends_with(b"160000"))
        {
            return Err(LaneError::Unsupported("link_or_nested_repo_change"));
        }
        files.push(utf8_git_path(path)?);
    }
    Ok(files)
}

fn contest_target(copy: &ContestCopy, rel: &str, create: bool) -> Result<PathBuf, LaneError> {
    let refused = || LaneError::InvalidLane("file_path_outside_project");
    let parts: Vec<_> = Path::new(rel).components().collect();
    let plain = !parts.is_empty()
        && parts.iter().all(|c| match c {
            Component::Normal(p) => !p.to_string_lossy().eq_ignore_ascii_case(".git"),
            _ => false,
        });
    if !plain {
        return Err(refused());
    }
    let mut dir = copy.path.clone();
    for part in &parts[..parts.len() - 1] {
        dir.push(part);
        match fs::symlink_metadata(&dir) {
            Ok(m) if m.is_dir() => {}
            Err(_) if create => fs::create_dir(&dir).map_err(io_err)?,
            _ => return Err(refused()),
        }
    }
    let target = copy.path.join(rel);
    if fs::symlink_metadata(&target).is_ok_and(|m| !m.is_file()) {
        return Err(refused());
    }
    Ok(target)
}

pub fn write_contest_file(copy: &ContestCopy, rel: &str, text: &str) -> Result<(), LaneError> {
    fs::write(contest_target(copy, rel, true)?, text).map_err(|e| io_err(e).into())
}

pub fn delete_contest_file(copy: &ContestCopy, rel: &str) -> Result<(), LaneError> {
    fs::remove_file(contest_target(copy, rel, false)?).map_err(|e| io_err(e).into())
}

pub fn check_contest_patch(repo_dir: &Path, patch: &[u8]) -> Result<(), LaneError> {
    git_apply(repo_dir, patch, &["--check"])
}

// RATIONALE: `git apply` checks every hunk before writing, so a patch that no longer fits leaves the project untouched.
pub fn apply_contest_patch(repo_dir: &Path, patch: &[u8]) -> Result<(), LaneError> {
    git_apply(repo_dir, patch, &[])
}

pub fn revert_contest_patch(repo_dir: &Path, patch: &[u8]) -> Result<(), LaneError> {
    git_apply(repo_dir, patch, &["--reverse"])
}

pub fn contest_patch_in_place(repo_dir: &Path, patch: &[u8]) -> bool {
    git_apply(repo_dir, patch, &["--check", "--reverse"]).is_ok()
}

fn git_apply(repo_dir: &Path, patch: &[u8], flags: &[&str]) -> Result<(), LaneError> {
    if patch.is_empty() {
        return Err(LaneError::InvalidLane("empty_patch"));
    }
    let mut cmd = git(repo_dir, &["apply", "--whitespace=nowarn"]);
    cmd.args(flags).arg("-");
    cmd.finish(&[], Some(patch))?;
    Ok(())
}

pub fn remove_contest_copy(repo_dir: &Path, home: &Path, path: &Path) -> Result<(), LaneError> {
    let not_managed = || LaneError::NotManaged(path.display().to_string());
    let home = fs::canonicalize(home).map_err(|_| not_managed())?;
    if path.parent() != Some(home.as_path()) {
        return Err(not_managed());
    }
    let admin = registered_admin(repo_dir, path)?;
    fs::remove_dir_all(path).map_err(io_err)?;
    repo_identity::forget(path);
    fs::remove_dir_all(admin).map_err(|e| io_err(e).into())
}

fn registered_admin(repo_dir: &Path, path: &Path) -> Result<PathBuf, LaneError> {
    let entries = fs::read_dir(common_dir(repo_dir)?.join("worktrees")).map_err(io_err)?;
    entries
        .flatten()
        .map(|e| e.path())
        .find(|admin| {
            fs::read_to_string(admin.join("gitdir"))
                .is_ok_and(|link| Path::new(link.trim()) == path.join(".git"))
        })
        .ok_or_else(|| LaneError::NotManaged(path.display().to_string()))
}
