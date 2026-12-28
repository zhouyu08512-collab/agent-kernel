use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use studio_seams::{ReviewFinding, ReviewSeverity};

pub const MIN_GROUNDING_QUOTE_NON_WS_CHARS: usize = 6;
pub const QUOTE_LINE_WINDOW: usize = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewMode {
    SinglePassInline,
    CrossVendorFullHead,
    SingleVendorIndependent,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedReviewBatch {
    pub accepted: Vec<ReviewFinding>,
    pub dropped_hallucinations: Vec<String>,
    pub mode: ReviewMode,
    pub same_vendor_advisory: bool,
    pub advisory_stamp: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReviewGateError {
    SameVendorReviewNotHeterogeneous {
        author_vendor: String,
        reviewer_vendor: String,
    },
    NonMonotonicConvergence {
        prev_blockers: usize,
        curr_blockers: usize,
    },
    DeletedExportWithoutAllowlist(Vec<String>),
}

pub fn select_review_mode(changed_prod_lines: usize, touches_security_or_seam: bool) -> ReviewMode {
    if changed_prod_lines <= 100 && !touches_security_or_seam {
        ReviewMode::SinglePassInline
    } else {
        ReviewMode::CrossVendorFullHead
    }
}

pub fn select_review_mode_with_options(
    changed_prod_lines: usize,
    touches_security_or_seam: bool,
    allow_same_vendor_advisory: bool,
    same_vendor: bool,
) -> ReviewMode {
    if allow_same_vendor_advisory && same_vendor {
        ReviewMode::SingleVendorIndependent
    } else {
        select_review_mode(changed_prod_lines, touches_security_or_seam)
    }
}

pub fn verify_findings_against_disk(
    repo_root: &Path,
    author_vendor: &str,
    mode: ReviewMode,
    findings: &[ReviewFinding],
) -> Result<VerifiedReviewBatch, ReviewGateError> {
    verify_findings_against_disk_with_options(
        repo_root,
        author_vendor,
        mode,
        findings,
        mode == ReviewMode::SingleVendorIndependent,
    )
}

pub fn verify_findings_against_disk_with_options(
    repo_root: &Path,
    author_vendor: &str,
    mode: ReviewMode,
    findings: &[ReviewFinding],
    allow_same_vendor_advisory: bool,
) -> Result<VerifiedReviewBatch, ReviewGateError> {
    let mut accepted = Vec::new();
    let mut dropped_hallucinations = Vec::new();
    let mut effective_mode = mode;
    let mut same_vendor_advisory = mode == ReviewMode::SingleVendorIndependent;

    for f in findings {
        let is_same_vendor = f.reviewer_vendor.eq_ignore_ascii_case(author_vendor);
        if is_same_vendor && mode == ReviewMode::CrossVendorFullHead {
            if allow_same_vendor_advisory {
                effective_mode = ReviewMode::SingleVendorIndependent;
                same_vendor_advisory = true;
            } else {
                return Err(ReviewGateError::SameVendorReviewNotHeterogeneous {
                    author_vendor: author_vendor.to_string(),
                    reviewer_vendor: f.reviewer_vendor.clone(),
                });
            }
        } else if is_same_vendor && mode == ReviewMode::SingleVendorIndependent {
            same_vendor_advisory = true;
        }

        if quote_matches_disk_within_window(
            repo_root,
            &f.file_path,
            f.line_number,
            &f.quoted_source_line,
        ) {
            accepted.push(f.clone());
        } else {
            dropped_hallucinations.push(f.finding_id.clone());
        }
    }

    let advisory_stamp = same_vendor_advisory.then(|| {
        format!(
            "same_vendor_advisory:{}",
            author_vendor.trim().to_ascii_lowercase()
        )
    });

    Ok(VerifiedReviewBatch {
        accepted,
        dropped_hallucinations,
        mode: effective_mode,
        same_vendor_advisory,
        advisory_stamp,
    })
}

fn non_ws_len(s: &str) -> usize {
    s.chars().filter(|c| !c.is_whitespace()).count()
}

fn quote_matches_line(line: &str, needle: &str) -> bool {
    let needle_nws = non_ws_len(needle);
    // Security invariant: punctuation-only quotes like "}" or ";" never ground a finding.
    if needle_nws == 0 || !needle.chars().any(char::is_alphanumeric) {
        return false;
    }
    let trimmed_line = line.trim();
    if needle_nws >= MIN_GROUNDING_QUOTE_NON_WS_CHARS {
        trimmed_line.contains(needle)
    } else {
        non_ws_len(trimmed_line) < MIN_GROUNDING_QUOTE_NON_WS_CHARS && trimmed_line == needle
    }
}

pub fn quote_matches_disk_within_window(
    repo_root: &Path,
    rel_path: &str,
    line_number: usize,
    quoted_source_line: &str,
) -> bool {
    if line_number == 0 || quoted_source_line.trim().is_empty() || rel_path.contains("..") {
        return false;
    }
    let full = repo_root.join(rel_path);
    let Ok(text) = fs::read_to_string(full) else {
        return false;
    };
    quote_matches_text_window(&text, line_number, quoted_source_line)
}

pub fn assert_monotonic_convergence(
    prev_findings: &[ReviewFinding],
    curr_findings: &[ReviewFinding],
) -> Result<(), ReviewGateError> {
    let count_blocking = |xs: &[ReviewFinding]| {
        xs.iter()
            .filter(|f| matches!(f.severity, ReviewSeverity::Blocker | ReviewSeverity::Major))
            .count()
    };
    let prev_blockers = count_blocking(prev_findings);
    let curr_blockers = count_blocking(curr_findings);
    if curr_blockers > prev_blockers {
        return Err(ReviewGateError::NonMonotonicConvergence {
            prev_blockers,
            curr_blockers,
        });
    }
    Ok(())
}

pub fn extract_rust_public_exports(source: &str) -> BTreeSet<String> {
    let mut exports = BTreeSet::new();
    for line in source.lines() {
        let trimmed = line.trim();
        for kw in [
            "pub fn ",
            "pub struct ",
            "pub enum ",
            "pub trait ",
            "pub const ",
            "pub type ",
        ] {
            if let Some(rest) = trimmed.strip_prefix(kw) {
                let ident: String = rest
                    .chars()
                    .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                    .collect();
                if !ident.is_empty() {
                    exports.insert(ident);
                }
            }
        }
    }
    exports
}

pub fn check_deleted_exports(
    old_source: &str,
    new_source: &str,
    approved_removals: &BTreeSet<String>,
) -> Result<(), ReviewGateError> {
    let old_exports = extract_rust_public_exports(old_source);
    let new_exports = extract_rust_public_exports(new_source);
    let unexpected: Vec<String> = old_exports
        .difference(&new_exports)
        .filter(|sym| !approved_removals.contains(*sym))
        .cloned()
        .collect();
    if !unexpected.is_empty() {
        return Err(ReviewGateError::DeletedExportWithoutAllowlist(unexpected));
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewVerdict {
    Pass,
    Fail,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct LockedVerdict {
    pub verdict: ReviewVerdict,
    pub score: f64,
    pub blockers: usize,
    pub majors: usize,
    pub reasons: Vec<String>,
}

pub fn vendor_of_provider(provider: &str) -> Option<&'static str> {
    match provider {
        "codex_app_server" => Some("openai"),
        "claude_stream_json" => Some("anthropic"),
        "gemini_cli" | "antigravity_acp" => Some("google"),
        _ => None,
    }
}

// Security invariant: Antigravity offers models of several vendors, so the channel says nothing about who wrote or reviews the code; the model name does. A name that matches none, or more than one, is unknown and never counts as "another vendor".
pub fn vendor_of_model(provider: &str, model_id: &str) -> Option<&'static str> {
    if provider != "antigravity_acp" {
        return vendor_of_provider(provider);
    }
    let name = model_id.to_ascii_lowercase();
    let mut words = name.split(|c: char| !c.is_ascii_alphabetic());
    let mut found = None;
    for word in words.by_ref() {
        let vendor = match word {
            "gemini" => "google",
            "claude" | "sonnet" | "opus" | "haiku" => "anthropic",
            "gpt" | "codex" | "openai" => "openai",
            _ => continue,
        };
        if found.is_some_and(|f| f != vendor) {
            return None;
        }
        found = Some(vendor);
    }
    found
}

pub fn normalize_vendor(raw: &str) -> Option<&'static str> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "openai" | "codex" | "gpt" => Some("openai"),
        "anthropic" | "claude" => Some("anthropic"),
        "google" | "gemini" | "antigravity" => Some("google"),
        _ => None,
    }
}

pub fn quote_matches_text_window(text: &str, line_number: usize, quoted_source_line: &str) -> bool {
    let needle = quoted_source_line.trim();
    if line_number == 0 || needle.is_empty() {
        return false;
    }
    let lines: Vec<&str> = text.lines().collect();
    if lines.is_empty() || line_number > lines.len() {
        return false;
    }
    let idx = line_number - 1;
    let start_idx = idx.saturating_sub(QUOTE_LINE_WINDOW);
    let end_idx = idx.saturating_add(QUOTE_LINE_WINDOW).min(lines.len() - 1);
    lines[start_idx..=end_idx]
        .iter()
        .any(|line| quote_matches_line(line, needle))
}

pub fn verify_findings_against_sources(
    sources: &std::collections::BTreeMap<String, String>,
    findings: &[ReviewFinding],
) -> (Vec<ReviewFinding>, Vec<String>) {
    let mut accepted = Vec::new();
    let mut dropped = Vec::new();
    for f in findings {
        let hit = sources.get(&f.file_path).is_some_and(|text| {
            quote_matches_text_window(text, f.line_number, &f.quoted_source_line)
        });
        if hit {
            accepted.push(f.clone());
        } else {
            dropped.push(f.finding_id.clone());
        }
    }
    (accepted, dropped)
}

fn parse_severity(raw: &str) -> Option<ReviewSeverity> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "blocker" | "p0" | "p0_blocking" | "critical" => Some(ReviewSeverity::Blocker),
        "major" | "p1" | "high" => Some(ReviewSeverity::Major),
        "minor" | "p2" | "medium" => Some(ReviewSeverity::Minor),
        "nit" | "p3" | "low" | "info" => Some(ReviewSeverity::Nit),
        _ => None,
    }
}

