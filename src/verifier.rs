use std::path::Path;
use std::sync::Arc;

use chrono::Utc;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::process::Command;

use crate::domain::{
    EvidenceStatus, KernelError, Result, VerificationEvidence, VerificationKind, VerificationMode,
};
use crate::store::KernelStore;

#[derive(Debug, Clone)]
pub struct AntiGamingConfig {
    pub allowed_scope: Vec<String>,
    pub allow_existing_test_edits: bool,
    pub protected_gate_prefixes: Vec<String>,
}

impl Default for AntiGamingConfig {
    fn default() -> Self {
        Self {
            allowed_scope: vec![],
            allow_existing_test_edits: false,
            protected_gate_prefixes: vec![
                ".github/workflows/".to_string(),
                "contracts/".to_string(),
            ],
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SemanticReviewVerdict {
    Pass,
    Fail,
    Uncertain,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RecommendedNextStep {
    Accept,
    Revise,
    HumanReview,
}

/// Independent Semantic Reviewer output schema (Doc Section 15).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SemanticReviewOutput {
    pub verdict: SemanticReviewVerdict,
    pub score: f64,
    #[serde(default)]
    pub blocking_issues: Vec<String>,
    #[serde(default)]
    pub non_blocking_issues: Vec<String>,
    #[serde(default)]
    pub evidence_checked: Vec<String>,
    pub recommended_next_step: RecommendedNextStep,
}

const ANTI_GAMING_TAGS: &[&str] = &[
    "#[ignore",
    ".skip(",
    "pytest.mark.skip",
    "eslint-disable",
    "#[allow(",
    "@ts-ignore",
    "# noqa",
];

#[derive(Debug, Clone)]
pub struct OracleSpec {
    pub oracle_id: String,
    pub oracle_hash: String,
    pub command: Vec<String>,
    pub is_release_gate: bool,
    pub hermetic: bool,
    pub mode: VerificationMode,
    pub observed_target: String,
    pub preconditions: String,
    /// Optional reason to explicitly mark this oracle as `Unverified` instead of running
    /// (e.g., external sandbox/vendor unavailable).
    pub skip_unverified_reason: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ReleaseGateDecision {
    pub passed: bool,
    pub reasons: Vec<String>,
    pub unverified_oracles: Vec<String>,
}

pub struct IndependentVerifier {
    store: Arc<dyn KernelStore>,
}

impl IndependentVerifier {
    pub fn new(store: Arc<dyn KernelStore>) -> Self {
        Self { store }
    }

    pub fn compute_input_digest(
        verified_sha: &str,
        oracle_hash: &str,
        env_lock_hash: &str,
    ) -> String {
        let mut h = Sha256::new();
        h.update(verified_sha.as_bytes());
        h.update(b":");
        h.update(oracle_hash.as_bytes());
        h.update(b":");
        h.update(env_lock_hash.as_bytes());
        hex::encode(h.finalize())
    }

    /// Executes all declared oracles against the exact combined deliverable tree (`combined_worktree`),
    /// reusing prior `Pass` evidence ONLY when `hermetic == true` and all four digests match.
    #[allow(clippy::too_many_arguments)]
    pub async fn verify_combined_tree(
        &self,
        task_id: &str,
        spec_rev: i64,
        verified_sha: &str,
        base_sha: &str,
        env_lock_hash: &str,
        combined_worktree: &Path,
        oracles: &[OracleSpec],
    ) -> Result<Vec<VerificationEvidence>> {
        let mut futures = Vec::with_capacity(oracles.len());
        for oracle in oracles {
            futures.push(self.run_single_oracle(
                task_id,
                spec_rev,
                verified_sha,
                base_sha,
                env_lock_hash,
                combined_worktree,
                oracle.clone(),
            ));
        }

        let mut results = Vec::with_capacity(oracles.len());
        for fut in futures {
            results.push(fut.await?);
        }
        Ok(results)
    }

    #[allow(clippy::too_many_arguments)]
    async fn run_single_oracle(
        &self,
        task_id: &str,
        spec_rev: i64,
        verified_sha: &str,
        base_sha: &str,
        env_lock_hash: &str,
        combined_worktree: &Path,
        oracle: OracleSpec,
    ) -> Result<VerificationEvidence> {
        let input_digest =
            Self::compute_input_digest(verified_sha, &oracle.oracle_hash, env_lock_hash);

        if let Some(ref reason) = oracle.skip_unverified_reason {
            let kind = if oracle.hermetic {
                VerificationKind::Hermetic { input_digest }
            } else {
                VerificationKind::NonHermeticRuntime {
                    observed_target: oracle.observed_target.clone(),
                    observed_at: Utc::now(),
                    preconditions: oracle.preconditions.clone(),
                }
            };
            let ev = VerificationEvidence {
                id: uuid::Uuid::new_v4().to_string(),
                task_id: task_id.to_string(),
                spec_rev,
                verified_sha: verified_sha.to_string(),
                base_sha: base_sha.to_string(),
                env_lock_hash: env_lock_hash.to_string(),
                oracle_id: oracle.oracle_id,
                oracle_hash: oracle.oracle_hash,
                is_release_gate: oracle.is_release_gate,
                mode: oracle.mode,
                kind,
                status: EvidenceStatus::Unverified,
                summary: format!("unverified: {reason}"),
                artifact_log_path: None,
                created_at: Utc::now(),
            };
            return self.store.record_verification(ev).await;
        }

        // Hermetic reuse check: NEVER auto-reuse NonHermeticRuntime evidence.
        if oracle.hermetic {
            if let Some(cached) = self
                .store
                .find_reusable_hermetic_evidence(
                    verified_sha,
                    &oracle.oracle_id,
                    &oracle.oracle_hash,
                    env_lock_hash,
                    &input_digest,
                )
                .await?
            {
                return Ok(cached);
            }
        }

        if oracle.command.is_empty() {
            return Err(KernelError::StoreError(format!(
                "oracle '{}' has empty command",
                oracle.oracle_id
            )));
        }

        let out = Command::new(&oracle.command[0])
            .args(&oracle.command[1..])
            .current_dir(combined_worktree)
            .output()
            .await
            .map_err(|e| {
                KernelError::WorkerError(format!(
                    "failed executing oracle '{}': {e}",
                    oracle.oracle_id
                ))
            })?;

        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        let status = if out.status.success() {
            EvidenceStatus::Pass
        } else {
            EvidenceStatus::Fail
        };

        let kind = if oracle.hermetic {
            VerificationKind::Hermetic { input_digest }
        } else {
            VerificationKind::NonHermeticRuntime {
                observed_target: oracle.observed_target,
                observed_at: Utc::now(),
                preconditions: oracle.preconditions,
            }
        };

        let summary = format!(
            "exit={} stdout='{}' stderr='{}'",
            out.status,
            stdout.trim().chars().take(240).collect::<String>(),
            stderr.trim().chars().take(240).collect::<String>()
        );

        let ev = VerificationEvidence {
            id: uuid::Uuid::new_v4().to_string(),
            task_id: task_id.to_string(),
            spec_rev,
            verified_sha: verified_sha.to_string(),
            base_sha: base_sha.to_string(),
            env_lock_hash: env_lock_hash.to_string(),
            oracle_id: oracle.oracle_id,
            oracle_hash: oracle.oracle_hash,
            is_release_gate: oracle.is_release_gate,
            mode: oracle.mode,
            kind,
            status,
            summary,
            artifact_log_path: None,
            created_at: Utc::now(),
        };
        self.store.record_verification(ev).await
    }

    /// Evaluates whether the exact `expected_combined_sha` at `expected_spec_rev` and
    /// `expected_base_sha` satisfies all required release-gate oracles.
    pub async fn evaluate_release_gate(
        &self,
        task_id: &str,
        expected_spec_rev: i64,
        expected_base_sha: &str,
        expected_combined_sha: &str,
        required_gate_oracles: &[String],
    ) -> Result<ReleaseGateDecision> {
        let all = self
            .store
            .list_verifications(task_id, Some(expected_combined_sha))
            .await?;

        let mut reasons = Vec::new();
        let mut unverified_oracles = Vec::new();

        for req_id in required_gate_oracles {
            let matching = all
                .iter()
                .filter(|ev| {
                    &ev.oracle_id == req_id
                        && ev.spec_rev == expected_spec_rev
                        && ev.base_sha == expected_base_sha
                        && ev.status != EvidenceStatus::Stale
                })
                .max_by_key(|ev| ev.created_at);

            match matching {
                None => {
                    unverified_oracles.push(req_id.clone());
                    reasons.push(format!(
                        "oracle '{req_id}' missing fresh evidence for combined tree"
                    ));
                }
                Some(ev) => match ev.status {
                    EvidenceStatus::Pass => {
                        if let VerificationMode::BugRepro {
                            failed_for_target_reason_on_base: false,
                            ..
                        } = ev.mode
                        {
                            reasons.push(format!(
                                "bug_repro oracle '{req_id}' did not confirm baseline failure for target behavior"
                            ));
                        }
                    }
                    EvidenceStatus::Unverified => {
                        unverified_oracles.push(req_id.clone());
                        reasons.push(format!("oracle '{req_id}' is unverified"));
                    }
                    EvidenceStatus::NeedsHuman => {
                        reasons.push(format!("oracle '{req_id}' requires human judgment"));
                    }
                    EvidenceStatus::Fail => {
                        reasons.push(format!("oracle '{req_id}' failed: {}", ev.summary));
                    }
                    EvidenceStatus::Stale => {
                        reasons.push(format!("oracle '{req_id}' is stale"));
                    }
                },
            }
        }

        Ok(ReleaseGateDecision {
            passed: reasons.is_empty(),
            reasons,
            unverified_oracles,
        })
    }

    /// Deterministic anti-gaming diff gate (Doc Section 11):
    /// blocks added skip/disable tags, unauthorized edits/deletions of existing tests
    /// or protected gate configs, and edits outside `allowed_scope`.
    #[allow(clippy::too_many_arguments)]
    pub async fn check_diff_anti_gaming(
        &self,
        task_id: &str,
        spec_rev: i64,
        repo_path: &Path,
        base_sha: &str,
        verified_sha: &str,
        env_lock_hash: &str,
        cfg: &AntiGamingConfig,
    ) -> Result<VerificationEvidence> {
        let name_status = Command::new("git")
            .args(["diff", "--name-status", base_sha, verified_sha])
            .current_dir(repo_path)
            .output()
            .await
            .map_err(|e| KernelError::GitError(e.to_string()))?;
        if !name_status.status.success() {
            return Err(KernelError::GitError(
                String::from_utf8_lossy(&name_status.stderr).to_string(),
            ));
        }

        let mut violations = Vec::new();
        for line in String::from_utf8_lossy(&name_status.stdout).lines() {
            let parts: Vec<&str> = line.split('\t').collect();
            if parts.len() < 2 {
                continue;
            }
            let status_code = parts[0];
            let path = parts[parts.len() - 1];

            if !cfg.allowed_scope.is_empty()
                && !cfg
                    .allowed_scope
                    .iter()
                    .any(|s| path == s || path.starts_with(s))
            {
                violations.push(format!("path outside allowed_scope: {path}"));
            }

            let is_modify_or_delete = status_code.starts_with('M')
                || status_code.starts_with('D')
                || status_code.starts_with('R');

            if is_modify_or_delete {
                let is_test_path = path.starts_with("tests/")
                    || path.contains("/tests/")
                    || path.contains("_test.")
                    || path.contains(".test.")
                    || path.contains(".spec.");
                if is_test_path && !cfg.allow_existing_test_edits {
                    violations.push(format!(
                        "unauthorized modification of existing test file: {path}"
                    ));
                }
                if cfg
                    .protected_gate_prefixes
                    .iter()
                    .any(|prefix| path.starts_with(prefix))
                {
                    violations.push(format!(
                        "unauthorized modification of protected gate path: {path}"
                    ));
                }
            }
        }

        let patch_out = Command::new("git")
            .args(["diff", "-U0", base_sha, verified_sha])
            .current_dir(repo_path)
            .output()
            .await
            .map_err(|e| KernelError::GitError(e.to_string()))?;
        let mut current_file = String::new();
        for line in String::from_utf8_lossy(&patch_out.stdout).lines() {
            if let Some(rest) = line.strip_prefix("+++ b/") {
                current_file = rest.to_string();
                continue;
            }
            if line.starts_with('+') && !line.starts_with("+++") {
                for tag in ANTI_GAMING_TAGS {
                    if line.contains(tag) {
                        violations.push(format!(
                            "skip/disable tag '{tag}' added in '{current_file}'"
                        ));
                    }
                }
            }
        }

        let status = if violations.is_empty() {
            EvidenceStatus::Pass
        } else {
            EvidenceStatus::Fail
        };
        let summary = if violations.is_empty() {
            "anti-gaming diff gate passed (no skip tags, no unauthorized test/gate edits)".into()
        } else {
            format!("anti-gaming violations: {}", violations.join("; "))
        };
        let input_digest =
            Self::compute_input_digest(verified_sha, "anti-gaming-v1", env_lock_hash);
        let ev = VerificationEvidence {
            id: uuid::Uuid::new_v4().to_string(),
            task_id: task_id.to_string(),
            spec_rev,
            verified_sha: verified_sha.to_string(),
            base_sha: base_sha.to_string(),
            env_lock_hash: env_lock_hash.to_string(),
            oracle_id: "anti-gaming-diff-gate".to_string(),
            oracle_hash: "anti-gaming-v1".to_string(),
            is_release_gate: true,
            mode: VerificationMode::MigrationInvariant,
            kind: VerificationKind::Hermetic { input_digest },
            status,
            summary,
            artifact_log_path: None,
            created_at: Utc::now(),
        };
        self.store.record_verification(ev).await
    }

    /// Parses and records an Independent Semantic Reviewer's strict JSON verdict
    /// as `NonHermeticRuntime` (never auto-reused across runs).
    #[allow(clippy::too_many_arguments)]
    pub async fn record_semantic_review(
        &self,
        task_id: &str,
        spec_rev: i64,
        verified_sha: &str,
        base_sha: &str,
        env_lock_hash: &str,
        reviewer_slot_id: &str,
        raw_json: &str,
    ) -> Result<(SemanticReviewOutput, VerificationEvidence)> {
        let cleaned = raw_json
            .trim()
            .trim_start_matches("```json")
            .trim_start_matches("```")
            .trim_end_matches("```")
            .trim();
        let parsed: SemanticReviewOutput =
            match serde_json::from_str::<SemanticReviewOutput>(cleaned) {
                Ok(v) => v,
                Err(first_err) => {
                    if let (Some(start), Some(end)) = (cleaned.find('{'), cleaned.rfind('}')) {
                        if end > start {
                            serde_json::from_str(&cleaned[start..=end]).map_err(|e| {
                                KernelError::WorkerError(format!(
                                    "invalid semantic reviewer JSON output: {e} (raw={cleaned})"
                                ))
                            })?
                        } else {
                            return Err(KernelError::WorkerError(format!(
                                "invalid semantic reviewer JSON output: {first_err}"
                            )));
                        }
                    } else {
                        return Err(KernelError::WorkerError(format!(
                            "invalid semantic reviewer JSON output: {first_err}"
                        )));
                    }
                }
            };

        let status = match parsed.verdict {
            SemanticReviewVerdict::Pass if parsed.blocking_issues.is_empty() => {
                EvidenceStatus::Pass
            }
            SemanticReviewVerdict::Pass | SemanticReviewVerdict::Fail => EvidenceStatus::Fail,
            SemanticReviewVerdict::Uncertain => EvidenceStatus::NeedsHuman,
        };

        let ev = VerificationEvidence {
            id: uuid::Uuid::new_v4().to_string(),
            task_id: task_id.to_string(),
            spec_rev,
            verified_sha: verified_sha.to_string(),
            base_sha: base_sha.to_string(),
            env_lock_hash: env_lock_hash.to_string(),
            oracle_id: "semantic-review".to_string(),
            oracle_hash: "reviewer-v1".to_string(),
            is_release_gate: true,
            mode: VerificationMode::HumanUxReview,
            kind: VerificationKind::NonHermeticRuntime {
                observed_target: format!("semantic-reviewer:{reviewer_slot_id}"),
                observed_at: Utc::now(),
                preconditions: format!(
                    "score={:.2}, evidence_checked={:?}",
                    parsed.score, parsed.evidence_checked
                ),
            },
            status,
            summary: format!(
                "verdict={:?} next={:?} blocking={:?} non_blocking={:?}",
                parsed.verdict,
                parsed.recommended_next_step,
                parsed.blocking_issues,
                parsed.non_blocking_issues
            ),
            artifact_log_path: None,
            created_at: Utc::now(),
        };
        let saved = self.store.record_verification(ev).await?;
        Ok((parsed, saved))
    }
}
