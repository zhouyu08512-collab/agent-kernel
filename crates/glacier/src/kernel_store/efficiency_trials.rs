use super::{KernelStore, KernelStoreError};
use rusqlite::{params, OptionalExtension, TransactionBehavior};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EfficiencyTrialKey {
    pub workspace_id: String,
    pub task_id: String,
    pub condition_key: String,
    pub round: u32,
    pub is_simulated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredEfficiencyTrial {
    pub key: EfficiencyTrialKey,
    pub payload_json: String,
    pub payload_sha256: String,
    pub original_sha256: String,
    pub outcome: String,
    pub source: String,
    pub created_at_ms: u64,
    pub confirmed_at_ms: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InsertTrialOutcome {
    Inserted,
    Duplicate,
    Conflict,
}

impl KernelStore {
    // CONCURRENCY: insert-or-compare runs in one immediate transaction, so a replayed callback settles once and a different payload is reported, never overwritten.
    // RATIONALE: replays are compared with original_sha256, the first registration, because confirmation rewrites payload_sha256 and must not turn a replay into a conflict.
    pub fn insert_efficiency_trial(
        &mut self,
        row: &StoredEfficiencyTrial,
    ) -> Result<InsertTrialOutcome, KernelStoreError> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let k = &row.key;
        let existing: Option<String> = tx
            .query_row(
                "SELECT original_sha256 FROM efficiency_trials
                 WHERE workspace_id = ?1 AND task_id = ?2 AND condition_key = ?3 AND round = ?4 AND is_simulated = ?5",
                params![k.workspace_id, k.task_id, k.condition_key, k.round, k.is_simulated],
                |r| r.get(0),
            )
            .optional()?;
        let out = match existing {
            Some(sha) if sha == row.original_sha256 => InsertTrialOutcome::Duplicate,
            Some(_) => InsertTrialOutcome::Conflict,
            None => {
                tx.execute(
                    "INSERT INTO efficiency_trials
                     (workspace_id, task_id, condition_key, round, is_simulated, payload_json, payload_sha256, original_sha256, outcome, source, created_at_ms, confirmed_at_ms)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
                    params![
                        k.workspace_id,
                        k.task_id,
                        k.condition_key,
                        k.round,
                        k.is_simulated,
                        row.payload_json,
                        row.payload_sha256,
                        row.original_sha256,
                        row.outcome,
                        row.source,
                        row.created_at_ms as i64,
                        row.confirmed_at_ms.map(|v| v as i64)
                    ],
                )?;
                InsertTrialOutcome::Inserted
            }
        };
        tx.commit()?;
        Ok(out)
    }

    pub fn get_efficiency_trial(
        &self,
        k: &EfficiencyTrialKey,
    ) -> Result<Option<StoredEfficiencyTrial>, KernelStoreError> {
        Ok(self
            .conn
            .query_row(
                "SELECT workspace_id, task_id, condition_key, round, is_simulated, payload_json, payload_sha256, original_sha256, outcome, source, created_at_ms, confirmed_at_ms
                 FROM efficiency_trials
                 WHERE workspace_id = ?1 AND task_id = ?2 AND condition_key = ?3 AND round = ?4 AND is_simulated = ?5",
                params![k.workspace_id, k.task_id, k.condition_key, k.round, k.is_simulated],
                row_to_trial,
            )
            .optional()?)
    }

    // Security invariant: only an unverified trial can be confirmed, and only once; the trigger enforces it even if this guard is bypassed.
    pub fn confirm_efficiency_trial(
        &mut self,
        k: &EfficiencyTrialKey,
        payload_json: &str,
        payload_sha256: &str,
        outcome: &str,
        now_ms: u64,
    ) -> Result<bool, KernelStoreError> {
        let changed = self.conn.execute(
            "UPDATE efficiency_trials SET payload_json = ?6, payload_sha256 = ?7, outcome = ?8, confirmed_at_ms = ?9
             WHERE workspace_id = ?1 AND task_id = ?2 AND condition_key = ?3 AND round = ?4 AND is_simulated = ?5
               AND outcome = 'unverified' AND confirmed_at_ms IS NULL",
            params![
                k.workspace_id,
                k.task_id,
                k.condition_key,
                k.round,
                k.is_simulated,
                payload_json,
                payload_sha256,
                outcome,
                now_ms as i64
            ],
        )?;
        Ok(changed == 1)
    }

    pub fn list_efficiency_trials(
        &self,
        workspace_id: &str,
        is_simulated: bool,
    ) -> Result<Vec<StoredEfficiencyTrial>, KernelStoreError> {
        let mut stmt = self.conn.prepare(
            "SELECT workspace_id, task_id, condition_key, round, is_simulated, payload_json, payload_sha256, original_sha256, outcome, source, created_at_ms, confirmed_at_ms
             FROM efficiency_trials WHERE workspace_id = ?1 AND is_simulated = ?2
             ORDER BY created_at_ms ASC, task_id ASC, condition_key ASC, round ASC",
        )?;
        let rows = stmt
            .query_map(params![workspace_id, is_simulated], row_to_trial)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }
}

fn row_to_trial(r: &rusqlite::Row<'_>) -> Result<StoredEfficiencyTrial, rusqlite::Error> {
    Ok(StoredEfficiencyTrial {
        key: EfficiencyTrialKey {
            workspace_id: r.get(0)?,
            task_id: r.get(1)?,
            condition_key: r.get(2)?,
            round: r.get(3)?,
            is_simulated: r.get(4)?,
        },
        payload_json: r.get(5)?,
        payload_sha256: r.get(6)?,
        original_sha256: r.get(7)?,
        outcome: r.get(8)?,
        source: r.get(9)?,
        created_at_ms: r.get::<_, i64>(10)? as u64,
        confirmed_at_ms: r.get::<_, Option<i64>>(11)?.map(|v| v as u64),
    })
}
