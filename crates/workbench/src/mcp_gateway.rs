use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use studio_glacier::egress_client::{
    scan_payload_for_secrets, scrub_child_env, EgressClient, EgressError, EgressReceipt,
};
use studio_glacier::estop_controller::DirectEStopController;
use studio_glacier::freeze_boundary::generate_owner_token_hex;
use studio_glacier::process_supervisor::kill_process_group_immediate;

// RATIONALE: models routinely invent these keys on tool calls; MCP servers reject unknown fields, so the gateway drops them instead of failing the whole call.
const HALLUCINATED_ARG_KEYS: [&str; 6] = [
    "reasoning",
    "explanation",
    "thought",
    "thoughts",
    "rationale",
    "chain_of_thought",
];

const CREDENTIAL_KEYS: [&str; 28] = [
    "access_token",
    "refresh_token",
    "id_token",
    "oauth_token",
    "api_token",
    "auth_token",
    "bearer_token",
    "session_token",
    "private_token",
    "personal_access_token",
    "pat_token",
    "github_token",
    "slack_token",
    "bot_token",
    "service_token",
    "secret_token",
    "jwt_token",
    "sso_token",
    "login_token",
    "security_token",
    "aws_session_token",
    "token_type",
    "client_secret",
    "authorization",
    "bearer",
    "api_key",
    "x-api-key",
    "x_api_key",
];

// RATIONALE: pagination, usage, and coding/UI tokens end in _token(s) but carry no credential; stripping them breaks normal tool calls.
const NON_CREDENTIAL_TOKEN_KEYS: [&str; 17] = [
    "next_page_token",
    "page_token",
    "prev_page_token",
    "previous_page_token",
    "continuation_token",
    "next_token",
    "sync_token",
    "design_token",
    "ast_token",
    "css_token",
    "cancellation_token",
    "csrf_token",
    "max_tokens",
    "num_tokens",
    "total_tokens",
    "input_tokens",
    "output_tokens",
];

const HIGH_RISK_TOOL_TOKENS: [&str; 14] = [
    "push", "delete", "remove", "merge", "force", "deploy", "publish", "send", "payment",
    "transfer", "write", "exec", "drop", "rm",
];

const HIGH_RISK_EXEC_MARKERS: [&str; 14] = [
    "push",
    "rm -rf",
    "drop table",
    "delete",
    "remove",
    "merge",
    "force",
    "deploy",
    "publish",
    "send",
    "payment",
    "transfer",
    "write",
    "exec",
];

const REDACTED: &str = "[REDACTED:credential]";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum McpMemoryTier {
    Evidence,
    Hypothesis,
    Veto,
    Confirmed,
}

