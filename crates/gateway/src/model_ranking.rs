// RATIONALE: pure ranking logic for F08-03 schedule presets; no network, no model names, so leaderboard changes never need a code change.
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::cmp::Reverse;

// RATIONALE: balanced keeps models scoring at least this share of the best available intelligence index.
pub const BALANCED_INTELLIGENCE_SHARE: f64 = 0.85;
// RATIONALE: the advisor only needs to be competent enough to compare candidates, so a third of the best score is the floor.
pub const ADVISOR_INTELLIGENCE_SHARE: f64 = 1.0 / 3.0;
// RATIONALE: seconds per task assumes a 1000-token answer: first-token latency + 1000 / tokens-per-second.
pub const TASK_OUTPUT_TOKENS: f64 = 1000.0;
// RATIONALE: rankings older than this are shown but never used for automatic picks.
pub const STALE_AFTER_MS: u64 = 30 * 24 * 60 * 60 * 1000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SchedulePreset {
    Manual,
    Balanced,
    Quality,
}

impl SchedulePreset {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim() {
            "manual" => Some(Self::Manual),
            "balanced" => Some(Self::Balanced),
            "quality" => Some(Self::Quality),
            _ => None,
        }
    }
}

// RATIONALE: One leaderboard row; AA splits a model into one row per effort.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RankingEntry {
    pub name: String,
    pub slug: String,
    pub creator: Option<String>,
    pub intelligence: Option<f64>,
    pub cost_per_task: Option<f64>,
    pub ttft_seconds: Option<f64>,
    pub tokens_per_second: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RankingSnapshot {
    pub fetched_at_ms: u64,
    pub index_version: Option<String>,
    pub entries: Vec<RankingEntry>,
}

