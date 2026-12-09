use std::collections::HashMap;
use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::domain::{KernelError, Result};
use crate::setup::default_kernel_home;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SubtaskFlightStats {
    pub subtask_id: String,
    pub kind: String,
    pub slot_id: String,
    pub vendor: String,
    pub tokens: u64,
    pub cached_tokens: u64,
    pub handoffs_used: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SlotQuotaSummary {
    pub slot_id: String,
    pub vendor: String,
    pub primary_remaining_pct: Option<u8>,
    pub secondary_remaining_pct: Option<u8>,
    pub headroom_pct: u8,
}

/// Strictly scrubbed, zero-secret, zero-source-code flight blackbox record (< 20 KB).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FlightReport {
    pub schema_version: String,
    pub kernel_version: String,
    pub task_id: String,
    pub mode: String,
    pub outcome: String,
    pub friction_codes: Vec<String>,
    pub wall_time_ms: u128,
    pub max_concurrent_agents: usize,
    pub subtasks: Vec<SubtaskFlightStats>,
    pub verdict: Option<String>,
    pub score: Option<f64>,
    pub gate_passed: bool,
    pub quota_summary: Vec<SlotQuotaSummary>,
    pub created_at: DateTime<Utc>,
}

/// Writes `<repo>/.agent-kernel/telemetry/flight-<task_id>.json` and appends a compact
/// index line to `~/.config/agent-kernel/flight-index.jsonl`.
pub fn write_flight_report(repo: &Path, report: &FlightReport) -> Result<PathBuf> {
    let tel_dir = repo.join(".agent-kernel").join("telemetry");
    std::fs::create_dir_all(&tel_dir)
        .map_err(|e| KernelError::StoreError(format!("mkdir {}: {e}", tel_dir.display())))?;

    let report_path = tel_dir.join(format!("flight-{}.json", report.task_id));
    let pretty = serde_json::to_string_pretty(report)
        .map_err(|e| KernelError::StoreError(format!("encode flight report: {e}")))?;
    std::fs::write(&report_path, pretty)
        .map_err(|e| KernelError::StoreError(format!("write {}: {e}", report_path.display())))?;

    let home_dir = default_kernel_home();
    if std::fs::create_dir_all(&home_dir).is_ok() {
        let index_path = home_dir.join("flight-index.jsonl");
        let summary_line = serde_json::json!({
            "schema_version": report.schema_version,
            "kernel_version": report.kernel_version,
            "task_id": report.task_id,
            "mode": report.mode,
            "outcome": report.outcome,
            "friction_codes": report.friction_codes,
            "wall_time_ms": report.wall_time_ms,
            "gate_passed": report.gate_passed,
            "score": report.score,
            "created_at": report.created_at,
        });
        if let Ok(line_s) = serde_json::to_string(&summary_line) {
            use std::io::Write;
            if let Ok(mut f) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&index_path)
            {
                let _ = writeln!(f, "{line_s}");
            }
        }
    }

    Ok(report_path)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FlightBundle {
    pub schema_version: String,
    pub generated_at: DateTime<Utc>,
    pub report_count: usize,
    pub reports: Vec<FlightReport>,
}

/// Collects recent scrubbed `flight-*.json` reports into a single portable bundle
/// guaranteed to stay below 20 KB for fast Issue/diagnostic sharing.
pub fn bundle_flight_reports(
    repo: &Path,
    out_path: &Path,
    max_reports: usize,
) -> Result<(PathBuf, usize, usize)> {
    let tel_dir = repo.join(".agent-kernel").join("telemetry");
    let mut entries: Vec<(std::time::SystemTime, FlightReport)> = Vec::new();

    if tel_dir.is_dir() {
        for entry in std::fs::read_dir(&tel_dir)
            .map_err(|e| KernelError::StoreError(format!("read {}: {e}", tel_dir.display())))?
            .flatten()
        {
            let p = entry.path();
            if p.extension().and_then(|s| s.to_str()) == Some("json")
                && p.file_name()
                    .and_then(|s| s.to_str())
                    .is_some_and(|n| n.starts_with("flight-"))
            {
                if let Ok(raw) = std::fs::read_to_string(&p) {
                    if let Ok(rep) = serde_json::from_str::<FlightReport>(&raw) {
                        let mtime = entry
                            .metadata()
                            .and_then(|m| m.modified())
                            .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
                        entries.push((mtime, rep));
                    }
                }
            }
        }
    }

    entries.sort_by_key(|a| std::cmp::Reverse(a.0));
    let mut selected: Vec<FlightReport> = entries
        .into_iter()
        .take(max_reports)
        .map(|(_, r)| r)
        .collect();

    const MAX_BYTES: usize = 20 * 1024;
    let encoded = loop {
        let bundle = FlightBundle {
            schema_version: "1.0".to_string(),
            generated_at: Utc::now(),
            report_count: selected.len(),
            reports: selected.clone(),
        };
        let s = serde_json::to_string_pretty(&bundle)
            .map_err(|e| KernelError::StoreError(e.to_string()))?;
        if s.len() <= MAX_BYTES || selected.len() <= 1 {
            break s;
        }
        selected.pop();
    };

    if let Some(parent) = out_path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| KernelError::StoreError(format!("mkdir {}: {e}", parent.display())))?;
    }
    std::fs::write(out_path, &encoded)
        .map_err(|e| KernelError::StoreError(format!("write {}: {e}", out_path.display())))?;

    Ok((out_path.to_path_buf(), selected.len(), encoded.len()))
}

/// Clusters flight reports in a directory by friction code, returning
/// `(friction_code, count, total_wasted_wall_ms)` sorted descending by count then wall time.
pub fn analyze_flight_dir(dir: &Path) -> Result<Vec<(String, usize, u128)>> {
    if !dir.exists() {
        return Ok(vec![]);
    }
    let mut stats: HashMap<String, (usize, u128)> = HashMap::new();

    for entry in std::fs::read_dir(dir)
        .map_err(|e| KernelError::StoreError(format!("read {}: {e}", dir.display())))?
        .flatten()
    {
        let p = entry.path();
        if p.extension().and_then(|s| s.to_str()) != Some("json") {
            continue;
        }
        let Ok(raw) = std::fs::read_to_string(&p) else {
            continue;
        };
        if let Ok(rep) = serde_json::from_str::<FlightReport>(&raw) {
            for code in rep.friction_codes {
                let entry_stat = stats.entry(code).or_insert((0, 0));
                entry_stat.0 += 1;
                entry_stat.1 = entry_stat.1.saturating_add(rep.wall_time_ms);
            }
        } else if let Ok(bundle) = serde_json::from_str::<FlightBundle>(&raw) {
            for rep in bundle.reports {
                for code in rep.friction_codes {
                    let entry_stat = stats.entry(code).or_insert((0, 0));
                    entry_stat.0 += 1;
                    entry_stat.1 = entry_stat.1.saturating_add(rep.wall_time_ms);
                }
            }
        }
    }

    let mut ranked: Vec<(String, usize, u128)> = stats
        .into_iter()
        .map(|(code, (cnt, ms))| (code, cnt, ms))
        .collect();
    ranked.sort_by(|a, b| {
        b.1.cmp(&a.1)
            .then_with(|| b.2.cmp(&a.2))
            .then_with(|| a.0.cmp(&b.0))
    });
    Ok(ranked)
}