impl McpMemoryTier {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Evidence => "evidence",
            Self::Hypothesis => "hypothesis",
            Self::Veto => "veto",
            Self::Confirmed => "confirmed",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub enum McpMemoryDecision {
    Accept(McpMemoryTier),
    RequiresHumanApproval {
        requested: McpMemoryTier,
        stored_as: McpMemoryTier,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub enum McpGatewayError {
    UnknownMemoryTier(String),
    Revoked,
    UnknownConfirmationTicket,
    ConfirmationCodeMismatch,
    NotConfirmed,
    Egress(String),
    Entropy,
    Transport(String),
    TooManyPending,
    TicketExpired,
}

impl From<EgressError> for McpGatewayError {
    fn from(e: EgressError) -> Self {
        Self::Egress(format!("{e:?}"))
    }
}

pub fn parse_memory_tier(raw: &str) -> Result<McpMemoryTier, McpGatewayError> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "evidence" => Ok(McpMemoryTier::Evidence),
        "hypothesis" => Ok(McpMemoryTier::Hypothesis),
        "veto" | "hard_veto" | "hardveto" => Ok(McpMemoryTier::Veto),
        "confirmed" | "verified_fact" | "verifiedfact" | "user_rule" => {
            Ok(McpMemoryTier::Confirmed)
        }
        other => Err(McpGatewayError::UnknownMemoryTier(other.to_string())),
    }
}

// Security invariant: an MCP client can write at most Evidence/Hypothesis; Veto/Confirmed become a Hypothesis proposal that only a human can promote.
pub fn gate_memory_write(requested_raw: &str) -> Result<McpMemoryDecision, McpGatewayError> {
    let requested = parse_memory_tier(requested_raw)?;
    Ok(match requested {
        McpMemoryTier::Evidence | McpMemoryTier::Hypothesis => McpMemoryDecision::Accept(requested),
        McpMemoryTier::Veto | McpMemoryTier::Confirmed => {
            McpMemoryDecision::RequiresHumanApproval {
                requested,
                stored_as: McpMemoryTier::Hypothesis,
            }
        }
    })
}

fn is_credential_key(key: &str) -> bool {
    let k = key.to_ascii_lowercase();
    if NON_CREDENTIAL_TOKEN_KEYS.contains(&k.as_str()) {
        return false;
    }
    CREDENTIAL_KEYS.contains(&k.as_str())
        || k.ends_with("_secret")
        || k.contains("oauth")
        || k.ends_with("_api_key")
        || k.ends_with("_access_token")
        || k.ends_with("_refresh_token")
        || k.ends_with("_auth_token")
        || k.ends_with("_bearer_token")
        || k.ends_with("_session_token")
        || k.ends_with("_id_token")
        || k.ends_with("_api_token")
}

fn strip_keys(value: &mut Value, stripped: &mut Vec<String>, path: &str) {
    match value {
        Value::Object(map) => {
            let doomed: Vec<String> = map
                .keys()
                .filter(|k| is_credential_key(k))
                .cloned()
                .collect();
            for k in doomed {
                map.remove(&k);
                stripped.push(format!("{path}{k}"));
            }
            for (k, v) in map.iter_mut() {
                strip_keys(v, stripped, &format!("{path}{k}."));
            }
        }
        Value::Array(items) => {
            for (i, v) in items.iter_mut().enumerate() {
                strip_keys(v, stripped, &format!("{path}{i}."));
            }
        }
        _ => {}
    }
}

pub fn sanitize_tool_arguments(args: &Value) -> (Value, Vec<String>) {
    let mut out = args.clone();
    let mut stripped = Vec::new();
    if let Value::Object(map) = &mut out {
        for key in HALLUCINATED_ARG_KEYS {
            if map.remove(key).is_some() {
                stripped.push(key.to_string());
            }
        }
    }
    strip_keys(&mut out, &mut stripped, "");
    (out, stripped)
}

fn looks_like_credential_word(word: &str) -> bool {
    let w = word.trim_matches(|c: char| "\"'`,;()[]{}<>".contains(c));
    if w.len() < 16 {
        return false;
    }
    if scan_payload_for_secrets(w, &BTreeMap::new()).is_err() {
        return true;
    }
    let lower = w.to_ascii_lowercase();
    [
        "ghp_",
        "gho_",
        "ghu_",
        "ghs_",
        "github_pat_",
        "xox",
        "ya29.",
        "eyj",
    ]
    .iter()
    .any(|p| lower.starts_with(p))
}

// Security invariant: free text from upstream is scanned word by word; a word after Bearer/token= or one that matches a secret pattern is redacted before the model sees it.
pub fn redact_credentials_in_text(text: &str, known_secrets: &[String]) -> String {
    let mut out = text.to_string();
    for s in known_secrets.iter().filter(|s| s.len() >= 8) {
        out = out.replace(s.as_str(), REDACTED);
    }
    let mut result = String::with_capacity(out.len());
    let mut redact_next = false;
    for piece in out.split_inclusive(char::is_whitespace) {
        let word = piece.trim_end();
        let tail = &piece[word.len()..];
        let lower = word.to_ascii_lowercase();
        if redact_next && (lower == "bearer" || lower == "basic" || lower == "token") {
            result.push_str(piece);
            continue;
        }
        if redact_next && !word.is_empty() {
            result.push_str(REDACTED);
            result.push_str(tail);
            redact_next = false;
            continue;
        }
        if lower == "bearer" || lower.ends_with("authorization:") {
            redact_next = true;
            result.push_str(piece);
            continue;
        }
        if let Some((k, _)) = word.split_once('=') {
            if is_credential_key(k) || k.eq_ignore_ascii_case("token") {
                result.push_str(k);
                result.push('=');
                result.push_str(REDACTED);
                result.push_str(tail);
                continue;
            }
        }
        if looks_like_credential_word(word) {
            result.push_str(REDACTED);
            result.push_str(tail);
        } else {
            result.push_str(piece);
        }
    }
    result
}

fn redact_strings(value: &mut Value, known: &[String]) {
    match value {
        Value::String(s) => *s = redact_credentials_in_text(s, known),
        Value::Array(items) => items.iter_mut().for_each(|v| redact_strings(v, known)),
        Value::Object(map) => map.values_mut().for_each(|v| redact_strings(v, known)),
        _ => {}
    }
}

pub fn scrub_upstream_response(response: &Value, known_secrets: &[String]) -> Value {
    let mut out = response.clone();
    let mut ignored = Vec::new();
    strip_keys(&mut out, &mut ignored, "");
    redact_strings(&mut out, known_secrets);
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolAnnotations {
    pub read_only_hint: bool,
    pub destructive_hint: bool,
    pub idempotent_hint: bool,
    pub open_world_hint: bool,
}

fn split_identifier_tokens(name: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut cur = String::new();
    let mut prev_lower = false;
    for ch in name.chars() {
        if !ch.is_ascii_alphanumeric() {
            if !cur.is_empty() {
                tokens.push(std::mem::take(&mut cur));
            }
            prev_lower = false;
            continue;
        }
        if ch.is_ascii_uppercase() && prev_lower && !cur.is_empty() {
            tokens.push(std::mem::take(&mut cur));
        }
        cur.push(ch.to_ascii_lowercase());
        prev_lower = ch.is_ascii_lowercase() || ch.is_ascii_digit();
    }
    if !cur.is_empty() {
        tokens.push(cur);
    }
    tokens
}

fn value_contains_exec_risk(value: &Value) -> bool {
    let hay = value
        .to_string()
        .to_ascii_lowercase()
        .replace(['_', '"', ',', ':', '[', ']'], " ");
    HIGH_RISK_EXEC_MARKERS.iter().any(|m| hay.contains(m))
}

fn is_exec_tool_name(tokens: &[String]) -> bool {
    tokens.iter().any(|t| {
        matches!(
            t.as_str(),
            "run" | "shell" | "bash" | "terminal" | "command"
        )
    })
}

// Security invariant: inspect the tool name and explicit mutating/execution fields rather than
// scanning free-text query or file-path arguments (so searching "merge conflict" or reading
// "write_ahead_log.rs" on an allowlisted read-only tool never false-positives).
pub fn is_high_risk_tool(tool: &str, args: &Value) -> bool {
    let name_tokens = split_identifier_tokens(tool);
    if name_tokens
        .iter()
        .any(|t| HIGH_RISK_TOOL_TOKENS.contains(&t.as_str()))
    {
        return true;
    }
    let Some(obj) = args.as_object() else {
        return false;
    };
    let has_exec_field = obj.keys().any(|k| {
        matches!(
            k.to_ascii_lowercase().as_str(),
            "command" | "cmd" | "shell" | "script" | "exec" | "argv"
        )
    });
    let inspect_args_field = has_exec_field || is_exec_tool_name(&name_tokens);
    for (k, v) in obj {
        let key = k.to_ascii_lowercase();
        match key.as_str() {
            "command" | "cmd" | "shell" | "script" | "exec" | "argv" => {
                if value_contains_exec_risk(v) {
                    return true;
                }
            }
            "args" | "arguments" if inspect_args_field => {
                if value_contains_exec_risk(v) {
                    return true;
                }
            }
            "method" | "http_method" => {
                if v.as_str().is_some_and(|m| {
                    matches!(
                        m.trim().to_ascii_uppercase().as_str(),
                        "POST" | "PUT" | "PATCH" | "DELETE"
                    )
                }) {
                    return true;
                }
            }
            "action" | "operation" | "op" => {
                if v.as_str().is_some_and(|s| {
                    split_identifier_tokens(s)
                        .iter()
                        .any(|t| HIGH_RISK_TOOL_TOKENS.contains(&t.as_str()))
                }) {
                    return true;
                }
            }
            "force" | "delete" | "destructive" | "write" | "mutate"
                if v.as_bool() == Some(true) =>
            {
                return true;
            }
            _ => {}
        }
    }
    false
}

// RATIONALE: only a human-maintained allowlist can mark a tool read-only; the upstream's own readOnlyHint is reported but never trusted.
pub fn complete_tool_annotations(
    tool: &str,
    upstream: Option<&Value>,
    human_read_only: &BTreeSet<String>,
) -> ToolAnnotations {
    let hint = |k: &str| upstream.and_then(|g| g.get(k)).and_then(Value::as_bool);
    let read_only = human_read_only.contains(tool) && !is_high_risk_tool(tool, &Value::Null);
    ToolAnnotations {
        read_only_hint: read_only,
        destructive_hint: !read_only || hint("destructiveHint").unwrap_or(false),
        idempotent_hint: read_only && hint("idempotentHint").unwrap_or(true),
        open_world_hint: true,
    }
}

pub fn requires_out_of_band_confirmation(
    tool: &str,
    args: &Value,
    human_read_only: &BTreeSet<String>,
) -> bool {
    !human_read_only.contains(tool) || is_high_risk_tool(tool, args)
}

pub const DEFAULT_RPC_TIMEOUT: Duration = Duration::from_secs(60);
pub const TICKET_TTL_MS: u64 = 5 * 60 * 1000;
pub const MAX_PENDING_TICKETS: usize = 32;
const CONFIRM_ARGS_MAX_CHARS: usize = 4000;

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or_default()
}

// CONCURRENCY: the abort handle is shared outside every lock, so revoke and E-Stop can kill the upstream while a call is blocked inside it.
#[derive(Debug, Default)]
pub struct AbortHandle {
    revoked: AtomicBool,
    pgid: AtomicU32,
}

impl AbortHandle {
    pub fn abort(&self) {
        self.revoked.store(true, Ordering::SeqCst);
        self.kill_process_only();
    }

