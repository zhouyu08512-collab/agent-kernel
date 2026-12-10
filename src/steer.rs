use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::{Row, SqlitePool};
use tokio::sync::{mpsc, oneshot, RwLock};
use uuid::Uuid;

use crate::domain::{KernelError, Result};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PendingQueueItem {
    pub id: String,
    pub thread_id: String,
    pub text: String,
    pub attachments: Vec<String>,
    pub position: i64,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum SteerOutcome {
    /// Engine accepted the input into the active turn without killing or restarting the child.
    Steered { delivered_text: String },
    /// Provably NOT delivered (no live turn, refused by engine, channel closed before send).
    /// Caller keeps the item safely queued for the next turn.
    Refused { reason: String },
    /// Delivered over wire, but ack timed out or transport dropped mid-flight.
    /// Caller MUST NOT re-queue to guarantee zero duplicate execution.
    Indeterminate { reason: String },
}

pub struct SteerSignal {
    pub text: String,
    pub ack_tx: oneshot::Sender<Result<()>>,
}

#[derive(Clone, Default)]
pub struct SteerBroker {
    live_turns: Arc<RwLock<HashMap<String, mpsc::Sender<SteerSignal>>>>,
}

fn map_sqlx(err: sqlx::Error) -> KernelError {
    KernelError::StoreError(err.to_string())
}

fn parse_dt(raw: &str) -> Result<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(raw)
        .map(|dt| dt.with_timezone(&Utc))
        .map_err(|e| KernelError::StoreError(format!("invalid datetime '{raw}': {e}")))
}

fn row_to_queue_item(row: &sqlx::sqlite::SqliteRow) -> Result<PendingQueueItem> {
    let att_s: String = row.get("attachments_json");
    let created_s: String = row.get("created_at");
    let updated_s: String = row.get("updated_at");
    let attachments: Vec<String> = serde_json::from_str(&att_s)
        .map_err(|e| KernelError::StoreError(format!("parse attachments: {e}")))?;
    Ok(PendingQueueItem {
        id: row.get("id"),
        thread_id: row.get("thread_id"),
        text: row.get("text"),
        attachments,
        position: row.get("position"),
        created_at: parse_dt(&created_s)?,
        updated_at: parse_dt(&updated_s)?,
    })
}

impl SteerBroker {
    pub fn new() -> Self {
        Self {
            live_turns: Arc::new(RwLock::new(HashMap::new())),
        }
    }

    pub async fn register_turn(&self, thread_id: &str) -> mpsc::Receiver<SteerSignal> {
        let (tx, rx) = mpsc::channel(16);
        let mut guard = self.live_turns.write().await;
        guard.insert(thread_id.to_string(), tx);
        rx
    }

    pub async fn unregister_turn(&self, thread_id: &str) {
        let mut guard = self.live_turns.write().await;
        guard.remove(thread_id);
    }

    pub async fn is_turn_active(&self, thread_id: &str) -> bool {
        let guard = self.live_turns.read().await;
        guard.get(thread_id).is_some_and(|tx| !tx.is_closed())
    }

    pub async fn enqueue(
        &self,
        pool: &SqlitePool,
        thread_id: &str,
        text: &str,
        attachments: Vec<String>,
    ) -> Result<PendingQueueItem> {
        let now_s = Utc::now().to_rfc3339();
        let id = format!("q-{}", &Uuid::new_v4().to_string()[..12]);
        let att_s = serde_json::to_string(&attachments)
            .map_err(|e| KernelError::StoreError(format!("encode attachments: {e}")))?;

        let mut tx = pool.begin().await.map_err(map_sqlx)?;
        let max_pos: i64 = sqlx::query_scalar(
            "SELECT COALESCE(MAX(position), 0) FROM studio_pending_queue WHERE thread_id = ?",
        )
        .bind(thread_id)
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        let pos = max_pos + 1;

        sqlx::query(
            "INSERT INTO studio_pending_queue (id, thread_id, text, attachments_json, position, created_at, updated_at)
             VALUES (?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&id)
        .bind(thread_id)
        .bind(text)
        .bind(&att_s)
        .bind(pos)
        .bind(&now_s)
        .bind(&now_s)
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        tx.commit().await.map_err(map_sqlx)?;

        let row = sqlx::query("SELECT * FROM studio_pending_queue WHERE id = ?")
            .bind(&id)
            .fetch_one(pool)
            .await
            .map_err(map_sqlx)?;
        row_to_queue_item(&row)
    }

    pub async fn list_queue(
        &self,
        pool: &SqlitePool,
        thread_id: &str,
    ) -> Result<Vec<PendingQueueItem>> {
        let rows = sqlx::query(
            "SELECT * FROM studio_pending_queue WHERE thread_id = ? ORDER BY position ASC, created_at ASC",
        )
        .bind(thread_id)
        .fetch_all(pool)
        .await
        .map_err(map_sqlx)?;
        rows.iter().map(row_to_queue_item).collect()
    }

    pub async fn edit_item(
        &self,
        pool: &SqlitePool,
        item_id: &str,
        new_text: &str,
    ) -> Result<PendingQueueItem> {
        let now_s = Utc::now().to_rfc3339();
        let res =
            sqlx::query("UPDATE studio_pending_queue SET text = ?, updated_at = ? WHERE id = ?")
                .bind(new_text)
                .bind(&now_s)
                .bind(item_id)
                .execute(pool)
                .await
                .map_err(map_sqlx)?;
        if res.rows_affected() == 0 {
            return Err(KernelError::NotFound(format!("queue item '{item_id}'")));
        }
        let row = sqlx::query("SELECT * FROM studio_pending_queue WHERE id = ?")
            .bind(item_id)
            .fetch_one(pool)
            .await
            .map_err(map_sqlx)?;
        row_to_queue_item(&row)
    }

    pub async fn delete_item(&self, pool: &SqlitePool, item_id: &str) -> Result<bool> {
        let res = sqlx::query("DELETE FROM studio_pending_queue WHERE id = ?")
            .bind(item_id)
            .execute(pool)
            .await
            .map_err(map_sqlx)?;
        Ok(res.rows_affected() > 0)
    }

    pub async fn reorder_queue(
        &self,
        pool: &SqlitePool,
        thread_id: &str,
        ordered_ids: &[String],
    ) -> Result<Vec<PendingQueueItem>> {
        let mut tx = pool.begin().await.map_err(map_sqlx)?;
        let now_s = Utc::now().to_rfc3339();
        for (idx, item_id) in ordered_ids.iter().enumerate() {
            sqlx::query(
                "UPDATE studio_pending_queue SET position = ?, updated_at = ? WHERE id = ? AND thread_id = ?",
            )
            .bind((idx as i64) + 1)
            .bind(&now_s)
            .bind(item_id)
            .bind(thread_id)
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx)?;
        }
        tx.commit().await.map_err(map_sqlx)?;
        self.list_queue(pool, thread_id).await
    }

