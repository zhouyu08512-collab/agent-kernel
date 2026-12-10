use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use chrono::Utc;
use tokio::sync::broadcast;
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

use crate::domain::{
    CandidateArtifact, KernelError, PauseReason, Result, SuspensionRecord, TaskStage,
};
use crate::fact_bus::{FactBus, FactEvent};
use crate::git_workspace::GitWorkspaceManager;
use crate::store::sqlite::{ControlCommandRecord, GateStatus, SqliteStore, TaskGateRecord};
use crate::store::KernelStore;
use crate::worker::{
    compose_repo_context, AgentWorker, SubtaskKind, SubtaskSpec, WorkerContext, WorkerOutput,
};

#[async_trait]
pub trait RuntimeControlSource: Send + Sync {
    async fn list_task_gates(&self, task_id: &str) -> Result<Vec<TaskGateRecord>>;
    async fn set_task_gate(
        &self,
        task_id: &str,
        gate_name: &str,
        status: GateStatus,
        version: i64,
        note: Option<&str>,
    ) -> Result<TaskGateRecord>;
    async fn consume_control_commands(&self, task_id: &str) -> Result<Vec<ControlCommandRecord>>;
}

#[async_trait]
impl RuntimeControlSource for SqliteStore {
    async fn list_task_gates(&self, task_id: &str) -> Result<Vec<TaskGateRecord>> {
        SqliteStore::list_task_gates(self, task_id).await
    }

    async fn set_task_gate(
        &self,
        task_id: &str,
        gate_name: &str,
        status: GateStatus,
        version: i64,
        note: Option<&str>,
    ) -> Result<TaskGateRecord> {
        SqliteStore::set_task_gate(self, task_id, gate_name, status, version, note).await
    }

    async fn consume_control_commands(&self, task_id: &str) -> Result<Vec<ControlCommandRecord>> {
        SqliteStore::consume_control_commands(self, task_id).await
    }
}

#[derive(Debug, Clone, Default)]
pub struct ParallelMetrics {
    pub wall_time_ms: u128,
    pub max_concurrent_agents: usize,
    pub tasks_completed: usize,
    pub tasks_failed: usize,
    pub pruned_branches: usize,
    pub suspended_branches: usize,
    pub per_subtask_ms: HashMap<String, u128>,
}

#[derive(Debug)]
pub struct SwarmRunReport {
    pub metrics: ParallelMetrics,
    pub outputs: HashMap<String, WorkerOutput>,
    pub candidate_shas: Vec<String>,
    pub suspensions: Vec<SuspensionRecord>,
    pub blocked_by_gate: Option<String>,
    pub blocked_subtasks: Vec<String>,
    pub cancelled_by_human: bool,
    pub injected_notes: Vec<String>,
}

struct RunningTask {
    spec: SubtaskSpec,
    cancel: CancellationToken,
    worktree_dir: Option<PathBuf>,
}

struct TaskFinishMsg {
    subtask_id: String,
    worker_id: String,
    elapsed_ms: u128,
    result: Result<WorkerOutput>,
}

pub struct SwarmScheduler {
    store: Arc<dyn KernelStore>,
    fact_bus: FactBus,
    workers: HashMap<String, Arc<dyn AgentWorker>>,
    default_worker_id: String,
    policies_dir: Option<PathBuf>,
    control_source: Option<Arc<dyn RuntimeControlSource>>,
    enforce_intent_gate: bool,
}

impl SwarmScheduler {
    pub fn new(
        store: Arc<dyn KernelStore>,
        fact_bus: FactBus,
        default_worker: Arc<dyn AgentWorker>,
        policies_dir: Option<PathBuf>,
    ) -> Self {
        let default_id = default_worker.worker_id().to_string();
        let mut workers = HashMap::new();
        workers.insert(default_id.clone(), default_worker);
        Self {
            store,
            fact_bus,
            workers,
            default_worker_id: default_id,
            policies_dir,
            control_source: None,
            enforce_intent_gate: false,
        }
    }

    pub fn with_control_source(mut self, control_source: Arc<dyn RuntimeControlSource>) -> Self {
        self.control_source = Some(control_source);
        self
    }

    pub fn with_strict_intent_gate(mut self, enforce: bool) -> Self {
        self.enforce_intent_gate = enforce;
        self
    }

    pub fn register_worker(&mut self, worker: Arc<dyn AgentWorker>) {
        self.workers.insert(worker.worker_id().to_string(), worker);
    }

