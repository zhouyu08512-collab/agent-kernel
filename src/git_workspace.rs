use std::path::{Path, PathBuf};

use tokio::process::Command;

use crate::domain::{KernelError, Result};

#[derive(Debug, Clone)]
pub struct CombinedTree {
    pub base_sha: String,
    pub combined_sha: String,
    pub combined_worktree_path: PathBuf,
}

pub struct GitWorkspaceManager;

impl GitWorkspaceManager {
    async fn run_git_with_env(cwd: &Path, args: &[&str], envs: &[(&str, &str)]) -> Result<String> {
        let mut cmd = Command::new("git");
        cmd.args(args).current_dir(cwd);
        for (k, v) in envs {
            cmd.env(k, v);
        }
        let out = cmd
            .output()
            .await
            .map_err(|e| KernelError::GitError(format!("failed to spawn git {args:?}: {e}")))?;

        if !out.status.success() {
            let stderr = String::from_utf8_lossy(&out.stderr);
            let stdout = String::from_utf8_lossy(&out.stdout);
            return Err(KernelError::GitError(format!(
                "git {:?} failed ({}): {} {}",
                args,
                out.status,
                stderr.trim(),
                stdout.trim()
            )));
        }
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    }

    async fn run_git(cwd: &Path, args: &[&str]) -> Result<String> {
        Self::run_git_with_env(cwd, args, &[]).await
    }

    /// Resolves the actual `.git` directory for a repo or linked worktree.
    pub async fn resolve_git_dir(worktree_path: &Path) -> Result<PathBuf> {
        let raw = Self::run_git(worktree_path, &["rev-parse", "--git-dir"]).await?;
        let p = PathBuf::from(raw);
        if p.is_absolute() {
            Ok(p)
        } else {
            Ok(worktree_path.join(p))
        }
    }

    /// Removes any stale `<git_dir>/index.lock` left behind after killing a
    /// wedged process group before attempting a WIP snapshot or reset.
    pub async fn remove_stale_index_lock(worktree_path: &Path) -> Result<bool> {
        let git_dir = Self::resolve_git_dir(worktree_path).await?;
        let lock_path = git_dir.join("index.lock");
        if tokio::fs::try_exists(&lock_path)
            .await
            .map_err(|e| KernelError::GitError(e.to_string()))?
        {
            tokio::fs::remove_file(&lock_path).await.map_err(|e| {
                KernelError::GitError(format!("remove {}: {e}", lock_path.display()))
            })?;
            return Ok(true);
        }
        Ok(false)
    }

    /// Snapshots all dirty/untracked worktree edits onto an isolated ref
    /// (`refs/agent-kernel/wip/...`) using a temporary `GIT_INDEX_FILE`, leaving
    /// the working branch ref completely untouched.
    pub async fn create_isolated_wip_snapshot(
        repo_path: &Path,
        worktree_path: &Path,
        base_sha: &str,
        wip_ref: &str,
        message: &str,
    ) -> Result<(String, String, Vec<String>)> {
        Self::remove_stale_index_lock(worktree_path).await?;

        let tmp_index = std::env::temp_dir().join(format!("ak-wip-idx-{}", uuid::Uuid::new_v4()));
        let tmp_index_s = tmp_index
            .to_str()
            .ok_or_else(|| KernelError::GitError("invalid temp index path".into()))?
            .to_string();

        let res = async {
            let envs = [("GIT_INDEX_FILE", tmp_index_s.as_str())];
            Self::run_git_with_env(worktree_path, &["read-tree", base_sha], &envs).await?;
            Self::run_git_with_env(worktree_path, &["add", "-A"], &envs).await?;
            let tree_sha = Self::run_git_with_env(worktree_path, &["write-tree"], &envs).await?;
            let wip_sha = Self::run_git(
                worktree_path,
                &["commit-tree", &tree_sha, "-p", base_sha, "-m", message],
            )
            .await?;
            Self::run_git(repo_path, &["update-ref", wip_ref, &wip_sha]).await?;

            let diff_stat =
                Self::run_git(repo_path, &["diff", "--stat", base_sha, &wip_sha]).await?;
            let changed_raw =
                Self::run_git(repo_path, &["diff", "--name-only", base_sha, &wip_sha]).await?;
            let changed_files: Vec<String> = changed_raw
                .lines()
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .map(ToOwned::to_owned)
                .collect();

            Ok((wip_sha, diff_stat, changed_files))
        }
        .await;

        let _ = tokio::fs::remove_file(&tmp_index).await;
        res
    }

    /// Discards toxic WIP edits by resetting the worktree cleanly back to `base_sha`.
    pub async fn reset_worktree_to_base(worktree_path: &Path, base_sha: &str) -> Result<()> {
        Self::remove_stale_index_lock(worktree_path).await?;
        Self::run_git(worktree_path, &["reset", "--hard", base_sha]).await?;
        Self::run_git(worktree_path, &["clean", "-fd"]).await?;
        Ok(())
    }

    pub async fn head_sha(repo_path: &Path) -> Result<String> {
        Self::run_git(repo_path, &["rev-parse", "HEAD"]).await
    }

    pub async fn branch_sha(repo_path: &Path, branch: &str) -> Result<String> {
        let ref_name = format!("refs/heads/{branch}");
        Self::run_git(repo_path, &["rev-parse", &ref_name]).await
    }

