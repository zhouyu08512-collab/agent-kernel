use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use sqlx::postgres::{PgPoolOptions, PgRow};
use sqlx::types::Json;
use sqlx::{PgPool, Row};

use crate::domain::{
    ApprovalKind, ApprovalRecord, CandidateArtifact, EffectIntent, EffectState, EvidenceStatus,
    HaltReason, HandoffBundle, KernelError, Lease, PauseReason, Result, SourcedClaim, SpecRevision,
    SuspensionRecord, Task, TaskStage, VerificationEvidence, VerificationKind, VerificationMode,
};
use crate::store::KernelStore;

const MIGRATION_SQL: &str = include_str!("../../migrations/postgres/001_init.sql");
const MIGRATION_002_SQL: &str = include_str!("../../migrations/postgres/002_quota_router.sql");
const MIGRATION_003_SQL: &str =
    include_str!("../../migrations/postgres/003_v05_real_quota_and_live.sql");
const MIGRATION_004_SQL: &str =
    include_str!("../../migrations/postgres/004_v07_studio_runtime.sql");

#[derive(Clone)]
pub struct PgStore {
    pool: PgPool,
}

impl PgStore {
    pub async fn connect(database_url: &str) -> Result<Self> {
        let pool = PgPoolOptions::new()
            .max_connections(16)
            .connect(database_url)
            .await
            .map_err(|e| KernelError::StoreError(e.to_string()))?;
        Ok(Self { pool })
    }

    pub fn pool(&self) -> &PgPool {
        &self.pool
    }
}

fn map_sqlx(err: sqlx::Error) -> KernelError {
    KernelError::StoreError(err.to_string())
}

fn row_to_task(row: &PgRow) -> Result<Task> {
    let stage: Json<TaskStage> = row.get("stage_json");
    Ok(Task {
        id: row.get("id"),
        stage: stage.0,
        current_spec_rev: row.get("current_spec_rev"),
        lease_holder: row.get("lease_holder"),
        lease_epoch: row.get("lease_epoch"),
        lease_expires_at: row.get("lease_expires_at"),
        base_sha: row.get("base_sha"),
        budget_max_attempts: row.get("budget_max_attempts"),
        attempts_used: row.get("attempts_used"),
        created_at: row.get("created_at"),
        updated_at: row.get("updated_at"),
    })
}

fn row_to_spec(row: &PgRow) -> Result<SpecRevision> {
    let scope: Json<Vec<String>> = row.get("allowed_scope_json");
    let inv: Json<Vec<String>> = row.get("invariants_json");
    let contract: Json<serde_json::Value> = row.get("contract_json");
    Ok(SpecRevision {
        task_id: row.get("task_id"),
        spec_rev: row.get("spec_rev"),
        raw_user_prompt: row.get("raw_user_prompt"),
        allowed_scope: scope.0,
        invariants: inv.0,
        contract_json: contract.0,
        created_at: row.get("created_at"),
    })
}

fn row_to_suspension(row: &PgRow) -> Result<SuspensionRecord> {
    let reason_s: String = row.get("pause_reason");
    let stage: Json<TaskStage> = row.get("resume_stage_json");
    let opts: Json<serde_json::Value> = row.get("options_json");
    let res: Option<Json<serde_json::Value>> = row.get("resolution_json");
    Ok(SuspensionRecord {
        id: row.get("id"),
        task_id: row.get("task_id"),
        pause_reason: PauseReason::from_str_checked(&reason_s)?,
        resume_stage: stage.0,
        bound_spec_rev: row.get("bound_spec_rev"),
        bound_candidate_sha: row.get("bound_candidate_sha"),
        bound_effect_id: row.get("bound_effect_id"),
        options_json: opts.0,
        resolved_at: row.get("resolved_at"),
        resolution_json: res.map(|j| j.0),
        created_at: row.get("created_at"),
    })
}

fn row_to_candidate(row: &PgRow) -> Result<CandidateArtifact> {
    let claims: Json<Vec<SourcedClaim>> = row.get("claims_json");
    Ok(CandidateArtifact {
        id: row.get("id"),
        task_id: row.get("task_id"),
        spec_rev: row.get("spec_rev"),
        subtask_id: row.get("subtask_id"),
        worker_id: row.get("worker_id"),
        base_sha: row.get("base_sha"),
        candidate_sha: row.get("candidate_sha"),
        combined_tree_sha: row.get("combined_tree_sha"),
        claims: claims.0,
        created_at: row.get("created_at"),
    })
}

