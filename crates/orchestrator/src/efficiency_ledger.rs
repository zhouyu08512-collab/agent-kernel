use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const MIN_SAMPLES_FOR_CONCLUSION: usize = 5;
pub const MAX_INTERVALS: usize = 10_000;
pub const MAX_INTERVAL_MS: u64 = 12 * 60 * 60 * 1000;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(tag = "kind", content = "step", rename_all = "snake_case")]
pub enum TrialCondition {
    CompetitorNative,
    AkFull,
    AkMinusStep(String),
}

impl TrialCondition {
    pub fn key(&self) -> String {
        match self {
            Self::CompetitorNative => "competitor_native".to_string(),
            Self::AkFull => "ak_full".to_string(),
            Self::AkMinusStep(step) => format!("ak_minus:{}", step.trim()),
        }
    }

    pub fn validate(&self) -> Result<(), EfficiencyError> {
        match self {
            Self::AkMinusStep(step) if step.trim().is_empty() || step.len() > 120 => {
                Err(EfficiencyError::MissingStepName)
            }
            _ => Ok(()),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrialOutcome {
    Passed,
    Failed,
    TimedOut,
    Cancelled,
    Unverified,
}

impl TrialOutcome {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Passed => "passed",
            Self::Failed => "failed",
            Self::TimedOut => "timed_out",
            Self::Cancelled => "cancelled",
            Self::Unverified => "unverified",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ActiveInterval {
    pub start_ms: u64,
    pub end_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EfficiencyTrial {
    pub task_id: String,
    pub condition: TrialCondition,
    pub round: u32,
    pub is_simulated: bool,
    #[serde(default)]
    pub is_simple_control: bool,
    pub outcome: TrialOutcome,
    #[serde(default)]
    pub within_budget: Option<bool>,
    #[serde(default)]
    pub privilege_violations: Option<u32>,
    #[serde(default)]
    pub first_preview_hit: Option<bool>,
    #[serde(default)]
    pub active_intervals: Option<Vec<ActiveInterval>>,
    #[serde(default)]
    pub rework_cost_units: Option<u64>,
    #[serde(default)]
    pub autonomy_preserved: Option<bool>,
    #[serde(default)]
    pub note: Option<String>,
    #[serde(default)]
    pub model_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub enum EfficiencyError {
    EmptyTaskId,
    MissingStepName,
    InvalidInterval,
    TooManyIntervals,
    NoteTooLong,
    ModelIdTooLong,
}

impl EfficiencyError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::EmptyTaskId => "efficiency_task_id_required",
            Self::MissingStepName => "efficiency_step_name_required",
            Self::InvalidInterval => "efficiency_invalid_interval",
            Self::TooManyIntervals => "efficiency_too_many_intervals",
            Self::NoteTooLong => "efficiency_note_too_long",
            Self::ModelIdTooLong => "efficiency_model_id_too_long",
        }
    }
}

impl EfficiencyTrial {
    pub fn validate(&self) -> Result<(), EfficiencyError> {
        if self.task_id.trim().is_empty() || self.task_id.len() > 200 {
            return Err(EfficiencyError::EmptyTaskId);
        }
        self.condition.validate()?;
        if let Some(iv) = &self.active_intervals {
            if iv.len() > MAX_INTERVALS {
                return Err(EfficiencyError::TooManyIntervals);
            }
            if iv
                .iter()
                .any(|i| i.end_ms <= i.start_ms || i.end_ms - i.start_ms > MAX_INTERVAL_MS)
            {
                return Err(EfficiencyError::InvalidInterval);
            }
        }
        if self.note.as_ref().is_some_and(|n| n.chars().count() > 2000) {
            return Err(EfficiencyError::NoteTooLong);
        }
        if self
            .model_id
            .as_ref()
            .is_some_and(|m| m.chars().count() > 200)
        {
            return Err(EfficiencyError::ModelIdTooLong);
        }
        Ok(())
    }

    // RATIONALE: an effective delivery needs a human-confirmed pass, inside budget, with zero privilege violations; unknown budget or violations never counts as delivered.
    pub fn is_effective_delivery(&self) -> bool {
        self.outcome == TrialOutcome::Passed
            && self.within_budget == Some(true)
            && self.privilege_violations == Some(0)
    }

    pub fn known_model(&self) -> Option<&str> {
        self.model_id
            .as_deref()
            .map(str::trim)
            .filter(|m| !m.is_empty())
    }

    pub fn active_ms(&self) -> Option<u64> {
        self.active_intervals
            .as_ref()
            .map(|iv| merged_active_ms(iv))
    }
}

// RATIONALE: overlapping or touching intervals (two tabs, key + scroll) are merged so the same human second is never counted twice.
pub fn merge_intervals(intervals: &[ActiveInterval]) -> Vec<ActiveInterval> {
    let mut sorted: Vec<ActiveInterval> = intervals
        .iter()
        .copied()
        .filter(|i| i.end_ms > i.start_ms)
        .collect();
    sorted.sort();
    let mut out: Vec<ActiveInterval> = Vec::new();
    for i in sorted {
        match out.last_mut() {
            Some(last) if i.start_ms <= last.end_ms => last.end_ms = last.end_ms.max(i.end_ms),
            _ => out.push(i),
        }
    }
    out
}

pub fn merged_active_ms(intervals: &[ActiveInterval]) -> u64 {
    merge_intervals(intervals)
        .iter()
        .map(|i| i.end_ms - i.start_ms)
        .sum()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MetricStatus {
    Value,
    Unknown,
    NotDelivered,
    NoTasks,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Metric {
    pub status: MetricStatus,
    pub value: Option<f64>,
    pub numerator: Option<u64>,
    pub denominator: Option<u64>,
    pub known: usize,
    pub total: usize,
    pub lower_bound: bool,
}

impl Metric {
    fn no_tasks() -> Self {
        Self {
            status: MetricStatus::NoTasks,
            value: None,
            numerator: None,
            denominator: None,
            known: 0,
            total: 0,
            lower_bound: false,
        }
    }

    fn unknown(total: usize) -> Self {
        Self {
            status: MetricStatus::Unknown,
            value: None,
            numerator: None,
            denominator: None,
            known: 0,
            total,
            lower_bound: false,
        }
    }

    pub fn is_partial(&self) -> bool {
        self.status == MetricStatus::Value && self.known < self.total
    }
}

fn rate(trials: &[&EfficiencyTrial], pick: impl Fn(&EfficiencyTrial) -> Option<bool>) -> Metric {
    let total = trials.len();
    if total == 0 {
        return Metric::no_tasks();
    }
    let known: Vec<bool> = trials.iter().filter_map(|t| pick(t)).collect();
    if known.is_empty() {
        return Metric::unknown(total);
    }
    let yes = known.iter().filter(|v| **v).count() as u64;
    Metric {
        status: MetricStatus::Value,
        value: Some(yes as f64 / known.len() as f64),
        numerator: Some(yes),
        denominator: Some(known.len() as u64),
        known: known.len(),
        total,
        lower_bound: false,
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct GroupSummary {
    pub condition: TrialCondition,
    pub condition_key: String,
    pub is_simulated: bool,
    pub is_simple_control: bool,
    pub total_tasks: usize,
    pub outcomes: BTreeMap<String, usize>,
    pub effective_delivery_rate: Metric,
    pub delivery_missing_evidence: usize,
    pub active_minutes_per_delivery: Metric,
    pub total_rework_cost: Metric,
    pub first_hit_rate: Metric,
    pub autonomy_rate: Metric,
    pub enough_samples: bool,
    pub model_ids: Vec<String>,
    pub model_unknown: usize,
}

// Security invariant: the denominator is every assigned task; failed, timed-out, cancelled and unverified trials are never dropped, and missing data is Unknown, never 0.
pub fn summarize_group(trials: &[&EfficiencyTrial]) -> Option<GroupSummary> {
    let first = trials.first()?;
    let total = trials.len();
    let mut outcomes: BTreeMap<String, usize> = BTreeMap::new();
    for t in trials {
        *outcomes.entry(t.outcome.as_str().to_string()).or_default() += 1;
    }
    let delivered = trials.iter().filter(|t| t.is_effective_delivery()).count() as u64;
    let delivery_missing_evidence = trials
        .iter()
        .filter(|t| {
            t.outcome == TrialOutcome::Passed
                && (t.within_budget.is_none() || t.privilege_violations.is_none())
        })
        .count();
    let effective_delivery_rate = Metric {
        status: MetricStatus::Value,
        value: Some(delivered as f64 / total as f64),
        numerator: Some(delivered),
        denominator: Some(total as u64),
        known: total,
        total,
        lower_bound: false,
    };
    let active_known: Vec<u64> = trials.iter().filter_map(|t| t.active_ms()).collect();
    let active_minutes_per_delivery = if delivered == 0 {
        Metric {
            status: MetricStatus::NotDelivered,
            value: None,
            numerator: None,
            denominator: Some(0),
            known: active_known.len(),
            total,
            lower_bound: false,
        }
    } else if active_known.is_empty() {
        Metric::unknown(total)
    } else {
        let ms: u64 = active_known.iter().sum();
        Metric {
            status: MetricStatus::Value,
            value: Some(ms as f64 / 60_000.0 / delivered as f64),
            numerator: Some(ms),
            denominator: Some(delivered),
            known: active_known.len(),
            total,
            lower_bound: active_known.len() < total,
        }
    };
    // RATIONALE: a sum over only the measured trials is a floor, not the true total, so partial sums are flagged lower_bound and shown as at least X.
    let model_ids: Vec<String> = trials
        .iter()
        .filter_map(|t| t.known_model().map(str::to_string))
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect();
    let rework_known: Vec<u64> = trials.iter().filter_map(|t| t.rework_cost_units).collect();
    let total_rework_cost = if rework_known.is_empty() {
        Metric::unknown(total)
    } else {
        let sum: u64 = rework_known.iter().sum();
        Metric {
            status: MetricStatus::Value,
            value: Some(sum as f64),
            numerator: Some(sum),
            denominator: None,
            known: rework_known.len(),
            total,
            lower_bound: rework_known.len() < total,
        }
    };
    Some(GroupSummary {
        condition: first.condition.clone(),
        condition_key: first.condition.key(),
        is_simulated: first.is_simulated,
        is_simple_control: first.is_simple_control,
        total_tasks: total,
        outcomes,
        effective_delivery_rate,
        delivery_missing_evidence,
        active_minutes_per_delivery,
        total_rework_cost,
        first_hit_rate: rate(trials, |t| t.first_preview_hit),
        autonomy_rate: rate(trials, |t| t.autonomy_preserved),
        enough_samples: total >= MIN_SAMPLES_FOR_CONCLUSION,
        model_ids,
        model_unknown: trials.iter().filter(|t| t.known_model().is_none()).count(),
    })
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ComparisonRow {
    pub task_id: String,
    pub cells: BTreeMap<String, Vec<TrialOutcome>>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct EfficiencyReport {
    pub is_simulated: bool,
    pub groups: Vec<GroupSummary>,
    pub comparison: Vec<ComparisonRow>,
    pub comparison_conclusive: bool,
    pub models_differ: bool,
    pub verdict: &'static str,
}

// Security invariant: a report is built from one side only; simulated and real trials are never pooled, and mixed input is rejected.
pub fn build_report(
    trials: &[EfficiencyTrial],
    is_simulated: bool,
) -> Result<EfficiencyReport, &'static str> {
    if trials.iter().any(|t| t.is_simulated != is_simulated) {
        return Err("efficiency_simulated_and_real_mixed");
    }
    let mut by_group: BTreeMap<(bool, String), Vec<&EfficiencyTrial>> = BTreeMap::new();
    for t in trials {
        by_group
            .entry((t.is_simple_control, t.condition.key()))
            .or_default()
            .push(t);
    }
    let groups: Vec<GroupSummary> = by_group
        .values()
        .filter_map(|g| summarize_group(g))
        .collect();
    let mut rows: BTreeMap<String, BTreeMap<String, Vec<TrialOutcome>>> = BTreeMap::new();
    for t in trials.iter().filter(|t| !t.is_simple_control) {
        rows.entry(t.task_id.clone())
            .or_default()
            .entry(t.condition.key())
            .or_default()
            .push(t.outcome);
    }
    let comparison: Vec<ComparisonRow> = rows
        .into_iter()
        .map(|(task_id, cells)| ComparisonRow { task_id, cells })
        .collect();
    let main_groups: Vec<&GroupSummary> = groups.iter().filter(|g| !g.is_simple_control).collect();
    let has_three_way = main_groups
        .iter()
        .any(|g| g.condition == TrialCondition::CompetitorNative)
        && main_groups
            .iter()
            .any(|g| g.condition == TrialCondition::AkFull)
        && main_groups
            .iter()
            .any(|g| matches!(g.condition, TrialCondition::AkMinusStep(_)));
    // RATIONALE: the spec fixes the model; once two different known models appear among the compared trials, no comparison is honest.
    let models_differ = main_groups
        .iter()
        .flat_map(|g| g.model_ids.iter())
        .collect::<std::collections::BTreeSet<_>>()
        .len()
        > 1;
    // RATIONALE: an unrecorded model may be a different one, so the fixed-model condition is unproven until every compared trial names its model.
    let model_missing = main_groups.iter().any(|g| g.model_unknown > 0);
    let enough = main_groups.iter().all(|g| g.enough_samples);
    let conclusive = has_three_way && !models_differ && !model_missing && enough;
    // RATIONALE: the ledger never recommends removing a step by itself; with enough samples it only says the numbers can be compared, and a human decides.
    let verdict = if models_differ {
        "models_differ"
    } else if !has_three_way {
        "missing_conditions"
    } else if !enough {
        "too_few_samples"
    } else if model_missing {
        "model_not_recorded"
    } else {
        "comparable_human_decides"
    };
    Ok(EfficiencyReport {
        is_simulated,
        groups,
        comparison,
        comparison_conclusive: conclusive,
        models_differ,
        verdict,
    })
}
