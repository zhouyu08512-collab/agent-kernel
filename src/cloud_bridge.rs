use std::path::{Component, Path};
use std::sync::Arc;

use async_trait::async_trait;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use tokio::process::Command;

use crate::domain::{
    EvidenceStatus, HandoffBundle, KernelError, PauseReason, Result, SuspensionRecord, TaskStage,
    VerificationEvidence,
};
use crate::git_workspace::GitWorkspaceManager;
use crate::store::KernelStore;
use crate::verifier::{IndependentVerifier, OracleSpec};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CloudFileEdit {
    pub path: String,
    pub content: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CloudPatchProposal {
    pub summary: String,
    pub edits: Vec<CloudFileEdit>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CloudReviewPackage {
    pub task_id: String,
    pub spec_rev: i64,
    pub raw_user_prompt: String,
    pub repository_map: Option<String>,
    pub base_sha: String,
    pub verified_sha: String,
    pub git_diff: String,
    pub verification_summaries: Vec<String>,
}

pub const MAX_REVIEW_DIFF_BYTES: usize = 48 * 1024;

pub struct CloudContextPacker;

impl CloudContextPacker {
    /// Builds a secret-free review packet from repo map, exact git diff, and
    /// independent verification summaries for Cloud Gemini semantic review.
    pub async fn pack_review_bundle(
        repo_path: &Path,
        bundle: &HandoffBundle,
        base_sha: &str,
        verified_sha: &str,
    ) -> Result<CloudReviewPackage> {
        let diff_out = Command::new("git")
            .args(["diff", base_sha, verified_sha])
            .current_dir(repo_path)
            .output()
            .await
            .map_err(|e| KernelError::GitError(e.to_string()))?;
        if !diff_out.status.success() {
            return Err(KernelError::GitError(
                String::from_utf8_lossy(&diff_out.stderr).to_string(),
            ));
        }
        let stat_out = Command::new("git")
            .args(["diff", "--stat", base_sha, verified_sha])
            .current_dir(repo_path)
            .output()
            .await
            .map_err(|e| KernelError::GitError(e.to_string()))?;
        let diff_stat = if stat_out.status.success() {
            String::from_utf8_lossy(&stat_out.stdout).to_string()
        } else {
            String::new()
        };
        let raw_diff = String::from_utf8_lossy(&diff_out.stdout);
        let bounded_diff = if raw_diff.len() > MAX_REVIEW_DIFF_BYTES {
            let mut end = MAX_REVIEW_DIFF_BYTES;
            while end > 0 && !raw_diff.is_char_boundary(end) {
                end -= 1;
            }
            format!(
                "=== git diff --stat ===\n{}\n=== truncated git diff (showing {end} of {} bytes; full diff omitted to protect review budget) ===\n{}\n... [TRUNCATED]\n",
                diff_stat.trim_end(),
                raw_diff.len(),
                &raw_diff[..end]
            )
        } else if diff_stat.trim().is_empty() {
            raw_diff.to_string()
        } else {
            format!(
                "=== git diff --stat ===\n{}\n\n{}",
                diff_stat.trim_end(),
                raw_diff
            )
        };

        let repo_map = tokio::fs::read_to_string(repo_path.join("docs/repository-map.md"))
            .await
            .ok();
        let verification_summaries = bundle
            .valid_verifications
            .iter()
            .map(|v| format!("{} [{:?}]: {}", v.oracle_id, v.status, v.summary))
            .collect();

        Ok(CloudReviewPackage {
            task_id: bundle.task.id.clone(),
            spec_rev: bundle.latest_spec.spec_rev,
            raw_user_prompt: bundle.latest_spec.raw_user_prompt.clone(),
            repository_map: repo_map,
            base_sha: base_sha.to_string(),
            verified_sha: verified_sha.to_string(),
            git_diff: bounded_diff,
            verification_summaries,
        })
    }
}

#[derive(Debug, Clone)]
pub struct CloudLoopFeedback {
    pub iteration: usize,
    pub last_failure_signature: Option<String>,
    pub last_failure_summary: Option<String>,
}

#[async_trait]
pub trait CloudPatchSource: Send + Sync {
    async fn propose_patch(&self, feedback: &CloudLoopFeedback) -> Result<CloudPatchProposal>;
}

#[derive(Debug, Clone)]
pub struct CloudPatchLoopResult {
    pub iterations: usize,
    pub candidate_sha: String,
    pub evidence: VerificationEvidence,
}

pub struct CloudPatchApplier;

impl CloudPatchApplier {
    fn validate_edit_path(rel_path: &str, allowed_scope: &[String]) -> Result<()> {
        if rel_path.trim().is_empty() {
            return Err(KernelError::WorkerError(
                "cloud edit path must not be empty".into(),
            ));
        }
        let p = Path::new(rel_path);
        if p.is_absolute() {
            return Err(KernelError::WorkerError(format!(
                "cloud edit path '{rel_path}' must be relative"
            )));
        }
        for comp in p.components() {
            if matches!(
                comp,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            ) {
                return Err(KernelError::WorkerError(format!(
                    "cloud edit path '{rel_path}' contains forbidden traversal"
                )));
            }
        }
        if !allowed_scope.is_empty()
            && !allowed_scope
                .iter()
                .any(|s| rel_path == s || rel_path.starts_with(s))
        {
            return Err(KernelError::WorkerError(format!(
                "cloud edit path '{rel_path}' is outside allowed_scope {:?}",
                allowed_scope
            )));
        }
        Ok(())
    }

    /// Cloud Brain + Local Hands bounded loop:
    /// Cloud model proposes structured edits -> Local kernel validates scope,
    /// writes inside isolated worktree, commits, and runs local verification.
    /// Stops immediately on `repeated_failures >= 2` or `max_iterations`.
    #[allow(clippy::too_many_arguments)]
    pub async fn apply_and_verify_loop(
        store: &Arc<dyn KernelStore>,
        verifier: &IndependentVerifier,
        task_id: &str,
        spec_rev: i64,
        lease_epoch: i64,
        worktree_path: &Path,
        base_sha: &str,
        allowed_scope: &[String],
        oracle: &OracleSpec,
        source: &dyn CloudPatchSource,
        max_iterations: usize,
    ) -> Result<CloudPatchLoopResult> {
        let mut last_failure_sig: Option<String> = None;
        let mut last_failure_summary: Option<String> = None;
        let mut repeated_failures: usize = 0;

        for iteration in 1..=max_iterations {
            let proposal = source
                .propose_patch(&CloudLoopFeedback {
                    iteration,
                    last_failure_signature: last_failure_sig.clone(),
                    last_failure_summary: last_failure_summary.clone(),
                })
                .await?;

            for edit in &proposal.edits {
                Self::validate_edit_path(&edit.path, allowed_scope)?;
            }

            GitWorkspaceManager::reset_worktree_to_base(worktree_path, base_sha).await?;
            for edit in &proposal.edits {
                let target = worktree_path.join(&edit.path);
                if let Some(parent) = target.parent() {
                    tokio::fs::create_dir_all(parent)
                        .await
                        .map_err(|e| KernelError::WorkerError(e.to_string()))?;
                }
                tokio::fs::write(&target, edit.content.as_bytes())
                    .await
                    .map_err(|e| KernelError::WorkerError(e.to_string()))?;
            }

            let candidate_sha = GitWorkspaceManager::commit_all(
                worktree_path,
                &format!("cloud-brain iter {iteration}: {}", proposal.summary),
            )
            .await?;

            let evs = verifier
                .verify_combined_tree(
                    task_id,
                    spec_rev,
                    &candidate_sha,
                    base_sha,
                    "local-hands-v1",
                    worktree_path,
                    std::slice::from_ref(oracle),
                )
                .await?;
            let ev = evs.into_iter().next().expect("single oracle result");

            if ev.status == EvidenceStatus::Pass {
                return Ok(CloudPatchLoopResult {
                    iterations: iteration,
                    candidate_sha,
                    evidence: ev,
                });
            }

            let sig = ev.summary.clone();
            if last_failure_sig.as_deref() == Some(&sig) {
                repeated_failures += 1;
            } else {
                repeated_failures = 1;
                last_failure_sig = Some(sig.clone());
            }
            last_failure_summary = Some(sig);

            if repeated_failures >= 2 || iteration == max_iterations {
                let susp = SuspensionRecord {
                    id: uuid::Uuid::new_v4().to_string(),
                    task_id: task_id.to_string(),
                    pause_reason: PauseReason::BudgetExhausted,
                    resume_stage: TaskStage::Executing,
                    bound_spec_rev: spec_rev,
                    bound_candidate_sha: Some(candidate_sha),
                    bound_effect_id: None,
                    options_json: serde_json::json!({
                        "iteration": iteration,
                        "repeated_failures": repeated_failures,
                        "last_failure": last_failure_summary,
                    }),
                    resolved_at: None,
                    resolution_json: None,
                    created_at: Utc::now(),
                };
                store.suspend_task(susp, lease_epoch).await?;
                return Err(KernelError::BudgetExhausted);
            }
        }

        Err(KernelError::BudgetExhausted)
    }
}