fn row_to_verification(row: &PgRow) -> Result<VerificationEvidence> {
    let mode: Json<VerificationMode> = row.get("mode_json");
    let kind: Json<VerificationKind> = row.get("kind_json");
    let status_s: String = row.get("status");
    Ok(VerificationEvidence {
        id: row.get("id"),
        task_id: row.get("task_id"),
        spec_rev: row.get("spec_rev"),
        verified_sha: row.get("verified_sha"),
        base_sha: row.get("base_sha"),
        env_lock_hash: row.get("env_lock_hash"),
        oracle_id: row.get("oracle_id"),
        oracle_hash: row.get("oracle_hash"),
        is_release_gate: row.get("is_release_gate"),
        mode: mode.0,
        kind: kind.0,
        status: EvidenceStatus::from_str_checked(&status_s)?,
        summary: row.get("summary"),
        artifact_log_path: row.get("artifact_log_path"),
        created_at: row.get("created_at"),
    })
}

fn row_to_approval(row: &PgRow) -> Result<ApprovalRecord> {
    let kind_s: String = row.get("approval_kind");
    Ok(ApprovalRecord {
        id: row.get("id"),
        task_id: row.get("task_id"),
        approval_kind: ApprovalKind::from_str_checked(&kind_s)?,
        bound_spec_rev: row.get("bound_spec_rev"),
        bound_target_sha: row.get("bound_target_sha"),
        bound_effect_id: row.get("bound_effect_id"),
        approver: row.get("approver"),
        approved_at: row.get("approved_at"),
        invalidated_reason: row.get("invalidated_reason"),
    })
}

fn row_to_effect(row: &PgRow) -> Result<EffectIntent> {
    let state: Json<EffectState> = row.get("state_json");
    Ok(EffectIntent {
        effect_id: row.get("effect_id"),
        task_id: row.get("task_id"),
        spec_rev: row.get("spec_rev"),
        target_sha: row.get("target_sha"),
        target_system: row.get("target_system"),
        action_type: row.get("action_type"),
        idempotency_key: row.get("idempotency_key"),
        supports_idempotent_retry: row.get("supports_idempotent_retry"),
        supports_reconcile_query: row.get("supports_reconcile_query"),
        state: state.0,
        approval_id: row.get("approval_id"),
        created_at: row.get("created_at"),
        updated_at: row.get("updated_at"),
    })
}

#[async_trait]
impl KernelStore for PgStore {
    async fn migrate(&self) -> Result<()> {
        sqlx::raw_sql(MIGRATION_SQL)
            .execute(&self.pool)
            .await
            .map_err(map_sqlx)?;
        sqlx::raw_sql(MIGRATION_002_SQL)
            .execute(&self.pool)
            .await
            .map_err(map_sqlx)?;
        sqlx::raw_sql(MIGRATION_003_SQL)
            .execute(&self.pool)
            .await
            .map_err(map_sqlx)?;
        sqlx::raw_sql(MIGRATION_004_SQL)
            .execute(&self.pool)
            .await
            .map_err(map_sqlx)?;
        Ok(())
    }

    async fn create_task(
        &self,
        task_id: &str,
        raw_user_prompt: &str,
        base_sha: &str,
        allowed_scope: Vec<String>,
        invariants: Vec<String>,
        contract_json: serde_json::Value,
        budget_max_attempts: i64,
    ) -> Result<(Task, SpecRevision)> {
        let now: DateTime<Utc> = Utc::now();
        let stage = TaskStage::Investigating;

        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        sqlx::query(
            "INSERT INTO tasks (id, stage_json, current_spec_rev, lease_holder, lease_epoch, lease_expires_at, base_sha, budget_max_attempts, attempts_used, created_at, updated_at)
             VALUES ($1, $2, 1, NULL, 0, NULL, $3, $4, 0, $5, $6)",
        )
        .bind(task_id)
        .bind(Json(&stage))
        .bind(base_sha)
        .bind(budget_max_attempts)
        .bind(now)
        .bind(now)
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        sqlx::query(
            "INSERT INTO spec_revisions (task_id, spec_rev, raw_user_prompt, allowed_scope_json, invariants_json, contract_json, created_at)
             VALUES ($1, 1, $2, $3, $4, $5, $6)",
        )
        .bind(task_id)
        .bind(raw_user_prompt)
        .bind(Json(&allowed_scope))
        .bind(Json(&invariants))
        .bind(Json(&contract_json))
        .bind(now)
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        tx.commit().await.map_err(map_sqlx)?;

        Ok((
            Task {
                id: task_id.to_string(),
                stage,
                current_spec_rev: 1,
                lease_holder: None,
                lease_epoch: 0,
                lease_expires_at: None,
                base_sha: base_sha.to_string(),
                budget_max_attempts,
                attempts_used: 0,
                created_at: now,
                updated_at: now,
            },
            SpecRevision {
                task_id: task_id.to_string(),
                spec_rev: 1,
                raw_user_prompt: raw_user_prompt.to_string(),
                allowed_scope,
                invariants,
                contract_json,
                created_at: now,
            },
        ))
    }

