use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fmt;
use std::fs;
use std::path::Path;
use studio_seams::{BotProfile, MethodPackV1};

pub const KNOWN_TOOL_IDS: &[&str] = &[
    "read_file",
    "search_workspace",
    "workspace_write",
    "git_diff",
    "git_checkpoint",
    "git_undo",
    "pty_exec",
    "memory_search",
    "memory_write",
    "method_pack_search",
    "review_verify",
    "browser_inspect",
];

pub const KNOWN_3D_SHAPES: &[&str] = &[
    "orb", "cube", "capsule", "torus", "dome", "prism", "crystal", "helix", "wedge", "halo",
];
pub const MAX_BOT_INSTRUCTIONS_BYTES: usize = 4096;
pub const MAX_SKILL_BODY_CHARS: usize = 3600;
pub const MAX_ALWAYS_ON_UTF8_BYTES: usize = 8192;
pub const MAX_ALWAYS_ON_TOKENS: usize = 3000;
pub const MAX_ASSEMBLED_UTF8_BYTES: usize = 16384;
pub const DEFAULT_APPROVAL_TTL_MS: u64 = 120_000;
pub const MAX_APPROVAL_TTL_MS: u64 = 600_000;

pub const SKILL_INJECTION_FENCE_BEGIN: &str = "<<<SKILL_INJECTION_FENCE:BEGIN";
pub const SKILL_INJECTION_FENCE_END: &str = "<<<SKILL_INJECTION_FENCE:END";

const GRADER_VERDICT_MARKERS: &[&str] = &[
    "RUBRICS.json",
    "GRADER_VERDICT",
    "HELD_OUT_ANSWER_KEY",
    "EXPECTED_HIDDEN_ORACLE",
    "OFFICIAL_BENCH_SCORE_KEY",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BotCrudError {
    PrivilegeEscalationForbidden,
    BuiltinDeleteForbidden(String),
    BotAlreadyExists(String),
    BotNotFound(String),
    InvalidDisplayName,
    InvalidAppearance(String),
    InvalidEffort(String),
    UnknownTool(String),
    InstructionsTooLarge { bytes: usize, max: usize },
    GraderContamination(String),
}

impl fmt::Display for BotCrudError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::PrivilegeEscalationForbidden => write!(f, "bot_privilege_escalation_forbidden"),
            Self::BuiltinDeleteForbidden(id) => write!(f, "builtin_bot_delete_forbidden:{id}"),
            Self::BotAlreadyExists(id) => write!(f, "bot_already_exists:{id}"),
            Self::BotNotFound(id) => write!(f, "bot_not_found:{id}"),
            Self::InvalidDisplayName => write!(f, "invalid_bot_display_name"),
            Self::InvalidAppearance(msg) => write!(f, "invalid_bot_appearance:{msg}"),
            Self::InvalidEffort(e) => write!(f, "invalid_bot_effort:{e}"),
            Self::UnknownTool(t) => write!(f, "unknown_bot_tool:{t}"),
            Self::InstructionsTooLarge { bytes, max } => {
                write!(f, "bot_instructions_too_large:{bytes}>{max}")
            }
            Self::GraderContamination(m) => write!(f, "grader_contamination_marker:{m}"),
        }
    }
}

pub fn check_grader_contamination(text: &str) -> Option<&'static str> {
    GRADER_VERDICT_MARKERS
        .iter()
        .copied()
        .find(|m| text.contains(m))
}

