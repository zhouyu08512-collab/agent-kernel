use std::path::{Path, PathBuf};
use std::time::Duration;

use chrono::{DateTime, Local, NaiveDateTime, TimeZone, Utc};
use serde::{Deserialize, Serialize};
use tokio::process::Command;

use crate::quota::{ProviderSlot, QuotaLedger};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct LiveQuotaTruth {
    pub slot_id: String,
    pub source: String,
    pub primary_remaining_pct: Option<u8>,
    pub primary_resets_at: Option<DateTime<Utc>>,
    pub secondary_remaining_pct: Option<u8>,
    pub secondary_resets_at: Option<DateTime<Utc>>,
    pub credits_balance: Option<String>,
    pub credits_unlimited: bool,
    pub synced_at: DateTime<Utc>,
    pub raw_note: Option<String>,
}

/// Computes effective remaining quota percentage considering both primary (5h) and
/// secondary (weekly) windows, automatically returning 100% for any window whose
/// `resets_at` timestamp has passed.
pub fn effective_remaining_pct(truth: &LiveQuotaTruth, now: DateTime<Utc>) -> Option<u8> {
    if truth.credits_unlimited {
        return Some(100);
    }
    let primary = match truth.primary_resets_at {
        Some(ts) if ts <= now => Some(100),
        _ => truth.primary_remaining_pct,
    };
    let secondary = match truth.secondary_resets_at {
        Some(ts) if ts <= now => Some(100),
        _ => truth.secondary_remaining_pct,
    };
    match (primary, secondary) {
        (Some(p), Some(s)) => Some(p.min(s)),
        (Some(p), None) => Some(p),
        (None, Some(s)) => Some(s),
        (None, None) => None,
    }
}

fn parse_pct_from_used(val: &serde_json::Value) -> Option<u8> {
    let used = val.as_f64()?;
    Some((100.0 - used).round().clamp(0.0, 100.0) as u8)
}

/// Parses Codex session rollout JSONL lines looking for the newest `token_count.rate_limits`.
pub fn parse_codex_rollout_rate_limits(
    jsonl_content: &str,
    slot_id: &str,
    now: DateTime<Utc>,
) -> Option<LiveQuotaTruth> {
    for line in jsonl_content.lines().rev() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(ev) = serde_json::from_str::<serde_json::Value>(trimmed) else {
            continue;
        };
        let payload = ev.get("payload").unwrap_or(&ev);
        if payload.get("type").and_then(|v| v.as_str()) != Some("token_count") {
            continue;
        }
        let Some(rl) = payload.get("rate_limits").filter(|v| v.is_object()) else {
            continue;
        };

        let primary = rl.get("primary").filter(|v| v.is_object());
        let secondary = rl.get("secondary").filter(|v| v.is_object());
        let credits = rl.get("credits").filter(|v| v.is_object());

        let primary_remaining_pct = primary
            .and_then(|p| p.get("used_percent"))
            .and_then(parse_pct_from_used);
        let primary_resets_at = primary
            .and_then(|p| p.get("resets_at"))
            .and_then(|v| v.as_i64())
            .and_then(|ts| DateTime::from_timestamp(ts, 0));

        let secondary_remaining_pct = secondary
            .and_then(|s| s.get("used_percent"))
            .and_then(parse_pct_from_used);
        let secondary_resets_at = secondary
            .and_then(|s| s.get("resets_at"))
            .and_then(|v| v.as_i64())
            .and_then(|ts| DateTime::from_timestamp(ts, 0));

        let credits_unlimited = credits
            .and_then(|c| c.get("unlimited"))
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let credits_balance = credits.and_then(|c| {
            c.get("balance").map(|v| {
                v.as_str()
                    .map(str::to_string)
                    .unwrap_or_else(|| v.to_string())
            })
        });

        let limit_id = rl
            .get("limit_id")
            .and_then(|v| v.as_str())
            .unwrap_or("codex");
        let plan_type = rl
            .get("plan_type")
            .and_then(|v| v.as_str())
            .unwrap_or("unknown");

        return Some(LiveQuotaTruth {
            slot_id: slot_id.to_string(),
            source: "codex_rollout_rate_limits".to_string(),
            primary_remaining_pct,
            primary_resets_at,
            secondary_remaining_pct,
            secondary_resets_at,
            credits_balance,
            credits_unlimited,
            synced_at: now,
            raw_note: Some(format!("limit_id={limit_id}, plan={plan_type}")),
        });
    }
    None
}