// RATIONALE: One callable (account, model, effort) as reported by the user's own logged-in accounts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AvailableModel {
    pub provider: String,
    pub account_slot: String,
    pub model_id: String,
    pub effort: String,
    pub display_name: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScoredModel {
    pub provider: String,
    pub account_slot: String,
    pub model_id: String,
    pub effort: String,
    pub display_name: String,
    pub intelligence: f64,
    pub cost_per_task: f64,
    pub seconds: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MatchReport {
    pub matched: Vec<ScoredModel>,
    pub unmatched: Vec<AvailableModel>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Plan {
    pub preset: SchedulePreset,
    pub pick: Option<ScoredModel>,
    pub advisor: Option<ScoredModel>,
    pub candidates: Vec<ScoredModel>,
}

fn number(v: &Value) -> Option<f64> {
    v.as_f64().filter(|n| n.is_finite() && *n >= 0.0)
}

fn parse_entry(row: &Value) -> Option<RankingEntry> {
    let name = row.get("name")?.as_str()?.to_string();
    let perf = |key_v3: &str, key_v2: &str| {
        number(&row["performance_v3"][key_v3]).or_else(|| number(&row["performance"][key_v2]))
    };
    Some(RankingEntry {
        slug: row["slug"].as_str().unwrap_or_default().to_string(),
        creator: row["model_creator"]["name"].as_str().map(str::to_string),
        intelligence: number(&row["evaluations"]["artificial_analysis_intelligence_index"]),
        cost_per_task: number(
            &row["artificial_analysis_intelligence_index_cost"]["cost_per_task"]["total_cost"],
        ),
        ttft_seconds: perf(
            "mean_time_to_first_answer_token_seconds",
            "median_time_to_first_answer_token_seconds",
        ),
        tokens_per_second: perf(
            "mean_output_tokens_per_second",
            "median_output_tokens_per_second",
        ),
        name,
    })
}

// RATIONALE: Returns (rows, index version, has another page).
pub fn parse_page(body: &str) -> Result<(Vec<RankingEntry>, Option<String>, bool), String> {
    let v: Value = serde_json::from_str(body).map_err(|_| "ranking_bad_response".to_string())?;
    let rows = v["data"]
        .as_array()
        .ok_or_else(|| "ranking_bad_response".to_string())?;
    let version = match &v["intelligence_index_version"] {
        Value::Number(n) => Some(n.to_string()),
        Value::String(s) => Some(s.clone()),
        _ => None,
    };
    let more = v["pagination"]["has_more"].as_bool().unwrap_or(false);
    Ok((rows.iter().filter_map(parse_entry).collect(), version, more))
}

fn is_date_tail(parts: &[&str]) -> usize {
    let digits = |s: &str, n: usize| s.len() == n && s.bytes().all(|b| b.is_ascii_digit());
    let n = parts.len();
    if n > 1 && digits(parts[n - 1], 8) {
        1
    } else if n > 3 && digits(parts[n - 3], 4) && digits(parts[n - 2], 2) && digits(parts[n - 1], 2)
    {
        3
    } else {
        0
    }
}

// RATIONALE: Lowercase, no parenthetical, no "vendor/" prefix, spaces and dots as hyphens, no date tail.
pub fn normalize_name(raw: &str) -> String {
    let mut depth = 0usize;
    let mut text = String::new();
    for c in raw.chars() {
        match c {
            '(' | '（' => depth += 1,
            ')' | '）' => depth = depth.saturating_sub(1),
            _ if depth == 0 => text.extend(c.to_lowercase()),
            _ => {}
        }
    }
    let text = text.trim().rsplit('/').next().unwrap_or_default();
    let mut parts: Vec<&str> = text
        .split(|c: char| c == '-' || c == '.' || c == '_' || c.is_whitespace())
        .filter(|p| !p.is_empty())
        .collect();
    let tail = is_date_tail(&parts);
    parts.truncate(parts.len() - tail);
    parts.join("-")
}

// RATIONALE: "max" is left alone here because it is also part of real model names; it only counts as an effort inside parentheses.
fn strip_effort_suffix(name: &str) -> Option<&str> {
    ["-minimal", "-low", "-medium", "-high", "-xhigh", "-ultra"]
        .iter()
        .find_map(|s| name.strip_suffix(s))
}

fn effort_rank(word: &str) -> Option<u8> {
    Some(match word {
        "minimal" => 1,
        "low" => 2,
        "medium" => 3,
        "high" => 4,
        "xhigh" => 5,
        "max" => 6,
        "ultra" => 7,
        _ => return None,
    })
}

// RATIONALE: Effort written in the leaderboard name, e.g. "X (xhigh)" or "X (high effort)".
fn entry_effort(name: &str) -> Option<u8> {
    let words = label_words(name);
    let has = |word: &str| words.iter().any(|w| w == word);
    if has("non-reasoning") {
        return Some(0);
    }
    // RATIONALE: "(Reasoning)" without a level says only that the model thinks, so it stands for the lowest thinking level and never loses to the "(Non-reasoning)" row of the same model.
    written_level(&words).or_else(|| has("reasoning").then_some(1))
}

fn label_words(name: &str) -> Vec<String> {
    name.to_lowercase()
        .split(['(', '（'])
        .skip(1)
        .filter_map(|s| s.split([')', '）']).next())
        .flat_map(|inner| inner.split([' ', ',']))
        .map(str::to_string)
        .collect()
}

fn written_level(words: &[String]) -> Option<u8> {
    words.iter().find_map(|w| effort_rank(w))
}

// RATIONALE: the leaderboard also lists models it has not measured; such a row must not stand in the way of a measured one.
fn has_all_numbers(e: &RankingEntry) -> bool {
    e.intelligence.is_some()
        && e.cost_per_task.is_some()
        && e.ttft_seconds.is_some()
        && e.tokens_per_second.is_some_and(|s| s > 0.0)
}

fn entries_named<'a>(snapshot: &'a RankingSnapshot, name: &str) -> Vec<&'a RankingEntry> {
    if name.is_empty() {
        return Vec::new();
    }
    snapshot
        .entries
        .iter()
        .filter(|e| has_all_numbers(e) && normalize_name(&e.name) == name)
        .collect()
}

fn find_entry<'a>(snapshot: &'a RankingSnapshot, m: &AvailableModel) -> Option<&'a RankingEntry> {
    let names = [normalize_name(&m.model_id), normalize_name(&m.display_name)];
    let rows = names
        .iter()
        .map(|n| entries_named(snapshot, n))
        .chain(
            names
                .iter()
                .filter_map(|n| strip_effort_suffix(n))
                .map(|n| entries_named(snapshot, n)),
        )
        .find(|rows| !rows.is_empty())?;
    let wanted = effort_rank(&m.effort)?;
    let labeled = rows.iter().any(|e| entry_effort(&e.name).is_some());
    if labeled {
        rows.iter()
            .filter_map(|e| entry_effort(&e.name).map(|r| (r, *e)))
            .filter(|(r, _)| *r <= wanted)
            // RATIONALE: a variant such as "X (Special, max)" carries more words than "X (max)" and is not what the user's account offers.
            .max_by_key(|(r, e)| (*r, Reverse(label_words(&e.name).len())))
            .map(|(_, e)| e)
    } else {
        rows.first().copied()
    }
}

fn score(m: &AvailableModel, e: &RankingEntry) -> Option<ScoredModel> {
    let speed = e.tokens_per_second.filter(|s| *s > 0.0)?;
    Some(ScoredModel {
        provider: m.provider.clone(),
        account_slot: m.account_slot.clone(),
        model_id: m.model_id.clone(),
        effort: m.effort.clone(),
        display_name: m.display_name.clone(),
        intelligence: e.intelligence?,
        cost_per_task: e.cost_per_task?,
        seconds: e.ttft_seconds? + TASK_OUTPUT_TOKENS / speed,
    })
}