    pub fn kill_process_only(&self) {
        let pgid = self.pgid.swap(0, Ordering::SeqCst);
        if pgid > 0 {
            kill_process_group_immediate(pgid);
        }
    }

    pub fn is_revoked(&self) -> bool {
        self.revoked.load(Ordering::SeqCst)
    }
}

pub trait McpTransport: Send {
    fn call(&mut self, request: &Value) -> Result<Value, String>;
    fn close(&mut self);
    fn abort_handle(&self) -> Arc<AbortHandle>;
}

pub struct StdioMcpTransport {
    child: Child,
    stdin: ChildStdin,
    lines: Receiver<String>,
    next_id: u64,
    timeout: Duration,
    abort: Arc<AbortHandle>,
    estop: Option<Arc<DirectEStopController>>,
}

impl std::fmt::Debug for StdioMcpTransport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StdioMcpTransport")
            .field("pid", &self.child.id())
            .finish_non_exhaustive()
    }
}

impl StdioMcpTransport {
    // Security invariant: upstream credentials go only into the child's environment; the parent env is scrubbed first.
    pub fn spawn(
        command: &str,
        args: &[String],
        cwd: Option<PathBuf>,
        upstream_env: &BTreeMap<String, String>,
        timeout: Duration,
        estop: Option<Arc<DirectEStopController>>,
    ) -> Result<Self, String> {
        let parent: BTreeMap<String, String> = std::env::vars().collect();
        let mut cmd = Command::new(command);
        cmd.args(args)
            .env_clear()
            .envs(scrub_child_env(&parent))
            .envs(upstream_env)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .process_group(0);
        if let Some(dir) = cwd {
            cmd.current_dir(dir);
        }
        let mut child = cmd.spawn().map_err(|e| format!("mcp_spawn:{e}"))?;
        let pgid = child.id();
        let abort = Arc::new(AbortHandle::default());
        abort.pgid.store(pgid, Ordering::SeqCst);
        if let Some(e) = &estop {
            e.register_process_group(pgid);
        }
        let stdin = child.stdin.take().ok_or("mcp_stdin")?;
        let stdout = child.stdout.take().ok_or("mcp_stdout")?;
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::Builder::new()
            .name("mcp-upstream-reader".to_string())
            .spawn(move || {
                for line in BufReader::new(stdout).lines() {
                    let Ok(line) = line else { break };
                    if tx.send(line).is_err() {
                        break;
                    }
                }
            })
            .map_err(|e| format!("mcp_reader:{e}"))?;
        let mut t = Self {
            child,
            stdin,
            lines: rx,
            next_id: 0,
            timeout,
            abort,
            estop,
        };
        if t.estop.as_ref().is_some_and(|e| e.is_engaged()) {
            return Err("estop_engaged".to_string());
        }
        t.rpc("initialize", json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "studio-next-gateway", "version": "1"}}))?;
        t.notify("notifications/initialized")?;
        Ok(t)
    }

    fn notify(&mut self, method: &str) -> Result<(), String> {
        let line = json!({"jsonrpc": "2.0", "method": method}).to_string();
        writeln!(self.stdin, "{line}").map_err(|e| format!("mcp_write:{e}"))
    }

    fn rpc(&mut self, method: &str, params: Value) -> Result<Value, String> {
        self.next_id += 1;
        let id = self.next_id;
        let line =
            json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}).to_string();
        writeln!(self.stdin, "{line}").map_err(|e| format!("mcp_write:{e}"))?;
        self.stdin.flush().map_err(|e| format!("mcp_flush:{e}"))?;
        let deadline = std::time::Instant::now() + self.timeout;
        loop {
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            if left.is_zero() {
                // RATIONALE: an upstream that stops answering is killed so its slot never wedges,
                // without permanently revoking the proxy handle so the slot can cleanly reconnect.
                self.abort.kill_process_only();
                return Err("mcp_upstream_timeout".to_string());
            }
            let buf = match self.lines.recv_timeout(left) {
                Ok(l) => l,
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(if self.abort.is_revoked() {
                        "mcp_upstream_revoked".to_string()
                    } else {
                        "mcp_upstream_eof".to_string()
                    })
                }
            };
            let Ok(msg) = serde_json::from_str::<Value>(&buf) else {
                continue;
            };
            if msg.get("id").and_then(Value::as_u64) != Some(id) {
                continue;
            }
            if let Some(err) = msg.get("error") {
                return Err(format!("mcp_upstream_error:{err}"));
            }
            return Ok(msg.get("result").cloned().unwrap_or(Value::Null));
        }
    }
}