    async fn get_task(&self, task_id: &str) -> Result<Task> {
        let row = sqlx::query("SELECT * FROM tasks WHERE id = $1")
            .bind(task_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(map_sqlx)?
            .ok_or_else(|| KernelError::NotFound(format!("task '{task_id}'")))?;
        row_to_task(&row)
    }

    async fn get_latest_spec(&self, task_id: &str) -> Result<SpecRevision> {
        let row = sqlx::query(
            "SELECT * FROM spec_revisions WHERE task_id = $1 ORDER BY spec_rev DESC LIMIT 1",
        )
        .bind(task_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx)?
        .ok_or_else(|| KernelError::NotFound(format!("spec for task '{task_id}'")))?;
        row_to_spec(&row)
    }

    async fn acquire_or_takeover_lease(
        &self,
        task_id: &str,
        holder_id: &str,
        ttl_secs: i64,
        force_takeover: bool,
    ) -> Result<Lease> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let row = sqlx::query("SELECT * FROM tasks WHERE id = $1 FOR UPDATE")
            .bind(task_id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(map_sqlx)?
            .ok_or_else(|| KernelError::NotFound(format!("task '{task_id}'")))?;
        let task = row_to_task(&row)?;

        let now = Utc::now();
        if !force_takeover {
            if let (Some(holder), Some(exp)) = (&task.lease_holder, task.lease_expires_at) {
                if holder != holder_id && exp > now {
                    return Err(KernelError::LeaseHeld {
                        holder: holder.clone(),
                        expires_at: exp,
                    });
                }
            }
        }

        let new_epoch = task.lease_epoch + 1;
        let expires_at = now + ChronoDuration::seconds(ttl_secs);
        sqlx::query(
            "UPDATE tasks SET lease_holder = $1, lease_epoch = $2, lease_expires_at = $3, updated_at = $4
             WHERE id = $5 AND lease_epoch = $6",
        )
        .bind(holder_id)
        .bind(new_epoch)
        .bind(expires_at)
        .bind(now)
        .bind(task_id)
        .bind(task.lease_epoch)
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        tx.commit().await.map_err(map_sqlx)?;
        Ok(Lease {
            task_id: task_id.to_string(),
            holder: holder_id.to_string(),
            epoch: new_epoch,
            expires_at,
        })
    }

    async fn revise_spec(
        &self,
        task_id: &str,
        expected_lease_epoch: i64,
        new_raw_prompt: Option<String>,
        allowed_scope: Vec<String>,
        invariants: Vec<String>,
        contract_json: serde_json::Value,
    ) -> Result<SpecRevision> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let row = sqlx::query("SELECT * FROM tasks WHERE id = $1 FOR UPDATE")
            .bind(task_id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(map_sqlx)?
            .ok_or_else(|| KernelError::NotFound(format!("task '{task_id}'")))?;
        let task = row_to_task(&row)?;
        if task.lease_epoch != expected_lease_epoch {
            return Err(KernelError::StaleLease {
                expected: expected_lease_epoch,
                actual: task.lease_epoch,
            });
        }

        let prev_row =
            sqlx::query("SELECT * FROM spec_revisions WHERE task_id = $1 AND spec_rev = $2")
                .bind(task_id)
                .bind(task.current_spec_rev)
                .fetch_one(&mut *tx)
                .await
                .map_err(map_sqlx)?;
        let prev_spec = row_to_spec(&prev_row)?;

        let new_rev = task.current_spec_rev + 1;
        let raw_prompt = new_raw_prompt.unwrap_or(prev_spec.raw_user_prompt);
        let now = Utc::now();

        sqlx::query(
            "INSERT INTO spec_revisions (task_id, spec_rev, raw_user_prompt, allowed_scope_json, invariants_json, contract_json, created_at)
             VALUES ($1, $2, $3, $4, $5, $6, $7)",
        )
        .bind(task_id)
        .bind(new_rev)
        .bind(&raw_prompt)
        .bind(Json(&allowed_scope))
        .bind(Json(&invariants))
        .bind(Json(&contract_json))
        .bind(now)
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        sqlx::query(
            "UPDATE tasks SET current_spec_rev = $1, updated_at = $2 WHERE id = $3 AND lease_epoch = $4",
        )
        .bind(new_rev)
        .bind(now)
        .bind(task_id)
        .bind(expected_lease_epoch)
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        sqlx::query(
            "UPDATE verifications SET status = 'stale' WHERE task_id = $1 AND spec_rev < $2 AND status != 'stale'",
        )
        .bind(task_id)
        .bind(new_rev)
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        sqlx::query(
            "UPDATE approvals SET invalidated_reason = $1 WHERE task_id = $2 AND bound_spec_rev < $3 AND invalidated_reason IS NULL",
        )
        .bind(format!("spec revised to rev {new_rev}"))
        .bind(task_id)
        .bind(new_rev)
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        tx.commit().await.map_err(map_sqlx)?;

        Ok(SpecRevision {
            task_id: task_id.to_string(),
            spec_rev: new_rev,
            raw_user_prompt: raw_prompt,
            allowed_scope,
            invariants,
            contract_json,
            created_at: now,
        })
    }

    async fn update_base_sha(
        &self,
        task_id: &str,
        expected_lease_epoch: i64,
        new_base_sha: &str,
    ) -> Result<Task> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let row = sqlx::query("SELECT * FROM tasks WHERE id = $1 FOR UPDATE")
            .bind(task_id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(map_sqlx)?
            .ok_or_else(|| KernelError::NotFound(format!("task '{task_id}'")))?;
        let task = row_to_task(&row)?;
        if task.lease_epoch != expected_lease_epoch {
            return Err(KernelError::StaleLease {
                expected: expected_lease_epoch,
                actual: task.lease_epoch,
            });
        }

        let now = Utc::now();
        sqlx::query(
            "UPDATE tasks SET base_sha = $1, updated_at = $2 WHERE id = $3 AND lease_epoch = $4",
        )
        .bind(new_base_sha)
        .bind(now)
        .bind(task_id)
        .bind(expected_lease_epoch)
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        sqlx::query(
            "UPDATE verifications SET status = 'stale' WHERE task_id = $1 AND base_sha != $2 AND status != 'stale'",
        )
        .bind(task_id)
        .bind(new_base_sha)
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        sqlx::query(
            "UPDATE approvals SET invalidated_reason = $1 WHERE task_id = $2 AND approval_kind = 'release_merge' AND invalidated_reason IS NULL",
        )
        .bind(format!("base_sha moved to {new_base_sha}"))
        .bind(task_id)
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        let updated = sqlx::query("SELECT * FROM tasks WHERE id = $1")
            .bind(task_id)
            .fetch_one(&mut *tx)
            .await
            .map_err(map_sqlx)?;
        tx.commit().await.map_err(map_sqlx)?;
        row_to_task(&updated)
    }

    async fn transition_stage(
        &self,
        task_id: &str,
        expected_spec_rev: i64,
        expected_lease_epoch: i64,
        new_stage: TaskStage,
    ) -> Result<Task> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let row = sqlx::query("SELECT * FROM tasks WHERE id = $1 FOR UPDATE")
            .bind(task_id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(map_sqlx)?
            .ok_or_else(|| KernelError::NotFound(format!("task '{task_id}'")))?;
        let task = row_to_task(&row)?;

        if task.lease_epoch != expected_lease_epoch {
            return Err(KernelError::StaleLease {
                expected: expected_lease_epoch,
                actual: task.lease_epoch,
            });
        }
        if task.current_spec_rev != expected_spec_rev {
            return Err(KernelError::SpecRevisionMismatch {
                expected: expected_spec_rev,
                actual: task.current_spec_rev,
            });
        }

        let now = Utc::now();
        sqlx::query(
            "UPDATE tasks SET stage_json = $1, updated_at = $2 WHERE id = $3 AND lease_epoch = $4 AND current_spec_rev = $5",
        )
        .bind(Json(&new_stage))
        .bind(now)
        .bind(task_id)
        .bind(expected_lease_epoch)
        .bind(expected_spec_rev)
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        let updated = sqlx::query("SELECT * FROM tasks WHERE id = $1")
            .bind(task_id)
            .fetch_one(&mut *tx)
            .await
            .map_err(map_sqlx)?;
        tx.commit().await.map_err(map_sqlx)?;
        row_to_task(&updated)
    }

    async fn record_attempt_or_halt(
        &self,
        task_id: &str,
        expected_lease_epoch: i64,
    ) -> Result<Task> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let row = sqlx::query("SELECT * FROM tasks WHERE id = $1 FOR UPDATE")
            .bind(task_id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(map_sqlx)?
            .ok_or_else(|| KernelError::NotFound(format!("task '{task_id}'")))?;
        let task = row_to_task(&row)?;

        if task.lease_epoch != expected_lease_epoch {
            return Err(KernelError::StaleLease {
                expected: expected_lease_epoch,
                actual: task.lease_epoch,
            });
        }

        let next_attempts = task.attempts_used + 1;
        let now = Utc::now();

        if next_attempts > task.budget_max_attempts {
            let halted = TaskStage::Halted {
                reason: HaltReason::BudgetExhausted,
            };
            sqlx::query(
                "UPDATE tasks SET stage_json = $1, updated_at = $2 WHERE id = $3 AND lease_epoch = $4",
            )
            .bind(Json(&halted))
            .bind(now)
            .bind(task_id)
            .bind(expected_lease_epoch)
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx)?;
            tx.commit().await.map_err(map_sqlx)?;
            return Err(KernelError::BudgetExhausted);
        }

        sqlx::query(
            "UPDATE tasks SET attempts_used = $1, updated_at = $2 WHERE id = $3 AND lease_epoch = $4",
        )
        .bind(next_attempts)
        .bind(now)
        .bind(task_id)
        .bind(expected_lease_epoch)
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        let updated = sqlx::query("SELECT * FROM tasks WHERE id = $1")
            .bind(task_id)
            .fetch_one(&mut *tx)
            .await
            .map_err(map_sqlx)?;
        tx.commit().await.map_err(map_sqlx)?;
        row_to_task(&updated)
    }

