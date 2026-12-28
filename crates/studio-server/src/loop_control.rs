use crate::studio_runtime::{now_epoch_ms, switch_scope_and_emit, AuthQuery, StudioAppState};
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;
use studio_gateway::activity_timeline::{ActivityKind, ActivityStatus, ActivityStep};
use studio_gateway::live_adapters::ContextUsage;
use studio_glacier::egress_client::{scan_payload_for_secrets, sha256_hex};
use studio_glacier::kernel_store::{OutboxLane, StoredContextCheckpoint, StoredMessage};
use studio_orchestrator::governance::PermissionMode;
use studio_orchestrator::group_routing::{GroupChatMode, HandoffProposal};
use studio_orchestrator::handoff_and_loop::{
    context_over_threshold, evaluate_autonomous_loop, evaluate_checkpoint_trust,
    normalize_failure_signature, render_rotation_handoff, soft_reminder_reasons,
    validate_structured_handoff, CheckpointTrust, ContextCheckpoint, HandoffError,
    LoopControlAction, LoopControlConfig, LoopStepSnapshot, SoftReminderReason,
    StructuredHandoffPacket, COLD_WAKE_COST_MULTIPLIER, PROVENANCE_ASSUMED, PROVENANCE_READ,
    PROVENANCE_RUN,
};
use studio_seams::{DelegationPermission, RoleId};

const MAX_TOTAL_HANDOFF_HOPS: u8 = 12;
const MAX_CHECKPOINT_ENTRIES: usize = 200;
const REASON_REPEATED_FAILURE: &str = "repeated_failure";
const REASON_NO_PROGRESS: &str = "no_progress";
const REASON_CONTEXT: &str = "context_threshold";
const REASON_HARD_CAP: &str = "unattended_45min_hard_cap";