fn expand_home_dir(raw: &str) -> PathBuf {
    if let Some(rest) = raw.strip_prefix("~/") {
        if let Ok(home) = std::env::var("HOME") {
            return PathBuf::from(home).join(rest);
        }
    } else if raw == "~" {
        if let Ok(home) = std::env::var("HOME") {
            return PathBuf::from(home);
        }
    }
    PathBuf::from(raw)
}

fn collect_recent_jsonl_files(
    dir: &Path,
    depth: usize,
    out: &mut Vec<(std::time::SystemTime, PathBuf)>,
) {
    if depth == 0 || !dir.is_dir() {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_recent_jsonl_files(&path, depth - 1, out);
        } else if path.extension().and_then(|s| s.to_str()) == Some("jsonl") {
            if let Ok(meta) = entry.metadata() {
                if let Ok(mtime) = meta.modified() {
                    out.push((mtime, path));
                }
            }
        }
    }
}

pub fn probe_codex_rollout_quota(
    slot_id: &str,
    profile_dir: Option<&str>,
) -> Option<LiveQuotaTruth> {
    let base = profile_dir.map(expand_home_dir).or_else(|| {
        std::env::var("HOME")
            .ok()
            .map(|h| PathBuf::from(h).join(".codex"))
    })?;
    let sessions_dir = base.join("sessions");
    let mut files = Vec::new();
    collect_recent_jsonl_files(&sessions_dir, 4, &mut files);
    files.sort_by_key(|a| std::cmp::Reverse(a.0));

    let now = Utc::now();
    for (_, path) in files.into_iter().take(8) {
        if let Ok(content) = std::fs::read_to_string(&path) {
            if let Some(truth) = parse_codex_rollout_rate_limits(&content, slot_id, now) {
                return Some(truth);
            }
        }
    }
    None
}

fn strip_ansi_and_spinners(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            if chars.peek() == Some(&'[') {
                let _ = chars.next();
                for nc in chars.by_ref() {
                    if nc.is_ascii_alphabetic() {
                        break;
                    }
                }
            }
            continue;
        }
        if matches!(c, '⠋' | '⠙' | '⠹' | '⠸' | '⠼' | '⠴' | '⠦' | '⠧' | '⠇' | '⠏')
        {
            continue;
        }
        out.push(if c == '\r' { '\n' } else { c });
    }
    out
}

fn extract_pct_token(tokens: &[&str]) -> Option<(u8, usize)> {
    for (idx, tok) in tokens.iter().enumerate() {
        if let Some(num_s) = tok.strip_suffix('%') {
            if let Ok(v) = num_s.trim().parse::<u8>() {
                return Some((v.min(100), idx));
            }
        }
    }
    None
}

fn parse_agy_reset_timestamp(after_pct: &[&str]) -> Option<DateTime<Utc>> {
    if after_pct.len() < 2 {
        return None;
    }
    let dt_str = format!("{} {}", after_pct[0], after_pct[1]);
    let naive = NaiveDateTime::parse_from_str(&dt_str, "%Y-%m-%d %H:%M").ok()?;
    Local
        .from_local_datetime(&naive)
        .single()
        .or_else(|| Local.from_local_datetime(&naive).earliest())
        .map(|dt| dt.with_timezone(&Utc))
}