fn extract_json_array(text: &str) -> Option<&str> {
    let start = text.find('[')?;
    let end = text.rfind(']')?;
    (end > start).then(|| &text[start..=end])
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ParsedReview {
    pub findings: Vec<ReviewFinding>,
    pub malformed: usize,
    pub parse_failed: bool,
}

pub fn parse_reviewer_output(text: &str, reviewer_vendor: &str) -> ParsedReview {
    let Some(raw) = extract_json_array(text) else {
        return ParsedReview {
            parse_failed: true,
            ..ParsedReview::default()
        };
    };
    let Ok(serde_json::Value::Array(items)) = serde_json::from_str::<serde_json::Value>(raw) else {
        return ParsedReview {
            parse_failed: true,
            ..ParsedReview::default()
        };
    };
    let mut out = ParsedReview::default();
    for (i, item) in items.iter().enumerate() {
        // Security invariant: only the declared fields are read; the reviewer cannot set its own vendor or id.
        let file_path = item
            .get("file")
            .or_else(|| item.get("file_path"))
            .and_then(|v| v.as_str());
        let line = item
            .get("line")
            .or_else(|| item.get("line_number"))
            .and_then(|v| v.as_u64());
        let quote = item
            .get("quote")
            .or_else(|| item.get("quoted_source_line"))
            .and_then(|v| v.as_str());
        let severity = item
            .get("severity")
            .and_then(|v| v.as_str())
            .and_then(parse_severity);
        let message = item
            .get("message")
            .and_then(|v| v.as_str())
            .unwrap_or_default();
        match (file_path, line, quote, severity) {
            (Some(f), Some(l), Some(q), Some(s)) if !f.contains("..") && !f.starts_with('/') => {
                out.findings.push(ReviewFinding {
                    finding_id: format!("f{}", i + 1),
                    reviewer_vendor: reviewer_vendor.to_string(),
                    file_path: f.trim_start_matches("./").to_string(),
                    line_number: l as usize,
                    quoted_source_line: q.to_string(),
                    severity: s,
                    message: message.chars().take(2000).collect(),
                });
            }
            _ => out.malformed += 1,
        }
    }
    out
}

pub fn lock_verdict(accepted: &[ReviewFinding], gate_failures: &[String]) -> LockedVerdict {
    let blockers = accepted
        .iter()
        .filter(|f| f.severity == ReviewSeverity::Blocker)
        .count();
    let majors = accepted
        .iter()
        .filter(|f| f.severity == ReviewSeverity::Major)
        .count();
    let minors = accepted
        .iter()
        .filter(|f| f.severity == ReviewSeverity::Minor)
        .count();
    let mut score = 1.0 - 0.15 * majors as f64 - 0.03 * minors as f64;
    let mut reasons = gate_failures.to_vec();
    if blockers > 0 {
        reasons.push(format!("blockers:{blockers}"));
    }
    // Security invariant: any blocker or failed gate caps the score at 0.50 and forces fail.
    let verdict = if reasons.is_empty() && majors == 0 {
        ReviewVerdict::Pass
    } else {
        if majors > 0 && reasons.is_empty() {
            reasons.push(format!("majors:{majors}"));
        }
        score = score.min(0.5);
        ReviewVerdict::Fail
    };
    LockedVerdict {
        verdict,
        score: (score.clamp(0.0, 1.0) * 100.0).round() / 100.0,
        blockers,
        majors,
        reasons,
    }
}
