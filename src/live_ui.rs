use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::process::Command;
use tokio::sync::{oneshot, RwLock};

use crate::domain::{KernelError, Result};
use crate::quota::{QuotaLedger, SlotSnapshot};
use crate::setup::{list_registered_projects, register_project};
use crate::store::sqlite::{ControlCommandRecord, SqliteStore};
use crate::store::KernelStore;

/// Returns `true` when `AGENT_KERNEL_LANG` or OS locale environment indicates Chinese (`zh*`).
pub fn is_zh_locale() -> bool {
    if let Ok(custom) = std::env::var("AGENT_KERNEL_LANG") {
        let low = custom.trim().to_ascii_lowercase();
        if low.starts_with("zh") {
            return true;
        }
        if low.starts_with("en") {
            return false;
        }
    }
    for var in ["LC_ALL", "LC_MESSAGES", "LANG"] {
        if let Ok(val) = std::env::var(var) {
            if val.trim().to_ascii_lowercase().starts_with("zh") {
                return true;
            }
        }
    }
    false
}

/// Dispatches a best-effort non-blocking desktop notification on macOS, Linux, or Windows.
pub fn send_os_notification(title: &str, body: &str) {
    #[cfg(target_os = "macos")]
    {
        let esc_title = title.replace('\\', "\\\\").replace('"', "\\\"");
        let esc_body = body.replace('\\', "\\\\").replace('"', "\\\"");
        let script = format!("display notification \"{esc_body}\" with title \"{esc_title}\"");
        let _ = std::process::Command::new("osascript")
            .args(["-e", &script])
            .spawn();
    }
    #[cfg(target_os = "linux")]
    {
        let _ = std::process::Command::new("notify-send")
            .args([title, body])
            .spawn();
    }
    #[cfg(target_os = "windows")]
    {
        let _ = (title, body);
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RoundDigest {
    pub base_sha: String,
    pub head_sha: String,
    pub changed_files: Vec<String>,
    pub previewable_files: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LiveSubtaskState {
    pub id: String,
    pub kind: String,
    pub status: String,
    pub slot_id: Option<String>,
    pub tokens: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LiveTaskState {
    pub task_id: String,
    pub mode: String,
    pub stage: String,
    pub goal: String,
    pub delivery_ref: Option<String>,
    pub verdict: Option<String>,
    pub score: Option<f64>,
    pub digest: Option<RoundDigest>,
    pub subtasks: Vec<LiveSubtaskState>,
    pub note: Option<String>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LiveEvent {
    pub ts: DateTime<Utc>,
    pub task_id: String,
    pub kind: String,
    pub message: String,
}

pub struct LiveEventWriter {
    events_path: PathBuf,
    current_path: PathBuf,
    pub state: LiveTaskState,
}

impl LiveEventWriter {
    pub fn start(repo: &Path, task_id: &str, mode: &str, goal: &str) -> Result<Self> {
        let live_dir = repo.join(".agent-kernel").join("live");
        std::fs::create_dir_all(&live_dir)
            .map_err(|e| KernelError::StoreError(format!("mkdir {}: {e}", live_dir.display())))?;
        let state = LiveTaskState {
            task_id: task_id.to_string(),
            mode: mode.to_string(),
            stage: "started".to_string(),
            goal: goal.to_string(),
            delivery_ref: None,
            verdict: None,
            score: None,
            digest: None,
            subtasks: Vec::new(),
            note: None,
            updated_at: Utc::now(),
        };
        let writer = Self {
            events_path: live_dir.join(format!("{task_id}.events.jsonl")),
            current_path: live_dir.join("current.json"),
            state,
        };
        writer.flush_state()?;
        writer.emit("task_started", &format!("started {mode} task {task_id}"))?;
        Ok(writer)
    }

    pub fn emit(&self, kind: &str, message: &str) -> Result<()> {
        use std::io::Write;
        let ev = LiveEvent {
            ts: Utc::now(),
            task_id: self.state.task_id.clone(),
            kind: kind.to_string(),
            message: message.to_string(),
        };
        let line =
            serde_json::to_string(&ev).map_err(|e| KernelError::StoreError(e.to_string()))?;
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.events_path)
            .map_err(|e| KernelError::StoreError(e.to_string()))?;
        writeln!(f, "{line}").map_err(|e| KernelError::StoreError(e.to_string()))?;
        Ok(())
    }

    pub fn flush_state(&self) -> Result<()> {
        let s = serde_json::to_string_pretty(&self.state)
            .map_err(|e| KernelError::StoreError(e.to_string()))?;
        std::fs::write(&self.current_path, s).map_err(|e| KernelError::StoreError(e.to_string()))
    }

    pub fn set_stage(&mut self, stage: &str, msg: &str) -> Result<()> {
        self.state.stage = stage.to_string();
        self.state.updated_at = Utc::now();
        self.flush_state()?;
        self.emit(stage, msg)
    }
}

pub async fn build_round_digest(
    repo: &Path,
    base_sha: &str,
    head_sha: &str,
) -> Result<RoundDigest> {
    let out = Command::new("git")
        .args(["diff", "--name-only", base_sha, head_sha])
        .current_dir(repo)
        .output()
        .await
        .map_err(|e| KernelError::GitError(e.to_string()))?;
    if !out.status.success() {
        return Err(KernelError::GitError(
            String::from_utf8_lossy(&out.stderr).to_string(),
        ));
    }
    let mut changed_files = Vec::new();
    let mut previewable_files = Vec::new();
    for line in String::from_utf8_lossy(&out.stdout).lines() {
        let p = line.trim();
        if p.is_empty() {
            continue;
        }
        changed_files.push(p.to_string());
        let lower = p.to_ascii_lowercase();
        if lower.ends_with(".html")
            || lower.ends_with(".htm")
            || lower.ends_with(".svg")
            || lower.ends_with(".png")
            || lower.ends_with(".jpg")
            || lower.ends_with(".jpeg")
            || lower.ends_with(".md")
        {
            previewable_files.push(p.to_string());
        }
    }
    Ok(RoundDigest {
        base_sha: base_sha.to_string(),
        head_sha: head_sha.to_string(),
        changed_files,
        previewable_files,
    })
}

pub fn read_live_state(repo: &Path) -> Result<Option<LiveTaskState>> {
    let p = repo.join(".agent-kernel").join("live").join("current.json");
    if !p.exists() {
        return Ok(None);
    }
    let raw = std::fs::read_to_string(&p).map_err(|e| KernelError::StoreError(e.to_string()))?;
    let parsed = serde_json::from_str::<LiveTaskState>(&raw)
        .map_err(|e| KernelError::StoreError(e.to_string()))?;
    Ok(Some(parsed))
}

pub async fn run_watch(repo: &Path, db_url: &str, once: bool) -> Result<()> {
    let store = SqliteStore::connect(db_url).await.ok();
    loop {
        println!("=== agent-kernel watch ({}) ===", repo.display());
        match read_live_state(repo)? {
            Some(st) => {
                println!(
                    "Task: {} | Mode: {} | Stage: {} | Updated: {}",
                    st.task_id, st.mode, st.stage, st.updated_at
                );
                if let Some(ref dr) = st.delivery_ref {
                    println!("Delivery/WIP Ref: {dr}");
                }
                if let (Some(v), Some(sc)) = (&st.verdict, st.score) {
                    println!("Review: verdict={v}, score={sc:.2}");
                }
                for sub in &st.subtasks {
                    println!(
                        "  - [{}] {} (slot={:?}, tokens={})",
                        sub.status, sub.id, sub.slot_id, sub.tokens
                    );
                }
                if let Some(ref d) = st.digest {
                    println!(
                        "Changed files ({}): {:?}",
                        d.changed_files.len(),
                        d.changed_files
                    );
                    if !d.previewable_files.is_empty() {
                        println!("Previewable artifacts: {:?}", d.previewable_files);
                    }
                }
            }
            None => println!("No live task state yet in {}", repo.display()),
        }
        if let Some(ref st_store) = store {
            if let Ok(snaps) = st_store.list_slot_snapshots().await {
                for snap in snaps {
                    let live_str = match &snap.live_quota {
                        Some(lq) => format!(
                            "5h={}%, weekly={}%",
                            lq.primary_remaining_pct
                                .map(|v| v.to_string())
                                .unwrap_or_else(|| "?".into()),
                            lq.secondary_remaining_pct
                                .map(|v| v.to_string())
                                .unwrap_or_else(|| "?".into())
                        ),
                        None => format!("headroom={}%", snap.headroom_pct),
                    };
                    println!(
                        "Quota [{}]: {} (health={:?})",
                        snap.slot.slot_id, live_str, snap.effective_health
                    );
                }
            }
        }
        if once {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
    }
    Ok(())
}

pub struct RunningUiHandle {
    pub control_port: u16,
    pub preview_port: u16,
    pub control_origin: String,
    pub preview_origin: String,
    pub control_token: String,
    shutdown_tx: Option<oneshot::Sender<()>>,
}

impl RunningUiHandle {
    pub fn shutdown(&mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
    }
}

struct ParsedHttpRequest {
    method: String,
    path: String,
    query: Option<String>,
    headers: HashMap<String, String>,
    body: Vec<u8>,
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'+' {
            out.push(b' ');
            i += 1;
        } else if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (
                (bytes[i + 1] as char).to_digit(16),
                (bytes[i + 2] as char).to_digit(16),
            ) {
                out.push(((hi << 4) | lo) as u8);
                i += 3;
                continue;
            }
            out.push(bytes[i]);
            i += 1;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).to_string()
}

fn query_param(query: Option<&str>, key: &str) -> Option<String> {
    let q = query?;
    for pair in q.split('&') {
        if let Some((k, v)) = pair.split_once('=') {
            if k == key {
                return Some(percent_decode(v));
            }
        }
    }
    None
}

async fn read_http_request(stream: &mut TcpStream) -> Option<ParsedHttpRequest> {
    let mut reader = BufReader::new(stream);
    let mut header_bytes = Vec::new();
    let mut line_buf = String::new();
    loop {
        line_buf.clear();
        let n = reader.read_line(&mut line_buf).await.ok()?;
        if n == 0 || line_buf == "\r\n" || line_buf == "\n" {
            break;
        }
        header_bytes.extend_from_slice(line_buf.as_bytes());
        if header_bytes.len() > 64 * 1024 {
            return None;
        }
    }
    let header_str = String::from_utf8_lossy(&header_bytes);
    let mut lines = header_str.lines();
    let req_line = lines.next()?;
    let mut parts = req_line.split_whitespace();
    let method = parts.next()?.to_string();
    let raw_target = parts.next()?;
    let (path, query) = match raw_target.split_once('?') {
        Some((p, q)) => (p.to_string(), Some(q.to_string())),
        None => (raw_target.to_string(), None),
    };

    let mut headers = HashMap::new();
    for hline in lines {
        if let Some((k, v)) = hline.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }
    let content_len = headers
        .get("content-length")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(0)
        .min(1024 * 1024);
    let mut body = vec![0u8; content_len];
    if content_len > 0 {
        reader.read_exact(&mut body).await.ok()?;
    }

    Some(ParsedHttpRequest {
        method,
        path,
        query,
        headers,
        body,
    })
}

async fn write_http_response(
    stream: &mut TcpStream,
    status: &str,
    content_type: &str,
    extra_headers: &[(&str, &str)],
    body: &[u8],
) {
    let mut head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\nCache-Control: no-store\r\n",
        body.len()
    );
    for (k, v) in extra_headers {
        head.push_str(&format!("{k}: {v}\r\n"));
    }
    head.push_str("\r\n");
    let _ = stream.write_all(head.as_bytes()).await;
    let _ = stream.write_all(body).await;
    let _ = stream.shutdown().await;
}

fn content_type_for_path(path: &str) -> &'static str {
    let lower = path.to_ascii_lowercase();
    if lower.ends_with(".html") || lower.ends_with(".htm") {
        "text/html; charset=utf-8"
    } else if lower.ends_with(".js") || lower.ends_with(".mjs") {
        "application/javascript; charset=utf-8"
    } else if lower.ends_with(".css") {
        "text/css; charset=utf-8"
    } else if lower.ends_with(".json") {
        "application/json; charset=utf-8"
    } else if lower.ends_with(".svg") {
        "image/svg+xml"
    } else if lower.ends_with(".png") {
        "image/png"
    } else if lower.ends_with(".jpg") || lower.ends_with(".jpeg") {
        "image/jpeg"
    } else if lower.ends_with(".md") || lower.ends_with(".txt") {
        "text/plain; charset=utf-8"
    } else {
        "application/octet-stream"
    }
}

fn sanitize_rel_path(raw: &str) -> Option<String> {
    let trimmed = raw.trim_start_matches('/');
    if trimmed.is_empty() {
        return None;
    }
    for seg in trimmed.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." || seg.contains('\\') {
            return None;
        }
    }
    Some(trimmed.to_string())
}

