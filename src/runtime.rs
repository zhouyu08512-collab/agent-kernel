use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::{Row, SqlitePool};
use uuid::Uuid;

use crate::domain::{KernelError, Result};

/// Default delegation depth limit: depth-1 workers cannot spawn downstream work unless
/// explicitly marked as a Coordinator (`can_delegate = true`).
pub const MAX_DEFAULT_DELEGATION_DEPTH: i64 = 1;
/// Hard ceiling even for top-level Coordinators to prevent runaway swarms.
pub const MAX_COORDINATOR_DEPTH: i64 = 3;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AssignmentMode {
    Work,
    Consult,
    Notify,
}

impl AssignmentMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Work => "work",
            Self::Consult => "consult",
            Self::Notify => "notify",
        }
    }

    pub fn from_str_checked(s: &str) -> Result<Self> {
        match s {
            "work" => Ok(Self::Work),
            "consult" => Ok(Self::Consult),
            "notify" => Ok(Self::Notify),
            other => Err(KernelError::StoreError(format!(
                "unknown assignment mode '{other}'"
            ))),
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AssignmentStatus {
    Queued,
    Running,
    Waiting,
    NeedsInput,
    Paused,
    Completed,
    Failed,
    Cancelled,
}

impl AssignmentStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Running => "running",
            Self::Waiting => "waiting",
            Self::NeedsInput => "needs_input",
            Self::Paused => "paused",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }

    pub fn is_terminal(&self) -> bool {
        matches!(self, Self::Completed | Self::Failed | Self::Cancelled)
    }

    pub fn from_str_checked(s: &str) -> Result<Self> {
        match s {
            "queued" => Ok(Self::Queued),
            "running" => Ok(Self::Running),
            "waiting" => Ok(Self::Waiting),
            "needs_input" => Ok(Self::NeedsInput),
            "paused" => Ok(Self::Paused),
            "completed" => Ok(Self::Completed),
            "failed" => Ok(Self::Failed),
            "cancelled" => Ok(Self::Cancelled),
            other => Err(KernelError::StoreError(format!(
                "unknown assignment status '{other}'"
            ))),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AssignmentArtifact {
    pub kind: String,
    pub path: String,
    #[serde(default)]
    pub label: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AssignmentRecord {
    pub id: String,
    pub root_id: String,
    pub parent_id: Option<String>,
    pub depth: i64,
    pub origin: String,
    pub requester_bot_id: Option<String>,
    pub assignee_bot_id: String,
    pub thread_id: String,
    pub mode: AssignmentMode,
    pub status: AssignmentStatus,
    pub title: String,
    pub brief: String,
    pub normalized_brief: String,
    pub waiting_on_bot_id: Option<String>,
    pub result_summary: Option<String>,
    pub artifacts: Vec<AssignmentArtifact>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AssignmentEvent {
    pub id: i64,
    pub assignment_id: String,
    pub from_status: Option<String>,
    pub to_status: String,
    pub actor: String,
    pub detail: String,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EnqueueAssignmentRequest {
    pub root_id: Option<String>,
    pub parent_id: Option<String>,
    pub origin: String,
    pub requester_bot_id: Option<String>,
    #[serde(default)]
    pub requester_can_delegate: bool,
    pub assignee_bot_id: String,
    pub thread_id: String,
    #[serde(default)]
    pub in_room: bool,
    #[serde(default = "default_work_mode")]
    pub mode: AssignmentMode,
    pub title: String,
    pub brief: String,
    #[serde(default)]
    pub rework: bool,
}

fn default_work_mode() -> AssignmentMode {
    AssignmentMode::Work
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "outcome", content = "assignment", rename_all = "snake_case")]
pub enum EnqueueOutcome {
    Created(AssignmentRecord),
    Deduplicated(AssignmentRecord),
}

fn map_sqlx(err: sqlx::Error) -> KernelError {
    KernelError::StoreError(err.to_string())
}

fn parse_dt(raw: &str) -> Result<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(raw)
        .map(|dt| dt.with_timezone(&Utc))
        .map_err(|e| KernelError::StoreError(format!("invalid rfc3339 '{raw}': {e}")))
}

fn normalize_brief(text: &str) -> String {
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    collapsed
        .trim_end_matches(['.', '!', '?', '。', '！', '？', ' '])
        .to_lowercase()
}

fn row_to_assignment(row: &sqlx::sqlite::SqliteRow) -> Result<AssignmentRecord> {
    let mode_s: String = row.get("mode");
    let status_s: String = row.get("status");
    let artifacts_s: String = row.get("artifacts_json");
    let created_s: String = row.get("created_at");
    let updated_s: String = row.get("updated_at");
    let artifacts: Vec<AssignmentArtifact> = serde_json::from_str(&artifacts_s)
        .map_err(|e| KernelError::StoreError(format!("parse assignment artifacts: {e}")))?;
    Ok(AssignmentRecord {
        id: row.get("id"),
        root_id: row.get("root_id"),
        parent_id: row.get("parent_id"),
        depth: row.get("depth"),
        origin: row.get("origin"),
        requester_bot_id: row.get("requester_bot_id"),
        assignee_bot_id: row.get("assignee_bot_id"),
        thread_id: row.get("thread_id"),
        mode: AssignmentMode::from_str_checked(&mode_s)?,
        status: AssignmentStatus::from_str_checked(&status_s)?,
        title: row.get("title"),
        brief: row.get("brief"),
        normalized_brief: row.get("normalized_brief"),
        waiting_on_bot_id: row.get("waiting_on_bot_id"),
        result_summary: row.get("result_summary"),
        artifacts,
        created_at: parse_dt(&created_s)?,
        updated_at: parse_dt(&updated_s)?,
    })
}

pub struct AssignmentRuntime<'a> {
    pool: &'a SqlitePool,
}

impl<'a> AssignmentRuntime<'a> {
    pub fn new(pool: &'a SqlitePool) -> Self {
        Self { pool }
    }

    pub async fn get(&self, id: &str) -> Result<AssignmentRecord> {
        let row = sqlx::query("SELECT * FROM assignments WHERE id = ?")
            .bind(id)
            .fetch_optional(self.pool)
            .await
            .map_err(map_sqlx)?
            .ok_or_else(|| KernelError::NotFound(format!("assignment '{id}'")))?;
        row_to_assignment(&row)
    }

    pub async fn enqueue(&self, req: EnqueueAssignmentRequest) -> Result<EnqueueOutcome> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;

        let mut root_id = req.root_id.clone();
        let mut depth = 0_i64;

        if let Some(ref pid) = req.parent_id {
            let parent_row = sqlx::query("SELECT * FROM assignments WHERE id = ?")
                .bind(pid)
                .fetch_optional(&mut *tx)
                .await
                .map_err(map_sqlx)?
                .ok_or_else(|| KernelError::NotFound(format!("parent assignment '{pid}'")))?;
            let parent = row_to_assignment(&parent_row)?;

            if !req.requester_can_delegate {
                return Err(KernelError::PolicyViolation(format!(
                    "delegation rejected: non-coordinator requester '{}' cannot spawn child assignment (MAX_DEPTH={})",
                    req.requester_bot_id.as_deref().unwrap_or("unknown"),
                    MAX_DEFAULT_DELEGATION_DEPTH
                )));
            }

            depth = parent.depth + 1;
            if depth > MAX_COORDINATOR_DEPTH {
                return Err(KernelError::PolicyViolation(format!(
                    "delegation rejected: depth {depth} exceeds MAX_COORDINATOR_DEPTH ({MAX_COORDINATOR_DEPTH})"
                )));
            }
            if root_id.is_none() {
                root_id = Some(parent.root_id.clone());
            }

            // Walk ancestor chain to block delegation cycles back to an active ancestor.
            let mut cursor = Some(parent);
            while let Some(node) = cursor {
                if node.assignee_bot_id == req.assignee_bot_id
                    || node.requester_bot_id.as_deref() == Some(req.assignee_bot_id.as_str())
                {
                    return Err(KernelError::PolicyViolation(format!(
                        "delegation cycle rejected: '{}' already in ancestor chain '{}'",
                        req.assignee_bot_id, node.id
                    )));
                }
                cursor = match node.parent_id {
                    Some(ref next_pid) => sqlx::query("SELECT * FROM assignments WHERE id = ?")
                        .bind(next_pid)
                        .fetch_optional(&mut *tx)
                        .await
                        .map_err(map_sqlx)?
                        .map(|r| row_to_assignment(&r))
                        .transpose()?,
                    None => None,
                };
            }
        }

        let norm = normalize_brief(&req.brief);

        // Deduplicate equivalent non-room active requests >= 40 chars across distinct threads.
        if !req.rework && !req.in_room && norm.chars().count() >= 40 {
            let dup = sqlx::query(
                "SELECT * FROM assignments
                 WHERE assignee_bot_id = ? AND mode = ? AND normalized_brief = ?
                   AND thread_id != ?
                   AND status IN ('queued', 'running', 'waiting')
                 ORDER BY created_at ASC LIMIT 1",
            )
            .bind(&req.assignee_bot_id)
            .bind(req.mode.as_str())
            .bind(&norm)
            .bind(&req.thread_id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(map_sqlx)?;

            if let Some(row) = dup {
                let existing = row_to_assignment(&row)?;
                tx.commit().await.map_err(map_sqlx)?;
                return Ok(EnqueueOutcome::Deduplicated(existing));
            }
        }

        let id = format!("asgn-{}", &Uuid::new_v4().to_string()[..12]);
        let final_root = root_id.unwrap_or_else(|| id.clone());
        let now = Utc::now();
        let now_s = now.to_rfc3339();
        let actor = req
            .requester_bot_id
            .clone()
            .unwrap_or_else(|| req.origin.clone());

        sqlx::query(
            "INSERT INTO assignments (
                id, root_id, parent_id, depth, origin, requester_bot_id, assignee_bot_id,
                thread_id, mode, status, title, brief, normalized_brief, waiting_on_bot_id,
                result_summary, artifacts_json, created_at, updated_at
             ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, 'queued', ?, ?, ?, NULL, NULL, '[]', ?, ?)",
        )
        .bind(&id)
        .bind(&final_root)
        .bind(&req.parent_id)
        .bind(depth)
        .bind(&req.origin)
        .bind(&req.requester_bot_id)
        .bind(&req.assignee_bot_id)
        .bind(&req.thread_id)
        .bind(req.mode.as_str())
        .bind(&req.title)
        .bind(&req.brief)
        .bind(&norm)
        .bind(&now_s)
        .bind(&now_s)
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        sqlx::query(
            "INSERT INTO assignment_events (assignment_id, from_status, to_status, actor, detail, created_at)
             VALUES (?, NULL, 'queued', ?, 'enqueued', ?)",
        )
        .bind(&id)
        .bind(&actor)
        .bind(&now_s)
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        tx.commit().await.map_err(map_sqlx)?;
        let created = self.get(&id).await?;
        Ok(EnqueueOutcome::Created(created))
    }

    pub async fn admit_or_wait(&self, id: &str, busy_bots: &[String]) -> Result<AssignmentRecord> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let row = sqlx::query("SELECT * FROM assignments WHERE id = ?")
            .bind(id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(map_sqlx)?
            .ok_or_else(|| KernelError::NotFound(format!("assignment '{id}'")))?;
        let current = row_to_assignment(&row)?;
        if current.status.is_terminal() {
            return Err(KernelError::PolicyViolation(
                "terminal assignment is immutable".into(),
            ));
        }

        let is_busy = busy_bots.iter().any(|b| b == &current.assignee_bot_id);
        let (next_status, wait_on, detail) = if is_busy {
            (
                AssignmentStatus::Waiting,
                Some(current.assignee_bot_id.clone()),
                format!("waiting for {} to become idle", current.assignee_bot_id),
            )
        } else {
            (
                AssignmentStatus::Running,
                None,
                "admitted for execution".to_string(),
            )
        };
        let now_s = Utc::now().to_rfc3339();

        sqlx::query(
            "UPDATE assignments SET status = ?, waiting_on_bot_id = ?, updated_at = ? WHERE id = ?",
        )
        .bind(next_status.as_str())
        .bind(&wait_on)
        .bind(&now_s)
        .bind(id)
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        sqlx::query(
            "INSERT INTO assignment_events (assignment_id, from_status, to_status, actor, detail, created_at)
             VALUES (?, ?, ?, 'runtime', ?, ?)",
        )
        .bind(id)
        .bind(current.status.as_str())
        .bind(next_status.as_str())
        .bind(&detail)
        .bind(&now_s)
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        tx.commit().await.map_err(map_sqlx)?;
        self.get(id).await
    }

    pub async fn wake_waiting_for(&self, bot_id: &str) -> Result<Vec<AssignmentRecord>> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let rows = sqlx::query(
            "SELECT * FROM assignments WHERE status = 'waiting' AND waiting_on_bot_id = ? ORDER BY created_at ASC",
        )
        .bind(bot_id)
        .fetch_all(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        let now_s = Utc::now().to_rfc3339();
        let mut woken_ids = Vec::with_capacity(rows.len());
        for row in &rows {
            let aid: String = row.get("id");
            sqlx::query(
                "UPDATE assignments SET status = 'queued', waiting_on_bot_id = NULL, updated_at = ? WHERE id = ?",
            )
            .bind(&now_s)
            .bind(&aid)
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx)?;

            sqlx::query(
                "INSERT INTO assignment_events (assignment_id, from_status, to_status, actor, detail, created_at)
                 VALUES (?, 'waiting', 'queued', 'wake_lane', ?, ?)",
            )
            .bind(&aid)
            .bind(format!("woken after '{bot_id}' finished"))
            .bind(&now_s)
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx)?;
            woken_ids.push(aid);
        }

        tx.commit().await.map_err(map_sqlx)?;
        let mut out = Vec::with_capacity(woken_ids.len());
        for aid in woken_ids {
            out.push(self.get(&aid).await?);
        }
        Ok(out)
    }

    pub async fn transition(
        &self,
        id: &str,
        next_status: AssignmentStatus,
        actor: &str,
        detail: &str,
        result_summary: Option<String>,
        artifacts: Option<Vec<AssignmentArtifact>>,
    ) -> Result<AssignmentRecord> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let row = sqlx::query("SELECT * FROM assignments WHERE id = ?")
            .bind(id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(map_sqlx)?
            .ok_or_else(|| KernelError::NotFound(format!("assignment '{id}'")))?;
        let current = row_to_assignment(&row)?;

        if current.status.is_terminal() {
            return Err(KernelError::PolicyViolation(
                "terminal assignment is immutable".into(),
            ));
        }

        let now_s = Utc::now().to_rfc3339();
        let next_artifacts_json = match artifacts {
            Some(list) => serde_json::to_string(&list)
                .map_err(|e| KernelError::StoreError(format!("encode artifacts: {e}")))?,
            None => serde_json::to_string(&current.artifacts)
                .map_err(|e| KernelError::StoreError(format!("encode artifacts: {e}")))?,
        };
        let next_summary = result_summary.or(current.result_summary);
        let clear_wait = if next_status != AssignmentStatus::Waiting {
            None
        } else {
            current.waiting_on_bot_id
        };

        sqlx::query(
            "UPDATE assignments
             SET status = ?, waiting_on_bot_id = ?, result_summary = ?, artifacts_json = ?, updated_at = ?
             WHERE id = ?",
        )
        .bind(next_status.as_str())
        .bind(&clear_wait)
        .bind(&next_summary)
        .bind(&next_artifacts_json)
        .bind(&now_s)
        .bind(id)
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        sqlx::query(
            "INSERT INTO assignment_events (assignment_id, from_status, to_status, actor, detail, created_at)
             VALUES (?, ?, ?, ?, ?, ?)",
        )
        .bind(id)
        .bind(current.status.as_str())
        .bind(next_status.as_str())
        .bind(actor)
        .bind(detail)
        .bind(&now_s)
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        tx.commit().await.map_err(map_sqlx)?;
        self.get(id).await
    }

    /// Protect against silent unattended runs after crashes/restarts: mark in-flight rows Paused.
    pub async fn pause_unfinished_on_boot(&self) -> Result<usize> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let rows = sqlx::query(
            "SELECT id, status FROM assignments WHERE status IN ('running', 'waiting')",
        )
        .fetch_all(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        let now_s = Utc::now().to_rfc3339();
        for row in &rows {
            let id: String = row.get("id");
            let from_status: String = row.get("status");
            sqlx::query(
                "UPDATE assignments SET status = 'paused', waiting_on_bot_id = NULL, updated_at = ? WHERE id = ?",
            )
            .bind(&now_s)
            .bind(&id)
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx)?;
            sqlx::query(
                "INSERT INTO assignment_events (assignment_id, from_status, to_status, actor, detail, created_at)
                 VALUES (?, ?, 'paused', 'boot_guard', 'Engine restarted — resume to continue', ?)",
            )
            .bind(&id)
            .bind(&from_status)
            .bind(&now_s)
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx)?;
        }
        tx.commit().await.map_err(map_sqlx)?;
        Ok(rows.len())
    }

    pub async fn list_assignments(
        &self,
        status_filter: Option<AssignmentStatus>,
        assignee_filter: Option<&str>,
    ) -> Result<Vec<AssignmentRecord>> {
        let rows = match (status_filter, assignee_filter) {
            (Some(st), Some(bot)) => sqlx::query(
                "SELECT * FROM assignments WHERE status = ? AND assignee_bot_id = ? ORDER BY created_at DESC",
            )
            .bind(st.as_str())
            .bind(bot)
            .fetch_all(self.pool)
            .await
            .map_err(map_sqlx)?,
            (Some(st), None) => sqlx::query(
                "SELECT * FROM assignments WHERE status = ? ORDER BY created_at DESC",
            )
            .bind(st.as_str())
            .fetch_all(self.pool)
            .await
            .map_err(map_sqlx)?,
            (None, Some(bot)) => sqlx::query(
                "SELECT * FROM assignments WHERE assignee_bot_id = ? ORDER BY created_at DESC",
            )
            .bind(bot)
            .fetch_all(self.pool)
            .await
            .map_err(map_sqlx)?,
            (None, None) => sqlx::query("SELECT * FROM assignments ORDER BY created_at DESC")
                .fetch_all(self.pool)
                .await
                .map_err(map_sqlx)?,
        };
        rows.iter().map(row_to_assignment).collect()
    }

    pub async fn list_events(&self, assignment_id: &str) -> Result<Vec<AssignmentEvent>> {
        let rows = sqlx::query(
            "SELECT id, assignment_id, from_status, to_status, actor, detail, created_at
             FROM assignment_events WHERE assignment_id = ? ORDER BY id ASC",
        )
        .bind(assignment_id)
        .fetch_all(self.pool)
        .await
        .map_err(map_sqlx)?;

        let mut events = Vec::with_capacity(rows.len());
        for row in rows {
            let created_s: String = row.get("created_at");
            events.push(AssignmentEvent {
                id: row.get("id"),
                assignment_id: row.get("assignment_id"),
                from_status: row.get("from_status"),
                to_status: row.get("to_status"),
                actor: row.get("actor"),
                detail: row.get("detail"),
                created_at: parse_dt(&created_s)?,
            });
        }
        Ok(events)
    }
}