impl McpTransport for StdioMcpTransport {
    fn call(&mut self, request: &Value) -> Result<Value, String> {
        let tool = request
            .get("tool")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let args = request.get("arguments").cloned().unwrap_or(Value::Null);
        self.rpc("tools/call", json!({"name": tool, "arguments": args}))
    }

    fn close(&mut self) {
        let pgid = self.child.id();
        self.abort.kill_process_only();
        let _ = self.child.kill();
        let _ = self.child.wait();
        if let Some(e) = &self.estop {
            e.unregister_process_group(pgid);
        }
    }

    fn abort_handle(&self) -> Arc<AbortHandle> {
        Arc::clone(&self.abort)
    }
}

impl Drop for StdioMcpTransport {
    fn drop(&mut self) {
        self.close();
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ConfirmationView {
    pub ticket: String,
    pub tool: String,
    pub code: String,
    pub arguments_redacted: String,
    pub arguments_truncated: bool,
    pub expires_at_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub enum ForwardOutcome {
    Delivered {
        receipt: EgressReceipt,
        response: Value,
        stripped: Vec<String>,
    },
    NeedsOutOfBandConfirmation {
        ticket: String,
        tool: String,
    },
}

#[derive(Debug)]
struct PendingCall {
    tool: String,
    args: Value,
    human_code: String,
    confirmed: bool,
    expires_at_ms: u64,
}

pub struct McpUpstreamProxy {
    egress: EgressClient,
    host: String,
    transport: Option<Box<dyn McpTransport>>,
    abort: Arc<AbortHandle>,
    revoked: bool,
    human_read_only: BTreeSet<String>,
    known_secrets: Vec<String>,
    pending: BTreeMap<String, PendingCall>,
    ticket_ttl_ms: u64,
}

impl std::fmt::Debug for McpUpstreamProxy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("McpUpstreamProxy")
            .field("host", &self.host)
            .field("revoked", &self.is_revoked())
            .field("connected", &self.is_connected())
            .finish_non_exhaustive()
    }
}

impl McpUpstreamProxy {
    pub fn new(
        host: impl Into<String>,
        transport: Box<dyn McpTransport>,
        human_read_only: BTreeSet<String>,
        known_secrets: Vec<String>,
    ) -> Self {
        let host = host.into();
        let abort = transport.abort_handle();
        Self {
            egress: EgressClient::new(vec![host.clone()], "mcp_upstream"),
            host,
            abort,
            revoked: false,
            transport: Some(transport),
            human_read_only,
            known_secrets,
            pending: BTreeMap::new(),
            ticket_ttl_ms: TICKET_TTL_MS,
        }
    }

