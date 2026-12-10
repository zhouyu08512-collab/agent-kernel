use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use chrono::{Duration as ChronoDuration, Utc};
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;

use crate::domain::{
    DistilledUnverified, KernelError, ModelTier, PauseReason, Result, SuspensionRecord,
    TaskPriority, TaskStage, WipKind, WipSnapshot,
};
use crate::git_workspace::GitWorkspaceManager;
use crate::quota::{
    HandoffAuditRecord, ProviderSlot, QuotaLedger, SlotClass, SlotHealth, SlotSnapshot,
};
use crate::store::KernelStore;
use crate::worker::{
    AdapterOutcome, HeartbeatRenewHook, JsonlAdapterRunner, RateLimitKind, ResolvedModelInfo,
    SubtaskKind, WorkerContext, WorkerOutput,
};

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum FailoverMode {
    #[default]
    PeerTierFailover,
    StrictWait,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RouterSettings {
    #[serde(default = "default_max_handoffs")]
    pub max_handoffs: usize,
    #[serde(default = "default_max_task_tokens")]
    pub max_task_token_budget: u64,
    #[serde(default = "default_short_backoff_secs")]
    pub short_backoff_threshold_secs: u64,
    #[serde(default = "default_stall_timeout_secs")]
    pub stall_timeout_secs: u64,
    #[serde(default = "default_reservation_ttl_secs")]
    pub reservation_ttl_secs: i64,
    #[serde(default = "default_offline_wait_secs")]
    pub offline_wait_secs: u64,
    #[serde(default = "default_offline_probe_initial_ms")]
    pub offline_probe_initial_ms: u64,
    #[serde(default)]
    pub offline_probe_addr: Option<String>,
}

fn default_max_handoffs() -> usize {
    2
}
fn default_max_task_tokens() -> u64 {
    600_000
}
fn default_short_backoff_secs() -> u64 {
    20
}
fn default_stall_timeout_secs() -> u64 {
    180
}
fn default_reservation_ttl_secs() -> i64 {
    60
}
fn default_offline_wait_secs() -> u64 {
    900
}
fn default_offline_probe_initial_ms() -> u64 {
    5_000
}

impl Default for RouterSettings {
    fn default() -> Self {
        Self {
            max_handoffs: default_max_handoffs(),
            max_task_token_budget: default_max_task_tokens(),
            short_backoff_threshold_secs: default_short_backoff_secs(),
            stall_timeout_secs: default_stall_timeout_secs(),
            reservation_ttl_secs: default_reservation_ttl_secs(),
            offline_wait_secs: default_offline_wait_secs(),
            offline_probe_initial_ms: default_offline_probe_initial_ms(),
            offline_probe_addr: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SlotConfigEntry {
    pub id: String,
    pub vendor: String,
    pub model_tier: ModelTier,
    pub slot_class: String,
    #[serde(default = "default_jitter_ms")]
    pub min_jitter_ms: u64,
    pub adapter_program: String,
    #[serde(default)]
    pub adapter_args: Vec<String>,
    pub profile_dir: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub reasoning_effort: Option<String>,
    pub context_window_tokens: u64,
    #[serde(default)]
    pub capabilities: Vec<String>,
    pub max_concurrency: u32,
    #[serde(default = "default_reserve_pct")]
    pub priority_reserve_pct: u8,
    #[serde(default = "default_window_hours")]
    pub soft_window_hours: u32,
    pub soft_window_max_tokens: u64,
}

fn default_jitter_ms() -> u64 {
    500
}
fn default_reserve_pct() -> u8 {
    20
}
fn default_window_hours() -> u32 {
    5
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct RoleRoutingPolicy {
    #[serde(default = "default_role_mode")]
    pub mode: String,
    pub pin: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub reasoning_effort: Option<String>,
    #[serde(default)]
    pub failover_mode: FailoverMode,
    #[serde(default = "default_true")]
    pub allow_subscription_slots: bool,
    #[serde(default)]
    pub allow_downgrade: bool,
    pub required_tier: Option<ModelTier>,
    pub avoid_same_vendor_as: Option<String>,
    #[serde(default)]
    pub prefer: Vec<String>,
}

fn default_role_mode() -> String {
    "auto".to_string()
}
fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ProvidersConfig {
    #[serde(default)]
    pub router: RouterSettings,
    #[serde(default)]
    pub slots: Vec<SlotConfigEntry>,
    #[serde(default)]
    pub roles: HashMap<String, RoleRoutingPolicy>,
}

impl ProvidersConfig {
    pub fn from_toml_str(s: &str) -> Result<Self> {
        toml::from_str(s).map_err(|e| KernelError::StoreError(format!("providers toml error: {e}")))
    }

    pub fn from_file(path: &Path) -> Result<Self> {
        let raw = std::fs::read_to_string(path)
            .map_err(|e| KernelError::StoreError(format!("read {}: {e}", path.display())))?;
        Self::from_toml_str(&raw)
    }

    pub fn to_provider_slots(&self) -> Result<Vec<ProviderSlot>> {
        let now = Utc::now();
        self.slots
            .iter()
            .map(|entry| {
                let slot_class = match entry.slot_class.as_str() {
                    "subscription" => SlotClass::Subscription {
                        min_jitter_ms: entry.min_jitter_ms,
                    },
                    "api_payg" => SlotClass::ApiPayg,
                    other => {
                        return Err(KernelError::StoreError(format!(
                            "unknown slot_class '{other}' for slot '{}'",
                            entry.id
                        )));
                    }
                };
                Ok(ProviderSlot {
                    slot_id: entry.id.clone(),
                    vendor: entry.vendor.clone(),
                    model_tier: entry.model_tier,
                    slot_class,
                    adapter_program: entry.adapter_program.clone(),
                    adapter_args: entry.adapter_args.clone(),
                    profile_dir: entry.profile_dir.clone(),
                    context_window_tokens: entry.context_window_tokens,
                    capabilities: entry.capabilities.clone(),
                    max_concurrency: entry.max_concurrency,
                    priority_reserve_pct: entry.priority_reserve_pct,
                    soft_window_hours: entry.soft_window_hours,
                    soft_window_max_tokens: entry.soft_window_max_tokens,
                    tokens_used_in_window: 0,
                    window_started_at: now,
                    health_state: SlotHealth::Healthy,
                    last_used_task_id: None,
                    updated_at: now,
                })
            })
            .collect()
    }

    pub fn slot_model_map(&self) -> HashMap<String, (Option<String>, Option<String>)> {
        self.slots
            .iter()
            .map(|s| (s.id.clone(), (s.model.clone(), s.reasoning_effort.clone())))
            .collect()
    }
}

#[derive(Debug, Clone)]
pub struct RoutingRequest {
    pub task_id: String,
    pub subtask_id: String,
    pub kind: SubtaskKind,
    pub priority: TaskPriority,
    pub min_context_tokens: u64,
    pub estimated_tokens: u64,
    pub required_capabilities: Vec<String>,
    pub required_tier: ModelTier,
    pub allow_downgrade: bool,
    pub allow_subscription_slots: bool,
    pub pin_slot_or_vendor: Option<String>,
    pub failover_mode: FailoverMode,
    pub avoid_vendor: Option<String>,
    pub excluded_slots: Vec<String>,
    pub preferred_slots: Vec<String>,
    pub requested_model: Option<String>,
    pub reasoning_effort: Option<String>,
}

impl RoutingRequest {
    pub fn for_subtask(
        task_id: impl Into<String>,
        subtask_id: impl Into<String>,
        kind: SubtaskKind,
    ) -> Self {
        let (required_tier, allow_downgrade, allow_subscription_slots) = match kind {
            SubtaskKind::Implement
            | SubtaskKind::VerifierDesign
            | SubtaskKind::AmbiguityHunter
            | SubtaskKind::SemanticReview => (ModelTier::Frontier, false, true),
            SubtaskKind::Investigate | SubtaskKind::Repro | SubtaskKind::RacePrototype => {
                (ModelTier::Standard, true, false)
            }
        };
        Self {
            task_id: task_id.into(),
            subtask_id: subtask_id.into(),
            kind,
            priority: TaskPriority::P1Standard,
            min_context_tokens: 32_000,
            estimated_tokens: 10_000,
            required_capabilities: vec![],
            required_tier,
            allow_downgrade,
            allow_subscription_slots,
            pin_slot_or_vendor: None,
            failover_mode: FailoverMode::PeerTierFailover,
            avoid_vendor: None,
            excluded_slots: vec![],
            preferred_slots: vec![],
            requested_model: None,
            reasoning_effort: None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct SlotSelection {
    pub snapshot: SlotSnapshot,
    pub score: f64,
}

pub struct CapabilityRouter;

impl CapabilityRouter {
    /// Two-stage router:
    /// 1. HardFilter eliminates slots violating context window, capability, health,
    ///    peer-tier (no silent downgrade), subscription-class policy, concurrency, or
    ///    priority reserve headroom.
    /// 2. Pin priority + StickyScore ranks surviving slots by CacheAffinity, role
    ///    preference, quota headroom, active load, and SameVendorPenalty.
    pub fn select_slot(snapshots: &[SlotSnapshot], req: &RoutingRequest) -> Result<SlotSelection> {
        let mut eligible: Vec<&SlotSnapshot> = snapshots
            .iter()
            .filter(|snap| {
                let s = &snap.slot;
                if req.excluded_slots.contains(&s.slot_id) {
                    return false;
                }
                if snap.effective_health != SlotHealth::Healthy {
                    return false;
                }
                if s.context_window_tokens < req.min_context_tokens {
                    return false;
                }
                if !req
                    .required_capabilities
                    .iter()
                    .all(|cap| s.capabilities.contains(cap))
                {
                    return false;
                }
                if !req.allow_downgrade && s.model_tier.rank() < req.required_tier.rank() {
                    return false;
                }
                if !req.allow_subscription_slots
                    && matches!(s.slot_class, SlotClass::Subscription { .. })
                {
                    return false;
                }
                if snap.active_reservations >= s.max_concurrency {
                    return false;
                }
                if req.priority != TaskPriority::P0Critical
                    && snap.headroom_pct < s.priority_reserve_pct
                {
                    return false;
                }
                if matches!(s.slot_class, SlotClass::Subscription { .. })
                    && snap.live_quota.is_some()
                {
                    return snap.headroom_pct > 0;
                }
                let projected = s
                    .tokens_used_in_window
                    .saturating_add(snap.active_reserved_tokens)
                    .saturating_add(req.estimated_tokens);
                projected <= s.soft_window_max_tokens
            })
            .collect();

        if eligible.is_empty() {
            return Err(KernelError::NoEligibleSlot(format!(
                "no healthy slot satisfies HardFilter for subtask '{}' (tier={:?}, min_ctx={}, priority={:?})",
                req.subtask_id, req.required_tier, req.min_context_tokens, req.priority
            )));
        }

        if let Some(ref pin) = req.pin_slot_or_vendor {
            let pinned: Vec<&SlotSnapshot> = eligible
                .iter()
                .copied()
                .filter(|snap| snap.slot.slot_id == *pin || snap.slot.vendor == *pin)
                .collect();
            if !pinned.is_empty() {
                eligible = pinned;
            } else if req.failover_mode == FailoverMode::StrictWait {
                return Err(KernelError::NoEligibleSlot(format!(
                    "pinned slot/vendor '{pin}' unavailable under StrictWait"
                )));
            }
        }

        let mut best: Option<SlotSelection> = None;
        for snap in eligible {
            let score = Self::score_slot(snap, req);
            match &best {
                None => {
                    best = Some(SlotSelection {
                        snapshot: snap.clone(),
                        score,
                    })
                }
                Some(curr) if score > curr.score => {
                    best = Some(SlotSelection {
                        snapshot: snap.clone(),
                        score,
                    })
                }
                _ => {}
            }
        }

        best.ok_or_else(|| KernelError::NoEligibleSlot("no slot scored".into()))
    }

    fn score_slot(snap: &SlotSnapshot, req: &RoutingRequest) -> f64 {
        let s = &snap.slot;
        let mut score = 0.0;

        // Strong Prompt/KV Cache Affinity keeps consecutive turns on the warm slot.
        if s.last_used_task_id.as_deref() == Some(&req.task_id) {
            score += 50.0;
        }

        if let Some(pos) = req.preferred_slots.iter().position(|id| id == &s.slot_id) {
            score += (20.0 - (pos as f64 * 3.0)).max(5.0);
        }

        score += (snap.headroom_pct as f64) * 0.25;

        if s.max_concurrency > 0 {
            let load_ratio = (snap.active_reservations as f64) / (s.max_concurrency as f64);
            score -= load_ratio * 15.0;
        }

        if req.avoid_vendor.as_deref() == Some(&s.vendor) {
            score -= 40.0;
        }

        score
    }
}

struct LedgerHeartbeatHook {
    ledger: Arc<dyn QuotaLedger>,
    reservation_id: String,
    extend_ttl_secs: i64,
}

#[async_trait]
impl HeartbeatRenewHook for LedgerHeartbeatHook {
    async fn on_heartbeat(&self) {
        let _ = self
            .ledger
            .renew_reservation(&self.reservation_id, self.extend_ttl_secs)
            .await;
    }
}

#[derive(Debug, Clone)]
pub struct FailoverRunReport {
    pub final_slot_id: String,
    pub final_lease_epoch: i64,
    pub handoffs_used: usize,
    pub total_tokens_spent: u64,
    pub total_cached_tokens: u64,
    pub model_info: ResolvedModelInfo,
    pub output: WorkerOutput,
    pub wip_snapshots: Vec<WipSnapshot>,
}

async fn probe_network_connectivity(explicit_addr: Option<&str>) -> bool {
    let targets: Vec<&str> = match explicit_addr {
        Some(a) if !a.trim().is_empty() => vec![a.trim()],
        _ => vec!["1.1.1.1:443", "8.8.8.8:443"],
    };
    for addr in targets {
        if let Ok(Ok(_)) = tokio::time::timeout(
            Duration::from_millis(800),
            tokio::net::TcpStream::connect(addr),
        )
        .await
        {
            return true;
        }
    }
    false
}

pub struct FailoverExecutor {
    store: Arc<dyn KernelStore>,
    ledger: Arc<dyn QuotaLedger>,
    settings: RouterSettings,
    slot_models: HashMap<String, (Option<String>, Option<String>)>,
}

impl FailoverExecutor {
    pub fn new(
        store: Arc<dyn KernelStore>,
        ledger: Arc<dyn QuotaLedger>,
        settings: RouterSettings,
    ) -> Self {
        Self {
            store,
            ledger,
            settings,
            slot_models: HashMap::new(),
        }
    }

    pub fn with_slot_models(
        mut self,
        slot_models: HashMap<String, (Option<String>, Option<String>)>,
    ) -> Self {
        self.slot_models = slot_models;
        self
    }

    /// Executes a subtask through external JSONL adapters with:
    /// - Atomic SQLite `BEGIN IMMEDIATE` / PG `FOR UPDATE` reservation + heartbeat renewal
    /// - Subscription jitter
    /// - Short RPM backoff in-place wait (`<= short_backoff_threshold_secs`) NOT counting toward `max_handoffs`
    /// - Full process-group `killpg` + `.git/index.lock` cleanup + isolated `refs/agent-kernel/wip/...` snapshot
    /// - Circuit breaker halting at `max_handoffs` or `max_task_token_budget` with `SuspensionRecord`
    pub async fn run_with_failover(
        &self,
        ctx: &WorkerContext,
        mut req: RoutingRequest,
        initial_lease_epoch: i64,
        log_dir: &Path,
        cancel: CancellationToken,
    ) -> Result<FailoverRunReport> {
        let mut lease_epoch = initial_lease_epoch;
        let mut handoffs_used: usize = 0;
        let mut total_tokens_spent: u64 = 0;
        let mut total_cached_tokens: u64 = 0;
        let mut attempt_no: usize = 0;
        let mut latest_wip: Option<WipSnapshot> = None;
        let mut wip_snapshots: Vec<WipSnapshot> = Vec::new();

        loop {
            attempt_no += 1;

            if total_tokens_spent >= self.settings.max_task_token_budget {
                self.record_circuit_break_suspension(
                    &ctx.task_id,
                    ctx.spec_rev,
                    lease_epoch,
                    PauseReason::BudgetExhausted,
                    latest_wip.as_ref().map(|w| w.wip_sha.clone()),
                    serde_json::json!({
                        "total_tokens_spent": total_tokens_spent,
                        "max_task_token_budget": self.settings.max_task_token_budget,
                    }),
                )
                .await?;
                return Err(KernelError::BudgetExhausted);
            }

            let snapshots = self.ledger.list_slot_snapshots().await?;
            let selection = match CapabilityRouter::select_slot(&snapshots, &req) {
                Ok(sel) => sel,
                Err(err) => {
                    if req.failover_mode == FailoverMode::StrictWait {
                        self.record_circuit_break_suspension(
                            &ctx.task_id,
                            ctx.spec_rev,
                            lease_epoch,
                            PauseReason::QuotaStrictWait,
                            latest_wip.as_ref().map(|w| w.wip_sha.clone()),
                            serde_json::json!({ "reason": err.to_string(), "pin": req.pin_slot_or_vendor }),
                        )
                        .await?;
                    }
                    return Err(err);
                }
            };

            let slot = selection.snapshot.slot;

            // Respect low-concurrency subscription jitter to reduce anti-bot/account lock risk.
            if let SlotClass::Subscription { min_jitter_ms } = slot.slot_class {
                if min_jitter_ms > 0 {
                    tokio::time::sleep(Duration::from_millis(min_jitter_ms)).await;
                }
            }

            let reservation = match self
                .ledger
                .reserve_slot(
                    &slot.slot_id,
                    &ctx.task_id,
                    &ctx.subtask.id,
                    lease_epoch,
                    req.priority,
                    req.estimated_tokens,
                    self.settings.reservation_ttl_secs,
                )
                .await
            {
                Ok(r) => r,
                Err(_) => {
                    // Race lost between snapshot & atomic reserve; retry selection excluding or looping.
                    req.excluded_slots.push(slot.slot_id.clone());
                    continue;
                }
            };

            let mut slot_env = Vec::new();
            if let Some(ref pdir) = slot.profile_dir {
                slot_env.push(("AGENT_KERNEL_PROFILE_DIR".to_string(), pdir.clone()));
            }
            slot_env.push(("AGENT_KERNEL_SLOT_ID".to_string(), slot.slot_id.clone()));
            let configured_pair = self.slot_models.get(&slot.slot_id);
            let resolved_req_model = req
                .requested_model
                .clone()
                .or_else(|| configured_pair.and_then(|(m, _)| m.clone()));
            let resolved_effort = req
                .reasoning_effort
                .clone()
                .or_else(|| configured_pair.and_then(|(_, e)| e.clone()));
            if let Some(ref m) = resolved_req_model {
                slot_env.push(("AGENT_KERNEL_MODEL".to_string(), m.clone()));
            }
            if let Some(ref eff) = resolved_effort {
                slot_env.push(("AGENT_KERNEL_REASONING_EFFORT".to_string(), eff.clone()));
            }

            let runner = JsonlAdapterRunner::new(
                slot.adapter_program.clone(),
                slot.adapter_args.clone(),
                slot_env,
                Duration::from_secs(self.settings.stall_timeout_secs),
            );
            let hb_hook = LedgerHeartbeatHook {
                ledger: self.ledger.clone(),
                reservation_id: reservation.reservation_id.clone(),
                extend_ttl_secs: self.settings.reservation_ttl_secs,
            };
            let raw_log_path = log_dir.join(format!(
                "{}-{}-attempt{}.jsonl",
                ctx.task_id, ctx.subtask.id, attempt_no
            ));

            let run_res = runner
                .run(
                    ctx,
                    latest_wip.as_ref(),
                    raw_log_path,
                    cancel.clone(),
                    Some(&hb_hook),
                )
                .await?;
            let model_info = run_res.model_info;

            match run_res.outcome {
                AdapterOutcome::Completed { output, usage, .. } => {
                    let spent = usage.total_tokens();
                    total_tokens_spent = total_tokens_spent.saturating_add(spent);
                    total_cached_tokens = total_cached_tokens.saturating_add(usage.cached_tokens);
                    self.ledger
                        .settle_reservation(
                            &reservation.reservation_id,
                            spent,
                            usage.cached_tokens,
                            true,
                        )
                        .await?;

                    return Ok(FailoverRunReport {
                        final_slot_id: slot.slot_id,
                        final_lease_epoch: lease_epoch,
                        handoffs_used,
                        total_tokens_spent,
                        total_cached_tokens,
                        model_info,
                        output,
                        wip_snapshots,
                    });
                }

                AdapterOutcome::NetworkOffline {
                    message,
                    usage,
                    raw_log_path,
                } => {
                    let spent = usage.total_tokens();
                    total_tokens_spent = total_tokens_spent.saturating_add(spent);
                    total_cached_tokens = total_cached_tokens.saturating_add(usage.cached_tokens);
                    self.ledger
                        .settle_reservation(
                            &reservation.reservation_id,
                            spent,
                            usage.cached_tokens,
                            false,
                        )
                        .await?;

                    // Invariants: NEVER mark slot Exhausted/CoolingDown, NEVER increment handoffs_used.
                    let reason = format!("network_offline: {message}");
                    if let Some(wip) = self
                        .capture_dirty_wip(ctx, attempt_no, &raw_log_path, &reason)
                        .await?
                    {
                        latest_wip = Some(wip.clone());
                        wip_snapshots.push(wip);
                    }
                    let _ = self
                        .store
                        .transition_stage(
                            &ctx.task_id,
                            ctx.spec_rev,
                            lease_epoch,
                            TaskStage::WaitingNetwork,
                        )
                        .await;

                    let mut reconnected = false;
                    if self.settings.offline_wait_secs > 0 {
                        let deadline = tokio::time::Instant::now()
                            + Duration::from_secs(self.settings.offline_wait_secs);
                        let mut wait_ms = self.settings.offline_probe_initial_ms.max(10);
                        loop {
                            if probe_network_connectivity(
                                self.settings.offline_probe_addr.as_deref(),
                            )
                            .await
                            {
                                reconnected = true;
                                break;
                            }
                            let now = tokio::time::Instant::now();
                            if now >= deadline {
                                break;
                            }
                            let step = Duration::from_millis(wait_ms).min(deadline - now);
                            tokio::select! {
                                _ = cancel.cancelled() => {
                                    return Err(KernelError::WorkerError(format!(
                                        "subtask '{}' cancelled while waiting for network",
                                        ctx.subtask.id
                                    )));
                                }
                                _ = tokio::time::sleep(step) => {}
                            }
                            wait_ms = wait_ms.saturating_mul(2).min(30_000);
                        }
                    }

                    if reconnected {
                        // Reuse the exact same slot to preserve Prompt Cache & context.
                        req.pin_slot_or_vendor = Some(slot.slot_id.clone());
                        let _ = self
                            .store
                            .transition_stage(
                                &ctx.task_id,
                                ctx.spec_rev,
                                lease_epoch,
                                TaskStage::Executing,
                            )
                            .await;
                        continue;
                    }

                    self.record_circuit_break_suspension(
                        &ctx.task_id,
                        ctx.spec_rev,
                        lease_epoch,
                        PauseReason::NetworkOffline,
                        latest_wip.as_ref().map(|w| w.wip_sha.clone()),
                        serde_json::json!({
                            "slot_id": slot.slot_id,
                            "reason": reason,
                            "offline_wait_secs": self.settings.offline_wait_secs,
                        }),
                    )
                    .await?;
                    return Err(KernelError::NetworkOffline(message));
                }

                AdapterOutcome::Cancelled { usage, .. } => {
                    let spent = usage.total_tokens();
                    self.ledger
                        .settle_reservation(
                            &reservation.reservation_id,
                            spent,
                            usage.cached_tokens,
                            false,
                        )
                        .await?;
                    return Err(KernelError::WorkerError(format!(
                        "subtask '{}' cancelled",
                        ctx.subtask.id
                    )));
                }

                AdapterOutcome::Failed { error, usage, .. } => {
                    let spent = usage.total_tokens();
                    self.ledger
                        .settle_reservation(
                            &reservation.reservation_id,
                            spent,
                            usage.cached_tokens,
                            false,
                        )
                        .await?;
                    return Err(KernelError::WorkerError(error));
                }

                AdapterOutcome::RateLimited {
                    kind: RateLimitKind::RpmBurst,
                    retry_after_secs: Some(wait_secs),
                    usage,
                    ..
                } if wait_secs <= self.settings.short_backoff_threshold_secs => {
                    // Short in-place backoff preserves warm KV/Prompt Cache and does NOT count toward max_handoffs.
                    let spent = usage.total_tokens();
                    total_tokens_spent = total_tokens_spent.saturating_add(spent);
                    total_cached_tokens = total_cached_tokens.saturating_add(usage.cached_tokens);
                    self.ledger
                        .settle_reservation(
                            &reservation.reservation_id,
                            spent,
                            usage.cached_tokens,
                            false,
                        )
                        .await?;
                    tokio::time::sleep(Duration::from_secs(wait_secs)).await;
                    continue;
                }

                AdapterOutcome::RateLimited {
                    kind,
                    retry_after_secs,
                    message,
                    usage,
                    raw_log_path,
                } => {
                    let spent = usage.total_tokens();
                    total_tokens_spent = total_tokens_spent.saturating_add(spent);
                    total_cached_tokens = total_cached_tokens.saturating_add(usage.cached_tokens);
                    self.ledger
                        .settle_reservation(
                            &reservation.reservation_id,
                            spent,
                            usage.cached_tokens,
                            false,
                        )
                        .await?;

                    match kind {
                        RateLimitKind::QuotaExhausted => {
                            self.ledger
                                .mark_slot_exhausted(&slot.slot_id, &message)
                                .await?;
                        }
                        RateLimitKind::WindowExhausted | RateLimitKind::RpmBurst => {
                            let secs = retry_after_secs.unwrap_or(300) as i64;
                            self.ledger
                                .mark_slot_cooling_down(
                                    &slot.slot_id,
                                    Utc::now() + ChronoDuration::seconds(secs),
                                    &message,
                                )
                                .await?;
                        }
                    }

                    let reason = format!("rate_limited ({kind:?}): {message}");
                    if let Some(wip) = self
                        .capture_dirty_wip(ctx, attempt_no, &raw_log_path, &reason)
                        .await?
                    {
                        latest_wip = Some(wip.clone());
                        wip_snapshots.push(wip);
                    }

                    if req.failover_mode == FailoverMode::StrictWait {
                        self.record_circuit_break_suspension(
                            &ctx.task_id,
                            ctx.spec_rev,
                            lease_epoch,
                            PauseReason::QuotaStrictWait,
                            latest_wip.as_ref().map(|w| w.wip_sha.clone()),
                            serde_json::json!({ "slot_id": slot.slot_id, "reason": reason }),
                        )
                        .await?;
                        return Err(KernelError::QuotaExhausted(reason));
                    }

                    if handoffs_used >= self.settings.max_handoffs {
                        self.record_handoff_audit_entry(
                            ctx,
                            handoffs_used + 1,
                            &slot.slot_id,
                            None,
                            latest_wip.as_ref(),
                            &reason,
                            Some(&raw_log_path),
                        )
                        .await?;
                        self.record_circuit_break_suspension(
                            &ctx.task_id,
                            ctx.spec_rev,
                            lease_epoch,
                            PauseReason::QuotaHandoffLimitReached,
                            latest_wip.as_ref().map(|w| w.wip_sha.clone()),
                            serde_json::json!({
                                "max_handoffs": self.settings.max_handoffs,
                                "last_slot": slot.slot_id,
                                "reason": reason,
                            }),
                        )
                        .await?;
                        return Err(KernelError::HandoffLimitReached {
                            max_handoffs: self.settings.max_handoffs,
                        });
                    }

                    handoffs_used += 1;
                    req.excluded_slots.push(slot.slot_id.clone());

                    let next_lease = self
                        .store
                        .acquire_or_takeover_lease(
                            &ctx.task_id,
                            &format!("failover-{}-{}", ctx.subtask.id, handoffs_used),
                            300,
                            true,
                        )
                        .await?;
                    lease_epoch = next_lease.epoch;

                    self.record_handoff_audit_entry(
                        ctx,
                        handoffs_used,
                        &slot.slot_id,
                        None,
                        latest_wip.as_ref(),
                        &reason,
                        Some(&raw_log_path),
                    )
                    .await?;
                }

                AdapterOutcome::Stalled {
                    idle_secs,
                    usage,
                    raw_log_path,
                } => {
                    let spent = usage.total_tokens();
                    total_tokens_spent = total_tokens_spent.saturating_add(spent);
                    total_cached_tokens = total_cached_tokens.saturating_add(usage.cached_tokens);
                    self.ledger
                        .settle_reservation(
                            &reservation.reservation_id,
                            spent,
                            usage.cached_tokens,
                            false,
                        )
                        .await?;

                    let reason =
                        format!("worker stalled after {idle_secs}s idle (process group killed)");
                    self.ledger
                        .mark_slot_cooling_down(
                            &slot.slot_id,
                            Utc::now() + ChronoDuration::seconds(120),
                            &reason,
                        )
                        .await?;

                    if let Some(wip) = self
                        .capture_dirty_wip(ctx, attempt_no, &raw_log_path, &reason)
                        .await?
                    {
                        latest_wip = Some(wip.clone());
                        wip_snapshots.push(wip);
                    }

                    if handoffs_used >= self.settings.max_handoffs {
                        self.record_circuit_break_suspension(
                            &ctx.task_id,
                            ctx.spec_rev,
                            lease_epoch,
                            PauseReason::QuotaHandoffLimitReached,
                            latest_wip.as_ref().map(|w| w.wip_sha.clone()),
                            serde_json::json!({
                                "max_handoffs": self.settings.max_handoffs,
                                "last_slot": slot.slot_id,
                                "reason": reason,
                            }),
                        )
                        .await?;
                        return Err(KernelError::HandoffLimitReached {
                            max_handoffs: self.settings.max_handoffs,
                        });
                    }

                    handoffs_used += 1;
                    req.excluded_slots.push(slot.slot_id.clone());

                    let next_lease = self
                        .store
                        .acquire_or_takeover_lease(
                            &ctx.task_id,
                            &format!("failover-stall-{}-{}", ctx.subtask.id, handoffs_used),
                            300,
                            true,
                        )
                        .await?;
                    lease_epoch = next_lease.epoch;

                    self.record_handoff_audit_entry(
                        ctx,
                        handoffs_used,
                        &slot.slot_id,
                        None,
                        latest_wip.as_ref(),
                        &reason,
                        Some(&raw_log_path),
                    )
                    .await?;
                }
            }
        }
    }

    async fn capture_dirty_wip(
        &self,
        ctx: &WorkerContext,
        attempt_no: usize,
        raw_log_path: &Path,
        reason: &str,
    ) -> Result<Option<WipSnapshot>> {
        let Some(ref wt) = ctx.worktree_path else {
            return Ok(None);
        };
        let base_sha = GitWorkspaceManager::head_sha(wt).await?;
        let wip_ref = format!(
            "refs/agent-kernel/wip/{}/{}/attempt-{}",
            ctx.task_id, ctx.subtask.id, attempt_no
        );
        let msg = format!("agent-kernel DirtyWip ({}): {}", ctx.subtask.id, reason);
        let (wip_sha, diff_stat, changed_files) =
            GitWorkspaceManager::create_isolated_wip_snapshot(
                &ctx.repo_path,
                wt,
                &base_sha,
                &wip_ref,
                &msg,
            )
            .await?;

        let raw_s = raw_log_path.display().to_string();
        let distilled = DistilledUnverified {
            summary: format!(
                "Predecessor stopped due to: {reason}. Diff stat: {diff_stat}. Inspect raw log before trusting prior changes; reset to base_sha if toxic."
            ),
            raw_log_path: raw_s.clone(),
            verified: false,
        };

        Ok(Some(WipSnapshot {
            wip_kind: WipKind::DirtyWip,
            base_sha,
            wip_ref,
            wip_sha,
            diff_stat,
            changed_files,
            last_failed_cmd: None,
            raw_log_path: Some(raw_s),
            distilled_unverified: Some(distilled),
        }))
    }

    #[allow(clippy::too_many_arguments)]
    async fn record_handoff_audit_entry(
        &self,
        ctx: &WorkerContext,
        handoff_no: usize,
        from_slot_id: &str,
        to_slot_id: Option<&str>,
        wip: Option<&WipSnapshot>,
        reason: &str,
        raw_log_path: Option<&Path>,
    ) -> Result<()> {
        let base_sha = wip
            .map(|w| w.base_sha.clone())
            .unwrap_or_else(|| ctx.handoff.task.base_sha.clone());
        let rec = HandoffAuditRecord {
            id: uuid::Uuid::new_v4().to_string(),
            task_id: ctx.task_id.clone(),
            subtask_id: ctx.subtask.id.clone(),
            handoff_no,
            from_slot_id: from_slot_id.to_string(),
            to_slot_id: to_slot_id.map(ToOwned::to_owned),
            wip_kind: wip.map(|w| w.wip_kind).unwrap_or(WipKind::DirtyWip),
            base_sha,
            wip_ref: wip.map(|w| w.wip_ref.clone()).unwrap_or_default(),
            wip_sha: wip.map(|w| w.wip_sha.clone()).unwrap_or_default(),
            reason: reason.to_string(),
            deterministic_facts: serde_json::json!({
                "diff_stat": wip.map(|w| &w.diff_stat),
                "changed_files": wip.map(|w| &w.changed_files),
            }),
            distilled_summary: wip.and_then(|w| w.distilled_unverified.clone()),
            raw_log_path: raw_log_path.map(|p| p.display().to_string()),
            created_at: Utc::now(),
        };
        self.ledger.record_handoff_audit(&rec).await
    }

    async fn record_circuit_break_suspension(
        &self,
        task_id: &str,
        spec_rev: i64,
        lease_epoch: i64,
        pause_reason: PauseReason,
        bound_candidate_sha: Option<String>,
        options_json: serde_json::Value,
    ) -> Result<()> {
        let susp = SuspensionRecord {
            id: uuid::Uuid::new_v4().to_string(),
            task_id: task_id.to_string(),
            pause_reason,
            resume_stage: TaskStage::Executing,
            bound_spec_rev: spec_rev,
            bound_candidate_sha,
            bound_effect_id: None,
            options_json,
            resolved_at: None,
            resolution_json: None,
            created_at: Utc::now(),
        };
        self.store.suspend_task(susp, lease_epoch).await?;
        Ok(())
    }
}
