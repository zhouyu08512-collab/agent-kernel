//! Local operation history. Only enum tags and measurements cross the UI boundary.
//! Never record request bodies, parameters, credentials, text or raw URLs.
use crate::studio_runtime::{now_epoch_ms, StudioAppState};
use axum::{
    extract::{DefaultBodyLimit, MatchedPath, Request, State},
    http::{HeaderMap, StatusCode},
    middleware::Next,
    response::{IntoResponse, Response},
    routing::post,
    Json, Router,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::VecDeque,
    fs::{self, OpenOptions},
    io::{self, BufRead, BufReader, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        mpsc::{sync_channel, SyncSender},
        Arc,
    },
    time::Instant,
};
use tokio::sync::oneshot;

const FILES: [&str; 3] = [
    "operations.jsonl",
    "operations.1.jsonl",
    "operations.2.jsonl",
];
const MAX_BYTES: u64 = 2 * 1024 * 1024;
const SNAPSHOT: &str = "latest-replay.html";
const DIVE: &str = "hyperdive-replay.html";
const OFF: &str = "disabled";
const ROUTE: &str = "/api/diagnostics/local";

#[derive(Deserialize, Serialize, Debug)]
#[serde(rename_all = "snake_case")]
enum Area {
    Studio,
    Settings,
    Composer,
    Voice,
    Desktop,
    Dialog,
    Sidebar,
    Chat,
    Inspector,
    Terminal,
    Preview,
}
#[derive(Deserialize, Serialize, Debug)]
#[serde(rename_all = "snake_case")]
enum Gesture {
    Opened,
    Click,
    DoubleClick,
    Context,
    Change,
    Submit,
    Drop,
    Drag,
    Shortcut,
    Confirm,
    Cancel,
    Scroll,
    Fault,
    RequestFailed,
    Closed,
    Transcribing,
    Recognized,
    FirstAudio,
    Submitted,
    SpeechEnd,
}
#[derive(Deserialize, Serialize, Debug)]
#[serde(rename_all = "snake_case")]
enum Control {
    Window,
    Button,
    Input,
    Select,
    Toggle,
    Link,
    Menu,
    Tab,
    Field,
    Other,
    DiveStart,
    DiveStop,
    DiveCheck,
    DiveGoal,
    DiveConfirm,
    DiveCancel,
    VoiceStart,
    Send,
    Settings,
    File,
}
#[derive(Deserialize, Serialize, Debug)]
#[serde(deny_unknown_fields)]
struct Ui {
    area: Area,
    gesture: Gesture,
    control: Control,
    ordinal: u16,
    interaction: u32,
    at: u64,
}
#[derive(Deserialize, Debug)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
enum Command {
    Record { events: Vec<Ui> },
    Status,
    Enable,
    Disable,
    Clear,
    Replay,
}
enum Message {
    Record(Value),
    Dive(PathBuf, Value),
    Manage(Command, oneshot::Sender<Value>),
}
#[derive(Debug)]
pub(crate) struct LocalLog {
    tx: SyncSender<Message>,
    lost: Arc<AtomicU64>,
}