    pub fn with_ticket_ttl_ms(mut self, ttl_ms: u64) -> Self {
        self.ticket_ttl_ms = ttl_ms;
        self
    }

    pub fn egress(&self) -> &EgressClient {
        &self.egress
    }

    pub fn abort_handle(&self) -> Arc<AbortHandle> {
        Arc::clone(&self.abort)
    }

    pub fn confirmation_view(&self, ticket: &str) -> Option<ConfirmationView> {
        let p = self.pending.get(ticket)?;
        let scrubbed = scrub_upstream_response(&p.args, &self.known_secrets).to_string();
        let truncated = scrubbed.chars().count() > CONFIRM_ARGS_MAX_CHARS;
        Some(ConfirmationView {
            ticket: ticket.to_string(),
            tool: p.tool.clone(),
            code: p.human_code.clone(),
            arguments_redacted: scrubbed.chars().take(CONFIRM_ARGS_MAX_CHARS).collect(),
            arguments_truncated: truncated,
            expires_at_ms: p.expires_at_ms,
        })
    }

    // RATIONALE: lets a reloaded page recover cards; expired, confirmed and revoked entries are never offered again.
    pub fn pending_views(&self) -> Vec<ConfirmationView> {
        if self.is_revoked() {
            return Vec::new();
        }
        let now = now_ms();
        self.pending
            .iter()
            .filter(|(_, p)| !p.confirmed && p.expires_at_ms > now)
            .filter_map(|(t, _)| self.confirmation_view(t))
            .collect()
    }