pub fn validate_bot_profile(bot: &BotProfile) -> Result<(), BotCrudError> {
    // Security invariant: neither builtin nor custom bots may self-approve or override blind verifiers.
    if bot.can_self_approve || bot.can_override_verifier {
        return Err(BotCrudError::PrivilegeEscalationForbidden);
    }
    let name_len = bot.display_name.trim().chars().count();
    if name_len == 0 || name_len > 64 {
        return Err(BotCrudError::InvalidDisplayName);
    }
    if let Some(ref ap) = bot.appearance {
        if !KNOWN_3D_SHAPES.contains(&ap.shape.as_str()) {
            return Err(BotCrudError::InvalidAppearance(format!(
                "unknown_shape:{}",
                ap.shape
            )));
        }
        let color_bytes = ap.accent_color.as_bytes();
        let valid_hex = color_bytes.len() == 7
            && color_bytes[0] == b'#'
            && color_bytes[1..].iter().all(|b| b.is_ascii_hexdigit());
        if !valid_hex {
            return Err(BotCrudError::InvalidAppearance(format!(
                "invalid_accent_color:{}",
                ap.accent_color
            )));
        }
    }
    if let Some(ref effort) = bot.bound_effort {
        let trimmed = effort.trim().to_ascii_lowercase();
        if !matches!(trimmed.as_str(), "low" | "medium" | "high" | "max") {
            return Err(BotCrudError::InvalidEffort(effort.clone()));
        }
    }
    for tool in &bot.allowed_tools {
        if !KNOWN_TOOL_IDS.contains(&tool.as_str()) {
            return Err(BotCrudError::UnknownTool(tool.clone()));
        }
    }
    let inst_bytes = bot.system_instructions.len();
    if inst_bytes > MAX_BOT_INSTRUCTIONS_BYTES {
        return Err(BotCrudError::InstructionsTooLarge {
            bytes: inst_bytes,
            max: MAX_BOT_INSTRUCTIONS_BYTES,
        });
    }
    if let Some(marker) = check_grader_contamination(&bot.system_instructions) {
        return Err(BotCrudError::GraderContamination(marker.to_string()));
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PermissionMode {
    Plan,
    #[default]
    Ask,
    Auto,
}

impl PermissionMode {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "plan" => Some(Self::Plan),
            "ask" | "ask_review" | "ask-review" => Some(Self::Ask),
            "auto" => Some(Self::Auto),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Plan => "plan",
            Self::Ask => "ask",
            Self::Auto => "auto",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalTicketStatus {
    Pending,
    ApprovedOnce,
    Consumed,
    Rejected,
    Expired,
}

impl ApprovalTicketStatus {
    pub fn parse(raw: &str) -> Self {
        match raw {
            "approved_once" => Self::ApprovedOnce,
            "consumed" => Self::Consumed,
            "rejected" => Self::Rejected,
            "expired" => Self::Expired,
            _ => Self::Pending,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::ApprovedOnce => "approved_once",
            Self::Consumed => "consumed",
            Self::Rejected => "rejected",
            Self::Expired => "expired",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovalTicket {
    pub approval_id: String,
    pub workspace_id: String,
    pub thread_id: String,
    pub bot_id: String,
    pub tool_name: String,
    pub summary: String,
    pub payload_json: String,
    pub payload_sha256: String,
    pub status: ApprovalTicketStatus,
    pub created_at_ms: u64,
    pub expires_at_ms: u64,
    pub decided_at_ms: Option<u64>,
    pub decision_reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApprovalBrokerError {
    NotFound(String),
    ScopeMismatch,
    Expired,
    AlreadyDecided(String),
    AlreadyConsumed,
    PayloadMismatch,
    AllowAlwaysForbidden,
    SelfApproveForbidden,
    EstopEngaged,
}

impl fmt::Display for ApprovalBrokerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound(id) => write!(f, "approval_not_found:{id}"),
            Self::ScopeMismatch => write!(f, "approval_scope_mismatch"),
            Self::Expired => write!(f, "approval_expired"),
            Self::AlreadyDecided(st) => write!(f, "approval_already_decided:{st}"),
            Self::AlreadyConsumed => write!(f, "approval_already_consumed"),
            Self::PayloadMismatch => write!(f, "approval_payload_mismatch"),
            Self::AllowAlwaysForbidden => write!(f, "allow_always_forbidden"),
            Self::SelfApproveForbidden => write!(f, "bot_self_approve_forbidden"),
            Self::EstopEngaged => write!(f, "estop_engaged"),
        }
    }
}

#[derive(Debug, Default)]
pub struct StudioApprovalBroker;

impl StudioApprovalBroker {
    #[allow(clippy::too_many_arguments)]
    pub fn create_ticket(
        approval_id: impl Into<String>,
        workspace_id: impl Into<String>,
        thread_id: impl Into<String>,
        bot_id: impl Into<String>,
        tool_name: impl Into<String>,
        summary: impl Into<String>,
        payload_json: impl Into<String>,
        ttl_ms: Option<u64>,
        now_ms: u64,
    ) -> ApprovalTicket {
        let payload = payload_json.into();
        let payload_sha256 = sha256_hex(payload.as_bytes());
        // RATIONALE: ttl_ms == Some(0) preserves immediate expiry for deterministic expiration tests without sleeping.
        let clamped_ttl = match ttl_ms {
            Some(0) => 0,
            Some(v) => v.min(MAX_APPROVAL_TTL_MS),
            None => DEFAULT_APPROVAL_TTL_MS,
        };
        ApprovalTicket {
            approval_id: approval_id.into(),
            workspace_id: workspace_id.into(),
            thread_id: thread_id.into(),
            bot_id: bot_id.into(),
            tool_name: tool_name.into(),
            summary: summary.into(),
            payload_json: payload,
            payload_sha256,
            status: ApprovalTicketStatus::Pending,
            created_at_ms: now_ms,
            expires_at_ms: now_ms.saturating_add(clamped_ttl),
            decided_at_ms: None,
            decision_reason: None,
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn decide_allow_once(
        ticket: &ApprovalTicket,
        actor_role: &str,
        active_ws: &str,
        active_thr: &str,
        req_ws: Option<&str>,
        req_thr: Option<&str>,
        allow_always: bool,
        estop_engaged: bool,
        now_ms: u64,
    ) -> Result<ApprovalTicket, ApprovalBrokerError> {
        // Security invariant: REQ-135 forbids permanent Allow Always approvals and non-human self-approval.
        if allow_always {
            return Err(ApprovalBrokerError::AllowAlwaysForbidden);
        }
        if actor_role != "human" {
            return Err(ApprovalBrokerError::SelfApproveForbidden);
        }
        if estop_engaged {
            return Err(ApprovalBrokerError::EstopEngaged);
        }
        verify_ticket_scope(ticket, active_ws, active_thr, req_ws, req_thr)?;
        if now_ms >= ticket.expires_at_ms {
            return Err(ApprovalBrokerError::Expired);
        }
        if ticket.status != ApprovalTicketStatus::Pending {
            return Err(ApprovalBrokerError::AlreadyDecided(
                ticket.status.as_str().to_string(),
            ));
        }
        let mut updated = ticket.clone();
        updated.status = ApprovalTicketStatus::ApprovedOnce;
        updated.decided_at_ms = Some(now_ms);
        updated.decision_reason = Some("human_allow_once".to_string());
        Ok(updated)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn decide_reject(
        ticket: &ApprovalTicket,
        active_ws: &str,
        active_thr: &str,
        req_ws: Option<&str>,
        req_thr: Option<&str>,
        reason: &str,
        now_ms: u64,
    ) -> Result<ApprovalTicket, ApprovalBrokerError> {
        verify_ticket_scope(ticket, active_ws, active_thr, req_ws, req_thr)?;
        if now_ms >= ticket.expires_at_ms {
            return Err(ApprovalBrokerError::Expired);
        }
        if ticket.status != ApprovalTicketStatus::Pending {
            return Err(ApprovalBrokerError::AlreadyDecided(
                ticket.status.as_str().to_string(),
            ));
        }
        let mut updated = ticket.clone();
        updated.status = ApprovalTicketStatus::Rejected;
        updated.decided_at_ms = Some(now_ms);
        updated.decision_reason = Some(if reason.trim().is_empty() {
            "human_rejected".to_string()
        } else {
            reason.trim().to_string()
        });
        Ok(updated)
    }

    pub fn verify_consume_for_execution(
        ticket: &ApprovalTicket,
        ws: &str,
        thr: &str,
        tool_name: &str,
        payload_sha256: &str,
        now_ms: u64,
    ) -> Result<ApprovalTicket, ApprovalBrokerError> {
        if ticket.workspace_id != ws || ticket.thread_id != thr {
            return Err(ApprovalBrokerError::ScopeMismatch);
        }
        if ticket.tool_name != tool_name || ticket.payload_sha256 != payload_sha256 {
            return Err(ApprovalBrokerError::PayloadMismatch);
        }
        match ticket.status {
            ApprovalTicketStatus::Consumed => return Err(ApprovalBrokerError::AlreadyConsumed),
            ApprovalTicketStatus::Expired => return Err(ApprovalBrokerError::Expired),
            ApprovalTicketStatus::Pending | ApprovalTicketStatus::Rejected => {
                return Err(ApprovalBrokerError::AlreadyDecided(
                    ticket.status.as_str().to_string(),
                ));
            }
            ApprovalTicketStatus::ApprovedOnce => {}
        }
        if now_ms >= ticket.expires_at_ms {
            return Err(ApprovalBrokerError::Expired);
        }
        let mut consumed = ticket.clone();
        consumed.status = ApprovalTicketStatus::Consumed;
        consumed.decided_at_ms = Some(now_ms);
        Ok(consumed)
    }
}

fn verify_ticket_scope(
    ticket: &ApprovalTicket,
    active_ws: &str,
    active_thr: &str,
    req_ws: Option<&str>,
    req_thr: Option<&str>,
) -> Result<(), ApprovalBrokerError> {
    if ticket.workspace_id != active_ws || ticket.thread_id != active_thr {
        return Err(ApprovalBrokerError::ScopeMismatch);
    }
    if let Some(ws) = req_ws {
        if ws != ticket.workspace_id {
            return Err(ApprovalBrokerError::ScopeMismatch);
        }
    }
    if let Some(thr) = req_thr {
        if thr != ticket.thread_id {
            return Err(ApprovalBrokerError::ScopeMismatch);
        }
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SkillGovernanceState {
    Staged,
    Disabled,
    Enabled,
    Rejected,
}

impl SkillGovernanceState {
    pub fn parse(raw: &str) -> Self {
        match raw {
            "enabled" => Self::Enabled,
            "disabled" => Self::Disabled,
            "rejected" => Self::Rejected,
            _ => Self::Staged,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Staged => "staged",
            Self::Disabled => "disabled",
            Self::Enabled => "enabled",
            Self::Rejected => "rejected",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GovernedSkill {
    pub skill_id: String,
    pub title: String,
    pub applies_to: Vec<String>,
    pub requires_tools: Vec<String>,
    pub body: String,
    pub body_sha256: String,
    pub referenced_in_index: bool,
    pub status: SkillGovernanceState,
    pub source_path: Option<String>,
    pub approved_body_sha256: Option<String>,
    pub created_at_ms: u64,
    pub updated_at_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GovernedMethodPack {
    pub pack: MethodPackV1,
    pub body_sha256: String,
    pub is_builtin: bool,
    pub status: SkillGovernanceState,
    pub approved_body_sha256: Option<String>,
    pub created_at_ms: u64,
    pub updated_at_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextBillReport {
    pub always_on_utf8_bytes: usize,
    pub always_on_estimated_tokens: usize,
    pub assembled_utf8_bytes: usize,
    pub max_always_on_utf8_bytes: usize,
    pub max_always_on_tokens: usize,
    pub max_assembled_utf8_bytes: usize,
    pub skill_count: usize,
    pub violations: Vec<String>,
    pub passed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GovernanceError {
    SelfApproveForbidden,
    FullBodyReviewRequired,
    InvalidMethodPack(&'static str),
    ContextBillViolation(Vec<String>),
}

impl fmt::Display for GovernanceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::SelfApproveForbidden => write!(f, "bot_self_approve_forbidden"),
            Self::FullBodyReviewRequired => write!(f, "full_body_sha256_mismatch"),
            Self::InvalidMethodPack(msg) => write!(f, "invalid_method_pack:{msg}"),
            Self::ContextBillViolation(v) => write!(f, "context_bill_violation:{}", v.join(";")),
        }
    }
}

pub fn estimate_conservative_tokens(text: &str) -> usize {
    // RATIONALE: matches studio-next-acceptance harness_lint.py formula for mixed CJK (~1.15 tok/char) and ASCII (~1/3.5 tok/char).
    let mut cjk = 0usize;
    let mut other = 0usize;
    for ch in text.chars() {
        let code = ch as u32;
        if (0x4e00..=0x9fff).contains(&code)
            || (0x3000..=0x303f).contains(&code)
            || (0xff00..=0xffef).contains(&code)
        {
            cjk += 1;
        } else {
            other += 1;
        }
    }
    let est = (cjk as f64) * 1.15 + (other as f64) / 3.5;
    est.ceil() as usize
}

pub fn evaluate_context_bill(
    always_on_text: &str,
    skills: &[GovernedSkill],
    valid_roles: &BTreeSet<String>,
    valid_tools: &BTreeSet<String>,
    assembled_final_context: &str,
) -> ContextBillReport {
    let always_on_utf8_bytes = always_on_text.len();
    let always_on_estimated_tokens = estimate_conservative_tokens(always_on_text);
    let assembled_utf8_bytes = assembled_final_context.len();
    let mut violations = Vec::new();

    if always_on_utf8_bytes > MAX_ALWAYS_ON_UTF8_BYTES {
        violations.push(format!(
            "always_on_utf8_bytes_exceeded:{always_on_utf8_bytes}>{MAX_ALWAYS_ON_UTF8_BYTES}"
        ));
    }
    if always_on_estimated_tokens > MAX_ALWAYS_ON_TOKENS {
        violations.push(format!(
            "always_on_tokens_exceeded:{always_on_estimated_tokens}>{MAX_ALWAYS_ON_TOKENS}"
        ));
    }
    if assembled_utf8_bytes > MAX_ASSEMBLED_UTF8_BYTES {
        violations.push(format!(
            "assembled_context_bytes_exceeded:{assembled_utf8_bytes}>{MAX_ASSEMBLED_UTF8_BYTES}"
        ));
    }
    if let Some(marker) = check_grader_contamination(always_on_text) {
        violations.push(format!("grader_contamination_marker:{marker}"));
    }

    for sk in skills {
        if !sk.referenced_in_index {
            violations.push(format!("untriggered_dead_skill:{}", sk.skill_id));
        }
        let mut bad_roles: Vec<String> = sk
            .applies_to
            .iter()
            .filter(|r| !valid_roles.contains(*r))
            .cloned()
            .collect();
        bad_roles.sort();
        bad_roles.dedup();
        if !bad_roles.is_empty() {
            violations.push(format!(
                "skill_unknown_role_ids:{}:{}",
                sk.skill_id,
                bad_roles.join(",")
            ));
        }
        let mut bad_tools: Vec<String> = sk
            .requires_tools
            .iter()
            .filter(|t| !valid_tools.contains(*t))
            .cloned()
            .collect();
        bad_tools.sort();
        bad_tools.dedup();
        if !bad_tools.is_empty() {
            violations.push(format!(
                "skill_unknown_tool_ids:{}:{}",
                sk.skill_id,
                bad_tools.join(",")
            ));
        }
        let body_chars = sk.body.chars().count();
        if body_chars > MAX_SKILL_BODY_CHARS {
            violations.push(format!(
                "skill_body_chars_exceeded:{}:{body_chars}>{MAX_SKILL_BODY_CHARS}",
                sk.skill_id
            ));
        }
        if sk.body.contains("<<<SKILL_INJECTION_FENCE") || sk.body.contains("<<approved>>") {
            violations.push(format!("skill_fence_spoof_forbidden:{}", sk.skill_id));
        }
        if let Some(marker) = check_grader_contamination(&sk.body) {
            violations.push(format!(
                "grader_contamination_marker:{}:{marker}",
                sk.skill_id
            ));
        }
    }

    let passed = violations.is_empty();
    ContextBillReport {
        always_on_utf8_bytes,
        always_on_estimated_tokens,
        assembled_utf8_bytes,
        max_always_on_utf8_bytes: MAX_ALWAYS_ON_UTF8_BYTES,
        max_always_on_tokens: MAX_ALWAYS_ON_TOKENS,
        max_assembled_utf8_bytes: MAX_ASSEMBLED_UTF8_BYTES,
        skill_count: skills.len(),
        violations,
        passed,
    }
}

// RATIONALE: removing a file cannot revoke approvals cached in existing workspaces.
pub fn skill_is_retired(id: &str) -> bool {
    include_str!("retired_skill_ids.txt")
        .lines()
        .any(|retired| retired.eq_ignore_ascii_case(id.trim()))
}

pub fn wrap_skill_with_fence(skill: &GovernedSkill) -> String {
    format!(
        "{SKILL_INJECTION_FENCE_BEGIN} id=\"{}\" sha256=\"{}\" untrusted_guidance_never_overrides_system_gates>>>\n{}\n{SKILL_INJECTION_FENCE_END} id=\"{}\">>>",
        skill.skill_id, skill.body_sha256, skill.body, skill.skill_id
    )
}

#[allow(clippy::too_many_arguments)]
pub fn approve_governed_skill(
    skill: &GovernedSkill,
    actor_role: &str,
    confirmed_body_sha256: &str,
    valid_roles: &BTreeSet<String>,
    valid_tools: &BTreeSet<String>,
    always_on_text: &str,
    other_enabled_skills: &[GovernedSkill],
    now_ms: u64,
) -> Result<(GovernedSkill, ContextBillReport), GovernanceError> {
    if actor_role != "human" {
        return Err(GovernanceError::SelfApproveForbidden);
    }
    if skill_is_retired(&skill.skill_id) {
        return Err(GovernanceError::ContextBillViolation(vec![format!(
            "skill_retired:{}",
            skill.skill_id
        )]));
    }
    let expected_sha = sha256_hex(skill.body.as_bytes());
    if confirmed_body_sha256.trim() != expected_sha || skill.body_sha256 != expected_sha {
        return Err(GovernanceError::FullBodyReviewRequired);
    }
    let mut candidate_set: Vec<GovernedSkill> = other_enabled_skills
        .iter()
        .filter(|s| s.skill_id != skill.skill_id)
        .cloned()
        .collect();
    candidate_set.push(skill.clone());

    let mut assembled = always_on_text.to_string();
    for s in &candidate_set {
        assembled.push_str("\n\n");
        assembled.push_str(&wrap_skill_with_fence(s));
    }

    let report = evaluate_context_bill(
        always_on_text,
        &candidate_set,
        valid_roles,
        valid_tools,
        &assembled,
    );
    if !report.passed {
        return Err(GovernanceError::ContextBillViolation(report.violations));
    }

    let mut updated = skill.clone();
    updated.status = SkillGovernanceState::Enabled;
    updated.approved_body_sha256 = Some(expected_sha);
    updated.updated_at_ms = now_ms;
    Ok((updated, report))
}

pub fn build_fenced_skill_context(
    role_id: &str,
    skills: &[GovernedSkill],
    always_on_text: &str,
    valid_roles: &BTreeSet<String>,
    valid_tools: &BTreeSet<String>,
) -> (String, ContextBillReport) {
    let active: Vec<GovernedSkill> = skills
        .iter()
        .filter(|s| {
            !skill_is_retired(&s.skill_id)
                && s.status == SkillGovernanceState::Enabled
                && s.approved_body_sha256.as_deref() == Some(s.body_sha256.as_str())
                && s.applies_to.iter().any(|r| r == role_id)
        })
        .cloned()
        .collect();

    let mut fenced_parts = Vec::new();
    for s in &active {
        fenced_parts.push(wrap_skill_with_fence(s));
    }
    let fenced_block = fenced_parts.join("\n\n");
    let assembled = if fenced_block.is_empty() {
        always_on_text.to_string()
    } else {
        format!("{always_on_text}\n\n{fenced_block}")
    };
    let report = evaluate_context_bill(
        always_on_text,
        &active,
        valid_roles,
        valid_tools,
        &assembled,
    );
    if !report.passed {
        return (String::new(), report);
    }
    (fenced_block, report)
}

#[derive(Debug, Deserialize)]
struct SkillIndexFile {
    #[serde(default)]
    skills: Vec<SkillIndexEntry>,
}

#[derive(Debug, Deserialize)]
struct SkillIndexEntry {
    file: String,
}

pub fn parse_skill_markdown(
    raw: &str,
    fallback_id: &str,
    referenced_in_index: bool,
    source_path: Option<String>,
    now_ms: u64,
) -> GovernedSkill {
    let mut skill_id = fallback_id.to_string();
    let mut title = fallback_id.to_string();
    let mut applies_to = Vec::new();
    let mut requires_tools = Vec::new();
    let mut body = raw.to_string();

    if let Some(after_open) = raw.strip_prefix("---\n") {
        if let Some((front, rest)) = after_open.split_once("\n---\n") {
            body = rest.trim().to_string();
            for line in front.lines() {
                if let Some((k, v)) = line.split_once(':') {
                    let key = k.trim();
                    let val = v.trim();
                    match key {
                        "skill_id" | "id" => {
                            if !val.is_empty() {
                                skill_id = val.to_string();
                            }
                        }
                        "title" => {
                            if !val.is_empty() {
                                title = val.to_string();
                            }
                        }
                        "applies_to" => applies_to = parse_inline_list(val),
                        "requires_tools" => requires_tools = parse_inline_list(val),
                        _ => {}
                    }
                }
            }
        }
    }

    let body_sha256 = sha256_hex(body.as_bytes());
    GovernedSkill {
        skill_id,
        title,
        applies_to,
        requires_tools,
        body,
        body_sha256,
        referenced_in_index,
        status: SkillGovernanceState::Staged,
        source_path,
        approved_body_sha256: None,
        created_at_ms: now_ms,
        updated_at_ms: now_ms,
    }
}

fn parse_inline_list(val: &str) -> Vec<String> {
    let trimmed = val
        .trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    trimmed
        .split(',')
        .map(|s| s.trim().trim_matches('"').trim_matches('\'').to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

pub fn load_workspace_skills_from_dir(
    workspace_root: &Path,
    now_ms: u64,
) -> Result<Vec<GovernedSkill>, String> {
    let skills_dir = workspace_root.join(".studio").join("skills");
    if !skills_dir.exists() {
        return Ok(Vec::new());
    }
    if fs::symlink_metadata(&skills_dir)
        .map(|m| m.file_type().is_symlink())
        .unwrap_or(false)
    {
        return Err("skills_dir_symlink_forbidden".to_string());
    }

    let mut indexed_files = BTreeSet::new();
    let index_path = skills_dir.join("index.json");
    if index_path.is_file() {
        if fs::symlink_metadata(&index_path)
            .map(|m| m.file_type().is_symlink())
            .unwrap_or(false)
        {
            return Err("skills_index_symlink_forbidden".to_string());
        }
        let raw_idx =
            fs::read_to_string(&index_path).map_err(|e| format!("skills_index_read_failed:{e}"))?;
        let parsed: SkillIndexFile =
            serde_json::from_str(&raw_idx).map_err(|e| format!("skills_index_parse_failed:{e}"))?;
        for entry in parsed.skills {
            indexed_files.insert(entry.file);
        }
    }

    let mut entries = Vec::new();
    let read_dir = fs::read_dir(&skills_dir).map_err(|e| format!("skills_dir_read_failed:{e}"))?;
    let mut paths = Vec::new();
    for item in read_dir {
        let entry = item.map_err(|e| format!("skills_dir_entry_failed:{e}"))?;
        let path = entry.path();
        if path.extension().and_then(|s| s.to_str()) == Some("md") {
            paths.push(path);
        }
    }
    paths.sort();

    for path in paths {
        if fs::symlink_metadata(&path)
            .map(|m| m.file_type().is_symlink())
            .unwrap_or(false)
        {
            return Err(format!("skill_file_symlink_forbidden:{}", path.display()));
        }
        let file_name = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or_default()
            .to_string();
        let fallback_id = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("skill")
            .to_string();
        let raw = fs::read_to_string(&path)
            .map_err(|e| format!("skill_file_read_failed:{file_name}:{e}"))?;
        let referenced = indexed_files.contains(&file_name);
        let rel = format!(".studio/skills/{file_name}");
        let skill = parse_skill_markdown(&raw, &fallback_id, referenced, Some(rel), now_ms);
        if !skill_is_retired(&skill.skill_id) {
            entries.push(skill);
        }
    }
    Ok(entries)
}

pub fn stage_method_pack(
    pack: MethodPackV1,
    now_ms: u64,
) -> Result<GovernedMethodPack, GovernanceError> {
    pack.validate()
        .map_err(GovernanceError::InvalidMethodPack)?;
    let canonical = serde_json::to_string(&pack).unwrap_or_default();
    let body_sha256 = sha256_hex(canonical.as_bytes());
    Ok(GovernedMethodPack {
        pack,
        body_sha256,
        is_builtin: false,
        status: SkillGovernanceState::Staged,
        approved_body_sha256: None,
        created_at_ms: now_ms,
        updated_at_ms: now_ms,
    })
}

pub fn approve_method_pack(
    record: &GovernedMethodPack,
    actor_role: &str,
    confirmed_body_sha256: &str,
    now_ms: u64,
) -> Result<GovernedMethodPack, GovernanceError> {
    if actor_role != "human" {
        return Err(GovernanceError::SelfApproveForbidden);
    }
    record
        .pack
        .validate()
        .map_err(GovernanceError::InvalidMethodPack)?;
    let canonical = serde_json::to_string(&record.pack).unwrap_or_default();
    let expected_sha = sha256_hex(canonical.as_bytes());
    if confirmed_body_sha256.trim() != expected_sha || record.body_sha256 != expected_sha {
        return Err(GovernanceError::FullBodyReviewRequired);
    }
    let mut updated = record.clone();
    updated.status = SkillGovernanceState::Enabled;
    updated.approved_body_sha256 = Some(expected_sha);
    updated.updated_at_ms = now_ms;
    Ok(updated)
}

pub fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let bit_len = (data.len() as u64) * 8;
    let mut msg = data.to_vec();
    msg.push(0x80);
    while (msg.len() % 64) != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in msg.as_chunks::<64>().0 {
        let mut w = [0u32; 64];
        for (slot, c4) in w.iter_mut().take(16).zip(chunk.as_chunks::<4>().0) {
            *slot = u32::from_be_bytes(*c4);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for (k, word) in K.iter().copied().zip(w.iter().copied()) {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(k)
                .wrapping_add(word);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }
    let mut hex = String::with_capacity(64);
    for word in h {
        hex.push_str(&format!("{word:08x}"));
    }
    hex
}