async fn resolve_preview_git_ref(repo: &Path, explicit_ref: Option<&str>) -> String {
    if let Some(r) = explicit_ref {
        return r.to_string();
    }
    if let Ok(Some(st)) = read_live_state(repo) {
        if let Some(dr) = st.delivery_ref {
            return dr;
        }
    }
    "HEAD".to_string()
}

async fn git_list_preview_files(repo: &Path, git_ref: &str) -> Vec<String> {
    let Ok(out) = Command::new("git")
        .args(["ls-tree", "-r", "--name-only", git_ref])
        .current_dir(repo)
        .output()
        .await
    else {
        return vec![];
    };
    if !out.status.success() {
        return vec![];
    }
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter(|l| {
            let low = l.to_ascii_lowercase();
            low.ends_with(".html")
                || low.ends_with(".svg")
                || low.ends_with(".png")
                || low.ends_with(".jpg")
                || low.ends_with(".md")
        })
        .map(str::to_string)
        .collect()
}

async fn handle_preview_connection(
    mut stream: TcpStream,
    repo: PathBuf,
    explicit_ref: Option<String>,
) {
    let Some(req) = read_http_request(&mut stream).await else {
        return;
    };
    let csp_headers = [
        (
            "Content-Security-Policy",
            "default-src 'self' 'unsafe-inline' 'unsafe-eval' data: blob:; connect-src 'none'; frame-ancestors 'none';",
        ),
        ("X-Content-Type-Options", "nosniff"),
    ];

    if req.path.starts_with("/api/") {
        write_http_response(
            &mut stream,
            "404 Not Found",
            "application/json",
            &csp_headers,
            br#"{"error":"control API is not exposed on preview origin"}"#,
        )
        .await;
        return;
    }

    if req.method != "GET" {
        write_http_response(
            &mut stream,
            "405 Method Not Allowed",
            "text/plain; charset=utf-8",
            &csp_headers,
            b"Preview origin is read-only",
        )
        .await;
        return;
    }

    let git_ref = resolve_preview_git_ref(&repo, explicit_ref.as_deref()).await;
    if req.path == "/" {
        let files = git_list_preview_files(&repo, &git_ref).await;
        let body_list = if files.is_empty() {
            "<p style='color:#94a3b8'>No previewable HTML/SVG/PNG/MD files found in this ref yet / 当前引用中暂无可预览文件。</p>".to_string()
        } else {
            let items: String = files
                .iter()
                .map(|f| {
                    format!(
                        "<li style='margin:6px 0'><a style='color:#7dd3fc;text-decoration:none' href=\"/{f}\">{f}</a></li>"
                    )
                })
                .collect::<Vec<_>>()
                .join("\n");
            format!("<ul style='padding-left:18px'>{items}</ul>")
        };
        let html = format!(
            "<!doctype html><html><head><meta charset='utf-8'><title>Isolated Artifact Preview ({git_ref})</title></head>\
             <body style='font-family:ui-sans-serif,system-ui,sans-serif;background:#0b0f17;color:#f1f5f9;padding:24px;max-width:860px;margin:auto'>\
             <h2 style='margin-top:0'>Isolated Artifact Preview / 隔离产物只读预览 ({git_ref})</h2>{body_list}</body></html>"
        );
        write_http_response(
            &mut stream,
            "200 OK",
            "text/html; charset=utf-8",
            &csp_headers,
            html.as_bytes(),
        )
        .await;
        return;
    }

    let Some(rel) = sanitize_rel_path(&req.path) else {
        write_http_response(
            &mut stream,
            "400 Bad Request",
            "text/plain; charset=utf-8",
            &csp_headers,
            b"Invalid path",
        )
        .await;
        return;
    };
    let spec = format!("{git_ref}:{rel}");
    let out = Command::new("git")
        .args(["show", &spec])
        .current_dir(&repo)
        .output()
        .await;
    match out {
        Ok(o) if o.status.success() => {
            write_http_response(
                &mut stream,
                "200 OK",
                content_type_for_path(&rel),
                &csp_headers,
                &o.stdout,
            )
            .await;
        }
        _ => {
            write_http_response(
                &mut stream,
                "404 Not Found",
                "text/plain; charset=utf-8",
                &csp_headers,
                b"Artifact not found in preview ref",
            )
            .await;
        }
    }
}