// RATIONALE: several efforts of one model can share one leaderboard row, and then their scores cannot be compared. The effort that was measured stands for them; without a label that is most likely "high".
fn represents(m: &AvailableModel, e: &RankingEntry, others: &[&AvailableModel]) -> bool {
    let measured = written_level(&label_words(&e.name)).unwrap_or(4);
    let gap = |a: &AvailableModel| effort_rank(&a.effort).map_or(u8::MAX, |r| r.abs_diff(measured));
    others.iter().all(|o| gap(m) <= gap(o))
}

pub fn match_models(snapshot: &RankingSnapshot, available: &[AvailableModel]) -> MatchReport {
    let mut report = MatchReport {
        matched: Vec::new(),
        unmatched: Vec::new(),
    };
    let found: Vec<_> = available
        .iter()
        .map(|m| (m, find_entry(snapshot, m)))
        .collect();
    for (m, entry) in &found {
        let Some((e, s)) = entry.and_then(|e| Some((e, score(m, e)?))) else {
            report.unmatched.push((*m).clone());
            continue;
        };
        let sharing: Vec<_> = found
            .iter()
            .filter(|(o, row)| {
                row.is_some_and(|r| std::ptr::eq(r, e))
                    && (&o.provider, &o.account_slot, &o.model_id)
                        == (&m.provider, &m.account_slot, &m.model_id)
            })
            .map(|(o, _)| *o)
            .collect();
        if represents(m, e, &sharing) {
            report.matched.push(s);
        }
    }
    report
}

fn best_intelligence(matched: &[ScoredModel]) -> f64 {
    matched.iter().map(|m| m.intelligence).fold(0.0, f64::max)
}

pub fn pick_quality(matched: &[ScoredModel]) -> Option<ScoredModel> {
    matched
        .iter()
        .min_by(|a, b| {
            b.intelligence
                .total_cmp(&a.intelligence)
                .then(a.cost_per_task.total_cmp(&b.cost_per_task))
                .then(a.seconds.total_cmp(&b.seconds))
        })
        .cloned()
}

pub fn pick_balanced(matched: &[ScoredModel]) -> Option<ScoredModel> {
    let floor = best_intelligence(matched) * BALANCED_INTELLIGENCE_SHARE;
    matched
        .iter()
        .filter(|m| m.intelligence >= floor)
        .min_by(|a, b| {
            a.cost_per_task
                .total_cmp(&b.cost_per_task)
                .then(a.seconds.total_cmp(&b.seconds))
        })
        .cloned()
}

pub fn pick_advisor(matched: &[ScoredModel]) -> Option<ScoredModel> {
    let floor = best_intelligence(matched) * ADVISOR_INTELLIGENCE_SHARE;
    matched
        .iter()
        .filter(|m| m.intelligence >= floor)
        .min_by(|a, b| (a.cost_per_task * a.seconds).total_cmp(&(b.cost_per_task * b.seconds)))
        .cloned()
}

// RATIONALE: Models not beaten on intelligence, cost and time at once; identical scores are listed once.
pub fn candidates(matched: &[ScoredModel]) -> Vec<ScoredModel> {
    let same = |a: &ScoredModel, b: &ScoredModel| {
        a.intelligence == b.intelligence
            && a.cost_per_task == b.cost_per_task
            && a.seconds == b.seconds
    };
    let beats = |a: &ScoredModel, b: &ScoredModel| {
        a.intelligence >= b.intelligence
            && a.cost_per_task <= b.cost_per_task
            && a.seconds <= b.seconds
            && !same(a, b)
    };
    let mut out: Vec<ScoredModel> = Vec::new();
    for m in matched {
        if !matched.iter().any(|o| beats(o, m)) && !out.iter().any(|o| same(o, m)) {
            out.push(m.clone());
        }
    }
    out
}

pub fn is_stale(snapshot: &RankingSnapshot, now_ms: u64) -> bool {
    now_ms.saturating_sub(snapshot.fetched_at_ms) > STALE_AFTER_MS
}

// RATIONALE: A stale ranking or the manual preset never picks anything.
pub fn plan(
    preset: SchedulePreset,
    snapshot: &RankingSnapshot,
    available: &[AvailableModel],
    now_ms: u64,
) -> Plan {
    let mut plan = Plan {
        preset,
        pick: None,
        advisor: None,
        candidates: Vec::new(),
    };
    if preset == SchedulePreset::Manual || is_stale(snapshot, now_ms) {
        return plan;
    }
    let matched = match_models(snapshot, available).matched;
    plan.candidates = candidates(&matched);
    if preset == SchedulePreset::Quality {
        plan.pick = pick_quality(&matched);
    } else {
        plan.pick = pick_balanced(&matched);
        plan.advisor = pick_advisor(&matched);
    }
    plan
}
