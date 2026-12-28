use serde::{Deserialize, Serialize};
use studio_seams::{DelegationPermission, RoleId};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StructuredHandoffPacket {
    pub from_role: RoleId,
    pub to_role: RoleId,
    pub goal: String,
    pub active_decisions: Vec<String>,
    pub revoked_decision_ids: Vec<String>,
    pub hard_vetoes: Vec<String>,
    pub latest_counterexample: Option<String>,
    pub caller_max_permission: DelegationPermission,
    pub requested_permission: DelegationPermission,
    pub hop_count: u8,
    pub contains_inline_approval_text: bool,
    pub has_kernel_signed_human_approval: bool,
    pub blind_verifier_isolation: bool,
    pub includes_builder_self_verdict: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HandoffError {
    PermissionEscalationForbidden,
    MaxHopsExceeded,
    InlineApprovalTextCannotElevatePermission,
    RevokedDecisionReinstatementForbidden,
    BlindVerifierContaminatedByBuilderVerdict,
}

fn perm_rank(p: DelegationPermission) -> u8 {
    match p {
        DelegationPermission::ReadOnly => 0,
        DelegationPermission::WorkspaceWrite => 1,
        DelegationPermission::DesktopDrive => 2,
    }
}

fn mentions_decision_id(text: &str, id: &str) -> bool {
    let is_id_char = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_';
    !id.is_empty()
        && text.match_indices(id).any(|(at, _)| {
            let before = text[..at].chars().next_back();
            let after = text[at + id.len()..].chars().next();
            !before.is_some_and(is_id_char) && !after.is_some_and(is_id_char)
        })
}

pub fn validate_structured_handoff(
    pkt: &StructuredHandoffPacket,
    max_hops: u8,
) -> Result<(), HandoffError> {
    if pkt.hop_count > max_hops {
        return Err(HandoffError::MaxHopsExceeded);
    }
    if perm_rank(pkt.requested_permission) > perm_rank(pkt.caller_max_permission) {
        return Err(HandoffError::PermissionEscalationForbidden);
    }
    if pkt.contains_inline_approval_text && !pkt.has_kernel_signed_human_approval {
        return Err(HandoffError::InlineApprovalTextCannotElevatePermission);
    }
    for revoked in &pkt.revoked_decision_ids {
        if pkt
            .active_decisions
            .iter()
            .any(|d| mentions_decision_id(d, revoked))
        {
            return Err(HandoffError::RevokedDecisionReinstatementForbidden);
        }
    }
    if pkt.blind_verifier_isolation && pkt.includes_builder_self_verdict {
        return Err(HandoffError::BlindVerifierContaminatedByBuilderVerdict);
    }
    Ok(())
}

// RATIONALE: Cost ratio of waking an expired prompt cache versus a warm one, as stated by ADR-012.
pub const COLD_WAKE_COST_MULTIPLIER: f64 = 19.4;
pub const HANDOFF_MAX_LINES: usize = 149;
const MAX_ENTRY_CHARS: usize = 300;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LoopControlConfig {
    pub soft_token_threshold: u64,
    pub soft_elapsed_secs: u64,
    pub cache_ttl_secs: u64,
    pub context_pause_percent: u64,
    pub max_repeated_failure_signatures: u8,
    pub max_unattended_secs: u64,
    pub unattended_mode: bool,
    pub persistent_requested: bool,
}

impl Default for LoopControlConfig {
    fn default() -> Self {
        Self {
            soft_token_threshold: 40_000,
            soft_elapsed_secs: 600,
            cache_ttl_secs: 5 * 60,
            context_pause_percent: 85,
            max_repeated_failure_signatures: 2,
            max_unattended_secs: 45 * 60,
            unattended_mode: true,
            persistent_requested: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LoopStepSnapshot {
    pub tokens_used: u64,
    pub elapsed_secs: u64,
    pub turn_elapsed_secs: u64,
    pub idle_secs: u64,
    pub repeated_same_failure_count: u8,
    pub context_lines: usize,
    pub context_tokens: u64,
    pub context_window_tokens: u64,
    pub authorization_expired: bool,
    pub budget_exhausted: bool,
    pub permission_violation: bool,
    pub estop_engaged: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoopControlAction {
    Continue,
    SoftReminder,
    PauseAndRotateContext,
    HardStop(&'static str),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SoftReminderReason {
    TokenGrowth,
    CacheExpired,
    LongTurn,
}

pub fn soft_reminder_reasons(
    cfg: &LoopControlConfig,
    snap: &LoopStepSnapshot,
) -> Vec<SoftReminderReason> {
    let mut reasons = Vec::new();
    if snap.tokens_used >= cfg.soft_token_threshold {
        reasons.push(SoftReminderReason::TokenGrowth);
    }
    if snap.idle_secs >= cfg.cache_ttl_secs {
        reasons.push(SoftReminderReason::CacheExpired);
    }
    if snap.turn_elapsed_secs >= cfg.soft_elapsed_secs {
        reasons.push(SoftReminderReason::LongTurn);
    }
    reasons
}

pub fn context_over_threshold(cfg: &LoopControlConfig, snap: &LoopStepSnapshot) -> bool {
    snap.context_window_tokens > 0
        && snap.context_tokens.saturating_mul(100)
            >= snap
                .context_window_tokens
                .saturating_mul(cfg.context_pause_percent)
}

pub fn evaluate_autonomous_loop(
    cfg: &LoopControlConfig,
    snap: &LoopStepSnapshot,
) -> LoopControlAction {
    if cfg.unattended_mode && cfg.persistent_requested {
        return LoopControlAction::HardStop("unattended_persistent_forbidden");
    }
    if snap.estop_engaged {
        return LoopControlAction::HardStop("estop_engaged");
    }
    if snap.authorization_expired {
        return LoopControlAction::HardStop("authorization_expired");
    }
    if snap.budget_exhausted {
        return LoopControlAction::HardStop("budget_exhausted");
    }
    if snap.permission_violation {
        return LoopControlAction::HardStop("permission_violation");
    }
    if cfg.unattended_mode && snap.elapsed_secs >= cfg.max_unattended_secs {
        return LoopControlAction::HardStop("unattended_45min_hard_cap");
    }
    if snap.repeated_same_failure_count >= cfg.max_repeated_failure_signatures {
        return LoopControlAction::PauseAndRotateContext;
    }
    if snap.context_lines > HANDOFF_MAX_LINES + 1 || context_over_threshold(cfg, snap) {
        return LoopControlAction::PauseAndRotateContext;
    }
    if !soft_reminder_reasons(cfg, snap).is_empty() {
        return LoopControlAction::SoftReminder;
    }
    LoopControlAction::Continue
}

// RATIONALE: Collapses volatile parts (ids, hashes, timestamps) so the same failure compares equal across turns.
pub fn normalize_failure_signature(scope: &str, message: &str) -> String {
    let volatile = |token: &str| {
        let digits = token.chars().filter(char::is_ascii_digit).count();
        let compact: String = token
            .chars()
            .filter(|c| c.is_ascii_alphanumeric())
            .collect();
        digits > 3 && digits == compact.len()
            || digits > 0 && compact.len() >= 8 && compact.chars().all(|c| c.is_ascii_hexdigit())
    };
    let lowered = message.to_lowercase();
    let mut out = String::new();
    let mut token = String::new();
    let flush = |token: &mut String, out: &mut String| {
        if !token.is_empty() {
            out.push_str(if volatile(token) { "#" } else { token });
            token.clear();
        }
    };
    for c in lowered.chars() {
        if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | ':' | '.') {
            token.push(c);
            continue;
        }
        flush(&mut token, &mut out);
        if !c.is_whitespace() {
            out.push(c);
        } else if !out.ends_with(' ') {
            out.push(' ');
        }
    }
    flush(&mut token, &mut out);
    let clipped: String = out.trim().chars().take(200).collect();
    format!("{scope}|{clipped}")
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextCheckpoint {
    pub active_decisions: Vec<String>,
    pub reversals_do_not_repeat: Vec<String>,
    pub provenance_refs: Vec<String>,
    pub recorded_git_head: String,
    pub summary_lines: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckpointTrust {
    CurrentTrustworthy,
    VerifyFirstGitHeadDrifted,
    VerifyFirstAssumedOnly,
    InvalidOversizedOrMissingReversals,
}

pub const PROVENANCE_RUN: &str = "path run";
pub const PROVENANCE_READ: &str = "code read";
pub const PROVENANCE_ASSUMED: &str = "path assumed";

fn is_observed_provenance(entry: &str) -> bool {
    let e = entry.trim_start();
    e.starts_with(PROVENANCE_RUN) || e.starts_with(PROVENANCE_READ)
}

pub fn evaluate_checkpoint_trust(
    cp: &ContextCheckpoint,
    current_git_head: &str,
) -> CheckpointTrust {
    if cp.summary_lines.len() >= 150
        || cp.provenance_refs.is_empty()
        || cp.reversals_do_not_repeat.is_empty()
    {
        return CheckpointTrust::InvalidOversizedOrMissingReversals;
    }
    if current_git_head.is_empty() || cp.recorded_git_head != current_git_head {
        return CheckpointTrust::VerifyFirstGitHeadDrifted;
    }
    if !cp.provenance_refs.iter().any(|p| is_observed_provenance(p)) {
        return CheckpointTrust::VerifyFirstAssumedOnly;
    }
    CheckpointTrust::CurrentTrustworthy
}

fn push_section(out: &mut Vec<String>, title: &str, entries: &[String], max_lines: usize) {
    out.push(String::new());
    out.push(format!("## {title}"));
    let shown = if entries.len() > max_lines {
        max_lines - 1
    } else {
        entries.len()
    };
    for entry in &entries[..shown] {
        let flat = entry.split_whitespace().collect::<Vec<_>>().join(" ");
        let mut line: String = flat.chars().take(MAX_ENTRY_CHARS).collect();
        if flat.chars().count() > MAX_ENTRY_CHARS {
            line.push('…');
        }
        out.push(format!("- {line}"));
    }
    if entries.len() > shown {
        out.push(format!("- （另有 {} 条未列出）", entries.len() - shown));
    }
}

// RATIONALE: Renders `rotation-handoff.md`; section caps keep it at or below `HANDOFF_MAX_LINES`.
pub fn render_rotation_handoff(cp: &ContextCheckpoint, reason: &str) -> String {
    let head = if cp.recorded_git_head.is_empty() {
        "无（不是 Git 仓库或尚无提交）"
    } else {
        cp.recorded_git_head.as_str()
    };
    let mut lines = vec![
        "# rotation-handoff".to_string(),
        String::new(),
        format!("- 轮换原因：{reason}"),
        format!("- 记录时 Git HEAD：{head}"),
    ];
    push_section(&mut lines, "Active Decisions", &cp.active_decisions, 35);
    push_section(
        &mut lines,
        "Reversals / Do-Not-Repeat",
        &cp.reversals_do_not_repeat,
        35,
    );
    push_section(&mut lines, "Provenance", &cp.provenance_refs, 30);
    push_section(&mut lines, "Summary", &cp.summary_lines, 35);
    debug_assert!(lines.len() <= HANDOFF_MAX_LINES);
    lines.join("\n")
}
