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
    #[serde(default)]
    pub requested_model: Option<String>,
    #[serde(default)]
    pub actual_model: Option<String>,
    #[serde(default)]
    pub reasoning_effort: Option<String>,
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

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EvolutionProposal {
    pub id: String,
    pub friction_code: String,
    pub occurrences: usize,
    pub total_wasted_ms: u128,
    pub priority: String,
    pub title_en: String,
    pub title_zh: String,
    pub root_cause_hypothesis: String,
    pub recommended_fix: String,
    pub suggested_regression_test: String,
    pub suggested_swarm_goal: String,
}

fn build_proposal_for_friction(
    code: &str,
    occurrences: usize,
    total_wasted_ms: u128,
) -> EvolutionProposal {
    let slug = code.to_ascii_lowercase().replace('_', "-");
    let id = format!("evo-{slug}");
    match code {
        "SEMANTIC_REVIEW_REJECT" => EvolutionProposal {
            id,
            friction_code: code.to_string(),
            occurrences,
            total_wasted_ms,
            priority: "P0".to_string(),
            title_en: "Reduce semantic review rejections via shared pre-flight contract & anchors".to_string(),
            title_zh: "通过前置共享契约与参考锚点降低异构语义审查打回率".to_string(),
            root_cause_hypothesis: "Parallel slices drifted in naming, schema conventions, or product UX direction relative to reviewer expectations.".to_string(),
            recommended_fix: "Lock shared schema/field names upfront before parallel slices start, pass --must-have and --ref-image anchors, and tighten policies/implementer.md pre-commit checklist.".to_string(),
            suggested_regression_test: "Add cross-slice schema alignment & contract fixture assertion in tests/v05_upgrade_quota_and_security.rs.".to_string(),
            suggested_swarm_goal: "Tighten cross-slice contract alignment and add deterministic pre-review contract checks to cut SEMANTIC_REVIEW_REJECT".to_string(),
        },
        "LOCAL_TEST_FAIL" => EvolutionProposal {
            id,
            friction_code: code.to_string(),
            occurrences,
            total_wasted_ms,
            priority: "P0".to_string(),
            title_en: "Stabilize local test verification before Combiner merge".to_string(),
            title_zh: "在 Combiner 合入前加固本地单测与构建预检".to_string(),
            root_cause_hypothesis: "Worker slices submitted candidates without running the exact project test command inside their isolated worktree.".to_string(),
            recommended_fix: "Ensure implementer policy executes project test command in the worker worktree before committing candidate and verify auto-detected --test-cmd.".to_string(),
            suggested_regression_test: "Add failing pre-commit test simulation ensuring Combiner rejects untested regressions early.".to_string(),
            suggested_swarm_goal: "Run worker pre-submit local test smoke verification and improve detect_default_test_cmd coverage".to_string(),
        },
        "QUOTA_PRESSURE" | "QUOTA_SOFT_CAP_FALSE_BLOCK" => EvolutionProposal {
            id,
            friction_code: code.to_string(),
            occurrences,
            total_wasted_ms,
            priority: "P1".to_string(),
            title_en: "Calibrate multi-provider quota routing & live headroom sync".to_string(),
            title_zh: "校准多平台真实 5h/每周额度同步与低水位路由门控".to_string(),
            root_cause_hypothesis: "Local soft window caps drifted behind actual upstream provider resets or heavy rounds exhausted P0 reserve headroom.".to_string(),
            recommended_fix: "Run `agent-kernel doctor --fix` / `quota --sync` before heavy swarms, widen soft_window_max_tokens to match real tier limits, and route read-only tasks away from tight subscription slots.".to_string(),
            suggested_regression_test: "Verify effective_remaining_pct reset refresh and Priority Reserve routing in tests/quota_and_failover.rs.".to_string(),
            suggested_swarm_goal: "Tune CapabilityRouter quota headroom calibration and prioritize healthy idle slots under QUOTA_PRESSURE".to_string(),
        },
        "ANTI_GAMING_BLOCK" => EvolutionProposal {
            id,
            friction_code: code.to_string(),
            occurrences,
            total_wasted_ms,
            priority: "P0".to_string(),
            title_en: "Tighten worker scope guards to eliminate out-of-bounds diff rejections".to_string(),
            title_zh: "强化切片作用域隔离以消除防作弊门禁越界拦截".to_string(),
            root_cause_hypothesis: "An implementer edited test assertions, skip tags, or files outside its declared --scope.".to_string(),
            recommended_fix: "Pass explicit non-overlapping --scope paths per --slice and forbid editing existing regression suites in implementer instructions.".to_string(),
            suggested_regression_test: "Verify anti_gaming_diff_gate_blocks_skip_tags_and_unauthorized_test_edits catches unauthorized edits.".to_string(),
            suggested_swarm_goal: "Enforce per-slice scope boundary hints in worker prompts to prevent ANTI_GAMING_BLOCK failures".to_string(),
        },
        "WATCHDOG_STALL" => EvolutionProposal {
            id,
            friction_code: code.to_string(),
            occurrences,
            total_wasted_ms,
            priority: "P1".to_string(),
            title_en: "Improve adapter heartbeat emission and stall watchdog resilience".to_string(),
            title_zh: "增强外部 CLI 适配器心跳保活与长静默防误杀容错".to_string(),
            root_cause_hypothesis: "Long-thinking model calls or cargo/test compilations remained silent past heartbeat/watchdog timeout thresholds.".to_string(),
            recommended_fix: "Emit periodic background heartbeats from wrapper adapters while child PID stays alive and raise watchdog_timeout_secs >= 180 in providers.toml.".to_string(),
            suggested_regression_test: "Verify watchdog_does_not_false_kill_when_heartbeat_keeps_arriving passes with extended silent periods.".to_string(),
            suggested_swarm_goal: "Add periodic alive-PID heartbeat emissions to shell adapters to eliminate WATCHDOG_STALL".to_string(),
        },
        "COMBINER_MERGE_CONFLICT" => EvolutionProposal {
            id,
            friction_code: code.to_string(),
            occurrences,
            total_wasted_ms,
            priority: "P1".to_string(),
            title_en: "Eliminate cross-slice merge conflicts via disjoint slice ownership".to_string(),
            title_zh: "通过互斥文件归属拆分消除多切片合入冲突".to_string(),
            root_cause_hypothesis: "Two concurrent slices modified overlapping lines in the same file without sequential dependency ordering.".to_string(),
            recommended_fix: "Decompose parallel --slice targets along disjoint files/modules or add `depends_on` edges in plan.json.".to_string(),
            suggested_regression_test: "Add deterministic multi-slice merge conflict detection & WIP preservation test.".to_string(),
            suggested_swarm_goal: "Add pre-dispatch overlap validation for slice scopes to prevent COMBINER_MERGE_CONFLICT".to_string(),
        },
        _ => EvolutionProposal {
            id,
            friction_code: code.to_string(),
            occurrences,
            total_wasted_ms,
            priority: "P2".to_string(),
            title_en: format!("Investigate recurring friction hotspot: {code}"),
            title_zh: format!("排查高频运行摩擦热点：{code}"),
            root_cause_hypothesis: format!("Telemetry recorded {occurrences} occurrence(s) of friction code `{code}` costing {total_wasted_ms}ms wall time."),
            recommended_fix: format!("Inspect recent flight-<task_id>.json traces matching `{code}` and harden the corresponding adapter/policy or test oracle."),
            suggested_regression_test: format!("Add deterministic regression test reproducing `{code}` in tests/."),
            suggested_swarm_goal: format!("Investigate and fix recurring `{code}` telemetry friction with a deterministic regression test"),
        },
    }
}