#[derive(Deserialize)]
struct ControlRequestBody {
    task_id: String,
    action: String,
    note: Option<String>,
}

#[derive(Deserialize)]
struct SwitchRepoBody {
    repo: String,
}

#[derive(Serialize)]
struct SlotSummaryItem {
    slot_id: String,
    vendor: String,
    headroom_pct: u8,
    live_5h_remaining_pct: Option<u8>,
    live_weekly_remaining_pct: Option<u8>,
}

#[derive(Serialize)]
struct SummaryPayload {
    active_repo: String,
    task_id: Option<String>,
    stage: String,
    verdict: Option<String>,
    score: Option<f64>,
    needs_attention: bool,
    active_subtasks: usize,
    total_subtasks: usize,
    min_headroom_pct: u8,
    slots: Vec<SlotSummaryItem>,
}

#[derive(Serialize)]
struct ControlStatePayload {
    active_repo: String,
    projects: Vec<String>,
    live_state: Option<LiveTaskState>,
    recent_events: Vec<LiveEvent>,
    snapshots: Vec<SlotSnapshot>,
    preview_origin: String,
    control_origin: String,
}

const MISSION_CONTROL_ICON_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 128 128">
<defs><linearGradient id="g" x1="0" y1="0" x2="1" y2="1"><stop offset="0%" stop-color="#0ea5e9"/><stop offset="100%" stop-color="#6366f1"/></linearGradient></defs>
<rect width="128" height="128" rx="28" fill="#0b0f17"/>
<rect x="6" y="6" width="116" height="116" rx="22" fill="none" stroke="url(#g)" stroke-width="4"/>
<text x="64" y="80" text-anchor="middle" font-family="ui-sans-serif,system-ui,-apple-system,sans-serif" font-weight="800" font-size="54" fill="#f8fafc">AK</text>
</svg>"##;

const MISSION_CONTROL_MANIFEST_JSON: &str = r##"{
  "name": "agent-kernel Mission Control",
  "short_name": "AgentKernel",
  "start_url": "/",
  "display": "standalone",
  "background_color": "#0b0f17",
  "theme_color": "#0b0f17",
  "icons": [
    { "src": "/icon.svg", "sizes": "any", "type": "image/svg+xml" }
  ]
}"##;