fn prepare(dir: &Path) -> io::Result<()> {
    if !dir.try_exists()? {
        fs::DirBuilder::new().mode(0o700).create(dir)?;
    }
    let m = dir.symlink_metadata()?;
    if !m.is_dir() || m.permissions().mode() & 0o077 != 0 {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(())
}
fn private(path: &Path, write: bool) -> io::Result<fs::File> {
    let mut o = OpenOptions::new();
    o.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .mode(0o600);
    if write {
        o.append(true).create(true);
    } else {
        o.read(true);
    }
    let file = o.open(path)?;
    let m = file.metadata()?;
    if !m.is_file() || m.nlink() != 1 || m.permissions().mode() & 0o077 != 0 {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(file)
}
fn remove(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        r => r,
    }
}
fn append(dir: &Path, item: &Value, limit: u64) -> io::Result<()> {
    let dest = dir.join(FILES[0]);
    let mut bytes = serde_json::to_vec(item)?;
    bytes.push(b'\n');
    if bytes.len() as u64 > limit {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let mut f = private(&dest, true)?;
    if f.metadata()?.len() + bytes.len() as u64 > limit {
        drop(f);
        for names in FILES.windows(2).rev() {
            let path = dir.join(names[0]);
            if path.try_exists()? {
                fs::rename(path, dir.join(names[1]))?;
            }
        }
        f = private(&dest, true)?;
    }
    f.write_all(&bytes)
}
fn recent(dir: &Path) -> io::Result<Vec<Value>> {
    let mut rows = VecDeque::new();
    for file in FILES.iter().rev() {
        let path = dir.join(file);
        if !path.try_exists()? {
            continue;
        }
        let f = private(&path, false)?;
        if f.metadata()?.len() > MAX_BYTES {
            return Err(io::ErrorKind::InvalidData.into());
        }
        for line in BufReader::new(f).lines() {
            if let Ok(entry) = serde_json::from_str::<Value>(&line?) {
                if rows.len() == 500 {
                    rows.pop_front();
                }
                rows.push_back(entry);
            }
        }
    }
    Ok(rows.into())
}

fn safe_kind(s: &str) -> &'static str {
    match s {
        "click" => "click",
        "right_click" => "right_click",
        "double_click" => "double_click",
        "scroll" => "scroll",
        "drag" => "drag",
        "hotkey" => "hotkey",
        "key" => "key",
        "type_text" => "type_text",
        "open_app" => "open_app",
        _ => "other",
    }
}
fn cause(reason: &str) -> &'static str {
    if reason.contains("secure_mask_unverifiable") {
        match reason.rsplit(':').next().unwrap_or("") {
            "ax_scan_failed" => "ax_scan_failed",
            "ax_timeout" => "ax_timeout",
            "ax_tree_changed" => "ax_tree_changed",
            "secure_field_rect_missing" => "secure_field_rect_missing",
            "missing_ax" => "missing_ax",
            _ => "privacy_check",
        }
    } else if reason.contains("emergency_stop") || reason == "estop_engaged" {
        "stop"
    } else if reason == "foreground_verified" {
        "foreground_verified"
    } else if let Some(code) = reason
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .find_map(|part| match part {
            "type_text_action_must_have_non_empty_text" => {
                Some("type_text_action_must_have_non_empty_text")
            }
            "desktop_start_requires_studio_foreground" => {
                Some("desktop_start_requires_studio_foreground")
            }
            "desktop_entry_uncertain" => Some("desktop_entry_uncertain"),
            "desktop_entry_requires_single_open_app" => {
                Some("desktop_entry_requires_single_open_app")
            }
            "app_switch_interrupted" => Some("app_switch_interrupted"),
            "desktop_resume_target_changed" => Some("desktop_resume_target_changed"),
            "desktop_target_not_front" => Some("desktop_target_not_front"),
            "desktop_app_identity_unknown" => Some("desktop_app_identity_unknown"),
            "foreground_unverified" => Some("foreground_unverified"),
            "creation_not_verified" => Some("creation_not_verified"),
            "no_verified_operation_evidence" => Some("no_verified_operation_evidence"),
            _ => None,
        })
    {
        code
    } else if reason.contains("no_progress") {
        "no_progress"
    } else if reason.contains("focus_lost") {
        "focus_lost"
    } else if reason.contains("refused_done") {
        "completion_unverified"
    } else if reason.contains("vision_model") {
        "model_unconfirmed"
    } else if reason == "done_with_observation" {
        "done_with_observation"
    } else if reason.starts_with("visual_planner_blocked") {
        "blocked"
    } else {
        "unclassified"
    }
}
// RATIONALE: the entry event alone never proves completion of a request to open an app.
pub(crate) fn valid_window_receipt(w: &Value) -> bool {
    w["application"]
        .as_str()
        .is_some_and(studio_seams::task_guards::is_valid_bundle_id)
        && [
            ("pid", i32::MAX as u64),
            ("start_time_us", (1u64 << 53) - 1),
            ("window_id", u32::MAX as u64),
        ]
        .into_iter()
        .all(|(key, limit)| w[key].as_u64().is_some_and(|n| n > 0 && n <= limit))
}
pub(crate) fn foreground_receipt(payload: &Value) -> Option<bool> {
    let audit = &payload["evidence_audit"];
    let outcome = &payload["result"]["outcome"];
    let signed = audit["foreground_verified"] == true;
    let stopped = outcome["stop_reason"] == "foreground_verified";
    if !signed && !stopped {
        return None;
    }
    Some(
        payload["ok"] == true
            && signed
            && stopped
            && audit["ok"] == true
            && audit["finished"] == true
            && audit["frames"] == 1
            && audit["unconfirmed_releases"] == 0
            && valid_window_receipt(&audit["observed_window"])
            && outcome["completed"] == true
            && [
                &audit["dispatched_steps"],
                &audit["verified_steps"],
                &outcome["actions_dispatched"],
                &outcome["actions_verified"],
            ]
            .into_iter()
            .all(|n| n.as_u64() == Some(0)),
    )
}

