use crate::action_intent_wal::{
    is_in_flight_crash_state, validate_begin_dispatching, validate_mark_failed,
    validate_mark_verified, IntentRecord,
};
use crate::egress_client::{
    sha256_hex, validate_egress_target_and_payload, EgressError, EgressReceipt,
};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;
use std::fs::{self, OpenOptions};
#[cfg(unix)]
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::Path;
use studio_seams::{
    ActionId, ActionIntent, ActionState, IntentTransitionError, KernelEventRecord, LeaseEpoch,
    TaskId,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutboxLane {
    Control,
    SideEffect,
    Audit,
    Telemetry,
}

impl OutboxLane {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Control => "control",
            Self::SideEffect => "side_effect",
            Self::Audit => "audit",
            Self::Telemetry => "telemetry",
        }
    }

    pub fn priority(self) -> i64 {
        match self {
            Self::Control => 0,
            Self::SideEffect => 1,
            Self::Audit => 2,
            Self::Telemetry => 3,
        }
    }

    fn from_str(raw: &str) -> Self {
        match raw {
            "control" => Self::Control,
            "audit" => Self::Audit,
            "telemetry" => Self::Telemetry,
            _ => Self::SideEffect,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutboxEntry {
    pub outbox_id: u64,
    pub action_id: String,
    pub lane: OutboxLane,
    pub topic: String,
    pub payload_json: String,
    pub status: String,
    pub created_at_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredIntent {
    pub intent: ActionIntent,
    pub state: ActionState,
    pub note: Option<String>,
}

impl From<StoredIntent> for IntentRecord {
    fn from(value: StoredIntent) -> Self {
        Self {
            intent: value.intent,
            state: value.state,
            note: value.note,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BudgetSnapshot {
    pub root_task_id: String,
    pub limit_units: u64,
    pub spent_units: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PersistedStudioEvent {
    pub seq: u64,
    pub lane: OutboxLane,
    pub event_type: String,
    pub payload_json: String,
    pub ts_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredWorkspace {
    pub workspace_id: String,
    pub root_path: String,
    pub display_name: String,
    pub created_at_ms: u64,
    pub updated_at_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredThread {
    pub thread_id: String,
    pub workspace_id: String,
    pub channel_kind: String,
    pub title: String,
    pub active_bot_id: String,
    pub has_explicit_owner: bool,
    pub write_granted_json: String,
    pub group_mode: String,
    pub permission_mode: String,
    pub bot_hops_total: u32,
    pub pair_hops_json: String,
    pub pinned: bool,
    pub archived: bool,
    pub upstream_session_json: String,
    pub forked_from_thread_id: Option<String>,
    pub forked_from_message_id: Option<String>,
    pub created_at_ms: u64,
    pub updated_at_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredMessage {
    pub seq: u64,
    pub message_id: String,
    pub workspace_id: String,
    pub thread_id: String,
    pub role: String,
    pub bot_id: String,
    pub bot_name: String,
    pub content: String,
    pub channel: String,
    pub attachments_json: String,
    pub model_requested: String,
    pub model_confirmed: Option<String>,
    pub effort_requested: String,
    pub effort_confirmed: Option<String>,
    pub receipt_confirmation: String,
    pub route_source: String,
    pub execution_mode: String,
    pub read_only_forced: bool,
    pub reply_to_message_id: Option<String>,
    pub question_id: Option<String>,
    pub quoted_question_snapshot: Option<String>,
    pub selected_choice: Option<String>,
    pub bot_source: Option<String>,
    pub handoff_json: Option<String>,
    pub activity_steps_json: String,
    pub assist_summary_json: Option<String>,
    pub claim_token: Option<String>,
    pub latency_ms: u64,
    pub created_at_ms: u64,
    pub provider: Option<String>,
    pub account_label: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewStoredMessage {
    pub message_id: String,
    pub workspace_id: String,
    pub thread_id: String,
    pub role: String,
    pub bot_id: String,
    pub bot_name: String,
    pub content: String,
    pub channel: String,
    pub attachments_json: String,
    pub model_requested: String,
    pub model_confirmed: Option<String>,
    pub effort_requested: String,
    pub effort_confirmed: Option<String>,
    pub receipt_confirmation: String,
    pub route_source: String,
    pub execution_mode: String,
    pub read_only_forced: bool,
    pub reply_to_message_id: Option<String>,
    pub question_id: Option<String>,
    pub quoted_question_snapshot: Option<String>,
    pub selected_choice: Option<String>,
    pub bot_source: Option<String>,
    pub handoff_json: Option<String>,
    pub activity_steps_json: String,
    pub assist_summary_json: Option<String>,
    pub claim_token: Option<String>,
    pub latency_ms: u64,
    pub created_at_ms: u64,
    pub provider: Option<String>,
    pub account_label: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredQueueItem {
    pub queue_id: String,
    pub workspace_id: String,
    pub thread_id: String,
    pub claim_token: String,
    pub prompt: String,
    pub bot_id: String,
    pub channel: String,
    pub provider: String,
    pub model_id: String,
    pub assist_json: String,
    pub auto_speak: bool,
    pub status: String,
    pub dispatched_message_id: Option<String>,
    pub created_at_ms: u64,
    pub updated_at_ms: u64,
    pub attachments_json: String,
    pub target_bot_ids: Vec<String>,
    pub account_slot: Option<String>,
    pub effort: Option<String>,
    #[serde(default)]
    pub follow_bot_binding: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewQueueItem {
    pub queue_id: String,
    pub workspace_id: String,
    pub thread_id: String,
    pub claim_token: String,
    pub prompt: String,
    pub bot_id: String,
    pub channel: String,
    pub provider: String,
    pub model_id: String,
    pub assist_json: String,
    pub auto_speak: bool,
    pub created_at_ms: u64,
    pub attachments_json: String,
    pub target_bot_ids: Vec<String>,
    pub account_slot: Option<String>,
    pub effort: Option<String>,
    pub follow_bot_binding: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredApprovalTicket {
    pub approval_id: String,
    pub workspace_id: String,
    pub thread_id: String,
    pub bot_id: String,
    pub tool_name: String,
    pub summary: String,
    pub payload_json: String,
    pub payload_sha256: String,
    pub status: String,
    pub created_at_ms: u64,
    pub expires_at_ms: u64,
    pub decided_at_ms: Option<u64>,
    pub decision_reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredContextCheckpoint {
    pub checkpoint_id: String,
    pub workspace_id: String,
    pub thread_id: String,
    pub target_thread_id: Option<String>,
    pub consumed: bool,
    pub reason: String,
    pub checkpoint_json: String,
    pub created_at_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredDiffAnnotation {
    pub annotation_id: String,
    pub workspace_id: String,
    pub path: String,
    pub anchor_json: String,
    pub note: String,
    pub status: String,
    pub created_at_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredGovernedSkill {
    pub workspace_id: String,
    pub skill_id: String,
    pub title: String,
    pub applies_to_json: String,
    pub requires_tools_json: String,
    pub body: String,
    pub body_sha256: String,
    pub referenced_in_index: bool,
    pub status: String,
    pub source_path: Option<String>,
    pub approved_body_sha256: Option<String>,
    pub created_at_ms: u64,
    pub updated_at_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredGovernedMethodPack {
    pub workspace_id: String,
    pub pack_id: String,
    pub pack_json: String,
    pub body_sha256: String,
    pub is_builtin: bool,
    pub status: String,
    pub approved_body_sha256: Option<String>,
    pub created_at_ms: u64,
    pub updated_at_ms: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueueRecoveryReport {
    pub completed_from_history: Vec<String>,
    pub paused_after_crash: Vec<String>,
    pub pending_queued: usize,
}

#[derive(Debug)]
pub enum KernelStoreError {
    Sqlite(rusqlite::Error),
    Serialization(serde_json::Error),
    Transition(IntentTransitionError),
    Egress(EgressError),
    BudgetExhausted {
        root_task_id: String,
        limit_units: u64,
        spent_units: u64,
        requested_units: u64,
    },
    EstopEngaged,
    EgressChainTampered {
        seq: u64,
    },
}

impl fmt::Display for KernelStoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for KernelStoreError {}

impl From<rusqlite::Error> for KernelStoreError {
    fn from(value: rusqlite::Error) -> Self {
        Self::Sqlite(value)
    }
}

impl From<serde_json::Error> for KernelStoreError {
    fn from(value: serde_json::Error) -> Self {
        Self::Serialization(value)
    }
}

impl From<IntentTransitionError> for KernelStoreError {
    fn from(value: IntentTransitionError) -> Self {
        Self::Transition(value)
    }
}

impl From<EgressError> for KernelStoreError {
    fn from(value: EgressError) -> Self {
        Self::Egress(value)
    }
}

mod efficiency_trials;
pub use efficiency_trials::{EfficiencyTrialKey, InsertTrialOutcome, StoredEfficiencyTrial};

pub struct KernelStore {
    conn: Connection,
    allowlisted_hosts: Vec<String>,
}

impl fmt::Debug for KernelStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("KernelStore")
            .field("allowlisted_hosts", &self.allowlisted_hosts)
            .finish_non_exhaustive()
    }
}

impl Drop for KernelStore {
    fn drop(&mut self) {
        // CRASH-RECOVERY: run PRAGMA optimize on clean shutdown per M01 SQLite maintenance contract.
        let _ = self.conn.execute_batch("PRAGMA optimize;");
    }
}

impl KernelStore {
    pub fn open(
        path: &Path,
        initial_epoch: LeaseEpoch,
        allowlisted_hosts: Vec<String>,
    ) -> Result<Self, KernelStoreError> {
        ensure_private_db_file(path)?;
        let conn = Connection::open(path)?;
        // CRASH-RECOVERY: WAL + synchronous=FULL guarantees fsync durability before physical dispatch.
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "FULL")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        conn.pragma_update(None, "busy_timeout", 5000)?;

        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS kernel_meta (
                key TEXT PRIMARY KEY,
                val TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS events (
                seq INTEGER PRIMARY KEY AUTOINCREMENT,
                event_type TEXT NOT NULL,
                task_id TEXT NOT NULL,
                action_id TEXT,
                payload_json TEXT NOT NULL,
                created_at_ms INTEGER NOT NULL
            );
            CREATE TABLE IF NOT EXISTS receipts (
                receipt_id TEXT PRIMARY KEY,
                task_id TEXT NOT NULL,
                action_id TEXT NOT NULL,
                status TEXT NOT NULL,
                detail_json TEXT NOT NULL,
                created_at_ms INTEGER NOT NULL
            );
            CREATE TABLE IF NOT EXISTS action_intents (
                action_id TEXT PRIMARY KEY,
                task_id TEXT NOT NULL,
                root_task_id TEXT NOT NULL,
                intent_json TEXT NOT NULL,
                payload_sha256 TEXT NOT NULL,
                lease_epoch INTEGER NOT NULL,
                expires_at_ms INTEGER NOT NULL,
                state TEXT NOT NULL,
                note TEXT,
                updated_at_ms INTEGER NOT NULL
            );
            CREATE TABLE IF NOT EXISTS outbox (
                outbox_id INTEGER PRIMARY KEY AUTOINCREMENT,
                action_id TEXT NOT NULL,
                lane TEXT NOT NULL DEFAULT 'side_effect',
                priority INTEGER NOT NULL DEFAULT 1,
                topic TEXT NOT NULL,
                payload_json TEXT NOT NULL,
                status TEXT NOT NULL,
                created_at_ms INTEGER NOT NULL
            );
            CREATE TABLE IF NOT EXISTS task_budgets (
                root_task_id TEXT PRIMARY KEY,
                limit_units INTEGER NOT NULL,
                spent_units INTEGER NOT NULL DEFAULT 0
            );
            CREATE TABLE IF NOT EXISTS task_cost_ledger (
                cost_id INTEGER PRIMARY KEY AUTOINCREMENT,
                root_task_id TEXT NOT NULL,
                child_task_id TEXT NOT NULL,
                units INTEGER NOT NULL,
                recorded_at_ms INTEGER NOT NULL
            );
            CREATE TABLE IF NOT EXISTS egress_receipts (
                seq INTEGER PRIMARY KEY AUTOINCREMENT,
                sink TEXT NOT NULL,
                host TEXT NOT NULL,
                policy_mode TEXT NOT NULL DEFAULT 'subscription_only',
                payload_bytes INTEGER NOT NULL,
                payload_sha256 TEXT NOT NULL,
                prev_receipt_sha256 TEXT NOT NULL,
                receipt_sha256 TEXT NOT NULL,
                created_at_ms INTEGER NOT NULL
            );
            CREATE TABLE IF NOT EXISTS studio_events (
                seq INTEGER PRIMARY KEY,
                lane TEXT NOT NULL DEFAULT 'telemetry',
                event_type TEXT NOT NULL,
                payload_json TEXT NOT NULL,
                ts_ms INTEGER NOT NULL
            );
            CREATE TABLE IF NOT EXISTS workspaces (
                workspace_id TEXT PRIMARY KEY,
                root_path TEXT NOT NULL UNIQUE,
                display_name TEXT NOT NULL,
                created_at_ms INTEGER NOT NULL,
                updated_at_ms INTEGER NOT NULL
            );
            CREATE TABLE IF NOT EXISTS threads (
                thread_id TEXT PRIMARY KEY,
                workspace_id TEXT NOT NULL REFERENCES workspaces(workspace_id) ON DELETE CASCADE,
                channel_kind TEXT NOT NULL DEFAULT 'team',
                title TEXT NOT NULL,
                active_bot_id TEXT NOT NULL DEFAULT 'partner',
                has_explicit_owner INTEGER NOT NULL DEFAULT 0,
                write_granted_json TEXT NOT NULL DEFAULT '[]',
                group_mode TEXT NOT NULL DEFAULT 'mentions',
                permission_mode TEXT NOT NULL DEFAULT 'auto',
                bot_hops_total INTEGER NOT NULL DEFAULT 0,
                pair_hops_json TEXT NOT NULL DEFAULT '{}',
                pinned INTEGER NOT NULL DEFAULT 0,
                archived INTEGER NOT NULL DEFAULT 0,
                upstream_session_json TEXT NOT NULL DEFAULT '{}',
                forked_from_thread_id TEXT,
                forked_from_message_id TEXT,
                created_at_ms INTEGER NOT NULL,
                updated_at_ms INTEGER NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_threads_ws
                ON threads(workspace_id, pinned DESC, updated_at_ms DESC);
            CREATE TABLE IF NOT EXISTS messages (
                seq INTEGER PRIMARY KEY AUTOINCREMENT,
                message_id TEXT NOT NULL UNIQUE,
                workspace_id TEXT NOT NULL,
                thread_id TEXT NOT NULL REFERENCES threads(thread_id) ON DELETE CASCADE,
                role TEXT NOT NULL,
                bot_id TEXT NOT NULL,
                bot_name TEXT NOT NULL,
                content TEXT NOT NULL,
                channel TEXT NOT NULL DEFAULT 'text',
                attachments_json TEXT NOT NULL DEFAULT '[]',
                model_requested TEXT NOT NULL DEFAULT '',
                model_confirmed TEXT,
                effort_requested TEXT NOT NULL DEFAULT 'low',
                effort_confirmed TEXT,
                receipt_confirmation TEXT NOT NULL DEFAULT 'unconfirmed',
                route_source TEXT NOT NULL DEFAULT 'default',
                execution_mode TEXT NOT NULL DEFAULT 'plan',
                read_only_forced INTEGER NOT NULL DEFAULT 0,
                reply_to_message_id TEXT,
                question_id TEXT,
                quoted_question_snapshot TEXT,
                selected_choice TEXT,
                bot_source TEXT,
                handoff_json TEXT,
                activity_steps_json TEXT NOT NULL DEFAULT '[]',
                assist_summary_json TEXT,
                claim_token TEXT,
                latency_ms INTEGER NOT NULL DEFAULT 0,
                created_at_ms INTEGER NOT NULL,
                provider TEXT,
                account_label TEXT
            );
            CREATE INDEX IF NOT EXISTS idx_messages_scope_seq
                ON messages(workspace_id, thread_id, seq ASC);
            CREATE INDEX IF NOT EXISTS idx_messages_claim_token
                ON messages(claim_token);
            CREATE TABLE IF NOT EXISTS thread_queues (
                queue_id TEXT PRIMARY KEY,
                workspace_id TEXT NOT NULL,
                thread_id TEXT NOT NULL REFERENCES threads(thread_id) ON DELETE CASCADE,
                claim_token TEXT NOT NULL UNIQUE,
                prompt TEXT NOT NULL,
                bot_id TEXT NOT NULL DEFAULT 'partner',
                channel TEXT NOT NULL DEFAULT 'text',
                provider TEXT NOT NULL DEFAULT 'auto',
                model_id TEXT NOT NULL DEFAULT '',
                assist_json TEXT NOT NULL DEFAULT '{}',
                auto_speak INTEGER NOT NULL DEFAULT 0,
                status TEXT NOT NULL DEFAULT 'queued',
                dispatched_message_id TEXT,
                created_at_ms INTEGER NOT NULL,
                updated_at_ms INTEGER NOT NULL,
                attachments_json TEXT NOT NULL DEFAULT '[]',
                target_bot_ids_json TEXT NOT NULL DEFAULT '[]',
                account_slot TEXT,
                effort TEXT,
                follow_bot_binding INTEGER NOT NULL DEFAULT 0
            );
            CREATE INDEX IF NOT EXISTS idx_thread_queues_scope
                ON thread_queues(workspace_id, thread_id, created_at_ms ASC);
            CREATE TABLE IF NOT EXISTS partner_workspace_state (
                workspace_id TEXT PRIMARY KEY REFERENCES workspaces(workspace_id) ON DELETE CASCADE,
                state_json TEXT NOT NULL,
                updated_at_ms INTEGER NOT NULL
            );
            CREATE TABLE IF NOT EXISTS approval_tickets (
                approval_id TEXT PRIMARY KEY,
                workspace_id TEXT NOT NULL REFERENCES workspaces(workspace_id) ON DELETE CASCADE,
                thread_id TEXT NOT NULL REFERENCES threads(thread_id) ON DELETE CASCADE,
                bot_id TEXT NOT NULL,
                tool_name TEXT NOT NULL,
                summary TEXT NOT NULL,
                payload_json TEXT NOT NULL,
                payload_sha256 TEXT NOT NULL,
                status TEXT NOT NULL DEFAULT 'pending',
                created_at_ms INTEGER NOT NULL,
                expires_at_ms INTEGER NOT NULL,
                decided_at_ms INTEGER,
                decision_reason TEXT
            );
            CREATE INDEX IF NOT EXISTS idx_approval_tickets_scope
                ON approval_tickets(workspace_id, thread_id, created_at_ms DESC);
            CREATE TABLE IF NOT EXISTS thread_loop_state (
                thread_id TEXT PRIMARY KEY REFERENCES threads(thread_id) ON DELETE CASCADE,
                workspace_id TEXT NOT NULL,
                state_json TEXT NOT NULL,
                updated_at_ms INTEGER NOT NULL
            );
            CREATE TABLE IF NOT EXISTS context_checkpoints (
                checkpoint_id TEXT PRIMARY KEY,
                workspace_id TEXT NOT NULL,
                thread_id TEXT NOT NULL,
                target_thread_id TEXT REFERENCES threads(thread_id) ON DELETE CASCADE,
                consumed INTEGER NOT NULL DEFAULT 0,
                reason TEXT NOT NULL,
                checkpoint_json TEXT NOT NULL,
                created_at_ms INTEGER NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_context_checkpoints_scope
                ON context_checkpoints(workspace_id, thread_id, created_at_ms DESC);
            CREATE TABLE IF NOT EXISTS diff_annotations (
                annotation_id TEXT PRIMARY KEY,
                workspace_id TEXT NOT NULL REFERENCES workspaces(workspace_id) ON DELETE CASCADE,
                path TEXT NOT NULL,
                anchor_json TEXT NOT NULL,
                note TEXT NOT NULL,
                status TEXT NOT NULL DEFAULT 'open',
                created_at_ms INTEGER NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_diff_annotations_workspace
                ON diff_annotations(workspace_id, path, created_at_ms);
            CREATE TABLE IF NOT EXISTS governed_skills (
                workspace_id TEXT NOT NULL REFERENCES workspaces(workspace_id) ON DELETE CASCADE,
                skill_id TEXT NOT NULL,
                title TEXT NOT NULL,
                applies_to_json TEXT NOT NULL DEFAULT '[]',
                requires_tools_json TEXT NOT NULL DEFAULT '[]',
                body TEXT NOT NULL,
                body_sha256 TEXT NOT NULL,
                referenced_in_index INTEGER NOT NULL DEFAULT 0,
                status TEXT NOT NULL DEFAULT 'staged',
                source_path TEXT,
                approved_body_sha256 TEXT,
                created_at_ms INTEGER NOT NULL,
                updated_at_ms INTEGER NOT NULL,
                PRIMARY KEY (workspace_id, skill_id)
            );
            CREATE TABLE IF NOT EXISTS governed_method_packs (
                workspace_id TEXT NOT NULL REFERENCES workspaces(workspace_id) ON DELETE CASCADE,
                pack_id TEXT NOT NULL,
                pack_json TEXT NOT NULL,
                body_sha256 TEXT NOT NULL,
                is_builtin INTEGER NOT NULL DEFAULT 0,
                status TEXT NOT NULL DEFAULT 'staged',
                approved_body_sha256 TEXT,
                created_at_ms INTEGER NOT NULL,
                updated_at_ms INTEGER NOT NULL,
                PRIMARY KEY (workspace_id, pack_id)
            );
            CREATE TABLE IF NOT EXISTS efficiency_trials (
                workspace_id TEXT NOT NULL,
                task_id TEXT NOT NULL,
                condition_key TEXT NOT NULL,
                round INTEGER NOT NULL,
                is_simulated INTEGER NOT NULL,
                payload_json TEXT NOT NULL,
                payload_sha256 TEXT NOT NULL,
                original_sha256 TEXT NOT NULL,
                outcome TEXT NOT NULL,
                source TEXT NOT NULL,
                created_at_ms INTEGER NOT NULL,
                confirmed_at_ms INTEGER,
                PRIMARY KEY (workspace_id, task_id, condition_key, round, is_simulated)
            );
            CREATE TRIGGER IF NOT EXISTS efficiency_trials_confirm_once BEFORE UPDATE ON efficiency_trials
            WHEN OLD.outcome <> 'unverified' OR OLD.confirmed_at_ms IS NOT NULL
            BEGIN SELECT RAISE(ABORT, 'efficiency_trial_already_confirmed'); END;
            CREATE TRIGGER IF NOT EXISTS efficiency_trials_original_fixed BEFORE UPDATE OF original_sha256 ON efficiency_trials
            WHEN NEW.original_sha256 <> OLD.original_sha256
            BEGIN SELECT RAISE(ABORT, 'efficiency_trial_original_fixed'); END;
            CREATE TRIGGER IF NOT EXISTS efficiency_trials_no_delete BEFORE DELETE ON efficiency_trials
            BEGIN SELECT RAISE(ABORT, 'efficiency_trials_append_only'); END;",
        )?;
        migrate_outbox_lanes(&conn)?;
        migrate_egress_receipts_policy(&conn)?;
        migrate_routing_columns(&conn)?;
        migrate_permission_mode_column(&conn)?;

        conn.execute(
            "INSERT OR IGNORE INTO kernel_meta (key, val) VALUES ('lease_epoch', ?1)",
            params![initial_epoch.0.to_string()],
        )?;
        conn.execute_batch("PRAGMA optimize;")?;

        Ok(Self {
            conn,
            allowlisted_hosts,
        })
    }

    pub fn journal_mode(&self) -> Result<String, KernelStoreError> {
        let mode: String = self
            .conn
            .query_row("PRAGMA journal_mode;", [], |row| row.get(0))?;
        Ok(mode)
    }

    pub fn current_epoch(&self) -> Result<LeaseEpoch, KernelStoreError> {
        let raw: String = self.conn.query_row(
            "SELECT val FROM kernel_meta WHERE key = 'lease_epoch'",
            [],
            |row| row.get(0),
        )?;
        let n = raw.parse::<u64>().unwrap_or(1);
        Ok(LeaseEpoch(n))
    }

    pub fn advance_epoch(&mut self) -> Result<LeaseEpoch, KernelStoreError> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let raw: String = tx.query_row(
            "SELECT val FROM kernel_meta WHERE key = 'lease_epoch'",
            [],
            |row| row.get(0),
        )?;
        let next = raw.parse::<u64>().unwrap_or(1).saturating_add(1);
        tx.execute(
            "UPDATE kernel_meta SET val = ?1 WHERE key = 'lease_epoch'",
            params![next.to_string()],
        )?;
        tx.commit()?;
        Ok(LeaseEpoch(next))
    }

    pub fn set_root_budget(
        &mut self,
        root_task_id: &TaskId,
        limit_units: u64,
    ) -> Result<(), KernelStoreError> {
        self.conn.execute(
            "INSERT INTO task_budgets (root_task_id, limit_units, spent_units)
             VALUES (?1, ?2, 0)
             ON CONFLICT(root_task_id) DO UPDATE SET limit_units = excluded.limit_units",
            params![root_task_id.as_str(), limit_units as i64],
        )?;
        Ok(())
    }

    pub fn record_child_cost(
        &mut self,
        root_task_id: &TaskId,
        child_task_id: &TaskId,
        units: u64,
        now_ms: u64,
    ) -> Result<BudgetSnapshot, KernelStoreError> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute(
            "INSERT INTO task_cost_ledger (root_task_id, child_task_id, units, recorded_at_ms)
             VALUES (?1, ?2, ?3, ?4)",
            params![
                root_task_id.as_str(),
                child_task_id.as_str(),
                units as i64,
                now_ms as i64
            ],
        )?;
        tx.execute(
            "UPDATE task_budgets SET spent_units = spent_units + ?1 WHERE root_task_id = ?2",
            params![units as i64, root_task_id.as_str()],
        )?;
        let snap = tx.query_row(
            "SELECT limit_units, spent_units FROM task_budgets WHERE root_task_id = ?1",
            params![root_task_id.as_str()],
            |row| {
                Ok(BudgetSnapshot {
                    root_task_id: root_task_id.as_str().to_string(),
                    limit_units: row.get::<_, i64>(0)? as u64,
                    spent_units: row.get::<_, i64>(1)? as u64,
                })
            },
        )?;
        tx.commit()?;
        Ok(snap)
    }

    pub fn child_cost_total(&self, root_task_id: &TaskId) -> Result<u64, KernelStoreError> {
        let sum: i64 = self.conn.query_row(
            "SELECT COALESCE(SUM(units), 0) FROM task_cost_ledger WHERE root_task_id = ?1",
            params![root_task_id.as_str()],
            |row| row.get(0),
        )?;
        Ok(sum as u64)
    }

    pub fn get_budget(
        &self,
        root_task_id: &TaskId,
    ) -> Result<Option<BudgetSnapshot>, KernelStoreError> {
        let row: Option<(i64, i64)> = self
            .conn
            .query_row(
                "SELECT limit_units, spent_units FROM task_budgets WHERE root_task_id = ?1",
                params![root_task_id.as_str()],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        Ok(row.map(|(limit, spent)| BudgetSnapshot {
            root_task_id: root_task_id.as_str().to_string(),
            limit_units: limit as u64,
            spent_units: spent as u64,
        }))
    }

    pub fn list_budgets(&self) -> Result<Vec<BudgetSnapshot>, KernelStoreError> {
        let mut stmt = self.conn.prepare(
            "SELECT root_task_id, limit_units, spent_units FROM task_budgets ORDER BY root_task_id ASC",
        )?;
        let rows = stmt
            .query_map([], |r| {
                Ok(BudgetSnapshot {
                    root_task_id: r.get(0)?,
                    limit_units: r.get::<_, i64>(1)? as u64,
                    spent_units: r.get::<_, i64>(2)? as u64,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn enqueue_outbox(
        &mut self,
        action_id: &str,
        lane: OutboxLane,
        topic: &str,
        payload_json: &str,
        now_ms: u64,
    ) -> Result<OutboxEntry, KernelStoreError> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute(
            "INSERT INTO outbox (action_id, lane, priority, topic, payload_json, status, created_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, 'pending', ?6)",
            params![
                action_id,
                lane.as_str(),
                lane.priority(),
                topic,
                payload_json,
                now_ms as i64
            ],
        )?;
        let outbox_id = tx.last_insert_rowid() as u64;
        tx.commit()?;
        Ok(OutboxEntry {
            outbox_id,
            action_id: action_id.to_string(),
            lane,
            topic: topic.to_string(),
            payload_json: payload_json.to_string(),
            status: "pending".to_string(),
            created_at_ms: now_ms,
        })
    }

    pub fn list_pending_outbox(&self, limit: u32) -> Result<Vec<OutboxEntry>, KernelStoreError> {
        let capped = limit.clamp(1, 500) as i64;
        let mut stmt = self.conn.prepare(
            "SELECT outbox_id, action_id, lane, topic, payload_json, status, created_at_ms
             FROM outbox WHERE status = 'pending'
             ORDER BY priority ASC, outbox_id ASC LIMIT ?1",
        )?;
        let rows = stmt
            .query_map(params![capped], |r| {
                let lane_raw: String = r.get(2)?;
                Ok(OutboxEntry {
                    outbox_id: r.get::<_, i64>(0)? as u64,
                    action_id: r.get(1)?,
                    lane: OutboxLane::from_str(&lane_raw),
                    topic: r.get(3)?,
                    payload_json: r.get(4)?,
                    status: r.get(5)?,
                    created_at_ms: r.get::<_, i64>(6)? as u64,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn ack_outbox(&mut self, outbox_id: u64) -> Result<bool, KernelStoreError> {
        let changed = self.conn.execute(
            "UPDATE outbox SET status = 'delivered' WHERE outbox_id = ?1 AND status = 'pending'",
            params![outbox_id as i64],
        )?;
        Ok(changed > 0)
    }

    pub fn propose_intent(
        &mut self,
        intent: ActionIntent,
        root_task_id: &TaskId,
        now_ms: u64,
    ) -> Result<KernelEventRecord, KernelStoreError> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let existing: Option<(String, String)> = tx
            .query_row(
                "SELECT payload_sha256, state FROM action_intents WHERE action_id = ?1",
                params![intent.action_id.as_str()],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        if let Some((old_sha, old_state_str)) = existing {
            if old_sha != intent.payload_sha256 {
                return Err(IntentTransitionError::ConflictingPayloadDigest.into());
            }
            let st = parse_state(&old_state_str);
            return Err(IntentTransitionError::AutoReplayForbidden(st).into());
        }

        let intent_json = serde_json::to_string(&intent)?;
        tx.execute(
            "INSERT INTO action_intents
             (action_id, task_id, root_task_id, intent_json, payload_sha256, lease_epoch, expires_at_ms, state, note, updated_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, NULL, ?9)",
            params![
                intent.action_id.as_str(),
                intent.task_id.as_str(),
                root_task_id.as_str(),
                intent_json,
                intent.payload_sha256,
                intent.lease_epoch.0 as i64,
                intent.expires_at_ms as i64,
                state_name(ActionState::Proposed),
                now_ms as i64,
            ],
        )?;
        tx.execute(
            "INSERT INTO receipts (receipt_id, task_id, action_id, status, detail_json, created_at_ms)
             VALUES (?1, ?2, ?3, 'Proposed', ?4, ?5)",
            params![
                format!("rcpt:{}:proposed", intent.action_id.as_str()),
                intent.task_id.as_str(),
                intent.action_id.as_str(),
                intent_json,
                now_ms as i64,
            ],
        )?;
        tx.execute(
            "INSERT INTO outbox (action_id, lane, priority, topic, payload_json, status, created_at_ms)
             VALUES (?1, ?2, ?3, 'intent.proposed', ?4, 'pending', ?5)",
            params![
                intent.action_id.as_str(),
                OutboxLane::SideEffect.as_str(),
                OutboxLane::SideEffect.priority(),
                intent_json,
                now_ms as i64
            ],
        )?;
        let ev = insert_event_in_tx(
            &tx,
            "intent.proposed",
            intent.task_id.as_str(),
            Some(intent.action_id.as_str()),
            &intent_json,
            now_ms,
        )?;
        tx.commit()?;
        Ok(ev)
    }

    pub fn authorize_intent(
        &mut self,
        id: &ActionId,
        now_ms: u64,
    ) -> Result<KernelEventRecord, KernelStoreError> {
        self.transition_simple(
            id,
            ActionState::Proposed,
            ActionState::Authorized,
            "intent.authorized",
            None,
            now_ms,
        )
    }

    pub fn prepare_intent(
        &mut self,
        id: &ActionId,
        now_ms: u64,
    ) -> Result<KernelEventRecord, KernelStoreError> {
        self.transition_simple(
            id,
            ActionState::Authorized,
            ActionState::Prepared,
            "intent.prepared",
            None,
            now_ms,
        )
    }

    pub fn begin_dispatching(
        &mut self,
        id: &ActionId,
        now_ms: u64,
        estimated_cost_units: u64,
        estop_engaged: bool,
    ) -> Result<KernelEventRecord, KernelStoreError> {
        if estop_engaged {
            return Err(KernelStoreError::EstopEngaged);
        }
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let row: Option<(String, String, i64, i64, String)> = tx
            .query_row(
                "SELECT task_id, root_task_id, lease_epoch, expires_at_ms, state
                 FROM action_intents WHERE action_id = ?1",
                params![id.as_str()],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .optional()?;
        let Some((task_id, root_task_id, intent_epoch_i, expires_at_i, state_str)) = row else {
            return Err(IntentTransitionError::UnknownActionId.into());
        };
        let state = parse_state(&state_str);
        let current_epoch_raw: String = tx.query_row(
            "SELECT val FROM kernel_meta WHERE key = 'lease_epoch'",
            [],
            |r| r.get(0),
        )?;
        let current_epoch = LeaseEpoch(current_epoch_raw.parse::<u64>().unwrap_or(1));
        let intent_epoch = LeaseEpoch(intent_epoch_i as u64);
        let expires_at_ms = expires_at_i as u64;

        if let Err(err) = validate_begin_dispatching(
            state,
            intent_epoch,
            current_epoch,
            expires_at_ms,
            now_ms,
            false,
        ) {
            match err {
                IntentTransitionError::StaleLeaseEpoch { .. } => {
                    tx.execute(
                        "UPDATE action_intents SET state = 'Failed', note = 'stale_lease_epoch', updated_at_ms = ?1 WHERE action_id = ?2",
                        params![now_ms as i64, id.as_str()],
                    )?;
                    tx.commit()?;
                }
                IntentTransitionError::IntentExpired { .. } => {
                    tx.execute(
                        "UPDATE action_intents SET state = 'Failed', note = 'intent_expired', updated_at_ms = ?1 WHERE action_id = ?2",
                        params![now_ms as i64, id.as_str()],
                    )?;
                    tx.commit()?;
                }
                _ => {}
            }
            return Err(err.into());
        }

        let budget_row: Option<(i64, i64)> = tx
            .query_row(
                "SELECT limit_units, spent_units FROM task_budgets WHERE root_task_id = ?1",
                params![root_task_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        if let Some((limit_i, spent_i)) = budget_row {
            let limit = limit_i as u64;
            let spent = spent_i as u64;
            if spent.saturating_add(estimated_cost_units) > limit {
                tx.execute(
                    "UPDATE action_intents SET state = 'Failed', note = 'root_budget_exhausted', updated_at_ms = ?1 WHERE action_id = ?2",
                    params![now_ms as i64, id.as_str()],
                )?;
                tx.commit()?;
                return Err(KernelStoreError::BudgetExhausted {
                    root_task_id,
                    limit_units: limit,
                    spent_units: spent,
                    requested_units: estimated_cost_units,
                });
            }
        }

        // CRASH-RECOVERY: commit Dispatching to WAL before physical side effect occurs.
        tx.execute(
            "UPDATE action_intents SET state = 'Dispatching', updated_at_ms = ?1 WHERE action_id = ?2",
            params![now_ms as i64, id.as_str()],
        )?;
        tx.execute(
            "INSERT INTO outbox (action_id, lane, priority, topic, payload_json, status, created_at_ms)
             VALUES (?1, ?2, ?3, 'intent.dispatching', ?4, 'pending', ?5)",
            params![
                id.as_str(),
                OutboxLane::SideEffect.as_str(),
                OutboxLane::SideEffect.priority(),
                "{}",
                now_ms as i64
            ],
        )?;
        let ev = insert_event_in_tx(
            &tx,
            "intent.dispatching",
            &task_id,
            Some(id.as_str()),
            "{}",
            now_ms,
        )?;
        tx.commit()?;
        Ok(ev)
    }

    pub fn mark_dispatched(
        &mut self,
        id: &ActionId,
        now_ms: u64,
    ) -> Result<KernelEventRecord, KernelStoreError> {
        self.transition_simple(
            id,
            ActionState::Dispatching,
            ActionState::Dispatched,
            "intent.dispatched",
            None,
            now_ms,
        )
    }

    pub fn mark_verified(
        &mut self,
        id: &ActionId,
        now_ms: u64,
    ) -> Result<KernelEventRecord, KernelStoreError> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let row: Option<(String, String)> = tx
            .query_row(
                "SELECT task_id, state FROM action_intents WHERE action_id = ?1",
                params![id.as_str()],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let Some((task_id, state_str)) = row else {
            return Err(IntentTransitionError::UnknownActionId.into());
        };
        let state = parse_state(&state_str);
        validate_mark_verified(state)?;
        tx.execute(
            "UPDATE action_intents SET state = 'Verified', updated_at_ms = ?1 WHERE action_id = ?2",
            params![now_ms as i64, id.as_str()],
        )?;
        tx.execute(
            "INSERT OR REPLACE INTO receipts (receipt_id, task_id, action_id, status, detail_json, created_at_ms)
             VALUES (?1, ?2, ?3, 'Verified', '{}', ?4)",
            params![
                format!("rcpt:{}:verified", id.as_str()),
                &task_id,
                id.as_str(),
                now_ms as i64
            ],
        )?;
        let ev = insert_event_in_tx(
            &tx,
            "intent.verified",
            &task_id,
            Some(id.as_str()),
            "{}",
            now_ms,
        )?;
        tx.commit()?;
        Ok(ev)
    }

    pub fn mark_failed(
        &mut self,
        id: &ActionId,
        reason: &str,
        now_ms: u64,
    ) -> Result<KernelEventRecord, KernelStoreError> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let row: Option<(String, String)> = tx
            .query_row(
                "SELECT task_id, state FROM action_intents WHERE action_id = ?1",
                params![id.as_str()],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let Some((task_id, state_str)) = row else {
            return Err(IntentTransitionError::UnknownActionId.into());
        };
        let state = parse_state(&state_str);
        validate_mark_failed(state)?;
        tx.execute(
            "UPDATE action_intents SET state = 'Failed', note = ?1, updated_at_ms = ?2 WHERE action_id = ?3",
            params![reason, now_ms as i64, id.as_str()],
        )?;
        let detail = serde_json::json!({ "reason": reason }).to_string();
        tx.execute(
            "INSERT OR REPLACE INTO receipts (receipt_id, task_id, action_id, status, detail_json, created_at_ms)
             VALUES (?1, ?2, ?3, 'Failed', ?4, ?5)",
            params![
                format!("rcpt:{}:failed", id.as_str()),
                &task_id,
                id.as_str(),
                detail,
                now_ms as i64
            ],
        )?;
        let ev = insert_event_in_tx(
            &tx,
            "intent.failed",
            &task_id,
            Some(id.as_str()),
            &detail,
            now_ms,
        )?;
        tx.commit()?;
        Ok(ev)
    }

    pub fn mark_unresolved_for_human(
        &mut self,
        id: &ActionId,
        reason: &str,
        now_ms: u64,
    ) -> Result<KernelEventRecord, KernelStoreError> {
        let ev = self.transition_simple(
            id,
            ActionState::Unknown,
            ActionState::Unresolved,
            "intent.unresolved",
            Some(reason),
            now_ms,
        )?;
        let _ = self.enqueue_outbox(
            id.as_str(),
            OutboxLane::Audit,
            "intent.unresolved",
            &serde_json::json!({ "reason": reason }).to_string(),
            now_ms,
        );
        Ok(ev)
    }

    pub fn recover_after_crash(&mut self, now_ms: u64) -> Result<Vec<ActionId>, KernelStoreError> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut stmt = tx.prepare(
            "SELECT action_id, task_id, state FROM action_intents ORDER BY action_id ASC",
        )?;
        let rows: Vec<(String, String, String)> = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<Result<Vec<_>, _>>()?;
        drop(stmt);

        let mut recovered = Vec::new();
        for (aid, tid, state_str) in rows {
            if !is_in_flight_crash_state(parse_state(&state_str)) {
                continue;
            }
            tx.execute(
                "UPDATE action_intents
                 SET state = 'Unknown', note = 'crash_recovered_zero_auto_replay', updated_at_ms = ?1
                 WHERE action_id = ?2",
                params![now_ms as i64, aid],
            )?;
            tx.execute(
                "INSERT INTO outbox (action_id, lane, priority, topic, payload_json, status, created_at_ms)
                 VALUES (?1, ?2, ?3, 'intent.recovered_unknown', '{\"auto_replay\":false}', 'pending', ?4)",
                params![
                    aid,
                    OutboxLane::Control.as_str(),
                    OutboxLane::Control.priority(),
                    now_ms as i64
                ],
            )?;
            insert_event_in_tx(
                &tx,
                "intent.recovered_unknown",
                &tid,
                Some(&aid),
                "{\"auto_replay\":false}",
                now_ms,
            )?;
            if let Ok(parsed) = ActionId::try_new(aid) {
                recovered.push(parsed);
            }
        }
        tx.commit()?;
        Ok(recovered)
    }

    pub fn list_all_intents(&self) -> Result<Vec<StoredIntent>, KernelStoreError> {
        let mut stmt = self.conn.prepare(
            "SELECT intent_json, state, note FROM action_intents ORDER BY updated_at_ms DESC, action_id ASC",
        )?;
        let rows = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, Option<String>>(2)?,
                ))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        let mut out = Vec::with_capacity(rows.len());
        for (intent_json, state_str, note) in rows {
            let intent: ActionIntent = serde_json::from_str(&intent_json)?;
            out.push(StoredIntent {
                intent,
                state: parse_state(&state_str),
                note,
            });
        }
        Ok(out)
    }

    pub fn list_unresolved_or_unknown(&self) -> Result<Vec<StoredIntent>, KernelStoreError> {
        let mut stmt = self.conn.prepare(
            "SELECT intent_json, state, note FROM action_intents
             WHERE state IN ('Unknown', 'Unresolved')
             ORDER BY updated_at_ms DESC, action_id ASC",
        )?;
        let rows = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, Option<String>>(2)?,
                ))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        let mut out = Vec::with_capacity(rows.len());
        for (intent_json, state_str, note) in rows {
            let intent: ActionIntent = serde_json::from_str(&intent_json)?;
            out.push(StoredIntent {
                intent,
                state: parse_state(&state_str),
                note,
            });
        }
        Ok(out)
    }

    pub fn get_intent(&self, id: &ActionId) -> Result<Option<StoredIntent>, KernelStoreError> {
        let row: Option<(String, String, Option<String>)> = self
            .conn
            .query_row(
                "SELECT intent_json, state, note FROM action_intents WHERE action_id = ?1",
                params![id.as_str()],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        let Some((intent_json, state_str, note)) = row else {
            return Ok(None);
        };
        let intent: ActionIntent = serde_json::from_str(&intent_json)?;
        Ok(Some(StoredIntent {
            intent,
            state: parse_state(&state_str),
            note,
        }))
    }

    pub fn events_since(
        &self,
        last_seq: u64,
        limit: u32,
    ) -> Result<Vec<KernelEventRecord>, KernelStoreError> {
        let capped = limit.clamp(1, 500) as i64;
        let mut stmt = self.conn.prepare(
            "SELECT seq, event_type, task_id, action_id, payload_json, created_at_ms
             FROM events WHERE seq > ?1 ORDER BY seq ASC LIMIT ?2",
        )?;
        let rows = stmt
            .query_map(params![last_seq as i64, capped], |r| {
                Ok(KernelEventRecord {
                    seq: r.get::<_, i64>(0)? as u64,
                    event_type: r.get(1)?,
                    task_id: r.get(2)?,
                    action_id: r.get(3)?,
                    payload_json: r.get(4)?,
                    created_at_ms: r.get::<_, i64>(5)? as u64,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn allow_host(&mut self, host: impl Into<String>) {
        let h = host.into();
        if !h.trim().is_empty() && !self.allowlisted_hosts.iter().any(|existing| existing == &h) {
            self.allowlisted_hosts.push(h);
        }
    }

    pub fn record_egress_before_send(
        &mut self,
        sink: &str,
        host: &str,
        payload: &str,
        env_vars: &BTreeMap<String, String>,
        now_ms: u64,
    ) -> Result<EgressReceipt, KernelStoreError> {
        self.record_egress_before_send_with_policy(
            sink,
            host,
            "subscription_only",
            payload,
            env_vars,
            now_ms,
        )
    }

    pub fn record_egress_before_send_with_policy(
        &mut self,
        sink: &str,
        host: &str,
        policy_mode: &str,
        payload: &str,
        env_vars: &BTreeMap<String, String>,
        now_ms: u64,
    ) -> Result<EgressReceipt, KernelStoreError> {
        validate_egress_target_and_payload(&self.allowlisted_hosts, host, payload, env_vars)?;

        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let prev_row: Option<(i64, String)> = tx
            .query_row(
                "SELECT seq, receipt_sha256 FROM egress_receipts ORDER BY seq DESC LIMIT 1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let (next_seq, prev_sha) = match prev_row {
            Some((last_seq, sha)) => ((last_seq as u64) + 1, sha),
            None => (1, String::new()),
        };
        let payload_sha256 = sha256_hex(payload.as_bytes());
        let canonical = format!(
            "{next_seq}|{sink}|{host}|{}|{payload_sha256}|{prev_sha}",
            payload.len()
        );
        let receipt_sha256 = sha256_hex(canonical.as_bytes());

        tx.execute(
            "INSERT INTO egress_receipts
             (seq, sink, host, policy_mode, payload_bytes, payload_sha256, prev_receipt_sha256, receipt_sha256, created_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                next_seq as i64,
                sink,
                host,
                policy_mode,
                payload.len() as i64,
                payload_sha256,
                prev_sha,
                receipt_sha256,
                now_ms as i64,
            ],
        )?;
        tx.commit()?;

        Ok(EgressReceipt {
            seq: next_seq,
            sink: sink.to_string(),
            host: host.to_string(),
            payload_bytes: payload.len(),
            payload_sha256,
            prev_receipt_sha256: prev_sha,
            receipt_sha256,
        })
    }

    pub fn list_egress_receipts(&self, limit: u32) -> Result<Vec<EgressReceipt>, KernelStoreError> {
        let capped = limit.clamp(1, 500) as i64;
        let mut stmt = self.conn.prepare(
            "SELECT seq, sink, host, payload_bytes, payload_sha256, prev_receipt_sha256, receipt_sha256
             FROM egress_receipts ORDER BY seq DESC LIMIT ?1",
        )?;
        let rows = stmt
            .query_map(params![capped], |r| {
                Ok(EgressReceipt {
                    seq: r.get::<_, i64>(0)? as u64,
                    sink: r.get(1)?,
                    host: r.get(2)?,
                    payload_bytes: r.get::<_, i64>(3)? as usize,
                    payload_sha256: r.get(4)?,
                    prev_receipt_sha256: r.get(5)?,
                    receipt_sha256: r.get(6)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn append_studio_event(
        &mut self,
        event: &PersistedStudioEvent,
    ) -> Result<(), KernelStoreError> {
        self.conn.execute(
            "INSERT OR REPLACE INTO studio_events (seq, lane, event_type, payload_json, ts_ms)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                event.seq as i64,
                event.lane.as_str(),
                event.event_type,
                event.payload_json,
                event.ts_ms as i64,
            ],
        )?;
        Ok(())
    }

    pub fn studio_events_since(
        &self,
        last_seq: u64,
        limit: u32,
    ) -> Result<Vec<PersistedStudioEvent>, KernelStoreError> {
        let capped = limit.clamp(1, 500) as i64;
        let mut stmt = self.conn.prepare(
            "SELECT seq, lane, event_type, payload_json, ts_ms
             FROM studio_events WHERE seq > ?1 ORDER BY seq ASC LIMIT ?2",
        )?;
        let rows = stmt
            .query_map(params![last_seq as i64, capped], |r| {
                let lane_raw: String = r.get(1)?;
                Ok(PersistedStudioEvent {
                    seq: r.get::<_, i64>(0)? as u64,
                    lane: OutboxLane::from_str(&lane_raw),
                    event_type: r.get(2)?,
                    payload_json: r.get(3)?,
                    ts_ms: r.get::<_, i64>(4)? as u64,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn latest_studio_event_seq(&self) -> Result<u64, KernelStoreError> {
        let max_seq: i64 =
            self.conn
                .query_row("SELECT COALESCE(MAX(seq), 0) FROM studio_events", [], |r| {
                    r.get(0)
                })?;
        Ok(max_seq.max(0) as u64)
    }

    pub fn upsert_workspace(
        &mut self,
        workspace_id: &str,
        root_path: &str,
        display_name: &str,
        now_ms: u64,
    ) -> Result<StoredWorkspace, KernelStoreError> {
        self.conn.execute(
            "INSERT INTO workspaces (workspace_id, root_path, display_name, created_at_ms, updated_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?4)
             ON CONFLICT(root_path) DO UPDATE SET
               display_name = excluded.display_name,
               updated_at_ms = excluded.updated_at_ms",
            params![workspace_id, root_path, display_name, now_ms as i64],
        )?;
        self.conn
            .query_row(
                "SELECT workspace_id, root_path, display_name, created_at_ms, updated_at_ms
                 FROM workspaces WHERE root_path = ?1",
                params![root_path],
                |r| {
                    Ok(StoredWorkspace {
                        workspace_id: r.get(0)?,
                        root_path: r.get(1)?,
                        display_name: r.get(2)?,
                        created_at_ms: r.get::<_, i64>(3)? as u64,
                        updated_at_ms: r.get::<_, i64>(4)? as u64,
                    })
                },
            )
            .map_err(Into::into)
    }

    pub fn list_workspaces(&self) -> Result<Vec<StoredWorkspace>, KernelStoreError> {
        let mut stmt = self.conn.prepare(
            "SELECT workspace_id, root_path, display_name, created_at_ms, updated_at_ms
             FROM workspaces ORDER BY updated_at_ms DESC, workspace_id ASC",
        )?;
        let rows = stmt
            .query_map([], |r| {
                Ok(StoredWorkspace {
                    workspace_id: r.get(0)?,
                    root_path: r.get(1)?,
                    display_name: r.get(2)?,
                    created_at_ms: r.get::<_, i64>(3)? as u64,
                    updated_at_ms: r.get::<_, i64>(4)? as u64,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn get_workspace(
        &self,
        workspace_id: &str,
    ) -> Result<Option<StoredWorkspace>, KernelStoreError> {
        self.conn
            .query_row(
                "SELECT workspace_id, root_path, display_name, created_at_ms, updated_at_ms
                 FROM workspaces WHERE workspace_id = ?1",
                params![workspace_id],
                |r| {
                    Ok(StoredWorkspace {
                        workspace_id: r.get(0)?,
                        root_path: r.get(1)?,
                        display_name: r.get(2)?,
                        created_at_ms: r.get::<_, i64>(3)? as u64,
                        updated_at_ms: r.get::<_, i64>(4)? as u64,
                    })
                },
            )
            .optional()
            .map_err(Into::into)
    }

    pub fn get_active_scope(&self) -> Result<Option<(String, String)>, KernelStoreError> {
        let ws: Option<String> = self
            .conn
            .query_row(
                "SELECT val FROM kernel_meta WHERE key = 'active_workspace_id'",
                [],
                |r| r.get(0),
            )
            .optional()?;
        let thr: Option<String> = self
            .conn
            .query_row(
                "SELECT val FROM kernel_meta WHERE key = 'active_thread_id'",
                [],
                |r| r.get(0),
            )
            .optional()?;
        Ok(ws.zip(thr))
    }

    pub fn set_active_scope(
        &mut self,
        workspace_id: &str,
        thread_id: &str,
    ) -> Result<(), KernelStoreError> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute(
            "INSERT INTO kernel_meta (key, val) VALUES ('active_workspace_id', ?1)
             ON CONFLICT(key) DO UPDATE SET val = excluded.val",
            params![workspace_id],
        )?;
        tx.execute(
            "INSERT INTO kernel_meta (key, val) VALUES ('active_thread_id', ?1)
             ON CONFLICT(key) DO UPDATE SET val = excluded.val",
            params![thread_id],
        )?;
        tx.commit()?;
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn create_thread(
        &mut self,
        workspace_id: &str,
        thread_id: &str,
        channel_kind: &str,
        title: &str,
        active_bot_id: &str,
        now_ms: u64,
    ) -> Result<StoredThread, KernelStoreError> {
        self.conn.execute(
            "INSERT INTO threads (
                thread_id, workspace_id, channel_kind, title, active_bot_id, has_explicit_owner,
                write_granted_json, group_mode, permission_mode, bot_hops_total, pair_hops_json,
                pinned, archived, upstream_session_json,
                forked_from_thread_id, forked_from_message_id, created_at_ms, updated_at_ms
             ) VALUES (?1, ?2, ?3, ?4, ?5, 0, '[]', 'mentions', 'auto', 0, '{}', 0, 0, '{}', NULL, NULL, ?6, ?6)",
            params![
                thread_id,
                workspace_id,
                channel_kind,
                title,
                active_bot_id,
                now_ms as i64
            ],
        )?;
        self.get_thread(workspace_id, thread_id)?
            .ok_or_else(|| KernelStoreError::Sqlite(rusqlite::Error::QueryReturnedNoRows))
    }

    pub fn list_threads(
        &self,
        workspace_id: &str,
        include_archived: bool,
    ) -> Result<Vec<StoredThread>, KernelStoreError> {
        let sql = if include_archived {
            "SELECT thread_id, workspace_id, channel_kind, title, active_bot_id, has_explicit_owner,
                    write_granted_json, group_mode, permission_mode, bot_hops_total, pair_hops_json,
                    pinned, archived, upstream_session_json,
                    forked_from_thread_id, forked_from_message_id, created_at_ms, updated_at_ms
             FROM threads WHERE workspace_id = ?1
             ORDER BY pinned DESC, updated_at_ms DESC, thread_id ASC"
        } else {
            "SELECT thread_id, workspace_id, channel_kind, title, active_bot_id, has_explicit_owner,
                    write_granted_json, group_mode, permission_mode, bot_hops_total, pair_hops_json,
                    pinned, archived, upstream_session_json,
                    forked_from_thread_id, forked_from_message_id, created_at_ms, updated_at_ms
             FROM threads WHERE workspace_id = ?1 AND archived = 0
             ORDER BY pinned DESC, updated_at_ms DESC, thread_id ASC"
        };
        let mut stmt = self.conn.prepare(sql)?;
        let rows = stmt
            .query_map(params![workspace_id], map_stored_thread)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn get_thread(
        &self,
        workspace_id: &str,
        thread_id: &str,
    ) -> Result<Option<StoredThread>, KernelStoreError> {
        self.conn
            .query_row(
                "SELECT thread_id, workspace_id, channel_kind, title, active_bot_id, has_explicit_owner,
                        write_granted_json, group_mode, permission_mode, bot_hops_total, pair_hops_json,
                        pinned, archived, upstream_session_json,
                        forked_from_thread_id, forked_from_message_id, created_at_ms, updated_at_ms
                 FROM threads WHERE workspace_id = ?1 AND thread_id = ?2",
                params![workspace_id, thread_id],
                map_stored_thread,
            )
            .optional()
            .map_err(Into::into)
    }

    pub fn get_team_default_bot(&self) -> Result<String, KernelStoreError> {
        let val: Option<String> = self
            .conn
            .query_row(
                "SELECT val FROM kernel_meta WHERE key = 'team_default_bot'",
                [],
                |r| r.get(0),
            )
            .optional()?;
        Ok(val.unwrap_or_else(|| "partner".to_string()))
    }

    pub fn set_team_default_bot(&mut self, role_id: &str) -> Result<(), KernelStoreError> {
        self.conn.execute(
            "INSERT INTO kernel_meta (key, val) VALUES ('team_default_bot', ?1)
             ON CONFLICT(key) DO UPDATE SET val = excluded.val",
            params![role_id],
        )?;
        Ok(())
    }

    pub fn get_partner_workspace_state(
        &self,
        workspace_id: &str,
    ) -> Result<Option<String>, KernelStoreError> {
        self.conn
            .query_row(
                "SELECT state_json FROM partner_workspace_state WHERE workspace_id = ?1",
                params![workspace_id],
                |r| r.get(0),
            )
            .optional()
            .map_err(Into::into)
    }

    pub fn save_partner_workspace_state(
        &mut self,
        workspace_id: &str,
        state_json: &str,
        now_ms: u64,
    ) -> Result<(), KernelStoreError> {
        self.conn.execute(
            "INSERT INTO partner_workspace_state (workspace_id, state_json, updated_at_ms)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(workspace_id) DO UPDATE SET
                state_json = excluded.state_json,
                updated_at_ms = excluded.updated_at_ms",
            params![workspace_id, state_json, now_ms as i64],
        )?;
        Ok(())
    }

    pub fn get_thread_loop_state(
        &self,
        workspace_id: &str,
        thread_id: &str,
    ) -> Result<Option<String>, KernelStoreError> {
        self.conn
            .query_row(
                "SELECT state_json FROM thread_loop_state
                 WHERE thread_id = ?1 AND workspace_id = ?2",
                params![thread_id, workspace_id],
                |r| r.get(0),
            )
            .optional()
            .map_err(Into::into)
    }

    pub fn save_thread_loop_state(
        &mut self,
        workspace_id: &str,
        thread_id: &str,
        state_json: &str,
        now_ms: u64,
    ) -> Result<(), KernelStoreError> {
        self.conn.execute(
            "INSERT INTO thread_loop_state (thread_id, workspace_id, state_json, updated_at_ms)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(thread_id) DO UPDATE SET
                state_json = excluded.state_json,
                updated_at_ms = excluded.updated_at_ms",
            params![thread_id, workspace_id, state_json, now_ms as i64],
        )?;
        Ok(())
    }

    pub fn insert_context_checkpoint(
        &mut self,
        cp: &StoredContextCheckpoint,
    ) -> Result<(), KernelStoreError> {
        self.conn.execute(
            "INSERT INTO context_checkpoints
                (checkpoint_id, workspace_id, thread_id, target_thread_id, consumed, reason,
                 checkpoint_json, created_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                cp.checkpoint_id,
                cp.workspace_id,
                cp.thread_id,
                cp.target_thread_id,
                i64::from(cp.consumed),
                cp.reason,
                cp.checkpoint_json,
                cp.created_at_ms as i64
            ],
        )?;
        Ok(())
    }

    pub fn insert_diff_annotation(
        &mut self,
        a: &StoredDiffAnnotation,
    ) -> Result<(), KernelStoreError> {
        self.conn.execute(
            "INSERT INTO diff_annotations
                (annotation_id, workspace_id, path, anchor_json, note, status, created_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                a.annotation_id,
                a.workspace_id,
                a.path,
                a.anchor_json,
                a.note,
                a.status,
                a.created_at_ms as i64
            ],
        )?;
        Ok(())
    }

    pub fn list_diff_annotations(
        &self,
        workspace_id: &str,
    ) -> Result<Vec<StoredDiffAnnotation>, KernelStoreError> {
        let mut stmt = self.conn.prepare(
            "SELECT annotation_id, workspace_id, path, anchor_json, note, status, created_at_ms
             FROM diff_annotations WHERE workspace_id = ?1 ORDER BY path, created_at_ms, rowid",
        )?;
        let rows = stmt.query_map(params![workspace_id], |r| {
            Ok(StoredDiffAnnotation {
                annotation_id: r.get(0)?,
                workspace_id: r.get(1)?,
                path: r.get(2)?,
                anchor_json: r.get(3)?,
                note: r.get(4)?,
                status: r.get(5)?,
                created_at_ms: r.get::<_, i64>(6)? as u64,
            })
        })?;
        rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
    }

    pub fn set_diff_annotation_status(
        &mut self,
        workspace_id: &str,
        annotation_id: &str,
        status: &str,
    ) -> Result<bool, KernelStoreError> {
        let changed = self.conn.execute(
            "UPDATE diff_annotations SET status = ?3
             WHERE workspace_id = ?1 AND annotation_id = ?2",
            params![workspace_id, annotation_id, status],
        )?;
        Ok(changed == 1)
    }

    pub fn delete_diff_annotation(
        &mut self,
        workspace_id: &str,
        annotation_id: &str,
    ) -> Result<bool, KernelStoreError> {
        let changed = self.conn.execute(
            "DELETE FROM diff_annotations WHERE workspace_id = ?1 AND annotation_id = ?2",
            params![workspace_id, annotation_id],
        )?;
        Ok(changed == 1)
    }

    pub fn latest_context_checkpoint(
        &self,
        workspace_id: &str,
        thread_id: &str,
    ) -> Result<Option<StoredContextCheckpoint>, KernelStoreError> {
        self.conn
            .query_row(
                "SELECT checkpoint_id, workspace_id, thread_id, target_thread_id, consumed, reason,
                        checkpoint_json, created_at_ms
                 FROM context_checkpoints
                 WHERE workspace_id = ?1 AND (thread_id = ?2 OR target_thread_id = ?2)
                 ORDER BY created_at_ms DESC, rowid DESC LIMIT 1",
                params![workspace_id, thread_id],
                map_stored_context_checkpoint,
            )
            .optional()
            .map_err(Into::into)
    }

    pub fn pending_context_checkpoint_for(
        &self,
        workspace_id: &str,
        target_thread_id: &str,
    ) -> Result<Option<StoredContextCheckpoint>, KernelStoreError> {
        self.conn
            .query_row(
                "SELECT checkpoint_id, workspace_id, thread_id, target_thread_id, consumed, reason,
                        checkpoint_json, created_at_ms
                 FROM context_checkpoints
                 WHERE workspace_id = ?1 AND target_thread_id = ?2 AND consumed = 0
                 ORDER BY created_at_ms DESC, rowid DESC LIMIT 1",
                params![workspace_id, target_thread_id],
                map_stored_context_checkpoint,
            )
            .optional()
            .map_err(Into::into)
    }

    pub fn rotate_thread(
        &mut self,
        workspace_id: &str,
        source_thread_id: &str,
        new_thread_id: &str,
        title: Option<&str>,
        checkpoint_id: &str,
        now_ms: u64,
    ) -> Result<StoredThread, KernelStoreError> {
        let missing = || KernelStoreError::Sqlite(rusqlite::Error::QueryReturnedNoRows);
        let source = self
            .get_thread(workspace_id, source_thread_id)?
            .ok_or_else(missing)?;
        let title = title
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map_or_else(|| format!("{} · 续", source.title), str::to_string);
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute(
            "INSERT INTO threads (
                thread_id, workspace_id, channel_kind, title, active_bot_id, has_explicit_owner,
                write_granted_json, group_mode, permission_mode, bot_hops_total, pair_hops_json,
                pinned, archived, upstream_session_json,
                forked_from_thread_id, forked_from_message_id, created_at_ms, updated_at_ms
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, '[]', ?7, ?8, 0, '{}', 0, 0, '{}', ?9, NULL, ?10, ?10)",
            params![
                new_thread_id,
                workspace_id,
                source.channel_kind,
                title,
                source.active_bot_id,
                source.has_explicit_owner,
                source.group_mode,
                source.permission_mode,
                source_thread_id,
                now_ms as i64
            ],
        )?;
        let bound = tx.execute(
            "UPDATE context_checkpoints SET target_thread_id = ?1
             WHERE checkpoint_id = ?2 AND workspace_id = ?3 AND target_thread_id IS NULL",
            params![new_thread_id, checkpoint_id, workspace_id],
        )?;
        if bound != 1 {
            return Err(missing());
        }
        tx.commit()?;
        self.get_thread(workspace_id, new_thread_id)?
            .ok_or_else(missing)
    }

    pub fn mark_context_checkpoint_consumed(
        &mut self,
        checkpoint_id: &str,
    ) -> Result<bool, KernelStoreError> {
        let changed = self.conn.execute(
            "UPDATE context_checkpoints SET consumed = 1 WHERE checkpoint_id = ?1 AND consumed = 0",
            params![checkpoint_id],
        )?;
        Ok(changed == 1)
    }

    pub fn get_billing_policy(&self) -> Result<String, KernelStoreError> {
        let val: Option<String> = self
            .conn
            .query_row(
                "SELECT val FROM kernel_meta WHERE key = 'billing_policy'",
                [],
                |r| r.get(0),
            )
            .optional()?;
        Ok(val.unwrap_or_else(|| "subscription_only".to_string()))
    }

    pub fn set_billing_policy(&mut self, policy: &str) -> Result<(), KernelStoreError> {
        self.conn.execute(
            "INSERT INTO kernel_meta (key, val) VALUES ('billing_policy', ?1)
             ON CONFLICT(key) DO UPDATE SET val = excluded.val",
            params![policy],
        )?;
        Ok(())
    }

    pub fn get_active_model_overlay_json(&self) -> Result<Option<String>, KernelStoreError> {
        self.conn
            .query_row(
                "SELECT val FROM kernel_meta WHERE key = 'active_model_overlay'",
                [],
                |r| r.get(0),
            )
            .optional()
            .map_err(Into::into)
    }

    pub fn set_active_model_overlay_json(
        &mut self,
        overlay_json: Option<&str>,
    ) -> Result<(), KernelStoreError> {
        match overlay_json {
            Some(raw) => {
                self.conn.execute(
                    "INSERT INTO kernel_meta (key, val) VALUES ('active_model_overlay', ?1)
                     ON CONFLICT(key) DO UPDATE SET val = excluded.val",
                    params![raw],
                )?;
            }
            None => {
                self.conn.execute(
                    "DELETE FROM kernel_meta WHERE key = 'active_model_overlay'",
                    [],
                )?;
            }
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn update_thread_routing_state(
        &mut self,
        workspace_id: &str,
        thread_id: &str,
        active_bot_id: &str,
        has_explicit_owner: bool,
        write_granted_json: &str,
        bot_hops_total: u32,
        pair_hops_json: &str,
        now_ms: u64,
    ) -> Result<Option<StoredThread>, KernelStoreError> {
        let changed = self.conn.execute(
            "UPDATE threads SET
                active_bot_id = ?1,
                has_explicit_owner = ?2,
                write_granted_json = ?3,
                bot_hops_total = ?4,
                pair_hops_json = ?5,
                updated_at_ms = ?6
             WHERE workspace_id = ?7 AND thread_id = ?8",
            params![
                active_bot_id,
                i64::from(has_explicit_owner),
                write_granted_json,
                bot_hops_total as i64,
                pair_hops_json,
                now_ms as i64,
                workspace_id,
                thread_id
            ],
        )?;
        if changed == 0 {
            return Ok(None);
        }
        self.get_thread(workspace_id, thread_id)
    }

    pub fn update_thread_group_mode(
        &mut self,
        workspace_id: &str,
        thread_id: &str,
        group_mode: &str,
        now_ms: u64,
    ) -> Result<Option<StoredThread>, KernelStoreError> {
        let changed = self.conn.execute(
            "UPDATE threads SET group_mode = ?1, updated_at_ms = ?2
             WHERE workspace_id = ?3 AND thread_id = ?4",
            params![group_mode, now_ms as i64, workspace_id, thread_id],
        )?;
        if changed == 0 {
            return Ok(None);
        }
        self.get_thread(workspace_id, thread_id)
    }

    pub fn update_thread_permission_mode(
        &mut self,
        workspace_id: &str,
        thread_id: &str,
        permission_mode: &str,
        now_ms: u64,
    ) -> Result<Option<StoredThread>, KernelStoreError> {
        let changed = self.conn.execute(
            "UPDATE threads SET permission_mode = ?1, updated_at_ms = ?2
             WHERE workspace_id = ?3 AND thread_id = ?4",
            params![permission_mode, now_ms as i64, workspace_id, thread_id],
        )?;
        if changed == 0 {
            return Ok(None);
        }
        self.get_thread(workspace_id, thread_id)
    }

    pub fn insert_approval_ticket(
        &mut self,
        ticket: &StoredApprovalTicket,
    ) -> Result<(), KernelStoreError> {
        self.conn.execute(
            "INSERT INTO approval_tickets (
                approval_id, workspace_id, thread_id, bot_id, tool_name, summary,
                payload_json, payload_sha256, status, created_at_ms, expires_at_ms,
                decided_at_ms, decision_reason
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
            params![
                ticket.approval_id,
                ticket.workspace_id,
                ticket.thread_id,
                ticket.bot_id,
                ticket.tool_name,
                ticket.summary,
                ticket.payload_json,
                ticket.payload_sha256,
                ticket.status,
                ticket.created_at_ms as i64,
                ticket.expires_at_ms as i64,
                ticket.decided_at_ms.map(|v| v as i64),
                ticket.decision_reason,
            ],
        )?;
        Ok(())
    }

    pub fn get_approval_ticket(
        &self,
        approval_id: &str,
    ) -> Result<Option<StoredApprovalTicket>, KernelStoreError> {
        self.conn
            .query_row(
                "SELECT approval_id, workspace_id, thread_id, bot_id, tool_name, summary,
                        payload_json, payload_sha256, status, created_at_ms, expires_at_ms,
                        decided_at_ms, decision_reason
                 FROM approval_tickets WHERE approval_id = ?1",
                params![approval_id],
                map_stored_approval_ticket,
            )
            .optional()
            .map_err(Into::into)
    }

    pub fn list_approval_tickets(
        &self,
        workspace_id: &str,
        thread_id: &str,
    ) -> Result<Vec<StoredApprovalTicket>, KernelStoreError> {
        let mut stmt = self.conn.prepare(
            "SELECT approval_id, workspace_id, thread_id, bot_id, tool_name, summary,
                    payload_json, payload_sha256, status, created_at_ms, expires_at_ms,
                    decided_at_ms, decision_reason
             FROM approval_tickets
             WHERE workspace_id = ?1 AND thread_id = ?2
             ORDER BY created_at_ms DESC",
        )?;
        let rows = stmt
            .query_map(params![workspace_id, thread_id], map_stored_approval_ticket)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    // RATIONALE: read-only for the quit check: approval cards still waiting for the user in any workspace.
    pub fn count_pending_approval_tickets(&self, now_ms: u64) -> Result<u64, KernelStoreError> {
        let n: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM approval_tickets WHERE status = 'pending' AND expires_at_ms > ?1",
            params![now_ms as i64],
            |r| r.get(0),
        )?;
        Ok(n.max(0) as u64)
    }

    pub fn update_approval_ticket_status(
        &mut self,
        approval_id: &str,
        expected_status: &str,
        new_status: &str,
        decided_at_ms: u64,
        decision_reason: Option<&str>,
    ) -> Result<bool, KernelStoreError> {
        // CONCURRENCY: CAS update guarantees single-use approval tickets cannot be consumed twice.
        let changed = self.conn.execute(
            "UPDATE approval_tickets SET
                status = ?1,
                decided_at_ms = ?2,
                decision_reason = COALESCE(?3, decision_reason)
             WHERE approval_id = ?4 AND status = ?5",
            params![
                new_status,
                decided_at_ms as i64,
                decision_reason,
                approval_id,
                expected_status
            ],
        )?;
        Ok(changed == 1)
    }

    pub fn upsert_governed_skill(
        &mut self,
        skill: &StoredGovernedSkill,
    ) -> Result<(), KernelStoreError> {
        self.conn.execute(
            "INSERT INTO governed_skills (
                workspace_id, skill_id, title, applies_to_json, requires_tools_json,
                body, body_sha256, referenced_in_index, status, source_path,
                approved_body_sha256, created_at_ms, updated_at_ms
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)
             ON CONFLICT(workspace_id, skill_id) DO UPDATE SET
                title = excluded.title,
                applies_to_json = excluded.applies_to_json,
                requires_tools_json = excluded.requires_tools_json,
                body = excluded.body,
                body_sha256 = excluded.body_sha256,
                referenced_in_index = excluded.referenced_in_index,
                status = excluded.status,
                source_path = excluded.source_path,
                approved_body_sha256 = excluded.approved_body_sha256,
                updated_at_ms = excluded.updated_at_ms",
            params![
                skill.workspace_id,
                skill.skill_id,
                skill.title,
                skill.applies_to_json,
                skill.requires_tools_json,
                skill.body,
                skill.body_sha256,
                i64::from(skill.referenced_in_index),
                skill.status,
                skill.source_path,
                skill.approved_body_sha256,
                skill.created_at_ms as i64,
                skill.updated_at_ms as i64,
            ],
        )?;
        Ok(())
    }

    pub fn get_governed_skill(
        &self,
        workspace_id: &str,
        skill_id: &str,
    ) -> Result<Option<StoredGovernedSkill>, KernelStoreError> {
        self.conn
            .query_row(
                "SELECT workspace_id, skill_id, title, applies_to_json, requires_tools_json,
                        body, body_sha256, referenced_in_index, status, source_path,
                        approved_body_sha256, created_at_ms, updated_at_ms
                 FROM governed_skills WHERE workspace_id = ?1 AND skill_id = ?2",
                params![workspace_id, skill_id],
                map_stored_governed_skill,
            )
            .optional()
            .map_err(Into::into)
    }

    pub fn list_governed_skills(
        &self,
        workspace_id: &str,
    ) -> Result<Vec<StoredGovernedSkill>, KernelStoreError> {
        let mut stmt = self.conn.prepare(
            "SELECT workspace_id, skill_id, title, applies_to_json, requires_tools_json,
                    body, body_sha256, referenced_in_index, status, source_path,
                    approved_body_sha256, created_at_ms, updated_at_ms
             FROM governed_skills WHERE workspace_id = ?1 ORDER BY skill_id ASC",
        )?;
        let rows = stmt
            .query_map(params![workspace_id], map_stored_governed_skill)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn upsert_governed_method_pack(
        &mut self,
        pack: &StoredGovernedMethodPack,
    ) -> Result<(), KernelStoreError> {
        self.conn.execute(
            "INSERT INTO governed_method_packs (
                workspace_id, pack_id, pack_json, body_sha256, is_builtin, status,
                approved_body_sha256, created_at_ms, updated_at_ms
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
             ON CONFLICT(workspace_id, pack_id) DO UPDATE SET
                pack_json = excluded.pack_json,
                body_sha256 = excluded.body_sha256,
                is_builtin = excluded.is_builtin,
                status = excluded.status,
                approved_body_sha256 = excluded.approved_body_sha256,
                updated_at_ms = excluded.updated_at_ms",
            params![
                pack.workspace_id,
                pack.pack_id,
                pack.pack_json,
                pack.body_sha256,
                i64::from(pack.is_builtin),
                pack.status,
                pack.approved_body_sha256,
                pack.created_at_ms as i64,
                pack.updated_at_ms as i64,
            ],
        )?;
        Ok(())
    }

    pub fn get_governed_method_pack(
        &self,
        workspace_id: &str,
        pack_id: &str,
    ) -> Result<Option<StoredGovernedMethodPack>, KernelStoreError> {
        self.conn
            .query_row(
                "SELECT workspace_id, pack_id, pack_json, body_sha256, is_builtin, status,
                        approved_body_sha256, created_at_ms, updated_at_ms
                 FROM governed_method_packs WHERE workspace_id = ?1 AND pack_id = ?2",
                params![workspace_id, pack_id],
                map_stored_governed_method_pack,
            )
            .optional()
            .map_err(Into::into)
    }

    pub fn list_governed_method_packs(
        &self,
        workspace_id: &str,
    ) -> Result<Vec<StoredGovernedMethodPack>, KernelStoreError> {
        let mut stmt = self.conn.prepare(
            "SELECT workspace_id, pack_id, pack_json, body_sha256, is_builtin, status,
                    approved_body_sha256, created_at_ms, updated_at_ms
             FROM governed_method_packs WHERE workspace_id = ?1 ORDER BY pack_id ASC",
        )?;
        let rows = stmt
            .query_map(params![workspace_id], map_stored_governed_method_pack)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn update_thread_upstream_session(
        &mut self,
        workspace_id: &str,
        thread_id: &str,
        upstream_session_json: &str,
        now_ms: u64,
    ) -> Result<bool, KernelStoreError> {
        let changed = self.conn.execute(
            "UPDATE threads SET upstream_session_json = ?1, updated_at_ms = ?2
             WHERE workspace_id = ?3 AND thread_id = ?4",
            params![
                upstream_session_json,
                now_ms as i64,
                workspace_id,
                thread_id
            ],
        )?;
        Ok(changed > 0)
    }

    pub fn get_custom_api_profile_json(&self) -> Result<Option<String>, KernelStoreError> {
        self.conn
            .query_row(
                "SELECT val FROM kernel_meta WHERE key = 'custom_api_profile'",
                [],
                |r| r.get(0),
            )
            .optional()
            .map_err(Into::into)
    }

    pub fn set_custom_api_profile_json(
        &mut self,
        profile_json: Option<&str>,
    ) -> Result<(), KernelStoreError> {
        match profile_json {
            Some(raw) => {
                self.conn.execute(
                    "INSERT INTO kernel_meta (key, val) VALUES ('custom_api_profile', ?1)
                     ON CONFLICT(key) DO UPDATE SET val = excluded.val",
                    params![raw],
                )?;
            }
            None => {
                self.conn.execute(
                    "DELETE FROM kernel_meta WHERE key = 'custom_api_profile'",
                    [],
                )?;
            }
        }
        Ok(())
    }

    pub fn get_ordinary_chat_usage_json(&self) -> Result<Option<String>, KernelStoreError> {
        self.conn
            .query_row(
                "SELECT val FROM kernel_meta WHERE key = 'ordinary_chat_usage'",
                [],
                |r| r.get(0),
            )
            .optional()
            .map_err(Into::into)
    }

    pub fn set_ordinary_chat_usage_json(&mut self, raw: &str) -> Result<(), KernelStoreError> {
        self.conn.execute(
            "INSERT INTO kernel_meta (key, val) VALUES ('ordinary_chat_usage', ?1)
             ON CONFLICT(key) DO UPDATE SET val = excluded.val",
            params![raw],
        )?;
        Ok(())
    }

    pub fn get_hyperdive_settings_json(&self) -> Result<Option<String>, KernelStoreError> {
        self.conn
            .query_row(
                "SELECT val FROM kernel_meta WHERE key = 'hyperdive_settings'",
                [],
                |r| r.get(0),
            )
            .optional()
            .map_err(Into::into)
    }

    pub fn set_hyperdive_settings_json(&mut self, raw: &str) -> Result<(), KernelStoreError> {
        self.conn.execute(
            "INSERT INTO kernel_meta (key, val) VALUES ('hyperdive_settings', ?1)
             ON CONFLICT(key) DO UPDATE SET val = excluded.val",
            params![raw],
        )?;
        Ok(())
    }

    /// Dedicated, scoped HyperDive journal. No chat messages or screenshots cross this boundary.
    pub fn dive_history(&self, scope: &str) -> Result<Vec<String>, KernelStoreError> {
        let mut stmt=self.conn.prepare("SELECT val FROM kernel_meta WHERE substr(key,1,length(?1))=?1 ORDER BY key DESC LIMIT 30")?;
        let rows = stmt.query_map(params![format!("hyperdive_memory:{scope}:")], |r| r.get(0))?;
        let mut entries = rows.collect::<Result<Vec<String>, _>>()?;
        entries.reverse();
        Ok(entries)
    }

    pub fn record_dive(
        &mut self,
        scope: &str,
        attempt: &str,
        value: &str,
    ) -> Result<(), KernelStoreError> {
        self.conn.execute("INSERT INTO kernel_meta (key,val) VALUES (?1,?2) ON CONFLICT(key) DO UPDATE SET val=excluded.val",params![format!("hyperdive_memory:{scope}:{attempt}"),value])?;
        Ok(())
    }

    pub fn clear_hyperdive_task_memory(&mut self) -> Result<usize, KernelStoreError> {
        let deleted = self.conn.execute(
            "DELETE FROM kernel_meta WHERE key LIKE 'hyperdive_memory:%' OR key = 'hyperdive_task_memory'",
            [],
        )?;
        Ok(deleted)
    }

    pub fn update_message_handoff_json(
        &mut self,
        workspace_id: &str,
        thread_id: &str,
        message_id: &str,
        handoff_json: Option<&str>,
    ) -> Result<bool, KernelStoreError> {
        let changed = self.conn.execute(
            "UPDATE messages SET handoff_json = ?1
             WHERE workspace_id = ?2 AND thread_id = ?3 AND message_id = ?4",
            params![handoff_json, workspace_id, thread_id, message_id],
        )?;
        Ok(changed > 0)
    }

    pub fn find_last_assistant_bot(
        &self,
        workspace_id: &str,
        thread_id: &str,
    ) -> Result<Option<String>, KernelStoreError> {
        self.conn
            .query_row(
                "SELECT bot_id FROM messages
                 WHERE workspace_id = ?1 AND thread_id = ?2 AND role = 'assistant'
                 ORDER BY seq DESC LIMIT 1",
                params![workspace_id, thread_id],
                |r| r.get(0),
            )
            .optional()
            .map_err(Into::into)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn update_thread(
        &mut self,
        workspace_id: &str,
        thread_id: &str,
        title: Option<&str>,
        pinned: Option<bool>,
        archived: Option<bool>,
        active_bot_id: Option<&str>,
        now_ms: u64,
    ) -> Result<Option<StoredThread>, KernelStoreError> {
        let changed = self.conn.execute(
            "UPDATE threads SET
                title = COALESCE(?1, title),
                pinned = COALESCE(?2, pinned),
                archived = COALESCE(?3, archived),
                active_bot_id = COALESCE(?4, active_bot_id),
                updated_at_ms = ?5
             WHERE workspace_id = ?6 AND thread_id = ?7",
            params![
                title,
                pinned.map(i64::from),
                archived.map(i64::from),
                active_bot_id,
                now_ms as i64,
                workspace_id,
                thread_id
            ],
        )?;
        if changed == 0 {
            return Ok(None);
        }
        self.get_thread(workspace_id, thread_id)
    }

    pub fn delete_thread(
        &mut self,
        workspace_id: &str,
        thread_id: &str,
    ) -> Result<bool, KernelStoreError> {
        let changed = self.conn.execute(
            "DELETE FROM threads WHERE workspace_id = ?1 AND thread_id = ?2",
            params![workspace_id, thread_id],
        )?;
        Ok(changed > 0)
    }

    pub fn append_message(
        &mut self,
        msg: &NewStoredMessage,
    ) -> Result<StoredMessage, KernelStoreError> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute(
            "INSERT INTO messages (
                message_id, workspace_id, thread_id, role, bot_id, bot_name, content,
                channel, attachments_json, model_requested, model_confirmed,
                effort_requested, effort_confirmed, receipt_confirmation, route_source,
                execution_mode, read_only_forced, reply_to_message_id, bot_source,
                handoff_json, activity_steps_json, assist_summary_json, claim_token,
                latency_ms, created_at_ms, provider, account_label,
                question_id, quoted_question_snapshot, selected_choice
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25, ?26, ?27, ?28, ?29, ?30)",
            params![
                msg.message_id,
                msg.workspace_id,
                msg.thread_id,
                msg.role,
                msg.bot_id,
                msg.bot_name,
                msg.content,
                msg.channel,
                msg.attachments_json,
                msg.model_requested,
                msg.model_confirmed,
                msg.effort_requested,
                msg.effort_confirmed,
                msg.receipt_confirmation,
                msg.route_source,
                msg.execution_mode,
                i64::from(msg.read_only_forced),
                msg.reply_to_message_id,
                msg.bot_source,
                msg.handoff_json,
                msg.activity_steps_json,
                msg.assist_summary_json,
                msg.claim_token,
                msg.latency_ms as i64,
                msg.created_at_ms as i64,
                msg.provider,
                msg.account_label,
                msg.question_id,
                msg.quoted_question_snapshot,
                msg.selected_choice
            ],
        )?;
        let seq = tx.last_insert_rowid() as u64;
        tx.execute(
            "UPDATE threads SET updated_at_ms = ?1 WHERE workspace_id = ?2 AND thread_id = ?3",
            params![msg.created_at_ms as i64, msg.workspace_id, msg.thread_id],
        )?;
        tx.commit()?;
        Ok(StoredMessage {
            seq,
            message_id: msg.message_id.clone(),
            workspace_id: msg.workspace_id.clone(),
            thread_id: msg.thread_id.clone(),
            role: msg.role.clone(),
            bot_id: msg.bot_id.clone(),
            bot_name: msg.bot_name.clone(),
            content: msg.content.clone(),
            channel: msg.channel.clone(),
            attachments_json: msg.attachments_json.clone(),
            model_requested: msg.model_requested.clone(),
            model_confirmed: msg.model_confirmed.clone(),
            effort_requested: msg.effort_requested.clone(),
            effort_confirmed: msg.effort_confirmed.clone(),
            receipt_confirmation: msg.receipt_confirmation.clone(),
            route_source: msg.route_source.clone(),
            execution_mode: msg.execution_mode.clone(),
            read_only_forced: msg.read_only_forced,
            reply_to_message_id: msg.reply_to_message_id.clone(),
            question_id: msg.question_id.clone(),
            quoted_question_snapshot: msg.quoted_question_snapshot.clone(),
            selected_choice: msg.selected_choice.clone(),
            bot_source: msg.bot_source.clone(),
            handoff_json: msg.handoff_json.clone(),
            activity_steps_json: msg.activity_steps_json.clone(),
            assist_summary_json: msg.assist_summary_json.clone(),
            claim_token: msg.claim_token.clone(),
            latency_ms: msg.latency_ms,
            created_at_ms: msg.created_at_ms,
            provider: msg.provider.clone(),
            account_label: msg.account_label.clone(),
        })
    }

    pub fn list_messages(
        &self,
        workspace_id: &str,
        thread_id: &str,
    ) -> Result<Vec<StoredMessage>, KernelStoreError> {
        let mut stmt = self.conn.prepare(
            "SELECT seq, message_id, workspace_id, thread_id, role, bot_id, bot_name, content,
                    channel, attachments_json, model_requested, model_confirmed,
                    effort_requested, effort_confirmed, receipt_confirmation, route_source,
                    execution_mode, read_only_forced, reply_to_message_id, bot_source,
                    handoff_json, activity_steps_json, assist_summary_json, claim_token,
                    latency_ms, created_at_ms, provider, account_label,
                    question_id, quoted_question_snapshot, selected_choice
             FROM messages
             WHERE workspace_id = ?1 AND thread_id = ?2
             ORDER BY seq ASC",
        )?;
        let rows = stmt
            .query_map(params![workspace_id, thread_id], map_stored_message)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn get_message(
        &self,
        workspace_id: &str,
        thread_id: &str,
        message_id: &str,
    ) -> Result<Option<StoredMessage>, KernelStoreError> {
        self.conn
            .query_row(
                "SELECT seq, message_id, workspace_id, thread_id, role, bot_id, bot_name, content,
                        channel, attachments_json, model_requested, model_confirmed,
                        effort_requested, effort_confirmed, receipt_confirmation, route_source,
                        execution_mode, read_only_forced, reply_to_message_id, bot_source,
                        handoff_json, activity_steps_json, assist_summary_json, claim_token,
                        latency_ms, created_at_ms, provider, account_label,
                        question_id, quoted_question_snapshot, selected_choice
                 FROM messages
                 WHERE workspace_id = ?1 AND thread_id = ?2 AND message_id = ?3",
                params![workspace_id, thread_id, message_id],
                map_stored_message,
            )
            .optional()
            .map_err(Into::into)
    }

    pub fn latest_message_seq(
        &self,
        workspace_id: &str,
        thread_id: &str,
    ) -> Result<u64, KernelStoreError> {
        let max_seq: i64 = self.conn.query_row(
            "SELECT COALESCE(MAX(seq), 0) FROM messages WHERE workspace_id = ?1 AND thread_id = ?2",
            params![workspace_id, thread_id],
            |r| r.get(0),
        )?;
        Ok(max_seq.max(0) as u64)
    }

    pub fn rollback_thread_messages_after_seq(
        &mut self,
        workspace_id: &str,
        thread_id: &str,
        max_seq_inclusive: u64,
    ) -> Result<usize, KernelStoreError> {
        let deleted = self.conn.execute(
            "DELETE FROM messages WHERE workspace_id = ?1 AND thread_id = ?2 AND seq > ?3",
            params![workspace_id, thread_id, max_seq_inclusive as i64],
        )?;
        Ok(deleted)
    }

    pub fn truncate_thread_from_message(
        &mut self,
        workspace_id: &str,
        thread_id: &str,
        message_id: &str,
        include_target: bool,
    ) -> Result<Option<StoredMessage>, KernelStoreError> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let target: Option<StoredMessage> = tx
            .query_row(
                "SELECT seq, message_id, workspace_id, thread_id, role, bot_id, bot_name, content,
                        channel, attachments_json, model_requested, model_confirmed,
                        effort_requested, effort_confirmed, receipt_confirmation, route_source,
                        execution_mode, read_only_forced, reply_to_message_id, bot_source,
                        handoff_json, activity_steps_json, assist_summary_json, claim_token,
                        latency_ms, created_at_ms, provider, account_label,
                        question_id, quoted_question_snapshot, selected_choice
                 FROM messages
                 WHERE workspace_id = ?1 AND thread_id = ?2 AND message_id = ?3",
                params![workspace_id, thread_id, message_id],
                map_stored_message,
            )
            .optional()?;
        let Some(found) = target else {
            return Ok(None);
        };
        if include_target {
            tx.execute(
                "DELETE FROM messages WHERE workspace_id = ?1 AND thread_id = ?2 AND seq >= ?3",
                params![workspace_id, thread_id, found.seq as i64],
            )?;
        } else {
            tx.execute(
                "DELETE FROM messages WHERE workspace_id = ?1 AND thread_id = ?2 AND seq > ?3",
                params![workspace_id, thread_id, found.seq as i64],
            )?;
        }
        tx.commit()?;
        Ok(Some(found))
    }

    pub fn fork_thread_at_message(
        &mut self,
        workspace_id: &str,
        source_thread_id: &str,
        up_to_message_id: &str,
        new_thread_id: &str,
        new_title: &str,
        now_ms: u64,
    ) -> Result<Option<StoredThread>, KernelStoreError> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let src_thread: Option<StoredThread> = tx
            .query_row(
                "SELECT thread_id, workspace_id, channel_kind, title, active_bot_id, has_explicit_owner,
                        write_granted_json, group_mode, permission_mode, bot_hops_total, pair_hops_json,
                        pinned, archived, upstream_session_json,
                        forked_from_thread_id, forked_from_message_id, created_at_ms, updated_at_ms
                 FROM threads WHERE workspace_id = ?1 AND thread_id = ?2",
                params![workspace_id, source_thread_id],
                map_stored_thread,
            )
            .optional()?;
        let Some(src) = src_thread else {
            return Ok(None);
        };
        let target_seq: Option<i64> = tx
            .query_row(
                "SELECT seq FROM messages WHERE workspace_id = ?1 AND thread_id = ?2 AND message_id = ?3",
                params![workspace_id, source_thread_id, up_to_message_id],
                |r| r.get(0),
            )
            .optional()?;
        let Some(cutoff_seq) = target_seq else {
            return Ok(None);
        };
        tx.execute(
            "INSERT INTO threads (
                thread_id, workspace_id, channel_kind, title, active_bot_id, has_explicit_owner,
                write_granted_json, group_mode, permission_mode, bot_hops_total, pair_hops_json,
                pinned, archived, upstream_session_json,
                forked_from_thread_id, forked_from_message_id, created_at_ms, updated_at_ms
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 0, '{}', 0, 0, '{}', ?10, ?11, ?12, ?12)",
            params![
                new_thread_id,
                workspace_id,
                src.channel_kind,
                new_title,
                src.active_bot_id,
                i64::from(src.has_explicit_owner),
                src.write_granted_json,
                src.group_mode,
                src.permission_mode,
                source_thread_id,
                up_to_message_id,
                now_ms as i64
            ],
        )?;
        let msgs_to_copy: Vec<StoredMessage> = {
            let mut stmt = tx.prepare(
                "SELECT seq, message_id, workspace_id, thread_id, role, bot_id, bot_name, content,
                        channel, attachments_json, model_requested, model_confirmed,
                        effort_requested, effort_confirmed, receipt_confirmation, route_source,
                        execution_mode, read_only_forced, reply_to_message_id, bot_source,
                        handoff_json, activity_steps_json, assist_summary_json, claim_token,
                        latency_ms, created_at_ms, provider, account_label,
                        question_id, quoted_question_snapshot, selected_choice
                 FROM messages
                 WHERE workspace_id = ?1 AND thread_id = ?2 AND seq <= ?3
                 ORDER BY seq ASC",
            )?;
            let rows = stmt
                .query_map(
                    params![workspace_id, source_thread_id, cutoff_seq],
                    map_stored_message,
                )?
                .collect::<Result<Vec<_>, _>>()?;
            rows
        };
        for (idx, m) in msgs_to_copy.iter().enumerate() {
            let new_mid = format!("{new_thread_id}-f-{idx}");
            tx.execute(
                "INSERT INTO messages (
                    message_id, workspace_id, thread_id, role, bot_id, bot_name, content,
                    channel, attachments_json, model_requested, model_confirmed,
                    effort_requested, effort_confirmed, receipt_confirmation, route_source,
                    execution_mode, read_only_forced, reply_to_message_id, bot_source,
                    handoff_json, activity_steps_json, assist_summary_json, claim_token,
                    latency_ms, created_at_ms, provider, account_label,
                    question_id, quoted_question_snapshot, selected_choice
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22, NULL, ?23, ?24, ?25, ?26, ?27, ?28, ?29)",
                params![
                    new_mid,
                    workspace_id,
                    new_thread_id,
                    m.role,
                    m.bot_id,
                    m.bot_name,
                    m.content,
                    m.channel,
                    m.attachments_json,
                    m.model_requested,
                    m.model_confirmed,
                    m.effort_requested,
                    m.effort_confirmed,
                    m.receipt_confirmation,
                    m.route_source,
                    m.execution_mode,
                    i64::from(m.read_only_forced),
                    m.reply_to_message_id,
                    m.bot_source,
                    m.handoff_json,
                    m.activity_steps_json,
                    m.assist_summary_json,
                    m.latency_ms as i64,
                    m.created_at_ms as i64,
                    m.provider,
                    m.account_label,
                    m.question_id,
                    m.quoted_question_snapshot,
                    m.selected_choice
                ],
            )?;
        }
        tx.commit()?;
        self.get_thread(workspace_id, new_thread_id)
    }

    pub fn enqueue_thread_item(
        &mut self,
        item: &NewQueueItem,
    ) -> Result<StoredQueueItem, KernelStoreError> {
        self.conn.execute(
            "INSERT INTO thread_queues (
                queue_id, workspace_id, thread_id, claim_token, prompt, bot_id, channel,
                provider, model_id, assist_json, auto_speak, status, dispatched_message_id,
                created_at_ms, updated_at_ms, attachments_json, target_bot_ids_json, account_slot, effort,
                follow_bot_binding
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, 'queued', NULL, ?12, ?12, ?13, ?14, ?15, ?16, ?17)",
            params![
                item.queue_id,
                item.workspace_id,
                item.thread_id,
                item.claim_token,
                item.prompt,
                item.bot_id,
                item.channel,
                item.provider,
                item.model_id,
                item.assist_json,
                i64::from(item.auto_speak),
                item.created_at_ms as i64,
                item.attachments_json,
                serde_json::to_string(&item.target_bot_ids)?,
                item.account_slot,
                item.effort,
                i64::from(item.follow_bot_binding)
            ],
        )?;
        self.get_queue_item(&item.queue_id)?
            .ok_or_else(|| KernelStoreError::Sqlite(rusqlite::Error::QueryReturnedNoRows))
    }

    pub fn list_thread_queue(
        &self,
        workspace_id: &str,
        thread_id: &str,
    ) -> Result<Vec<StoredQueueItem>, KernelStoreError> {
        let mut stmt = self.conn.prepare(
            "SELECT queue_id, workspace_id, thread_id, claim_token, prompt, bot_id, channel,
                    provider, model_id, assist_json, auto_speak, status, dispatched_message_id,
                    created_at_ms, updated_at_ms, attachments_json,
                        target_bot_ids_json, account_slot, effort, follow_bot_binding
             FROM thread_queues
             WHERE workspace_id = ?1 AND thread_id = ?2
               AND status IN ('queued', 'claimed', 'paused_after_crash')
             ORDER BY created_at_ms ASC, queue_id ASC",
        )?;
        let rows = stmt
            .query_map(params![workspace_id, thread_id], map_stored_queue_item)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn get_queue_item(
        &self,
        queue_id: &str,
    ) -> Result<Option<StoredQueueItem>, KernelStoreError> {
        self.conn
            .query_row(
                "SELECT queue_id, workspace_id, thread_id, claim_token, prompt, bot_id, channel,
                        provider, model_id, assist_json, auto_speak, status, dispatched_message_id,
                        created_at_ms, updated_at_ms, attachments_json,
                        target_bot_ids_json, account_slot, effort, follow_bot_binding
                 FROM thread_queues WHERE queue_id = ?1",
                params![queue_id],
                map_stored_queue_item,
            )
            .optional()
            .map_err(Into::into)
    }

    pub fn cancel_queue_item(
        &mut self,
        workspace_id: &str,
        thread_id: &str,
        queue_id: &str,
        now_ms: u64,
    ) -> Result<bool, KernelStoreError> {
        let changed = self.conn.execute(
            "UPDATE thread_queues SET status = 'cancelled', updated_at_ms = ?1
             WHERE workspace_id = ?2 AND thread_id = ?3 AND queue_id = ?4
               AND status IN ('queued', 'paused_after_crash')",
            params![now_ms as i64, workspace_id, thread_id, queue_id],
        )?;
        Ok(changed > 0)
    }

    pub fn claim_queue_item_by_id(
        &mut self,
        workspace_id: &str,
        thread_id: &str,
        queue_id: &str,
        now_ms: u64,
    ) -> Result<Option<StoredQueueItem>, KernelStoreError> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let changed = tx.execute(
            "UPDATE thread_queues SET status = 'claimed', updated_at_ms = ?1
             WHERE workspace_id = ?2 AND thread_id = ?3 AND queue_id = ?4
               AND status IN ('queued', 'paused_after_crash')",
            params![now_ms as i64, workspace_id, thread_id, queue_id],
        )?;
        if changed == 0 {
            return Ok(None);
        }
        let item = tx
            .query_row(
                "SELECT queue_id, workspace_id, thread_id, claim_token, prompt, bot_id, channel,
                        provider, model_id, assist_json, auto_speak, status, dispatched_message_id,
                        created_at_ms, updated_at_ms, attachments_json,
                        target_bot_ids_json, account_slot, effort, follow_bot_binding
                 FROM thread_queues WHERE queue_id = ?1",
                params![queue_id],
                map_stored_queue_item,
            )
            .optional()?;
        tx.commit()?;
        Ok(item)
    }

    // CRASH-RECOVERY: a claimed item goes back to the queue only when nothing was written for it, so a refused prompt can be retried but never sent twice.
    pub fn release_unsent_queue_item(
        &mut self,
        queue_id: &str,
        now_ms: u64,
    ) -> Result<bool, KernelStoreError> {
        let changed = self.conn.execute(
            "UPDATE thread_queues SET status = 'queued', updated_at_ms = ?1
             WHERE queue_id = ?2 AND status = 'claimed'
               AND NOT EXISTS (
                   SELECT 1 FROM messages WHERE messages.claim_token = thread_queues.claim_token
               )",
            params![now_ms as i64, queue_id],
        )?;
        Ok(changed > 0)
    }

    pub fn mark_queue_item_completed(
        &mut self,
        queue_id: &str,
        dispatched_message_id: &str,
        now_ms: u64,
    ) -> Result<(), KernelStoreError> {
        self.conn.execute(
            "UPDATE thread_queues
             SET status = 'completed', dispatched_message_id = ?1, updated_at_ms = ?2
             WHERE queue_id = ?3",
            params![dispatched_message_id, now_ms as i64, queue_id],
        )?;
        Ok(())
    }

    pub fn recover_persisted_queues(
        &mut self,
        now_ms: u64,
    ) -> Result<QueueRecoveryReport, KernelStoreError> {
        // CRASH-RECOVERY: reconcile claimed queue items against persisted assistant messages; never auto-re-run LLM.
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let claimed_rows: Vec<(String, String, Option<String>)> = {
            let mut stmt = tx.prepare(
                "SELECT queue_id, claim_token, dispatched_message_id
                 FROM thread_queues WHERE status = 'claimed' ORDER BY created_at_ms ASC",
            )?;
            let rows = stmt
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
                .collect::<Result<Vec<_>, _>>()?;
            rows
        };
        let mut report = QueueRecoveryReport::default();
        for (queue_id, claim_token, dispatched_msg_id) in claimed_rows {
            let exists_by_token: bool = tx.query_row(
                "SELECT EXISTS(
                    SELECT 1 FROM messages WHERE claim_token = ?1 AND role = 'assistant'
                 )",
                params![claim_token],
                |r| r.get(0),
            )?;
            let exists_by_msg_id = if let Some(ref mid) = dispatched_msg_id {
                tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM messages WHERE message_id = ?1)",
                    params![mid],
                    |r| r.get(0),
                )?
            } else {
                false
            };
            if exists_by_token || exists_by_msg_id {
                tx.execute(
                    "UPDATE thread_queues SET status = 'completed', updated_at_ms = ?1 WHERE queue_id = ?2",
                    params![now_ms as i64, queue_id],
                )?;
                report.completed_from_history.push(queue_id);
            } else {
                tx.execute(
                    "UPDATE thread_queues SET status = 'paused_after_crash', updated_at_ms = ?1 WHERE queue_id = ?2",
                    params![now_ms as i64, queue_id],
                )?;
                report.paused_after_crash.push(queue_id);
            }
        }
        let pending_queued: i64 = tx.query_row(
            "SELECT COUNT(*) FROM thread_queues WHERE status = 'queued'",
            [],
            |r| r.get(0),
        )?;
        report.pending_queued = pending_queued.max(0) as usize;
        tx.commit()?;
        Ok(report)
    }

    pub fn verify_egress_chain(&self) -> Result<u64, KernelStoreError> {
        let mut stmt = self.conn.prepare(
            "SELECT seq, sink, host, payload_bytes, payload_sha256, prev_receipt_sha256, receipt_sha256
             FROM egress_receipts ORDER BY seq ASC",
        )?;
        let rows = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, i64>(0)? as u64,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, i64>(3)? as usize,
                    r.get::<_, String>(4)?,
                    r.get::<_, String>(5)?,
                    r.get::<_, String>(6)?,
                ))
            })?
            .collect::<Result<Vec<_>, _>>()?;

        let mut expected_seq = 1u64;
        let mut expected_prev = String::new();
        for (seq, sink, host, payload_bytes, payload_sha256, prev_sha, receipt_sha) in rows {
            if seq != expected_seq || prev_sha != expected_prev {
                return Err(KernelStoreError::EgressChainTampered { seq });
            }
            let canonical =
                format!("{seq}|{sink}|{host}|{payload_bytes}|{payload_sha256}|{prev_sha}");
            if sha256_hex(canonical.as_bytes()) != receipt_sha {
                return Err(KernelStoreError::EgressChainTampered { seq });
            }
            expected_prev = receipt_sha;
            expected_seq += 1;
        }
        Ok(expected_seq - 1)
    }

    fn transition_simple(
        &mut self,
        id: &ActionId,
        expected_from: ActionState,
        to: ActionState,
        event_type: &str,
        note: Option<&str>,
        now_ms: u64,
    ) -> Result<KernelEventRecord, KernelStoreError> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let row: Option<(String, String)> = tx
            .query_row(
                "SELECT task_id, state FROM action_intents WHERE action_id = ?1",
                params![id.as_str()],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let Some((task_id, state_str)) = row else {
            return Err(IntentTransitionError::UnknownActionId.into());
        };
        let state = parse_state(&state_str);
        if state != expected_from {
            return Err(IntentTransitionError::InvalidTransition { from: state, to }.into());
        }
        tx.execute(
            "UPDATE action_intents SET state = ?1, note = COALESCE(?2, note), updated_at_ms = ?3 WHERE action_id = ?4",
            params![state_name(to), note, now_ms as i64, id.as_str()],
        )?;
        let ev = insert_event_in_tx(&tx, event_type, &task_id, Some(id.as_str()), "{}", now_ms)?;
        tx.commit()?;
        Ok(ev)
    }
}

fn ensure_private_db_file(path: &Path) -> Result<(), KernelStoreError> {
    if path == Path::new(":memory:") {
        return Ok(());
    }
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            let _ = fs::create_dir_all(parent);
        }
    }
    // OS-INVARIANT: enforce 0600 permissions before SQLite enables WAL mode.
    #[cfg(unix)]
    {
        if !path.exists() {
            let _ = OpenOptions::new()
                .create(true)
                .write(true)
                .truncate(false)
                .mode(0o600)
                .open(path);
        }
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
    }
    Ok(())
}

fn map_stored_context_checkpoint(
    r: &rusqlite::Row<'_>,
) -> Result<StoredContextCheckpoint, rusqlite::Error> {
    Ok(StoredContextCheckpoint {
        checkpoint_id: r.get(0)?,
        workspace_id: r.get(1)?,
        thread_id: r.get(2)?,
        target_thread_id: r.get(3)?,
        consumed: r.get::<_, i64>(4)? != 0,
        reason: r.get(5)?,
        checkpoint_json: r.get(6)?,
        created_at_ms: r.get::<_, i64>(7)? as u64,
    })
}

fn migrate_outbox_lanes(conn: &Connection) -> Result<(), rusqlite::Error> {
    let mut stmt = conn.prepare("PRAGMA table_info(outbox);")?;
    let cols: Vec<String> = stmt
        .query_map([], |r| r.get(1))?
        .collect::<Result<Vec<_>, _>>()?;
    if !cols.iter().any(|c| c == "lane") {
        conn.execute(
            "ALTER TABLE outbox ADD COLUMN lane TEXT NOT NULL DEFAULT 'side_effect'",
            [],
        )?;
    }
    if !cols.iter().any(|c| c == "priority") {
        conn.execute(
            "ALTER TABLE outbox ADD COLUMN priority INTEGER NOT NULL DEFAULT 1",
            [],
        )?;
    }
    Ok(())
}

fn migrate_egress_receipts_policy(conn: &Connection) -> Result<(), rusqlite::Error> {
    let mut stmt = conn.prepare("PRAGMA table_info(egress_receipts);")?;
    let cols: Vec<String> = stmt
        .query_map([], |r| r.get(1))?
        .collect::<Result<Vec<_>, _>>()?;
    if !cols.iter().any(|c| c == "policy_mode") {
        conn.execute(
            "ALTER TABLE egress_receipts ADD COLUMN policy_mode TEXT NOT NULL DEFAULT 'subscription_only'",
            [],
        )?;
    }
    Ok(())
}

fn migrate_routing_columns(conn: &Connection) -> Result<(), rusqlite::Error> {
    let mut t_stmt = conn.prepare("PRAGMA table_info(threads);")?;
    let t_cols: Vec<String> = t_stmt
        .query_map([], |r| r.get(1))?
        .collect::<Result<Vec<_>, _>>()?;
    for (name, ddl) in [
        (
            "has_explicit_owner",
            "ALTER TABLE threads ADD COLUMN has_explicit_owner INTEGER NOT NULL DEFAULT 0",
        ),
        (
            "group_mode",
            "ALTER TABLE threads ADD COLUMN group_mode TEXT NOT NULL DEFAULT 'mentions'",
        ),
        (
            "bot_hops_total",
            "ALTER TABLE threads ADD COLUMN bot_hops_total INTEGER NOT NULL DEFAULT 0",
        ),
        (
            "pair_hops_json",
            "ALTER TABLE threads ADD COLUMN pair_hops_json TEXT NOT NULL DEFAULT '{}'",
        ),
    ] {
        if !t_cols.iter().any(|c| c == name) {
            conn.execute(ddl, [])?;
        }
    }

    let mut m_stmt = conn.prepare("PRAGMA table_info(messages);")?;
    let m_cols: Vec<String> = m_stmt
        .query_map([], |r| r.get(1))?
        .collect::<Result<Vec<_>, _>>()?;
    for (name, ddl) in [
        (
            "execution_mode",
            "ALTER TABLE messages ADD COLUMN execution_mode TEXT NOT NULL DEFAULT 'plan'",
        ),
        (
            "read_only_forced",
            "ALTER TABLE messages ADD COLUMN read_only_forced INTEGER NOT NULL DEFAULT 0",
        ),
        (
            "reply_to_message_id",
            "ALTER TABLE messages ADD COLUMN reply_to_message_id TEXT",
        ),
        (
            "question_id",
            "ALTER TABLE messages ADD COLUMN question_id TEXT",
        ),
        (
            "quoted_question_snapshot",
            "ALTER TABLE messages ADD COLUMN quoted_question_snapshot TEXT",
        ),
        (
            "selected_choice",
            "ALTER TABLE messages ADD COLUMN selected_choice TEXT",
        ),
        (
            "bot_source",
            "ALTER TABLE messages ADD COLUMN bot_source TEXT",
        ),
        ("provider", "ALTER TABLE messages ADD COLUMN provider TEXT"),
        (
            "account_label",
            "ALTER TABLE messages ADD COLUMN account_label TEXT",
        ),
    ] {
        if !m_cols.iter().any(|c| c == name) {
            conn.execute(ddl, [])?;
        }
    }
    let mut q_stmt = conn.prepare("PRAGMA table_info(thread_queues);")?;
    let q_cols: Vec<String> = q_stmt
        .query_map([], |r| r.get(1))?
        .collect::<Result<Vec<_>, _>>()?;
    for (name, ddl) in [
        (
            "attachments_json",
            "ALTER TABLE thread_queues ADD COLUMN attachments_json TEXT NOT NULL DEFAULT '[]'",
        ),
        (
            "target_bot_ids_json",
            "ALTER TABLE thread_queues ADD COLUMN target_bot_ids_json TEXT NOT NULL DEFAULT '[]'",
        ),
        (
            "account_slot",
            "ALTER TABLE thread_queues ADD COLUMN account_slot TEXT",
        ),
        ("effort", "ALTER TABLE thread_queues ADD COLUMN effort TEXT"),
        (
            "follow_bot_binding",
            "ALTER TABLE thread_queues ADD COLUMN follow_bot_binding INTEGER NOT NULL DEFAULT 0",
        ),
    ] {
        if !q_cols.iter().any(|c| c == name) {
            conn.execute(ddl, [])?;
        }
    }
    Ok(())
}

fn insert_event_in_tx(
    tx: &rusqlite::Transaction<'_>,
    event_type: &str,
    task_id: &str,
    action_id: Option<&str>,
    payload_json: &str,
    created_at_ms: u64,
) -> Result<KernelEventRecord, rusqlite::Error> {
    tx.execute(
        "INSERT INTO events (event_type, task_id, action_id, payload_json, created_at_ms)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            event_type,
            task_id,
            action_id,
            payload_json,
            created_at_ms as i64
        ],
    )?;
    let seq = tx.last_insert_rowid() as u64;
    Ok(KernelEventRecord {
        seq,
        event_type: event_type.to_string(),
        task_id: task_id.to_string(),
        action_id: action_id.map(str::to_string),
        payload_json: payload_json.to_string(),
        created_at_ms,
    })
}

fn state_name(s: ActionState) -> &'static str {
    match s {
        ActionState::Proposed => "Proposed",
        ActionState::Authorized => "Authorized",
        ActionState::Prepared => "Prepared",
        ActionState::Dispatching => "Dispatching",
        ActionState::Dispatched => "Dispatched",
        ActionState::Verified => "Verified",
        ActionState::Failed => "Failed",
        ActionState::Unknown => "Unknown",
        ActionState::Unresolved => "Unresolved",
    }
}

fn migrate_permission_mode_column(conn: &Connection) -> Result<(), rusqlite::Error> {
    let mut t_stmt = conn.prepare("PRAGMA table_info(threads);")?;
    let t_cols: Vec<String> = t_stmt
        .query_map([], |r| r.get(1))?
        .collect::<Result<Vec<_>, _>>()?;
    if !t_cols.iter().any(|c| c == "permission_mode") {
        conn.execute(
            "ALTER TABLE threads ADD COLUMN permission_mode TEXT NOT NULL DEFAULT 'auto'",
            [],
        )?;
    }
    Ok(())
}

fn map_stored_thread(r: &rusqlite::Row<'_>) -> Result<StoredThread, rusqlite::Error> {
    Ok(StoredThread {
        thread_id: r.get(0)?,
        workspace_id: r.get(1)?,
        channel_kind: r.get(2)?,
        title: r.get(3)?,
        active_bot_id: r.get(4)?,
        has_explicit_owner: r.get::<_, i64>(5)? != 0,
        write_granted_json: r.get(6)?,
        group_mode: r.get(7)?,
        permission_mode: r.get(8)?,
        bot_hops_total: r.get::<_, i64>(9)? as u32,
        pair_hops_json: r.get(10)?,
        pinned: r.get::<_, i64>(11)? != 0,
        archived: r.get::<_, i64>(12)? != 0,
        upstream_session_json: r.get(13)?,
        forked_from_thread_id: r.get(14)?,
        forked_from_message_id: r.get(15)?,
        created_at_ms: r.get::<_, i64>(16)? as u64,
        updated_at_ms: r.get::<_, i64>(17)? as u64,
    })
}

fn map_stored_approval_ticket(
    r: &rusqlite::Row<'_>,
) -> Result<StoredApprovalTicket, rusqlite::Error> {
    Ok(StoredApprovalTicket {
        approval_id: r.get(0)?,
        workspace_id: r.get(1)?,
        thread_id: r.get(2)?,
        bot_id: r.get(3)?,
        tool_name: r.get(4)?,
        summary: r.get(5)?,
        payload_json: r.get(6)?,
        payload_sha256: r.get(7)?,
        status: r.get(8)?,
        created_at_ms: r.get::<_, i64>(9)? as u64,
        expires_at_ms: r.get::<_, i64>(10)? as u64,
        decided_at_ms: r.get::<_, Option<i64>>(11)?.map(|v| v as u64),
        decision_reason: r.get(12)?,
    })
}

fn map_stored_governed_skill(
    r: &rusqlite::Row<'_>,
) -> Result<StoredGovernedSkill, rusqlite::Error> {
    Ok(StoredGovernedSkill {
        workspace_id: r.get(0)?,
        skill_id: r.get(1)?,
        title: r.get(2)?,
        applies_to_json: r.get(3)?,
        requires_tools_json: r.get(4)?,
        body: r.get(5)?,
        body_sha256: r.get(6)?,
        referenced_in_index: r.get::<_, i64>(7)? != 0,
        status: r.get(8)?,
        source_path: r.get(9)?,
        approved_body_sha256: r.get(10)?,
        created_at_ms: r.get::<_, i64>(11)? as u64,
        updated_at_ms: r.get::<_, i64>(12)? as u64,
    })
}

fn map_stored_governed_method_pack(
    r: &rusqlite::Row<'_>,
) -> Result<StoredGovernedMethodPack, rusqlite::Error> {
    Ok(StoredGovernedMethodPack {
        workspace_id: r.get(0)?,
        pack_id: r.get(1)?,
        pack_json: r.get(2)?,
        body_sha256: r.get(3)?,
        is_builtin: r.get::<_, i64>(4)? != 0,
        status: r.get(5)?,
        approved_body_sha256: r.get(6)?,
        created_at_ms: r.get::<_, i64>(7)? as u64,
        updated_at_ms: r.get::<_, i64>(8)? as u64,
    })
}

fn map_stored_message(r: &rusqlite::Row<'_>) -> Result<StoredMessage, rusqlite::Error> {
    Ok(StoredMessage {
        seq: r.get::<_, i64>(0)? as u64,
        message_id: r.get(1)?,
        workspace_id: r.get(2)?,
        thread_id: r.get(3)?,
        role: r.get(4)?,
        bot_id: r.get(5)?,
        bot_name: r.get(6)?,
        content: r.get(7)?,
        channel: r.get(8)?,
        attachments_json: r.get(9)?,
        model_requested: r.get(10)?,
        model_confirmed: r.get(11)?,
        effort_requested: r.get(12)?,
        effort_confirmed: r.get(13)?,
        receipt_confirmation: r.get(14)?,
        route_source: r.get(15)?,
        execution_mode: r.get(16)?,
        read_only_forced: r.get::<_, i64>(17)? != 0,
        reply_to_message_id: r.get(18)?,
        question_id: r.get(28)?,
        quoted_question_snapshot: r.get(29)?,
        selected_choice: r.get(30)?,
        bot_source: r.get(19)?,
        handoff_json: r.get(20)?,
        activity_steps_json: r.get(21)?,
        assist_summary_json: r.get(22)?,
        claim_token: r.get(23)?,
        latency_ms: r.get::<_, i64>(24)? as u64,
        created_at_ms: r.get::<_, i64>(25)? as u64,
        provider: r.get(26)?,
        account_label: r.get(27)?,
    })
}

fn map_stored_queue_item(r: &rusqlite::Row<'_>) -> Result<StoredQueueItem, rusqlite::Error> {
    Ok(StoredQueueItem {
        queue_id: r.get(0)?,
        workspace_id: r.get(1)?,
        thread_id: r.get(2)?,
        claim_token: r.get(3)?,
        prompt: r.get(4)?,
        bot_id: r.get(5)?,
        channel: r.get(6)?,
        provider: r.get(7)?,
        model_id: r.get(8)?,
        assist_json: r.get(9)?,
        auto_speak: r.get::<_, i64>(10)? != 0,
        status: r.get(11)?,
        dispatched_message_id: r.get(12)?,
        created_at_ms: r.get::<_, i64>(13)? as u64,
        updated_at_ms: r.get::<_, i64>(14)? as u64,
        attachments_json: r.get(15)?,
        target_bot_ids: serde_json::from_str(&r.get::<_, String>(16)?).map_err(|e| {
            rusqlite::Error::FromSqlConversionFailure(16, rusqlite::types::Type::Text, Box::new(e))
        })?,
        account_slot: r.get(17)?,
        effort: r.get(18)?,
        follow_bot_binding: r.get::<_, i64>(19)? != 0,
    })
}

fn parse_state(raw: &str) -> ActionState {
    match raw {
        "Proposed" => ActionState::Proposed,
        "Authorized" => ActionState::Authorized,
        "Prepared" => ActionState::Prepared,
        "Dispatching" => ActionState::Dispatching,
        "Dispatched" => ActionState::Dispatched,
        "Verified" => ActionState::Verified,
        "Failed" => ActionState::Failed,
        "Unknown" => ActionState::Unknown,
        _ => ActionState::Unresolved,
    }
}

// RATIONALE: workspace checkpoints must survive a restart. They get their own connection to kernel.sqlite so writing one never waits on, or deadlocks with, the main KernelStore lock that turns and approvals hold.
#[derive(Debug)]
pub struct CheckpointRecords {
    conn: Connection,
}

// CONCURRENCY: at most 2 s of waiting on another writer; a checkpoint that cannot be stored in that time is reported as not restart-proof instead of holding up a turn, the emergency stop or a stop request.
pub const CHECKPOINT_RECORDS_BUSY_MS: u32 = 2000;

impl CheckpointRecords {
    pub fn open(path: &Path) -> Result<Self, KernelStoreError> {
        ensure_private_db_file(path)?;
        let conn = Connection::open(path)?;
        conn.pragma_update(None, "busy_timeout", CHECKPOINT_RECORDS_BUSY_MS)?;
        conn.pragma_update(None, "synchronous", "FULL")?;
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS workspace_checkpoints (
                checkpoint_id TEXT PRIMARY KEY,
                repo_root TEXT NOT NULL,
                record_json TEXT NOT NULL,
                updated_at_ms INTEGER NOT NULL
            );",
        )?;
        Ok(Self { conn })
    }

    pub fn upsert(
        &self,
        checkpoint_id: &str,
        repo_root: &str,
        record_json: &str,
        now_ms: u64,
    ) -> Result<(), KernelStoreError> {
        self.conn.execute(
            "INSERT INTO workspace_checkpoints (checkpoint_id, repo_root, record_json, updated_at_ms)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(checkpoint_id) DO UPDATE SET repo_root = excluded.repo_root,
                 record_json = excluded.record_json, updated_at_ms = excluded.updated_at_ms",
            params![checkpoint_id, repo_root, record_json, now_ms as i64],
        )?;
        Ok(())
    }

    // RATIONALE: one transaction, so either every record of the batch is written or none is.
    pub fn upsert_many(
        &mut self,
        rows: &[(String, String, String)],
        now_ms: u64,
    ) -> Result<(), KernelStoreError> {
        let tx = self.conn.transaction()?;
        for (id, repo_root, json) in rows {
            tx.execute(
                "INSERT INTO workspace_checkpoints (checkpoint_id, repo_root, record_json, updated_at_ms)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(checkpoint_id) DO UPDATE SET repo_root = excluded.repo_root,
                     record_json = excluded.record_json, updated_at_ms = excluded.updated_at_ms",
                params![id, repo_root, json, now_ms as i64],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn remove(&self, checkpoint_id: &str) -> Result<(), KernelStoreError> {
        self.conn.execute(
            "DELETE FROM workspace_checkpoints WHERE checkpoint_id = ?1",
            params![checkpoint_id],
        )?;
        Ok(())
    }

    pub fn ids(&self) -> Result<Vec<String>, KernelStoreError> {
        let mut stmt = self
            .conn
            .prepare("SELECT checkpoint_id FROM workspace_checkpoints")?;
        let ids = stmt
            .query_map([], |r| r.get::<_, String>(0))?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(ids)
    }

    // RATIONALE: id, record text and when it was last written (broken records expire by that).
    pub fn list(&self) -> Result<Vec<(String, String, u64)>, KernelStoreError> {
        let mut stmt = self.conn.prepare(
            "SELECT checkpoint_id, record_json, updated_at_ms FROM workspace_checkpoints ORDER BY updated_at_ms, checkpoint_id",
        )?;
        let rows = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)?.max(0) as u64,
                ))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }
}
