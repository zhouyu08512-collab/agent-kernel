use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use serde::{Deserialize, Serialize};
use sqlx::postgres::PgRow;
use sqlx::sqlite::SqliteRow;
use sqlx::types::Json;
use sqlx::Row;

use crate::domain::{DistilledUnverified, KernelError, ModelTier, Result, TaskPriority, WipKind};
use crate::quota_sync::{effective_remaining_pct, LiveQuotaTruth};
use crate::store::postgres::PgStore;
use crate::store::sqlite::SqliteStore;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "class", rename_all = "snake_case")]
pub enum SlotClass {
    Subscription { min_jitter_ms: u64 },
    ApiPayg,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "health", rename_all = "snake_case")]
pub enum SlotHealth {
    Healthy,
    CoolingDown {
        resume_at: DateTime<Utc>,
        reason: String,
    },
    Exhausted {
        reason: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProviderSlot {
    pub slot_id: String,
    pub vendor: String,
    pub model_tier: ModelTier,
    pub slot_class: SlotClass,
    pub adapter_program: String,
    pub adapter_args: Vec<String>,
    pub profile_dir: Option<String>,
    pub context_window_tokens: u64,
    pub capabilities: Vec<String>,
    pub max_concurrency: u32,
    pub priority_reserve_pct: u8,
    pub soft_window_hours: u32,
    pub soft_window_max_tokens: u64,
    pub tokens_used_in_window: u64,
    pub window_started_at: DateTime<Utc>,
    pub health_state: SlotHealth,
    pub last_used_task_id: Option<String>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QuotaReservation {
    pub reservation_id: String,
    pub slot_id: String,
    pub task_id: String,
    pub subtask_id: String,
    pub lease_epoch: i64,
    pub priority: TaskPriority,
    pub estimated_tokens: u64,
    pub actual_tokens: u64,
    pub cached_tokens: u64,
    pub status: String,
    pub expires_at: DateTime<Utc>,
    pub created_at: DateTime<Utc>,
    pub settled_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SlotSnapshot {
    pub slot: ProviderSlot,
    pub active_reservations: u32,
    pub active_reserved_tokens: u64,
    pub effective_health: SlotHealth,
    pub headroom_pct: u8,
    #[serde(default)]
    pub live_quota: Option<LiveQuotaTruth>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HandoffAuditRecord {
    pub id: String,
    pub task_id: String,
    pub subtask_id: String,
    pub handoff_no: usize,
    pub from_slot_id: String,
    pub to_slot_id: Option<String>,
    pub wip_kind: WipKind,
    pub base_sha: String,
    pub wip_ref: String,
    pub wip_sha: String,
    pub reason: String,
    pub deterministic_facts: serde_json::Value,
    pub distilled_summary: Option<DistilledUnverified>,
    pub raw_log_path: Option<String>,
    pub created_at: DateTime<Utc>,
}

#[async_trait]
pub trait QuotaLedger: Send + Sync {
    async fn upsert_slot(&self, slot: &ProviderSlot) -> Result<()>;
    /// Hot-syncs config/limit fields without overwriting runtime usage counters or cooldown state.
    async fn sync_slot_config(&self, slot: &ProviderSlot) -> Result<()>;
    async fn get_slot(&self, slot_id: &str) -> Result<ProviderSlot>;
    async fn list_slot_snapshots(&self) -> Result<Vec<SlotSnapshot>>;
    async fn upsert_live_quota(&self, truth: &LiveQuotaTruth) -> Result<()>;
    async fn get_live_quota(&self, slot_id: &str) -> Result<Option<LiveQuotaTruth>>;

    #[allow(clippy::too_many_arguments)]
    async fn reserve_slot(
        &self,
        slot_id: &str,
        task_id: &str,
        subtask_id: &str,
        lease_epoch: i64,
        priority: TaskPriority,
        estimated_tokens: u64,
        initial_ttl_secs: i64,
    ) -> Result<QuotaReservation>;

    async fn renew_reservation(
        &self,
        reservation_id: &str,
        extend_ttl_secs: i64,
    ) -> Result<DateTime<Utc>>;

    async fn settle_reservation(
        &self,
        reservation_id: &str,
        actual_tokens: u64,
        cached_tokens: u64,
        completed_ok: bool,
    ) -> Result<()>;

    async fn mark_slot_cooling_down(
        &self,
        slot_id: &str,
        resume_at: DateTime<Utc>,
        reason: &str,
    ) -> Result<()>;

    async fn mark_slot_exhausted(&self, slot_id: &str, reason: &str) -> Result<()>;

    async fn record_handoff_audit(&self, rec: &HandoffAuditRecord) -> Result<()>;

    async fn list_handoff_audits(
        &self,
        task_id: &str,
        subtask_id: &str,
    ) -> Result<Vec<HandoffAuditRecord>>;
}

fn map_sqlx(err: sqlx::Error) -> KernelError {
    KernelError::StoreError(err.to_string())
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

fn compute_headroom_pct(max_tokens: u64, used_and_reserved: u64) -> u8 {
    if max_tokens == 0 {
        return 0;
    }
    let rem = max_tokens.saturating_sub(used_and_reserved);
    ((rem.saturating_mul(100)) / max_tokens).min(100) as u8
}

fn row_to_sqlite_slot(row: &SqliteRow) -> Result<ProviderSlot> {
    let tier_s: String = row.get("model_tier");
    let class_s: String = row.get("slot_class_json");
    let args_s: String = row.get("adapter_args_json");
    let caps_s: String = row.get("capabilities_json");
    let health_s: String = row.get("health_state_json");
    let win_s: String = row.get("window_started_at");
    let upd_s: String = row.get("updated_at");
    Ok(ProviderSlot {
        slot_id: row.get("slot_id"),
        vendor: row.get("vendor"),
        model_tier: ModelTier::from_str_checked(&tier_s)?,
        slot_class: parse_json(&class_s)?,
        adapter_program: row.get("adapter_program"),
        adapter_args: parse_json(&args_s)?,
        profile_dir: row.get("profile_dir"),
        context_window_tokens: row.get::<i64, _>("context_window_tokens").max(0) as u64,
        capabilities: parse_json(&caps_s)?,
        max_concurrency: row.get::<i64, _>("max_concurrency").max(0) as u32,
        priority_reserve_pct: row.get::<i64, _>("priority_reserve_pct").clamp(0, 100) as u8,
        soft_window_hours: row.get::<i64, _>("soft_window_hours").max(1) as u32,
        soft_window_max_tokens: row.get::<i64, _>("soft_window_max_tokens").max(0) as u64,
        tokens_used_in_window: row.get::<i64, _>("tokens_used_in_window").max(0) as u64,
        window_started_at: parse_dt(&win_s)?,
        health_state: parse_json(&health_s)?,
        last_used_task_id: row.get("last_used_task_id"),
        updated_at: parse_dt(&upd_s)?,
    })
}

fn row_to_sqlite_handoff(row: &SqliteRow) -> Result<HandoffAuditRecord> {
    let wip_s: String = row.get("wip_kind");
    let facts_s: String = row.get("deterministic_facts_json");
    let dist_s: Option<String> = row.get("distilled_summary_json");
    let created_s: String = row.get("created_at");
    Ok(HandoffAuditRecord {
        id: row.get("id"),
        task_id: row.get("task_id"),
        subtask_id: row.get("subtask_id"),
        handoff_no: row.get::<i64, _>("handoff_no").max(0) as usize,
        from_slot_id: row.get("from_slot_id"),
        to_slot_id: row.get("to_slot_id"),
        wip_kind: WipKind::from_str_checked(&wip_s)?,
        base_sha: row.get("base_sha"),
        wip_ref: row.get("wip_ref"),
        wip_sha: row.get("wip_sha"),
        reason: row.get("reason"),
        deterministic_facts: parse_json(&facts_s)?,
        distilled_summary: dist_s.as_deref().map(parse_json).transpose()?,
        raw_log_path: row.get("raw_log_path"),
        created_at: parse_dt(&created_s)?,
    })
}

fn row_to_sqlite_live_quota(row: &SqliteRow) -> Result<LiveQuotaTruth> {
    let p_res: Option<String> = row.get("primary_resets_at");
    let s_res: Option<String> = row.get("secondary_resets_at");
    let sync_s: String = row.get("synced_at");
    let unlim_i: i64 = row.get("credits_unlimited");
    Ok(LiveQuotaTruth {
        slot_id: row.get("slot_id"),
        source: row.get("source"),
        primary_remaining_pct: row
            .get::<Option<i64>, _>("primary_remaining_pct")
            .map(|v| v.clamp(0, 100) as u8),
        primary_resets_at: p_res.as_deref().map(parse_dt).transpose()?,
        secondary_remaining_pct: row
            .get::<Option<i64>, _>("secondary_remaining_pct")
            .map(|v| v.clamp(0, 100) as u8),
        secondary_resets_at: s_res.as_deref().map(parse_dt).transpose()?,
        credits_balance: row.get("credits_balance"),
        credits_unlimited: unlim_i != 0,
        synced_at: parse_dt(&sync_s)?,
        raw_note: row.get("raw_note"),
    })
}

#[async_trait]
impl QuotaLedger for SqliteStore {
    async fn upsert_slot(&self, slot: &ProviderSlot) -> Result<()> {
        let now_s = Utc::now().to_rfc3339();
        sqlx::query(
            "INSERT INTO provider_slots (
                slot_id, vendor, model_tier, slot_class_json, adapter_program, adapter_args_json,
                profile_dir, context_window_tokens, capabilities_json, max_concurrency,
                priority_reserve_pct, soft_window_hours, soft_window_max_tokens,
                tokens_used_in_window, window_started_at, health_state_json, last_used_task_id, updated_at
             ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
             ON CONFLICT(slot_id) DO UPDATE SET
                vendor = excluded.vendor,
                model_tier = excluded.model_tier,
                slot_class_json = excluded.slot_class_json,
                adapter_program = excluded.adapter_program,
                adapter_args_json = excluded.adapter_args_json,
                profile_dir = excluded.profile_dir,
                context_window_tokens = excluded.context_window_tokens,
                capabilities_json = excluded.capabilities_json,
                max_concurrency = excluded.max_concurrency,
                priority_reserve_pct = excluded.priority_reserve_pct,
                soft_window_hours = excluded.soft_window_hours,
                soft_window_max_tokens = excluded.soft_window_max_tokens,
                tokens_used_in_window = excluded.tokens_used_in_window,
                window_started_at = excluded.window_started_at,
                health_state_json = excluded.health_state_json,
                last_used_task_id = excluded.last_used_task_id,
                updated_at = excluded.updated_at",
        )
        .bind(&slot.slot_id)
        .bind(&slot.vendor)
        .bind(slot.model_tier.as_str())
        .bind(to_json(&slot.slot_class)?)
        .bind(&slot.adapter_program)
        .bind(to_json(&slot.adapter_args)?)
        .bind(&slot.profile_dir)
        .bind(slot.context_window_tokens as i64)
        .bind(to_json(&slot.capabilities)?)
        .bind(slot.max_concurrency as i64)
        .bind(slot.priority_reserve_pct as i64)
        .bind(slot.soft_window_hours as i64)
        .bind(slot.soft_window_max_tokens as i64)
        .bind(slot.tokens_used_in_window as i64)
        .bind(slot.window_started_at.to_rfc3339())
        .bind(to_json(&slot.health_state)?)
        .bind(&slot.last_used_task_id)
        .bind(&now_s)
        .execute(self.pool())
        .await
        .map_err(map_sqlx)?;
        Ok(())
    }

    async fn sync_slot_config(&self, slot: &ProviderSlot) -> Result<()> {
        let now_s = Utc::now().to_rfc3339();
        sqlx::query(
            "INSERT INTO provider_slots (
                slot_id, vendor, model_tier, slot_class_json, adapter_program, adapter_args_json,
                profile_dir, context_window_tokens, capabilities_json, max_concurrency,
                priority_reserve_pct, soft_window_hours, soft_window_max_tokens,
                tokens_used_in_window, window_started_at, health_state_json, last_used_task_id, updated_at
             ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
             ON CONFLICT(slot_id) DO UPDATE SET
                vendor = excluded.vendor,
                model_tier = excluded.model_tier,
                slot_class_json = excluded.slot_class_json,
                adapter_program = excluded.adapter_program,
                adapter_args_json = excluded.adapter_args_json,
                profile_dir = excluded.profile_dir,
                context_window_tokens = excluded.context_window_tokens,
                capabilities_json = excluded.capabilities_json,
                max_concurrency = excluded.max_concurrency,
                priority_reserve_pct = excluded.priority_reserve_pct,
                soft_window_hours = excluded.soft_window_hours,
                soft_window_max_tokens = excluded.soft_window_max_tokens,
                updated_at = excluded.updated_at",
        )
        .bind(&slot.slot_id)
        .bind(&slot.vendor)
        .bind(slot.model_tier.as_str())
        .bind(to_json(&slot.slot_class)?)
        .bind(&slot.adapter_program)
        .bind(to_json(&slot.adapter_args)?)
        .bind(&slot.profile_dir)
        .bind(slot.context_window_tokens as i64)
        .bind(to_json(&slot.capabilities)?)
        .bind(slot.max_concurrency as i64)
        .bind(slot.priority_reserve_pct as i64)
        .bind(slot.soft_window_hours as i64)
        .bind(slot.soft_window_max_tokens as i64)
        .bind(slot.tokens_used_in_window as i64)
        .bind(slot.window_started_at.to_rfc3339())
        .bind(to_json(&slot.health_state)?)
        .bind(&slot.last_used_task_id)
        .bind(&now_s)
        .execute(self.pool())
        .await
        .map_err(map_sqlx)?;
        Ok(())
    }

    async fn upsert_live_quota(&self, truth: &LiveQuotaTruth) -> Result<()> {
        sqlx::query(
            "INSERT INTO slot_live_quota (
                slot_id, source, primary_remaining_pct, primary_resets_at,
                secondary_remaining_pct, secondary_resets_at,
                credits_balance, credits_unlimited, synced_at, raw_note
             ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
             ON CONFLICT(slot_id) DO UPDATE SET
                source = excluded.source,
                primary_remaining_pct = excluded.primary_remaining_pct,
                primary_resets_at = excluded.primary_resets_at,
                secondary_remaining_pct = excluded.secondary_remaining_pct,
                secondary_resets_at = excluded.secondary_resets_at,
                credits_balance = excluded.credits_balance,
                credits_unlimited = excluded.credits_unlimited,
                synced_at = excluded.synced_at,
                raw_note = excluded.raw_note",
        )
        .bind(&truth.slot_id)
        .bind(&truth.source)
        .bind(truth.primary_remaining_pct.map(i64::from))
        .bind(truth.primary_resets_at.map(|dt| dt.to_rfc3339()))
        .bind(truth.secondary_remaining_pct.map(i64::from))
        .bind(truth.secondary_resets_at.map(|dt| dt.to_rfc3339()))
        .bind(&truth.credits_balance)
        .bind(i64::from(truth.credits_unlimited))
        .bind(truth.synced_at.to_rfc3339())
        .bind(&truth.raw_note)
        .execute(self.pool())
        .await
        .map_err(map_sqlx)?;
        Ok(())
    }

    async fn get_live_quota(&self, slot_id: &str) -> Result<Option<LiveQuotaTruth>> {
        let row = sqlx::query("SELECT * FROM slot_live_quota WHERE slot_id = ?")
            .bind(slot_id)
            .fetch_optional(self.pool())
            .await
            .map_err(map_sqlx)?;
        row.as_ref().map(row_to_sqlite_live_quota).transpose()
    }

    async fn get_slot(&self, slot_id: &str) -> Result<ProviderSlot> {
        let row = sqlx::query("SELECT * FROM provider_slots WHERE slot_id = ?")
            .bind(slot_id)
            .fetch_optional(self.pool())
            .await
            .map_err(map_sqlx)?
            .ok_or_else(|| KernelError::NotFound(format!("provider_slot '{slot_id}'")))?;
        row_to_sqlite_slot(&row)
    }

    async fn list_slot_snapshots(&self) -> Result<Vec<SlotSnapshot>> {
        let now = Utc::now();
        let now_s = now.to_rfc3339();
        let rows = sqlx::query("SELECT * FROM provider_slots ORDER BY slot_id ASC")
            .fetch_all(self.pool())
            .await
            .map_err(map_sqlx)?;

        let mut snapshots = Vec::with_capacity(rows.len());
        for row in rows {
            let slot = row_to_sqlite_slot(&row)?;
            let agg = sqlx::query(
                "SELECT COUNT(*) AS cnt, COALESCE(SUM(estimated_tokens), 0) AS est
                 FROM quota_reservations
                 WHERE slot_id = ? AND status = 'active' AND expires_at > ?",
            )
            .bind(&slot.slot_id)
            .bind(&now_s)
            .fetch_one(self.pool())
            .await
            .map_err(map_sqlx)?;

            let active_reservations = agg.get::<i64, _>("cnt").max(0) as u32;
            let active_reserved_tokens = agg.get::<i64, _>("est").max(0) as u64;
            let effective_health = match &slot.health_state {
                SlotHealth::CoolingDown { resume_at, .. } if *resume_at <= now => {
                    SlotHealth::Healthy
                }
                other => other.clone(),
            };
            let live_quota = self.get_live_quota(&slot.slot_id).await?;
            let headroom_pct = live_quota
                .as_ref()
                .and_then(|t| effective_remaining_pct(t, now))
                .unwrap_or_else(|| {
                    compute_headroom_pct(
                        slot.soft_window_max_tokens,
                        slot.tokens_used_in_window
                            .saturating_add(active_reserved_tokens),
                    )
                });
            snapshots.push(SlotSnapshot {
                slot,
                active_reservations,
                active_reserved_tokens,
                effective_health,
                headroom_pct,
                live_quota,
            });
        }
        Ok(snapshots)
    }

    async fn reserve_slot(
        &self,
        slot_id: &str,
        task_id: &str,
        subtask_id: &str,
        lease_epoch: i64,
        priority: TaskPriority,
        estimated_tokens: u64,
        initial_ttl_secs: i64,
    ) -> Result<QuotaReservation> {
        let mut conn = self.pool().acquire().await.map_err(map_sqlx)?;
        sqlx::query("BEGIN IMMEDIATE")
            .execute(&mut *conn)
            .await
            .map_err(map_sqlx)?;

        let res: Result<QuotaReservation> = async {
            let now = Utc::now();
            let now_s = now.to_rfc3339();

            // Reap expired active reservations first.
            sqlx::query(
                "UPDATE quota_reservations SET status = 'expired'
                 WHERE slot_id = ? AND status = 'active' AND expires_at <= ?",
            )
            .bind(slot_id)
            .bind(&now_s)
            .execute(&mut *conn)
            .await
            .map_err(map_sqlx)?;

            let row = sqlx::query("SELECT * FROM provider_slots WHERE slot_id = ?")
                .bind(slot_id)
                .fetch_optional(&mut *conn)
                .await
                .map_err(map_sqlx)?
                .ok_or_else(|| KernelError::NotFound(format!("provider_slot '{slot_id}'")))?;
            let mut slot = row_to_sqlite_slot(&row)?;

            // Reset sliding window if elapsed.
            if now.signed_duration_since(slot.window_started_at)
                >= ChronoDuration::hours(slot.soft_window_hours as i64)
            {
                slot.tokens_used_in_window = 0;
                slot.window_started_at = now;
                sqlx::query(
                    "UPDATE provider_slots SET tokens_used_in_window = 0, window_started_at = ?, updated_at = ?
                     WHERE slot_id = ?",
                )
                .bind(&now_s)
                .bind(&now_s)
                .bind(slot_id)
                .execute(&mut *conn)
                .await
                .map_err(map_sqlx)?;
            }

            // Recover expired cooldown or reject unhealthy slots.
            match &slot.health_state {
                SlotHealth::Healthy => {}
                SlotHealth::CoolingDown { resume_at, .. } if *resume_at <= now => {
                    let healthy_json = to_json(&SlotHealth::Healthy)?;
                    sqlx::query(
                        "UPDATE provider_slots SET health_state_json = ?, updated_at = ? WHERE slot_id = ?",
                    )
                    .bind(&healthy_json)
                    .bind(&now_s)
                    .bind(slot_id)
                    .execute(&mut *conn)
                    .await
                    .map_err(map_sqlx)?;
                }
                SlotHealth::CoolingDown { resume_at, reason } => {
                    return Err(KernelError::QuotaExhausted(format!(
                        "slot '{slot_id}' cooling down until {resume_at}: {reason}"
                    )));
                }
                SlotHealth::Exhausted { reason } => {
                    return Err(KernelError::QuotaExhausted(format!(
                        "slot '{slot_id}' exhausted: {reason}"
                    )));
                }
            }

            let agg = sqlx::query(
                "SELECT COUNT(*) AS cnt, COALESCE(SUM(estimated_tokens), 0) AS est
                 FROM quota_reservations
                 WHERE slot_id = ? AND status = 'active' AND expires_at > ?",
            )
            .bind(slot_id)
            .bind(&now_s)
            .fetch_one(&mut *conn)
            .await
            .map_err(map_sqlx)?;
            let active_cnt = agg.get::<i64, _>("cnt").max(0) as u32;
            let active_est = agg.get::<i64, _>("est").max(0) as u64;

            if active_cnt >= slot.max_concurrency {
                return Err(KernelError::QuotaExhausted(format!(
                    "slot '{slot_id}' concurrency limit reached ({}/{})",
                    active_cnt, slot.max_concurrency
                )));
            }

            let live_row = sqlx::query("SELECT * FROM slot_live_quota WHERE slot_id = ?")
                .bind(slot_id)
                .fetch_optional(&mut *conn)
                .await
                .map_err(map_sqlx)?;
            let live_pct = live_row
                .as_ref()
                .map(row_to_sqlite_live_quota)
                .transpose()?
                .and_then(|t| effective_remaining_pct(&t, now));

            let projected = slot
                .tokens_used_in_window
                .saturating_add(active_est)
                .saturating_add(estimated_tokens);
            if matches!(slot.slot_class, SlotClass::Subscription { .. }) && live_pct.is_some() {
                let pct = live_pct.unwrap_or(0);
                if pct == 0 {
                    return Err(KernelError::QuotaExhausted(format!(
                        "slot '{slot_id}' upstream live quota exhausted (0%)"
                    )));
                }
                if pct < slot.priority_reserve_pct && priority != TaskPriority::P0Critical {
                    return Err(KernelError::QuotaExhausted(format!(
                        "slot '{slot_id}' upstream live headroom ({pct}%) below P0 reserve ({}%)",
                        slot.priority_reserve_pct
                    )));
                }
            } else {
                if projected > slot.soft_window_max_tokens {
                    return Err(KernelError::QuotaExhausted(format!(
                        "slot '{slot_id}' window tokens exceeded ({projected} > {})",
                        slot.soft_window_max_tokens
                    )));
                }

                let headroom_after = compute_headroom_pct(slot.soft_window_max_tokens, projected);
                if headroom_after < slot.priority_reserve_pct && priority != TaskPriority::P0Critical
                {
                    return Err(KernelError::QuotaExhausted(format!(
                        "slot '{slot_id}' headroom ({headroom_after}%) below P0 reserve ({}%)",
                        slot.priority_reserve_pct
                    )));
                }
            }

            let reservation = QuotaReservation {
                reservation_id: uuid::Uuid::new_v4().to_string(),
                slot_id: slot_id.to_string(),
                task_id: task_id.to_string(),
                subtask_id: subtask_id.to_string(),
                lease_epoch,
                priority,
                estimated_tokens,
                actual_tokens: 0,
                cached_tokens: 0,
                status: "active".to_string(),
                expires_at: now + ChronoDuration::seconds(initial_ttl_secs),
                created_at: now,
                settled_at: None,
            };

            sqlx::query(
                "INSERT INTO quota_reservations (
                    reservation_id, slot_id, task_id, subtask_id, lease_epoch, priority,
                    estimated_tokens, actual_tokens, cached_tokens, status, expires_at, created_at, settled_at
                 ) VALUES (?, ?, ?, ?, ?, ?, ?, 0, 0, 'active', ?, ?, NULL)",
            )
            .bind(&reservation.reservation_id)
            .bind(&reservation.slot_id)
            .bind(&reservation.task_id)
            .bind(&reservation.subtask_id)
            .bind(reservation.lease_epoch)
            .bind(reservation.priority.as_str())
            .bind(reservation.estimated_tokens as i64)
            .bind(reservation.expires_at.to_rfc3339())
            .bind(reservation.created_at.to_rfc3339())
            .execute(&mut *conn)
            .await
            .map_err(map_sqlx)?;

            Ok(reservation)
        }
        .await;

        match res {
            Ok(reservation) => {
                sqlx::query("COMMIT")
                    .execute(&mut *conn)
                    .await
                    .map_err(map_sqlx)?;
                Ok(reservation)
            }
            Err(e) => {
                let _ = sqlx::query("ROLLBACK").execute(&mut *conn).await;
                Err(e)
            }
        }
    }

    async fn renew_reservation(
        &self,
        reservation_id: &str,
        extend_ttl_secs: i64,
    ) -> Result<DateTime<Utc>> {
        let new_exp = Utc::now() + ChronoDuration::seconds(extend_ttl_secs);
        let res = sqlx::query(
            "UPDATE quota_reservations SET expires_at = ?
             WHERE reservation_id = ? AND status = 'active'",
        )
        .bind(new_exp.to_rfc3339())
        .bind(reservation_id)
        .execute(self.pool())
        .await
        .map_err(map_sqlx)?;
        if res.rows_affected() == 0 {
            return Err(KernelError::NotFound(format!(
                "active reservation '{reservation_id}'"
            )));
        }
        Ok(new_exp)
    }

    async fn settle_reservation(
        &self,
        reservation_id: &str,
        actual_tokens: u64,
        cached_tokens: u64,
        completed_ok: bool,
    ) -> Result<()> {
        let mut conn = self.pool().acquire().await.map_err(map_sqlx)?;
        sqlx::query("BEGIN IMMEDIATE")
            .execute(&mut *conn)
            .await
            .map_err(map_sqlx)?;

        let res: Result<()> = async {
            let row = sqlx::query("SELECT * FROM quota_reservations WHERE reservation_id = ?")
                .bind(reservation_id)
                .fetch_optional(&mut *conn)
                .await
                .map_err(map_sqlx)?
                .ok_or_else(|| KernelError::NotFound(format!("reservation '{reservation_id}'")))?;

            let status: String = row.get("status");
            if status == "settled" || status == "released" {
                return Ok(());
            }
            let slot_id: String = row.get("slot_id");
            let task_id: String = row.get("task_id");
            let next_status = if completed_ok { "settled" } else { "released" };
            let now_s = Utc::now().to_rfc3339();

            sqlx::query(
                "UPDATE quota_reservations
                 SET status = ?, actual_tokens = ?, cached_tokens = ?, settled_at = ?
                 WHERE reservation_id = ?",
            )
            .bind(next_status)
            .bind(actual_tokens as i64)
            .bind(cached_tokens as i64)
            .bind(&now_s)
            .bind(reservation_id)
            .execute(&mut *conn)
            .await
            .map_err(map_sqlx)?;

            sqlx::query(
                "UPDATE provider_slots
                 SET tokens_used_in_window = tokens_used_in_window + ?,
                     last_used_task_id = ?,
                     updated_at = ?
                 WHERE slot_id = ?",
            )
            .bind(actual_tokens as i64)
            .bind(&task_id)
            .bind(&now_s)
            .bind(&slot_id)
            .execute(&mut *conn)
            .await
            .map_err(map_sqlx)?;

            Ok(())
        }
        .await;

        match res {
            Ok(()) => {
                sqlx::query("COMMIT")
                    .execute(&mut *conn)
                    .await
                    .map_err(map_sqlx)?;
                Ok(())
            }
            Err(e) => {
                let _ = sqlx::query("ROLLBACK").execute(&mut *conn).await;
                Err(e)
            }
        }
    }

    async fn mark_slot_cooling_down(
        &self,
        slot_id: &str,
        resume_at: DateTime<Utc>,
        reason: &str,
    ) -> Result<()> {
        let health = SlotHealth::CoolingDown {
            resume_at,
            reason: reason.to_string(),
        };
        let res = sqlx::query(
            "UPDATE provider_slots SET health_state_json = ?, updated_at = ? WHERE slot_id = ?",
        )
        .bind(to_json(&health)?)
        .bind(Utc::now().to_rfc3339())
        .bind(slot_id)
        .execute(self.pool())
        .await
        .map_err(map_sqlx)?;
        if res.rows_affected() == 0 {
            return Err(KernelError::NotFound(format!("provider_slot '{slot_id}'")));
        }
        Ok(())
    }

    async fn mark_slot_exhausted(&self, slot_id: &str, reason: &str) -> Result<()> {
        let health = SlotHealth::Exhausted {
            reason: reason.to_string(),
        };
        let res = sqlx::query(
            "UPDATE provider_slots SET health_state_json = ?, updated_at = ? WHERE slot_id = ?",
        )
        .bind(to_json(&health)?)
        .bind(Utc::now().to_rfc3339())
        .bind(slot_id)
        .execute(self.pool())
        .await
        .map_err(map_sqlx)?;
        if res.rows_affected() == 0 {
            return Err(KernelError::NotFound(format!("provider_slot '{slot_id}'")));
        }
        Ok(())
    }

    async fn record_handoff_audit(&self, rec: &HandoffAuditRecord) -> Result<()> {
        sqlx::query(
            "INSERT INTO subtask_handoffs (
                id, task_id, subtask_id, handoff_no, from_slot_id, to_slot_id,
                wip_kind, base_sha, wip_ref, wip_sha, reason,
                deterministic_facts_json, distilled_summary_json, raw_log_path, created_at
             ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&rec.id)
        .bind(&rec.task_id)
        .bind(&rec.subtask_id)
        .bind(rec.handoff_no as i64)
        .bind(&rec.from_slot_id)
        .bind(&rec.to_slot_id)
        .bind(rec.wip_kind.as_str())
        .bind(&rec.base_sha)
        .bind(&rec.wip_ref)
        .bind(&rec.wip_sha)
        .bind(&rec.reason)
        .bind(to_json(&rec.deterministic_facts)?)
        .bind(rec.distilled_summary.as_ref().map(to_json).transpose()?)
        .bind(&rec.raw_log_path)
        .bind(rec.created_at.to_rfc3339())
        .execute(self.pool())
        .await
        .map_err(map_sqlx)?;
        Ok(())
    }

    async fn list_handoff_audits(
        &self,
        task_id: &str,
        subtask_id: &str,
    ) -> Result<Vec<HandoffAuditRecord>> {
        let rows = sqlx::query(
            "SELECT * FROM subtask_handoffs WHERE task_id = ? AND subtask_id = ? ORDER BY handoff_no ASC",
        )
        .bind(task_id)
        .bind(subtask_id)
        .fetch_all(self.pool())
        .await
        .map_err(map_sqlx)?;
        rows.iter().map(row_to_sqlite_handoff).collect()
    }
}

fn row_to_pg_slot(row: &PgRow) -> Result<ProviderSlot> {
    let tier_s: String = row.get("model_tier");
    let slot_class: Json<SlotClass> = row.get("slot_class_json");
    let args: Json<Vec<String>> = row.get("adapter_args_json");
    let caps: Json<Vec<String>> = row.get("capabilities_json");
    let health: Json<SlotHealth> = row.get("health_state_json");
    Ok(ProviderSlot {
        slot_id: row.get("slot_id"),
        vendor: row.get("vendor"),
        model_tier: ModelTier::from_str_checked(&tier_s)?,
        slot_class: slot_class.0,
        adapter_program: row.get("adapter_program"),
        adapter_args: args.0,
        profile_dir: row.get("profile_dir"),
        context_window_tokens: row.get::<i64, _>("context_window_tokens").max(0) as u64,
        capabilities: caps.0,
        max_concurrency: row.get::<i64, _>("max_concurrency").max(0) as u32,
        priority_reserve_pct: row.get::<i64, _>("priority_reserve_pct").clamp(0, 100) as u8,
        soft_window_hours: row.get::<i64, _>("soft_window_hours").max(1) as u32,
        soft_window_max_tokens: row.get::<i64, _>("soft_window_max_tokens").max(0) as u64,
        tokens_used_in_window: row.get::<i64, _>("tokens_used_in_window").max(0) as u64,
        window_started_at: row.get("window_started_at"),
        health_state: health.0,
        last_used_task_id: row.get("last_used_task_id"),
        updated_at: row.get("updated_at"),
    })
}

fn row_to_pg_handoff(row: &PgRow) -> Result<HandoffAuditRecord> {
    let wip_s: String = row.get("wip_kind");
    let facts: Json<serde_json::Value> = row.get("deterministic_facts_json");
    let dist: Option<Json<DistilledUnverified>> = row.get("distilled_summary_json");
    Ok(HandoffAuditRecord {
        id: row.get("id"),
        task_id: row.get("task_id"),
        subtask_id: row.get("subtask_id"),
        handoff_no: row.get::<i64, _>("handoff_no").max(0) as usize,
        from_slot_id: row.get("from_slot_id"),
        to_slot_id: row.get("to_slot_id"),
        wip_kind: WipKind::from_str_checked(&wip_s)?,
        base_sha: row.get("base_sha"),
        wip_ref: row.get("wip_ref"),
        wip_sha: row.get("wip_sha"),
        reason: row.get("reason"),
        deterministic_facts: facts.0,
        distilled_summary: dist.map(|j| j.0),
        raw_log_path: row.get("raw_log_path"),
        created_at: row.get("created_at"),
    })
}

fn row_to_pg_live_quota(row: &PgRow) -> Result<LiveQuotaTruth> {
    Ok(LiveQuotaTruth {
        slot_id: row.get("slot_id"),
        source: row.get("source"),
        primary_remaining_pct: row
            .get::<Option<i32>, _>("primary_remaining_pct")
            .map(|v| v.clamp(0, 100) as u8),
        primary_resets_at: row.get("primary_resets_at"),
        secondary_remaining_pct: row
            .get::<Option<i32>, _>("secondary_remaining_pct")
            .map(|v| v.clamp(0, 100) as u8),
        secondary_resets_at: row.get("secondary_resets_at"),
        credits_balance: row.get("credits_balance"),
        credits_unlimited: row.get("credits_unlimited"),
        synced_at: row.get("synced_at"),
        raw_note: row.get("raw_note"),
    })
}

#[async_trait]
impl QuotaLedger for PgStore {
    async fn upsert_slot(&self, slot: &ProviderSlot) -> Result<()> {
        let now = Utc::now();
        sqlx::query(
            "INSERT INTO provider_slots (
                slot_id, vendor, model_tier, slot_class_json, adapter_program, adapter_args_json,
                profile_dir, context_window_tokens, capabilities_json, max_concurrency,
                priority_reserve_pct, soft_window_hours, soft_window_max_tokens,
                tokens_used_in_window, window_started_at, health_state_json, last_used_task_id, updated_at
             ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18)
             ON CONFLICT(slot_id) DO UPDATE SET
                vendor = EXCLUDED.vendor,
                model_tier = EXCLUDED.model_tier,
                slot_class_json = EXCLUDED.slot_class_json,
                adapter_program = EXCLUDED.adapter_program,
                adapter_args_json = EXCLUDED.adapter_args_json,
                profile_dir = EXCLUDED.profile_dir,
                context_window_tokens = EXCLUDED.context_window_tokens,
                capabilities_json = EXCLUDED.capabilities_json,
                max_concurrency = EXCLUDED.max_concurrency,
                priority_reserve_pct = EXCLUDED.priority_reserve_pct,
                soft_window_hours = EXCLUDED.soft_window_hours,
                soft_window_max_tokens = EXCLUDED.soft_window_max_tokens,
                tokens_used_in_window = EXCLUDED.tokens_used_in_window,
                window_started_at = EXCLUDED.window_started_at,
                health_state_json = EXCLUDED.health_state_json,
                last_used_task_id = EXCLUDED.last_used_task_id,
                updated_at = EXCLUDED.updated_at",
        )
        .bind(&slot.slot_id)
        .bind(&slot.vendor)
        .bind(slot.model_tier.as_str())
        .bind(Json(&slot.slot_class))
        .bind(&slot.adapter_program)
        .bind(Json(&slot.adapter_args))
        .bind(&slot.profile_dir)
        .bind(slot.context_window_tokens as i64)
        .bind(Json(&slot.capabilities))
        .bind(slot.max_concurrency as i64)
        .bind(slot.priority_reserve_pct as i64)
        .bind(slot.soft_window_hours as i64)
        .bind(slot.soft_window_max_tokens as i64)
        .bind(slot.tokens_used_in_window as i64)
        .bind(slot.window_started_at)
        .bind(Json(&slot.health_state))
        .bind(&slot.last_used_task_id)
        .bind(now)
        .execute(self.pool())
        .await
        .map_err(map_sqlx)?;
        Ok(())
    }

    async fn sync_slot_config(&self, slot: &ProviderSlot) -> Result<()> {
        let now = Utc::now();
        sqlx::query(
            "INSERT INTO provider_slots (
                slot_id, vendor, model_tier, slot_class_json, adapter_program, adapter_args_json,
                profile_dir, context_window_tokens, capabilities_json, max_concurrency,
                priority_reserve_pct, soft_window_hours, soft_window_max_tokens,
                tokens_used_in_window, window_started_at, health_state_json, last_used_task_id, updated_at
             ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18)
             ON CONFLICT(slot_id) DO UPDATE SET
                vendor = EXCLUDED.vendor,
                model_tier = EXCLUDED.model_tier,
                slot_class_json = EXCLUDED.slot_class_json,
                adapter_program = EXCLUDED.adapter_program,
                adapter_args_json = EXCLUDED.adapter_args_json,
                profile_dir = EXCLUDED.profile_dir,
                context_window_tokens = EXCLUDED.context_window_tokens,
                capabilities_json = EXCLUDED.capabilities_json,
                max_concurrency = EXCLUDED.max_concurrency,
                priority_reserve_pct = EXCLUDED.priority_reserve_pct,
                soft_window_hours = EXCLUDED.soft_window_hours,
                soft_window_max_tokens = EXCLUDED.soft_window_max_tokens,
                updated_at = EXCLUDED.updated_at",
        )
        .bind(&slot.slot_id)
        .bind(&slot.vendor)
        .bind(slot.model_tier.as_str())
        .bind(Json(&slot.slot_class))
        .bind(&slot.adapter_program)
        .bind(Json(&slot.adapter_args))
        .bind(&slot.profile_dir)
        .bind(slot.context_window_tokens as i64)
        .bind(Json(&slot.capabilities))
        .bind(slot.max_concurrency as i64)
        .bind(slot.priority_reserve_pct as i64)
        .bind(slot.soft_window_hours as i64)
        .bind(slot.soft_window_max_tokens as i64)
        .bind(slot.tokens_used_in_window as i64)
        .bind(slot.window_started_at)
        .bind(Json(&slot.health_state))
        .bind(&slot.last_used_task_id)
        .bind(now)
        .execute(self.pool())
        .await
        .map_err(map_sqlx)?;
        Ok(())
    }

    async fn upsert_live_quota(&self, truth: &LiveQuotaTruth) -> Result<()> {
        sqlx::query(
            "INSERT INTO slot_live_quota (
                slot_id, source, primary_remaining_pct, primary_resets_at,
                secondary_remaining_pct, secondary_resets_at,
                credits_balance, credits_unlimited, synced_at, raw_note
             ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)
             ON CONFLICT(slot_id) DO UPDATE SET
                source = EXCLUDED.source,
                primary_remaining_pct = EXCLUDED.primary_remaining_pct,
                primary_resets_at = EXCLUDED.primary_resets_at,
                secondary_remaining_pct = EXCLUDED.secondary_remaining_pct,
                secondary_resets_at = EXCLUDED.secondary_resets_at,
                credits_balance = EXCLUDED.credits_balance,
                credits_unlimited = EXCLUDED.credits_unlimited,
                synced_at = EXCLUDED.synced_at,
                raw_note = EXCLUDED.raw_note",
        )
        .bind(&truth.slot_id)
        .bind(&truth.source)
        .bind(truth.primary_remaining_pct.map(i32::from))
        .bind(truth.primary_resets_at)
        .bind(truth.secondary_remaining_pct.map(i32::from))
        .bind(truth.secondary_resets_at)
        .bind(&truth.credits_balance)
        .bind(truth.credits_unlimited)
        .bind(truth.synced_at)
        .bind(&truth.raw_note)
        .execute(self.pool())
        .await
        .map_err(map_sqlx)?;
        Ok(())
    }

    async fn get_live_quota(&self, slot_id: &str) -> Result<Option<LiveQuotaTruth>> {
        let row = sqlx::query("SELECT * FROM slot_live_quota WHERE slot_id = $1")
            .bind(slot_id)
            .fetch_optional(self.pool())
            .await
            .map_err(map_sqlx)?;
        row.as_ref().map(row_to_pg_live_quota).transpose()
    }

    async fn get_slot(&self, slot_id: &str) -> Result<ProviderSlot> {
        let row = sqlx::query("SELECT * FROM provider_slots WHERE slot_id = $1")
            .bind(slot_id)
            .fetch_optional(self.pool())
            .await
            .map_err(map_sqlx)?
            .ok_or_else(|| KernelError::NotFound(format!("provider_slot '{slot_id}'")))?;
        row_to_pg_slot(&row)
    }

    async fn list_slot_snapshots(&self) -> Result<Vec<SlotSnapshot>> {
        let now = Utc::now();
        let rows = sqlx::query("SELECT * FROM provider_slots ORDER BY slot_id ASC")
            .fetch_all(self.pool())
            .await
            .map_err(map_sqlx)?;

        let mut snapshots = Vec::with_capacity(rows.len());
        for row in rows {
            let slot = row_to_pg_slot(&row)?;
            let agg = sqlx::query(
                "SELECT COUNT(*) AS cnt, COALESCE(SUM(estimated_tokens), 0)::BIGINT AS est
                 FROM quota_reservations
                 WHERE slot_id = $1 AND status = 'active' AND expires_at > $2",
            )
            .bind(&slot.slot_id)
            .bind(now)
            .fetch_one(self.pool())
            .await
            .map_err(map_sqlx)?;

            let active_reservations = agg.get::<i64, _>("cnt").max(0) as u32;
            let active_reserved_tokens = agg.get::<i64, _>("est").max(0) as u64;
            let effective_health = match &slot.health_state {
                SlotHealth::CoolingDown { resume_at, .. } if *resume_at <= now => {
                    SlotHealth::Healthy
                }
                other => other.clone(),
            };
            let live_quota = self.get_live_quota(&slot.slot_id).await?;
            let headroom_pct = live_quota
                .as_ref()
                .and_then(|t| effective_remaining_pct(t, now))
                .unwrap_or_else(|| {
                    compute_headroom_pct(
                        slot.soft_window_max_tokens,
                        slot.tokens_used_in_window
                            .saturating_add(active_reserved_tokens),
                    )
                });
            snapshots.push(SlotSnapshot {
                slot,
                active_reservations,
                active_reserved_tokens,
                effective_health,
                headroom_pct,
                live_quota,
            });
        }
        Ok(snapshots)
    }

    async fn reserve_slot(
        &self,
        slot_id: &str,
        task_id: &str,
        subtask_id: &str,
        lease_epoch: i64,
        priority: TaskPriority,
        estimated_tokens: u64,
        initial_ttl_secs: i64,
    ) -> Result<QuotaReservation> {
        let mut tx = self.pool().begin().await.map_err(map_sqlx)?;
        let now = Utc::now();

        sqlx::query(
            "UPDATE quota_reservations SET status = 'expired'
             WHERE slot_id = $1 AND status = 'active' AND expires_at <= $2",
        )
        .bind(slot_id)
        .bind(now)
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        let row = sqlx::query("SELECT * FROM provider_slots WHERE slot_id = $1 FOR UPDATE")
            .bind(slot_id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(map_sqlx)?
            .ok_or_else(|| KernelError::NotFound(format!("provider_slot '{slot_id}'")))?;
        let mut slot = row_to_pg_slot(&row)?;

        if now.signed_duration_since(slot.window_started_at)
            >= ChronoDuration::hours(slot.soft_window_hours as i64)
        {
            slot.tokens_used_in_window = 0;
            slot.window_started_at = now;
            sqlx::query(
                "UPDATE provider_slots SET tokens_used_in_window = 0, window_started_at = $1, updated_at = $2
                 WHERE slot_id = $3",
            )
            .bind(now)
            .bind(now)
            .bind(slot_id)
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx)?;
        }

        match &slot.health_state {
            SlotHealth::Healthy => {}
            SlotHealth::CoolingDown { resume_at, .. } if *resume_at <= now => {
                sqlx::query(
                    "UPDATE provider_slots SET health_state_json = $1, updated_at = $2 WHERE slot_id = $3",
                )
                .bind(Json(SlotHealth::Healthy))
                .bind(now)
                .bind(slot_id)
                .execute(&mut *tx)
                .await
                .map_err(map_sqlx)?;
            }
            SlotHealth::CoolingDown { resume_at, reason } => {
                return Err(KernelError::QuotaExhausted(format!(
                    "slot '{slot_id}' cooling down until {resume_at}: {reason}"
                )));
            }
            SlotHealth::Exhausted { reason } => {
                return Err(KernelError::QuotaExhausted(format!(
                    "slot '{slot_id}' exhausted: {reason}"
                )));
            }
        }

        let agg = sqlx::query(
            "SELECT COUNT(*) AS cnt, COALESCE(SUM(estimated_tokens), 0)::BIGINT AS est
             FROM quota_reservations
             WHERE slot_id = $1 AND status = 'active' AND expires_at > $2",
        )
        .bind(slot_id)
        .bind(now)
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        let active_cnt = agg.get::<i64, _>("cnt").max(0) as u32;
        let active_est = agg.get::<i64, _>("est").max(0) as u64;

        if active_cnt >= slot.max_concurrency {
            return Err(KernelError::QuotaExhausted(format!(
                "slot '{slot_id}' concurrency limit reached ({}/{})",
                active_cnt, slot.max_concurrency
            )));
        }

        let live_row = sqlx::query("SELECT * FROM slot_live_quota WHERE slot_id = $1")
            .bind(slot_id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(map_sqlx)?;
        let live_pct = live_row
            .as_ref()
            .map(row_to_pg_live_quota)
            .transpose()?
            .and_then(|t| effective_remaining_pct(&t, now));

        let projected = slot
            .tokens_used_in_window
            .saturating_add(active_est)
            .saturating_add(estimated_tokens);
        if matches!(slot.slot_class, SlotClass::Subscription { .. }) && live_pct.is_some() {
            let pct = live_pct.unwrap_or(0);
            if pct == 0 {
                return Err(KernelError::QuotaExhausted(format!(
                    "slot '{slot_id}' upstream live quota exhausted (0%)"
                )));
            }
            if pct < slot.priority_reserve_pct && priority != TaskPriority::P0Critical {
                return Err(KernelError::QuotaExhausted(format!(
                    "slot '{slot_id}' upstream live headroom ({pct}%) below P0 reserve ({}%)",
                    slot.priority_reserve_pct
                )));
            }
        } else {
            if projected > slot.soft_window_max_tokens {
                return Err(KernelError::QuotaExhausted(format!(
                    "slot '{slot_id}' window tokens exceeded ({projected} > {})",
                    slot.soft_window_max_tokens
                )));
            }

            let headroom_after = compute_headroom_pct(slot.soft_window_max_tokens, projected);
            if headroom_after < slot.priority_reserve_pct && priority != TaskPriority::P0Critical {
                return Err(KernelError::QuotaExhausted(format!(
                    "slot '{slot_id}' headroom ({headroom_after}%) below P0 reserve ({}%)",
                    slot.priority_reserve_pct
                )));
            }
        }

        let reservation = QuotaReservation {
            reservation_id: uuid::Uuid::new_v4().to_string(),
            slot_id: slot_id.to_string(),
            task_id: task_id.to_string(),
            subtask_id: subtask_id.to_string(),
            lease_epoch,
            priority,
            estimated_tokens,
            actual_tokens: 0,
            cached_tokens: 0,
            status: "active".to_string(),
            expires_at: now + ChronoDuration::seconds(initial_ttl_secs),
            created_at: now,
            settled_at: None,
        };

        sqlx::query(
            "INSERT INTO quota_reservations (
                reservation_id, slot_id, task_id, subtask_id, lease_epoch, priority,
                estimated_tokens, actual_tokens, cached_tokens, status, expires_at, created_at, settled_at
             ) VALUES ($1, $2, $3, $4, $5, $6, $7, 0, 0, 'active', $8, $9, NULL)",
        )
        .bind(&reservation.reservation_id)
        .bind(&reservation.slot_id)
        .bind(&reservation.task_id)
        .bind(&reservation.subtask_id)
        .bind(reservation.lease_epoch)
        .bind(reservation.priority.as_str())
        .bind(reservation.estimated_tokens as i64)
        .bind(reservation.expires_at)
        .bind(reservation.created_at)
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        tx.commit().await.map_err(map_sqlx)?;
        Ok(reservation)
    }

    async fn renew_reservation(
        &self,
        reservation_id: &str,
        extend_ttl_secs: i64,
    ) -> Result<DateTime<Utc>> {
        let new_exp = Utc::now() + ChronoDuration::seconds(extend_ttl_secs);
        let res = sqlx::query(
            "UPDATE quota_reservations SET expires_at = $1
             WHERE reservation_id = $2 AND status = 'active'",
        )
        .bind(new_exp)
        .bind(reservation_id)
        .execute(self.pool())
        .await
        .map_err(map_sqlx)?;
        if res.rows_affected() == 0 {
            return Err(KernelError::NotFound(format!(
                "active reservation '{reservation_id}'"
            )));
        }
        Ok(new_exp)
    }

    async fn settle_reservation(
        &self,
        reservation_id: &str,
        actual_tokens: u64,
        cached_tokens: u64,
        completed_ok: bool,
    ) -> Result<()> {
        let mut tx = self.pool().begin().await.map_err(map_sqlx)?;
        let row =
            sqlx::query("SELECT * FROM quota_reservations WHERE reservation_id = $1 FOR UPDATE")
                .bind(reservation_id)
                .fetch_optional(&mut *tx)
                .await
                .map_err(map_sqlx)?
                .ok_or_else(|| KernelError::NotFound(format!("reservation '{reservation_id}'")))?;

        let status: String = row.get("status");
        if status == "settled" || status == "released" {
            tx.commit().await.map_err(map_sqlx)?;
            return Ok(());
        }
        let slot_id: String = row.get("slot_id");
        let task_id: String = row.get("task_id");
        let next_status = if completed_ok { "settled" } else { "released" };
        let now = Utc::now();

        sqlx::query(
            "UPDATE quota_reservations
             SET status = $1, actual_tokens = $2, cached_tokens = $3, settled_at = $4
             WHERE reservation_id = $5",
        )
        .bind(next_status)
        .bind(actual_tokens as i64)
        .bind(cached_tokens as i64)
        .bind(now)
        .bind(reservation_id)
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        sqlx::query(
            "UPDATE provider_slots
             SET tokens_used_in_window = tokens_used_in_window + $1,
                 last_used_task_id = $2,
                 updated_at = $3
             WHERE slot_id = $4",
        )
        .bind(actual_tokens as i64)
        .bind(&task_id)
        .bind(now)
        .bind(&slot_id)
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        tx.commit().await.map_err(map_sqlx)?;
        Ok(())
    }

    async fn mark_slot_cooling_down(
        &self,
        slot_id: &str,
        resume_at: DateTime<Utc>,
        reason: &str,
    ) -> Result<()> {
        let health = SlotHealth::CoolingDown {
            resume_at,
            reason: reason.to_string(),
        };
        let res = sqlx::query(
            "UPDATE provider_slots SET health_state_json = $1, updated_at = $2 WHERE slot_id = $3",
        )
        .bind(Json(health))
        .bind(Utc::now())
        .bind(slot_id)
        .execute(self.pool())
        .await
        .map_err(map_sqlx)?;
        if res.rows_affected() == 0 {
            return Err(KernelError::NotFound(format!("provider_slot '{slot_id}'")));
        }
        Ok(())
    }

    async fn mark_slot_exhausted(&self, slot_id: &str, reason: &str) -> Result<()> {
        let health = SlotHealth::Exhausted {
            reason: reason.to_string(),
        };
        let res = sqlx::query(
            "UPDATE provider_slots SET health_state_json = $1, updated_at = $2 WHERE slot_id = $3",
        )
        .bind(Json(health))
        .bind(Utc::now())
        .bind(slot_id)
        .execute(self.pool())
        .await
        .map_err(map_sqlx)?;
        if res.rows_affected() == 0 {
            return Err(KernelError::NotFound(format!("provider_slot '{slot_id}'")));
        }
        Ok(())
    }

    async fn record_handoff_audit(&self, rec: &HandoffAuditRecord) -> Result<()> {
        sqlx::query(
            "INSERT INTO subtask_handoffs (
                id, task_id, subtask_id, handoff_no, from_slot_id, to_slot_id,
                wip_kind, base_sha, wip_ref, wip_sha, reason,
                deterministic_facts_json, distilled_summary_json, raw_log_path, created_at
             ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15)",
        )
        .bind(&rec.id)
        .bind(&rec.task_id)
        .bind(&rec.subtask_id)
        .bind(rec.handoff_no as i64)
        .bind(&rec.from_slot_id)
        .bind(&rec.to_slot_id)
        .bind(rec.wip_kind.as_str())
        .bind(&rec.base_sha)
        .bind(&rec.wip_ref)
        .bind(&rec.wip_sha)
        .bind(&rec.reason)
        .bind(Json(&rec.deterministic_facts))
        .bind(rec.distilled_summary.as_ref().map(Json))
        .bind(&rec.raw_log_path)
        .bind(rec.created_at)
        .execute(self.pool())
        .await
        .map_err(map_sqlx)?;
        Ok(())
    }

    async fn list_handoff_audits(
        &self,
        task_id: &str,
        subtask_id: &str,
    ) -> Result<Vec<HandoffAuditRecord>> {
        let rows = sqlx::query(
            "SELECT * FROM subtask_handoffs WHERE task_id = $1 AND subtask_id = $2 ORDER BY handoff_no ASC",
        )
        .bind(task_id)
        .bind(subtask_id)
        .fetch_all(self.pool())
        .await
        .map_err(map_sqlx)?;
        rows.iter().map(row_to_pg_handoff).collect()
    }
}