fn read_recent_live_events(repo: &Path, limit: usize) -> Vec<LiveEvent> {
    let path = repo.join(".agent-kernel").join("live").join("events.jsonl");
    let Ok(raw) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    let mut events: Vec<LiveEvent> = raw
        .lines()
        .filter(|l| !l.trim().is_empty())
        .filter_map(|l| serde_json::from_str::<LiveEvent>(l).ok())
        .collect();
    if events.len() > limit {
        events.drain(0..(events.len() - limit));
    }
    events.reverse();
    events
}

fn check_write_auth(
    req: &ParsedHttpRequest,
    control_port: u16,
    control_token: &str,
) -> std::result::Result<(), (&'static str, &'static [u8])> {
    let tok_ok = req
        .headers
        .get("x-kernel-control-token")
        .is_some_and(|t| t == control_token);
    if !tok_ok {
        return Err((
            "403 Forbidden",
            br#"{"error":"missing or invalid X-Kernel-Control-Token"}"#,
        ));
    }
    if let Some(origin) = req.headers.get("origin") {
        let allowed_ip = format!("http://127.0.0.1:{control_port}");
        let allowed_host = format!("http://localhost:{control_port}");
        if origin != &allowed_ip && origin != &allowed_host {
            return Err((
                "403 Forbidden",
                br#"{"error":"cross-origin control request rejected"}"#,
            ));
        }
    }
    Ok(())
}

async fn load_snapshots_for_repo(
    repo: &Path,
    active_repo: &Path,
    store_lock: &Arc<RwLock<Option<SqliteStore>>>,
) -> Vec<SlotSnapshot> {
    if repo == active_repo {
        let guard = store_lock.read().await;
        if let Some(ref s) = *guard {
            return s.list_slot_snapshots().await.unwrap_or_default();
        }
        return Vec::new();
    }
    let db_path = repo.join(".agent-kernel").join("kernel.db");
    if !db_path.is_file() {
        return Vec::new();
    }
    let db_url = format!("sqlite://{}", db_path.display());
    let Ok(s) = SqliteStore::connect(&db_url).await else {
        return Vec::new();
    };
    s.list_slot_snapshots().await.unwrap_or_default()
}