fn scan_rows(value: &Value) -> Vec<Value> {
    value.as_array().into_iter().flatten().take(8).map(|s|{
        let stage = s["stage"].as_str().filter(|v|matches!(*v,"deadline"|"node"|"batch"|"role"|"subrole"|"children"|"bounds"|"shape")).unwrap_or("scan");
        json!({"stage":stage,"code":s["code"].as_i64(),"visited":s["visited"].as_u64(),"depth":s["depth"].as_u64(),
        "covered_groups":s["covered_groups"].as_u64(),"budget_ms":s["budget_ms"].as_u64(),"elapsed_ms":s["elapsed_ms"].as_u64(),"ok":s["ok"].as_bool()})
    }).collect()
}
// Project events onto a closed schema. Do not copy observations, typed text or deep links.
fn dive_rows(dir: &Path) -> io::Result<Vec<Value>> {
    let file = private(&dir.join("events.jsonl"), false)?;
    let size = file.metadata()?.len();
    let mut rows = VecDeque::new();
    use std::io::{Seek, SeekFrom};
    let mut reader = BufReader::new(file);
    if size > MAX_BYTES {
        reader.seek(SeekFrom::End(-(MAX_BYTES as i64)))?;
        reader.skip_until(b'\n')?;
    }
    for line in reader.lines() {
        let Ok(e) = serde_json::from_str::<Value>(&line?) else {
            continue;
        };
        let d = &e["data"];
        let tag = e["kind"].as_str().unwrap_or("");
        let data = match tag {
            "desktop_entry" => {
                json!({"input":d["input"].as_str().filter(|v|matches!(*v,"foreground_reuse"|"spotlight_keyboard"|"dock_click"))})
            }
            "entry_verified" => json!({"elapsed_ms":d["elapsed_ms"].as_u64()}),
            "completion_replan" => {
                json!({"round":d["round"].as_u64(),"attempt":d["attempt"].as_u64(),"cause":d["reason"].as_str().map(cause)})
            }
            "stream_started" | "planner_connected" | "user_yield" | "user_return"
            | "interrupted" | "window_rebound" | "completed" | "plan_discarded"
            | "privacy_resumed" => json!({}),
            "privacy_wait" => {
                json!({"reason":cause(&format!("secure_mask_unverifiable:{}",d["reason"].as_str().unwrap_or(""))),"retry":d["retry"].as_u64(),"delay_ms":d["delay_ms"].as_u64()})
            }
            "privacy_scan_summary" => json!({"scans":scan_rows(&d["scans"])}),
            "decision" | "expired" | "navigation_replan" | "viewport_reobserve" => {
                json!({"round":d["round"].as_u64(),"thread_turn":d["thread_turn"].as_u64(),"planner_ms":d["planner_ms"].as_u64(),"answer_ms":d["answer_ms"].as_u64(),"planned":d["planned_actions"].as_u64()})
            }
            "dispatched" => json!({"action":safe_kind(d["action"]["kind"].as_str().unwrap_or(""))}),
            "checked" => json!({"changed":d["target_changed"].as_bool()}),
            "end" => {
                json!({"reason":cause(d["reason"].as_str().unwrap_or("")),"sent":d["dispatched_steps"].as_u64(),"verified":d["verified_steps"].as_u64()})
            }
            _ => continue,
        };
        if rows.len() >= 400 {
            rows.pop_front();
        }
        rows.push_back(json!({"at":e["at_ms"].as_u64(),"kind":tag,"data":data}));
    }
    Ok(rows.into())
}
fn save_replay(dir: &Path, name: &str, mut rows: Vec<Value>) -> io::Result<()> {
    rows.sort_by_key(|r| r["at"].as_u64().unwrap_or(0));
    let escaped = serde_json::to_string(&rows)?
        .replace('<', "\\u003c")
        .replace('>', "\\u003e")
        .replace('&', "\\u0026");
    let html = include_str!("local_replay.html").replace("/*OPERATIONS*/", &escaped);
    let temp = dir.join(".replay-part");
    remove(&temp)?;
    private(&temp, true)?.write_all(html.as_bytes())?;
    fs::rename(temp, dir.join(name))
}

