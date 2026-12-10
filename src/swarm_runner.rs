use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;

use crate::domain::{KernelError, Result};
use crate::quota::QuotaLedger;
use crate::router::{FailoverExecutor, RoleRoutingPolicy, RoutingRequest};
use crate::worker::{
    AgentWorker, ResolvedModelInfo, SubtaskKind, SubtaskSpec, WorkerContext, WorkerOutput,
};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SwarmSubtaskEntry {
    pub id: String,
    pub kind: SubtaskKind,
    pub description: String,
    #[serde(default)]
    pub depends_on: Vec<String>,
    #[serde(default)]
    pub needs_worktree: bool,
    pub slot: Option<String>,
    pub hypothesis_id: Option<String>,
    pub race_group: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SwarmPlanFile {
    pub subtasks: Vec<SwarmSubtaskEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SubtaskTelemetry {
    pub slot_id: String,
    pub vendor: String,
    pub tokens: u64,
    pub cached_tokens: u64,
    pub handoffs_used: usize,
    #[serde(default)]
    pub model_info: ResolvedModelInfo,
}

/// Filters out sibling subtasks that already completed and strips them from
/// downstream `depends_on` lists so `agent-kernel resume` never repeats finished work.
pub fn filter_incomplete_subtasks(
    initial: Vec<SubtaskSpec>,
    completed_ids: &HashSet<String>,
) -> Vec<SubtaskSpec> {
    initial
        .into_iter()
        .filter(|s| !completed_ids.contains(&s.id))
        .map(|mut s| {
            s.depends_on.retain(|dep| !completed_ids.contains(dep));
            s
        })
        .collect()
}

/// Loads a DAG plan from a `.toml` or `.json` file into `SubtaskSpec` entries
/// plus optional per-subtask slot overrides (`subtask_id -> slot_id`).
pub fn load_swarm_plan(path: &Path) -> Result<(Vec<SubtaskSpec>, HashMap<String, String>)> {
    let raw = std::fs::read_to_string(path)
        .map_err(|e| KernelError::StoreError(format!("read plan {}: {e}", path.display())))?;
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let plan: SwarmPlanFile = if ext == "toml" {
        toml::from_str(&raw)
            .map_err(|e| KernelError::StoreError(format!("parse TOML plan: {e}")))?
    } else {
        serde_json::from_str(&raw)
            .map_err(|e| KernelError::StoreError(format!("parse JSON plan: {e}")))?
    };

    let mut specs = Vec::with_capacity(plan.subtasks.len());
    let mut overrides = HashMap::new();
    for entry in plan.subtasks {
        if let Some(slot) = entry.slot {
            if !slot.trim().is_empty() {
                overrides.insert(entry.id.clone(), slot);
            }
        }
        specs.push(SubtaskSpec {
            id: entry.id,
            kind: entry.kind,
            description: entry.description,
            depends_on: entry.depends_on,
            hypothesis_id: entry.hypothesis_id,
            race_group: entry.race_group,
            needs_worktree: entry.needs_worktree,
            worker_override: None,
        });
    }
    Ok((specs, overrides))
}

pub fn role_key_for_kind(kind: SubtaskKind) -> &'static str {
    match kind {
        SubtaskKind::Investigate => "investigate",
        SubtaskKind::Repro => "repro",
        SubtaskKind::VerifierDesign => "verifier_design",
        SubtaskKind::AmbiguityHunter => "ambiguity_hunter",
        SubtaskKind::Implement => "implement",
        SubtaskKind::RacePrototype => "race_prototype",
        SubtaskKind::SemanticReview => "semantic_review",
    }
}

pub struct RoutedSwarmWorker {
    worker_id: String,
    exec: Arc<FailoverExecutor>,
    ledger: Arc<dyn QuotaLedger>,
    roles: HashMap<String, RoleRoutingPolicy>,
    has_api_payg: bool,
    lease_epoch: i64,
    log_dir: PathBuf,
    slot_overrides: HashMap<String, String>,
    retry_concurrency_wait_ms: u64,
    max_concurrency_retries: usize,
    model_override: Option<String>,
    effort_override: Option<String>,
    telemetry: Arc<Mutex<HashMap<String, SubtaskTelemetry>>>,
}

impl RoutedSwarmWorker {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        exec: Arc<FailoverExecutor>,
        ledger: Arc<dyn QuotaLedger>,
        roles: HashMap<String, RoleRoutingPolicy>,
        has_api_payg: bool,
        lease_epoch: i64,
        log_dir: PathBuf,
        slot_overrides: HashMap<String, String>,
    ) -> Self {
        Self {
            worker_id: "routed-swarm".to_string(),
            exec,
            ledger,
            roles,
            has_api_payg,
            lease_epoch,
            log_dir,
            slot_overrides,
            retry_concurrency_wait_ms: 2000,
            max_concurrency_retries: 60,
            model_override: None,
            effort_override: None,
            telemetry: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    pub fn with_model_override(
        mut self,
        model: Option<String>,
        reasoning_effort: Option<String>,
    ) -> Self {
        self.model_override = model;
        self.effort_override = reasoning_effort;
        self
    }

    pub fn with_concurrency_retry(mut self, wait_ms: u64, max_retries: usize) -> Self {
        self.retry_concurrency_wait_ms = wait_ms;
        self.max_concurrency_retries = max_retries;
        self
    }

    pub async fn telemetry_snapshot(&self) -> HashMap<String, SubtaskTelemetry> {
        self.telemetry.lock().await.clone()
    }
}

#[async_trait]
impl AgentWorker for RoutedSwarmWorker {
    fn worker_id(&self) -> &str {
        &self.worker_id
    }

    async fn execute(&self, ctx: WorkerContext, cancel: CancellationToken) -> Result<WorkerOutput> {
        let mut req = RoutingRequest::for_subtask(&ctx.task_id, &ctx.subtask.id, ctx.subtask.kind);
        let role_key = role_key_for_kind(ctx.subtask.kind);

        if let Some(policy) = self.roles.get(role_key) {
            req.allow_subscription_slots = policy.allow_subscription_slots;
            req.allow_downgrade = policy.allow_downgrade;
            req.failover_mode = policy.failover_mode;
            if let Some(tier) = policy.required_tier {
                req.required_tier = tier;
            }
            if !policy.prefer.is_empty() {
                req.preferred_slots = policy.prefer.clone();
            }
            if policy.mode == "pin" {
                req.pin_slot_or_vendor = policy.pin.clone();
            }
            if req.requested_model.is_none() {
                req.requested_model = policy.model.clone();
            }
            if req.reasoning_effort.is_none() {
                req.reasoning_effort = policy.reasoning_effort.clone();
            }
        }
        if let Some(ref m) = self.model_override {
            req.requested_model = Some(m.clone());
        }
        if let Some(ref e) = self.effort_override {
            req.reasoning_effort = Some(e.clone());
        }

        // Allow local-only subscription pools to handle read-only subtasks without API PAYG slots.
        if !self.has_api_payg {
            req.allow_subscription_slots = true;
        }

        let explicit_slot = self
            .slot_overrides
            .get(&ctx.subtask.id)
            .or_else(|| self.slot_overrides.get(role_key));
        if let Some(slot) = explicit_slot {
            req.pin_slot_or_vendor = Some(slot.clone());
            req.allow_subscription_slots = true;
            req.allow_downgrade = true;
        }

        for attempt in 0..=self.max_concurrency_retries {
            match self
                .exec
                .run_with_failover(
                    &ctx,
                    req.clone(),
                    self.lease_epoch,
                    &self.log_dir,
                    cancel.clone(),
                )
                .await
            {
                Ok(report) => {
                    let vendor = self
                        .ledger
                        .get_slot(&report.final_slot_id)
                        .await
                        .map(|s| s.vendor)
                        .unwrap_or_else(|_| "unknown".to_string());
                    self.telemetry.lock().await.insert(
                        ctx.subtask.id.clone(),
                        SubtaskTelemetry {
                            slot_id: report.final_slot_id,
                            vendor,
                            tokens: report.total_tokens_spent,
                            cached_tokens: report.total_cached_tokens,
                            handoffs_used: report.handoffs_used,
                            model_info: report.model_info,
                        },
                    );
                    return Ok(report.output);
                }
                Err(KernelError::NoEligibleSlot(err_msg))
                    if attempt < self.max_concurrency_retries =>
                {
                    let snapshots = self.ledger.list_slot_snapshots().await?;
                    let any_busy = snapshots.iter().any(|s| s.active_reservations > 0);
                    if !any_busy {
                        return Err(KernelError::NoEligibleSlot(err_msg));
                    }
                    tokio::select! {
                        _ = cancel.cancelled() => {
                            return Err(KernelError::WorkerError(
                                "cancelled while waiting for slot concurrency".into(),
                            ));
                        }
                        _ = tokio::time::sleep(Duration::from_millis(self.retry_concurrency_wait_ms)) => {}
                    }
                }
                Err(err) => return Err(err),
            }
        }

        Err(KernelError::NoEligibleSlot(format!(
            "exceeded concurrency wait retries for subtask '{}'",
            ctx.subtask.id
        )))
    }
}