fn render_mission_control_html(preview_port: u16, control_token: &str) -> String {
    format!(
        r##"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<meta name="theme-color" content="#0b0f17">
<title>agent-kernel Mission Control</title>
<link rel="manifest" href="/manifest.json">
<link rel="icon" href="/icon.svg" type="image/svg+xml">
<style>
  :root {{
    --bg: #0b0f17; --card: #121826; --card2: #0f1522; --border: #1f2937;
    --text: #f1f5f9; --muted: #94a3b8; --accent: #38bdf8;
    --green: #22c55e; --amber: #f59e0b; --red: #ef4444;
  }}
  * {{ box-sizing: border-box; }}
  body {{
    margin: 0; padding: 14px; background: var(--bg); color: var(--text);
    font-family: ui-sans-serif, system-ui, -apple-system, BlinkMacSystemFont, sans-serif;
    font-size: 13px; line-height: 1.45; max-width: 960px; margin-inline: auto;
  }}
  .hdr {{
    display: flex; flex-wrap: wrap; gap: 8px; align-items: center; justify-content: space-between;
    margin-bottom: 12px; padding-bottom: 10px; border-bottom: 1px solid var(--border);
  }}
  .brand {{ display: flex; align-items: center; gap: 8px; font-weight: 700; font-size: 15px; }}
  .badge {{
    background: linear-gradient(135deg,#0ea5e9,#6366f1); color: #fff; font-weight: 800;
    padding: 2px 7px; border-radius: 6px; font-size: 11px; letter-spacing: .04em;
  }}
  .hdr-actions {{ display: flex; flex-wrap: wrap; gap: 6px; align-items: center; width: 100%; }}
  @media (min-width: 620px) {{ .hdr-actions {{ width: auto; }} }}
  select, input, button {{
    background: var(--card2); color: var(--text); border: 1px solid var(--border);
    border-radius: 7px; padding: 6px 9px; font-size: 12px; font-family: inherit;
  }}
  select {{ max-width: 240px; flex: 1; }}
  button {{ cursor: pointer; font-weight: 600; transition: border-color .15s, background .15s; }}
  button:hover {{ border-color: var(--accent); }}
  .btn-primary {{ background: #0284c7; border-color: #0ea5e9; color: #fff; }}
  .btn-warn {{ background: #92400e; border-color: #d97706; color: #fff; }}
  .btn-good {{ background: #166534; border-color: #22c55e; color: #fff; }}
  a.btn-link {{
    display: inline-flex; align-items: center; gap: 4px; text-decoration: none;
    background: #172554; color: #93c5fd; border: 1px solid #1d4ed8;
    border-radius: 7px; padding: 5px 9px; font-size: 12px; font-weight: 600;
  }}
  .card {{
    background: var(--card); border: 1px solid var(--border); border-radius: 10px;
    padding: 12px; margin-bottom: 10px;
  }}
  .card-title {{
    font-size: 11px; text-transform: uppercase; letter-spacing: .06em;
    color: var(--muted); font-weight: 700; margin-bottom: 8px;
    display: flex; justify-content: space-between; align-items: center;
  }}
  .pill {{
    display: inline-block; padding: 2px 8px; border-radius: 999px; font-size: 11px; font-weight: 700;
    background: #1e293b; color: var(--text);
  }}
  .pill.ok {{ background: rgba(34,197,94,.18); color: #4ade80; }}
  .pill.warn {{ background: rgba(245,158,11,.2); color: #fbbf24; }}
  .pill.err {{ background: rgba(239,68,68,.2); color: #f87171; }}
  .quota-grid {{ display: grid; grid-template-columns: repeat(auto-fit, minmax(210px, 1fr)); gap: 8px; }}
  .slot-card {{ background: var(--card2); border: 1px solid var(--border); border-radius: 8px; padding: 9px; }}
  .bar-wrap {{ height: 6px; background: #1e293b; border-radius: 99px; overflow: hidden; margin: 4px 0 6px; }}
  .bar-fill {{ height: 100%; border-radius: 99px; transition: width .25s; }}
  .row {{ display: flex; justify-content: space-between; align-items: center; gap: 8px; padding: 5px 0; border-bottom: 1px solid rgba(255,255,255,.04); }}
  .row:last-child {{ border-bottom: none; }}
  .mono {{ font-family: ui-monospace, SFMono-Regular, Menlo, monospace; font-size: 11.5px; }}
  .muted {{ color: var(--muted); }}
  .ctrl-bar {{ display: flex; flex-wrap: wrap; gap: 6px; }}
  .ctrl-bar input {{ flex: 1; min-width: 170px; }}
  .files-list {{ display: flex; flex-wrap: wrap; gap: 6px; margin-top: 6px; }}
  .file-chip {{
    text-decoration: none; color: #7dd3fc; background: #0c192c; border: 1px solid #1e3a5f;
    padding: 3px 7px; border-radius: 6px; font-size: 11px; font-family: ui-monospace, monospace;
  }}
  .toast {{
    position: fixed; right: 14px; bottom: 14px; background: #1e293b; color: #f8fafc;
    border: 1px solid var(--accent); padding: 8px 12px; border-radius: 8px;
    display: none; font-size: 12px; box-shadow: 0 8px 24px rgba(0,0,0,.45);
  }}
</style>
</head>
<body>
  <div class="hdr">
    <div class="brand"><span class="badge">AK</span><span data-i18n="brand">Mission Control</span></div>
    <div class="hdr-actions">
      <select id="repoSelect" onchange="switchRepo(this.value)" title="Switch registered repository"></select>
      <a class="btn-link" href="http://127.0.0.1:{preview_port}/" target="_blank"><span data-i18n="previewBtn">Preview</span> ({preview_port}) ↗</a>
      <button id="langBtn" onclick="toggleLang()" title="Switch language / 切换语言">中文 / EN</button>
    </div>
  </div>

  <div class="card" id="taskCard">
    <div class="card-title">
      <span data-i18n="activeTask">Active Task</span>
      <span id="stageBadge" class="pill">idle</span>
    </div>
    <div id="taskGoal" style="font-weight:600;margin-bottom:6px">No active live task yet in this repository.</div>
    <div id="taskMeta" class="mono muted"></div>
  </div>

  <div class="card">
    <div class="card-title"><span data-i18n="steeringTitle">Human Steering Controls</span><span class="muted mono" id="taskIdTag">active</span></div>
    <div class="ctrl-bar">
      <input id="note" data-i18n-placeholder="notePlaceholder" placeholder="Inject steering note for active swarm...">
      <button class="btn-primary" data-i18n="btnInject" onclick="sendCmd('inject_note')">Inject Note</button>
      <button class="btn-warn" data-i18n="btnPause" onclick="sendCmd('pause')">Pause</button>
      <button data-i18n="btnResume" onclick="sendCmd('resume')">Resume</button>
      <button class="btn-good" data-i18n="btnAccept" onclick="sendCmd('accept_current')">Accept</button>
    </div>
  </div>

  <div class="card">
    <div class="card-title"><span data-i18n="quotasTitle">Provider Quotas (5h / Weekly)</span><span class="muted" data-i18n="liveSync">Live Sync</span></div>
    <div id="quotaGrid" class="quota-grid"></div>
  </div>

  <div class="card" id="subtasksCard">
    <div class="card-title"><span data-i18n="subtasksTitle">Subtask Swimlanes</span><span id="subtaskCount" class="muted">0/0</span></div>
    <div id="subtasksList" class="muted">No subtasks recorded yet.</div>
  </div>

  <div class="card" id="digestCard" style="display:none">
    <div class="card-title"><span data-i18n="digestTitle">Round Digest &amp; Isolated Previews</span><span id="digestSha" class="mono muted"></span></div>
    <div id="digestFiles" class="files-list"></div>
  </div>

  <div class="card">
    <div class="card-title"><span data-i18n="eventsTitle">Recent Live Events</span><span class="muted" data-i18n="poll2s">2s poll</span></div>
    <div id="eventsList" class="muted">Waiting for events...</div>
  </div>

  <div id="toast" class="toast"></div>

<script>
const TOKEN = "{control_token}";
const PREVIEW_ORIGIN = "http://127.0.0.1:{preview_port}";
let currentTask = "active";

const I18N = {{
  en: {{
    brand: "Mission Control",
    previewBtn: "Preview",
    activeTask: "Active Task",
    steeringTitle: "Human Steering Controls",
    notePlaceholder: "Inject steering note for active swarm...",
    btnInject: "Inject Note",
    btnPause: "Pause",
    btnResume: "Resume",
    btnAccept: "Accept",
    quotasTitle: "Provider Quotas (5h / Weekly)",
    liveSync: "Live Sync",
    subtasksTitle: "Subtask Swimlanes",
    digestTitle: "Round Digest & Isolated Previews",
    eventsTitle: "Recent Live Events",
    poll2s: "2s poll",
    noTaskPrefix: "No active task state in ",
    noSubtasks: "No subtasks recorded yet.",
    noQuotas: "No quota snapshots in kernel.db yet. Run `agent-kernel doctor --fix`.",
    noEvents: "No live events yet.",
    filesSuffix: "files",
    label5h: "5h",
    labelWeekly: "Weekly",
    labelHeadroom: "headroom",
    toastSwitched: "Switched active repository",
    toastSwitchFail: "Failed to switch repo",
    toastSent: "Sent: ",
    toastRejected: "Rejected: "
  }},
  zh: {{
    brand: "任务控制台",
    previewBtn: "隔离预览",
    activeTask: "当前任务",
    steeringTitle: "人工协同控制",
    notePlaceholder: "输入人工纠偏指令注入当前任务...",
    btnInject: "注入指令",
    btnPause: "暂停",
    btnResume: "继续",
    btnAccept: "签收当前",
    quotasTitle: "各平台额度水位（5小时 / 每周）",
    liveSync: "实时同步",
    subtasksTitle: "子任务并发泳道",
    digestTitle: "本轮产物摘要与隔离预览",
    eventsTitle: "实时事件流",
    poll2s: "每2秒刷新",
    noTaskPrefix: "当前仓库暂无运行中任务：",
    noSubtasks: "暂无子任务记录。",
    noQuotas: "kernel.db 暂无额度快照，请先运行 `agent-kernel doctor --fix`。",
    noEvents: "暂无实时事件。",
    filesSuffix: "个文件",
    label5h: "5小时",
    labelWeekly: "每周",
    labelHeadroom: "可用余量",
    toastSwitched: "已切换当前仓库",
    toastSwitchFail: "切换仓库失败",
    toastSent: "已发送指令：",
    toastRejected: "指令被拒绝："
  }}
}};

let lang = (() => {{
  try {{
    const saved = localStorage.getItem("ak_lang");
    if (saved === "en" || saved === "zh") return saved;
  }} catch (_) {{}}
  return (navigator.language || "").toLowerCase().startsWith("zh") ? "zh" : "en";
}})();

function tr(key) {{
  return (I18N[lang] && I18N[lang][key]) || I18N.en[key] || key;
}}

function applyStaticI18n() {{
  document.documentElement.lang = lang === "zh" ? "zh-CN" : "en";
  document.title = `agent-kernel ${{tr("brand")}}`;
  document.querySelectorAll("[data-i18n]").forEach(el => {{
    el.textContent = tr(el.getAttribute("data-i18n"));
  }});
  document.querySelectorAll("[data-i18n-placeholder]").forEach(el => {{
    el.setAttribute("placeholder", tr(el.getAttribute("data-i18n-placeholder")));
  }});
  document.getElementById("langBtn").textContent = lang === "zh" ? "EN / 中文" : "中文 / EN";
}}

function toggleLang() {{
  lang = lang === "zh" ? "en" : "zh";
  try {{ localStorage.setItem("ak_lang", lang); }} catch (_) {{}}
  applyStaticI18n();
  refresh();
}}

function barColor(pct) {{
  if (pct >= 40) return "var(--green)";
  if (pct >= 15) return "var(--amber)";
  return "var(--red)";
}}

function pillClass(stage, verdict) {{
  const s = (stage || "").toLowerCase();
  const v = (verdict || "").toLowerCase();
  if (v === "fail" || v === "blocked" || s.includes("fail") || s.includes("suspend")) return "pill err";
  if (s.includes("wait") || s.includes("pause")) return "pill warn";
  if (v === "pass" || s === "completed" || s === "finished") return "pill ok";
  return "pill";
}}

function showToast(msg) {{
  const t = document.getElementById("toast");
  t.textContent = msg;
  t.style.display = "block";
  clearTimeout(window.__akToast);
  window.__akToast = setTimeout(() => {{ t.style.display = "none"; }}, 2600);
}}

function esc(s) {{
  return String(s ?? "").replace(/[&<>"]/g, c => ({{"&":"&amp;","<":"&lt;",">":"&gt;","\"":"&quot;"}}[c]));
}}

async function refresh() {{
  try {{
    const r = await fetch("/api/state");
    const d = await r.json();
    const sel = document.getElementById("repoSelect");
    const projects = d.projects && d.projects.length ? d.projects : [d.active_repo];
    if (projects.indexOf(d.active_repo) === -1) projects.unshift(d.active_repo);
    sel.innerHTML = projects.map(p => {{
      const label = p.split(/[\\/]/).filter(Boolean).pop() || p;
      const selected = p === d.active_repo ? "selected" : "";
      return `<option value="${{esc(p)}}" ${{selected}}>${{esc(label)}}</option>`;
    }}).join("");

    const st = d.live_state;
    const badge = document.getElementById("stageBadge");
    if (st) {{
      currentTask = st.task_id || "active";
      document.getElementById("taskIdTag").textContent = currentTask;
      document.getElementById("taskGoal").textContent = st.goal || "(no goal)";
      const scoreTxt = st.score != null ? `score=${{st.score.toFixed(2)}}` : "score=-";
      const refTxt = st.delivery_ref ? `branch=${{st.delivery_ref}}` : "";
      const verdictTxt = st.verdict ? `verdict=${{st.verdict}}` : "";
      document.getElementById("taskMeta").textContent = [st.mode, verdictTxt, scoreTxt, refTxt].filter(Boolean).join(" · ");
      badge.className = pillClass(st.stage, st.verdict);
      badge.textContent = st.stage || "running";

      const subs = st.subtasks || [];
      const done = subs.filter(x => x.status === "completed" || x.status === "done").length;
      document.getElementById("subtaskCount").textContent = `${{done}}/${{subs.length}}`;
      document.getElementById("subtasksList").innerHTML = subs.length
        ? subs.map(x => `<div class="row">
            <div><strong>${{esc(x.id)}}</strong> <span class="muted">(${{esc(x.kind)}})</span></div>
            <div class="mono"><span class="${{pillClass(x.status,'')}}">${{esc(x.status)}}</span> · ${{esc(x.slot_id || "-")}} · ${{x.tokens || 0}}t</div>
          </div>`).join("")
        : `<div class="muted">${{esc(tr("noSubtasks"))}}</div>`;

      const dig = st.digest;
      const dCard = document.getElementById("digestCard");
      if (dig && ((dig.previewable_files && dig.previewable_files.length) || (dig.changed_files && dig.changed_files.length))) {{
        dCard.style.display = "block";
        document.getElementById("digestSha").textContent = `${{(dig.base_sha||"").slice(0,7)}} → ${{(dig.head_sha||"").slice(0,7)}} (${{(dig.changed_files||[]).length}} ${{tr("filesSuffix")}})`;
        const files = (dig.previewable_files && dig.previewable_files.length) ? dig.previewable_files : dig.changed_files;
        document.getElementById("digestFiles").innerHTML = files.slice(0, 12).map(f =>
          `<a class="file-chip" href="${{PREVIEW_ORIGIN}}/${{encodeURI(f)}}" target="_blank">${{esc(f)}}</a>`
        ).join("");
      }} else {{
        dCard.style.display = "none";
      }}
    }} else {{
      currentTask = "active";
      document.getElementById("taskIdTag").textContent = "active";
      document.getElementById("taskGoal").textContent = `${{tr("noTaskPrefix")}}${{d.active_repo}}`;
      document.getElementById("taskMeta").textContent = "";
      badge.className = "pill";
      badge.textContent = "idle";
      document.getElementById("subtasksList").innerHTML = `<div class="muted">${{esc(tr("noSubtasks"))}}</div>`;
      document.getElementById("digestCard").style.display = "none";
    }}

    const snaps = d.snapshots || [];
    document.getElementById("quotaGrid").innerHTML = snaps.length
      ? snaps.map(s => {{
          const lq = s.live_quota || {{}};
          const slot = s.slot || {{}};
          const p5 = lq.primary_remaining_pct != null ? lq.primary_remaining_pct : s.headroom_pct;
          const pw = lq.secondary_remaining_pct != null ? lq.secondary_remaining_pct : s.headroom_pct;
          const src = lq.source || "local_window";
          return `<div class="slot-card">
            <div style="display:flex;justify-content:space-between;align-items:center">
              <strong>${{esc(slot.slot_id || "-")}}</strong>
              <span class="mono muted">${{esc(slot.vendor || "-")}}</span>
            </div>
            <div class="mono muted" style="margin-top:4px">${{tr("label5h")}}: ${{p5}}% · ${{tr("labelWeekly")}}: ${{pw}}%</div>
            <div class="bar-wrap"><div class="bar-fill" style="width:${{Math.min(100,p5)}}%;background:${{barColor(p5)}}"></div></div>
            <div class="bar-wrap"><div class="bar-fill" style="width:${{Math.min(100,pw)}}%;background:${{barColor(pw)}}"></div></div>
            <div class="mono muted" style="font-size:10.5px">${{esc(src)}} · ${{tr("labelHeadroom")}}=${{s.headroom_pct}}%</div>
          </div>`;
        }}).join("")
      : `<div class="muted">${{esc(tr("noQuotas"))}}</div>`;

    const evs = d.recent_events || [];
    document.getElementById("eventsList").innerHTML = evs.length
      ? evs.slice(0, 12).map(e => `<div class="row">
          <div class="mono"><strong>${{esc(e.kind)}}</strong> · ${{esc(e.message)}}</div>
          <div class="mono muted">${{esc((e.ts || "").slice(11, 19))}}</div>
        </div>`).join("")
      : `<div class="muted">${{esc(tr("noEvents"))}}</div>`;
  }} catch (err) {{
    console.error(err);
  }}
}}

async function switchRepo(repo) {{
  const res = await fetch("/api/switch_repo", {{
    method: "POST",
    headers: {{ "Content-Type": "application/json", "X-Kernel-Control-Token": TOKEN }},
    body: JSON.stringify({{ repo }})
  }});
  if (res.ok) {{
    showToast(tr("toastSwitched"));
    refresh();
  }} else {{
    showToast(tr("toastSwitchFail"));
  }}
}}

async function sendCmd(action) {{
  const res = await fetch("/api/control", {{
    method: "POST",
    headers: {{ "Content-Type": "application/json", "X-Kernel-Control-Token": TOKEN }},
    body: JSON.stringify({{ task_id: currentTask, action, note: document.getElementById("note").value }})
  }});
  if (res.ok) {{
    showToast(`${{tr("toastSent")}}${{action}}`);
    if (action === "inject_note") document.getElementById("note").value = "";
    refresh();
  }} else {{
    showToast(`${{tr("toastRejected")}}${{action}}`);
  }}
}}
applyStaticI18n();
refresh();
setInterval(refresh, 2000);
</script>
</body>
</html>"##
    )
}

async fn handle_control_connection(
    mut stream: TcpStream,
    active_repo: Arc<RwLock<PathBuf>>,
    store_lock: Arc<RwLock<Option<SqliteStore>>>,
    control_port: u16,
    preview_port: u16,
    control_token: String,
) {
    let Some(req) = read_http_request(&mut stream).await else {
        return;
    };
    let sec_headers = [("X-Content-Type-Options", "nosniff")];

    if req.method == "GET" && req.path == "/manifest.json" {
        write_http_response(
            &mut stream,
            "200 OK",
            "application/manifest+json",
            &sec_headers,
            MISSION_CONTROL_MANIFEST_JSON.as_bytes(),
        )
        .await;
        return;
    }

    if req.method == "GET" && req.path == "/icon.svg" {
        write_http_response(
            &mut stream,
            "200 OK",
            "image/svg+xml",
            &sec_headers,
            MISSION_CONTROL_ICON_SVG.as_bytes(),
        )
        .await;
        return;
    }

    if req.method == "GET" && req.path == "/" {
        let html = render_mission_control_html(preview_port, &control_token);
        write_http_response(
            &mut stream,
            "200 OK",
            "text/html; charset=utf-8",
            &sec_headers,
            html.as_bytes(),
        )
        .await;
        return;
    }

    if req.method == "GET" && req.path == "/api/summary" {
        let current_repo = active_repo.read().await.clone();
        let target_repo = query_param(req.query.as_deref(), "repo")
            .map(PathBuf::from)
            .filter(|p| p.is_dir())
            .unwrap_or_else(|| current_repo.clone());
        let live_state = read_live_state(&target_repo).ok().flatten();
        let snapshots = load_snapshots_for_repo(&target_repo, &current_repo, &store_lock).await;

        let (task_id, stage, verdict, score, needs_attention, active_subtasks, total_subtasks) =
            match live_state {
                Some(st) => {
                    let s_low = st.stage.to_ascii_lowercase();
                    let v_low = st.verdict.as_deref().unwrap_or("").to_ascii_lowercase();
                    let attn = s_low.contains("suspend")
                        || s_low.contains("await")
                        || s_low.contains("fail")
                        || v_low == "fail"
                        || v_low == "blocked";
                    let total = st.subtasks.len();
                    let active = st
                        .subtasks
                        .iter()
                        .filter(|sub| {
                            !matches!(sub.status.as_str(), "completed" | "done" | "failed")
                        })
                        .count();
                    (
                        Some(st.task_id),
                        st.stage,
                        st.verdict,
                        st.score,
                        attn,
                        active,
                        total,
                    )
                }
                None => (None, "idle".to_string(), None, None, false, 0, 0),
            };
        let min_headroom_pct = snapshots
            .iter()
            .map(|s| s.headroom_pct)
            .min()
            .unwrap_or(100);
        let slots = snapshots
            .into_iter()
            .map(|s| SlotSummaryItem {
                slot_id: s.slot.slot_id,
                vendor: s.slot.vendor,
                headroom_pct: s.headroom_pct,
                live_5h_remaining_pct: s.live_quota.as_ref().and_then(|q| q.primary_remaining_pct),
                live_weekly_remaining_pct: s
                    .live_quota
                    .as_ref()
                    .and_then(|q| q.secondary_remaining_pct),
            })
            .collect();
        let summary = SummaryPayload {
            active_repo: target_repo.display().to_string(),
            task_id,
            stage,
            verdict,
            score,
            needs_attention,
            active_subtasks,
            total_subtasks,
            min_headroom_pct,
            slots,
        };
        let body = serde_json::to_vec(&summary).unwrap_or_default();
        write_http_response(
            &mut stream,
            "200 OK",
            "application/json",
            &sec_headers,
            &body,
        )
        .await;
        return;
    }

    if req.method == "GET" && req.path == "/api/state" {
        let current_repo = active_repo.read().await.clone();
        let target_repo = query_param(req.query.as_deref(), "repo")
            .map(PathBuf::from)
            .filter(|p| p.is_dir())
            .unwrap_or_else(|| current_repo.clone());
        let live_state = read_live_state(&target_repo).ok().flatten();
        let recent_events = read_recent_live_events(&target_repo, 20);
        let snapshots = load_snapshots_for_repo(&target_repo, &current_repo, &store_lock).await;
        let mut projects = list_registered_projects();
        let active_str = target_repo.display().to_string();
        if !projects.contains(&active_str) {
            projects.insert(0, active_str.clone());
        }
        let payload = ControlStatePayload {
            active_repo: active_str,
            projects,
            live_state,
            recent_events,
            snapshots,
            preview_origin: format!("http://127.0.0.1:{preview_port}"),
            control_origin: format!("http://127.0.0.1:{control_port}"),
        };
        let body = serde_json::to_vec_pretty(&payload).unwrap_or_default();
        write_http_response(
            &mut stream,
            "200 OK",
            "application/json",
            &sec_headers,
            &body,
        )
        .await;
        return;
    }

    if req.method == "POST" && req.path == "/api/switch_repo" {
        if let Err((status, msg)) = check_write_auth(&req, control_port, &control_token) {
            write_http_response(&mut stream, status, "application/json", &sec_headers, msg).await;
            return;
        }
        let Ok(parsed) = serde_json::from_slice::<SwitchRepoBody>(&req.body) else {
            write_http_response(
                &mut stream,
                "400 Bad Request",
                "application/json",
                &sec_headers,
                br#"{"error":"invalid JSON repo payload"}"#,
            )
            .await;
            return;
        };
        let new_repo = PathBuf::from(&parsed.repo);
        if !new_repo.is_dir() {
            write_http_response(
                &mut stream,
                "400 Bad Request",
                "application/json",
                &sec_headers,
                br#"{"error":"repository directory does not exist"}"#,
            )
            .await;
            return;
        }
        let new_repo_canon = new_repo.canonicalize().unwrap_or(new_repo);
        register_project(&new_repo_canon);
        let db_path = new_repo_canon.join(".agent-kernel").join("kernel.db");
        let new_store = if db_path.is_file() {
            let db_url = format!("sqlite://{}", db_path.display());
            SqliteStore::connect(&db_url).await.ok()
        } else {
            None
        };
        {
            let mut r_guard = active_repo.write().await;
            *r_guard = new_repo_canon.clone();
        }
        {
            let mut s_guard = store_lock.write().await;
            *s_guard = new_store;
        }
        let body = serde_json::to_vec(&serde_json::json!({
            "switched": true,
            "active_repo": new_repo_canon.display().to_string()
        }))
        .unwrap_or_default();
        write_http_response(
            &mut stream,
            "200 OK",
            "application/json",
            &sec_headers,
            &body,
        )
        .await;
        return;
    }

    if req.method == "POST" && req.path == "/api/control" {
        if let Err((status, msg)) = check_write_auth(&req, control_port, &control_token) {
            write_http_response(&mut stream, status, "application/json", &sec_headers, msg).await;
            return;
        }
        let Ok(parsed) = serde_json::from_slice::<ControlRequestBody>(&req.body) else {
            write_http_response(
                &mut stream,
                "400 Bad Request",
                "application/json",
                &sec_headers,
                br#"{"error":"invalid JSON control payload"}"#,
            )
            .await;
            return;
        };
        if !matches!(
            parsed.action.as_str(),
            "pause" | "resume" | "inject_note" | "accept_current"
        ) {
            write_http_response(
                &mut stream,
                "400 Bad Request",
                "application/json",
                &sec_headers,
                br#"{"error":"unsupported control action"}"#,
            )
            .await;
            return;
        }
        let store_guard = store_lock.read().await;
        let rec: Option<ControlCommandRecord> = match *store_guard {
            Some(ref s) => s
                .enqueue_control_command(&parsed.task_id, &parsed.action, parsed.note.as_deref())
                .await
                .ok(),
            None => None,
        };
        let body = serde_json::to_vec(&serde_json::json!({
            "accepted": rec.is_some(),
            "command": rec
        }))
        .unwrap_or_default();
        write_http_response(
            &mut stream,
            "200 OK",
            "application/json",
            &sec_headers,
            &body,
        )
        .await;
        return;
    }

    write_http_response(
        &mut stream,
        "404 Not Found",
        "text/plain; charset=utf-8",
        &sec_headers,
        b"Not Found",
    )
    .await;
}

/// Starts two origin-isolated local HTTP servers:
/// - Control UI on `127.0.0.1:<control_port>` (requires `X-Kernel-Control-Token` + same-origin check on writes)
/// - Read-only Artifact Preview on `127.0.0.1:<preview_port>` (strict CSP, zero control routes)
pub async fn start_dual_port_servers(
    repo: PathBuf,
    db_url: String,
    preview_ref: Option<String>,
    control_port: u16,
    preview_port: u16,
) -> Result<RunningUiHandle> {
    let control_listener = TcpListener::bind(("127.0.0.1", control_port))
        .await
        .map_err(|e| KernelError::StoreError(format!("bind control ui: {e}")))?;
    let actual_control_port = control_listener
        .local_addr()
        .map_err(|e| KernelError::StoreError(e.to_string()))?
        .port();

    let preview_listener = TcpListener::bind(("127.0.0.1", preview_port))
        .await
        .map_err(|e| KernelError::StoreError(format!("bind preview ui: {e}")))?;
    let actual_preview_port = preview_listener
        .local_addr()
        .map_err(|e| KernelError::StoreError(e.to_string()))?
        .port();

    if actual_control_port == actual_preview_port {
        return Err(KernelError::StoreError(
            "control and preview servers must run on distinct ports".into(),
        ));
    }

    let control_token = uuid::Uuid::new_v4().to_string();
    register_project(&repo);
    let store = SqliteStore::connect(&db_url).await.ok();
    if let Some(ref s) = store {
        let _ = s.migrate().await;
    }
    let store_lock = Arc::new(RwLock::new(store));

    let (shutdown_tx, mut shutdown_rx) = oneshot::channel::<()>();
    let active_repo = Arc::new(RwLock::new(repo));
    let repo_ctrl = Arc::clone(&active_repo);
    let repo_prev = Arc::clone(&active_repo);
    let tok_ctrl = control_token.clone();

    tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = &mut shutdown_rx => break,
                res = control_listener.accept() => {
                    if let Ok((stream, _)) = res {
                        let r = Arc::clone(&repo_ctrl);
                        let s = Arc::clone(&store_lock);
                        let t = tok_ctrl.clone();
                        tokio::spawn(handle_control_connection(
                            stream,
                            r,
                            s,
                            actual_control_port,
                            actual_preview_port,
                            t,
                        ));
                    }
                }
                res = preview_listener.accept() => {
                    if let Ok((stream, _)) = res {
                        let r = repo_prev.read().await.clone();
                        let pref = preview_ref.clone();
                        tokio::spawn(handle_preview_connection(stream, r, pref));
                    }
                }
            }
        }
    });

    Ok(RunningUiHandle {
        control_port: actual_control_port,
        preview_port: actual_preview_port,
        control_origin: format!("http://127.0.0.1:{actual_control_port}"),
        preview_origin: format!("http://127.0.0.1:{actual_preview_port}"),
        control_token,
        shutdown_tx: Some(shutdown_tx),
    })
}