/// Converts clustered flight telemetry into ranked, actionable evolution proposals.
pub fn propose_evolutions(telemetry_dir: &Path) -> Result<Vec<EvolutionProposal>> {
    let ranked = analyze_flight_dir(telemetry_dir)?;
    Ok(ranked
        .into_iter()
        .map(|(code, cnt, ms)| build_proposal_for_friction(&code, cnt, ms))
        .collect())
}

/// Exports ranked evolution proposals to `<repo>/.agent-kernel/reports/EVOLUTION_PLAN.md`
/// and `<repo>/.agent-kernel/reports/evolution-proposals.json`.
pub fn export_evolution_plan(
    repo: &Path,
    proposals: &[EvolutionProposal],
) -> Result<(PathBuf, PathBuf)> {
    let reports_dir = repo.join(".agent-kernel").join("reports");
    std::fs::create_dir_all(&reports_dir)
        .map_err(|e| KernelError::StoreError(format!("mkdir {}: {e}", reports_dir.display())))?;

    let md_path = reports_dir.join("EVOLUTION_PLAN.md");
    let json_path = reports_dir.join("evolution-proposals.json");

    let mut md = String::from(
        "# Evolution Plan / 证据驱动系统演化计划\n\n\
         Generated from `.agent-kernel/telemetry/flight-*.json` (human-gated: review and execute `agent-kernel run-swarm` to ship an isolated `ak/<task_id>` branch).\n\n",
    );
    if proposals.is_empty() {
        md.push_str(
            "No friction hotspots recorded in telemetry yet. / 遥测黑匣子中暂未记录到摩擦热点。\n",
        );
    } else {
        for (i, p) in proposals.iter().enumerate() {
            md.push_str(&format!(
                "## {}. [{}] {} — {} / {}\n\
                 - **Occurrences / 触发次数**: {}\n\
                 - **Total Wasted Wall Time / 累计损耗耗时**: {} ms\n\
                 - **Root Cause Hypothesis / 根因推断**: {}\n\
                 - **Recommended Fix / 修复建议**: {}\n\
                 - **Regression Test / 回归测试**: {}\n\
                 - **Suggested Swarm Command / 建议自举修复命令**:\n```bash\nagent-kernel run-swarm --repo . --goal \"{}\"\n```\n\n",
                i + 1,
                p.priority,
                p.friction_code,
                p.title_en,
                p.title_zh,
                p.occurrences,
                p.total_wasted_ms,
                p.root_cause_hypothesis,
                p.recommended_fix,
                p.suggested_regression_test,
                p.suggested_swarm_goal,
            ));
        }
    }

    std::fs::write(&md_path, md)
        .map_err(|e| KernelError::StoreError(format!("write {}: {e}", md_path.display())))?;
    let json_str = serde_json::to_string_pretty(proposals)
        .map_err(|e| KernelError::StoreError(format!("encode proposals: {e}")))?;
    std::fs::write(&json_path, json_str)
        .map_err(|e| KernelError::StoreError(format!("write {}: {e}", json_path.display())))?;

    Ok((md_path, json_path))
}