    pub async fn create_worktree(
        repo_path: &Path,
        worktree_dir: &Path,
        base_sha: &str,
        branch_name: Option<&str>,
    ) -> Result<PathBuf> {
        if let Some(parent) = worktree_dir.parent() {
            tokio::fs::create_dir_all(parent)
                .await
                .map_err(|e| KernelError::GitError(e.to_string()))?;
        }
        let dir_s = worktree_dir
            .to_str()
            .ok_or_else(|| KernelError::GitError("invalid worktree path".into()))?;

        match branch_name {
            Some(branch) => {
                Self::run_git(
                    repo_path,
                    &["worktree", "add", "-B", branch, dir_s, base_sha],
                )
                .await?;
            }
            None => {
                Self::run_git(repo_path, &["worktree", "add", "--detach", dir_s, base_sha]).await?;
            }
        }
        Ok(worktree_dir.to_path_buf())
    }

    pub async fn remove_worktree(repo_path: &Path, worktree_dir: &Path) -> Result<()> {
        let dir_s = worktree_dir
            .to_str()
            .ok_or_else(|| KernelError::GitError("invalid worktree path".into()))?;
        Self::run_git(repo_path, &["worktree", "remove", "--force", dir_s]).await?;
        Ok(())
    }

    pub async fn commit_all(worktree_dir: &Path, message: &str) -> Result<String> {
        Self::run_git(worktree_dir, &["add", "-A"]).await?;
        let status = Self::run_git(worktree_dir, &["status", "--porcelain"]).await?;
        if status.is_empty() {
            return Self::head_sha(worktree_dir).await;
        }
        Self::run_git(worktree_dir, &["commit", "-m", message]).await?;
        Self::head_sha(worktree_dir).await
    }

    /// Combiner: builds the exact deliverable tree by applying each candidate commit
    /// sequentially onto `latest_base_sha` inside a clean detached worktree.
    /// Verification MUST run on `CombinedTree.combined_sha`, never on an uncombined branch.
    pub async fn combine_candidates_onto_base(
        repo_path: &Path,
        combine_dir: &Path,
        latest_base_sha: &str,
        candidate_shas: &[String],
    ) -> Result<CombinedTree> {
        if combine_dir.exists() {
            let _ = Self::remove_worktree(repo_path, combine_dir).await;
            if combine_dir.exists() {
                let _ = tokio::fs::remove_dir_all(combine_dir).await;
            }
        }

        Self::create_worktree(repo_path, combine_dir, latest_base_sha, None).await?;

        for sha in candidate_shas {
            if sha == latest_base_sha {
                continue;
            }
            if let Err(err) = Self::run_git(combine_dir, &["cherry-pick", sha]).await {
                let _ = Self::run_git(combine_dir, &["cherry-pick", "--abort"]).await;
                return Err(KernelError::GitError(format!(
                    "combiner conflict applying candidate {sha} onto {latest_base_sha}: {err}"
                )));
            }
        }

        let combined_sha = Self::head_sha(combine_dir).await?;
        Ok(CombinedTree {
            base_sha: latest_base_sha.to_string(),
            combined_sha,
            combined_worktree_path: combine_dir.to_path_buf(),
        })
    }

    /// Compare-And-Swap merge landing: atomically advances `branch` from
    /// `expected_base_sha` to `verified_combined_sha`. If `branch` moved in the
    /// meantime, git rejects the update so an unverified combination can never land.
    pub async fn fast_forward_cas(
        repo_path: &Path,
        branch: &str,
        expected_base_sha: &str,
        verified_combined_sha: &str,
    ) -> Result<()> {
        let ref_name = format!("refs/heads/{branch}");
        Self::run_git(
            repo_path,
            &[
                "update-ref",
                &ref_name,
                verified_combined_sha,
                expected_base_sha,
            ],
        )
        .await?;
        Ok(())
    }

    /// Prunes temporary `refs/heads/kernel/*` slice branches (all, or only for
    /// a single `task_id`) while NEVER touching `main`, `ak/*`, or any branch
    /// currently checked out by `HEAD` or an active worktree.
    pub async fn prune_kernel_slice_branches(
        repo_path: &Path,
        task_id: Option<&str>,
    ) -> Result<usize> {
        let _ = Self::run_git(repo_path, &["worktree", "prune"]).await;
        let current_branch = Self::run_git(repo_path, &["branch", "--show-current"])
            .await
            .unwrap_or_default();

        let prefix = match task_id {
            Some(id) => format!("refs/heads/kernel/{id}/"),
            None => "refs/heads/kernel/".to_string(),
        };
        let raw_refs = Self::run_git(
            repo_path,
            &["for-each-ref", "--format=%(refname:short)", &prefix],
        )
        .await?;
        if raw_refs.is_empty() {
            return Ok(0);
        }

        let mut deleted = 0usize;
        for branch in raw_refs.lines().map(str::trim).filter(|b| !b.is_empty()) {
            if !branch.starts_with("kernel/") || branch == current_branch {
                continue;
            }
            if Self::run_git(repo_path, &["branch", "-D", branch])
                .await
                .is_ok()
            {
                deleted += 1;
            }
        }
        Ok(deleted)
    }
}