    /// Runs a dependency DAG with NO artificial cap on concurrent agents.
    /// Listens concurrently on `FactBus` to prune falsified hypotheses, cancel losing
    /// race branches, and suspend ambiguity-impacted subtasks in real time.
    pub async fn run_dag(
        &self,
        task_id: &str,
        lease_epoch: i64,
        repo_path: PathBuf,
        worktree_root: PathBuf,
        initial_subtasks: Vec<SubtaskSpec>,
    ) -> Result<SwarmRunReport> {
        let start = Instant::now();
        let handoff = self.store.build_handoff_bundle(task_id).await?;
        let base_sha = handoff.task.base_sha.clone();
        let spec_rev = handoff.latest_spec.spec_rev;
        let mut effective_prompt = handoff.latest_spec.raw_user_prompt.clone();

        let mut pending: HashMap<String, SubtaskSpec> = initial_subtasks
            .into_iter()
            .map(|s| (s.id.clone(), s))
            .collect();
        let mut running: HashMap<String, RunningTask> = HashMap::new();
        let mut completed: HashSet<String> = HashSet::new();
        let mut falsified_hypotheses: HashSet<String> = HashSet::new();
        let mut won_race_groups: HashSet<String> = HashSet::new();

        let mut outputs: HashMap<String, WorkerOutput> = HashMap::new();
        let mut candidate_shas: Vec<String> = Vec::new();
        let mut suspensions: Vec<SuspensionRecord> = Vec::new();
        let mut metrics = ParallelMetrics::default();
        let mut blocked_by_gate: Option<String> = None;
        let mut blocked_subtasks: Vec<String> = Vec::new();
        let mut paused = false;
        let mut cancelled_by_human = false;
        let mut injected_notes: Vec<String> = Vec::new();

        let mut join_set: JoinSet<TaskFinishMsg> = JoinSet::new();
        let mut bus_rx = self.fact_bus.subscribe();

        loop {
            // 0. Poll live runtime control commands (pause / resume / cancel / inject_note / gates).
            if let Some(ref ctrl) = self.control_source {
                let cmds = ctrl.consume_control_commands(task_id).await?;
                for cmd in cmds {
                    match cmd.command_type.as_str() {
                        "pause" => {
                            paused = true;
                        }
                        "resume" => {
                            paused = false;
                        }
                        "cancel" => {
                            cancelled_by_human = true;
                            paused = false;
                            pending.clear();
                            for rt in running.values() {
                                rt.cancel.cancel();
                            }
                        }
                        "inject_note" => {
                            if let Some(note) = cmd.payload {
                                let trimmed = note.trim().to_string();
                                if !trimmed.is_empty() {
                                    effective_prompt
                                        .push_str(&format!("\n\n[Director Live Note]: {trimmed}"));
                                    injected_notes.push(trimmed);
                                }
                            }
                        }
                        "approve_gate" => {
                            let gate_name = cmd
                                .payload
                                .as_deref()
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .unwrap_or("intent");
                            let _ = ctrl
                                .set_task_gate(
                                    task_id,
                                    gate_name,
                                    GateStatus::Approved,
                                    1,
                                    Some("approved via live control"),
                                )
                                .await?;
                        }
                        "reject_gate" => {
                            let gate_name = cmd
                                .payload
                                .as_deref()
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .unwrap_or("intent");
                            let _ = ctrl
                                .set_task_gate(
                                    task_id,
                                    gate_name,
                                    GateStatus::Rejected,
                                    1,
                                    Some("rejected via live control"),
                                )
                                .await?;
                        }
                        _ => {}
                    }
                }
            }

            // 1. Prune any pending subtasks whose hypothesis was falsified or race already won.
            let pending_ids: Vec<String> = pending.keys().cloned().collect();
            for id in pending_ids {
                let remove_reason = pending.get(&id).and_then(|s| {
                    if let Some(ref hyp) = s.hypothesis_id {
                        if falsified_hypotheses.contains(hyp) {
                            return Some("falsified hypothesis");
                        }
                    }
                    if let Some(ref rg) = s.race_group {
                        if won_race_groups.contains(rg) {
                            return Some("race already won");
                        }
                    }
                    None
                });
                if remove_reason.is_some() {
                    pending.remove(&id);
                    metrics.pruned_branches += 1;
                }
            }

            let intent_gate_open = if self.enforce_intent_gate {
                if let Some(ref ctrl) = self.control_source {
                    let gates = ctrl.list_task_gates(task_id).await?;
                    gates
                        .into_iter()
                        .find(|g| g.gate_name == "intent")
                        .map(|g| {
                            matches!(g.status, GateStatus::Approved | GateStatus::NotApplicable)
                        })
                        .unwrap_or(false)
                } else {
                    false
                }
            } else {
                true
            };

            // 2. Spawn ALL dependency-ready & gate-permitted subtasks concurrently.
            let mut dep_ready_ids: Vec<String> = pending
                .iter()
                .filter(|(_, s)| s.depends_on.iter().all(|dep| completed.contains(dep)))
                .map(|(id, _)| id.clone())
                .collect();
            dep_ready_ids.sort();

            let mut ready_ids: Vec<String> = Vec::new();
            let mut gate_held_ids: Vec<String> = Vec::new();
            if !paused && !cancelled_by_human {
                for id in dep_ready_ids {
                    let kind = pending.get(&id).map(|s| s.kind);
                    let requires_intent = matches!(
                        kind,
                        Some(
                            SubtaskKind::Implement
                                | SubtaskKind::RacePrototype
                                | SubtaskKind::SemanticReview
                        )
                    );
                    if requires_intent && !intent_gate_open {
                        gate_held_ids.push(id);
                    } else {
                        ready_ids.push(id);
                    }
                }
            }

            for id in ready_ids {
                let spec = pending.remove(&id).expect("ready key exists");
                let worker_key = spec
                    .worker_override
                    .as_deref()
                    .unwrap_or(&self.default_worker_id);
                let worker = self
                    .workers
                    .get(worker_key)
                    .ok_or_else(|| {
                        KernelError::WorkerError(format!("worker '{worker_key}' not registered"))
                    })?
                    .clone();

                let worktree_dir = if spec.needs_worktree {
                    let wt = worktree_root.join(format!("{task_id}-{}", spec.id));
                    let branch = format!("kernel/{task_id}/{}", spec.id);
                    GitWorkspaceManager::create_worktree(&repo_path, &wt, &base_sha, Some(&branch))
                        .await?;
                    Some(wt)
                } else {
                    None
                };

                let cancel = CancellationToken::new();
                let ctx = WorkerContext {
                    task_id: task_id.to_string(),
                    spec_rev,
                    raw_user_prompt: effective_prompt.clone(),
                    subtask: spec.clone(),
                    repo_path: repo_path.clone(),
                    worktree_path: worktree_dir.clone(),
                    handoff: handoff.clone(),
                    policy_text: compose_repo_context(
                        &repo_path,
                        self.policies_dir.as_deref(),
                        spec.kind,
                    ),
                    fact_bus: self.fact_bus.clone(),
                };

                running.insert(
                    spec.id.clone(),
                    RunningTask {
                        spec: spec.clone(),
                        cancel: cancel.clone(),
                        worktree_dir,
                    },
                );

                metrics.max_concurrent_agents = metrics.max_concurrent_agents.max(running.len());

                let subtask_id = spec.id.clone();
                let worker_id = worker.worker_id().to_string();
                join_set.spawn(async move {
                    let t0 = Instant::now();
                    let result = worker.execute(ctx, cancel).await;
                    TaskFinishMsg {
                        subtask_id,
                        worker_id,
                        elapsed_ms: t0.elapsed().as_millis(),
                        result,
                    }
                });
            }

            if running.is_empty() && pending.is_empty() {
                break;
            }
            if running.is_empty() && paused && !cancelled_by_human {
                tokio::time::sleep(Duration::from_millis(100)).await;
                continue;
            }
            if running.is_empty() && !gate_held_ids.is_empty() {
                let mut blocked_ids: Vec<String> = pending.keys().cloned().collect();
                blocked_ids.sort();
                blocked_by_gate = Some("intent".to_string());
                blocked_subtasks = blocked_ids;
                break;
            }
            if running.is_empty() && !pending.is_empty() {
                return Err(KernelError::WorkerError(
                    "DAG deadlock or blocked dependencies in pending subtasks".into(),
                ));
            }

            // 3. Select between task completion, FactBus preemption signals, and live control polling.
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_millis(50)), if self.control_source.is_some() => {
                    continue;
                }
                Some(joined) = join_set.join_next() => {
                    let msg = joined.map_err(|e| KernelError::WorkerError(e.to_string()))?;
                    let finished_task = running.remove(&msg.subtask_id);
                    metrics.per_subtask_ms.insert(msg.subtask_id.clone(), msg.elapsed_ms);

                    match msg.result {
                        Ok(out) => {
                            metrics.tasks_completed += 1;
                            if let Some(ref sha) = out.candidate_sha {
                                candidate_shas.push(sha.clone());
                                let cand = CandidateArtifact {
                                    id: uuid::Uuid::new_v4().to_string(),
                                    task_id: task_id.to_string(),
                                    spec_rev,
                                    subtask_id: msg.subtask_id.clone(),
                                    worker_id: msg.worker_id.clone(),
                                    base_sha: base_sha.clone(),
                                    candidate_sha: sha.clone(),
                                    combined_tree_sha: None,
                                    claims: out.claims.clone(),
                                    created_at: Utc::now(),
                                };
                                self.store.submit_candidate(cand, lease_epoch).await?;
                            }
                            for dyn_sub in &out.proposed_subtasks {
                                if !completed.contains(&dyn_sub.id)
                                    && !running.contains_key(&dyn_sub.id)
                                    && !pending.contains_key(&dyn_sub.id)
                                {
                                    pending.insert(dyn_sub.id.clone(), dyn_sub.clone());
                                }
                            }
                            outputs.insert(msg.subtask_id.clone(), out);
                            completed.insert(msg.subtask_id);
                        }
                        Err(e) => {
                            // If this task was cancelled by preemption, count as pruned, not error.
                            let was_cancelled = finished_task
                                .as_ref()
                                .map(|t| t.cancel.is_cancelled())
                                .unwrap_or(false);
                            if was_cancelled {
                                completed.insert(msg.subtask_id);
                            } else {
                                metrics.tasks_failed += 1;
                                return Err(e);
                            }
                        }
                    }

                    if let Some(rt) = finished_task {
                        if let Some(wt) = rt.worktree_dir {
                            let _ = GitWorkspaceManager::remove_worktree(&repo_path, &wt).await;
                        }
                    }
                }

                bus_res = bus_rx.recv() => {
                    match bus_res {
                        Ok(FactEvent::HypothesisFalsified { hypothesis_id, .. }) => {
                            falsified_hypotheses.insert(hypothesis_id.clone());
                            for rt in running.values() {
                                if rt.spec.hypothesis_id.as_deref() == Some(&hypothesis_id)
                                    && !rt.cancel.is_cancelled()
                                {
                                    rt.cancel.cancel();
                                    metrics.pruned_branches += 1;
                                }
                            }
                        }
                        Ok(FactEvent::RaceWinnerFound { race_group, winner_subtask_id, .. }) => {
                            won_race_groups.insert(race_group.clone());
                            for (sid, rt) in &running {
                                if rt.spec.race_group.as_deref() == Some(&race_group)
                                    && sid != &winner_subtask_id
                                    && !rt.cancel.is_cancelled()
                                {
                                    rt.cancel.cancel();
                                    metrics.pruned_branches += 1;
                                }
                            }
                        }
                        Ok(FactEvent::AmbiguityFound { question, option_a, option_b, affected_subtasks, .. }) => {
                            // Suspend ONLY affected subtasks; unaffected branches continue running!
                            for target_id in &affected_subtasks {
                                if let Some(rt) = running.get(target_id) {
                                    if !rt.cancel.is_cancelled() {
                                        rt.cancel.cancel();
                                        metrics.suspended_branches += 1;
                                    }
                                }
                                pending.remove(target_id);
                            }
                            let susp = SuspensionRecord {
                                id: uuid::Uuid::new_v4().to_string(),
                                task_id: task_id.to_string(),
                                pause_reason: PauseReason::AmbiguityDisambiguation,
                                resume_stage: TaskStage::Executing,
                                bound_spec_rev: spec_rev,
                                bound_candidate_sha: None,
                                bound_effect_id: None,
                                options_json: serde_json::json!({
                                    "question": question,
                                    "option_a": option_a,
                                    "option_b": option_b,
                                    "affected_subtasks": affected_subtasks,
                                }),
                                resolved_at: None,
                                resolution_json: None,
                                created_at: Utc::now(),
                            };
                            let saved = self.store.suspend_task(susp, lease_epoch).await?;
                            suspensions.push(saved);
                        }
                        Ok(_) => {}
                        Err(broadcast::error::RecvError::Lagged(_)) => {}
                        Err(broadcast::error::RecvError::Closed) => {}
                    }
                }
            }
        }

        metrics.wall_time_ms = start.elapsed().as_millis();
        Ok(SwarmRunReport {
            metrics,
            outputs,
            candidate_shas,
            suspensions,
            blocked_by_gate,
            blocked_subtasks,
            cancelled_by_human,
            injected_notes,
        })
    }
}