fn manage(dir: &Path, cmd: Command, enabled: &mut bool, lost: &AtomicU64) -> io::Result<Value> {
    prepare(dir)?;
    let mut path = None;
    match cmd {
        Command::Disable => {
            private(&dir.join(OFF), true)?;
            *enabled = false;
        }
        Command::Enable => {
            remove(&dir.join(OFF))?;
            *enabled = true;
        }
        Command::Clear => {
            for name in FILES.into_iter().chain([SNAPSHOT, DIVE, ".replay-part"]) {
                remove(&dir.join(name))?;
            }
            lost.store(0, Ordering::Relaxed);
        }
        Command::Replay => {
            let rows = recent(dir)?;
            save_replay(dir, SNAPSHOT, rows)?;
            path = Some(dir.join(SNAPSHOT));
        }
        _ => {}
    }
    Ok(
        json!({"enabled":*enabled,"lost":lost.load(Ordering::Relaxed),"log":dir.join(FILES[0]),
        "dive":dir.join(DIVE).is_file().then(||dir.join(DIVE)),"replay":path}),
    )
}
fn run(root: PathBuf, rx: std::sync::mpsc::Receiver<Message>, lost: Arc<AtomicU64>) {
    let dir = root.join("diagnostics");
    let mut enabled = prepare(&dir).is_ok() && !dir.join(OFF).try_exists().unwrap_or(true);
    while let Ok(msg) = rx.recv() {
        let written = match msg {
            Message::Manage(cmd, reply) => {
                let result = manage(&dir, cmd, &mut enabled, &lost);
                let _ = reply
                    .send(result.unwrap_or_else(|_| json!({"error":"diagnostics_unavailable"})));
                continue;
            }
            _ if !enabled => continue,
            _ if prepare(&dir).is_err() => Err(io::Error::from(io::ErrorKind::PermissionDenied)),
            Message::Record(row) => append(&dir, &row, MAX_BYTES),
            Message::Dive(path, row) => append(&dir, &row, MAX_BYTES).and_then(|_| {
                let mut rows = recent(&dir)?;
                rows = rows.split_off(rows.len().saturating_sub(80));
                let safe = path.parent() == Some(root.join("visual-evidence").as_path())
                    && path.symlink_metadata().is_ok_and(|m| m.is_dir())
                    && path
                        .parent()
                        .and_then(|d| d.symlink_metadata().ok())
                        .is_some_and(|m| m.is_dir());
                if safe {
                    match dive_rows(&path) {
                        Ok(mut extra) => rows.append(&mut extra),
                        Err(_) => {
                            rows.push(json!({"kind":"details_unavailable","at":now_epoch_ms()}))
                        }
                    }
                }
                save_replay(&dir, DIVE, rows)
            }),
        };
        if written.is_err() {
            lost.fetch_add(1, Ordering::Relaxed);
        }
    }
}

impl LocalLog {
    pub(crate) fn start(root: &Path) -> Self {
        let (tx, rx) = sync_channel(256);
        let lost = Arc::new(AtomicU64::new(0));
        let base = root.to_owned();
        let count = lost.clone();
        let _ = std::thread::Builder::new()
            .name("studio-local-diagnostics".into())
            .spawn(move || run(base, rx, count));
        let log = Self { tx, lost };
        log.send(Message::Record(json!({"at":now_epoch_ms(),"kind":"session","data":{"version":env!("CARGO_PKG_VERSION"),"build":build_number()}})));
        log
    }
    fn send(&self, msg: Message) {
        if self.tx.try_send(msg).is_err() {
            self.lost.fetch_add(1, Ordering::Relaxed);
        }
    }

