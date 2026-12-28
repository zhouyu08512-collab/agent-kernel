use crate::capture_broker::SafeFrame;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use studio_glacier::egress_client::{decode_base64, sha256_hex};

pub const EVENTS_FILE: &str = "events.jsonl";
pub const CHAIN_FILE: &str = "chain.json";
pub const TIMELINE_FILE: &str = "timeline.html";
const FRAMES_DIR: &str = "frames";
const CHAIN_SCHEMA: &str = "studio-hyperdive-evidence/v1";

pub trait LoopRecorder {
    fn frame(&mut self, phase: &str, frame: &SafeFrame, at_ms: u64) -> Result<(), String>;
    fn event(&mut self, kind: &str, data: Value, at_ms: u64) -> Result<(), String>;
}

#[derive(Debug, Default, Clone, Copy)]
pub struct NoEvidence;

impl LoopRecorder for NoEvidence {
    fn frame(&mut self, _phase: &str, _frame: &SafeFrame, _at_ms: u64) -> Result<(), String> {
        Ok(())
    }
    fn event(&mut self, _kind: &str, _data: Value, _at_ms: u64) -> Result<(), String> {
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Entry {
    seq: u64,
    at_ms: u64,
    kind: String,
    data: Value,
    prev: String,
    sha256: String,
}

impl Entry {
    fn digest(&self) -> Result<String, String> {
        serde_json::to_string(&(self.seq, self.at_ms, &self.kind, &self.data, &self.prev))
            .map(|s| sha256_hex(s.as_bytes()))
            .map_err(|e| format!("evidence_serialize:{e}"))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Chain {
    schema: String,
    events: u64,
    frames: u64,
    head_sha256: String,
}

#[derive(Debug)]
pub struct EvidenceLog {
    dir: PathBuf,
    file: File,
    entries: Vec<Entry>,
    frames: u64,
}

fn write_private(path: &Path, bytes: &[u8]) -> Result<(), String> {
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .and_then(|mut f| f.write_all(bytes))
        .map_err(|e| format!("evidence_write:{}", e.kind()))
}

// Security invariant: frames arrive already masked; the folder is owner-only and every file is create-new, so a run can never overwrite an earlier run's evidence.
impl EvidenceLog {
    pub fn create(dir: &Path) -> Result<Self, String> {
        let frames = dir.join(FRAMES_DIR);
        fs::create_dir_all(dir).map_err(|e| format!("evidence_dir:{}", e.kind()))?;
        fs::create_dir(&frames).map_err(|e| format!("evidence_dir:{}", e.kind()))?;
        for d in [dir, &frames] {
            fs::set_permissions(d, fs::Permissions::from_mode(0o700))
                .map_err(|e| format!("evidence_dir:{}", e.kind()))?;
        }
        let file = OpenOptions::new()
            .append(true)
            .create_new(true)
            .mode(0o600)
            .open(dir.join(EVENTS_FILE))
            .map_err(|e| format!("evidence_write:{}", e.kind()))?;
        Ok(Self {
            dir: dir.to_path_buf(),
            file,
            entries: Vec::new(),
            frames: 0,
        })
    }

    pub fn finish(self) -> Result<(), String> {
        let chain = Chain {
            schema: CHAIN_SCHEMA.to_string(),
            events: self.entries.len() as u64,
            frames: self.frames,
            head_sha256: self
                .entries
                .last()
                .map(|e| e.sha256.clone())
                .unwrap_or_default(),
        };
        self.file
            .sync_all()
            .map_err(|e| format!("evidence_write:{}", e.kind()))?;
        let raw = serde_json::to_vec_pretty(&chain).map_err(|e| format!("evidence:{e}"))?;
        write_private(&self.dir.join(CHAIN_FILE), &raw)?;
        write_private(
            &self.dir.join(TIMELINE_FILE),
            timeline_html(&self.entries).as_bytes(),
        )
    }
}

impl LoopRecorder for EvidenceLog {
    fn frame(&mut self, phase: &str, frame: &SafeFrame, at_ms: u64) -> Result<(), String> {
        let b64 = frame
            .jpeg_base64
            .as_deref()
            .ok_or("evidence_frame_missing")?;
        let bytes = decode_base64(b64).ok_or("evidence_frame_unreadable")?;
        self.frames += 1;
        let file = format!("{FRAMES_DIR}/{:05}.jpg", self.frames);
        write_private(&self.dir.join(&file), &bytes)?;
        // The review filename points to the same bytes checked by the canonical frame manifest.
        fs::hard_link(
            self.dir.join(&file),
            self.dir.join(format!("view-{:03}.jpg", self.frames)),
        )
        .map_err(|e| format!("review_frame_link_failed:{e}"))?;
        self.event(
            "frame",
            json!({
                "phase": phase,
                "file": file,
                "sha256": sha256_hex(&bytes),
                "captured_us": (frame.frame_ts * 1e6).round() as i64,
                "width": frame.image_width,
                "height": frame.image_height,
                "masked_fields": frame.masked_count,
                "bounds":frame.window_bounds,
                "scale":frame.backing_scale,
                "clear":frame.mask_state == studio_seams::SecureMaskState::VerifiedClear,
            }),
            at_ms,
        )
    }

    fn event(&mut self, kind: &str, data: Value, at_ms: u64) -> Result<(), String> {
        let mut entry = Entry {
            seq: self.entries.len() as u64 + 1,
            at_ms,
            kind: kind.to_string(),
            data,
            prev: self
                .entries
                .last()
                .map(|e| e.sha256.clone())
                .unwrap_or_default(),
            sha256: String::new(),
        };
        entry.sha256 = entry.digest()?;
        let line = serde_json::to_string(&entry).map_err(|e| format!("evidence:{e}"))?;
        writeln!(self.file, "{line}").map_err(|e| format!("evidence_write:{}", e.kind()))?;
        self.entries.push(entry);
        Ok(())
    }
}

#[derive(Debug, Clone)]
pub struct SharedEvidence(Arc<Mutex<Option<EvidenceLog>>>);

impl SharedEvidence {
    pub fn new(log: EvidenceLog) -> Self {
        Self(Arc::new(Mutex::new(Some(log))))
    }

    // CONCURRENCY: the safety watch and the task can both try to close the record; the first one wins and later writes are refused.
    pub fn close(
        &self,
        reason: &str,
        unconfirmed_releases: usize,
        at_ms: u64,
    ) -> Result<(), String> {
        let taken = self.0.lock().unwrap_or_else(PoisonError::into_inner).take();
        let Some(mut log) = taken else {
            return Ok(());
        };
        let count = |kind: &str, want: Option<&str>| {
            log.entries
                .iter()
                .filter(|e| e.kind == kind && want.is_none_or(|k| e.data[k] == json!(true)))
                .count()
        };
        let end = json!({
            "reason": reason,
            "dispatched_steps": count("dispatched", None),
            "verified_steps": count("effective", None),
            "unconfirmed_releases": unconfirmed_releases,
        });
        log.event("end", end, at_ms)?;
        log.finish()
    }

    fn with(
        &self,
        write: impl FnOnce(&mut EvidenceLog) -> Result<(), String>,
    ) -> Result<(), String> {
        match self
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_mut()
        {
            Some(log) => write(log),
            None => Err("aborted:evidence_closed".to_string()),
        }
    }
}

impl LoopRecorder for SharedEvidence {
    fn frame(&mut self, phase: &str, frame: &SafeFrame, at_ms: u64) -> Result<(), String> {
        self.with(|log| log.frame(phase, frame, at_ms))
    }
    fn event(&mut self, kind: &str, data: Value, at_ms: u64) -> Result<(), String> {
        self.with(|log| log.event(kind, data, at_ms))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AuditReport {
    pub foreground_verified: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub observed_window: Option<crate::desktop_entry::WindowBinding>,
    pub ok: bool,
    pub events: u64,
    pub frames: u64,
    pub dispatched_steps: u64,
    pub verified_steps: u64,
    pub unconfirmed_releases: u64,
    pub finished: bool,
    pub problems: Vec<String>,
}

// Allow a transition frame, then expire the causal link even if no more input was sent.
pub(crate) fn recent_effect(source_round: u64, checked_at: u64, round: u64, now: u64) -> bool {
    source_round > 0
        && matches!(round.checked_sub(source_round), Some(1..=2))
        && matches!(now.checked_sub(checked_at), Some(0..=15_000))
}

fn is_frame_name(name: &str, number: u64) -> bool {
    name == format!("{FRAMES_DIR}/{number:05}.jpg")
}

// RATIONALE: the audit trusts nothing the run says about itself; it recomputes every hash, re-counts every step and lists each contradiction instead of stopping at the first.
pub fn audit(dir: &Path) -> Result<AuditReport, String> {
    let raw = fs::read_to_string(dir.join(EVENTS_FILE)).map_err(|_| "evidence_events_missing")?;
    let mut problems = Vec::new();
    use crate::desktop_entry::WindowBinding;
    let mut entry: Option<WindowBinding> = None;
    let mut stream_matches = false;
    let mut opened_only = false;
    let mut requires_creation_review = false;
    let mut entry_checked = false;
    let mut entry_invalid = false;
    let mut decision_seen = false;
    let mut last_rebound = None;
    let mut prev = String::new();
    let (mut events, mut frames, mut dispatched, mut verified, mut releases) = (0, 0, 0, 0, 0);
    let mut last_at = 0u64;
    let mut last_capture = i64::MIN;
    let mut steps: BTreeSet<String> = BTreeSet::new();
    let mut checked: BTreeSet<String> = BTreeSet::new();
    let mut visible = BTreeMap::new();
    let mut decision_round = 0;
    let mut observed_image = None;
    let mut late_decision = None;
    let mut rechecked = false;
    let mut partial_milestone = false;
    let mut batch_round = 0;
    let mut batch_effect = false;
    let mut confirmed_frame: Option<(Value, u64, u64)> = None;
    let mut complete_decision = false;
    let mut completed = false;
    let mut last_observe = None;
    let mut source_time = None;
    let mut effect_round = None;
    let mut review = None;
    let mut end: Option<Value> = None;
    for line in raw.lines() {
        events += 1;
        let Ok(e) = serde_json::from_str::<Entry>(line) else {
            problems.push(format!("event_{events}_unreadable"));
            break;
        };
        if e.seq != events || e.prev != prev || e.digest().as_deref() != Ok(e.sha256.as_str()) {
            problems.push(format!("event_{events}_chain_broken"));
        }
        if e.at_ms < last_at {
            problems.push(format!("event_{events}_time_went_back"));
        }
        if end.is_some() {
            problems.push(format!("event_{events}_after_end"));
        }
        last_at = e.at_ms;
        prev = e.sha256;
        let id = e.data["step"].as_str().unwrap_or_default().to_string();
        if entry_checked && !matches!(e.kind.as_str(), "privacy_scan_summary" | "end") {
            problems.push("events_after_entry_check".into());
        }
        match e.kind.as_str() {
            "desktop_entry" => {
                requires_creation_review |= e.data["requires_creation_review"] == true;
                if entry.is_some() || frames > 0 || decision_seen || stream_matches {
                    entry_invalid = true;
                }
                if matches!(
                    e.data["input"].as_str(),
                    Some("dock_click" | "spotlight_keyboard" | "foreground_reuse")
                ) {
                    entry = WindowBinding::verified(&e.data);
                    opened_only = e.data["open_only"]
                        .as_str()
                        .zip(e.data["application"].as_str())
                        .is_some_and(|(goal, id)| crate::desktop_entry::only_open(goal, id));
                } else {
                    entry_invalid = true;
                }
            }
            "stream_started" => {
                if stream_matches || frames > 0 {
                    entry_invalid = true;
                }
                stream_matches = entry.as_ref().is_some_and(|w| w.matches_stream(&e.data));
            }
            "window_rebound" => {
                last_rebound = Some(dispatched);
                entry_invalid = true;
            }
            "entry_verified" => {
                entry_checked = true;
                if entry_invalid
                    || !opened_only
                    || !stream_matches
                    || dispatched != 0
                    || decision_seen
                    || frames != 1
                    || entry.is_none()
                    || entry != WindowBinding::verified(&e.data["owner"])
                    || !observed_image.as_ref().is_some_and(|frame: &Value| {
                        frame["captured_us"].as_i64().is_some_and(|t| t > 0)
                            && frame["captured_us"] == e.data["captured_us"]
                            && frame["width"].as_u64().is_some_and(|w| w > 0)
                            && frame["height"].as_u64().is_some_and(|h| h > 0)
                            && (frame["clear"] == true
                                || frame["masked_fields"].as_u64().is_some_and(|m| m > 0))
                    })
                {
                    problems.push("unverified_foreground_entry".into());
                }
            }
            "frame" => {
                if !stream_matches {
                    entry_invalid = true;
                }
                frames += 1;
                let name = e.data["file"].as_str().unwrap_or_default();
                let at = e.data["captured_us"].as_i64().unwrap_or(i64::MIN);
                if e.data["phase"] == "observe" {
                    last_observe = Some(at);
                    observed_image = Some(e.data.clone());
                } else if e.data["phase"] == "completion_check" {
                    rechecked = late_decision == Some(events - 1)
                        && observed_image.as_ref().is_some_and(|o| {
                            o["masked_fields"] == 0
                                && e.data["masked_fields"] == 0
                                && o["sha256"] == e.data["sha256"]
                                && o["width"] == e.data["width"]
                                && o["height"] == e.data["height"]
                                && o["captured_us"].as_i64().is_some_and(|t| t < at)
                        });
                }
                let intact = is_frame_name(name, frames)
                    && fs::read(dir.join(name))
                        .is_ok_and(|b| Some(sha256_hex(&b).as_str()) == e.data["sha256"].as_str());
                if !intact {
                    problems.push(format!("frame_{frames}_missing_or_changed"));
                }
                if at <= last_capture {
                    problems.push(format!("frame_{frames}_reused_or_out_of_order"));
                } else {
                    last_capture = at;
                }
            }
            "decision" => {
                decision_seen = true;
                effect_round = None;
                decision_round = e.data["round"].as_u64().unwrap_or_default();
                complete_decision = e.data["status"] == "done"
                    && e.data["planned_actions"] == 0
                    && e.data["milestone"]
                        .as_str()
                        .is_some_and(|s| !s.trim().is_empty());
                rechecked = false;
                late_decision = (e.data["status"] == "done"
                    && e.data["answer_ms"]
                        .as_u64()
                        .zip(e.data["max_turn_age_ms"].as_u64())
                        .is_some_and(|(age, limit)| age > limit))
                .then_some(events);
                partial_milestone = e.data["milestone"]
                    .as_str()
                    .is_some_and(|s| s.trim().starts_with("step|"));
            }
            "user_yield" | "interrupted" | "plan_discarded" => {
                entry_invalid = true;
                visible.clear();
                source_time = None;
                effect_round = None;
                batch_effect = false;
                confirmed_frame = None;
            }
            "dispatched" => {
                if batch_round != decision_round {
                    visible.clear();
                    batch_effect = false;
                    confirmed_frame = None;
                    batch_round = decision_round;
                    source_time = last_observe;
                }
                dispatched += 1;
                if id.is_empty() || !steps.insert(id) {
                    problems.push(format!("event_{events}_step_repeated"));
                }
            }
            "checked" => {
                if !steps.contains(&id) || !checked.insert(id) {
                    problems.push(format!("event_{events}_check_without_step"));
                } else if e.data["screen_changed"] == true && e.data["target_changed"] == true {
                    visible.insert(
                        e.data["step"].as_str().unwrap_or_default().to_string(),
                        (batch_round, e.at_ms),
                    );
                }
            }
            "effective" => {
                let effect = visible.remove(&id);
                if !effect
                    .is_some_and(|(from, at)| recent_effect(from, at, decision_round, e.at_ms))
                    || e.data["round"].as_u64() != Some(decision_round)
                    || e.data["proof"].as_str().is_none_or(|s| s.trim().is_empty())
                {
                    problems.push(format!("event_{events}_effect_without_target"));
                } else {
                    verified += 1;
                    batch_effect = true;
                    effect_round = Some(decision_round);
                    confirmed_frame = observed_image
                        .clone()
                        .zip(effect)
                        .map(|(obs, (from, at))| (obs, from, at));
                }
            }
            "goal_review" => {
                if partial_milestone
                    || effect_round != Some(decision_round)
                    || !batch_effect
                    || review.is_some()
                    || e.data["round"].as_u64() != Some(decision_round)
                    || source_time.is_none()
                    || source_time >= last_observe
                    || e.data["before_us"].as_i64() != source_time
                    || e.data["after_us"].as_i64() != last_observe
                    || e.data["proof"]
                        .as_str()
                        .is_none_or(|p| p.trim().is_empty() || p.len() > 1024)
                {
                    problems.push("invalid_goal_review".to_owned());
                }
                review = Some((events, e.data["proof"].clone()));
            }
            "completed" => {
                if requires_creation_review && (e.data["reviewed"] != true || review.is_none()) {
                    problems.push("creation_without_review".into());
                }
                if last_rebound == Some(dispatched) && entry.is_some() {
                    problems.push("completion_only_changed_application".into());
                }
                let same_verified_result = confirmed_frame
                    .as_ref()
                    .zip(observed_image.as_ref())
                    .is_some_and(|((old, from, at), new)| {
                        recent_effect(*from, *at, decision_round, e.at_ms)
                            && old["clear"] == true
                            && new["clear"] == true
                            && old["masked_fields"] == 0
                            && new["masked_fields"] == 0
                            && !old["bounds"].is_null()
                            && ["sha256", "bounds", "scale", "width", "height"]
                                .iter()
                                .all(|&k| old[k] == new[k])
                            && old["captured_us"]
                                .as_i64()
                                .zip(new["captured_us"].as_i64())
                                .is_some_and(|(a, b)| a < b)
                    });
                if (e.data["same_verified_result"] == true) != same_verified_result
                    || (effect_round != Some(decision_round) && !same_verified_result)
                    || (e.data["reviewed"] != true && !complete_decision)
                    || e.data["round"].as_u64() != Some(decision_round)
                {
                    problems.push("completion_without_current_result".to_owned());
                }
                if (late_decision.is_some() || e.data["rechecked"] == true)
                    && (!rechecked
                        || e.data["rechecked"] != true
                        || (effect_round != Some(decision_round) && !same_verified_result)
                        || e.data["round"].as_u64() != Some(decision_round))
                {
                    problems.push("completion_without_fresh_recheck".into());
                }
                if (e.data["reviewed"] == true || review.is_some())
                    && (review.take() != Some((events - 1, e.data["proof"].clone()))
                        || e.data["round"].as_u64() != Some(decision_round)
                        || e.data["reviewed"] != true)
                {
                    problems.push("review_disagrees_with_completion".to_owned());
                }
                if completed
                    || partial_milestone
                    || !batch_effect
                    || verified == 0
                    || e.data["proof"].as_str().is_none_or(|v| v.trim().is_empty())
                {
                    problems.push("completion_without_effect".into());
                }
                completed = true;
            }
            "end" => {
                releases = e.data["unconfirmed_releases"].as_u64().unwrap_or(u64::MAX);
                end = Some(e.data);
            }
            _ => {}
        }
    }
    if review.is_some() {
        problems.push("orphan_goal_review".into());
    }
    match &end {
        None => problems.push("run_not_finished".to_string()),
        Some(d) => {
            if (d["reason"] == "foreground_verified") != entry_checked
                || (entry_checked && (dispatched != 0 || verified != 0 || completed))
            {
                problems.push("entry_state_differs".into());
            }
            if (d["reason"] == "done_with_observation") != completed {
                problems.push("completion_state_differs".into());
            }
            if d["dispatched_steps"].as_u64() != Some(dispatched)
                || d["verified_steps"].as_u64() != Some(verified)
            {
                problems.push("claimed_counts_differ".to_string());
            }
        }
    }
    if releases > 0 {
        problems.push("unconfirmed_releases".to_string());
    }
    let chain: Option<Chain> = fs::read(dir.join(CHAIN_FILE))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok());
    let want = Chain {
        schema: CHAIN_SCHEMA.to_string(),
        events,
        frames,
        head_sha256: prev,
    };
    if chain.as_ref() != Some(&want) {
        problems.push("chain_file_differs".to_string());
    }
    let on_disk = fs::read_dir(dir.join(FRAMES_DIR)).map_or(0, |d| d.count() as u64);
    if on_disk != frames {
        problems.push("frame_files_differ".to_string());
    }
    Ok(AuditReport {
        foreground_verified: entry_checked && problems.is_empty(),
        observed_window: if !entry_invalid
            && stream_matches
            && problems.is_empty()
            && observed_image.is_some()
        {
            entry
        } else {
            None
        },
        ok: problems.is_empty(),
        events,
        frames,
        dispatched_steps: dispatched,
        verified_steps: verified,
        unconfirmed_releases: releases,
        finished: end.is_some(),
        problems,
    })
}

fn escape(raw: &str) -> String {
    raw.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn describe(e: &Entry) -> String {
    let text = |key: &str| escape(e.data[key].as_str().unwrap_or_default());
    match e.kind.as_str() {
        "start" => format!("开始：{}", text("goal")),
        "decision" => format!(
            "看到：{}<br>进度：{}",
            text("observation"),
            text("progress")
        ),
        "user_yield" => "暂让键鼠，等待原窗口".into(),
        "user_return" => "原窗口恢复，重新观察".into(),
        "plan_discarded" => "人工操作或焦点变化，旧计划作废".into(),
        "expired" => "原图已过期，本轮未执行".into(),
        "same_visual_input" => "已重新取图，窗口归属与整张画面一致，重新核对单次点击".into(),
        "dispatched" => format!("已操作：{}", escape(&e.data["action"].to_string())),
        "effective" => format!("已核对效果 · {}", text("proof")),
        "completed" => format!("目标结果 · {}", text("proof")),
        "checked" if e.data["screen_changed"] == json!(true) => "复看：画面有变化".to_string(),
        "checked" => "复看：画面没有变化，不算核实".to_string(),
        "end" => format!(
            "结束：{}；操作 {} 步，核实 {} 步",
            text("reason"),
            e.data["dispatched_steps"],
            e.data["verified_steps"]
        ),
        _ => escape(&e.kind),
    }
}

// Security invariant: the page has no script and forbids every remote load, because the observations it shows were written by a model reading untrusted screens.
fn timeline_html(entries: &[Entry]) -> String {
    let start = entries.first().map_or(0, |e| e.at_ms);
    let mut rows = String::new();
    for e in entries {
        let secs = e.at_ms.saturating_sub(start) as f64 / 1000.0;
        let body = match e.data["file"].as_str().filter(|_| e.kind == "frame") {
            Some(file) => format!(
                "<img src=\"{}\" alt=\"第 {} 条记录的窗口画面\" loading=\"lazy\">",
                escape(file),
                e.seq
            ),
            None => describe(e),
        };
        rows.push_str(&format!(
            "<li><time>{secs:.1} 秒</time><div>{body}</div></li>\n"
        ));
    }
    format!(
        "<!doctype html>\n<html lang=\"zh-CN\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width\"><meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; img-src 'self' file:; style-src 'nonce-timeline'\"><title>桌面任务记录</title><style nonce=\"timeline\">:root{{color-scheme:light dark}}body{{font:1rem/1.6 -apple-system,system-ui,sans-serif;max-width:60rem;margin:2rem auto;padding:0 1rem}}ol{{list-style:none;padding:0}}li{{display:grid;grid-template-columns:5rem 1fr;gap:1rem;padding:.75rem 0;border-top:1px solid color-mix(in srgb,currentColor 18%,transparent)}}img{{max-width:100%;height:auto}}</style></head><body><h1>桌面任务记录</h1><ol>\n{rows}</ol></body></html>\n"
    )
}
