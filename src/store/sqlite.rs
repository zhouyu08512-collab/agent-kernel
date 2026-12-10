use std::path::PathBuf;
use std::str::FromStr;
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use serde::{Deserialize, Serialize};
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteRow};
use sqlx::{Row, SqlitePool};

use crate::domain::{
    ApprovalKind, ApprovalRecord, CandidateArtifact, EffectIntent, EffectState, EvidenceStatus,
    HaltReason, HandoffBundle, KernelError, Lease, PauseReason, Result, SpecRevision,
    SuspensionRecord, Task, TaskStage, VerificationEvidence, VerificationKind,
};
use crate::store::KernelStore;

const MIGRATION_SQL: &str = include_str!("../../migrations/sqlite/001_init.sql");
const MIGRATION_002_SQL: &str = include_str!("../../migrations/sqlite/002_quota_router.sql");
const MIGRATION_003_SQL: &str =
    include_str!("../../migrations/sqlite/003_v05_real_quota_and_live.sql");
const MIGRATION_004_SQL: &str = include_str!("../../migrations/sqlite/004_v07_studio_runtime.sql");

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum GateStatus {
    Pending,
    Approved,
    Rejected,
    NotApplicable,
}

impl GateStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Approved => "approved",
            Self::Rejected => "rejected",
            Self::NotApplicable => "not_applicable",
        }
    }

    pub fn from_str_checked(s: &str) -> Result<Self> {
        match s {
            "pending" => Ok(Self::Pending),
            "approved" => Ok(Self::Approved),
            "rejected" => Ok(Self::Rejected),
            "not_applicable" => Ok(Self::NotApplicable),
            other => Err(KernelError::StoreError(format!(
                "unknown gate status '{other}'"
            ))),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskGateRecord {
    pub task_id: String,
    pub gate_name: String,
    pub status: GateStatus,
    pub version: i64,
    pub note: Option<String>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ControlCommandRecord {
    pub id: String,
    pub task_id: String,
    pub command_type: String,
    pub payload: Option<String>,
    pub consumed: bool,
    pub created_at: DateTime<Utc>,
}

#[derive(Clone)]
pub struct SqliteStore {
    pool: SqlitePool,
    db_path: Option<PathBuf>,
}

impl SqliteStore {
    pub async fn connect(database_url: &str) -> Result<Self> {
        let db_path = database_url
            .strip_prefix("sqlite://")
            .and_then(|rest| rest.split('?').next())
            .filter(|p| !p.is_empty() && *p != ":memory:")
            .map(PathBuf::from);

        let opts = SqliteConnectOptions::from_str(database_url)
            .map_err(|e| KernelError::StoreError(e.to_string()))?
            .create_if_missing(true)
            .journal_mode(SqliteJournalMode::Wal)
            .busy_timeout(Duration::from_secs(5))
            .foreign_keys(true);

        let pool = SqlitePoolOptions::new()
            .max_connections(8)
            .connect_with(opts)
            .await
            .map_err(|e| KernelError::StoreError(e.to_string()))?;

        Ok(Self { pool, db_path })
    }

    pub fn pool(&self) -> &SqlitePool {
        &self.pool
    }

    pub fn db_path(&self) -> Option<&PathBuf> {
        self.db_path.as_ref()
    }

    pub async fn set_task_gate(
        &self,
        task_id: &str,
        gate_name: &str,
        status: GateStatus,
        version: i64,
        note: Option<&str>,
    ) -> Result<TaskGateRecord> {
        let now = Utc::now();
        let now_s = now.to_rfc3339();
        sqlx::query(
            "INSERT INTO task_gates (task_id, gate_name, status, version, note, updated_at)
             VALUES (?, ?, ?, ?, ?, ?)
             ON CONFLICT(task_id, gate_name) DO UPDATE SET
                status = excluded.status,
                version = excluded.version,
                note = excluded.note,
                updated_at = excluded.updated_at",
        )
        .bind(task_id)
        .bind(gate_name)
        .bind(status.as_str())
        .bind(version)
        .bind(note)
        .bind(&now_s)
        .execute(&self.pool)
        .await
        .map_err(map_sqlx)?;
        Ok(TaskGateRecord {
            task_id: task_id.to_string(),
            gate_name: gate_name.to_string(),
            status,
            version,
            note: note.map(str::to_string),
            updated_at: now,
        })
    }

    pub async fn list_task_gates(&self, task_id: &str) -> Result<Vec<TaskGateRecord>> {
        let rows = sqlx::query("SELECT * FROM task_gates WHERE task_id = ? ORDER BY gate_name ASC")
            .bind(task_id)
            .fetch_all(&self.pool)
            .await
            .map_err(map_sqlx)?;
        let mut out = Vec::with_capacity(rows.len());
        for row in rows {
            let st_s: String = row.get("status");
            let upd_s: String = row.get("updated_at");
            out.push(TaskGateRecord {
                task_id: row.get("task_id"),
                gate_name: row.get("gate_name"),
                status: GateStatus::from_str_checked(&st_s)?,
                version: row.get("version"),
                note: row.get("note"),
                updated_at: parse_dt(&upd_s)?,
            });
        }
        Ok(out)
    }

    pub async fn enqueue_control_command(
        &self,
        task_id: &str,
        command_type: &str,
        payload: Option<&str>,
    ) -> Result<ControlCommandRecord> {
        let id = uuid::Uuid::new_v4().to_string();
        let now = Utc::now();
        let now_s = now.to_rfc3339();
        sqlx::query(
            "INSERT INTO task_control_commands (id, task_id, command_type, payload, consumed, created_at)
             VALUES (?, ?, ?, ?, 0, ?)",
        )
        .bind(&id)
        .bind(task_id)
        .bind(command_type)
        .bind(payload)
        .bind(&now_s)
        .execute(&self.pool)
        .await
        .map_err(map_sqlx)?;
        Ok(ControlCommandRecord {
            id,
            task_id: task_id.to_string(),
            command_type: command_type.to_string(),
            payload: payload.map(str::to_string),
            consumed: false,
            created_at: now,
        })
    }

    pub async fn consume_control_commands(
        &self,
        task_id: &str,
    ) -> Result<Vec<ControlCommandRecord>> {
        let rows = sqlx::query(
            "SELECT * FROM task_control_commands
             WHERE task_id = ? AND consumed = 0
             ORDER BY created_at ASC",
        )
        .bind(task_id)
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;
        if rows.is_empty() {
            return Ok(vec![]);
        }
        let mut out = Vec::with_capacity(rows.len());
        for row in rows {
            let id: String = row.get("id");
            let created_s: String = row.get("created_at");
            out.push(ControlCommandRecord {
                id: id.clone(),
                task_id: row.get("task_id"),
                command_type: row.get("command_type"),
                payload: row.get("payload"),
                consumed: true,
                created_at: parse_dt(&created_s)?,
            });
            sqlx::query("UPDATE task_control_commands SET consumed = 1 WHERE id = ?")
                .bind(&id)
                .execute(&self.pool)
                .await
                .map_err(map_sqlx)?;
        }
        Ok(out)
    }
}

fn parse_dt(s: &str) -> Result<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(s)
        .map(|dt| dt.with_timezone(&Utc))
        .map_err(|e| KernelError::StoreError(format!("invalid datetime '{s}': {e}")))
}

fn parse_json<T: serde::de::DeserializeOwned>(s: &str) -> Result<T> {
    serde_json::from_str(s).map_err(|e| KernelError::StoreError(format!("json parse error: {e}")))
}

fn to_json<T: serde::Serialize>(v: &T) -> Result<String> {
    serde_json::to_string(v).map_err(|e| KernelError::StoreError(format!("json encode error: {e}")))
}

fn row_to_task(row: &SqliteRow) -> Result<Task> {
    let stage_s: String = row.get("stage_json");
    let lease_exp: Option<String> = row.get("lease_expires_at");
    let created_s: String = row.get("created_at");
    let updated_s: String = row.get("updated_at");
    Ok(Task {
        id: row.get("id"),
        stage: parse_json(&stage_s)?,
        current_spec_rev: row.get("current_spec_rev"),
        lease_holder: row.get("lease_holder"),
        lease_epoch: row.get("lease_epoch"),
        lease_expires_at: lease_exp.as_deref().map(parse_dt).transpose()?,
        base_sha: row.get("base_sha"),
        budget_max_attempts: row.get("budget_max_attempts"),
        attempts_used: row.get("attempts_used"),
        created_at: parse_dt(&created_s)?,
        updated_at: parse_dt(&updated_s)?,
    })
}

fn row_to_spec(row: &SqliteRow) -> Result<SpecRevision> {
    let scope_s: String = row.get("allowed_scope_json");
    let inv_s: String = row.get("invariants_json");
    let contract_s: String = row.get("contract_json");
    let created_s: String = row.get("created_at");
    Ok(SpecRevision {
        task_id: row.get("task_id"),
        spec_rev: row.get("spec_rev"),
        raw_user_prompt: row.get("raw_user_prompt"),
        allowed_scope: parse_json(&scope_s)?,
        invariants: parse_json(&inv_s)?,
        contract_json: parse_json(&contract_s)?,
        created_at: parse_dt(&created_s)?,
    })
}

fn row_to_suspension(row: &SqliteRow) -> Result<SuspensionRecord> {
    let reason_s: String = row.get("pause_reason");
    let stage_s: String = row.get("resume_stage_json");
    let opts_s: String = row.get("options_json");
    let resolved_s: Option<String> = row.get("resolved_at");
    let res_s: Option<String> = row.get("resolution_json");
    let created_s: String = row.get("created_at");
    Ok(SuspensionRecord {
        id: row.get("id"),
        task_id: row.get("task_id"),
        pause_reason: PauseReason::from_str_checked(&reason_s)?,
        resume_stage: parse_json(&stage_s)?,
        bound_spec_rev: row.get("bound_spec_rev"),
        bound_candidate_sha: row.get("bound_candidate_sha"),
        bound_effect_id: row.get("bound_effect_id"),
        options_json: parse_json(&opts_s)?,
        resolved_at: resolved_s.as_deref().map(parse_dt).transpose()?,
        resolution_json: res_s.as_deref().map(parse_json).transpose()?,
        created_at: parse_dt(&created_s)?,
    })
}

fn row_to_candidate(row: &SqliteRow) -> Result<CandidateArtifact> {
    let claims_s: String = row.get("claims_json");
    let created_s: String = row.get("created_at");
    Ok(CandidateArtifact {
        id: row.get("id"),
        task_id: row.get("task_id"),
        spec_rev: row.get("spec_rev"),
        subtask_id: row.get("subtask_id"),
        worker_id: row.get("worker_id"),
        base_sha: row.get("base_sha"),
        candidate_sha: row.get("candidate_sha"),
        combined_tree_sha: row.get("combined_tree_sha"),
        claims: parse_json(&claims_s)?,
        created_at: parse_dt(&created_s)?,
    })
}

fn row_to_verification(row: &SqliteRow) -> Result<VerificationEvidence> {
    let gate_i: i64 = row.get("is_release_gate");
    let mode_s: String = row.get("mode_json");
    let kind_s: String = row.get("kind_json");
    let status_s: String = row.get("status");
    let created_s: String = row.get("created_at");
    Ok(VerificationEvidence {
        id: row.get("id"),
        task_id: row.get("task_id"),
        spec_rev: row.get("spec_rev"),
        verified_sha: row.get("verified_sha"),
        base_sha: row.get("base_sha"),
        env_lock_hash: row.get("env_lock_hash"),
        oracle_id: row.get("oracle_id"),
        oracle_hash: row.get("oracle_hash"),
        is_release_gate: gate_i != 0,
        mode: parse_json(&mode_s)?,
        kind: parse_json(&kind_s)?,
        status: EvidenceStatus::from_str_checked(&status_s)?,
        summary: row.get("summary"),
        artifact_log_path: row.get("artifact_log_path"),
        created_at: parse_dt(&created_s)?,
    })
}

fn row_to_approval(row: &SqliteRow) -> Result<ApprovalRecord> {
    let kind_s: String = row.get("approval_kind");
    let approved_s: String = row.get("approved_at");
    Ok(ApprovalRecord {
        id: row.get("id"),
        task_id: row.get("task_id"),
        approval_kind: ApprovalKind::from_str_checked(&kind_s)?,
        bound_spec_rev: row.get("bound_spec_rev"),
        bound_target_sha: row.get("bound_target_sha"),
        bound_effect_id: row.get("bound_effect_id"),
        approver: row.get("approver"),
        approved_at: parse_dt(&approved_s)?,
        invalidated_reason: row.get("invalidated_reason"),
    })
}

fn row_to_effect(row: &SqliteRow) -> Result<EffectIntent> {
    let retry_i: i64 = row.get("supports_idempotent_retry");
    let query_i: i64 = row.get("supports_reconcile_query");
    let state_s: String = row.get("state_json");
    let created_s: String = row.get("created_at");
    let updated_s: String = row.get("updated_at");
    Ok(EffectIntent {
        effect_id: row.get("effect_id"),
        task_id: row.get("task_id"),
        spec_rev: row.get("spec_rev"),
        target_sha: row.get("target_sha"),
        target_system: row.get("target_system"),
        action_type: row.get("action_type"),
        idempotency_key: row.get("idempotency_key"),
        supports_idempotent_retry: retry_i != 0,
        supports_reconcile_query: query_i != 0,
        state: parse_json(&state_s)?,
        approval_id: row.get("approval_id"),
        created_at: parse_dt(&created_s)?,
        updated_at: parse_dt(&updated_s)?,
    })
}

fn map_sqlx(err: sqlx::Error) -> KernelError {
    KernelError::StoreError(err.to_string())
}

#[async_trait]
impl KernelStore for SqliteStore {
    async fn migrate(&self) -> Result<()> {
        if let Some(ref db_file) = self.db_path {
            if db_file.exists() {
                let has_slots: bool = sqlx::query_scalar(
                    "SELECT COUNT(*) > 0 FROM sqlite_master WHERE type='table' AND name='provider_slots'",
                )
                .fetch_one(&self.pool)
                .await
                .unwrap_or(false);
                let has_live_quota: bool = sqlx::query_scalar(
                    "SELECT COUNT(*) > 0 FROM sqlite_master WHERE type='table' AND name='slot_live_quota'",
                )
                .fetch_one(&self.pool)
                .await
                .unwrap_or(false);
                if has_slots && !has_live_quota {
                    let _ = sqlx::query("PRAGMA wal_checkpoint(TRUNCATE)")
                        .execute(&self.pool)
                        .await;
                    let bak_name = format!(
                        "{}.bak-v04-{}",
                        db_file.display(),
                        Utc::now().format("%Y%m%d%H%M%S")
                    );
                    tokio::fs::copy(db_file, &bak_name)
                        .await
                        .map_err(|e| KernelError::StoreError(format!("backup v0.4 db: {e}")))?;
                }
            }
        }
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
        let now = Utc::now();
        let now_s = now.to_rfc3339();
        let stage = TaskStage::Investigating;
        let stage_json = to_json(&stage)?;
        let scope_json = to_json(&allowed_scope)?;
        let inv_json = to_json(&invariants)?;
        let contract_s = to_json(&contract_json)?;

        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        sqlx::query(
            "INSERT INTO tasks (id, stage_json, current_spec_rev, lease_holder, lease_epoch, lease_expires_at, base_sha, budget_max_attempts, attempts_used, created_at, updated_at)
             VALUES (?, ?, 1, NULL, 0, NULL, ?, ?, 0, ?, ?)",
        )
        .bind(task_id)
        .bind(&stage_json)
        .bind(base_sha)
        .bind(budget_max_attempts)
        .bind(&now_s)
        .bind(&now_s)
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        sqlx::query(
            "INSERT INTO spec_revisions (task_id, spec_rev, raw_user_prompt, allowed_scope_json, invariants_json, contract_json, created_at)
             VALUES (?, 1, ?, ?, ?, ?, ?)",
        )
        .bind(task_id)
        .bind(raw_user_prompt)
        .bind(&scope_json)
        .bind(&inv_json)
        .bind(&contract_s)
        .bind(&now_s)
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
        let row = sqlx::query("SELECT * FROM tasks WHERE id = ?")
            .bind(task_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(map_sqlx)?
            .ok_or_else(|| KernelError::NotFound(format!("task '{task_id}'")))?;
        row_to_task(&row)
    }

    async fn get_latest_spec(&self, task_id: &str) -> Result<SpecRevision> {
        let row = sqlx::query(
            "SELECT * FROM spec_revisions WHERE task_id = ? ORDER BY spec_rev DESC LIMIT 1",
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
        let row = sqlx::query("SELECT * FROM tasks WHERE id = ?")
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
            "UPDATE tasks SET lease_holder = ?, lease_epoch = ?, lease_expires_at = ?, updated_at = ?
             WHERE id = ? AND lease_epoch = ?",
        )
        .bind(holder_id)
        .bind(new_epoch)
        .bind(expires_at.to_rfc3339())
        .bind(now.to_rfc3339())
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
        let row = sqlx::query("SELECT * FROM tasks WHERE id = ?")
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
            sqlx::query("SELECT * FROM spec_revisions WHERE task_id = ? AND spec_rev = ?")
                .bind(task_id)
                .bind(task.current_spec_rev)
                .fetch_one(&mut *tx)
                .await
                .map_err(map_sqlx)?;
        let prev_spec = row_to_spec(&prev_row)?;

        let new_rev = task.current_spec_rev + 1;
        let raw_prompt = new_raw_prompt.unwrap_or(prev_spec.raw_user_prompt);
        let now = Utc::now();
        let now_s = now.to_rfc3339();
        let scope_json = to_json(&allowed_scope)?;
        let inv_json = to_json(&invariants)?;
        let contract_s = to_json(&contract_json)?;

        sqlx::query(
            "INSERT INTO spec_revisions (task_id, spec_rev, raw_user_prompt, allowed_scope_json, invariants_json, contract_json, created_at)
             VALUES (?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(task_id)
        .bind(new_rev)
        .bind(&raw_prompt)
        .bind(&scope_json)
        .bind(&inv_json)
        .bind(&contract_s)
        .bind(&now_s)
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        sqlx::query(
            "UPDATE tasks SET current_spec_rev = ?, updated_at = ? WHERE id = ? AND lease_epoch = ?",
        )
        .bind(new_rev)
        .bind(&now_s)
        .bind(task_id)
        .bind(expected_lease_epoch)
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        // Cascade invalidation: prior verifications become stale; prior approvals are invalidated.
        sqlx::query(
            "UPDATE verifications SET status = 'stale' WHERE task_id = ? AND spec_rev < ? AND status != 'stale'",
        )
        .bind(task_id)
        .bind(new_rev)
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        sqlx::query(
            "UPDATE approvals SET invalidated_reason = ? WHERE task_id = ? AND bound_spec_rev < ? AND invalidated_reason IS NULL",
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
        let row = sqlx::query("SELECT * FROM tasks WHERE id = ?")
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

        let now_s = Utc::now().to_rfc3339();
        sqlx::query(
            "UPDATE tasks SET base_sha = ?, updated_at = ? WHERE id = ? AND lease_epoch = ?",
        )
        .bind(new_base_sha)
        .bind(&now_s)
        .bind(task_id)
        .bind(expected_lease_epoch)
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        // Main moved -> existing verifications for older base_sha become stale and old release_merge approvals become invalid.
        sqlx::query(
            "UPDATE verifications SET status = 'stale' WHERE task_id = ? AND base_sha != ? AND status != 'stale'",
        )
        .bind(task_id)
        .bind(new_base_sha)
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        sqlx::query(
            "UPDATE approvals SET invalidated_reason = ? WHERE task_id = ? AND approval_kind = 'release_merge' AND invalidated_reason IS NULL",
        )
        .bind(format!("base_sha moved to {new_base_sha}"))
        .bind(task_id)
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        let updated = sqlx::query("SELECT * FROM tasks WHERE id = ?")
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
        let row = sqlx::query("SELECT * FROM tasks WHERE id = ?")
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

        let now_s = Utc::now().to_rfc3339();
        let stage_json = to_json(&new_stage)?;
        sqlx::query(
            "UPDATE tasks SET stage_json = ?, updated_at = ? WHERE id = ? AND lease_epoch = ? AND current_spec_rev = ?",
        )
        .bind(&stage_json)
        .bind(&now_s)
        .bind(task_id)
        .bind(expected_lease_epoch)
        .bind(expected_spec_rev)
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        let updated = sqlx::query("SELECT * FROM tasks WHERE id = ?")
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
        let row = sqlx::query("SELECT * FROM tasks WHERE id = ?")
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
        let now_s = Utc::now().to_rfc3339();

        if next_attempts > task.budget_max_attempts {
            let halted = to_json(&TaskStage::Halted {
                reason: HaltReason::BudgetExhausted,
            })?;
            sqlx::query(
                "UPDATE tasks SET stage_json = ?, updated_at = ? WHERE id = ? AND lease_epoch = ?",
            )
            .bind(&halted)
            .bind(&now_s)
            .bind(task_id)
            .bind(expected_lease_epoch)
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx)?;
            tx.commit().await.map_err(map_sqlx)?;
            return Err(KernelError::BudgetExhausted);
        }

        sqlx::query(
            "UPDATE tasks SET attempts_used = ?, updated_at = ? WHERE id = ? AND lease_epoch = ?",
        )
        .bind(next_attempts)
        .bind(&now_s)
        .bind(task_id)
        .bind(expected_lease_epoch)
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        let updated = sqlx::query("SELECT * FROM tasks WHERE id = ?")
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
        let row = sqlx::query("SELECT * FROM tasks WHERE id = ?")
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
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&record.id)
        .bind(&record.task_id)
        .bind(record.pause_reason.as_str())
        .bind(to_json(&record.resume_stage)?)
        .bind(record.bound_spec_rev)
        .bind(&record.bound_candidate_sha)
        .bind(&record.bound_effect_id)
        .bind(to_json(&record.options_json)?)
        .bind(record.resolved_at.map(|d| d.to_rfc3339()))
        .bind(record.resolution_json.as_ref().map(to_json).transpose()?)
        .bind(record.created_at.to_rfc3339())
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
        let s_row = sqlx::query("SELECT * FROM suspensions WHERE id = ?")
            .bind(suspension_id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(map_sqlx)?
            .ok_or_else(|| KernelError::NotFound(format!("suspension '{suspension_id}'")))?;
        let susp = row_to_suspension(&s_row)?;

        let t_row = sqlx::query("SELECT * FROM tasks WHERE id = ?")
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
        let res_s = to_json(&resolution_json)?;
        sqlx::query("UPDATE suspensions SET resolved_at = ?, resolution_json = ? WHERE id = ?")
            .bind(now.to_rfc3339())
            .bind(&res_s)
            .bind(suspension_id)
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx)?;

        let updated = sqlx::query("SELECT * FROM suspensions WHERE id = ?")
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
        let row = sqlx::query("SELECT * FROM tasks WHERE id = ?")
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
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&candidate.id)
        .bind(&candidate.task_id)
        .bind(candidate.spec_rev)
        .bind(&candidate.subtask_id)
        .bind(&candidate.worker_id)
        .bind(&candidate.base_sha)
        .bind(&candidate.candidate_sha)
        .bind(&candidate.combined_tree_sha)
        .bind(to_json(&candidate.claims)?)
        .bind(candidate.created_at.to_rfc3339())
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
            sqlx::query("SELECT * FROM candidates WHERE task_id = ? AND spec_rev = ? ORDER BY created_at ASC")
                .bind(task_id)
                .bind(rev)
                .fetch_all(&self.pool)
                .await
                .map_err(map_sqlx)?
        } else {
            sqlx::query("SELECT * FROM candidates WHERE task_id = ? ORDER BY created_at ASC")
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
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&evidence.id)
        .bind(&evidence.task_id)
        .bind(evidence.spec_rev)
        .bind(&evidence.verified_sha)
        .bind(&evidence.base_sha)
        .bind(&evidence.env_lock_hash)
        .bind(&evidence.oracle_id)
        .bind(&evidence.oracle_hash)
        .bind(if evidence.is_release_gate { 1_i64 } else { 0_i64 })
        .bind(to_json(&evidence.mode)?)
        .bind(to_json(&evidence.kind)?)
        .bind(evidence.status.as_str())
        .bind(&evidence.summary)
        .bind(&evidence.artifact_log_path)
        .bind(evidence.created_at.to_rfc3339())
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
            sqlx::query("SELECT * FROM verifications WHERE task_id = ? AND verified_sha = ? ORDER BY created_at ASC")
                .bind(task_id)
                .bind(sha)
                .fetch_all(&self.pool)
                .await
                .map_err(map_sqlx)?
        } else {
            sqlx::query("SELECT * FROM verifications WHERE task_id = ? ORDER BY created_at ASC")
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
             WHERE verified_sha = ? AND oracle_id = ? AND oracle_hash = ? AND env_lock_hash = ? AND status = 'pass'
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
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&approval.id)
        .bind(&approval.task_id)
        .bind(approval.approval_kind.as_str())
        .bind(approval.bound_spec_rev)
        .bind(&approval.bound_target_sha)
        .bind(&approval.bound_effect_id)
        .bind(&approval.approver)
        .bind(approval.approved_at.to_rfc3339())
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
        let row = sqlx::query("SELECT * FROM approvals WHERE id = ?")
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
        let row = sqlx::query("SELECT * FROM tasks WHERE id = ?")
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
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&intent.effect_id)
        .bind(&intent.task_id)
        .bind(intent.spec_rev)
        .bind(&intent.target_sha)
        .bind(&intent.target_system)
        .bind(&intent.action_type)
        .bind(&intent.idempotency_key)
        .bind(if intent.supports_idempotent_retry { 1_i64 } else { 0_i64 })
        .bind(if intent.supports_reconcile_query { 1_i64 } else { 0_i64 })
        .bind(to_json(&intent.state)?)
        .bind(&intent.approval_id)
        .bind(intent.created_at.to_rfc3339())
        .bind(intent.updated_at.to_rfc3339())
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
        let now_s = Utc::now().to_rfc3339();
        let state_s = to_json(&new_state)?;
        let res = sqlx::query(
            "UPDATE external_effects SET state_json = ?, updated_at = ? WHERE effect_id = ?",
        )
        .bind(&state_s)
        .bind(&now_s)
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
        let row = sqlx::query("SELECT * FROM external_effects WHERE effect_id = ?")
            .bind(effect_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(map_sqlx)?
            .ok_or_else(|| KernelError::NotFound(format!("effect '{effect_id}'")))?;
        row_to_effect(&row)
    }

    async fn list_pending_or_unknown_effects(&self, task_id: &str) -> Result<Vec<EffectIntent>> {
        let rows =
            sqlx::query("SELECT * FROM external_effects WHERE task_id = ? ORDER BY created_at ASC")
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
            "SELECT * FROM suspensions WHERE task_id = ? AND resolved_at IS NULL ORDER BY created_at ASC",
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
            "SELECT * FROM approvals WHERE task_id = ? AND bound_spec_rev = ? AND invalidated_reason IS NULL ORDER BY approved_at ASC",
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