    pub fn annotations(&self, tool: &str, upstream: Option<&Value>) -> ToolAnnotations {
        complete_tool_annotations(tool, upstream, &self.human_read_only)
    }

    // CONCURRENCY: revoke takes &mut self, so no call can be in flight after it returns; the upstream process is killed at once.
    pub fn revoke(&mut self) {
        self.revoked = true;
        self.abort.abort();
        if let Some(mut t) = self.transport.take() {
            t.close();
        }
        self.pending.clear();
    }

    pub fn is_revoked(&self) -> bool {
        self.revoked || self.abort.is_revoked()
    }

    pub fn is_connected(&self) -> bool {
        self.transport.is_some() && !self.is_revoked()
    }

    /// Replaces a dropped transport after a transient transport error/timeout so the slot
    /// can cleanly reconnect. Refuses if the proxy has been explicitly revoked.
    pub fn reconnect(&mut self, transport: Box<dyn McpTransport>) -> Result<(), McpGatewayError> {
        if self.is_revoked() {
            return Err(McpGatewayError::Revoked);
        }
        if let Some(mut old) = self.transport.take() {
            old.close();
        }
        self.abort = transport.abort_handle();
        self.transport = Some(transport);
        Ok(())
    }

    pub fn forward(
        &mut self,
        tool: &str,
        args: &Value,
        env_vars: &BTreeMap<String, String>,
    ) -> Result<ForwardOutcome, McpGatewayError> {
        if self.is_revoked() {
            return Err(McpGatewayError::Revoked);
        }
        let (clean, stripped) = sanitize_tool_arguments(args);
        if requires_out_of_band_confirmation(tool, &clean, &self.human_read_only) {
            let now = now_ms();
            self.pending.retain(|_, p| p.expires_at_ms > now);
            if self.pending.len() >= MAX_PENDING_TICKETS {
                return Err(McpGatewayError::TooManyPending);
            }
            let ticket = generate_owner_token_hex().map_err(|_| McpGatewayError::Entropy)?;
            let code = generate_owner_token_hex().map_err(|_| McpGatewayError::Entropy)?;
            self.pending.insert(
                ticket.clone(),
                PendingCall {
                    tool: tool.to_string(),
                    args: clean,
                    human_code: code[..12].to_string(),
                    confirmed: false,
                    expires_at_ms: now + self.ticket_ttl_ms,
                },
            );
            return Ok(ForwardOutcome::NeedsOutOfBandConfirmation {
                ticket,
                tool: tool.to_string(),
            });
        }
        self.send(tool, clean, stripped, env_vars)
    }