/// Parses `agy usage` tabular output across model groups, prioritizing `Gemini Models`.
pub fn parse_agy_usage_output(
    stdout: &str,
    slot_id: &str,
    now: DateTime<Utc>,
) -> Option<LiveQuotaTruth> {
    let cleaned = strip_ansi_and_spinners(stdout);
    let mut gemini_5h: Option<(u8, Option<DateTime<Utc>>)> = None;
    let mut gemini_wk: Option<(u8, Option<DateTime<Utc>>)> = None;
    let mut fallback_5h: Option<(u8, Option<DateTime<Utc>>)> = None;
    let mut fallback_wk: Option<(u8, Option<DateTime<Utc>>)> = None;

    for raw_line in cleaned.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        let is_gemini = line.starts_with("Gemini Models");
        if let Some(idx) = line.find("Five Hour Limit Remaining") {
            let tail = &line[idx + "Five Hour Limit Remaining".len()..];
            let tokens: Vec<&str> = tail.split_whitespace().collect();
            if let Some((pct, pct_idx)) = extract_pct_token(&tokens) {
                let ts = parse_agy_reset_timestamp(&tokens[pct_idx + 1..]);
                if is_gemini {
                    gemini_5h = Some((pct, ts));
                } else if fallback_5h.is_none() {
                    fallback_5h = Some((pct, ts));
                }
            }
        } else if let Some(idx) = line.find("Weekly Limit Remaining") {
            let tail = &line[idx + "Weekly Limit Remaining".len()..];
            let tokens: Vec<&str> = tail.split_whitespace().collect();
            if let Some((pct, pct_idx)) = extract_pct_token(&tokens) {
                let ts = parse_agy_reset_timestamp(&tokens[pct_idx + 1..]);
                if is_gemini {
                    gemini_wk = Some((pct, ts));
                } else if fallback_wk.is_none() {
                    fallback_wk = Some((pct, ts));
                }
            }
        }
    }

    let chosen_5h = gemini_5h.or(fallback_5h);
    let chosen_wk = gemini_wk.or(fallback_wk);
    if chosen_5h.is_none() && chosen_wk.is_none() {
        return None;
    }

    Some(LiveQuotaTruth {
        slot_id: slot_id.to_string(),
        source: "agy_usage_cli".to_string(),
        primary_remaining_pct: chosen_5h.map(|v| v.0),
        primary_resets_at: chosen_5h.and_then(|v| v.1),
        secondary_remaining_pct: chosen_wk.map(|v| v.0),
        secondary_resets_at: chosen_wk.and_then(|v| v.1),
        credits_balance: None,
        credits_unlimited: false,
        synced_at: now,
        raw_note: Some(if gemini_5h.is_some() || gemini_wk.is_some() {
            "group=Gemini Models".to_string()
        } else {
            "group=fallback".to_string()
        }),
    })
}

fn resolve_agy_bin() -> Option<String> {
    if let Ok(p) = std::env::var("AGY_BIN") {
        if !p.trim().is_empty() && Path::new(p.trim()).is_file() {
            return Some(p);
        }
    }
    if let Ok(path_var) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let cand = dir.join("agy");
            if cand.is_file() {
                return Some(cand.display().to_string());
            }
        }
    }
    if let Ok(home) = std::env::var("HOME") {
        let cand = PathBuf::from(home).join(".local/bin/agy");
        if cand.is_file() {
            return Some(cand.display().to_string());
        }
    }
    None
}

pub async fn probe_agy_usage_quota(slot_id: &str) -> Option<LiveQuotaTruth> {
    let bin = resolve_agy_bin()?;
    let fut = Command::new(bin).arg("usage").output();
    let out = tokio::time::timeout(Duration::from_secs(15), fut)
        .await
        .ok()?
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let stdout = String::from_utf8_lossy(&out.stdout);
    parse_agy_usage_output(&stdout, slot_id, Utc::now())
}

/// Probes real upstream quota truth for all known local subscription slots and
/// stores results into `QuotaLedger` (`slot_live_quota`). Failures are non-fatal.
pub async fn sync_live_quotas_for_slots(
    ledger: &dyn QuotaLedger,
    slots: &[ProviderSlot],
) -> Vec<LiveQuotaTruth> {
    let mut synced = Vec::new();
    for slot in slots {
        let truth = if slot.vendor == "openai"
            || slot.slot_id.contains("codex")
            || slot
                .adapter_args
                .iter()
                .any(|a| a.contains("codex_adapter"))
        {
            probe_codex_rollout_quota(&slot.slot_id, slot.profile_dir.as_deref())
        } else if slot.vendor == "antigravity"
            || slot.slot_id.contains("antigravity")
            || slot.adapter_args.iter().any(|a| a.contains("agy_adapter"))
        {
            probe_agy_usage_quota(&slot.slot_id).await
        } else {
            None
        };

        if let Some(t) = truth {
            if ledger.upsert_live_quota(&t).await.is_ok() {
                synced.push(t);
            }
        }
    }
    synced
}
