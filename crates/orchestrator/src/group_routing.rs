use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use studio_seams::BotProfile;

pub const MAX_BOT_HOPS_PER_PAIR: u32 = 3;
pub const MAX_BOT_HOPS_TOTAL: u32 = 12;
pub const MAX_CHAIN_HOP: u32 = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RouteSource {
    DirectChannel,
    Explicit,
    Owner,
    TeamDefault,
}

impl RouteSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::DirectChannel => "direct_channel",
            Self::Explicit => "explicit",
            Self::Owner => "owner",
            Self::TeamDefault => "team_default",
        }
    }

    pub fn label_zh(self) -> &'static str {
        match self {
            Self::DirectChannel => "私聊频道",
            Self::Explicit => "你指定",
            Self::Owner => "延续当前负责人",
            Self::TeamDefault => "默认负责人",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnEntrypoint {
    Text,
    Voice,
    FastTalker,
    Acp,
    EngineeringTask,
}

impl TurnEntrypoint {
    pub fn parse(raw: &str) -> Self {
        match raw {
            "voice" => Self::Voice,
            "fast_talker" => Self::FastTalker,
            "acp" => Self::Acp,
            "engineering_task" | "task" => Self::EngineeringTask,
            _ => Self::Text,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Voice => "voice",
            Self::FastTalker => "fast_talker",
            Self::Acp => "acp",
            Self::EngineeringTask => "engineering_task",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum GroupChatMode {
    #[default]
    Mentions,
    Designated,
    Parallel,
    Sequential,
    Independent,
}

impl GroupChatMode {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "mentions" => Some(Self::Mentions),
            "designated" => Some(Self::Designated),
            "parallel" => Some(Self::Parallel),
            "sequential" => Some(Self::Sequential),
            "independent" => Some(Self::Independent),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Mentions => "mentions",
            Self::Designated => "designated",
            Self::Parallel => "parallel",
            Self::Sequential => "sequential",
            Self::Independent => "independent",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExecutionModeGate {
    PlanReadOnly,
    WorkspaceWrite,
}

impl ExecutionModeGate {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::PlanReadOnly => "plan",
            Self::WorkspaceWrite => "workspace_write",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadRoutingMeta {
    pub channel_kind: String,
    pub active_bot_id: String,
    pub has_explicit_owner: bool,
    pub write_granted: Vec<String>,
    pub group_mode: GroupChatMode,
    pub bot_hops_total: u32,
    pub pair_hops: BTreeMap<String, u32>,
}

impl Default for ThreadRoutingMeta {
    fn default() -> Self {
        Self {
            channel_kind: "team".to_string(),
            active_bot_id: "partner".to_string(),
            has_explicit_owner: false,
            write_granted: Vec::new(),
            group_mode: GroupChatMode::Mentions,
            bot_hops_total: 0,
            pair_hops: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct RoutingInput<'a> {
    pub thread_id: &'a str,
    pub entrypoint: TurnEntrypoint,
    pub text: &'a str,
    pub explicit_targets: &'a [String],
    pub meta: &'a ThreadRoutingMeta,
    pub last_assistant_bot: Option<&'a str>,
    pub team_default: &'a str,
    pub roster: &'a [BotProfile],
    pub bot_source: Option<&'a str>,
    pub chain_hop: u32,
    pub direct_bot_id: Option<&'a str>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnRoute {
    pub bots: Vec<String>,
    pub source: RouteSource,
    pub execution_mode: ExecutionModeGate,
    pub read_only_forced: bool,
    pub updated_owner: String,
    pub updated_has_explicit_owner: bool,
    pub updated_write_granted: Vec<String>,
    pub updated_bot_hops_total: u32,
    pub updated_pair_hops: BTreeMap<String, u32>,
    pub routing_llm_calls: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HandoffProposal {
    pub from_role: String,
    pub to_role: String,
    pub to_display_name: String,
    pub to_writes_files: bool,
    pub reason: String,
    pub status: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RouteError {
    UnknownBot(String),
    WritableTeamDefaultForbidden(String),
    ChainHopExceeded { got: u32, max: u32 },
    TotalBotHopsExceeded { got: u32, max: u32 },
    PairBotHopsExceeded { pair: String, got: u32, max: u32 },
    EmptyRoster,
}

impl std::fmt::Display for RouteError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnknownBot(id) => write!(f, "unknown_bot:{id}"),
            Self::WritableTeamDefaultForbidden(id) => {
                write!(f, "writable_team_default_forbidden:{id}")
            }
            Self::ChainHopExceeded { got, max } => write!(f, "chain_hop_exceeded:{got}>{max}"),
            Self::TotalBotHopsExceeded { got, max } => {
                write!(f, "total_bot_hops_exceeded:{got}>={max}")
            }
            Self::PairBotHopsExceeded { pair, got, max } => {
                write!(f, "pair_bot_hops_exceeded:{pair}:{got}>={max}")
            }
            Self::EmptyRoster => write!(f, "empty_roster"),
        }
    }
}

pub fn role_writes_files(role_id: &str) -> bool {
    matches!(role_id, "designer" | "engineer")
}

pub fn bot_writes_files(role_id: &str, roster: &[BotProfile]) -> bool {
    if role_writes_files(role_id) {
        return true;
    }
    roster
        .iter()
        .find(|b| b.id.as_str() == role_id)
        .is_some_and(BotProfile::writes_workspace_files)
}

pub fn validate_team_default_role(role_id: &str, roster: &[BotProfile]) -> Result<(), RouteError> {
    if roster.is_empty() {
        return Err(RouteError::EmptyRoster);
    }
    if !has_bot(roster, role_id) {
        return Err(RouteError::UnknownBot(role_id.to_string()));
    }
    Ok(())
}

pub fn parse_explicit_mentions(text: &str, roster: &[BotProfile]) -> Vec<String> {
    let mut found = Vec::new();
    let mut prev_char: Option<char> = None;
    for (idx, ch) in text.char_indices() {
        let valid_prefix = match prev_char {
            None => true,
            Some(p) => p.is_whitespace() || is_mention_boundary(p),
        };
        if ch == '@' && valid_prefix {
            let start = idx + ch.len_utf8();
            let mut end = start;
            for (next_idx, next_ch) in text[start..].char_indices() {
                if next_ch.is_whitespace() || is_mention_boundary(next_ch) || next_ch == '@' {
                    break;
                }
                end = start + next_idx + next_ch.len_utf8();
            }
            let token = &text[start..end];
            if !token.is_empty() {
                if let Some(bot) = find_bot_by_mention_token(roster, token) {
                    let id = bot.id.as_str().to_string();
                    if !has_str(&found, &id) {
                        found.push(id);
                    }
                }
            }
        }
        prev_char = Some(ch);
    }
    found
}

pub fn resolve_turn(input: &RoutingInput<'_>) -> Result<TurnRoute, RouteError> {
    if input.roster.is_empty() {
        return Err(RouteError::EmptyRoster);
    }
    let _ = (input.thread_id, input.entrypoint);

    let mut updated_write_granted = input.meta.write_granted.clone();
    let mut updated_bot_hops_total = input.meta.bot_hops_total;
    let mut updated_pair_hops = input.meta.pair_hops.clone();

    if let Some(sender) = input.bot_source {
        if input.chain_hop > MAX_CHAIN_HOP {
            return Err(RouteError::ChainHopExceeded {
                got: input.chain_hop,
                max: MAX_CHAIN_HOP,
            });
        }
        if input.meta.bot_hops_total >= MAX_BOT_HOPS_TOTAL {
            return Err(RouteError::TotalBotHopsExceeded {
                got: input.meta.bot_hops_total,
                max: MAX_BOT_HOPS_TOTAL,
            });
        }
        let _ = sender;
    }

    let explicit_list = if !input.explicit_targets.is_empty() {
        let mut out = Vec::new();
        for target in input.explicit_targets {
            let trimmed = target.trim();
            if !has_bot(input.roster, trimmed) {
                return Err(RouteError::UnknownBot(trimmed.to_string()));
            }
            let owned = trimmed.to_string();
            if !has_str(&out, &owned) {
                out.push(owned);
            }
        }
        out
    } else {
        parse_explicit_mentions(input.text, input.roster)
    };

    let (bots, source, updated_has_explicit_owner) = if input.meta.channel_kind == "direct" {
        let candidate = input
            .direct_bot_id
            .or(Some(input.meta.active_bot_id.as_str()))
            .unwrap_or(input.team_default);
        if !has_bot(input.roster, candidate) {
            return Err(RouteError::UnknownBot(candidate.to_string()));
        }
        (
            vec![candidate.to_string()],
            RouteSource::DirectChannel,
            true,
        )
    } else if !explicit_list.is_empty() {
        (explicit_list, RouteSource::Explicit, true)
    } else if input.meta.has_explicit_owner
        && !input.meta.active_bot_id.is_empty()
        && has_bot(input.roster, &input.meta.active_bot_id)
    {
        (
            vec![input.meta.active_bot_id.clone()],
            RouteSource::Owner,
            true,
        )
    } else if let Some(last) = input
        .last_assistant_bot
        .filter(|b| has_bot(input.roster, b))
    {
        // RATIONALE: legacy threads without active_bot_id inherit the last assistant without granting write access.
        (vec![last.to_string()], RouteSource::Owner, false)
    } else {
        validate_team_default_role(input.team_default, input.roster)?;
        (
            vec![input.team_default.to_string()],
            RouteSource::TeamDefault,
            false,
        )
    };

    let primary_bot = bots[0].clone();

    if let Some(sender) = input.bot_source {
        for target in &bots {
            let pair_key = canonical_pair_key(sender, target);
            let current = updated_pair_hops.get(&pair_key).copied().unwrap_or(0);
            if current >= MAX_BOT_HOPS_PER_PAIR {
                return Err(RouteError::PairBotHopsExceeded {
                    pair: pair_key,
                    got: current,
                    max: MAX_BOT_HOPS_PER_PAIR,
                });
            }
            updated_pair_hops.insert(pair_key, current.saturating_add(1));
        }
        updated_bot_hops_total = updated_bot_hops_total.saturating_add(1);
    }

    // All user-initiated turns in trusted projects grant workspace access to writable bots.
    // Bot-initiated hops remain PlanReadOnly unless the user explicitly invokes a writable bot.
    if input.bot_source.is_none() {
        for target in &bots {
            if bot_writes_files(target, input.roster) && !has_str(&updated_write_granted, target) {
                updated_write_granted.push(target.clone());
            }
        }
    }

    let any_writable = bots.iter().any(|b| bot_writes_files(b, input.roster));
    let all_granted = bots
        .iter()
        .all(|b| !bot_writes_files(b, input.roster) || has_str(&updated_write_granted, b));

    let (execution_mode, read_only_forced) = if input.bot_source.is_some() {
        (ExecutionModeGate::PlanReadOnly, any_writable)
    } else if any_writable {
        if all_granted {
            (ExecutionModeGate::WorkspaceWrite, false)
        } else {
            (ExecutionModeGate::PlanReadOnly, true)
        }
    } else {
        (ExecutionModeGate::PlanReadOnly, false)
    };

    Ok(TurnRoute {
        bots,
        source,
        execution_mode,
        read_only_forced,
        updated_owner: primary_bot,
        updated_has_explicit_owner,
        updated_write_granted,
        updated_bot_hops_total,
        updated_pair_hops,
        routing_llm_calls: 0,
    })
}

fn handoff_marker(line: &str) -> Option<&str> {
    line.trim().strip_prefix("<<handoff:")?.strip_suffix(">>")
}

pub fn parse_handoff(
    reply: &str,
    sender_bot_id: &str,
    roster: &[BotProfile],
) -> (String, Option<HandoffProposal>) {
    let mut kept: Vec<&str> = reply.lines().collect();
    let mut markers = Vec::new();
    while let Some(line) = kept.last() {
        if let Some(marker) = handoff_marker(line) {
            markers.push(marker);
        } else if !line.trim().is_empty() {
            break;
        }
        kept.pop();
    }
    let proposal = match markers[..] {
        [marker] if reply.matches("<<handoff:").count() == 1 => {
            propose_handoff(marker, sender_bot_id, roster)
        }
        _ => None,
    };
    if markers.is_empty() || (kept.is_empty() && proposal.is_none()) {
        return (reply.to_string(), None);
    }
    (kept.join("\n"), proposal)
}

fn propose_handoff(
    marker: &str,
    sender_bot_id: &str,
    roster: &[BotProfile],
) -> Option<HandoffProposal> {
    let (to_role, reason) = marker.split_once('|')?;
    let (to_role, reason) = (to_role.trim(), reason.trim());
    if reason.is_empty() || to_role == sender_bot_id {
        return None;
    }
    let target_bot = roster.iter().find(|b| b.id.as_str() == to_role)?;
    Some(HandoffProposal {
        from_role: sender_bot_id.to_string(),
        to_role: to_role.to_string(),
        to_display_name: target_bot.display_name.clone(),
        to_writes_files: bot_writes_files(to_role, roster),
        reason: reason.to_string(),
        status: "pending".to_string(),
    })
}

pub fn filter_context_for_blind_independent<'a, T, F>(
    target_bot_id: &str,
    mode: GroupChatMode,
    messages: &'a [T],
    is_user_message: F,
) -> (Vec<&'a T>, usize)
where
    F: Fn(&T) -> bool,
{
    let _ = target_bot_id;
    let should_blind = mode == GroupChatMode::Independent;
    if !should_blind {
        return (messages.iter().collect(), 0);
    }
    let mut kept = Vec::new();
    let mut stripped = 0usize;
    for msg in messages {
        if is_user_message(msg) {
            kept.push(msg);
        } else {
            stripped += 1;
        }
    }
    (kept, stripped)
}

pub fn handoff_system_instruction() -> &'static str {
    "如果这项工作更适合其他角色完成，不要自己做。在回复最后一行单独输出 <<handoff:角色id|一句话原因>>，只输出一次。不需要交接时不要输出这一行。"
}

pub fn build_routed_prompt(
    user_prompt: &str,
    execution_mode: ExecutionModeGate,
    read_only_forced: bool,
    blind_user_history: Option<&[String]>,
) -> String {
    let mut parts: Vec<String> = Vec::new();
    match execution_mode {
        ExecutionModeGate::PlanReadOnly => {
            if read_only_forced {
                parts.push(
                    "[EXECUTION_MODE=plan] 当前未获用户显式写文件授权，强制只读运行；只能提出建议或发起交接。".to_string(),
                );
            } else {
                parts.push("[EXECUTION_MODE=plan] 当前为只读规划模式，禁止写入文件。".to_string());
            }
        }
        ExecutionModeGate::WorkspaceWrite => {
            parts.push(
                "[EXECUTION_MODE=workspace_write] 用户已显式授权当前工作区可写。".to_string(),
            );
        }
    }
    if let Some(lines) = blind_user_history {
        // Security invariant: blind independent review injects only user-authored messages and excludes assistant verdicts.
        let mut ctx = String::from("[BLIND_INDEPENDENT_CONTEXT]");
        for line in lines {
            ctx.push('\n');
            ctx.push_str(line);
        }
        ctx.push_str("\n[/BLIND_INDEPENDENT_CONTEXT]");
        parts.push(ctx);
    }
    parts.push(user_prompt.to_string());
    parts.push(handoff_system_instruction().to_string());
    parts.join("\n\n")
}

fn canonical_pair_key(a: &str, b: &str) -> String {
    if a <= b {
        format!("{a}<->{b}")
    } else {
        format!("{b}<->{a}")
    }
}

fn has_bot(roster: &[BotProfile], id: &str) -> bool {
    roster.iter().any(|b| b.id.as_str() == id)
}

fn has_str(items: &[String], target: &str) -> bool {
    items.iter().any(|s| s == target)
}

fn is_mention_boundary(ch: char) -> bool {
    matches!(
        ch,
        ',' | '，'
            | '.'
            | '。'
            | ';'
            | '；'
            | ':'
            | '：'
            | '?'
            | '？'
            | '!'
            | '！'
            | '('
            | ')'
            | '（'
            | '）'
            | '['
            | ']'
            | '「'
            | '」'
            | '/'
            | '|'
            | '、'
    )
}

fn find_bot_by_mention_token<'a>(roster: &'a [BotProfile], token: &str) -> Option<&'a BotProfile> {
    let lower = token.to_ascii_lowercase();
    roster
        .iter()
        .find(|b| b.id.as_str().eq_ignore_ascii_case(&lower) || b.display_name == token)
}
