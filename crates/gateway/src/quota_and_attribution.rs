use crate::account_vault::{AccountSlotView, AccountVendor};
use crate::official_quota::{pool_covers_model, PoolReading};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use studio_glacier::egress_client::sha256_hex;
use studio_seams::{FailureAttribution, LockedModelSelection};

pub const HEALTHY_QUOTA_TTL_MS: u64 = 180_000;
pub const FAILED_QUOTA_BACKOFF_MS: u64 = 600_000;
// RATIONALE: some vendors say "used up" without a reset time. That report cannot hold forever, so after this long one more message may ask the vendor again.
pub const USED_UP_RECHECK_MS: u64 = 600_000;

fn used_up_until(reset_epoch_ms: Option<u64>, observed_at_ms: u64) -> u64 {
    reset_epoch_ms.unwrap_or(observed_at_ms.saturating_add(USED_UP_RECHECK_MS))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuotaSignalSource {
    StreamPush,
    OfficialCliRefresh,
    LocalConservativeEstimate,
}

impl QuotaSignalSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::StreamPush => "stream_push",
            Self::OfficialCliRefresh => "official_cli_refresh",
            Self::LocalConservativeEstimate => "local_conservative_estimate",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "stream_push" => Some(Self::StreamPush),
            "official_cli_refresh" => Some(Self::OfficialCliRefresh),
            "local_conservative_estimate" => Some(Self::LocalConservativeEstimate),
            _ => None,
        }
    }

    pub fn is_authoritative(self) -> bool {
        !matches!(self, Self::LocalConservativeEstimate)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuotaSignal {
    pub account_slot: String,
    pub provider_identity_hash: String,
    pub remaining_percent: Option<u8>,
    pub reset_epoch_ms: Option<u64>,
    pub observed_at_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuotaPoolSignal {
    pub account_slot: String,
    pub vendor: String,
    pub pool_id: String,
    pub pool_label: String,
    pub source: QuotaSignalSource,
    pub before_identity_hash: String,
    pub after_identity_hash: String,
    pub remaining_percent: Option<u8>,
    pub reset_epoch_ms: Option<u64>,
    pub observed_at_ms: u64,
    pub estimated_tokens_used: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QuotaUpdateError {
    CrossAccountIdentityMismatch {
        slot: String,
        expected_hash: String,
        got_hash: String,
    },
    SandwichIdentityDrift {
        slot: String,
        before_hash: String,
        after_hash: String,
    },
    StaleTimestamp,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SlotAvailability {
    Healthy,
    StrictWaitExhausted,
    RefreshBackoff,
    Unobserved,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "decision", rename_all = "snake_case")]
pub enum SlotDispatchDecision {
    AllowDispatch,
    StrictWait {
        account_slot: String,
        reason: String,
        reset_epoch_ms: Option<u64>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "gate", rename_all = "snake_case")]
pub enum RefreshGateDecision {
    AcquireSingleFlight,
    CoalescedInFlight,
    WithinHealthyTtl { retry_after_ms: u64 },
    InFailureBackoff { retry_after_ms: u64 },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuotaPoolBucketView {
    pub pool_id: String,
    pub pool_label: String,
    pub remaining_percent: Option<u8>,
    pub reset_epoch_ms: Option<u64>,
    pub source: QuotaSignalSource,
    pub observed_at_ms: Option<u64>,
    pub estimated_tokens_used: u64,
    pub exhausted: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuotaAccountNode {
    pub slot_id: String,
    pub label: String,
    pub vendor: String,
    pub availability: SlotAvailability,
    pub identity_bound: bool,
    pub refresh_in_flight: bool,
    pub last_healthy_refresh_ms: Option<u64>,
    pub last_failed_refresh_ms: Option<u64>,
    pub last_refresh_error: Option<String>,
    pub pools: Vec<QuotaPoolBucketView>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuotaVendorGroup {
    pub vendor: String,
    pub display_name: String,
    pub accounts: Vec<QuotaAccountNode>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct OrdinaryChatUsageStats {
    pub total_turns: u64,
    pub total_input_tokens: u64,
    pub total_output_tokens: u64,
    pub total_units: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuotaHierarchySnapshot {
    pub schema_version: u32,
    pub sync_chat_blocking_ms: u64,
    pub healthy_ttl_ms: u64,
    pub failed_backoff_ms: u64,
    pub vendors: Vec<QuotaVendorGroup>,
    pub ordinary_chat_usage: OrdinaryChatUsageStats,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FailureAttributionDecision {
    pub attribution: FailureAttribution,
    pub disposition: RecoveryDisposition,
    pub consumes_handoff_budget: bool,
    pub escalated: bool,
    pub reason: String,
}

pub fn compute_stable_identity_fingerprint(
    vendor: &str,
    stable_subject: &str,
    profile_dir: &str,
) -> String {
    // Security invariant: never include rotating access_token/refresh_token in the account identity fingerprint.
    let canonical = format!(
        "studio-quota-id-v1:{}:{}:{}",
        vendor.trim().to_ascii_lowercase(),
        stable_subject.trim(),
        profile_dir.trim()
    );
    sha256_hex(canonical.as_bytes())
}

pub fn default_pools_for_vendor(vendor: &str) -> Vec<(&'static str, &'static str)> {
    match vendor.trim().to_ascii_lowercase().as_str() {
        "antigravity" | "antigravity_acp" | "agy" => vec![
            ("gemini_models", "Gemini Models"),
            ("claude_gpt", "Claude & GPT"),
        ],
        "codex" | "codex_app_server" => vec![
            ("window_5h", "5h Window"),
            ("window_weekly", "Weekly Window"),
        ],
        "claude" | "claude_stream_json" => vec![
            ("window_5h", "5h Window"),
            ("window_weekly", "Weekly Window"),
        ],
        "gemini" | "gemini_cli" => vec![("rate_limit", "Rate Limit Window")],
        _ => vec![("usage_tracker", "Usage Tracker")],
    }
}

fn vendor_display_name(vendor: &str) -> &'static str {
    match vendor.trim().to_ascii_lowercase().as_str() {
        "antigravity" | "antigravity_acp" | "agy" => "Antigravity",
        "codex" | "codex_app_server" => "Codex",
        "claude" | "claude_stream_json" => "Claude",
        "gemini" | "gemini_cli" => "Gemini",
        _ => "Custom API",
    }
}

pub fn classify_failure_error(err_text: &str) -> FailureAttribution {
    let lower = err_text.to_ascii_lowercase();
    if lower.contains("strict_wait")
        || lower.contains("quota_exhausted")
        || lower.contains("quota exhausted")
        || lower.contains("insufficient_quota")
    {
        return FailureAttribution::QuotaExhausted;
    }
    if lower.contains("network")
        || lower.contains("offline")
        || lower.contains("timeout")
        || lower.contains("timed out")
        || lower.contains("429")
        || lower.contains("rate_limit")
        || lower.contains("rate limit")
        || lower.contains("connection refused")
        || lower.contains("dns")
    {
        return FailureAttribution::NetworkOrRateLimit;
    }
    if lower.contains("cli_missing")
        || lower.contains("not_found")
        || lower.contains("enoent")
        || lower.contains("missing_dep")
        || lower.contains("missing dependency")
    {
        return FailureAttribution::MissingDependency;
    }
    if lower.contains("compile")
        || lower.contains("syntax")
        || lower.contains("parse_error")
        || lower.contains("typecheck")
    {
        return FailureAttribution::CompileOrSyntaxError;
    }
    if lower.contains("conflict") || lower.contains("merge") || lower.contains("dirty_worktree") {
        return FailureAttribution::WorkspaceConflict;
    }
    if lower.contains("clarify") || lower.contains("missing_requirement") {
        return FailureAttribution::MissingContextOrRequirement;
    }
    if lower.contains("repeated") {
        return FailureAttribution::RepeatedSameFailure;
    }
    FailureAttribution::ReasoningOrApproachError
}

#[derive(Debug, Default)]
pub struct AsyncQuotaRegistry {
    bound_identity: BTreeMap<String, String>,
    slot_vendors: BTreeMap<String, String>,
    snapshots: BTreeMap<String, QuotaSignal>,
    pools: BTreeMap<(String, String), QuotaPoolBucketView>,
    in_flight: BTreeSet<String>,
    last_healthy_refresh_ms: BTreeMap<String, u64>,
    last_failed_refresh_ms: BTreeMap<String, u64>,
    last_refresh_error: BTreeMap<String, String>,
    ordinary_chat_usage: OrdinaryChatUsageStats,
}

impl AsyncQuotaRegistry {
    pub fn bind_account_identity(
        &mut self,
        account_slot: impl Into<String>,
        provider_identity_hash: impl Into<String>,
    ) {
        self.bound_identity
            .insert(account_slot.into(), provider_identity_hash.into());
    }

    pub fn bind_account_identity_with_vendor(
        &mut self,
        account_slot: impl Into<String>,
        vendor: impl Into<String>,
        provider_identity_hash: impl Into<String>,
    ) {
        let slot = account_slot.into();
        self.slot_vendors.insert(slot.clone(), vendor.into());
        self.bound_identity
            .insert(slot, provider_identity_hash.into());
    }

    pub fn bound_identity_hash(&self, account_slot: &str) -> Option<&str> {
        self.bound_identity.get(account_slot).map(String::as_str)
    }

    pub fn ingest_async_signal(&mut self, signal: QuotaSignal) -> Result<(), QuotaUpdateError> {
        if let Some(expected_hash) = self.bound_identity.get(&signal.account_slot) {
            if expected_hash != &signal.provider_identity_hash {
                return Err(QuotaUpdateError::CrossAccountIdentityMismatch {
                    slot: signal.account_slot,
                    expected_hash: expected_hash.clone(),
                    got_hash: signal.provider_identity_hash,
                });
            }
        }
        if let Some(prev) = self.snapshots.get(&signal.account_slot) {
            if signal.observed_at_ms < prev.observed_at_ms {
                return Err(QuotaUpdateError::StaleTimestamp);
            }
        }
        self.snapshots.insert(signal.account_slot.clone(), signal);
        Ok(())
    }

    pub fn ingest_pool_signal(&mut self, signal: QuotaPoolSignal) -> Result<(), QuotaUpdateError> {
        if signal.before_identity_hash != signal.after_identity_hash {
            return Err(QuotaUpdateError::SandwichIdentityDrift {
                slot: signal.account_slot,
                before_hash: signal.before_identity_hash,
                after_hash: signal.after_identity_hash,
            });
        }
        if let Some(expected_hash) = self.bound_identity.get(&signal.account_slot) {
            if expected_hash != &signal.before_identity_hash {
                return Err(QuotaUpdateError::CrossAccountIdentityMismatch {
                    slot: signal.account_slot,
                    expected_hash: expected_hash.clone(),
                    got_hash: signal.before_identity_hash,
                });
            }
        }
        let key = (signal.account_slot.clone(), signal.pool_id.clone());
        if let Some(prev) = self.pools.get(&key) {
            if let Some(prev_ts) = prev.observed_at_ms {
                if signal.observed_at_ms < prev_ts {
                    return Err(QuotaUpdateError::StaleTimestamp);
                }
            }
        }

        let clamped_pct = signal.remaining_percent.map(|p| p.min(100));
        let next_bucket = if let Some(prev) = self.pools.get(&key) {
            if !signal.source.is_authoritative() && prev.source.is_authoritative() {
                // RATIONALE: local estimates never overwrite authoritative stream/CLI quota percentages.
                QuotaPoolBucketView {
                    pool_id: prev.pool_id.clone(),
                    pool_label: prev.pool_label.clone(),
                    remaining_percent: prev.remaining_percent,
                    reset_epoch_ms: prev.reset_epoch_ms,
                    source: prev.source,
                    observed_at_ms: prev.observed_at_ms,
                    estimated_tokens_used: prev
                        .estimated_tokens_used
                        .saturating_add(signal.estimated_tokens_used),
                    exhausted: prev.exhausted,
                }
            } else {
                // RATIONALE: some replies name the reset time only. The last percentage still holds inside the same window and says nothing about the next one.
                let same_window = prev
                    .reset_epoch_ms
                    .is_none_or(|r| r > signal.observed_at_ms)
                    && signal
                        .reset_epoch_ms
                        .is_none_or(|r| prev.reset_epoch_ms == Some(r));
                let effective_pct = clamped_pct.or(prev.remaining_percent.filter(|_| same_window));
                QuotaPoolBucketView {
                    pool_id: signal.pool_id.clone(),
                    pool_label: if signal.pool_label.trim().is_empty() {
                        prev.pool_label.clone()
                    } else {
                        signal.pool_label.clone()
                    },
                    remaining_percent: effective_pct,
                    reset_epoch_ms: signal
                        .reset_epoch_ms
                        .or(prev.reset_epoch_ms.filter(|_| same_window)),
                    source: signal.source,
                    observed_at_ms: Some(signal.observed_at_ms),
                    estimated_tokens_used: prev
                        .estimated_tokens_used
                        .saturating_add(signal.estimated_tokens_used),
                    exhausted: effective_pct == Some(0),
                }
            }
        } else {
            QuotaPoolBucketView {
                pool_id: signal.pool_id.clone(),
                pool_label: if signal.pool_label.trim().is_empty() {
                    signal.pool_id.clone()
                } else {
                    signal.pool_label.clone()
                },
                remaining_percent: clamped_pct,
                reset_epoch_ms: signal.reset_epoch_ms,
                source: signal.source,
                observed_at_ms: Some(signal.observed_at_ms),
                estimated_tokens_used: signal.estimated_tokens_used,
                exhausted: clamped_pct == Some(0),
            }
        };

        self.slot_vendors
            .insert(signal.account_slot.clone(), signal.vendor.clone());
        self.pools.insert(key, next_bucket);

        let mut min_pct: Option<u8> = None;
        let mut latest_reset: Option<u64> = None;
        for ((s, _), b) in &self.pools {
            if s == &signal.account_slot && b.source.is_authoritative() {
                if let Some(p) = b.remaining_percent {
                    min_pct = Some(min_pct.map_or(p, |cur| cur.min(p)));
                }
                if b.exhausted && b.reset_epoch_ms.is_some() {
                    latest_reset = b.reset_epoch_ms;
                }
            }
        }
        if signal.source.is_authoritative() {
            self.snapshots.insert(
                signal.account_slot.clone(),
                QuotaSignal {
                    account_slot: signal.account_slot,
                    provider_identity_hash: signal.before_identity_hash,
                    remaining_percent: min_pct.or(clamped_pct),
                    reset_epoch_ms: latest_reset.or(signal.reset_epoch_ms),
                    observed_at_ms: signal.observed_at_ms,
                },
            );
        }
        Ok(())
    }

    pub fn cached_snapshot(&self, account_slot: &str) -> Option<&QuotaSignal> {
        self.snapshots.get(account_slot)
    }

    pub fn try_begin_single_flight_refresh(
        &mut self,
        slot_id: &str,
        now_ms: u64,
        force: bool,
    ) -> RefreshGateDecision {
        if self.in_flight.contains(slot_id) {
            return RefreshGateDecision::CoalescedInFlight;
        }
        if !force {
            if let Some(&failed_at) = self.last_failed_refresh_ms.get(slot_id) {
                let elapsed = now_ms.saturating_sub(failed_at);
                if elapsed < FAILED_QUOTA_BACKOFF_MS {
                    return RefreshGateDecision::InFailureBackoff {
                        retry_after_ms: FAILED_QUOTA_BACKOFF_MS - elapsed,
                    };
                }
            }
            if let Some(&healthy_at) = self.last_healthy_refresh_ms.get(slot_id) {
                let elapsed = now_ms.saturating_sub(healthy_at);
                if elapsed < HEALTHY_QUOTA_TTL_MS {
                    return RefreshGateDecision::WithinHealthyTtl {
                        retry_after_ms: HEALTHY_QUOTA_TTL_MS - elapsed,
                    };
                }
            }
        }
        self.in_flight.insert(slot_id.to_string());
        RefreshGateDecision::AcquireSingleFlight
    }

    pub fn finish_single_flight_refresh(
        &mut self,
        slot_id: &str,
        outcome: Result<(), &str>,
        now_ms: u64,
    ) {
        self.in_flight.remove(slot_id);
        let slot = slot_id.to_string();
        match outcome {
            Ok(()) => {
                self.last_healthy_refresh_ms.insert(slot, now_ms);
                self.last_failed_refresh_ms.remove(slot_id);
                self.last_refresh_error.remove(slot_id);
            }
            Err(reason) => {
                self.last_failed_refresh_ms.insert(slot.clone(), now_ms);
                self.last_refresh_error.insert(slot, reason.to_string());
            }
        }
    }

    pub fn ingest_readings(
        &mut self,
        slot_id: &str,
        vendor: &str,
        source: QuotaSignalSource,
        readings: Vec<PoolReading>,
        now_ms: u64,
    ) -> usize {
        let identity = self
            .bound_identity_hash(slot_id)
            .map(str::to_string)
            .unwrap_or_else(|| compute_stable_identity_fingerprint(vendor, slot_id, slot_id));
        readings
            .into_iter()
            .filter(|r| r.remaining_percent.is_some() || r.reset_epoch_ms.is_some())
            .map(|reading| {
                self.ingest_pool_signal(QuotaPoolSignal {
                    account_slot: slot_id.to_string(),
                    vendor: vendor.to_string(),
                    pool_id: reading.pool_id,
                    pool_label: reading.pool_label,
                    source,
                    before_identity_hash: identity.clone(),
                    after_identity_hash: identity.clone(),
                    remaining_percent: reading.remaining_percent,
                    reset_epoch_ms: reading.reset_epoch_ms,
                    observed_at_ms: now_ms,
                    estimated_tokens_used: 0,
                })
            })
            .filter(Result::is_ok)
            .count()
    }

    pub fn forget_account(&mut self, slot_id: &str) {
        self.bound_identity.remove(slot_id);
        self.slot_vendors.remove(slot_id);
        self.snapshots.remove(slot_id);
        self.pools.retain(|(slot, _), _| slot != slot_id);
        self.in_flight.remove(slot_id);
        self.last_healthy_refresh_ms.remove(slot_id);
        self.last_failed_refresh_ms.remove(slot_id);
        self.last_refresh_error.remove(slot_id);
    }

    // RATIONALE: without a model the question is about the whole account, which is used up only when neither model family can still run.
    pub fn evaluate_slot_dispatch(
        &self,
        account_slot: &str,
        model_id: Option<&str>,
        now_ms: u64,
    ) -> SlotDispatchDecision {
        let used_up = |remaining: Option<u8>, reset: Option<u64>, observed_at_ms: u64| {
            remaining == Some(0) && used_up_until(reset, observed_at_ms) > now_ms
        };
        let wait = |reset_epoch_ms| SlotDispatchDecision::StrictWait {
            account_slot: account_slot.to_string(),
            reason: "quota_exhausted_strict_wait".to_string(),
            reset_epoch_ms,
        };
        let pools: Vec<&QuotaPoolBucketView> = self
            .pools
            .iter()
            .filter(|((slot, _), b)| slot == account_slot && b.source.is_authoritative())
            .map(|(_, bucket)| bucket)
            .collect();
        if pools.is_empty() {
            return match self.snapshots.get(account_slot) {
                Some(s) if used_up(s.remaining_percent, s.reset_epoch_ms, s.observed_at_ms) => {
                    wait(s.reset_epoch_ms)
                }
                _ => SlotDispatchDecision::AllowDispatch,
            };
        }
        let blocker = |model: &str| {
            pools.iter().find(|b| {
                used_up(
                    b.remaining_percent,
                    b.reset_epoch_ms,
                    b.observed_at_ms.unwrap_or(0),
                ) && pool_covers_model(&b.pool_id, model)
            })
        };
        let blocking = match model_id {
            Some(model) => blocker(model),
            None => blocker("gemini").filter(|_| blocker("claude").is_some()),
        };
        blocking.map_or(SlotDispatchDecision::AllowDispatch, |b| {
            wait(b.reset_epoch_ms)
        })
    }

    pub fn record_ordinary_chat_usage(&mut self, input_tokens: u64, output_tokens: u64) {
        self.ordinary_chat_usage.total_turns =
            self.ordinary_chat_usage.total_turns.saturating_add(1);
        self.ordinary_chat_usage.total_input_tokens = self
            .ordinary_chat_usage
            .total_input_tokens
            .saturating_add(input_tokens);
        self.ordinary_chat_usage.total_output_tokens = self
            .ordinary_chat_usage
            .total_output_tokens
            .saturating_add(output_tokens);
        let turn_units = input_tokens
            .saturating_add(output_tokens)
            .div_ceil(1000)
            .max(1);
        self.ordinary_chat_usage.total_units = self
            .ordinary_chat_usage
            .total_units
            .saturating_add(turn_units);
    }

    pub fn hydrate_ordinary_chat_usage(&mut self, stats: OrdinaryChatUsageStats) {
        self.ordinary_chat_usage = stats;
    }

    pub fn ordinary_chat_usage(&self) -> OrdinaryChatUsageStats {
        self.ordinary_chat_usage.clone()
    }

    pub fn build_hierarchy(
        &self,
        accounts: &[AccountSlotView],
        now_ms: u64,
    ) -> QuotaHierarchySnapshot {
        let mut by_vendor: BTreeMap<String, Vec<QuotaAccountNode>> = BTreeMap::new();
        let mut seen_slots = BTreeSet::new();

        for acct in accounts {
            seen_slots.insert(acct.slot_id.clone());
            let vendor_key = match acct.vendor {
                AccountVendor::Antigravity => "antigravity",
                AccountVendor::Codex => "codex",
                AccountVendor::Claude => "claude",
                AccountVendor::Gemini => "gemini",
                AccountVendor::CustomApi => "custom_api",
            }
            .to_string();
            let node = self.build_account_node(&acct.slot_id, &acct.label, &vendor_key, now_ms);
            by_vendor.entry(vendor_key).or_default().push(node);
        }

        let mut extra_slots = BTreeSet::new();
        for s in self.bound_identity.keys() {
            if !seen_slots.contains(s) {
                extra_slots.insert(s.clone());
            }
        }
        for s in self.snapshots.keys() {
            if !seen_slots.contains(s) {
                extra_slots.insert(s.clone());
            }
        }
        for (s, _) in self.pools.keys() {
            if !seen_slots.contains(s) {
                extra_slots.insert(s.clone());
            }
        }
        for slot_id in extra_slots {
            let vendor_key = self
                .slot_vendors
                .get(&slot_id)
                .cloned()
                .unwrap_or_else(|| "custom_api".to_string());
            let node = self.build_account_node(&slot_id, &slot_id, &vendor_key, now_ms);
            by_vendor.entry(vendor_key).or_default().push(node);
        }

        let vendors = by_vendor
            .into_iter()
            .map(|(vendor, accounts)| QuotaVendorGroup {
                display_name: vendor_display_name(&vendor).to_string(),
                vendor,
                accounts,
            })
            .collect();

        QuotaHierarchySnapshot {
            schema_version: 1,
            sync_chat_blocking_ms: 0,
            healthy_ttl_ms: HEALTHY_QUOTA_TTL_MS,
            failed_backoff_ms: FAILED_QUOTA_BACKOFF_MS,
            vendors,
            ordinary_chat_usage: self.ordinary_chat_usage.clone(),
        }
    }

    fn build_account_node(
        &self,
        slot_id: &str,
        label: &str,
        vendor: &str,
        now_ms: u64,
    ) -> QuotaAccountNode {
        let mut pool_map: BTreeMap<String, QuotaPoolBucketView> = BTreeMap::new();
        for (pid, plabel) in default_pools_for_vendor(vendor) {
            pool_map.insert(
                pid.to_string(),
                QuotaPoolBucketView {
                    pool_id: pid.to_string(),
                    pool_label: plabel.to_string(),
                    remaining_percent: None,
                    reset_epoch_ms: None,
                    source: QuotaSignalSource::LocalConservativeEstimate,
                    observed_at_ms: None,
                    estimated_tokens_used: 0,
                    exhausted: false,
                },
            );
        }
        for ((s, pid), b) in &self.pools {
            if s == slot_id {
                let mut shown = b.clone();
                // RATIONALE: once the window has reset, or a "used up" report without a reset time is too old, its last percentage no longer describes anything.
                let ended = match shown.reset_epoch_ms {
                    Some(reset) => reset <= now_ms,
                    None => {
                        shown.exhausted
                            && used_up_until(None, shown.observed_at_ms.unwrap_or(0)) <= now_ms
                    }
                };
                if ended {
                    shown.remaining_percent = None;
                    shown.reset_epoch_ms = None;
                    shown.exhausted = false;
                }
                pool_map.insert(pid.clone(), shown);
            }
        }
        let availability = match self.evaluate_slot_dispatch(slot_id, None, now_ms) {
            SlotDispatchDecision::StrictWait { .. } => SlotAvailability::StrictWaitExhausted,
            SlotDispatchDecision::AllowDispatch => {
                if let Some(&failed_at) = self.last_failed_refresh_ms.get(slot_id) {
                    if now_ms.saturating_sub(failed_at) < FAILED_QUOTA_BACKOFF_MS {
                        SlotAvailability::RefreshBackoff
                    } else if self.snapshots.contains_key(slot_id)
                        || self.last_healthy_refresh_ms.contains_key(slot_id)
                    {
                        SlotAvailability::Healthy
                    } else {
                        SlotAvailability::Unobserved
                    }
                } else if self.snapshots.contains_key(slot_id)
                    || self.last_healthy_refresh_ms.contains_key(slot_id)
                {
                    SlotAvailability::Healthy
                } else {
                    SlotAvailability::Unobserved
                }
            }
        };
        QuotaAccountNode {
            slot_id: slot_id.to_string(),
            label: label.to_string(),
            vendor: vendor.to_string(),
            availability,
            identity_bound: self.bound_identity.contains_key(slot_id),
            refresh_in_flight: self.in_flight.contains(slot_id),
            last_healthy_refresh_ms: self.last_healthy_refresh_ms.get(slot_id).copied(),
            last_failed_refresh_ms: self.last_failed_refresh_ms.get(slot_id).copied(),
            last_refresh_error: self.last_refresh_error.get(slot_id).cloned(),
            pools: pool_map.into_values().collect(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecoveryDisposition {
    RetrySameSlotWithBackoff,
    PromptUserForQuotaOrAlternatePool,
    SurfaceEnvironmentFixWithoutEscalation,
    TargetedRepairInSameSession,
    ClarifyMissingRequirement,
    IsolateWorkspaceAndRetry,
    EscalateEffortOrModelWithFreshSession,
    HoldLockedSelectionAndNotifyUser,
}

pub fn decide_failure_recovery(
    attribution: FailureAttribution,
    selection: &LockedModelSelection,
    remaining_budget_units: u64,
    avoid_vendor_hard_filter: Option<&str>,
    candidate_vendor: &str,
) -> RecoveryDisposition {
    match attribution {
        FailureAttribution::NetworkOrRateLimit => RecoveryDisposition::RetrySameSlotWithBackoff,
        FailureAttribution::QuotaExhausted => {
            RecoveryDisposition::PromptUserForQuotaOrAlternatePool
        }
        FailureAttribution::MissingDependency => {
            RecoveryDisposition::SurfaceEnvironmentFixWithoutEscalation
        }
        FailureAttribution::CompileOrSyntaxError => {
            RecoveryDisposition::TargetedRepairInSameSession
        }
        FailureAttribution::MissingContextOrRequirement => {
            RecoveryDisposition::ClarifyMissingRequirement
        }
        FailureAttribution::WorkspaceConflict => RecoveryDisposition::IsolateWorkspaceAndRetry,
        FailureAttribution::ReasoningOrApproachError | FailureAttribution::RepeatedSameFailure => {
            let vendor_blocked = avoid_vendor_hard_filter.is_some_and(|v| v == candidate_vendor);
            if selection.allow_elastic_escalation && remaining_budget_units > 0 && !vendor_blocked {
                RecoveryDisposition::EscalateEffortOrModelWithFreshSession
            } else {
                RecoveryDisposition::HoldLockedSelectionAndNotifyUser
            }
        }
    }
}

pub fn evaluate_failure_attribution(
    attribution: FailureAttribution,
    selection: &LockedModelSelection,
    remaining_budget_units: u64,
    avoid_vendor_hard_filter: Option<&str>,
    candidate_vendor: &str,
) -> FailureAttributionDecision {
    let disposition = decide_failure_recovery(
        attribution,
        selection,
        remaining_budget_units,
        avoid_vendor_hard_filter,
        candidate_vendor,
    );
    let consumes_handoff_budget = matches!(
        attribution,
        FailureAttribution::ReasoningOrApproachError
            | FailureAttribution::RepeatedSameFailure
            | FailureAttribution::CompileOrSyntaxError
    );
    let escalated = disposition == RecoveryDisposition::EscalateEffortOrModelWithFreshSession;
    let reason = match disposition {
        RecoveryDisposition::RetrySameSlotWithBackoff => {
            "network_or_rate_limit_no_downgrade_no_handoff_cost"
        }
        RecoveryDisposition::PromptUserForQuotaOrAlternatePool => {
            "quota_exhausted_strict_wait_no_silent_switch"
        }
        RecoveryDisposition::SurfaceEnvironmentFixWithoutEscalation => {
            "missing_dependency_no_escalation_no_handoff_cost"
        }
        RecoveryDisposition::TargetedRepairInSameSession => "targeted_repair_in_same_session",
        RecoveryDisposition::ClarifyMissingRequirement => "clarify_missing_requirement",
        RecoveryDisposition::IsolateWorkspaceAndRetry => "isolate_workspace_and_retry",
        RecoveryDisposition::EscalateEffortOrModelWithFreshSession => {
            "elastic_escalation_explicitly_enabled"
        }
        RecoveryDisposition::HoldLockedSelectionAndNotifyUser => {
            "locked_selection_held_auto_escalation_disabled"
        }
    }
    .to_string();
    FailureAttributionDecision {
        attribution,
        disposition,
        consumes_handoff_budget,
        escalated,
        reason,
    }
}