static CHECKPOINT_SEQ: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HaltLevel {
    Paused,
    Stopped,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoopHalt {
    pub level: HaltLevel,
    pub reason: String,
    pub detail: String,
    pub route: String,
    pub at_ms: u64,
    pub checkpoint_id: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ThreadLoopState {
    pub turns: u64,
    pub tokens_total: u64,
    pub last_turn_ended_at_ms: u64,
    pub context_tokens: u64,
    pub context_window_tokens: u64,
    pub unattended_started_at_ms: Option<u64>,
    pub failure_signature: Option<String>,
    pub failure_detail: Option<String>,
    pub repeated_failures: u8,
    pub last_unattended_reply_sha: Option<String>,
    pub token_reminder_bucket: u64,
    pub context_pause_waived: bool,
    pub halt: Option<LoopHalt>,
}

#[derive(Debug, Clone)]
pub struct TurnScope {
    pub workspace_id: String,
    pub thread_id: String,
    pub unattended: bool,
    pub route: String,
}

#[derive(Debug)]
pub struct PreTurn {
    pub reminders: Vec<SoftReminderReason>,
    pub unattended_deadline_ms: Option<u64>,
}

#[derive(Debug)]
pub struct TurnOutcome<'a> {
    pub label: &'a str,
    pub has_receipt: bool,
    pub reply: &'a str,
    pub steps: &'a [ActivityStep],
    pub usage_tokens: u64,
    pub context: Option<ContextUsage>,
    pub latency_ms: u64,
}

impl TurnOutcome<'_> {
    pub fn failed(&self) -> bool {
        match self.label {
            "confirmed" => false,
            "unconfirmed" => !self.has_receipt,
            _ => true,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct LoopReport {
    pub reminders: Vec<SoftReminderReason>,
    pub halt: Option<LoopHalt>,
}

fn load_state(state: &StudioAppState, ws: &str, thr: &str) -> ThreadLoopState {
    state
        .kernel_store
        .lock()
        .ok()
        .and_then(|s| s.get_thread_loop_state(ws, thr).ok().flatten())
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default()
}

fn save_state(
    state: &StudioAppState,
    ws: &str,
    thr: &str,
    st: &ThreadLoopState,
) -> Result<(), String> {
    let raw = serde_json::to_string(st).map_err(|e| e.to_string())?;
    state
        .kernel_store
        .lock()
        .map_err(|_| "kernel_store_lock_poisoned".to_string())?
        .save_thread_loop_state(ws, thr, &raw, now_epoch_ms())
        .map_err(|e| e.to_string())
}

fn config_for(state: &StudioAppState, unattended: bool) -> LoopControlConfig {
    let base = state.loop_config.lock().map(|c| *c).unwrap_or_default();
    LoopControlConfig {
        unattended_mode: unattended,
        ..base
    }
}

fn error(status: StatusCode, body: Value) -> Response {
    (status, Json(body)).into_response()
}

fn conflict(code: &str) -> Response {
    error(StatusCode::CONFLICT, json!({"ok": false, "error": code}))
}

fn store_failure(detail: String) -> Response {
    error(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"ok": false, "error": "loop_state_unavailable", "detail": detail}),
    )
}

fn halt_response(halt: &LoopHalt) -> Response {
    let code = match halt.level {
        HaltLevel::Paused => "loop_paused",
        HaltLevel::Stopped => "loop_stopped",
    };
    error(
        StatusCode::CONFLICT,
        json!({
            "ok": false,
            "error": code,
            "reason": halt.reason,
            "detail": halt.detail,
            "checkpoint_id": halt.checkpoint_id,
            "halt": halt
        }),
    )
}

fn emit_signal(
    state: &StudioAppState,
    ws: &str,
    thr: &str,
    reminders: &[SoftReminderReason],
    halt: Option<&LoopHalt>,
) {
    let lane = if halt.is_some() {
        OutboxLane::Audit
    } else {
        OutboxLane::Telemetry
    };
    state.emit_push_in_lane(
        lane,
        "loop_signal",
        json!({
            "workspace_id": ws,
            "thread_id": thr,
            "reminders": reminders,
            "cold_wake_cost_multiplier": COLD_WAKE_COST_MULTIPLIER,
            "halt": halt
        }),
    );
}

fn human_changed_route(scope: &TurnScope, halt: &LoopHalt) -> bool {
    !scope.unattended && halt.reason == REASON_REPEATED_FAILURE && halt.route != scope.route
}

pub fn halted_response(state: &StudioAppState, scope: &TurnScope) -> Option<Response> {
    let halt = load_state(state, &scope.workspace_id, &scope.thread_id).halt?;
    (!human_changed_route(scope, &halt)).then(|| halt_response(&halt))
}

fn authorization_expired(state: &StudioAppState, scope: &TurnScope, since_ms: u64) -> bool {
    let now = now_epoch_ms();
    state
        .kernel_store
        .lock()
        .ok()
        .and_then(|s| {
            s.list_approval_tickets(&scope.workspace_id, &scope.thread_id)
                .ok()
        })
        .unwrap_or_default()
        .iter()
        .any(|t| {
            t.created_at_ms >= since_ms
                && (t.status == "expired" || (t.status == "pending" && t.expires_at_ms <= now))
        })
}

fn stop_detail(reason: &str) -> String {
    match reason {
        "estop_engaged" => "当前任务已失效",
        "authorization_expired" => "本次无人值守运行等待的审批已过期",
        "budget_exhausted" => "任务预算已用完",
        "permission_violation" => "无人值守运行请求了未获批准的操作",
        REASON_HARD_CAP => "无人值守运行达到时长上限",
        "unattended_persistent_forbidden" => "无人值守运行禁止使用 persistent",
        _ => "循环控制已停止本会话",
    }
    .to_string()
}

fn halt_thread(
    state: &StudioAppState,
    scope: &TurnScope,
    st: &mut ThreadLoopState,
    level: HaltLevel,
    reason: &str,
    detail: String,
) -> LoopHalt {
    let checkpoint_id = create_checkpoint(
        state,
        &scope.workspace_id,
        &scope.thread_id,
        reason,
        CheckpointInput::default(),
        st,
    )
    .ok()
    .map(|c| c.checkpoint_id);
    let halt = LoopHalt {
        level,
        reason: reason.to_string(),
        detail,
        route: scope.route.clone(),
        at_ms: now_epoch_ms(),
        checkpoint_id,
    };
    st.halt = Some(halt.clone());
    halt
}

pub fn stop_thread(state: &StudioAppState, scope: &TurnScope, reason: &str) {
    let (ws, thr) = (&scope.workspace_id, &scope.thread_id);
    let mut st = load_state(state, ws, thr);
    if st.halt.is_some() {
        return;
    }
    let detail = stop_detail(reason);
    let halt = halt_thread(state, scope, &mut st, HaltLevel::Stopped, reason, detail);
    let _ = save_state(state, ws, thr, &st);
    emit_signal(state, ws, thr, &[], Some(&halt));
}

pub fn gate_turn(state: &StudioAppState, scope: &TurnScope) -> Result<PreTurn, Response> {
    let (ws, thr) = (&scope.workspace_id, &scope.thread_id);
    let mut st = load_state(state, ws, thr);
    let now = now_epoch_ms();
    if let Some(halt) = st.halt.clone() {
        if !human_changed_route(scope, &halt) {
            return Err(halt_response(&halt));
        }
        st.halt = None;
        st.repeated_failures = 0;
        st.failure_signature = None;
    }
    let started = if scope.unattended {
        *st.unattended_started_at_ms.get_or_insert(now)
    } else {
        st.unattended_started_at_ms = None;
        st.last_unattended_reply_sha = None;
        now
    };
    let cfg = config_for(state, scope.unattended);
    let had_context = st.last_turn_ended_at_ms > 0 && st.context_tokens > 0;
    let snap = LoopStepSnapshot {
        elapsed_secs: now.saturating_sub(started) / 1000,
        idle_secs: if had_context {
            now.saturating_sub(st.last_turn_ended_at_ms) / 1000
        } else {
            0
        },
        authorization_expired: scope.unattended && authorization_expired(state, scope, started),
        estop_engaged: state.estop.is_engaged(),
        ..Default::default()
    };
    if let LoopControlAction::HardStop(reason) = evaluate_autonomous_loop(&cfg, &snap) {
        let detail = stop_detail(reason);
        let halt = halt_thread(state, scope, &mut st, HaltLevel::Stopped, reason, detail);
        save_state(state, ws, thr, &st).map_err(store_failure)?;
        emit_signal(state, ws, thr, &[], Some(&halt));
        return Err(halt_response(&halt));
    }
    save_state(state, ws, thr, &st).map_err(store_failure)?;
    let reminders = soft_reminder_reasons(&cfg, &snap);
    if !reminders.is_empty() {
        emit_signal(state, ws, thr, &reminders, None);
    }
    Ok(PreTurn {
        reminders,
        unattended_deadline_ms: scope
            .unattended
            .then(|| started.saturating_add(cfg.max_unattended_secs.saturating_mul(1000))),
    })
}

pub fn spawn_unattended_watchdog(
    state: &Arc<StudioAppState>,
    scope: &TurnScope,
    request_id: &str,
    deadline_ms: u64,
) -> tokio::task::JoinHandle<()> {
    let state = Arc::clone(state);
    let scope = scope.clone();
    let request_id = request_id.to_string();
    tokio::spawn(async move {
        let wait = deadline_ms.saturating_sub(now_epoch_ms());
        tokio::time::sleep(Duration::from_millis(wait)).await;
        let still_ours = state
            .active_turn_cancel
            .lock()
            .is_ok_and(|slot| slot.as_ref().is_some_and(|c| c.request_id == request_id));
        if still_ours {
            stop_thread(&state, &scope, REASON_HARD_CAP);
            state.trigger_control_stop(REASON_HARD_CAP);
        }
    })
}

fn note_failure(st: &mut ThreadLoopState, scope: &TurnScope, out: &TurnOutcome<'_>) {
    let reply_sha = sha256_hex(out.reply.trim().as_bytes());
    let stalled = scope.unattended
        && !out.failed()
        && st.last_unattended_reply_sha.as_deref() == Some(reply_sha.as_str());
    let signature = if out.failed() {
        Some(normalize_failure_signature(
            &format!("{}|{}", scope.route, out.label),
            out.reply,
        ))
    } else if stalled {
        Some(format!("{}|{REASON_NO_PROGRESS}", scope.route))
    } else {
        None
    };
    if scope.unattended {
        st.last_unattended_reply_sha = Some(reply_sha);
    }
    match signature {
        Some(sig) if st.failure_signature.as_ref() == Some(&sig) => {
            st.repeated_failures = st.repeated_failures.saturating_add(1);
        }
        Some(sig) => {
            // RATIONALE: a repeated answer already is the second identical result, so it counts as two.
            st.repeated_failures = if stalled { 2 } else { 1 };
            st.failure_signature = Some(sig);
        }
        None => {
            st.repeated_failures = 0;
            st.failure_signature = None;
        }
    }
    st.failure_detail = st
        .failure_signature
        .is_some()
        .then(|| out.reply.trim().chars().take(300).collect());
}

pub fn finish_turn(state: &StudioAppState, scope: &TurnScope, out: &TurnOutcome<'_>) -> LoopReport {
    let (ws, thr) = (&scope.workspace_id, &scope.thread_id);
    let mut st = load_state(state, ws, thr);
    let cfg = config_for(state, scope.unattended);
    let now = now_epoch_ms();
    st.turns = st.turns.saturating_add(1);
    st.tokens_total = st.tokens_total.saturating_add(out.usage_tokens);
    st.last_turn_ended_at_ms = now;
    if let Some(usage) = out.context {
        st.context_tokens = usage.context_tokens;
        st.context_window_tokens = usage.window_tokens;
    }
    note_failure(&mut st, scope, out);

    let bucket = st
        .context_tokens
        .checked_div(cfg.soft_token_threshold)
        .unwrap_or(0);
    let mut snap = LoopStepSnapshot {
        tokens_used: if bucket > st.token_reminder_bucket {
            st.context_tokens
        } else {
            0
        },
        elapsed_secs: st
            .unattended_started_at_ms
            .map_or(0, |t| now.saturating_sub(t) / 1000),
        turn_elapsed_secs: out.latency_ms / 1000,
        repeated_same_failure_count: st.repeated_failures,
        context_tokens: st.context_tokens,
        context_window_tokens: st.context_window_tokens,
        permission_violation: scope.unattended
            && (matches!(out.label, "egress_blocked" | "billing_policy_blocked")
                || out
                    .steps
                    .iter()
                    .any(|s| s.status == ActivityStatus::Declined)),
        estop_engaged: state.estop.is_engaged(),
        ..Default::default()
    };
    st.token_reminder_bucket = bucket;
    if !context_over_threshold(&cfg, &snap) {
        st.context_pause_waived = false;
    } else if st.context_pause_waived && !scope.unattended {
        snap.context_window_tokens = 0;
    }

    let halt = match evaluate_autonomous_loop(&cfg, &snap) {
        LoopControlAction::HardStop(reason) => Some(halt_thread(
            state,
            scope,
            &mut st,
            HaltLevel::Stopped,
            reason,
            stop_detail(reason),
        )),
        LoopControlAction::PauseAndRotateContext => {
            let (reason, detail) = if st.repeated_failures >= cfg.max_repeated_failure_signatures {
                let stalled = st
                    .failure_signature
                    .as_deref()
                    .is_some_and(|s| s.ends_with(REASON_NO_PROGRESS));
                let shown = st.failure_detail.clone().unwrap_or_default();
                if stalled {
                    (REASON_NO_PROGRESS, format!("连续两次得到相同结果：{shown}"))
                } else {
                    (
                        REASON_REPEATED_FAILURE,
                        format!("连续两次相同失败：{shown}"),
                    )
                }
            } else {
                let percent = st.context_tokens.saturating_mul(100) / st.context_window_tokens;
                (REASON_CONTEXT, format!("上下文已用 {percent}%"))
            };
            Some(halt_thread(
                state,
                scope,
                &mut st,
                HaltLevel::Paused,
                reason,
                detail,
            ))
        }
        LoopControlAction::SoftReminder | LoopControlAction::Continue => None,
    };
    let reminders = soft_reminder_reasons(&cfg, &snap);
    let _ = save_state(state, ws, thr, &st);
    if halt.is_some() || !reminders.is_empty() {
        emit_signal(state, ws, thr, &reminders, halt.as_ref());
    }
    LoopReport { reminders, halt }
}

pub fn redact_step(step: &ActivityStep, env: &BTreeMap<String, String>) -> ActivityStep {
    let mut out = step.clone();
    out.title = redact(&step.title, env);
    out.detail = step.detail.as_deref().map(|d| redact(d, env));
    for file in &mut out.files {
        file.path = redact(&file.path, env);
    }
    out
}

fn redact(text: &str, env: &BTreeMap<String, String>) -> String {
    if scan_payload_for_secrets(text, env).is_err() {
        "[已隐藏：疑似包含密钥]".to_string()
    } else {
        text.to_string()
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct CheckpointInput {
    active_decisions: Vec<String>,
    reversals_do_not_repeat: Vec<String>,
    provenance_refs: Vec<String>,
    summary_lines: Vec<String>,
}

fn git_line(state: &StudioAppState, ws: &str, args: &[&str]) -> Option<String> {
    let root = state.workspace_root_for(ws).ok()?;
    let out = studio_workbench::safe_git::git(&root, args).output().ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim_end().to_string())
}

fn current_head(state: &StudioAppState, ws: &str) -> String {
    git_line(state, ws, &["rev-parse", "HEAD"]).unwrap_or_default()
}

fn provenance_from_steps(messages: &[StoredMessage]) -> Vec<String> {
    let mut seen = BTreeSet::new();
    let mut refs = Vec::new();
    for msg in messages.iter().rev() {
        let steps: Vec<ActivityStep> =
            serde_json::from_str(&msg.activity_steps_json).unwrap_or_default();
        for step in steps.iter().rev() {
            let entries: Vec<String> = match (step.kind, step.status) {
                (ActivityKind::Command, ActivityStatus::Completed) => {
                    vec![format!("{PROVENANCE_RUN}: {}", step.title)]
                }
                (ActivityKind::Command, ActivityStatus::Failed) => {
                    vec![format!("{PROVENANCE_RUN}: {}（执行失败）", step.title)]
                }
                (ActivityKind::Read | ActivityKind::FileChange, ActivityStatus::Completed) => step
                    .files
                    .iter()
                    .map(|f| {
                        let note = if step.kind == ActivityKind::FileChange {
                            format!("（已修改 +{} -{}）", f.added, f.removed)
                        } else {
                            String::new()
                        };
                        format!("{PROVENANCE_READ}: {}{note}", f.path)
                    })
                    .collect(),
                _ => Vec::new(),
            };
            for entry in entries {
                if refs.len() < MAX_CHECKPOINT_ENTRIES && seen.insert(entry.clone()) {
                    refs.push(entry);
                }
            }
        }
    }
    refs
}

fn decision_entries(state: &StudioAppState, ws: &str, thr: &str) -> (Vec<String>, Vec<String>) {
    let snap = state.orchestrator.lock().ok().map(|o| o.snapshot());
    let mut active = Vec::new();
    let mut reversed = Vec::new();
    if let Some(snap) = snap {
        let mut records: Vec<_> = snap.decisions.values().collect();
        records.sort_by_key(|d| std::cmp::Reverse(d.revision));
        for d in &records {
            if d.active {
                active.push(format!("{}: {}", d.decision_id, d.summary));
                continue;
            }
            let successor = records
                .iter()
                .find(|n| Some(n.revision) == d.invalidated_by_revision)
                .map_or("已撤销".to_string(), |n| {
                    format!("{}: {}", n.decision_id, n.summary)
                });
            reversed.push(format!(
                "~~{}: {}~~ → {successor}（用户改向）",
                d.decision_id, d.summary
            ));
        }
        for p in snap.rejected_proposals.values() {
            reversed.push(format!(
                "~~提案 {}~~ → 不再提出（{}）",
                p.proposal_key, p.reason
            ));
        }
    }
    let tickets = state
        .kernel_store
        .lock()
        .ok()
        .and_then(|s| s.list_approval_tickets(ws, thr).ok())
        .unwrap_or_default();
    for t in tickets.iter().filter(|t| t.status == "rejected") {
        let why = t.decision_reason.as_deref().unwrap_or("用户拒绝");
        reversed.push(format!(
            "~~{}: {}~~ → 不再执行（{why}）",
            t.tool_name, t.summary
        ));
    }
    (active, reversed)
}

fn summary_entries(
    state: &StudioAppState,
    ws: &str,
    messages: &[StoredMessage],
    st: &ThreadLoopState,
) -> Vec<String> {
    let first_user = messages.iter().find(|m| m.role == "user");
    let last = |role: &str| messages.iter().rev().find(|m| m.role == role);
    let mut lines = Vec::new();
    if let Some(m) = first_user {
        lines.push(format!("目标（首条请求）：{}", m.content));
    }
    if let Some(m) = last("user").filter(|m| first_user.is_none_or(|f| f.seq != m.seq)) {
        lines.push(format!("最近请求：{}", m.content));
    }
    if let Some(m) = last("assistant") {
        lines.push(format!("最近回复：{}", m.content));
    }
    if let Some(ref detail) = st.failure_detail {
        lines.push(format!(
            "未解决的失败（{} 次）：{detail}",
            st.repeated_failures
        ));
    }
    let dirty = git_line(state, ws, &["status", "--short"]).map_or(0, |s| s.lines().count());
    lines.push(format!(
        "会话共 {} 条消息；未提交文件 {dirty} 个",
        messages.len()
    ));
    lines
}

#[derive(Debug)]
pub struct CheckpointView {
    pub checkpoint_id: String,
    pub checkpoint: ContextCheckpoint,
    pub markdown: String,
    pub path: String,
}

fn merge_entries(generated: Vec<String>, extra: Vec<String>) -> Vec<String> {
    let env: BTreeMap<String, String> = std::env::vars().collect();
    extra
        .into_iter()
        .map(|e| e.trim().to_string())
        .filter(|e| !e.is_empty())
        .chain(generated)
        .take(MAX_CHECKPOINT_ENTRIES)
        .map(|e| redact(&e, &env))
        .collect()
}

pub fn create_checkpoint(
    state: &StudioAppState,
    ws: &str,
    thr: &str,
    reason: &str,
    input: CheckpointInput,
    st: &ThreadLoopState,
) -> Result<CheckpointView, String> {
    let messages = state
        .kernel_store
        .lock()
        .map_err(|_| "kernel_store_lock_poisoned".to_string())?
        .list_messages(ws, thr)
        .map_err(|e| e.to_string())?;
    let (active, reversed) = decision_entries(state, ws, thr);
    let mut checkpoint = ContextCheckpoint {
        active_decisions: merge_entries(active, input.active_decisions),
        reversals_do_not_repeat: merge_entries(reversed, input.reversals_do_not_repeat),
        provenance_refs: merge_entries(provenance_from_steps(&messages), input.provenance_refs),
        recorded_git_head: current_head(state, ws),
        summary_lines: merge_entries(
            summary_entries(state, ws, &messages, st),
            input.summary_lines,
        ),
    };
    checkpoint.summary_lines.truncate(100);
    if checkpoint.active_decisions.is_empty() {
        checkpoint
            .active_decisions
            .push("无（尚未记录决定）".to_string());
    }
    if checkpoint.reversals_do_not_repeat.is_empty() {
        checkpoint
            .reversals_do_not_repeat
            .push("无（截至记录时没有已废弃的决定）".to_string());
    }
    if checkpoint.provenance_refs.is_empty() {
        checkpoint.provenance_refs.push(format!(
            "{PROVENANCE_ASSUMED}: 本会话没有可核对的命令或读取记录"
        ));
    }
    let now = now_epoch_ms();
    let seq = CHECKPOINT_SEQ.fetch_add(1, Ordering::Relaxed);
    let checkpoint_id = format!("cp-{now}-{}-{seq}", std::process::id());
    let markdown = render_rotation_handoff(&checkpoint, reason);
    let dir = state.data_dir.join("handoffs").join(&checkpoint_id);
    fs::create_dir_all(&dir).map_err(|e| format!("create_handoff_dir:{e}"))?;
    let path = dir.join("rotation-handoff.md");
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)
        .and_then(|mut f| f.write_all(markdown.as_bytes()))
        .map_err(|e| format!("write_handoff:{e}"))?;
    state
        .kernel_store
        .lock()
        .map_err(|_| "kernel_store_lock_poisoned".to_string())?
        .insert_context_checkpoint(&StoredContextCheckpoint {
            checkpoint_id: checkpoint_id.clone(),
            workspace_id: ws.to_string(),
            thread_id: thr.to_string(),
            target_thread_id: None,
            consumed: false,
            reason: reason.to_string(),
            checkpoint_json: serde_json::to_string(&checkpoint).map_err(|e| e.to_string())?,
            created_at_ms: now,
        })
        .map_err(|e| e.to_string())?;
    Ok(CheckpointView {
        checkpoint_id,
        checkpoint,
        markdown,
        path: path.display().to_string(),
    })
}

#[derive(Debug)]
pub struct RestoredCheckpoint {
    pub checkpoint_id: String,
    pub trust: CheckpointTrust,
    pub prompt_block: String,
}

pub fn pending_checkpoint(
    state: &StudioAppState,
    ws: &str,
    thr: &str,
) -> Option<RestoredCheckpoint> {
    let stored = state
        .kernel_store
        .lock()
        .ok()?
        .pending_context_checkpoint_for(ws, thr)
        .ok()??;
    let cp: ContextCheckpoint = serde_json::from_str(&stored.checkpoint_json).ok()?;
    let trust = evaluate_checkpoint_trust(&cp, &current_head(state, ws));
    let guidance = match trust {
        CheckpointTrust::CurrentTrustworthy => {
            "以下是上一会话的交接记录，Git HEAD 未变化。不要重新采用 Reversals 中已废弃的做法。"
        }
        CheckpointTrust::VerifyFirstGitHeadDrifted => {
            "Verify first：Git HEAD 与记录时不同。先核对当前代码，再采用下列内容。不要重新采用 Reversals 中已废弃的做法。"
        }
        CheckpointTrust::VerifyFirstAssumedOnly => {
            "Verify first：下列依据都没有实际执行或读取记录。先核对，再采用。不要重新采用 Reversals 中已废弃的做法。"
        }
        CheckpointTrust::InvalidOversizedOrMissingReversals => return None,
    };
    let body = render_rotation_handoff(&cp, &stored.reason)
        .replace("[/CONTEXT_CHECKPOINT]", "[/CONTEXT-CHECKPOINT]");
    Some(RestoredCheckpoint {
        checkpoint_id: stored.checkpoint_id,
        trust,
        prompt_block: format!("[CONTEXT_CHECKPOINT]\n{guidance}\n\n{body}\n[/CONTEXT_CHECKPOINT]"),
    })
}

pub fn consume_checkpoint(state: &StudioAppState, checkpoint_id: &str) {
    if let Ok(mut store) = state.kernel_store.lock() {
        let _ = store.mark_context_checkpoint_consumed(checkpoint_id);
    }
}

pub fn validate_handoff_proposal(
    state: &StudioAppState,
    permission_mode: PermissionMode,
    group_mode: Option<GroupChatMode>,
    hops_total: u32,
    proposal: &HandoffProposal,
) -> Result<(), String> {
    let role = |raw: &str| RoleId::try_new(raw).map_err(|e| format!("invalid_role:{e:?}"));
    let decisions = state
        .orchestrator
        .lock()
        .map_err(|_| "orchestrator_lock_poisoned".to_string())?
        .snapshot()
        .decisions;
    let ceiling = if permission_mode == PermissionMode::Plan {
        DelegationPermission::ReadOnly
    } else {
        DelegationPermission::WorkspaceWrite
    };
    let packet = StructuredHandoffPacket {
        from_role: role(&proposal.from_role)?,
        to_role: role(&proposal.to_role)?,
        goal: proposal.reason.clone(),
        active_decisions: vec![proposal.reason.clone()],
        revoked_decision_ids: decisions
            .values()
            .filter(|d| !d.active)
            .map(|d| d.decision_id.clone())
            .collect(),
        hard_vetoes: Vec::new(),
        latest_counterexample: None,
        caller_max_permission: ceiling,
        requested_permission: if proposal.to_writes_files {
            ceiling
        } else {
            DelegationPermission::ReadOnly
        },
        hop_count: u8::try_from(hops_total).unwrap_or(u8::MAX),
        contains_inline_approval_text: false,
        has_kernel_signed_human_approval: true,
        blind_verifier_isolation: group_mode == Some(GroupChatMode::Independent),
        includes_builder_self_verdict: false,
    };
    validate_structured_handoff(&packet, MAX_TOTAL_HANDOFF_HOPS).map_err(|e| {
        match e {
            HandoffError::PermissionEscalationForbidden => "handoff_permission_escalation",
            HandoffError::MaxHopsExceeded => "handoff_max_hops_exceeded",
            HandoffError::InlineApprovalTextCannotElevatePermission => "handoff_inline_approval",
            HandoffError::RevokedDecisionReinstatementForbidden => {
                "handoff_reinstates_revoked_decision"
            }
            HandoffError::BlindVerifierContaminatedByBuilderVerdict => "handoff_blind_contaminated",
        }
        .to_string()
    })
}

pub fn routes() -> Router<Arc<StudioAppState>> {
    Router::new()
        .route("/api/threads/{thread_id}/loop", get(api_loop_get))
        .route(
            "/api/threads/{thread_id}/loop/resume",
            post(api_loop_resume),
        )
        .route(
            "/api/threads/{thread_id}/checkpoint",
            get(api_checkpoint_get).post(api_checkpoint_create),
        )
        .route("/api/threads/{thread_id}/rotate", post(api_thread_rotate))
}

fn authorize(
    state: &StudioAppState,
    headers: &HeaderMap,
    q: &AuthQuery,
    thread_id: &str,
) -> Result<String, Response> {
    if !state.verify_token(headers, q.token.as_deref()) {
        return Err(error(
            StatusCode::UNAUTHORIZED,
            json!({"error": "unauthorized"}),
        ));
    }
    let ws = state.active_scope().0;
    let known = state
        .kernel_store
        .lock()
        .ok()
        .and_then(|s| s.get_thread(&ws, thread_id).ok().flatten())
        .is_some();
    if known {
        Ok(ws)
    } else {
        Err(error(
            StatusCode::NOT_FOUND,
            json!({"ok": false, "error": "thread_not_found"}),
        ))
    }
}

fn turn_running(state: &StudioAppState, thread_id: &str) -> bool {
    state
        .active_turn_cancel
        .lock()
        .is_ok_and(|slot| slot.as_ref().is_some_and(|c| c.thread_id == thread_id))
}

async fn api_loop_get(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    AxumPath(thread_id): AxumPath<String>,
) -> Response {
    let ws = match authorize(&state, &headers, &q, &thread_id) {
        Ok(ws) => ws,
        Err(resp) => return resp,
    };
    let cfg = config_for(&state, true);
    let checkpoint = latest_checkpoint(&state, &ws, &thread_id).map(|(stored, cp)| {
        let trust = evaluate_checkpoint_trust(&cp, &current_head(&state, &ws));
        json!({
            "checkpoint_id": stored.checkpoint_id,
            "source_thread_id": stored.thread_id,
            "target_thread_id": stored.target_thread_id,
            "consumed": stored.consumed,
            "created_at_ms": stored.created_at_ms,
            "trust": trust_label(trust),
            "trust_reason": trust
        })
    });
    Json(json!({
        "ok": true,
        "workspace_id": ws,
        "thread_id": thread_id,
        "loop": load_state(&state, &ws, &thread_id),
        "checkpoint": checkpoint,
        "limits": {
            "max_repeated_failures": cfg.max_repeated_failure_signatures,
            "max_unattended_secs": cfg.max_unattended_secs,
            "cache_ttl_secs": cfg.cache_ttl_secs,
            "context_pause_percent": cfg.context_pause_percent,
            "cold_wake_cost_multiplier": COLD_WAKE_COST_MULTIPLIER
        }
    }))
    .into_response()
}

async fn api_loop_resume(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    AxumPath(thread_id): AxumPath<String>,
) -> Response {
    let ws = match authorize(&state, &headers, &q, &thread_id) {
        Ok(ws) => ws,
        Err(resp) => return resp,
    };
    if state.estop.is_engaged() {
        return conflict("estop_engaged");
    }
    let mut st = load_state(&state, &ws, &thread_id);
    let Some(halt) = st.halt.take() else {
        return conflict("loop_not_halted");
    };
    st.repeated_failures = 0;
    st.failure_signature = None;
    st.failure_detail = None;
    st.unattended_started_at_ms = None;
    st.last_unattended_reply_sha = None;
    st.context_pause_waived = halt.reason == REASON_CONTEXT;
    if let Err(detail) = save_state(&state, &ws, &thread_id, &st) {
        return store_failure(detail);
    }
    emit_signal(&state, &ws, &thread_id, &[], None);
    Json(json!({"ok": true, "resumed_from": halt, "loop": st})).into_response()
}

fn latest_checkpoint(
    state: &StudioAppState,
    ws: &str,
    thr: &str,
) -> Option<(StoredContextCheckpoint, ContextCheckpoint)> {
    let stored = state
        .kernel_store
        .lock()
        .ok()?
        .latest_context_checkpoint(ws, thr)
        .ok()??;
    let cp = serde_json::from_str(&stored.checkpoint_json).ok()?;
    Some((stored, cp))
}

fn trust_label(trust: CheckpointTrust) -> &'static str {
    match trust {
        CheckpointTrust::CurrentTrustworthy => "current",
        CheckpointTrust::VerifyFirstGitHeadDrifted | CheckpointTrust::VerifyFirstAssumedOnly => {
            "verify_first"
        }
        CheckpointTrust::InvalidOversizedOrMissingReversals => "invalid",
    }
}

