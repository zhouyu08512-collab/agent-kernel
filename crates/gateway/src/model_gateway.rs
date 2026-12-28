use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use studio_glacier::egress_client::EgressReceiptLedger;
use studio_seams::{
    BillingPolicy, LockedModelSelection, ModelCapabilities, ProviderProtocol, ReasoningEffort,
    ReceiptConfirmation, TurnReceipt, TurnTerminalEvent, UsageTotals,
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelOverlay {
    pub model_version_pin: String,
    pub body: String,
    pub ab_tested: bool,
}

impl ModelOverlay {
    pub fn validate(&self) -> Result<(), &'static str> {
        if self.model_version_pin.trim().is_empty() {
            return Err("overlay_missing_version_pin");
        }
        if !self.ab_tested {
            return Err("overlay_requires_ab_validation");
        }
        if self.body.lines().count() > 30 {
            return Err("overlay_exceeds_30_lines");
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnRequest {
    pub turn_id: String,
    pub session_id: String,
    pub prompt: String,
    pub selection: LockedModelSelection,
    pub overlay: Option<ModelOverlay>,
    pub target_host: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RawAdapterTurnOutput {
    pub text_chunks: Vec<String>,
    pub reported_slot: Option<String>,
    #[serde(default)]
    pub reported_init_model: Option<String>,
    pub reported_model: Option<String>,
    pub reported_effort: Option<ReasoningEffort>,
    pub upstream_session_id: String,
    #[serde(default)]
    pub terminal_events: Vec<TurnTerminalEvent>,
    #[serde(default)]
    pub streamed_usage: Option<UsageTotals>,
    #[serde(default)]
    pub terminal_usage: Option<UsageTotals>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedTurnOutput {
    pub text_chunks: Vec<String>,
    pub receipt: TurnReceipt,
    pub upstream_session_id: String,
    pub egress_seq: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GatewayError {
    AccountPoolNotRegistered(String),
    ProtocolMismatch,
    BillingPolicyViolation,
    OverlayInvalid(&'static str),
    EgressDenied(String),
    EmptyReportedModel,
    ConflictingFrameModels {
        init_model: String,
        answer_model: String,
    },
    SilentDowngradeDetected {
        expected: String,
        actual: String,
    },
    TerminalPollutionRejected {
        reason: String,
        known_usage: Option<UsageTotals>,
    },
    UsageConservationViolation {
        reason: String,
        known_usage: Option<UsageTotals>,
    },
    AdapterError(String),
}

pub trait ModelRuntimeAdapter: Send + Sync {
    fn capabilities(&self) -> ModelCapabilities;
    fn start_turn(&self, req: &TurnRequest) -> Result<RawAdapterTurnOutput, String>;
    fn start_turn_streaming(
        &self,
        req: &TurnRequest,
        on_delta: &mut dyn FnMut(&str),
    ) -> Result<RawAdapterTurnOutput, String> {
        let out = self.start_turn(req)?;
        for chunk in &out.text_chunks {
            if !chunk.is_empty() {
                on_delta(chunk);
            }
        }
        Ok(out)
    }
    fn interrupt(&self, turn_id: &str) -> Result<(), String>;
    fn resume_session(&self, upstream_session_id: &str) -> Result<(), String>;
}

pub fn official_allowlisted_hosts() -> Vec<String> {
    vec![
        "api.openai.com".to_string(),
        "chatgpt.com".to_string(),
        "api.anthropic.com".to_string(),
        "generativelanguage.googleapis.com".to_string(),
        "antigravity.google".to_string(),
        // RATIONALE: model leaderboard for schedule presets; only contacted after the user saves their own key.
        "artificialanalysis.ai".to_string(),
        // RATIONALE: local loopback endpoints (Ollama, LM Studio, llama.cpp) never leave this machine and carry zero remote API cost.
        "127.0.0.1".to_string(),
        "localhost".to_string(),
        "::1".to_string(),
    ]
}

#[derive(Debug)]
struct AccountPoolEntry<A: ModelRuntimeAdapter> {
    protocol: ProviderProtocol,
    supports_paid_api: bool,
    adapter: A,
    active_sessions: Vec<String>,
}

#[derive(Debug)]
pub struct ModelGateway<A: ModelRuntimeAdapter> {
    pools: BTreeMap<String, AccountPoolEntry<A>>,
    egress: EgressReceiptLedger,
}

impl<A: ModelRuntimeAdapter> ModelGateway<A> {
    pub fn new(allowlisted_hosts: Vec<String>) -> Self {
        Self {
            pools: BTreeMap::new(),
            egress: EgressReceiptLedger::with_allowlist(allowlisted_hosts),
        }
    }

    pub fn register_account_pool(
        &mut self,
        account_slot: impl Into<String>,
        protocol: ProviderProtocol,
        supports_paid_api: bool,
        adapter: A,
    ) {
        self.pools.insert(
            account_slot.into(),
            AccountPoolEntry {
                protocol,
                supports_paid_api,
                adapter,
                active_sessions: Vec::new(),
            },
        );
    }

    pub fn remove_account_pool(&mut self, account_slot: &str) {
        self.pools.remove(account_slot);
    }

    pub fn pool_count(&self) -> usize {
        self.pools.len()
    }

    pub fn has_pool(&self, account_slot: &str) -> bool {
        self.pools.contains_key(account_slot)
    }

    pub fn egress_ledger(&self) -> &EgressReceiptLedger {
        &self.egress
    }

    fn validate_and_build_dispatched_req(
        &mut self,
        req: &TurnRequest,
        env_vars: &BTreeMap<String, String>,
    ) -> Result<(u64, TurnRequest), GatewayError> {
        let mut dispatched = req.clone();
        if let Some(overlay) = &req.overlay {
            overlay.validate().map_err(GatewayError::OverlayInvalid)?;
            if overlay.model_version_pin != req.selection.model_id {
                return Err(GatewayError::OverlayInvalid("overlay_model_pin_mismatch"));
            }
            dispatched.prompt = format!("{}\n\n{}", overlay.body.trim(), req.prompt);
        }

        let entry = self.pools.get(&req.selection.account_slot).ok_or_else(|| {
            GatewayError::AccountPoolNotRegistered(req.selection.account_slot.clone())
        })?;

        if entry.protocol != req.selection.provider {
            return Err(GatewayError::ProtocolMismatch);
        }
        enforce_billing_policy(
            req.selection.billing_policy,
            req.selection.provider,
            entry.supports_paid_api,
        )?;

        let egress_rcpt = self
            .egress
            .record_before_send(
                "model_gateway",
                &req.target_host,
                &dispatched.prompt,
                env_vars,
            )
            .map_err(|e| GatewayError::EgressDenied(format!("{e:?}")))?;
        Ok((egress_rcpt.seq, dispatched))
    }

    pub fn prepare_dispatch(
        &mut self,
        req: &TurnRequest,
        env_vars: &BTreeMap<String, String>,
    ) -> Result<(A, u64, TurnRequest), GatewayError>
    where
        A: Clone,
    {
        let (egress_seq, dispatched) = self.validate_and_build_dispatched_req(req, env_vars)?;
        let adapter = self
            .pools
            .get(&req.selection.account_slot)
            .ok_or_else(|| {
                GatewayError::AccountPoolNotRegistered(req.selection.account_slot.clone())
            })?
            .adapter
            .clone();
        Ok((adapter, egress_seq, dispatched))
    }

    pub fn finalize_verified_turn(
        &mut self,
        req: &TurnRequest,
        raw: RawAdapterTurnOutput,
        egress_seq: u64,
    ) -> Result<VerifiedTurnOutput, GatewayError> {
        if let Some(entry) = self.pools.get_mut(&req.selection.account_slot) {
            if !entry.active_sessions.contains(&req.session_id) {
                entry.active_sessions.push(req.session_id.clone());
            }
        }
        let receipt = verify_turn_receipt(&req.turn_id, &req.selection, &raw)?;
        Ok(VerifiedTurnOutput {
            text_chunks: raw.text_chunks,
            receipt,
            upstream_session_id: raw.upstream_session_id,
            egress_seq,
        })
    }

    pub fn execute_streaming_turn(
        &mut self,
        req: &TurnRequest,
        env_vars: &BTreeMap<String, String>,
        on_delta: &mut dyn FnMut(&str),
    ) -> Result<VerifiedTurnOutput, GatewayError>
    where
        A: Clone,
    {
        let (adapter, egress_seq, dispatched) = self.prepare_dispatch(req, env_vars)?;
        let raw = adapter
            .start_turn_streaming(&dispatched, on_delta)
            .map_err(GatewayError::AdapterError)?;
        self.finalize_verified_turn(req, raw, egress_seq)
    }

    pub fn execute_readonly_turn(
        &mut self,
        req: &TurnRequest,
        env_vars: &BTreeMap<String, String>,
    ) -> Result<VerifiedTurnOutput, GatewayError> {
        let (egress_seq, dispatched) = self.validate_and_build_dispatched_req(req, env_vars)?;
        let raw = {
            let entry = self
                .pools
                .get_mut(&req.selection.account_slot)
                .ok_or_else(|| {
                    GatewayError::AccountPoolNotRegistered(req.selection.account_slot.clone())
                })?;
            entry
                .adapter
                .start_turn(&dispatched)
                .map_err(GatewayError::AdapterError)?
        };
        self.finalize_verified_turn(req, raw, egress_seq)
    }

    pub fn interrupt_turn(&self, account_slot: &str, turn_id: &str) -> Result<(), GatewayError> {
        let entry = self
            .pools
            .get(account_slot)
            .ok_or_else(|| GatewayError::AccountPoolNotRegistered(account_slot.to_string()))?;
        entry
            .adapter
            .interrupt(turn_id)
            .map_err(GatewayError::AdapterError)
    }

    pub fn resume_session(
        &self,
        account_slot: &str,
        upstream_session_id: &str,
    ) -> Result<(), GatewayError> {
        let entry = self
            .pools
            .get(account_slot)
            .ok_or_else(|| GatewayError::AccountPoolNotRegistered(account_slot.to_string()))?;
        entry
            .adapter
            .resume_session(upstream_session_id)
            .map_err(GatewayError::AdapterError)
    }
}

pub fn enforce_billing_policy(
    policy: BillingPolicy,
    provider: ProviderProtocol,
    supports_paid_api: bool,
) -> Result<(), GatewayError> {
    match policy {
        BillingPolicy::SubscriptionOnly => {
            if supports_paid_api || provider == ProviderProtocol::OfficialRestApi {
                return Err(GatewayError::BillingPolicyViolation);
            }
        }
        BillingPolicy::AllowFreeGrant => {
            if supports_paid_api {
                return Err(GatewayError::BillingPolicyViolation);
            }
        }
        BillingPolicy::AllowPaidApiOptIn => {}
    }
    Ok(())
}

pub fn verify_usage_conservation(
    streamed: Option<&UsageTotals>,
    terminal: Option<&UsageTotals>,
) -> Result<Option<UsageTotals>, GatewayError> {
    let check_internal = |u: &UsageTotals, label: &str| -> Result<(), GatewayError> {
        if u.cache_read_tokens > u.input_tokens {
            return Err(GatewayError::UsageConservationViolation {
                reason: format!(
                    "{label}_cache_exceeds_input:{}>{}",
                    u.cache_read_tokens, u.input_tokens
                ),
                known_usage: Some(*u),
            });
        }
        if u.reasoning_tokens > u.output_tokens {
            return Err(GatewayError::UsageConservationViolation {
                reason: format!(
                    "{label}_reasoning_exceeds_output:{}>{}",
                    u.reasoning_tokens, u.output_tokens
                ),
                known_usage: Some(*u),
            });
        }
        Ok(())
    };
    if let Some(s) = streamed {
        check_internal(s, "streamed")?;
    }
    if let Some(t) = terminal {
        check_internal(t, "terminal")?;
    }
    if let (Some(s), Some(t)) = (streamed, terminal) {
        if t.input_tokens < s.input_tokens
            || t.output_tokens < s.output_tokens
            || t.cache_read_tokens < s.cache_read_tokens
            || t.reasoning_tokens < s.reasoning_tokens
        {
            return Err(GatewayError::UsageConservationViolation {
                reason: format!(
                    "terminal_below_streamed:({}+{})<({}+{})",
                    t.input_tokens, t.output_tokens, s.input_tokens, s.output_tokens
                ),
                known_usage: Some(*s),
            });
        }
    }
    Ok(terminal.copied().or_else(|| streamed.copied()))
}

fn is_valid_yyyymmdd(s: &str) -> bool {
    if s.len() != 8 || !s.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    let year: u32 = s[0..4].parse().unwrap_or(0);
    let month: u32 = s[4..6].parse().unwrap_or(0);
    let day: u32 = s[6..8].parse().unwrap_or(0);
    (2020..=2099).contains(&year) && (1..=12).contains(&month) && (1..=31).contains(&day)
}

fn strip_dated_snapshot(s: &str) -> &str {
    // Format: `<base>-YYYY-MM-DD` (e.g. `gpt-4o-2024-08-06`).
    if s.len() > 11 {
        let split = s.len() - 11;
        let tail = &s[split..];
        if tail.as_bytes()[0] == b'-' && tail.as_bytes()[5] == b'-' && tail.as_bytes()[8] == b'-' {
            let compact = format!("{}{}{}", &tail[1..5], &tail[6..8], &tail[9..11]);
            if is_valid_yyyymmdd(&compact) {
                return &s[..split];
            }
        }
    }
    // Format: `<base>-YYYYMMDD` or `<base>@YYYYMMDD` (e.g. `claude-sonnet-4-5-20250929`).
    if s.len() > 9 {
        let split = s.len() - 9;
        let sep = s.as_bytes()[split];
        if (sep == b'-' || sep == b'@') && is_valid_yyyymmdd(&s[split + 1..]) {
            return &s[..split];
        }
    }
    s
}

fn canonicalize_model_alias(raw: &str) -> String {
    let mut s = raw.trim().to_ascii_lowercase();
    if let Some(rest) = s.strip_prefix("models/") {
        s = rest.to_string();
    }
    if let Some(rest) = s.strip_suffix(":latest") {
        s = rest.to_string();
    }
    if let Some(rest) = s.strip_suffix("-customtools") {
        s = rest.to_string();
    }
    if let Some(rest) = s.strip_suffix("-latest") {
        s = rest.to_string();
    }
    strip_dated_snapshot(&s).to_string()
}

/// Returns `true` when `actual` is the same model family/snapshot/tag alias as `expected`
/// (e.g. `gpt-4o` <-> `gpt-4o-2024-08-06`, `claude-sonnet-4-5` <-> `claude-sonnet-4-5-20250929`,
/// `llama3` <-> `llama3:latest`), while strictly rejecting cross-family or cross-tier downgrades.
pub fn models_equivalent(expected: &str, actual: &str) -> bool {
    let exp_trim = expected.trim();
    let act_trim = actual.trim();
    if exp_trim.is_empty() || act_trim.is_empty() {
        return false;
    }
    if exp_trim.eq_ignore_ascii_case(act_trim) {
        return true;
    }
    let exp_canon = canonicalize_model_alias(exp_trim);
    let act_canon = canonicalize_model_alias(act_trim);
    if exp_canon == act_canon {
        return true;
    }
    // Short Anthropic tier alias (e.g. `sonnet` -> `claude-sonnet-4-5-20250929`).
    if matches!(exp_canon.as_str(), "sonnet" | "opus" | "haiku")
        && act_canon.starts_with(&format!("claude-{exp_canon}-"))
    {
        return true;
    }
    false
}

pub fn verify_turn_receipt(
    turn_id: &str,
    selection: &LockedModelSelection,
    raw: &RawAdapterTurnOutput,
) -> Result<TurnReceipt, GatewayError> {
    let known_usage = raw.streamed_usage.or(raw.terminal_usage);
    // RATIONALE: C01 terminal pollution iron law permanently rejects a turn if any reject/abort/error frame occurred.
    for ev in &raw.terminal_events {
        match ev {
            TurnTerminalEvent::TurnRejected(r)
            | TurnTerminalEvent::TurnAborted(r)
            | TurnTerminalEvent::ProtocolError(r) => {
                return Err(GatewayError::TerminalPollutionRejected {
                    reason: r.clone(),
                    known_usage,
                });
            }
            TurnTerminalEvent::TurnCompleted => {}
        }
    }

    if let Some(init_m) = &raw.reported_init_model {
        if init_m.trim().is_empty() {
            return Err(GatewayError::EmptyReportedModel);
        }
    }
    if let Some(ans_m) = &raw.reported_model {
        if ans_m.trim().is_empty() {
            return Err(GatewayError::EmptyReportedModel);
        }
    }
    if let (Some(init_m), Some(ans_m)) = (&raw.reported_init_model, &raw.reported_model) {
        if !models_equivalent(init_m, ans_m) {
            return Err(GatewayError::ConflictingFrameModels {
                init_model: init_m.clone(),
                answer_model: ans_m.clone(),
            });
        }
    }

    if let Some(actual_slot) = &raw.reported_slot {
        if actual_slot != &selection.account_slot {
            return Err(GatewayError::SilentDowngradeDetected {
                expected: selection.account_slot.clone(),
                actual: actual_slot.clone(),
            });
        }
    }
    if let Some(init_m) = &raw.reported_init_model {
        if !models_equivalent(&selection.model_id, init_m) {
            return Err(GatewayError::SilentDowngradeDetected {
                expected: selection.model_id.clone(),
                actual: init_m.clone(),
            });
        }
    }
    if let Some(actual_model) = &raw.reported_model {
        if !models_equivalent(&selection.model_id, actual_model) {
            return Err(GatewayError::SilentDowngradeDetected {
                expected: selection.model_id.clone(),
                actual: actual_model.clone(),
            });
        }
    }
    if let Some(actual_effort) = raw.reported_effort {
        if actual_effort != selection.effort {
            return Err(GatewayError::SilentDowngradeDetected {
                expected: format!("{:?}", selection.effort),
                actual: format!("{actual_effort:?}"),
            });
        }
    }

    let verified_usage =
        verify_usage_conservation(raw.streamed_usage.as_ref(), raw.terminal_usage.as_ref())?;

    let (confirmed, mismatch_reason) = match selection.provider {
        ProviderProtocol::OfficialRestApi => {
            if raw.reported_model.is_some() {
                (ReceiptConfirmation::Confirmed, None)
            } else {
                (
                    ReceiptConfirmation::Unconfirmed,
                    Some("api_missing_model_receipt".to_string()),
                )
            }
        }
        ProviderProtocol::ClaudeBidirectionalStream | ProviderProtocol::AcpOfficial => {
            // RATIONALE: Claude stream-json and ACP CLIs omit `reported_effort` in response frames;
            // confirming once both `reported_slot` and `reported_model` match avoids permanent false
            // Unconfirmed stamps while still rejecting any mismatching effort if upstream reports one.
            if raw.reported_slot.is_some() && raw.reported_model.is_some() {
                (ReceiptConfirmation::Confirmed, None)
            } else {
                (
                    ReceiptConfirmation::Unconfirmed,
                    Some("incomplete_upstream_receipt_fields".to_string()),
                )
            }
        }
        ProviderProtocol::CodexAppServer => {
            let fully_reported = raw.reported_slot.is_some()
                && raw.reported_model.is_some()
                && raw.reported_effort.is_some();
            if fully_reported {
                (ReceiptConfirmation::Confirmed, None)
            } else {
                (
                    ReceiptConfirmation::Unconfirmed,
                    Some("incomplete_upstream_receipt_fields".to_string()),
                )
            }
        }
    };

    Ok(TurnReceipt {
        turn_id: turn_id.to_string(),
        locked_model: selection.model_id.clone(),
        locked_effort: selection.effort,
        requested_slot: selection.account_slot.clone(),
        requested_model: selection.model_id.clone(),
        requested_effort: selection.effort,
        actual_slot: raw.reported_slot.clone(),
        actual_model: raw.reported_model.clone(),
        actual_effort: raw.reported_effort,
        confirmation: confirmed,
        mismatch_reason,
        usage: verified_usage,
        terminal_polluted: false,
        known_cost_retained: verified_usage.is_some(),
    })
}