    pub async fn pop_next(
        &self,
        pool: &SqlitePool,
        thread_id: &str,
    ) -> Result<Option<PendingQueueItem>> {
        let mut tx = pool.begin().await.map_err(map_sqlx)?;
        let row = sqlx::query(
            "SELECT * FROM studio_pending_queue WHERE thread_id = ? ORDER BY position ASC, created_at ASC LIMIT 1",
        )
        .bind(thread_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        let Some(row) = row else {
            tx.commit().await.map_err(map_sqlx)?;
            return Ok(None);
        };
        let item = row_to_queue_item(&row)?;
        sqlx::query("DELETE FROM studio_pending_queue WHERE id = ?")
            .bind(&item.id)
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx)?;
        tx.commit().await.map_err(map_sqlx)?;
        Ok(Some(item))
    }

    /// Steers a running turn at a safe boundary without sending SIGTERM or killing children.
    pub async fn steer_turn(
        &self,
        pool: &SqlitePool,
        thread_id: &str,
        item_id: Option<&str>,
        raw_text: &str,
        timeout_ms: u64,
    ) -> Result<SteerOutcome> {
        let sender = {
            let guard = self.live_turns.read().await;
            guard.get(thread_id).cloned()
        };
        let Some(tx) = sender else {
            return Ok(SteerOutcome::Refused {
                reason: "no_active_turn".into(),
            });
        };

        let mut delivered_text = raw_text.trim().to_string();
        if delivered_text.is_empty() {
            if let Some(id) = item_id {
                let row = sqlx::query("SELECT text FROM studio_pending_queue WHERE id = ?")
                    .bind(id)
                    .fetch_optional(pool)
                    .await
                    .map_err(map_sqlx)?;
                if let Some(r) = row {
                    delivered_text = r.get("text");
                }
            }
        }
        if delivered_text.is_empty() {
            return Ok(SteerOutcome::Refused {
                reason: "empty_steer_text".into(),
            });
        }

        let (ack_tx, ack_rx) = oneshot::channel();
        if tx
            .send(SteerSignal {
                text: delivered_text.clone(),
                ack_tx,
            })
            .await
            .is_err()
        {
            return Ok(SteerOutcome::Refused {
                reason: "turn_channel_closed".into(),
            });
        }

        match tokio::time::timeout(Duration::from_millis(timeout_ms.max(50)), ack_rx).await {
            Ok(Ok(Ok(()))) => {
                if let Some(id) = item_id {
                    let _ = self.delete_item(pool, id).await;
                }
                Ok(SteerOutcome::Steered { delivered_text })
            }
            Ok(Ok(Err(err))) => Ok(SteerOutcome::Refused {
                reason: err.to_string(),
            }),
            Ok(Err(_dropped)) => {
                if let Some(id) = item_id {
                    let _ = self.delete_item(pool, id).await;
                }
                Ok(SteerOutcome::Indeterminate {
                    reason: "ack_channel_dropped_after_send".into(),
                })
            }
            Err(_elapsed) => {
                if let Some(id) = item_id {
                    let _ = self.delete_item(pool, id).await;
                }
                Ok(SteerOutcome::Indeterminate {
                    reason: "ack_timed_out_after_send".into(),
                })
            }
        }
    }
}