async fn api_checkpoint_get(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    AxumPath(thread_id): AxumPath<String>,
) -> Response {
    let ws = match authorize(&state, &headers, &q, &thread_id) {
        Ok(ws) => ws,
        Err(resp) => return resp,
    };
    let Some((stored, cp)) = latest_checkpoint(&state, &ws, &thread_id) else {
        return error(
            StatusCode::NOT_FOUND,
            json!({"ok": false, "error": "checkpoint_not_found"}),
        );
    };
    let head = current_head(&state, &ws);
    let trust = evaluate_checkpoint_trust(&cp, &head);
    Json(json!({
        "ok": true,
        "checkpoint_id": stored.checkpoint_id,
        "source_thread_id": stored.thread_id,
        "target_thread_id": stored.target_thread_id,
        "consumed": stored.consumed,
        "reason": stored.reason,
        "created_at_ms": stored.created_at_ms,
        "current_git_head": head,
        "trust": trust_label(trust),
        "trust_reason": trust,
        "markdown": render_rotation_handoff(&cp, &stored.reason),
        "checkpoint": cp
    }))
    .into_response()
}

async fn api_checkpoint_create(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    AxumPath(thread_id): AxumPath<String>,
    body: Option<Json<CheckpointInput>>,
) -> Response {
    let ws = match authorize(&state, &headers, &q, &thread_id) {
        Ok(ws) => ws,
        Err(resp) => return resp,
    };
    let input = body.map(|Json(b)| b).unwrap_or_default();
    let labels = [PROVENANCE_RUN, PROVENANCE_READ, PROVENANCE_ASSUMED];
    if let Some(bad) = input
        .provenance_refs
        .iter()
        .find(|p| !labels.iter().any(|l| p.trim_start().starts_with(l)))
    {
        return error(
            StatusCode::BAD_REQUEST,
            json!({"ok": false, "error": "invalid_provenance_label", "entry": bad, "allowed": labels}),
        );
    }
    let st = load_state(&state, &ws, &thread_id);
    match create_checkpoint(&state, &ws, &thread_id, "manual", input, &st) {
        Ok(view) => {
            let trust =
                evaluate_checkpoint_trust(&view.checkpoint, &view.checkpoint.recorded_git_head);
            Json(json!({
                "ok": true,
                "checkpoint_id": view.checkpoint_id,
                "path": view.path,
                "trust": trust_label(trust),
                "trust_reason": trust,
                "markdown": view.markdown,
                "checkpoint": view.checkpoint
            }))
            .into_response()
        }
        Err(detail) => store_failure(detail),
    }
}