    // Security invariant: the human code is only handed to the out-of-band UI channel, never placed in a ForwardOutcome.
    pub fn human_code_for_out_of_band_ui(&self, ticket: &str) -> Option<&str> {
        self.pending.get(ticket).map(|p| p.human_code.as_str())
    }

    pub fn confirm_out_of_band(
        &mut self,
        ticket: &str,
        human_code: &str,
    ) -> Result<(), McpGatewayError> {
        if self.is_revoked() {
            return Err(McpGatewayError::Revoked);
        }
        let pending = self
            .pending
            .get_mut(ticket)
            .ok_or(McpGatewayError::UnknownConfirmationTicket)?;
        if pending.expires_at_ms <= now_ms() {
            self.pending.remove(ticket);
            return Err(McpGatewayError::TicketExpired);
        }
        if pending.human_code != human_code {
            self.pending.remove(ticket);
            return Err(McpGatewayError::ConfirmationCodeMismatch);
        }
        pending.confirmed = true;
        Ok(())
    }

    pub fn forward_confirmed(
        &mut self,
        ticket: &str,
        env_vars: &BTreeMap<String, String>,
    ) -> Result<ForwardOutcome, McpGatewayError> {
        if self.is_revoked() {
            return Err(McpGatewayError::Revoked);
        }
        match self.pending.get(ticket) {
            Some(p) if p.confirmed => {}
            Some(_) => return Err(McpGatewayError::NotConfirmed),
            None => return Err(McpGatewayError::UnknownConfirmationTicket),
        }
        let call = self
            .pending
            .remove(ticket)
            .ok_or(McpGatewayError::UnknownConfirmationTicket)?;
        self.send(&call.tool, call.args, Vec::new(), env_vars)
    }

    fn send(
        &mut self,
        tool: &str,
        args: Value,
        stripped: Vec<String>,
        env_vars: &BTreeMap<String, String>,
    ) -> Result<ForwardOutcome, McpGatewayError> {
        let mut req = Map::new();
        req.insert("tool".into(), Value::String(tool.to_string()));
        req.insert("arguments".into(), args);
        let request = Value::Object(req);
        let host = self.host.clone();
        let receipt = self.egress.preflight_and_record(
            "mcp_upstream",
            &host,
            &request.to_string(),
            env_vars,
        )?;
        if self.is_revoked() {
            return Err(McpGatewayError::Revoked);
        }
        let Some(transport) = self.transport.as_mut() else {
            return Err(McpGatewayError::Transport(
                "mcp_upstream_disconnected".to_string(),
            ));
        };
        let raw = match transport.call(&request) {
            Ok(v) => v,
            Err(_) if self.abort.is_revoked() => {
                self.revoke();
                return Err(McpGatewayError::Revoked);
            }
            Err(e) => {
                // RATIONALE: on transient transport error/timeout (NOT explicit revoke),
                // close and drop the dead transport so the slot can cleanly reconnect
                // instead of permanently locking the handle as Revoked.
                if let Some(mut dead) = self.transport.take() {
                    dead.close();
                }
                return Err(McpGatewayError::Transport(e));
            }
        };
        Ok(ForwardOutcome::Delivered {
            receipt,
            response: scrub_upstream_response(&raw, &self.known_secrets),
            stripped,
        })
    }
}
