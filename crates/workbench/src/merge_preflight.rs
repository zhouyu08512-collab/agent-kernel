use crate::cow_worktree::{common_dir, uncommitted_paths};
use crate::git_undo::{io_err, next_seq, run_git, run_git_bytes, GitUndoError};
use crate::safe_git::{git, Git};
use serde::Serialize;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ConflictFile {
    pub path: String,
    pub line_ranges: Vec<(usize, usize)>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MergePreflight {
    pub clean: bool,
    pub source_commit: String,
    pub target_commit: String,
    pub tree_oid: String,
    pub changed_files: Vec<String>,
    pub conflicts: Vec<ConflictFile>,
    pub messages: Vec<String>,
    pub blocked_by_uncommitted: Vec<String>,
}

struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub fn preflight_merge(
    repo_dir: &Path,
    target: &str,
    source: &str,
) -> Result<MergePreflight, GitUndoError> {
    let target_commit = resolve_commit(repo_dir, target)?;
    let source_commit = resolve_commit(repo_dir, source)?;
    let scratch = isolated_bare(repo_dir)?;
    let merge = [
        "merge-tree",
        "--write-tree",
        "-z",
        "--name-only",
        "--messages",
        &target_commit,
        &source_commit,
    ];
    let out = bare_git(&scratch.0, &merge).output().map_err(io_err)?;
    let clean = match out.status.code() {
        Some(0) => true,
        Some(1) => false,
        _ => {
            return Err(GitUndoError::GitCommandFailed(
                String::from_utf8_lossy(&out.stderr).trim().to_string(),
            ))
        }
    };
    let text = String::from_utf8_lossy(&out.stdout);
    let mut fields = text.split('\0');
    let tree_oid = fields.next().unwrap_or_default().to_string();
    let paths: Vec<String> = fields
        .by_ref()
        .take_while(|f| !f.is_empty())
        .map(str::to_string)
        .collect();
    let mut messages = Vec::new();
    while let Some(count) = fields.next().and_then(|n| n.parse::<usize>().ok()) {
        let mut rest = fields.by_ref().skip(count + 1);
        if let Some(message) = rest.next() {
            messages.push(message.trim().to_string());
        }
    }
    let conflicts = paths
        .into_iter()
        .map(|path| ConflictFile {
            line_ranges: conflict_ranges(&scratch.0, &tree_oid, &path),
            path,
        })
        .collect();

    let changed_files = changed_since_base(repo_dir, &target_commit, &source_commit)?;
    let head = resolve_commit(repo_dir, "HEAD").unwrap_or_default();
    let blocked_by_uncommitted = if head == target_commit {
        uncommitted_paths(repo_dir)?
            .into_iter()
            .filter(|dirty| {
                changed_files
                    .iter()
                    .any(|c| c == dirty || (dirty.ends_with('/') && c.starts_with(dirty.as_str())))
            })
            .collect()
    } else {
        Vec::new()
    };
    Ok(MergePreflight {
        clean,
        source_commit,
        target_commit,
        tree_oid,
        changed_files,
        conflicts,
        messages,
        blocked_by_uncommitted,
    })
}

fn resolve_commit(repo_dir: &Path, name: &str) -> Result<String, GitUndoError> {
    let spec = format!("{name}^{{commit}}");
    run_git(
        repo_dir,
        &["rev-parse", "-q", "--verify", "--end-of-options", &spec],
        &[],
    )
    .map_err(|_| GitUndoError::GitCommandFailed(format!("unknown_revision:{name}")))
}

fn changed_since_base(
    repo_dir: &Path,
    target: &str,
    source: &str,
) -> Result<Vec<String>, GitUndoError> {
    let base = run_git(repo_dir, &["merge-base", target, source], &[])?;
    let raw = run_git_bytes(
        repo_dir,
        &[
            "diff-tree",
            "-r",
            "-z",
            "--name-only",
            "--no-renames",
            &base,
            source,
        ],
        &[],
    )?;
    Ok(String::from_utf8_lossy(&raw)
        .split('\0')
        .filter(|p| !p.is_empty())
        .map(str::to_string)
        .collect())
}

fn isolated_bare(repo_dir: &Path) -> Result<Scratch, GitUndoError> {
    let common = common_dir(repo_dir)?;
    let format = run_git(repo_dir, &["rev-parse", "--show-object-format"], &[])?;
    let scratch = Scratch(std::env::temp_dir().join(format!(
        "studio-next-preflight-{}-{}",
        std::process::id(),
        next_seq()
    )));
    fs::create_dir(&scratch.0).map_err(io_err)?;
    let out = bare_git(&scratch.0, &["init", "-q", "--bare", "--template="])
        .arg(format!("--object-format={format}"))
        .arg(".")
        .output()
        .map_err(io_err)?;
    if !out.status.success() {
        return Err(GitUndoError::GitCommandFailed(
            String::from_utf8_lossy(&out.stderr).trim().to_string(),
        ));
    }
    let info = scratch.0.join("objects/info");
    fs::create_dir_all(&info).map_err(io_err)?;
    fs::write(
        info.join("alternates"),
        format!("{}\n", common.join("objects").display()),
    )
    .map_err(io_err)?;
    let shallow = common.join("shallow");
    if shallow.is_file() {
        fs::copy(shallow, scratch.0.join("shallow")).map_err(io_err)?;
    }
    Ok(scratch)
}

fn bare_git(dir: &Path, args: &[&str]) -> Git {
    let mut cmd = git(dir, args);
    // Security invariant: the merge runs in a throwaway bare repository that sees no user, system or project configuration, so attributes cannot start a merge driver.
    cmd.env("GIT_DIR", dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_ATTR_NOSYSTEM", "1")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .env_remove("GIT_ATTR_SOURCE")
        .env_remove("GIT_CONFIG_COUNT")
        .env_remove("GIT_CONFIG_PARAMETERS")
        .env_remove("GIT_OBJECT_DIRECTORY")
        .env_remove("GIT_ALTERNATE_OBJECT_DIRECTORIES");
    cmd
}

fn conflict_ranges(bare: &Path, tree: &str, path: &str) -> Vec<(usize, usize)> {
    let blob = format!("{tree}:{path}");
    let Ok(out) = bare_git(bare, &["cat-file", "blob", &blob]).output() else {
        return Vec::new();
    };
    let mut ranges = Vec::new();
    let mut open = None;
    for (idx, line) in out.stdout.split(|b| *b == b'\n').enumerate() {
        if line.starts_with(b"<<<<<<< ") {
            open = Some(idx + 1);
        } else if line.starts_with(b">>>>>>> ") {
            if let Some(start) = open.take() {
                ranges.push((start, idx + 1));
            }
        }
    }
    ranges
}