    async fn suspend_task(
        &self,
        record: SuspensionRecord,
        expected_lease_epoch: i64,
    ) -> Result<SuspensionRecord> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let row = sqlx::query("SELECT * FROM tasks WHERE id = $1 FOR UPDATE")
            .bind(&record.task_id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(map_sqlx)?
            .ok_or_else(|| KernelError::NotFound(format!("task '{}'", record.task_id)))?;
        let task = row_to_task(&row)?;

        if task.lease_epoch != expected_lease_epoch {
            return Err(KernelError::StaleLease {
                expected: expected_lease_epoch,
                actual: task.lease_epoch,
            });
        }
        if task.current_spec_rev != record.bound_spec_rev {
            return Err(KernelError::SpecRevisionMismatch {
                expected: record.bound_spec_rev,
                actual: task.current_spec_rev,
            });
        }

        sqlx::query(
            "INSERT INTO suspensions (id, task_id, pause_reason, resume_stage_json, bound_spec_rev, bound_candidate_sha, bound_effect_id, options_json, resolved_at, resolution_json, created_at)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)",
        )
        .bind(&record.id)
        .bind(&record.task_id)
        .bind(record.pause_reason.as_str())
        .bind(Json(&record.resume_stage))
        .bind(record.bound_spec_rev)
        .bind(&record.bound_candidate_sha)
        .bind(&record.bound_effect_id)
        .bind(Json(&record.options_json))
        .bind(record.resolved_at)
        .bind(record.resolution_json.as_ref().map(Json))
        .bind(record.created_at)
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        tx.commit().await.map_err(map_sqlx)?;
        Ok(record)
    }