    pub(crate) fn timing(&self, stage: &'static str, attempt: u32, elapsed_ms: u64) {
        self.send(Message::Record(json!({"at":now_epoch_ms(),"kind":"voice","data":{"stage":stage,"attempt":attempt,"elapsed_ms":elapsed_ms}})));
    }
    pub(crate) fn context(
        &self,
        stage: &'static str,
        isolated: bool,
        replaced: bool,
        saved: Option<&str>,
        actual: Option<&str>,
    ) {
        let same = saved
            .zip(actual)
            .filter(|(_, id)| !id.is_empty())
            .map(|(a, b)| a == b);
        self.send(Message::Record(json!({"at":now_epoch_ms(),"kind":"context","data":{"stage":stage,
          "isolated":isolated,"new_adapter":replaced,"resume_requested":saved.is_some(),"same_thread":same}})));
    }
    pub(crate) fn prompt(&self, history_count: Option<usize>, checkpoint: bool) {
        self.send(Message::Record(json!({"at":now_epoch_ms(),"kind":"prompt","data":{"isolated_history_count":history_count,"checkpoint":checkpoint}})));
    }
    pub(crate) fn dive(&self, dir: &Path, payload: &Value) {
        let audit = &payload["evidence_audit"];
        let result = &payload["result"];
        let id = dir.file_name().and_then(|s| s.to_str()).unwrap_or_default();
        let badge = id
            .split('-')
            .nth(2)
            .filter(|s| s.len() == 4 && s.bytes().all(|b| b.is_ascii_hexdigit()));
        let started = id.split('-').nth(1).and_then(|v| v.parse::<u64>().ok());
        let foreground = foreground_receipt(payload);
        let reason = payload["error"]
            .as_str()
            .map(cause)
            .or((foreground == Some(false)).then_some("foreground_unverified"));
        let completed = foreground.unwrap_or_else(|| {
            payload["ok"] == true
                && result["outcome"]["completed"] == true
                && audit["ok"] == true
                && audit["finished"] == true
                && audit["unconfirmed_releases"] == 0
                && result["outcome"]["stop_reason"] == "done_with_observation"
                && audit["verified_steps"]
                    .as_u64()
                    .zip(audit["dispatched_steps"].as_u64())
                    .is_some_and(|(v, s)| v > 0 && v <= s)
                && audit["verified_steps"] == result["outcome"]["actions_verified"]
                && audit["dispatched_steps"] == result["outcome"]["actions_dispatched"]
        });
        self.send(Message::Dive(dir.to_owned(),json!({"at":now_epoch_ms(),"kind":"hyperdive","data":{
            "badge":badge,"start":started,"build":build_number(),"completed":completed,"foreground_verified":foreground==Some(true),"reason":reason,"context_used":payload["context_used"].as_bool(),
            "frames":audit["frames"].as_u64(),"sent":audit["dispatched_steps"].as_u64(),
            "verified":audit["verified_steps"].as_u64(),"integrity":audit["ok"].as_bool(),
            "scans":scan_rows(&result["privacy_scans"])}})));
    }
}
fn build_number() -> Option<u32> {
    static BUILD: std::sync::OnceLock<Option<u32>> = std::sync::OnceLock::new();
    *BUILD.get_or_init(|| {
        let exe = std::env::current_exe().ok()?;
        let plist = fs::read_to_string(exe.parent()?.parent()?.join("Info.plist")).ok()?;
        plist
            .split_once("<key>CFBundleVersion</key>")?
            .1
            .trim_start()
            .strip_prefix("<string>")?
            .split_once('<')?
            .0
            .parse()
            .ok()
    })
}
pub(crate) fn routes() -> Router<Arc<StudioAppState>> {
    Router::new().route(ROUTE, post(api).layer(DefaultBodyLimit::max(8192)))
}
async fn api(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Json(cmd): Json<Command>,
) -> Response {
    if !state.verify_token(&headers, None) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let log = &state.local_log;
    if let Command::Record { events } = cmd {
        if events.is_empty() || events.len() > 32 {
            return StatusCode::BAD_REQUEST.into_response();
        }
        for ui in events {
            let now = now_epoch_ms();
            let at = if ui.at.abs_diff(now) < 60000 {
                ui.at
            } else {
                now
            };
            log.send(Message::Record(json!({"at":at,"kind":"ui","data":ui})));
        }
        return Json(json!({"accepted":true})).into_response();
    }
    let (tx, rx) = oneshot::channel();
    if log.tx.try_send(Message::Manage(cmd, tx)).is_err() {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    match tokio::time::timeout(std::time::Duration::from_secs(3), rx).await {
        Ok(Ok(value)) if value.get("error").is_none() => Json(value).into_response(),
        _ => StatusCode::SERVICE_UNAVAILABLE.into_response(),
    }
}
// Only record the router's static pattern. An original URI, header or body can contain private data.
pub(crate) async fn observe(
    State(s): State<Arc<StudioAppState>>,
    req: Request,
    next: Next,
) -> Response {
    let Some(route) = req.extensions().get::<MatchedPath>().cloned() else {
        return next.run(req).await;
    };
    if route.as_str() == ROUTE
        || !route.as_str().starts_with("/api/")
        || !s.verify_token(req.headers(), None)
    {
        return next.run(req).await;
    }
    let method = match req.method().as_str() {
        "POST" => "POST",
        "PUT" => "PUT",
        "PATCH" => "PATCH",
        "DELETE" => "DELETE",
        "GET" => "GET",
        _ => return next.run(req).await,
    };
    let interaction = req
        .headers()
        .get("x-studio-action")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<u32>().ok());
    let started = Instant::now();
    let at = now_epoch_ms();
    let response = next.run(req).await;
    if method != "GET"
        || interaction.is_some()
        || response.status().is_client_error()
        || response.status().is_server_error()
    {
        s.local_log.send(Message::Record(json!({"at":at,"kind":"api","data":{"interaction":interaction,
            "route":route.as_str(),"method":method,"status":response.status().as_u16(),"elapsed_ms":started.elapsed().as_millis() as u64}})));
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;
    struct Tmp(PathBuf);
    impl Tmp {
        fn make() -> Self {
            static COUNT: AtomicU64 = AtomicU64::new(0);
            let dir = std::env::temp_dir().join(format!(
                "aks-events-{}-{}-{}",
                std::process::id(),
                now_epoch_ms(),
                COUNT.fetch_add(1, Ordering::Relaxed)
            ));
            prepare(&dir).unwrap();
            Self(dir)
        }
    }
    impl Drop for Tmp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    #[test]
    fn closed_schema_and_redaction() {
        let mut event = json!({"area":"composer","gesture":"change","control":"input","ordinal":1,"interaction":13,"at":1});
        assert!(serde_json::from_value::<Ui>(event.clone()).is_ok());
        event["text"] = json!("private");
        assert!(serde_json::from_value::<Ui>(event.clone()).is_err());
        event.as_object_mut().unwrap().remove("text");
        event["control"] = json!("personal");
        assert!(serde_json::from_value::<Ui>(event).is_err());
        let tmp = Tmp::make();
        append(&tmp.0,&json!({"kind":"dispatched","at_ms":23,"data":{"action":{"kind":"type_text","text":"secret"},"path":"secret"}}),MAX_BYTES).unwrap();
        append(&tmp.0,&json!({"kind":"end","at_ms":25,"data":{"reason":"refused:secure_mask_unverifiable:ax_scan_failed","note":"secret"}}),MAX_BYTES).unwrap();
        fs::rename(tmp.0.join(FILES[0]), tmp.0.join("events.jsonl")).unwrap();
        let rows = dive_rows(&tmp.0).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[1]["data"]["reason"], "ax_scan_failed");
        assert!(!json!(rows).to_string().contains("secret"));
    }
    #[test]
    fn rotate_disable_clear_and_local_replay() {
        let tmp = Tmp::make();
        let dir = &tmp.0;
        let mut enabled = true;
        let lost = AtomicU64::new(0);
        for i in 0..8 {
            append(dir, &json!({"at":i}), 10).unwrap();
        }
        let rows = recent(dir).unwrap();
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0]["at"], 5);
        assert_eq!(
            dir.join(FILES[0]).metadata().unwrap().permissions().mode() & 0o777,
            0o600
        );
        save_replay(dir, DIVE, vec![json!({"payload":"</script><x>"})]).unwrap();
        assert!(!fs::read_to_string(dir.join(DIVE))
            .unwrap()
            .contains("</script><x>"));
        manage(dir, Command::Disable, &mut enabled, &lost).unwrap();
        assert!(!enabled && dir.join(OFF).exists());
        manage(dir, Command::Clear, &mut enabled, &lost).unwrap();
        assert!(
            !dir.join(DIVE).exists() && recent(dir).unwrap().is_empty() && dir.join(OFF).exists()
        );
        manage(dir, Command::Enable, &mut enabled, &lost).unwrap();
        assert!(enabled && !dir.join(OFF).exists());
    }
    #[test]
    fn reject_symlinks_and_hardlinks() {
        let tmp = Tmp::make();
        let target = tmp.0.join("target");
        private(&target, true).unwrap();
        let path = tmp.0.join(FILES[0]);
        symlink(&target, &path).unwrap();
        assert!(append(&tmp.0, &json!({}), 100).is_err());
        remove(&path).unwrap();
        fs::hard_link(&target, &path).unwrap();
        assert!(append(&tmp.0, &json!({}), 100).is_err());
        assert_eq!(target.metadata().unwrap().len(), 0);
    }
    #[test]
    fn task_outcome_and_receipt_are_separate() {
        let tmp = Tmp::make();
        let log = LocalLog::start(&tmp.0);
        log.dive(&tmp.0.join("visual-evidence/hd-1234-3e7b-private"),&json!({"ok":false,"error":"refused:secure_mask_unverifiable:ax_scan_failed","evidence_audit":{"ok":true,"frames":0},"result":{"outcome":{"completed":true},"text":"secret"}}));
        let (tx, rx) = oneshot::channel();
        log.send(Message::Manage(Command::Status, tx));
        let status = rx.blocking_recv().unwrap();
        assert_eq!(status["lost"], 0);
        let dir = tmp.0.join("diagnostics");
        let rows = recent(&dir).unwrap();
        let h = &rows.last().unwrap()["data"];
        assert_eq!(h["completed"], false);
        assert_eq!(h["integrity"], true);
        assert_eq!(h["badge"], "3e7b");
        let report = fs::read_to_string(dir.join(DIVE)).unwrap();
        assert!(!report.contains("secret") && !report.contains("3e7b-private"));
    }

    #[test]
    fn k387_entry_codes_and_replans_do_not_export_content() {
        for code in [
            "type_text_action_must_have_non_empty_text",
            "desktop_start_requires_studio_foreground",
            "desktop_entry_uncertain",
            "desktop_entry_requires_single_open_app",
            "app_switch_interrupted",
            "desktop_resume_target_changed",
            "desktop_target_not_front",
            "desktop_app_identity_unknown",
            "foreground_unverified",
            "no_verified_operation_evidence",
        ] {
            assert_eq!(cause(&format!("refused:{code}:secret")), code);
        }
        let tmp = Tmp::make();
        for kind in ["desktop_entry", "entry_verified", "completion_replan"] {
            append(&tmp.0,&json!({"kind":kind,"at_ms":12,"data":{"application":"secret","input":"secret","window_id":12345,"text":"secret","reason":"refused:type_text_action_must_have_non_empty_text:secret","round":2}}),MAX_BYTES).unwrap();
        }
        fs::rename(tmp.0.join(FILES[0]), tmp.0.join("events.jsonl")).unwrap();
        let rows = dive_rows(&tmp.0).unwrap();
        assert_eq!(rows.len(), 3);
        assert_eq!(
            rows[2]["data"]["cause"],
            "type_text_action_must_have_non_empty_text"
        );
        let projected = json!(rows).to_string();
        assert!(!projected.contains("secret") && !projected.contains("12345"));
    }

    #[test]
    fn k387_foreground_completion_needs_both_signals_and_no_in_app_actions() {
        let valid = json!({"ok":true,"evidence_audit":{"ok":true,"foreground_verified":true,"frames":1,"finished":true,"unconfirmed_releases":0,"observed_window":{"application":"com.apple.Notes","pid":91,"start_time_us":9,"window_id":21},"dispatched_steps":0,"verified_steps":0},"result":{"outcome":{"completed":true,"stop_reason":"foreground_verified","actions_dispatched":0,"actions_verified":0}}});
        assert_eq!(foreground_receipt(&valid), Some(true));
        for (pointer, replacement) in [
            ("/ok", json!(false)),
            ("/evidence_audit/observed_window", Value::Null),
            ("/evidence_audit/ok", Value::Null),
            ("/evidence_audit/frames", json!(0)),
            ("/result/outcome/completed", Value::Null),
            ("/result/outcome/actions_dispatched", Value::Null),
            ("/evidence_audit/ok", json!(false)),
            ("/evidence_audit/foreground_verified", Value::Null),
            (
                "/result/outcome/stop_reason",
                json!("done_with_observation"),
            ),
            ("/evidence_audit/dispatched_steps", json!(1)),
        ] {
            let mut bad = valid.clone();
            *bad.pointer_mut(pointer).unwrap() = replacement;
            assert_eq!(foreground_receipt(&bad), Some(false));
        }
        assert_eq!(
            foreground_receipt(
                &json!({"ok":true,"result":{"outcome":{"completed":true,"stop_reason":"done_with_observation"}}})
            ),
            None
        );
    }
}