#[derive(Debug, Deserialize, Default)]
struct RotateBody {
    #[serde(default)]
    title: Option<String>,
}

async fn api_thread_rotate(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    AxumPath(thread_id): AxumPath<String>,
    body: Option<Json<RotateBody>>,
) -> Response {
    let ws = match authorize(&state, &headers, &q, &thread_id) {
        Ok(ws) => ws,
        Err(resp) => return resp,
    };
    if state.estop.is_engaged() {
        return conflict("estop_engaged");
    }
    if turn_running(&state, &thread_id) {
        return conflict("turn_in_progress");
    }
    let st = load_state(&state, &ws, &thread_id);
    let reason = st
        .halt
        .as_ref()
        .map_or("manual_rotation".to_string(), |h| h.reason.clone());
    let view = match create_checkpoint(
        &state,
        &ws,
        &thread_id,
        &reason,
        CheckpointInput::default(),
        &st,
    ) {
        Ok(v) => v,
        Err(detail) => return store_failure(detail),
    };
    let created = state
        .kernel_store
        .lock()
        .map_err(|_| "kernel_store_lock_poisoned".to_string())
        .and_then(|mut store| {
            store
                .rotate_thread(
                    &ws,
                    &thread_id,
                    &format!("{thread_id}-r{}", now_epoch_ms()),
                    body.and_then(|Json(b)| b.title).as_deref(),
                    &view.checkpoint_id,
                    now_epoch_ms(),
                )
                .map_err(|e| e.to_string())
        });
    let thread = match created {
        Ok(t) => t,
        Err(detail) => return store_failure(detail),
    };
    let epoch = switch_scope_and_emit(&state, &ws, &thread.thread_id);
    state.emit_push(
        "thread_updated",
        json!({"workspace_id": ws, "thread": thread, "rotated_from": thread_id}),
    );
    Json(json!({
        "ok": true,
        "thread": thread,
        "rotated_from": thread_id,
        "checkpoint_id": view.checkpoint_id,
        "path": view.path,
        "active_turn_epoch": epoch
    }))
    .into_response()
}