    async fn resolve_suspension(
        &self,
        suspension_id: &str,
        resolution_json: serde_json::Value,
    ) -> Result<SuspensionRecord> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let s_row = sqlx::query("SELECT * FROM suspensions WHERE id = $1 FOR UPDATE")
            .bind(suspension_id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(map_sqlx)?
            .ok_or_else(|| KernelError::NotFound(format!("suspension '{suspension_id}'")))?;
        let susp = row_to_suspension(&s_row)?;

        let t_row = sqlx::query("SELECT * FROM tasks WHERE id = $1 FOR UPDATE")
            .bind(&susp.task_id)
            .fetch_one(&mut *tx)
            .await
            .map_err(map_sqlx)?;
        let task = row_to_task(&t_row)?;

        if susp.bound_spec_rev != task.current_spec_rev {
            return Err(KernelError::SpecRevisionMismatch {
                expected: susp.bound_spec_rev,
                actual: task.current_spec_rev,
            });
        }

        let now = Utc::now();
        sqlx::query("UPDATE suspensions SET resolved_at = $1, resolution_json = $2 WHERE id = $3")
            .bind(now)
            .bind(Json(&resolution_json))
            .bind(suspension_id)
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx)?;

        let updated = sqlx::query("SELECT * FROM suspensions WHERE id = $1")
            .bind(suspension_id)
            .fetch_one(&mut *tx)
            .await
            .map_err(map_sqlx)?;
        tx.commit().await.map_err(map_sqlx)?;
        row_to_suspension(&updated)
    }

    async fn submit_candidate(
        &self,
        candidate: CandidateArtifact,
        expected_lease_epoch: i64,
    ) -> Result<CandidateArtifact> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let row = sqlx::query("SELECT * FROM tasks WHERE id = $1 FOR UPDATE")
            .bind(&candidate.task_id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(map_sqlx)?
            .ok_or_else(|| KernelError::NotFound(format!("task '{}'", candidate.task_id)))?;
        let task = row_to_task(&row)?;

        if task.lease_epoch != expected_lease_epoch {
            return Err(KernelError::StaleLease {
                expected: expected_lease_epoch,
                actual: task.lease_epoch,
            });
        }
        if task.current_spec_rev != candidate.spec_rev {
            return Err(KernelError::SpecRevisionMismatch {
                expected: candidate.spec_rev,
                actual: task.current_spec_rev,
            });
        }

        sqlx::query(
            "INSERT INTO candidates (id, task_id, spec_rev, subtask_id, worker_id, base_sha, candidate_sha, combined_tree_sha, claims_json, created_at)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)",
        )
        .bind(&candidate.id)
        .bind(&candidate.task_id)
        .bind(candidate.spec_rev)
        .bind(&candidate.subtask_id)
        .bind(&candidate.worker_id)
        .bind(&candidate.base_sha)
        .bind(&candidate.candidate_sha)
        .bind(&candidate.combined_tree_sha)
        .bind(Json(&candidate.claims))
        .bind(candidate.created_at)
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        tx.commit().await.map_err(map_sqlx)?;
        Ok(candidate)
    }

    async fn list_candidates(
        &self,
        task_id: &str,
        spec_rev: Option<i64>,
    ) -> Result<Vec<CandidateArtifact>> {
        let rows = if let Some(rev) = spec_rev {
            sqlx::query("SELECT * FROM candidates WHERE task_id = $1 AND spec_rev = $2 ORDER BY created_at ASC")
                .bind(task_id)
                .bind(rev)
                .fetch_all(&self.pool)
                .await
                .map_err(map_sqlx)?
        } else {
            sqlx::query("SELECT * FROM candidates WHERE task_id = $1 ORDER BY created_at ASC")
                .bind(task_id)
                .fetch_all(&self.pool)
                .await
                .map_err(map_sqlx)?
        };
        rows.iter().map(row_to_candidate).collect()
    }

    async fn record_verification(
        &self,
        evidence: VerificationEvidence,
    ) -> Result<VerificationEvidence> {
        sqlx::query(
            "INSERT INTO verifications (id, task_id, spec_rev, verified_sha, base_sha, env_lock_hash, oracle_id, oracle_hash, is_release_gate, mode_json, kind_json, status, summary, artifact_log_path, created_at)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15)",
        )
        .bind(&evidence.id)
        .bind(&evidence.task_id)
        .bind(evidence.spec_rev)
        .bind(&evidence.verified_sha)
        .bind(&evidence.base_sha)
        .bind(&evidence.env_lock_hash)
        .bind(&evidence.oracle_id)
        .bind(&evidence.oracle_hash)
        .bind(evidence.is_release_gate)
        .bind(Json(&evidence.mode))
        .bind(Json(&evidence.kind))
        .bind(evidence.status.as_str())
        .bind(&evidence.summary)
        .bind(&evidence.artifact_log_path)
        .bind(evidence.created_at)
        .execute(&self.pool)
        .await
        .map_err(map_sqlx)?;
        Ok(evidence)
    }

    async fn list_verifications(
        &self,
        task_id: &str,
        verified_sha: Option<&str>,
    ) -> Result<Vec<VerificationEvidence>> {
        let rows = if let Some(sha) = verified_sha {
            sqlx::query("SELECT * FROM verifications WHERE task_id = $1 AND verified_sha = $2 ORDER BY created_at ASC")
                .bind(task_id)
                .bind(sha)
                .fetch_all(&self.pool)
                .await
                .map_err(map_sqlx)?
        } else {
            sqlx::query("SELECT * FROM verifications WHERE task_id = $1 ORDER BY created_at ASC")
                .bind(task_id)
                .fetch_all(&self.pool)
                .await
                .map_err(map_sqlx)?
        };
        rows.iter().map(row_to_verification).collect()
    }

    async fn find_reusable_hermetic_evidence(
        &self,
        verified_sha: &str,
        oracle_id: &str,
        oracle_hash: &str,
        env_lock_hash: &str,
        input_digest: &str,
    ) -> Result<Option<VerificationEvidence>> {
        let rows = sqlx::query(
            "SELECT * FROM verifications
             WHERE verified_sha = $1 AND oracle_id = $2 AND oracle_hash = $3 AND env_lock_hash = $4 AND status = 'pass'
             ORDER BY created_at DESC",
        )
        .bind(verified_sha)
        .bind(oracle_id)
        .bind(oracle_hash)
        .bind(env_lock_hash)
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;

        for row in rows {
            let ev = row_to_verification(&row)?;
            if let VerificationKind::Hermetic {
                input_digest: ref existing_digest,
            } = ev.kind
            {
                if existing_digest == input_digest {
                    return Ok(Some(ev));
                }
            }
        }
        Ok(None)
    }

    async fn record_approval(&self, approval: ApprovalRecord) -> Result<ApprovalRecord> {
        sqlx::query(
            "INSERT INTO approvals (id, task_id, approval_kind, bound_spec_rev, bound_target_sha, bound_effect_id, approver, approved_at, invalidated_reason)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
        )
        .bind(&approval.id)
        .bind(&approval.task_id)
        .bind(approval.approval_kind.as_str())
        .bind(approval.bound_spec_rev)
        .bind(&approval.bound_target_sha)
        .bind(&approval.bound_effect_id)
        .bind(&approval.approver)
        .bind(approval.approved_at)
        .bind(&approval.invalidated_reason)
        .execute(&self.pool)
        .await
        .map_err(map_sqlx)?;
        Ok(approval)
    }

    async fn verify_valid_approval(
        &self,
        approval_id: &str,
        expected_spec_rev: i64,
        expected_target_sha: Option<&str>,
        expected_effect_id: Option<&str>,
    ) -> Result<ApprovalRecord> {
        let row = sqlx::query("SELECT * FROM approvals WHERE id = $1")
            .bind(approval_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(map_sqlx)?
            .ok_or_else(|| KernelError::NotFound(format!("approval '{approval_id}'")))?;
        let app = row_to_approval(&row)?;

        if let Some(ref reason) = app.invalidated_reason {
            return Err(KernelError::ApprovalMismatch(format!(
                "approval invalidated: {reason}"
            )));
        }
        if app.bound_spec_rev != expected_spec_rev {
            return Err(KernelError::ApprovalMismatch(format!(
                "approval bound to spec_rev {}, current is {}",
                app.bound_spec_rev, expected_spec_rev
            )));
        }
        if let Some(exp_sha) = expected_target_sha {
            if app.bound_target_sha.as_deref() != Some(exp_sha) {
                return Err(KernelError::ApprovalMismatch(format!(
                    "approval bound to target_sha {:?}, expected {}",
                    app.bound_target_sha, exp_sha
                )));
            }
        }
        if let Some(exp_eff) = expected_effect_id {
            if app.bound_effect_id.as_deref() != Some(exp_eff) {
                return Err(KernelError::ApprovalMismatch(format!(
                    "approval bound to effect_id {:?}, expected {}",
                    app.bound_effect_id, exp_eff
                )));
            }
        }

        Ok(app)
    }

    async fn persist_effect_intent(
        &self,
        intent: EffectIntent,
        expected_lease_epoch: i64,
    ) -> Result<EffectIntent> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let row = sqlx::query("SELECT * FROM tasks WHERE id = $1 FOR UPDATE")
            .bind(&intent.task_id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(map_sqlx)?
            .ok_or_else(|| KernelError::NotFound(format!("task '{}'", intent.task_id)))?;
        let task = row_to_task(&row)?;

        if task.lease_epoch != expected_lease_epoch {
            return Err(KernelError::StaleLease {
                expected: expected_lease_epoch,
                actual: task.lease_epoch,
            });
        }
        if task.current_spec_rev != intent.spec_rev {
            return Err(KernelError::SpecRevisionMismatch {
                expected: intent.spec_rev,
                actual: task.current_spec_rev,
            });
        }

        sqlx::query(
            "INSERT INTO external_effects (effect_id, task_id, spec_rev, target_sha, target_system, action_type, idempotency_key, supports_idempotent_retry, supports_reconcile_query, state_json, approval_id, created_at, updated_at)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13)",
        )
        .bind(&intent.effect_id)
        .bind(&intent.task_id)
        .bind(intent.spec_rev)
        .bind(&intent.target_sha)
        .bind(&intent.target_system)
        .bind(&intent.action_type)
        .bind(&intent.idempotency_key)
        .bind(intent.supports_idempotent_retry)
        .bind(intent.supports_reconcile_query)
        .bind(Json(&intent.state))
        .bind(&intent.approval_id)
        .bind(intent.created_at)
        .bind(intent.updated_at)
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        tx.commit().await.map_err(map_sqlx)?;
        Ok(intent)
    }

    async fn update_effect_state(
        &self,
        effect_id: &str,
        new_state: EffectState,
    ) -> Result<EffectIntent> {
        let now = Utc::now();
        let res = sqlx::query(
            "UPDATE external_effects SET state_json = $1, updated_at = $2 WHERE effect_id = $3",
        )
        .bind(Json(&new_state))
        .bind(now)
        .bind(effect_id)
        .execute(&self.pool)
        .await
        .map_err(map_sqlx)?;

        if res.rows_affected() == 0 {
            return Err(KernelError::NotFound(format!("effect '{effect_id}'")));
        }
        self.get_effect(effect_id).await
    }

    async fn get_effect(&self, effect_id: &str) -> Result<EffectIntent> {
        let row = sqlx::query("SELECT * FROM external_effects WHERE effect_id = $1")
            .bind(effect_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(map_sqlx)?
            .ok_or_else(|| KernelError::NotFound(format!("effect '{effect_id}'")))?;
        row_to_effect(&row)
    }

    async fn list_pending_or_unknown_effects(&self, task_id: &str) -> Result<Vec<EffectIntent>> {
        let rows = sqlx::query(
            "SELECT * FROM external_effects WHERE task_id = $1 ORDER BY created_at ASC",
        )
        .bind(task_id)
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;

        let mut out = Vec::new();
        for row in rows {
            let eff = row_to_effect(&row)?;
            match eff.state {
                EffectState::Succeeded { .. } | EffectState::Aborted { .. } => {}
                _ => out.push(eff),
            }
        }
        Ok(out)
    }

    async fn build_handoff_bundle(&self, task_id: &str) -> Result<HandoffBundle> {
        let task = self.get_task(task_id).await?;
        let latest_spec = self.get_latest_spec(task_id).await?;
        let valid_candidates = self
            .list_candidates(task_id, Some(task.current_spec_rev))
            .await?;

        let all_verifications = self.list_verifications(task_id, None).await?;
        let mut valid_verifications = Vec::new();
        let mut stale_verifications = Vec::new();
        for ev in all_verifications {
            if ev.status == EvidenceStatus::Stale
                || ev.spec_rev != task.current_spec_rev
                || ev.base_sha != task.base_sha
            {
                stale_verifications.push(ev);
            } else {
                valid_verifications.push(ev);
            }
        }

        let susp_rows = sqlx::query(
            "SELECT * FROM suspensions WHERE task_id = $1 AND resolved_at IS NULL ORDER BY created_at ASC",
        )
        .bind(task_id)
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;
        let open_suspensions = susp_rows
            .iter()
            .map(row_to_suspension)
            .collect::<Result<Vec<_>>>()?;

        let app_rows = sqlx::query(
            "SELECT * FROM approvals WHERE task_id = $1 AND bound_spec_rev = $2 AND invalidated_reason IS NULL ORDER BY approved_at ASC",
        )
        .bind(task_id)
        .bind(task.current_spec_rev)
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;
        let active_approvals = app_rows
            .iter()
            .map(row_to_approval)
            .collect::<Result<Vec<_>>>()?;

        let pending_or_unknown_effects = self.list_pending_or_unknown_effects(task_id).await?;

        Ok(HandoffBundle {
            task,
            latest_spec,
            valid_candidates,
            valid_verifications,
            stale_verifications,
            open_suspensions,
            active_approvals,
            pending_or_unknown_effects,
        })
    }
}
