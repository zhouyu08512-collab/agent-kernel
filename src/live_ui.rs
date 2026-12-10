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
use crate::memory::{
    append_memory_entry, list_memory_journal, parse_memory_entries, recall_for_prompt,
    tidy_expired_to_archive, undo_journal_entry,
};
use crate::quota::{QuotaLedger, SlotSnapshot};
use crate::runtime::{
    AssignmentMode, AssignmentRuntime, AssignmentStatus, EnqueueAssignmentRequest,
};
use crate::setup::{list_registered_projects, register_project};
use crate::skills_pkg::{
    deny_and_remove_staged_skill, export_sanitized_team_package, import_skill_markdown,
    list_skills, set_skill_status, SkillStatus,
};
use crate::steer::SteerBroker;
use crate::store::sqlite::{ControlCommandRecord, GateStatus, SqliteStore, TaskGateRecord};
use crate::store::KernelStore;
use crate::studio::{
    append_chat_message, clear_chat_history, delete_bot, execute_studio_chat_turn,
    list_workspace_files, load_bots, load_chat_history, read_workspace_file, save_bot,
    save_uploaded_attachment, undo_to_checkpoint, ChatMessage, RoleBot, StudioRunMap,
    StudioRunState,
};
use crate::telemetry::{propose_evolutions, EvolutionProposal};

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
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub reasoning_effort: Option<String>,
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
    #[serde(default)]
    pub pending_gate: Option<String>,
    #[serde(default)]
    pub review_dossier_path: Option<String>,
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
            pending_gate: None,
            review_dossier_path: None,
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
                    let model_tag = match (&sub.model, &sub.reasoning_effort) {
                        (Some(m), Some(e)) => format!(" [{m} ({e})]"),
                        (Some(m), None) => format!(" [{m}]"),
                        (None, Some(e)) => format!(" [effort={e}]"),
                        (None, None) => String::new(),
                    };
                    println!(
                        "  - [{}] {} (slot={:?}{}, tokens={})",
                        sub.status, sub.id, sub.slot_id, model_tag, sub.tokens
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
    } else if lower.ends_with(".webp") {
        "image/webp"
    } else if lower.ends_with(".gif") {
        "image/gif"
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

fn is_forbidden_preview_rel(rel: &str) -> bool {
    rel == ".git"
        || rel.starts_with(".git/")
        || rel.ends_with(".db")
        || rel.ends_with(".db-wal")
        || rel.ends_with(".db-shm")
        || rel.ends_with(".env")
        || rel.contains("/.env")
}

async fn handle_preview_connection(
    mut stream: TcpStream,
    repo: PathBuf,
    explicit_ref: Option<String>,
    control_port: u16,
) {
    let Some(req) = read_http_request(&mut stream).await else {
        return;
    };
    let csp_val = format!(
        "default-src 'self' 'unsafe-inline' 'unsafe-eval' data: blob:; connect-src 'none'; frame-ancestors http://127.0.0.1:{control_port};"
    );
    let csp_headers = [
        ("Content-Security-Policy", csp_val.as_str()),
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
        let mut files = git_list_preview_files(&repo, &git_ref).await;
        if explicit_ref.is_none() {
            let live_ws = list_workspace_files(&repo);
            for f in live_ws
                .preview_html_files
                .into_iter()
                .chain(live_ws.doc_files)
                .chain(live_ws.upload_files)
            {
                if !files.contains(&f) {
                    files.push(f);
                }
            }
        }
        let body_list = if files.is_empty() {
            "<p style='color:#94a3b8'>No previewable HTML/SVG/PNG/MD files found yet / 暂无可预览产物，向 @设计师 发送想法即可实时生成。</p>".to_string()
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
             <h2 style='margin-top:0'>Isolated Artifact Preview / 隔离产物只读预览 · Live Workspace ({git_ref})</h2>{body_list}</body></html>"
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
    if rel.starts_with(".agent-kernel/review/") || rel.starts_with(".agent-kernel/uploads/") {
        let ak_root = repo.join(".agent-kernel");
        if let (Ok(canon_root), Ok(canon_file)) =
            (ak_root.canonicalize(), repo.join(&rel).canonicalize())
        {
            if canon_file.starts_with(&canon_root) && canon_file.is_file() {
                if let Ok(bytes) = tokio::fs::read(&canon_file).await {
                    write_http_response(
                        &mut stream,
                        "200 OK",
                        content_type_for_path(&rel),
                        &csp_headers,
                        &bytes,
                    )
                    .await;
                    return;
                }
            }
        }
        write_http_response(
            &mut stream,
            "404 Not Found",
            "text/plain; charset=utf-8",
            &csp_headers,
            b"Artifact not found",
        )
        .await;
        return;
    }
    if explicit_ref.is_none() && !is_forbidden_preview_rel(&rel) {
        if let (Ok(canon_repo), Ok(canon_file)) =
            (repo.canonicalize(), repo.join(&rel).canonicalize())
        {
            if canon_file.starts_with(&canon_repo) && canon_file.is_file() {
                if let Ok(bytes) = tokio::fs::read(&canon_file).await {
                    write_http_response(
                        &mut stream,
                        "200 OK",
                        content_type_for_path(&rel),
                        &csp_headers,
                        &bytes,
                    )
                    .await;
                    return;
                }
            }
        }
    }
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
    pending_gates: Vec<TaskGateRecord>,
    evolution_proposals: Vec<EvolutionProposal>,
    preview_origin: String,
    control_origin: String,
}

/// Builds a Google A2UI v1.0 declarative JSON message stream (`createSurface`,
/// `updateComponents`, `updateDataModel`) for strict catalog rendering without raw HTML/JS injection.
pub fn build_a2ui_surface_messages(
    active_repo: &Path,
    live_state: Option<&LiveTaskState>,
    snapshots: &[SlotSnapshot],
    proposals: &[EvolutionProposal],
    preview_port: u16,
) -> serde_json::Value {
    let preview_url = format!("http://127.0.0.1:{preview_port}/");
    let min_headroom = snapshots
        .iter()
        .map(|s| s.headroom_pct)
        .min()
        .unwrap_or(100);
    let task_id = live_state.map(|s| s.task_id.as_str()).unwrap_or("idle");
    let stage = live_state.map(|s| s.stage.as_str()).unwrap_or("idle");
    let goal = live_state
        .map(|s| s.goal.as_str())
        .unwrap_or("No active task in repository");
    let verdict = live_state
        .and_then(|s| s.verdict.as_deref())
        .unwrap_or("pending");
    let score_text = live_state
        .and_then(|s| s.score)
        .map(|v| format!("{v:.2}"))
        .unwrap_or_else(|| "-".to_string());
    let pending_gate = live_state
        .and_then(|s| s.pending_gate.as_deref())
        .unwrap_or("none");
    let review_dossier = live_state
        .and_then(|s| s.review_dossier_path.as_deref())
        .unwrap_or("-");
    let top_evo = proposals
        .first()
        .map(|p| format!("[{}] {} ({})", p.priority, p.friction_code, p.occurrences))
        .unwrap_or_else(|| "No telemetry friction hotspots".to_string());

    serde_json::json!([
        {
            "version": "v1.0",
            "createSurface": {
                "surfaceId": "mission_control",
                "catalogId": "https://a2ui.org/specification/v1_0/catalogs/basic/catalog.json"
            }
        },
        {
            "version": "v1.0",
            "updateComponents": {
                "surfaceId": "mission_control",
                "components": [
                    {
                        "id": "root",
                        "component": "Column",
                        "children": ["taskCard", "quotaCard", "actionsRow"]
                    },
                    {
                        "id": "taskCard",
                        "component": "Card",
                        "title": "Active Swarm Surface",
                        "children": ["goalText", "stageBadge", "evolutionText"]
                    },
                    {
                        "id": "goalText",
                        "component": "Text",
                        "text": { "@path": "/task/goal" }
                    },
                    {
                        "id": "stageBadge",
                        "component": "Badge",
                        "label": { "@path": "/task/summaryLine" }
                    },
                    {
                        "id": "evolutionText",
                        "component": "Text",
                        "text": { "@path": "/evolution/topSummary" }
                    },
                    {
                        "id": "quotaCard",
                        "component": "Card",
                        "title": "Pool Minimum Headroom",
                        "children": ["headroomProgress"]
                    },
                    {
                        "id": "headroomProgress",
                        "component": "Progress",
                        "value": { "@path": "/quotas/minHeadroomPct" },
                        "max": 100
                    },
                    {
                        "id": "actionsRow",
                        "component": "Row",
                        "children": ["pauseBtn", "resumeBtn", "approveGateBtn", "rejectGateBtn", "acceptBtn", "previewLink"]
                    },
                    {
                        "id": "pauseBtn",
                        "component": "Button",
                        "label": "Pause",
                        "action": { "type": "control", "controlAction": "pause" }
                    },
                    {
                        "id": "resumeBtn",
                        "component": "Button",
                        "label": "Resume",
                        "action": { "type": "control", "controlAction": "resume" }
                    },
                    {
                        "id": "acceptBtn",
                        "component": "Button",
                        "label": "Accept Current",
                        "action": { "type": "control", "controlAction": "accept_current" }
                    },
                    {
                        "id": "approveGateBtn",
                        "component": "Button",
                        "label": "Approve Gate",
                        "action": { "type": "control", "controlAction": "approve_gate" }
                    },
                    {
                        "id": "rejectGateBtn",
                        "component": "Button",
                        "label": "Reject Gate",
                        "action": { "type": "control", "controlAction": "reject_gate" }
                    },
                    {
                        "id": "previewLink",
                        "component": "Link",
                        "label": "Open Isolated Preview",
                        "href": { "@path": "/repo/previewUrl" }
                    }
                ]
            }
        },
        {
            "version": "v1.0",
            "updateDataModel": {
                "surfaceId": "mission_control",
                "path": "/",
                "value": {
                    "repo": {
                        "path": active_repo.display().to_string(),
                        "previewUrl": preview_url
                    },
                    "task": {
                        "id": task_id,
                        "stage": stage,
                        "goal": goal,
                        "verdict": verdict,
                        "score": score_text,
                        "pendingGate": pending_gate,
                        "reviewDossierPath": review_dossier,
                        "summaryLine": format!("task={task_id} · stage={stage} · gate={pending_gate} · verdict={verdict} · score={score_text}")
                    },
                    "quotas": {
                        "minHeadroomPct": min_headroom,
                        "slotCount": snapshots.len()
                    },
                    "evolution": {
                        "proposalCount": proposals.len(),
                        "topSummary": top_evo
                    }
                }
            }
        }
    ])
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
<meta name="color-scheme" content="light dark">
<script>try{{document.querySelector('meta[name="color-scheme"]').content=localStorage.getItem("color-scheme")??"light dark"}}catch(_){{}}</script>
<title>agent-kernel Mission Control</title>
<link rel="manifest" href="/manifest.json">
<link rel="icon" href="/icon.svg" type="image/svg+xml">
<style>
  :root {{
    color-scheme: light dark;
    &:has(> head > meta[name="color-scheme"][content="dark"]) {{
      color-scheme: dark;
    }}
    &:has(> head > meta[name="color-scheme"][content="light"]) {{
      color-scheme: light;
    }}

    --bg-light: #f5f5f7;
    --bg-dark: #1c1c1e;
    --surface-light: #ffffff;
    --surface-dark: #2c2c2e;
    --surface2-light: #f0f0f3;
    --surface2-dark: #3a3a3c;
    --border-light: rgba(0, 0, 0, 0.09);
    --border-dark: rgba(255, 255, 255, 0.12);
    --text-light: #1d1d1f;
    --text-dark: #f5f5f7;
    --muted-light: #6e6e73;
    --muted-dark: #a1a1a6;
    --track-light: #e5e5ea;
    --track-dark: #3a3a3c;
    --accent-light: #007aff;
    --accent-dark: #0a84ff;
    --green-light: #28a745;
    --green-dark: #30d158;
    --amber-light: #d97706;
    --amber-dark: #ffd60a;
    --red-light: #dc2626;
    --red-dark: #ff453a;

    --bg: var(--bg-light);
    --surface: var(--surface-light);
    --surface2: var(--surface2-light);
    --border: var(--border-light);
    --text: var(--text-light);
    --muted: var(--muted-light);
    --track: var(--track-light);
    --accent: var(--accent-light);
    --green: var(--green-light);
    --amber: var(--amber-light);
    --red: var(--red-light);

    @media (prefers-color-scheme: dark) {{
      --bg: var(--bg-dark);
      --surface: var(--surface-dark);
      --surface2: var(--surface2-dark);
      --border: var(--border-dark);
      --text: var(--text-dark);
      --muted: var(--muted-dark);
      --track: var(--track-dark);
      --accent: var(--accent-dark);
      --green: var(--green-dark);
      --amber: var(--amber-dark);
      --red: var(--red-dark);
    }}

    @supports (color: light-dark(white, black)) {{
      --bg: light-dark(var(--bg-light), var(--bg-dark));
      --surface: light-dark(var(--surface-light), var(--surface-dark));
      --surface2: light-dark(var(--surface2-light), var(--surface2-dark));
      --border: light-dark(var(--border-light), var(--border-dark));
      --text: light-dark(var(--text-light), var(--text-dark));
      --muted: light-dark(var(--muted-light), var(--muted-dark));
      --track: light-dark(var(--track-light), var(--track-dark));
      --accent: light-dark(var(--accent-light), var(--accent-dark));
      --green: light-dark(var(--green-light), var(--green-dark));
      --amber: light-dark(var(--amber-light), var(--amber-dark));
      --red: light-dark(var(--red-light), var(--red-dark));
    }}

    accent-color: var(--accent);
  }}

  * {{ box-sizing: border-box; }}
  body {{
    margin: 0;
    min-height: 100dvh;
    background: var(--bg);
    color: var(--text);
    font-family: -apple-system, BlinkMacSystemFont, "SF Pro Text", "PingFang SC", "Segoe UI", system-ui, sans-serif;
    font-size: 13px;
    line-height: 1.45;
    display: flex;
    flex-direction: column;
  }}

  /* Apple macOS Sequoia / Magpie-style translucent top toolbar */
  .topbar {{
    position: sticky;
    top: 0;
    z-index: 20;
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 10px;
    padding: 8px 14px;
    min-height: 48px;
    background: color-mix(in srgb, var(--surface) 84%, transparent);
    backdrop-filter: blur(16px);
    -webkit-backdrop-filter: blur(16px);
    border-bottom: 1px solid var(--border);
  }}
  .top-left {{ display: flex; align-items: center; gap: 8px; min-width: 0; }}
  .brand-dot {{
    width: 22px; height: 22px; border-radius: 6px;
    background: var(--text); color: var(--surface);
    display: inline-flex; align-items: center; justify-content: center;
    font-weight: 800; font-size: 10px; flex-shrink: 0;
  }}
  .brand-label {{ font-weight: 600; font-size: 13px; white-space: nowrap; display: none; }}
  @media (min-width: 720px) {{ .brand-label {{ display: inline; }} }}
  select, input, button {{
    font-family: inherit;
    font-size: 12px;
    color: var(--text);
    background: var(--surface);
    border: 1px solid var(--border);
    border-radius: 8px;
    padding: 5px 9px;
  }}
  select.repo-pill {{
    background: var(--surface2);
    border-color: transparent;
    max-width: 170px;
    font-weight: 500;
    border-radius: 8px;
  }}
  button {{ cursor: pointer; font-weight: 500; transition: opacity .15s, background .15s; }}
  button:focus-visible, a:focus-visible, select:focus-visible, input:focus-visible {{
    outline: 2px solid var(--accent);
    outline-offset: 2px;
  }}

  /* Segmented Tab Bar (single-row horizontal scroll, ARIA tabs compliant) */
  .tablist {{
    display: flex;
    align-items: center;
    gap: 2px;
    overflow-x: auto;
    scrollbar-width: none;
    background: var(--surface2);
    padding: 3px;
    border-radius: 9px;
    max-width: 100%;
  }}
  .tablist::-webkit-scrollbar {{ display: none; }}
  .tablist button[role="tab"] {{
    flex: none;
    position: relative;
    border: none;
    background: transparent;
    color: var(--muted);
    padding: 4px 11px;
    border-radius: 7px;
    font-size: 12px;
    font-weight: 500;
    white-space: nowrap;
  }}
  .tablist button[role="tab"][aria-selected="true"] {{
    background: var(--surface);
    color: var(--text);
    font-weight: 600;
    box-shadow: 0 1px 2px rgba(0, 0, 0, 0.08);
  }}
  .tablist button[role="tab"][aria-selected="true"]::after {{
    content: "";
    position: absolute;
    inset: auto 10px 1px;
    border-block-end: 2px solid var(--accent);
  }}

  .top-right {{ display: flex; align-items: center; gap: 5px; flex-shrink: 0; }}
  .icon-btn {{
    display: inline-flex; align-items: center; justify-content: center;
    gap: 4px; text-decoration: none;
    background: var(--surface); color: var(--text);
    border: 1px solid var(--border); border-radius: 999px;
    padding: 4px 9px; font-size: 12px; font-weight: 500;
    white-space: nowrap;
  }}
  .icon-btn:hover, button.icon-btn:hover {{ background: var(--surface2); }}
  .accent-circle {{
    background: color-mix(in srgb, var(--accent) 14%, var(--surface));
    color: var(--accent);
    border-color: color-mix(in srgb, var(--accent) 32%, transparent);
  }}

  /* Main Container */
  .main-wrap {{
    width: 100%;
    max-width: 820px;
    margin: 0 auto;
    padding: 14px 16px 24px;
    flex: 1;
  }}
  .panels-stack {{
    display: grid;
    grid-template-columns: minmax(0, 1fr);
  }}
  .panels-stack > [role="tabpanel"] {{
    grid-area: 1 / 1;
  }}
  .panel-inner {{
    display: flex;
    flex-direction: column;
    gap: 12px;
  }}
  .lead-copy {{
    color: var(--muted);
    font-size: 12.5px;
    margin: 0;
  }}
  .section-bar {{
    display: flex;
    justify-content: space-between;
    align-items: center;
    gap: 8px;
    font-size: 12px;
    color: var(--muted);
  }}

  /* Magpie-style white grouped inset card & rows */
  .group-card {{
    background: var(--surface);
    border: 1px solid var(--border);
    border-radius: 14px;
    overflow: hidden;
    box-shadow: 0 1px 3px rgba(0, 0, 0, 0.03);
  }}
  .inset-row {{
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 12px;
    padding: 11px 14px;
    border-bottom: 1px solid var(--border);
  }}
  .inset-row:last-child {{ border-bottom: none; }}
  .row-left {{ display: flex; align-items: center; gap: 11px; min-width: 0; flex: 1; }}
  .avatar {{
    width: 30px; height: 30px; border-radius: 8px;
    display: inline-flex; align-items: center; justify-content: center;
    font-weight: 700; font-size: 12px; flex-shrink: 0;
    background: var(--surface2); color: var(--text);
  }}
  .avatar.openai {{ background: rgba(16, 163, 127, 0.14); color: #10a37f; }}
  .avatar.antigravity {{ background: rgba(0, 122, 255, 0.14); color: var(--accent); }}
  .avatar.google {{ background: rgba(217, 119, 6, 0.14); color: var(--amber); }}
  .row-title {{ font-weight: 600; font-size: 13px; color: var(--text); }}
  .row-sub {{
    font-size: 11.5px; color: var(--muted);
    white-space: nowrap; overflow: hidden; text-overflow: ellipsis;
  }}
  .status-dot {{
    display: inline-block; width: 7px; height: 7px; border-radius: 50%; margin-right: 4px;
    background: var(--green);
  }}
  .status-dot.warn {{ background: var(--amber); }}
  .status-dot.err {{ background: var(--red); }}
  .row-right {{ display: flex; align-items: center; gap: 10px; flex-shrink: 0; }}
  .chip-pill {{
    background: var(--surface2);
    color: var(--text);
    border-radius: 999px;
    padding: 3px 9px;
    font-size: 11.5px;
    font-weight: 500;
  }}
  .chip-pill.ok {{ background: color-mix(in srgb, var(--green) 15%, var(--surface)); color: var(--green); }}
  .chip-pill.warn {{ background: color-mix(in srgb, var(--amber) 16%, var(--surface)); color: var(--amber); }}
  .chip-pill.err {{ background: color-mix(in srgb, var(--red) 15%, var(--surface)); color: var(--red); }}

  /* Native HTML switch attribute + accessible focus ring */
  input[type="checkbox"][switch] {{
    accent-color: var(--text);
    margin: 0;
    cursor: pointer;
    width: 34px;
    height: 20px;
  }}
  input[type="checkbox"][switch]:focus-visible {{
    outline: 3px solid var(--accent);
    outline-offset: 3px;
  }}

  .group-footer {{
    display: flex;
    justify-content: space-between;
    align-items: center;
    padding: 9px 14px;
    background: color-mix(in srgb, var(--surface2) 45%, var(--surface));
    border-top: 1px solid var(--border);
    font-size: 12px;
    color: var(--muted);
  }}
  .ghost-btn {{
    background: transparent;
    border: none;
    color: var(--muted);
    padding: 3px 6px;
    font-size: 12px;
  }}
  .ghost-btn:hover {{ color: var(--text); }}

  /* Native progress bars (separate -webkit- and -moz- rules per modern-web-guidance) */
  .quota-block {{ padding: 12px 14px; border-bottom: 1px solid var(--border); }}
  .quota-block:last-child {{ border-bottom: none; }}
  .quota-meta {{ display: flex; justify-content: space-between; font-size: 12px; margin-bottom: 5px; }}
  progress {{
    --bar-fill: var(--green);
    --progress-bar-radius: 999px;
    appearance: none;
    border: 0 solid;
    overflow: clip;
    width: 100%;
    height: 7px;
    border-radius: var(--progress-bar-radius);
    background: var(--track);
    display: block;
    margin: 5px 0 8px;
  }}
  progress.p-warn {{ --bar-fill: var(--amber); }}
  progress.p-err {{ --bar-fill: var(--red); }}
  progress::-webkit-progress-bar {{ background: transparent; }}
  progress::-webkit-progress-value {{
    background: var(--bar-fill);
    border-radius: var(--progress-bar-radius);
    transition: inline-size 0.25s;
  }}
  progress::-moz-progress-bar {{
    background: var(--bar-fill);
    border-radius: var(--progress-bar-radius);
    transition: inline-size 0.25s;
  }}

  /* Steering controls */
  .steer-wrap {{ padding: 12px 14px; display: flex; flex-wrap: wrap; gap: 7px; }}
  .steer-wrap input {{ flex: 1; min-width: 180px; border-radius: 8px; padding: 6px 10px; }}
  .btn-apple {{ background: var(--accent); border-color: var(--accent); color: #fff; font-weight: 600; }}
  .btn-warn {{ background: color-mix(in srgb, var(--amber) 18%, var(--surface)); border-color: color-mix(in srgb, var(--amber) 40%, transparent); color: var(--text); }}
  .btn-good {{ background: color-mix(in srgb, var(--green) 18%, var(--surface)); border-color: color-mix(in srgb, var(--green) 40%, transparent); color: var(--text); }}
  .btn-danger {{ background: color-mix(in srgb, var(--red) 16%, var(--surface)); border-color: color-mix(in srgb, var(--red) 42%, transparent); color: var(--text); }}
  .gate-banner {{
    display: none;
    margin-bottom: 12px;
    background: color-mix(in srgb, var(--amber) 10%, var(--surface));
    border: 1px solid color-mix(in srgb, var(--amber) 45%, transparent);
    border-radius: 14px;
    padding: 12px 14px;
  }}
  .gate-banner-top {{ display: flex; justify-content: space-between; align-items: center; gap: 10px; flex-wrap: wrap; }}
  .gate-banner-actions {{ display: flex; gap: 7px; align-items: center; flex-wrap: wrap; margin-top: 9px; }}

  /* File chips & A2UI surface styles */
  .files-list {{ display: flex; flex-wrap: wrap; gap: 6px; padding: 12px 14px; }}
  .file-chip {{
    text-decoration: none; color: var(--accent);
    background: color-mix(in srgb, var(--accent) 10%, var(--surface));
    border: 1px solid color-mix(in srgb, var(--accent) 28%, transparent);
    padding: 4px 9px; border-radius: 8px; font-size: 11.5px;
    font-family: ui-monospace, SFMono-Regular, Menlo, monospace;
  }}
  .a2ui-col {{ display: flex; flex-direction: column; gap: 10px; }}
  .a2ui-row {{ display: flex; flex-wrap: wrap; gap: 8px; align-items: center; padding: 10px 14px; }}
  .a2ui-card-hd {{ padding: 10px 14px 4px; font-size: 11.5px; font-weight: 600; color: var(--muted); }}
  .a2ui-card-bd {{ padding: 0 14px 12px; display: flex; flex-direction: column; gap: 6px; }}
  .mono {{ font-family: ui-monospace, SFMono-Regular, Menlo, monospace; font-size: 11.5px; }}
  .muted {{ color: var(--muted); }}

  .bottom-strip {{
    border-top: 1px solid var(--border);
    background: color-mix(in srgb, var(--surface) 88%, transparent);
    padding: 9px 16px;
    display: flex;
    justify-content: space-between;
    align-items: center;
    gap: 10px;
    font-size: 11.5px;
    color: var(--muted);
  }}
  .toast {{
    position: fixed; right: 16px; bottom: 48px; z-index: 30;
    background: var(--text); color: var(--surface);
    padding: 7px 13px; border-radius: 9px;
    display: none; font-size: 12px; font-weight: 500;
    box-shadow: 0 8px 24px rgba(0, 0, 0, 0.22);
  }}
</style>
</head>
<body>
  <header class="topbar">
    <div class="top-left">
      <span class="brand-dot">AK</span>
      <span class="brand-label" data-i18n="brand">Mission Control</span>
      <select id="repoSelect" class="repo-pill" onchange="switchRepo(this.value)" aria-label="Active repository"></select>
    </div>

    <div class="tablist" role="tablist" aria-label="Mission Control sections">
      <button type="button" role="tab" id="tab-agent" aria-selected="true" tabindex="0" data-panel="panel-agent" data-i18n="tabAgent">Agent</button>
      <button type="button" role="tab" id="tab-sessions" aria-selected="false" tabindex="-1" data-panel="panel-sessions" data-i18n="tabSessions">Sessions</button>
      <button type="button" role="tab" id="tab-quotas" aria-selected="false" tabindex="-1" data-panel="panel-quotas" data-i18n="tabQuotas">Quotas</button>
      <button type="button" role="tab" id="tab-preview" aria-selected="false" tabindex="-1" data-panel="panel-preview" data-i18n="tabPreview">Preview</button>
      <button type="button" role="tab" id="tab-evolve" aria-selected="false" tabindex="-1" data-panel="panel-evolve" data-i18n="tabEvolve">Evolve</button>
    </div>

    <div class="top-right">
      <a class="icon-btn accent-circle" href="http://127.0.0.1:{preview_port}/" target="_blank" rel="noopener" title="Open isolated preview">↗ <span data-i18n="previewBtn">Preview</span></a>
      <button type="button" class="icon-btn" onclick="refresh()" title="Refresh">↻</button>
      <button type="button" class="icon-btn" id="themeBtn" onclick="toggleTheme()" title="Switch Light / Dark theme">☀</button>
      <button type="button" class="icon-btn" id="langBtn" onclick="toggleLang()" title="Switch language / 切换语言">中文 / EN</button>
    </div>
  </header>

  <main class="main-wrap">
    <section class="gate-banner" id="gateBannerCard" role="region" aria-live="polite">
      <div class="gate-banner-top">
        <div>
          <div class="row-title" id="gateBannerTitle" data-i18n="gateTitle">Approval Gate Pending</div>
          <div class="row-sub mono" id="gateBannerMeta"></div>
        </div>
        <span class="chip-pill p-warn" id="gateBannerBadge">pending</span>
      </div>
      <div class="gate-banner-actions">
        <a class="file-chip" id="gateDossierLink" href="#" target="_blank" rel="noopener" style="display:none"></a>
        <button type="button" class="btn-good" data-i18n="gateApprove" onclick="sendGateCmd('approve_gate')">Approve Gate</button>
        <button type="button" class="btn-danger" data-i18n="gateReject" onclick="sendGateCmd('reject_gate')">Reject</button>
      </div>
    </section>
    <div class="panels-stack">
      <section role="tabpanel" id="panel-agent" aria-labelledby="tab-agent" tabindex="0">
        <div class="panel-inner">
          <p class="lead-copy" data-i18n="agentLead">Connected local &amp; cloud slots automatically route tasks according to real 5h/weekly headroom and cache affinity.</p>
          <div class="section-bar">
            <span id="agentSummaryLine">-</span>
            <span class="chip-pill" id="overallHeadroomPill">100%</span>
          </div>
          <div class="group-card">
            <div id="agentRows"></div>
            <div class="group-footer">
              <button type="button" class="ghost-btn" id="expandSlotsBtn" onclick="toggleExpandSlots()"></button>
              <span class="mono" id="slotPoolTag"></span>
            </div>
          </div>
        </div>
      </section>

      <section role="tabpanel" id="panel-sessions" aria-labelledby="tab-sessions" hidden="until-found">
        <div class="panel-inner">
          <div class="group-card">
            <div class="inset-row">
              <div class="row-left">
                <div>
                  <div class="row-title" id="taskGoal">No active live task yet.</div>
                  <div class="row-sub mono" id="taskMeta"></div>
                </div>
              </div>
              <div class="row-right">
                <span class="chip-pill" id="stageBadge">idle</span>
              </div>
            </div>
            <div class="steer-wrap">
              <input id="note" data-i18n-placeholder="notePlaceholder" placeholder="Inject steering note for active swarm...">
              <button type="button" class="btn-apple" data-i18n="btnInject" onclick="sendCmd('inject_note')">Inject Note</button>
              <button type="button" class="btn-warn" data-i18n="btnPause" onclick="sendCmd('pause')">Pause</button>
              <button type="button" data-i18n="btnResume" onclick="sendCmd('resume')">Resume</button>
              <button type="button" class="btn-danger" data-i18n="btnCancel" onclick="sendCmd('cancel')">Cancel</button>
              <button type="button" class="btn-good" data-i18n="btnAccept" onclick="sendCmd('accept_current')">Accept</button>
            </div>
          </div>

          <div class="section-bar">
            <span data-i18n="subtasksTitle">Subtask Swimlanes</span>
            <span class="mono" id="subtaskCount">0/0</span>
          </div>
          <div class="group-card" id="subtasksList"></div>

          <div class="section-bar">
            <span data-i18n="eventsTitle">Recent Live Events</span>
            <span data-i18n="poll2s">2s poll</span>
          </div>
          <div class="group-card" id="eventsList"></div>
        </div>
      </section>

      <section role="tabpanel" id="panel-quotas" aria-labelledby="tab-quotas" hidden="until-found">
        <div class="panel-inner">
          <p class="lead-copy" data-i18n="quotasLead">Real provider quotas synced from official rollout / usage telemetry.</p>
          <div class="group-card" id="quotaGrid"></div>
        </div>
      </section>

      <section role="tabpanel" id="panel-preview" aria-labelledby="tab-preview" hidden="until-found">
        <div class="panel-inner">
          <div class="group-card">
            <div class="inset-row">
              <div class="row-title" data-i18n="digestTitle">Round Digest &amp; Isolated Previews</div>
              <span class="mono muted" id="digestSha"></span>
            </div>
            <div id="digestFiles" class="files-list"></div>
          </div>
          <div class="section-bar">
            <span data-i18n="a2uiTitle">A2UI v1.0 Declarative Surface</span>
            <span class="mono">GET /api/a2ui/surface</span>
          </div>
          <div id="a2uiMount"></div>
        </div>
      </section>

      <section role="tabpanel" id="panel-evolve" aria-labelledby="tab-evolve" hidden="until-found">
        <div class="panel-inner">
          <p class="lead-copy" data-i18n="evolveLead">Actionable evolution proposals generated from scrubbed local flight blackbox telemetry (human-gated).</p>
          <div class="group-card" id="evolveList"></div>
        </div>
      </section>
    </div>
  </main>

  <footer class="bottom-strip">
    <span class="mono" id="footerRepo">-</span>
    <span data-i18n="footerHint">CLI: agent-kernel doctor --fix · evolve-propose</span>
  </footer>

  <div id="toast" class="toast" role="status" aria-live="polite"></div>

<script>
const TOKEN = "{control_token}";
const PREVIEW_ORIGIN = "http://127.0.0.1:{preview_port}";
let currentTask = "active";
let expandSlots = false;
const COLLAPSED_SLOT_COUNT = 3;

const I18N = {{
  en: {{
    brand: "Mission Control",
    tabAgent: "Agent",
    tabSessions: "Sessions",
    tabQuotas: "Quotas",
    tabPreview: "Preview",
    tabEvolve: "Evolve",
    previewBtn: "Preview",
    agentLead: "Connected local & cloud slots automatically route tasks according to real 5h/weekly headroom and cache affinity.",
    quotasLead: "Real provider quotas synced from official rollout / usage telemetry.",
    evolveLead: "Actionable evolution proposals generated from scrubbed local flight blackbox telemetry (human-gated).",
    a2uiTitle: "A2UI v1.0 Declarative Surface",
    notePlaceholder: "Inject steering note for active swarm...",
    btnInject: "Inject Note",
    btnPause: "Pause",
    btnResume: "Resume",
    btnCancel: "Cancel",
    btnAccept: "Accept",
    gateTitle: "Human Approval Gate Pending",
    gateApprove: "Approve Gate",
    gateReject: "Reject",
    gateDossier: "Review Dossier",
    subtasksTitle: "Subtask Swimlanes",
    digestTitle: "Round Digest & Isolated Previews",
    eventsTitle: "Recent Live Events",
    poll2s: "2s poll",
    noTaskPrefix: "No active task in ",
    noSubtasks: "No subtasks recorded yet.",
    noQuotas: "No quota snapshots in kernel.db yet. Run `agent-kernel doctor --fix`.",
    noPreviewFiles: "No previewable HTML/SVG/PNG/MD files in current digest yet.",
    noEvents: "No live events yet.",
    noProposals: "No friction hotspots recorded in telemetry yet.",
    showMorePrefix: "Show ",
    showMoreSuffix: " more",
    collapseRows: "Show less",
    allReady: "Connected",
    tightQuota: "Tight quota",
    offlineSlot: "Cooldown / Offline",
    label5h: "5h",
    labelWeekly: "Weekly",
    labelHeadroom: "headroom",
    filesSuffix: "files",
    footerHint: "CLI: agent-kernel doctor --fix · evolve-propose",
    toastSwitched: "Switched active repository",
    toastSwitchFail: "Failed to switch repo",
    toastSent: "Sent: ",
    toastRejected: "Rejected: "
  }},
  zh: {{
    brand: "任务控制台",
    tabAgent: "Agent",
    tabSessions: "会话",
    tabQuotas: "用量",
    tabPreview: "产物",
    tabEvolve: "进化",
    previewBtn: "预览",
    agentLead: "打开接入后，agent-kernel 根据各平台真实 5 小时/每周剩余额度与缓存亲和度自动路由子任务与异构审查。",
    quotasLead: "从 Codex rollout / agy usage 同步的真实官方额度与恢复时间戳。",
    evolveLead: "基于本地脱敏飞行黑匣子（telemetry）自动聚类并生成的人类把关演化提案，不擅自修改主干。",
    a2uiTitle: "A2UI v1.0 声明式界面流",
    notePlaceholder: "输入人工纠偏指令注入当前任务...",
    btnInject: "注入指令",
    btnPause: "暂停",
    btnResume: "继续",
    btnCancel: "中止",
    btnAccept: "签收当前",
    gateTitle: "人工放行闸门待确认",
    gateApprove: "批准放行 (Approve Gate)",
    gateReject: "打回修订 (Reject)",
    gateDossier: "查看审阅包",
    subtasksTitle: "子任务并发泳道",
    digestTitle: "本轮产物摘要与隔离预览",
    eventsTitle: "实时事件流",
    poll2s: "每2秒刷新",
    noTaskPrefix: "当前仓库暂无运行中任务：",
    noSubtasks: "暂无子任务记录。",
    noQuotas: "kernel.db 暂无额度快照，请先运行 `agent-kernel doctor --fix`。",
    noPreviewFiles: "本轮暂无可预览的 HTML/SVG/PNG/MD 文件。",
    noEvents: "暂无实时事件。",
    noProposals: "本地遥测黑匣子暂无异常摩擦热点。",
    showMorePrefix: "显示其余 ",
    showMoreSuffix: " 个",
    collapseRows: "收起列表",
    allReady: "已接入",
    tightQuota: "额度紧张",
    offlineSlot: "冷却中",
    label5h: "5小时",
    labelWeekly: "每周",
    labelHeadroom: "可用余量",
    filesSuffix: "个文件",
    footerHint: "命令：agent-kernel doctor --fix · evolve-propose",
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

function systemPrefersDark() {{
  return window.matchMedia && window.matchMedia("(prefers-color-scheme: dark)").matches;
}}

function effectiveScheme() {{
  const meta = document.querySelector('meta[name="color-scheme"]');
  const c = meta ? meta.content : "light dark";
  if (c === "dark" || c === "light") return c;
  return systemPrefersDark() ? "dark" : "light";
}}

function updateThemeBtn() {{
  const btn = document.getElementById("themeBtn");
  if (!btn) return;
  btn.textContent = effectiveScheme() === "dark" ? "☾" : "☀";
}}

function toggleTheme() {{
  const target = effectiveScheme() === "dark" ? "light" : "dark";
  const sysDark = systemPrefersDark();
  const matchesSys = (target === "dark" && sysDark) || (target === "light" && !sysDark);
  try {{
    if (matchesSys) localStorage.removeItem("color-scheme");
    else localStorage.setItem("color-scheme", target);
  }} catch (_) {{}}
  document.querySelector('meta[name="color-scheme"]').content = matchesSys ? "light dark" : target;
  updateThemeBtn();
}}

window.addEventListener("storage", (e) => {{
  if (e.key === "color-scheme") {{
    document.querySelector('meta[name="color-scheme"]').content = e.newValue ?? "light dark";
    updateThemeBtn();
  }}
}});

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
  updateThemeBtn();
}}

function toggleLang() {{
  lang = lang === "zh" ? "en" : "zh";
  try {{ localStorage.setItem("ak_lang", lang); }} catch (_) {{}}
  applyStaticI18n();
  refresh();
}}

function toggleExpandSlots() {{
  expandSlots = !expandSlots;
  refresh();
}}

/* Accessible Tabs Pattern with hidden="until-found" and beforematch sync */
const tabButtons = Array.from(document.querySelectorAll('.tablist button[role="tab"]'));
const tabPanels = Array.from(document.querySelectorAll('[role="tabpanel"]'));

function selectTab(targetTab, focusTab = false) {{
  for (const t of tabButtons) {{
    const active = t === targetTab;
    t.setAttribute("aria-selected", active ? "true" : "false");
    t.tabIndex = active ? 0 : -1;
    const panel = document.getElementById(t.getAttribute("data-panel"));
    if (panel) {{
      if (active) {{
        panel.removeAttribute("hidden");
        panel.tabIndex = 0;
      }} else {{
        panel.setAttribute("hidden", "until-found");
        panel.removeAttribute("tabindex");
      }}
    }}
  }}
  if (focusTab) targetTab.focus();
}}

tabButtons.forEach((btn, idx) => {{
  btn.addEventListener("click", () => selectTab(btn));
  btn.addEventListener("keydown", (e) => {{
    let next = -1;
    if (e.key === "ArrowRight") next = (idx + 1) % tabButtons.length;
    else if (e.key === "ArrowLeft") next = (idx - 1 + tabButtons.length) % tabButtons.length;
    else if (e.key === "Home") next = 0;
    else if (e.key === "End") next = tabButtons.length - 1;
    if (next >= 0) {{
      e.preventDefault();
      selectTab(tabButtons[next], true);
    }}
  }});
}});

tabPanels.forEach(panel => {{
  panel.addEventListener("beforematch", () => {{
    const tabId = panel.getAttribute("aria-labelledby");
    const tab = tabId ? document.getElementById(tabId) : null;
    if (tab) selectTab(tab);
  }});
}});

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

function pillTone(pct) {{
  if (pct >= 40) return "ok";
  if (pct >= 15) return "warn";
  return "err";
}}

function progressClass(pct) {{
  if (pct >= 40) return "";
  if (pct >= 15) return "p-warn";
  return "p-err";
}}

function pillClass(stage, verdict) {{
  const s = (stage || "").toLowerCase();
  const v = (verdict || "").toLowerCase();
  if (v === "fail" || v === "blocked" || s.includes("fail") || s.includes("suspend")) return "chip-pill err";
  if (s.includes("wait") || s.includes("pause")) return "chip-pill warn";
  if (v === "pass" || s === "completed" || s === "finished") return "chip-pill ok";
  return "chip-pill";
}}

/* Google A2UI v1.0 Safe Declarative DOM Renderer (zero innerHTML for A2UI nodes) */
function resolvePointer(model, ptr) {{
  if (!ptr || typeof ptr !== "string") return "";
  const parts = ptr.replace(/^\/+/, "").split("/").filter(Boolean);
  let cur = model;
  for (const p of parts) {{
    if (cur == null || typeof cur !== "object") return "";
    cur = cur[p];
  }}
  return cur;
}}

function resolveA2uiValue(model, val) {{
  if (val != null && typeof val === "object" && typeof val["@path"] === "string") {{
    return resolvePointer(model, val["@path"]);
  }}
  return val;
}}

function renderA2uiSurface(messages) {{
  const mount = document.getElementById("a2uiMount");
  if (!mount) return;
  mount.replaceChildren();
  if (!Array.isArray(messages)) return;

  let componentsById = new Map();
  let rootId = "root";
  let dataModel = {{}};

  for (const msg of messages) {{
    if (msg.updateComponents && Array.isArray(msg.updateComponents.components)) {{
      for (const comp of msg.updateComponents.components) {{
        if (comp && comp.id) componentsById.set(comp.id, comp);
      }}
    }}
    if (msg.updateDataModel && msg.updateDataModel.value && typeof msg.updateDataModel.value === "object") {{
      dataModel = msg.updateDataModel.value;
    }}
  }}

  function buildNode(id, depth) {{
    if (depth > 16) return null;
    const c = componentsById.get(id);
    if (!c) return null;
    let el = null;

    if (c.component === "Column") {{
      el = document.createElement("div");
      el.className = "a2ui-col";
      for (const childId of (c.children || [])) {{
        const child = buildNode(childId, depth + 1);
        if (child) el.appendChild(child);
      }}
    }} else if (c.component === "Card") {{
      el = document.createElement("div");
      el.className = "group-card";
      if (c.title) {{
        const hd = document.createElement("div");
        hd.className = "a2ui-card-hd";
        hd.textContent = String(c.title);
        el.appendChild(hd);
      }}
      const bd = document.createElement("div");
      bd.className = "a2ui-card-bd";
      for (const childId of (c.children || (c.child ? [c.child] : []))) {{
        const child = buildNode(childId, depth + 1);
        if (child) bd.appendChild(child);
      }}
      el.appendChild(bd);
    }} else if (c.component === "Row") {{
      el = document.createElement("div");
      el.className = "group-card a2ui-row";
      for (const childId of (c.children || [])) {{
        const child = buildNode(childId, depth + 1);
        if (child) el.appendChild(child);
      }}
    }} else if (c.component === "Text") {{
      el = document.createElement("div");
      el.textContent = String(resolveA2uiValue(dataModel, c.text) ?? "");
    }} else if (c.component === "Badge") {{
      el = document.createElement("span");
      el.className = "chip-pill mono";
      el.textContent = String(resolveA2uiValue(dataModel, c.label) ?? "");
    }} else if (c.component === "Progress") {{
      el = document.createElement("progress");
      const v = Number(resolveA2uiValue(dataModel, c.value) ?? 0);
      el.max = Number(c.max ?? 100);
      el.value = isNaN(v) ? 0 : v;
      el.className = progressClass(el.value);
    }} else if (c.component === "Button") {{
      el = document.createElement("button");
      el.type = "button";
      el.className = "icon-btn";
      el.textContent = String(resolveA2uiValue(dataModel, c.label) ?? "Action");
      if (c.action && c.action.type === "control" && c.action.controlAction) {{
        const act = String(c.action.controlAction);
        el.addEventListener("click", () => sendCmd(act));
      }}
    }} else if (c.component === "Link") {{
      el = document.createElement("a");
      el.className = "icon-btn accent-circle";
      el.target = "_blank";
      el.rel = "noopener";
      el.textContent = String(resolveA2uiValue(dataModel, c.label) ?? "Open");
      const href = String(resolveA2uiValue(dataModel, c.href) ?? "#");
      el.href = href.startsWith("http://127.0.0.1:") ? href : "#";
    }}
    return el;
  }}

  const tree = buildNode(rootId, 0);
  if (tree) mount.appendChild(tree);
}}

async function refresh() {{
  try {{
    const [rState, rA2ui] = await Promise.all([
      fetch("/api/state"),
      fetch("/api/a2ui/surface").catch(() => null)
    ]);
    const d = await rState.json();
    if (rA2ui && rA2ui.ok) {{
      const msgs = await rA2ui.json();
      renderA2uiSurface(msgs);
    }}

    const sel = document.getElementById("repoSelect");
    const projects = d.projects && d.projects.length ? d.projects : [d.active_repo];
    if (projects.indexOf(d.active_repo) === -1) projects.unshift(d.active_repo);
    sel.innerHTML = projects.map(p => {{
      const label = p.split(/[\\/]/).filter(Boolean).pop() || p;
      const selected = p === d.active_repo ? "selected" : "";
      return `<option value="${{esc(p)}}" ${{selected}}>${{esc(label)}}</option>`;
    }}).join("");
    document.getElementById("footerRepo").textContent = d.active_repo || "-";

    /* 1. Agent tab (Magpie grouped inset list) */
    const snaps = d.snapshots || [];
    const minHeadroom = snaps.length ? Math.min(...snaps.map(s => s.headroom_pct)) : 100;
    const hrPill = document.getElementById("overallHeadroomPill");
    hrPill.textContent = `${{minHeadroom}}%`;
    hrPill.className = `chip-pill ${{pillTone(minHeadroom)}}`;
    document.getElementById("agentSummaryLine").textContent = snaps.length
      ? `${{snaps.length}} slots · min ${{tr("labelHeadroom")}} ${{minHeadroom}}%`
      : tr("noQuotas");
    document.getElementById("slotPoolTag").textContent = `${{snaps.length}} slots`;

    const visibleSnaps = expandSlots ? snaps : snaps.slice(0, COLLAPSED_SLOT_COUNT);
    const hiddenCount = Math.max(0, snaps.length - COLLAPSED_SLOT_COUNT);
    const expBtn = document.getElementById("expandSlotsBtn");
    if (hiddenCount > 0) {{
      expBtn.style.display = "inline-block";
      expBtn.textContent = expandSlots
        ? tr("collapseRows")
        : `${{tr("showMorePrefix")}}${{hiddenCount}}${{tr("showMoreSuffix")}} ⌄`;
    }} else {{
      expBtn.style.display = "none";
    }}

    document.getElementById("agentRows").innerHTML = visibleSnaps.length
      ? visibleSnaps.map(s => {{
          const slot = s.slot || {{}};
          const lq = s.live_quota || {{}};
          const id = slot.slot_id || "-";
          const vendor = slot.vendor || "custom";
          const cls = vendor.includes("openai") ? "openai" : vendor.includes("antigravity") ? "antigravity" : "google";
          const initial = (id[0] || "A").toUpperCase();
          const hr = s.headroom_pct ?? 100;
          const dotCls = hr >= 40 ? "" : hr >= 15 ? "warn" : "err";
          const stateTxt = hr >= 40 ? tr("allReady") : hr >= 15 ? tr("tightQuota") : tr("offlineSlot");
          const p5 = lq.primary_remaining_pct != null ? lq.primary_remaining_pct : hr;
          const pw = lq.secondary_remaining_pct != null ? lq.secondary_remaining_pct : hr;
          const checkedAttr = hr > 0 ? "checked" : "";
          return `<div class="inset-row">
            <div class="row-left">
              <span class="avatar ${{cls}}">${{esc(initial)}}</span>
              <div style="min-width:0">
                <div class="row-title">${{esc(id)}}</div>
                <div class="row-sub"><span class="status-dot ${{dotCls}}"></span>${{esc(stateTxt)}} · ${{esc(vendor)}} · ${{esc(lq.source || "local")}}</div>
              </div>
            </div>
            <div class="row-right">
              <span class="chip-pill mono">${{tr("label5h")}} ${{p5}}% · ${{tr("labelWeekly")}} ${{pw}}%</span>
              <input type="checkbox" switch ${{checkedAttr}} aria-label="${{esc(id)}}" disabled>
            </div>
          </div>`;
        }}).join("")
      : `<div class="inset-row"><div class="muted">${{esc(tr("noQuotas"))}}</div></div>`;

    /* 2. Sessions & Approval Gate banner */
    const st = d.live_state;
    const gates = d.pending_gates || [];
    const activeGate = (gates.length ? gates[0].gate_name : null) || (st && st.pending_gate) || null;
    window.__pendingGateName = activeGate || "intent";
    const gateBanner = document.getElementById("gateBannerCard");
    if (activeGate) {{
      gateBanner.style.display = "block";
      document.getElementById("gateBannerBadge").textContent = activeGate;
      const dossier = (st && st.review_dossier_path) || "";
      document.getElementById("gateBannerMeta").textContent = [st ? st.task_id : currentTask, `gate=${{activeGate}}`, dossier].filter(Boolean).join(" · ");
      const dLink = document.getElementById("gateDossierLink");
      if (dossier) {{
        dLink.style.display = "inline-block";
        dLink.href = `${{PREVIEW_ORIGIN}}/${{encodeURI(dossier)}}`;
        dLink.textContent = `${{tr("gateDossier")}}: ${{dossier}}`;
      }} else {{
        dLink.style.display = "none";
      }}
    }} else {{
      gateBanner.style.display = "none";
    }}

    const badge = document.getElementById("stageBadge");
    if (st) {{
      currentTask = st.task_id || "active";
      document.getElementById("taskGoal").textContent = st.goal || "(no goal)";
      const scoreTxt = st.score != null ? `score=${{st.score.toFixed(2)}}` : "";
      const refTxt = st.delivery_ref ? `branch=${{st.delivery_ref}}` : "";
      const verdictTxt = st.verdict ? `verdict=${{st.verdict}}` : "";
      document.getElementById("taskMeta").textContent = [currentTask, st.mode, verdictTxt, scoreTxt, refTxt].filter(Boolean).join(" · ");
      badge.className = pillClass(st.stage, st.verdict);
      badge.textContent = st.stage || "running";

      const subs = st.subtasks || [];
      const done = subs.filter(x => x.status === "completed" || x.status === "done").length;
      document.getElementById("subtaskCount").textContent = `${{done}}/${{subs.length}}`;
      document.getElementById("subtasksList").innerHTML = subs.length
        ? subs.map(x => `<div class="inset-row">
            <div class="row-left">
              <div>
                <div class="row-title">${{esc(x.id)}}</div>
                <div class="row-sub mono">${{esc(x.kind)}} · ${{esc(x.slot_id || "-")}}${{x.model ? ` · ${{esc(x.model)}}${{x.reasoning_effort ? ` (${{esc(x.reasoning_effort)}})` : ""}}` : ""}} · ${{x.tokens || 0}}t</div>
              </div>
            </div>
            <div class="row-right"><span class="${{pillClass(x.status,'')}}">${{esc(x.status)}}</span></div>
          </div>`).join("")
        : `<div class="inset-row"><div class="muted">${{esc(tr("noSubtasks"))}}</div></div>`;

      const dig = st.digest;
      if (dig && ((dig.previewable_files && dig.previewable_files.length) || (dig.changed_files && dig.changed_files.length))) {{
        document.getElementById("digestSha").textContent = `${{(dig.base_sha||"").slice(0,7)}} → ${{(dig.head_sha||"").slice(0,7)}} (${{(dig.changed_files||[]).length}} ${{tr("filesSuffix")}})`;
        const files = (dig.previewable_files && dig.previewable_files.length) ? dig.previewable_files : dig.changed_files;
        document.getElementById("digestFiles").innerHTML = files.slice(0, 12).map(f =>
          `<a class="file-chip" href="${{PREVIEW_ORIGIN}}/${{encodeURI(f)}}" target="_blank" rel="noopener">${{esc(f)}}</a>`
        ).join("");
      }} else {{
        document.getElementById("digestSha").textContent = "";
        document.getElementById("digestFiles").innerHTML = `<div class="muted">${{esc(tr("noPreviewFiles"))}}</div>`;
      }}
    }} else {{
      currentTask = "active";
      document.getElementById("taskGoal").textContent = `${{tr("noTaskPrefix")}}${{d.active_repo}}`;
      document.getElementById("taskMeta").textContent = "";
      badge.className = "chip-pill";
      badge.textContent = "idle";
      document.getElementById("subtasksList").innerHTML = `<div class="inset-row"><div class="muted">${{esc(tr("noSubtasks"))}}</div></div>`;
      document.getElementById("digestSha").textContent = "";
      document.getElementById("digestFiles").innerHTML = `<div class="muted">${{esc(tr("noPreviewFiles"))}}</div>`;
    }}

    /* 3. Quotas tab (native HTML <progress> elements) */
    document.getElementById("quotaGrid").innerHTML = snaps.length
      ? snaps.map(s => {{
          const lq = s.live_quota || {{}};
          const slot = s.slot || {{}};
          const p5 = lq.primary_remaining_pct != null ? lq.primary_remaining_pct : s.headroom_pct;
          const pw = lq.secondary_remaining_pct != null ? lq.secondary_remaining_pct : s.headroom_pct;
          const src = lq.source || "local_window";
          return `<div class="quota-block">
            <div class="quota-meta"><strong>${{esc(slot.slot_id || "-")}}</strong><span class="mono muted">${{esc(slot.vendor || "-")}} · ${{esc(src)}}</span></div>
            <div class="quota-meta muted"><span>${{tr("label5h")}}</span><span class="mono">${{p5}}%</span></div>
            <progress max="100" value="${{Math.min(100, p5)}}" class="${{progressClass(p5)}}" aria-label="${{esc(slot.slot_id)}} 5h"></progress>
            <div class="quota-meta muted"><span>${{tr("labelWeekly")}}</span><span class="mono">${{pw}}%</span></div>
            <progress max="100" value="${{Math.min(100, pw)}}" class="${{progressClass(pw)}}" aria-label="${{esc(slot.slot_id)}} weekly"></progress>
          </div>`;
        }}).join("")
      : `<div class="inset-row"><div class="muted">${{esc(tr("noQuotas"))}}</div></div>`;

    /* 4. Live Events */
    const evs = d.recent_events || [];
    document.getElementById("eventsList").innerHTML = evs.length
      ? evs.slice(0, 12).map(e => `<div class="inset-row">
          <div class="mono"><strong>${{esc(e.kind)}}</strong> · ${{esc(e.message)}}</div>
          <div class="mono muted">${{esc((e.ts || "").slice(11, 19))}}</div>
        </div>`).join("")
      : `<div class="inset-row"><div class="muted">${{esc(tr("noEvents"))}}</div></div>`;

    /* 5. Evolve tab */
    const props = d.evolution_proposals || [];
    document.getElementById("evolveList").innerHTML = props.length
      ? props.map(p => {{
          const title = lang === "zh" ? p.title_zh : p.title_en;
          return `<div class="quota-block">
            <div class="quota-meta">
              <strong>[${{esc(p.priority)}}] ${{esc(title)}}</strong>
              <span class="chip-pill mono">${{esc(p.friction_code)}} · ×${{p.occurrences}}</span>
            </div>
            <div class="row-sub" style="white-space:normal;margin:4px 0">${{esc(p.recommended_fix)}}</div>
            <div class="mono muted" style="font-size:11px">agent-kernel evolve-propose --repo "${{esc(d.active_repo)}}"</div>
          </div>`;
        }}).join("")
      : `<div class="inset-row"><div class="muted">${{esc(tr("noProposals"))}}</div></div>`;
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

async function sendGateCmd(action) {{
  const gateName = window.__pendingGateName || "intent";
  const res = await fetch("/api/control", {{
    method: "POST",
    headers: {{ "Content-Type": "application/json", "X-Kernel-Control-Token": TOKEN }},
    body: JSON.stringify({{ task_id: currentTask, action, note: gateName }})
  }});
  if (res.ok) {{
    showToast(`${{tr("toastSent")}}${{action}} (${{gateName}})`);
    refresh();
  }} else {{
    showToast(`${{tr("toastRejected")}}${{action}}`);
  }}
}}
applyStaticI18n();
refresh();
setInterval(refresh, 2500);
</script>
</body>
</html>"##
    )
}

#[derive(Deserialize)]
struct StudioChatSendBody {
    #[serde(default = "default_team_thread")]
    thread_id: String,
    text: String,
    #[serde(default)]
    attachments: Vec<String>,
}

fn default_team_thread() -> String {
    "team".to_string()
}

#[derive(Deserialize)]
struct StudioUploadBody {
    filename: String,
    data_base64: String,
}

#[derive(Deserialize)]
struct StudioUndoBody {
    checkpoint_sha: String,
}

#[derive(Deserialize)]
struct StudioBotDeleteBody {
    id: String,
}

#[derive(Deserialize)]
struct StudioAssignmentCreateBody {
    #[serde(default)]
    root_id: Option<String>,
    #[serde(default)]
    parent_id: Option<String>,
    #[serde(default = "default_origin_person")]
    origin: String,
    #[serde(default)]
    requester_bot_id: Option<String>,
    assignee_bot_id: String,
    #[serde(default = "default_team_thread")]
    thread_id: String,
    #[serde(default)]
    in_room: bool,
    #[serde(default = "default_assignment_mode_str")]
    mode: String,
    title: String,
    brief: String,
    #[serde(default)]
    rework: bool,
}

fn default_origin_person() -> String {
    "person".to_string()
}

fn default_assignment_mode_str() -> String {
    "work".to_string()
}

#[derive(Deserialize)]
struct StudioAssignmentTransitionBody {
    id: String,
    action: String, // "admit" | "transition" | "wake"
    #[serde(default)]
    status: Option<String>,
    #[serde(default = "default_actor_human")]
    actor: String,
    #[serde(default)]
    detail: String,
    #[serde(default)]
    result_summary: Option<String>,
    #[serde(default)]
    busy_bots: Vec<String>,
}

fn default_actor_human() -> String {
    "human".to_string()
}

#[derive(Deserialize)]
struct StudioQueueBody {
    action: String, // "enqueue" | "edit" | "delete" | "reorder"
    #[serde(default = "default_team_thread")]
    thread_id: String,
    #[serde(default)]
    item_id: Option<String>,
    #[serde(default)]
    text: String,
    #[serde(default)]
    attachments: Vec<String>,
    #[serde(default)]
    ordered_ids: Vec<String>,
}

#[derive(Deserialize)]
struct StudioSteerBody {
    #[serde(default = "default_team_thread")]
    thread_id: String,
    #[serde(default)]
    item_id: Option<String>,
    #[serde(default)]
    text: String,
    #[serde(default = "default_steer_timeout")]
    timeout_ms: u64,
}

fn default_steer_timeout() -> u64 {
    2500
}

#[derive(Deserialize)]
struct StudioMemoryBody {
    action: String, // "append" | "tidy"
    #[serde(default = "default_actor_human")]
    actor: String,
    #[serde(default = "default_memory_source")]
    source: String,
    #[serde(default)]
    text: String,
    #[serde(default)]
    until_date: Option<String>,
}

fn default_memory_source() -> String {
    "studio".to_string()
}

#[derive(Deserialize)]
struct StudioMemoryUndoBody {
    entry_id: String,
}

#[derive(Deserialize)]
struct StudioSkillImportBody {
    raw_markdown: String,
    #[serde(default = "default_skill_source")]
    source_label: String,
}

fn default_skill_source() -> String {
    "imported-skill".to_string()
}

#[derive(Deserialize)]
struct StudioSkillStatusBody {
    slug_or_id: String,
    status: String, // "active" | "disabled" | "deny"
}

async fn get_or_init_store(
    active_repo: &Arc<RwLock<PathBuf>>,
    store_lock: &Arc<RwLock<Option<SqliteStore>>>,
) -> Option<SqliteStore> {
    if let Some(existing) = store_lock.read().await.clone() {
        return Some(existing);
    }
    let repo = active_repo.read().await.clone();
    let ak_dir = repo.join(".agent-kernel");
    let _ = tokio::fs::create_dir_all(&ak_dir).await;
    let db_url = format!("sqlite://{}", ak_dir.join("kernel.db").display());
    if let Ok(new_store) = SqliteStore::connect(&db_url).await {
        let _ = new_store.migrate().await;
        let mut guard = store_lock.write().await;
        *guard = Some(new_store.clone());
        return Some(new_store);
    }
    None
}

fn list_md_names(dir: &Path) -> Vec<String> {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut items: Vec<String> = rd
        .flatten()
        .filter_map(|e| {
            let p = e.path();
            if p.extension().and_then(|s| s.to_str()) == Some("md") {
                p.file_name()
                    .and_then(|s| s.to_str())
                    .map(ToString::to_string)
            } else {
                None
            }
        })
        .collect();
    items.sort();
    items
}

fn is_safe_git_ref(r: &str) -> bool {
    !r.is_empty()
        && !r.starts_with('-')
        && r.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '/' | '-' | '~' | '^'))
}

async fn build_read_only_diff_json(repo: &Path, base_ref: Option<&str>) -> serde_json::Value {
    let target_ref = base_ref
        .filter(|r| is_safe_git_ref(r))
        .unwrap_or("HEAD")
        .to_string();

    let numstat_out = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(["diff", "--numstat", &target_ref])
        .output()
        .await;
    let mut stats_map: HashMap<String, (usize, usize)> = HashMap::new();
    if let Ok(out) = numstat_out {
        if out.status.success() {
            for line in String::from_utf8_lossy(&out.stdout).lines() {
                let mut cols = line.split('\t');
                let add = cols
                    .next()
                    .and_then(|s| s.parse::<usize>().ok())
                    .unwrap_or(0);
                let del = cols
                    .next()
                    .and_then(|s| s.parse::<usize>().ok())
                    .unwrap_or(0);
                if let Some(p) = cols.next() {
                    if !is_forbidden_preview_rel(p) {
                        stats_map.insert(p.to_string(), (add, del));
                    }
                }
            }
        }
    }

    let diff_out = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(["diff", "--unified=3", "--no-color", &target_ref])
        .output()
        .await;

    let mut files: Vec<serde_json::Value> = Vec::new();
    if let Ok(out) = diff_out {
        if out.status.success() {
            let text = String::from_utf8_lossy(&out.stdout);
            let mut cur_path: Option<String> = None;
            let mut cur_lines: Vec<String> = Vec::new();
            for line in text.lines() {
                if let Some(rest) = line.strip_prefix("diff --git ") {
                    if let Some(p) = cur_path.take() {
                        if !is_forbidden_preview_rel(&p) {
                            let (additions, deletions) =
                                stats_map.get(&p).copied().unwrap_or((0, 0));
                            files.push(serde_json::json!({
                                "path": p,
                                "additions": additions,
                                "deletions": deletions,
                                "hunk": cur_lines.join("\n"),
                            }));
                        }
                    }
                    cur_lines.clear();
                    let next_path = rest
                        .split_whitespace()
                        .nth(1)
                        .and_then(|s| s.strip_prefix("b/"))
                        .unwrap_or(rest)
                        .to_string();
                    cur_path = Some(next_path);
                } else if cur_path.is_some() {
                    cur_lines.push(line.to_string());
                }
            }
            if let Some(p) = cur_path {
                if !is_forbidden_preview_rel(&p) {
                    let (additions, deletions) = stats_map.get(&p).copied().unwrap_or((0, 0));
                    files.push(serde_json::json!({
                        "path": p,
                        "additions": additions,
                        "deletions": deletions,
                        "hunk": cur_lines.join("\n"),
                    }));
                }
            }
        }
    }

    serde_json::json!({
        "base_ref": target_ref,
        "read_only": true,
        "files": files,
    })
}

fn render_studio_html(preview_port: u16, control_token: &str) -> String {
    let tok_json = serde_json::to_string(control_token).unwrap_or_else(|_| "\"\"".to_string());
    let boot = format!(
        "<script>window.__AK_STUDIO = {{ previewOrigin: \"http://127.0.0.1:{preview_port}\", token: {tok_json} }};</script>"
    );
    STUDIO_HTML_TEMPLATE.replace("<!--__AK_BOOT__-->", &boot)
}

const STUDIO_HTML_TEMPLATE: &str = r##"<!doctype html>
<html lang="zh-CN">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<meta name="color-scheme" content="light dark">
<script>
try {
  document.querySelector('meta[name="color-scheme"]').content = localStorage.getItem("color-scheme") ?? "light dark";
} catch (_) {}
</script>
<!--__AK_BOOT__-->
<title>Agent Kernel Studio</title>
<link rel="manifest" href="/manifest.json">
<link rel="icon" href="/icon.svg" type="image/svg+xml">
<style>
  :root {
    --bg-light: #f3f4f8;
    --bg-dark: #0e1015;
    --surface-light: #ffffff;
    --surface-dark: #161922;
    --surface2-light: #f8f9fc;
    --surface2-dark: #1e2330;
    --text-light: #111827;
    --text-dark: #f3f4f6;
    --muted-light: #5f6777;
    --muted-dark: #9ca3af;
    --border-light: rgba(17, 24, 39, 0.09);
    --border-dark: rgba(255, 255, 255, 0.10);
    --accent-light: #0a66e8;
    --accent-dark: #4da3ff;
    --green-light: #137a36;
    --green-dark: #34d399;
    --amber-light: #b45309;
    --amber-dark: #fbbf24;
    --red-light: #c81e1e;
    --red-dark: #f87171;
    --track-light: rgba(17, 24, 39, 0.08);
    --track-dark: rgba(255, 255, 255, 0.12);

    --bg: light-dark(var(--bg-light), var(--bg-dark));
    --surface: light-dark(var(--surface-light), var(--surface-dark));
    --surface2: light-dark(var(--surface2-light), var(--surface2-dark));
    --text: light-dark(var(--text-light), var(--text-dark));
    --muted: light-dark(var(--muted-light), var(--muted-dark));
    --border: light-dark(var(--border-light), var(--border-dark));
    --accent: light-dark(var(--accent-light), var(--accent-dark));
    --green: light-dark(var(--green-light), var(--green-dark));
    --amber: light-dark(var(--amber-light), var(--amber-dark));
    --red: light-dark(var(--red-light), var(--red-dark));
    --track: light-dark(var(--track-light), var(--track-dark));
    --scroll-thumb: light-dark(#9ca3af, #4b5563);

    color-scheme: light dark;
    accent-color: var(--accent);
    scrollbar-color: var(--scroll-thumb) transparent;
    font-family: -apple-system, BlinkMacSystemFont, "SF Pro Text", "PingFang SC", "Segoe UI", system-ui, sans-serif;
  }
  :root:has(> head > meta[name="color-scheme"][content="dark"]) { color-scheme: dark; }
  :root:has(> head > meta[name="color-scheme"][content="light"]) { color-scheme: light; }

  * { box-sizing: border-box; }
  html, body { height: 100%; margin: 0; background: var(--bg); color: var(--text); font-size: 13px; line-height: 1.5; }
  .mono { font-family: ui-monospace, SFMono-Regular, Menlo, Monaco, Consolas, monospace; font-size: 11.5px; }

  button, input, select, textarea { font: inherit; color: inherit; }
  button {
    cursor: pointer;
    border-radius: 9px;
    border: 1px solid var(--border);
    background: var(--surface2);
    padding: 5px 10px;
    font-weight: 500;
  }
  button:hover { filter: brightness(0.97); }
  button:focus-visible, select:focus-visible, input:focus-visible, textarea:focus-visible, a:focus-visible {
    outline: 2.5px solid var(--accent);
    outline-offset: 2px;
  }

  .studio-shell {
    height: 100vh;
    display: grid;
    grid-template-columns: 248px minmax(360px, 1fr) minmax(380px, 46%);
    overflow: hidden;
  }
  @media (max-width: 1040px) {
    .studio-shell { grid-template-columns: 220px minmax(0, 1fr); }
    .right-stage { display: none; }
  }

  /* Left Sidebar */
  .sidebar {
    background: var(--surface2);
    border-inline-end: 1px solid var(--border);
    display: flex;
    flex-direction: column;
    min-height: 0;
  }
  .brand-row {
    padding: 12px 12px 8px;
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 6px;
  }
  .brand-title { font-weight: 700; font-size: 14px; letter-spacing: -0.01em; }
  .proj-box { padding: 0 10px 10px; border-bottom: 1px solid var(--border); display: flex; flex-direction: column; gap: 6px; }
  .proj-row { display: flex; gap: 5px; }
  .proj-row select {
    flex: 1;
    min-width: 0;
    border-radius: 8px;
    border: 1px solid var(--border);
    background: var(--surface);
    padding: 5px 8px;
    font-size: 12px;
    font-weight: 600;
  }
  .bots-scroll { flex: 1; overflow-y: auto; padding: 10px 8px; display: flex; flex-direction: column; gap: 3px; }
  .nav-section-head {
    display: flex; align-items: center; justify-content: space-between;
    padding: 4px 6px; font-size: 11px; font-weight: 700; color: var(--muted);
    letter-spacing: 0.03em; text-transform: uppercase;
  }
  .bot-item {
    display: flex; align-items: center; gap: 8px;
    padding: 7px 8px; border-radius: 10px;
    border: 1px solid transparent; cursor: pointer;
    background: transparent; width: 100%; text-align: left;
  }
  .bot-item:hover { background: color-mix(in srgb, var(--surface) 75%, transparent); }
  .bot-item.active {
    background: var(--surface);
    border-color: var(--border);
    box-shadow: 0 1px 3px rgba(0, 0, 0, 0.05);
  }
  .bot-avatar {
    width: 28px; height: 28px; border-radius: 8px;
    display: inline-flex; align-items: center; justify-content: center;
    background: var(--surface2); border: 1px solid var(--border);
    font-size: 15px; flex-shrink: 0;
  }
  .bot-meta { min-width: 0; flex: 1; }
  .bot-name-row { display: flex; align-items: center; justify-content: space-between; gap: 4px; }
  .bot-name { font-weight: 600; font-size: 12.5px; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
  .bot-slot-tag {
    font-size: 10px; color: var(--muted);
    background: var(--surface2); border: 1px solid var(--border);
    border-radius: 999px; padding: 0 5px; flex-shrink: 0;
  }
  .bot-tagline { font-size: 11px; color: var(--muted); white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
  .bot-edit-btn {
    border: none; background: transparent; padding: 3px 5px; color: var(--muted);
    opacity: 0.65; font-size: 12px;
  }
  .bot-edit-btn:hover { opacity: 1; color: var(--accent); }

  .quota-footer {
    border-top: 1px solid var(--border);
    padding: 9px 10px;
    display: flex;
    flex-direction: column;
    gap: 5px;
    background: color-mix(in srgb, var(--surface) 70%, var(--surface2));
  }
  .quota-line { display: flex; justify-content: space-between; align-items: center; font-size: 11px; }
  .q-good { color: var(--green); font-weight: 600; }
  .q-warn { color: var(--amber); font-weight: 600; }
  .q-bad { color: var(--red); font-weight: 600; }

  /* Center Chat Stage */
  .chat-stage {
    background: var(--surface);
    display: flex;
    flex-direction: column;
    min-height: 0;
    min-width: 0;
  }
  .chat-header {
    padding: 10px 14px;
    border-bottom: 1px solid var(--border);
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 10px;
  }
  .chat-header-left { display: flex; align-items: center; gap: 10px; min-width: 0; }
  .chat-title { font-size: 14px; font-weight: 700; }
  .chat-sub { font-size: 11.5px; color: var(--muted); white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
  .chat-actions { display: flex; gap: 6px; align-items: center; flex-shrink: 0; }

  .messages-scroll {
    flex: 1;
    overflow-y: auto;
    padding: 14px 16px;
    display: flex;
    flex-direction: column;
    gap: 12px;
  }
  .empty-chat {
    margin: auto;
    max-width: 440px;
    text-align: center;
    padding: 20px;
    border-radius: 14px;
    background: var(--surface2);
    border: 1px solid var(--border);
  }
  .quick-prompts { display: flex; flex-wrap: wrap; justify-content: center; gap: 6px; margin-top: 12px; }
  .quick-chip {
    font-size: 11.5px; border-radius: 999px;
    background: var(--surface); border: 1px solid var(--border); padding: 4px 10px;
  }

  .msg-row { display: flex; gap: 9px; align-items: flex-start; max-width: 92%; }
  .msg-row.user { align-self: flex-end; flex-direction: row-reverse; }
  .msg-bubble {
    padding: 9px 13px;
    border-radius: 14px;
    background: var(--surface2);
    border: 1px solid var(--border);
    min-width: 0;
    word-break: break-word;
  }
  .msg-row.user .msg-bubble {
    background: color-mix(in srgb, var(--accent) 13%, var(--surface));
    border-color: color-mix(in srgb, var(--accent) 28%, transparent);
  }
  .msg-row.system .msg-bubble {
    background: color-mix(in srgb, var(--amber) 11%, var(--surface));
    border-color: color-mix(in srgb, var(--amber) 35%, transparent);
  }
  .msg-sender { font-size: 11px; font-weight: 700; color: var(--muted); margin-bottom: 3px; }
  .msg-md { font-size: 13px; }
  .msg-md p { margin: 0 0 6px; }
  .msg-md p:last-child { margin-bottom: 0; }
  .msg-md pre {
    background: color-mix(in srgb, var(--bg) 85%, transparent);
    border: 1px solid var(--border);
    border-radius: 8px;
    padding: 8px 10px;
    overflow-x: auto;
    font-family: ui-monospace, SFMono-Regular, Menlo, monospace;
    font-size: 11.5px;
    margin: 6px 0;
  }
  .msg-md code {
    font-family: ui-monospace, SFMono-Regular, Menlo, monospace;
    font-size: 11.5px;
    background: color-mix(in srgb, var(--bg) 70%, transparent);
    padding: 1px 4px;
    border-radius: 4px;
  }
  .msg-footer {
    margin-top: 7px;
    padding-top: 6px;
    border-top: 1px solid var(--border);
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 6px;
    font-size: 11px;
    color: var(--muted);
  }
  .file-chip-btn {
    font-size: 11px; padding: 2px 7px; border-radius: 6px;
    background: color-mix(in srgb, var(--accent) 11%, var(--surface));
    color: var(--accent); border-color: color-mix(in srgb, var(--accent) 26%, transparent);
  }
  .attach-thumb {
    max-width: 140px; max-height: 90px; border-radius: 8px;
    border: 1px solid var(--border); object-fit: cover; margin-top: 6px;
  }

  .working-bar {
    display: none;
    align-items: center;
    justify-content: space-between;
    padding: 6px 14px;
    background: color-mix(in srgb, var(--accent) 10%, var(--surface2));
    border-top: 1px solid var(--border);
    font-size: 12px;
    color: var(--accent);
    font-weight: 500;
  }

  .composer {
    border-top: 1px solid var(--border);
    padding: 10px 14px 12px;
    background: var(--surface2);
    display: flex;
    flex-direction: column;
    gap: 7px;
  }
  .mention-bar { display: flex; flex-wrap: wrap; gap: 5px; align-items: center; }
  .mention-chip { font-size: 11px; padding: 2px 8px; border-radius: 999px; background: var(--surface); }
  .attach-strip { display: none; flex-wrap: wrap; gap: 6px; }
  .attach-pill {
    display: inline-flex; align-items: center; gap: 5px;
    font-size: 11px; padding: 2px 8px; border-radius: 999px;
    background: var(--surface); border: 1px solid var(--border);
  }
  .composer-row { display: flex; gap: 8px; align-items: flex-end; }
  .composer-row textarea {
    flex: 1; min-height: 44px; max-height: 160px; resize: vertical;
    border-radius: 10px; border: 1px solid var(--border);
    background: var(--surface); padding: 8px 10px; line-height: 1.45;
  }
  .btn-send { background: var(--accent); border-color: var(--accent); color: #fff; font-weight: 600; padding: 8px 14px; }

  /* Right Live Workspace Stage */
  .right-stage {
    border-inline-start: 1px solid var(--border);
    background: var(--surface2);
    display: flex;
    flex-direction: column;
    min-height: 0;
  }
  .stage-topbar {
    padding: 8px 12px 0;
    border-bottom: 1px solid var(--border);
    display: flex;
    justify-content: space-between;
    align-items: center;
    gap: 8px;
  }
  .tablist { display: flex; overflow-x: auto; gap: 2px; }
  .tablist [role="tab"] {
    flex: none; position: relative; border: none; border-radius: 8px 8px 0 0;
    background: transparent; color: var(--muted); padding: 7px 11px; font-size: 12.5px; white-space: nowrap;
  }
  .tablist [role="tab"][aria-selected="true"] { color: var(--accent); }
  .tablist [role="tab"][aria-selected="true"]::after {
    content: ""; position: absolute; inset: auto 8px 0; border-block-end: 3px solid var(--accent);
  }
  .panels-grid {
    flex: 1;
    min-height: 0;
    display: grid;
    grid-template-columns: minmax(0, 1fr);
    grid-template-rows: minmax(0, 1fr);
  }
  .panels-grid > [role="tabpanel"] { grid-area: 1 / 1; min-height: 0; }
  .panel-inner { height: 100%; display: flex; flex-direction: column; min-height: 0; }
  .preview-toolbar {
    padding: 8px 12px;
    border-bottom: 1px solid var(--border);
    display: flex; gap: 6px; align-items: center;
    background: var(--surface);
  }
  .preview-toolbar select {
    flex: 1; min-width: 0; border-radius: 8px; border: 1px solid var(--border);
    background: var(--surface2); padding: 4px 8px; font-size: 12px;
  }
  .preview-frame {
    flex: 1; width: 100%; border: none; background: #0d1016;
  }
  .docs-split {
    flex: 1; display: grid; grid-template-columns: 185px minmax(0, 1fr); min-height: 0;
  }
  .docs-list {
    border-inline-end: 1px solid var(--border); overflow-y: auto;
    padding: 6px; display: flex; flex-direction: column; gap: 2px;
  }
  .doc-btn {
    text-align: left; border: none; background: transparent; border-radius: 7px;
    padding: 6px 8px; font-size: 11.5px; white-space: nowrap; overflow: hidden; text-overflow: ellipsis;
  }
  .doc-btn.active { background: var(--surface); color: var(--accent); font-weight: 600; }
  .doc-viewer { overflow-y: auto; padding: 14px 16px; background: var(--surface); font-size: 12.5px; }
  .doc-viewer h1, .doc-viewer h2, .doc-viewer h3 { margin: 12px 0 6px; line-height: 1.3; }
  .doc-viewer table { width: 100%; border-collapse: collapse; margin: 8px 0; font-size: 11.5px; }
  .doc-viewer th, .doc-viewer td { border: 1px solid var(--border); padding: 5px 7px; text-align: left; }

  /* Native Modal Dialogs */
  dialog {
    background: var(--surface); color: var(--text);
    border: 1px solid var(--border); border-radius: 14px;
    padding: 16px; max-width: 480px; width: calc(100% - 32px);
    box-shadow: 0 20px 48px rgba(0, 0, 0, 0.25);
  }
  dialog:modal { overscroll-behavior: contain; }
  dialog::backdrop { background: rgba(0, 0, 0, 0.45); overflow: hidden; overscroll-behavior: contain; }
  .form-grid { display: flex; flex-direction: column; gap: 9px; margin-top: 10px; }
  .form-grid label { display: flex; flex-direction: column; gap: 3px; font-size: 12px; font-weight: 600; }
  .form-grid input, .form-grid select, .form-grid textarea {
    border-radius: 8px; border: 1px solid var(--border); background: var(--surface2); padding: 6px 9px; font-weight: 400;
  }
  .dialog-foot { display: flex; justify-content: flex-end; gap: 8px; margin-top: 12px; }

  .toast {
    position: fixed; right: 16px; bottom: 16px; z-index: 60;
    background: var(--text); color: var(--surface);
    padding: 8px 13px; border-radius: 10px; font-size: 12px; display: none;
  }
</style>
</head>
<body>

<div class="studio-shell">
  <!-- LEFT: Projects + Role Bots + Live Quota -->
  <aside class="sidebar">
    <div class="brand-row">
      <span class="brand-title">Agent Kernel Studio</span>
      <div style="display:flex;gap:4px">
        <button type="button" onclick="toggleTheme()" title="浅色/深色">☀</button>
        <a href="/console" style="text-decoration:none"><button type="button" title="Swarm Batch Console">⚙</button></a>
      </div>
    </div>

    <div class="proj-box">
      <div class="proj-row">
        <select id="repoSelect" onchange="switchRepo(this.value)" aria-label="Workspace Repository"></select>
        <button type="button" onclick="openAddRepoDialog()" title="添加本地项目路径">+</button>
      </div>
    </div>

    <div class="bots-scroll">
      <div class="nav-section-head">
        <span>协作群聊 · Team Room</span>
      </div>
      <button type="button" class="bot-item active" id="botBtn-team" onclick="selectThread('team')">
        <span class="bot-avatar">👥</span>
        <div class="bot-meta">
          <div class="bot-name-row"><span class="bot-name">多角色协作群</span><span class="bot-slot-tag">@点名</span></div>
          <div class="bot-tagline">同一工作区里多个角色接力协同</div>
        </div>
      </button>

      <div class="nav-section-head" style="margin-top:8px">
        <span>角色团队 · Role Bots</span>
        <button type="button" style="padding:1px 7px;font-size:11px" onclick="openBotEditor(null)">+ 新建</button>
      </div>
      <div id="botsListHost"></div>
    </div>

    <div class="quota-footer" id="quotaFooter">
      <div class="quota-line"><span class="muted">同步配额中...</span></div>
    </div>
  </aside>

  <!-- CENTER: Conversation with Role Bots -->
  <section class="chat-stage">
    <header class="chat-header">
      <div class="chat-header-left">
        <span class="bot-avatar" id="hdrAvatar">👥</span>
        <div style="min-width:0">
          <div class="chat-title" id="hdrTitle">多角色协作群 (Team Room)</div>
          <div class="chat-sub" id="hdrSub">共享同一个本地项目与预览画面 · 支持 @调研官 @架构师 @设计师 @工程师 @验收官</div>
        </div>
      </div>
      <div class="chat-actions">
        <button type="button" onclick="openBotEditor(currentThread === 'team' ? null : currentThread)" id="hdrConfigBtn" style="display:none">人设 / 模型</button>
        <button type="button" onclick="clearCurrentChat()">清空会话</button>
      </div>
    </header>

    <div class="messages-scroll" id="messagesHost"></div>

    <div class="working-bar" id="workingBar">
      <span id="workingText">角色正在思考并操作本地工作区...</span>
      <span class="mono">Ctrl/Cmd+Enter 发送</span>
    </div>

    <div class="composer" id="composerDrop">
      <div class="mention-bar" id="mentionBar"></div>
      <div class="attach-strip" id="attachStrip"></div>
      <div class="composer-row">
        <input type="file" id="filePicker" accept="image/*,.md,.txt,.json,.toml" style="display:none" onchange="handlePickedFiles(this.files)">
        <button type="button" onclick="document.getElementById('filePicker').click()" title="上传参考图 / 文档">📎 参考图</button>
        <textarea id="chatInput" placeholder="直接对当前角色说想法，或拖拽/粘贴参考截图进来（在群聊中可用 @设计师 @工程师 指派）..."></textarea>
        <button type="button" class="btn-send" onclick="sendChat()">发送</button>
      </div>
    </div>
  </section>

  <!-- RIGHT: Real Live Product Preview & Readable Docs -->
  <aside class="right-stage">
    <div class="stage-topbar">
      <div class="tablist" role="tablist" aria-label="Workspace Stage">
        <button type="button" role="tab" id="rtab-preview" aria-selected="true" tabindex="0" data-panel="rpanel-preview">实时成品预览</button>
        <button type="button" role="tab" id="rtab-docs" aria-selected="false" tabindex="-1" data-panel="rpanel-docs">文档与改动</button>
      </div>
      <span class="mono muted" id="dirtyBadge">clean</span>
    </div>

    <div class="panels-grid">
      <div role="tabpanel" id="rpanel-preview" aria-labelledby="rtab-preview" tabindex="0">
        <div class="panel-inner">
          <div class="preview-toolbar">
            <select id="previewSelect" onchange="loadSelectedPreview()" aria-label="Preview file"></select>
            <button type="button" onclick="loadSelectedPreview(true)">↻ 刷新</button>
            <a id="previewExtLink" href="#" target="_blank" rel="noopener"><button type="button">↗</button></a>
          </div>
          <iframe class="preview-frame" id="previewIframe" title="Live Workspace Preview" sandbox="allow-scripts allow-forms allow-modals"></iframe>
        </div>
      </div>

      <div role="tabpanel" id="rpanel-docs" aria-labelledby="rtab-docs" hidden="until-found">
        <div class="panel-inner">
          <div class="docs-split">
            <div class="docs-list" id="docsListHost"></div>
            <div class="doc-viewer" id="docViewerHost">
              <div class="muted">点击左侧任意 .md 文档或修改文件直接阅读。</div>
            </div>
          </div>
        </div>
      </div>
    </div>
  </aside>
</div>

<!-- Native Dialog: Create/Edit Role Bot -->
<dialog id="botDialog" aria-labelledby="botDialogTitle">
  <h3 id="botDialogTitle" style="margin:0">配置角色机器人</h3>
  <form method="dialog" class="form-grid" id="botForm">
    <div style="display:grid;grid-template-columns:72px 1fr 1fr;gap:8px">
      <label>图标<input id="fAvatar" value="🤖" required></label>
      <label>角色 ID<input id="fId" placeholder="pm-bot" required></label>
      <label>显示名称<input id="fName" placeholder="产品经理" required></label>
    </div>
    <label>一句话定位<input id="fTagline" placeholder="聚焦用户场景与核心体验边界"></label>
    <div style="display:grid;grid-template-columns:1fr 1fr;gap:8px">
      <label>工作权限
        <select id="fKind">
          <option value="investigate">只读调研 (Read-only Research)</option>
          <option value="verifier_design">只读架构 (Architecture)</option>
          <option value="implement">读写开发/设计 (Workspace Write)</option>
          <option value="semantic_review">独立验收挑刺 (Critic Review)</option>
        </select>
      </label>
      <label>优先账号/供应商
        <select id="fSlot">
          <option value="auto">自动选择最健康有额度账号</option>
          <option value="antigravity-local">Antigravity 本地账号</option>
          <option value="codex-local">Codex 本地账号</option>
          <option value="gemini-cloud">Gemini Cloud API</option>
        </select>
      </label>
    </div>
    <div style="display:grid;grid-template-columns:1fr 1fr;gap:8px">
      <label>指定模型型号（可选）<input id="fModel" placeholder="如 gemini-4-neon-high / gpt-6.2-sol"></label>
      <label>思考档位
        <select id="fEffort">
          <option value="">默认</option>
          <option value="low">low</option>
          <option value="medium">medium</option>
          <option value="high">high</option>
          <option value="xhigh">xhigh</option>
        </select>
      </label>
    </div>
    <label>角色人设与工作准则 (Persona Prompt)
      <textarea id="fPersona" rows="4" required></textarea>
    </label>
    <div class="dialog-foot">
      <button type="button" id="btnDeleteBot" style="margin-right:auto;color:var(--red);display:none" onclick="deleteEditingBot()">删除角色</button>
      <button type="submit" value="cancel" autofocus>取消</button>
      <button type="submit" value="save" class="btn-send">保存配置</button>
    </div>
  </form>
</dialog>

<!-- Native Dialog: Add Local Repo Path -->
<dialog id="repoDialog" aria-labelledby="repoDialogTitle">
  <h3 id="repoDialogTitle" style="margin:0">打开或绑定本地项目目录</h3>
  <form method="dialog" class="form-grid">
    <label>本机文件夹绝对路径
      <input id="fNewRepoPath" placeholder="/Users/zhou/Documents/AGYGemini_CodePrj/cutkernel">
    </label>
    <div class="dialog-foot">
      <button type="submit" value="cancel" autofocus>取消</button>
      <button type="submit" value="open" class="btn-send">切换工作区</button>
    </div>
  </form>
</dialog>

<div class="toast" id="toastEl"></div>

<script>
const BOOT = window.__AK_STUDIO || { previewOrigin: "http://127.0.0.1:17421", token: "" };
let bots = [];
let currentThread = "team";
let pendingAttachments = [];
let lastMsgCount = -1;
let wasRunning = false;
let currentDocPath = "";

function showToast(msg) {
  const el = document.getElementById("toastEl");
  el.textContent = msg;
  el.style.display = "block";
  clearTimeout(window.__toastTimer);
  window.__toastTimer = setTimeout(() => { el.style.display = "none"; }, 2600);
}

/* Dark mode toggle per modern-web-guidance */
function sysDark() { return window.matchMedia && window.matchMedia("(prefers-color-scheme: dark)").matches; }
function effScheme() {
  const c = document.querySelector('meta[name="color-scheme"]').content;
  return (c === "light" || c === "dark") ? c : (sysDark() ? "dark" : "light");
}
function toggleTheme() {
  const target = effScheme() === "dark" ? "light" : "dark";
  const same = (target === "dark" && sysDark()) || (target === "light" && !sysDark());
  try { same ? localStorage.removeItem("color-scheme") : localStorage.setItem("color-scheme", target); } catch (_) {}
  document.querySelector('meta[name="color-scheme"]').content = same ? "light dark" : target;
}
window.addEventListener("storage", (e) => {
  if (e.key === "color-scheme") document.querySelector('meta[name="color-scheme"]').content = e.newValue ?? "light dark";
});

/* Accessible Right Stage Tabs */
const tabBtns = Array.from(document.querySelectorAll('.tablist [role="tab"]'));
const tabPanels = Array.from(document.querySelectorAll('.panels-grid [role="tabpanel"]'));
function selectTab(btn) {
  tabBtns.forEach((b) => {
    const on = b === btn;
    b.setAttribute("aria-selected", on ? "true" : "false");
    b.tabIndex = on ? 0 : -1;
  });
  const pid = btn.getAttribute("data-panel");
  tabPanels.forEach((p) => {
    if (p.id === pid) { p.removeAttribute("hidden"); p.tabIndex = 0; }
    else { p.setAttribute("hidden", "until-found"); p.removeAttribute("tabindex"); }
  });
}
tabBtns.forEach((b, i) => {
  b.addEventListener("click", () => selectTab(b));
  b.addEventListener("keydown", (e) => {
    if (e.key === "ArrowRight") { const n = tabBtns[(i + 1) % tabBtns.length]; selectTab(n); n.focus(); }
    else if (e.key === "ArrowLeft") { const p = tabBtns[(i - 1 + tabBtns.length) % tabBtns.length]; selectTab(p); p.focus(); }
  });
});
tabPanels.forEach((p) => p.addEventListener("beforematch", () => {
  const t = tabBtns.find((b) => b.getAttribute("data-panel") === p.id);
  if (t) selectTab(t);
}));

/* Safe Markdown -> DOM renderer (no innerHTML injection) */
function renderMarkdownSafe(text, container) {
  container.replaceChildren();
  const lines = String(text || "").split(/\r?\n/);
  let inCode = false, codeLines = [];
  let listEl = null;

  function flushList() { listEl = null; }
  function renderInline(parent, raw) {
    const parts = raw.split(/(`[^`]+`|\*\*[^*]+\*\*)/g);
    for (const part of parts) {
      if (!part) continue;
      if (part.startsWith("`") && part.endsWith("`") && part.length >= 2) {
        const c = document.createElement("code");
        c.textContent = part.slice(1, -1);
        parent.appendChild(c);
      } else if (part.startsWith("**") && part.endsWith("**") && part.length >= 4) {
        const b = document.createElement("strong");
        b.textContent = part.slice(2, -2);
        parent.appendChild(b);
      } else {
        parent.appendChild(document.createTextNode(part));
      }
    }
  }

  for (const line of lines) {
    if (line.trim().startsWith("```")) {
      flushList();
      if (!inCode) { inCode = true; codeLines = []; }
      else {
        const pre = document.createElement("pre");
        pre.textContent = codeLines.join("\n");
        container.appendChild(pre);
        inCode = false;
      }
      continue;
    }
    if (inCode) { codeLines.push(line); continue; }
    if (!line.trim()) { flushList(); continue; }
    const hMatch = /^(#{1,3})\s+(.+)$/.exec(line);
    if (hMatch) {
      flushList();
      const h = document.createElement("h" + hMatch[1].length);
      renderInline(h, hMatch[2]);
      container.appendChild(h);
      continue;
    }
    const liMatch = /^[-*]\s+(.+)$/.exec(line.trim());
    if (liMatch) {
      if (!listEl) { listEl = document.createElement("ul"); listEl.style.margin = "4px 0"; listEl.style.paddingLeft = "18px"; container.appendChild(listEl); }
      const li = document.createElement("li");
      renderInline(li, liMatch[1]);
      listEl.appendChild(li);
      continue;
    }
    flushList();
    const p = document.createElement("p");
    renderInline(p, line);
    container.appendChild(p);
  }
  if (inCode && codeLines.length) {
    const pre = document.createElement("pre");
    pre.textContent = codeLines.join("\n");
    container.appendChild(pre);
  }
}

async function apiPost(path, payload) {
  const res = await fetch(path, {
    method: "POST",
    headers: { "Content-Type": "application/json", "X-Kernel-Control-Token": BOOT.token },
    body: JSON.stringify(payload)
  });
  return res;
}

async function refreshStudioMeta() {
  const [rBots, rFiles] = await Promise.all([
    fetch("/api/studio/bots"),
    fetch("/api/studio/files")
  ]);
  const dBots = await rBots.json();
  const dFiles = await rFiles.json();

  bots = dBots.bots || [];
  renderBotsSidebar();
  renderMentionChips();
  renderQuotaFooter(dBots.snapshots || []);
  renderRepoSelect(dBots.projects || [], dBots.active_repo);
  renderFilesStage(dFiles);
}

function renderRepoSelect(projects, active) {
  const sel = document.getElementById("repoSelect");
  if (!projects.includes(active)) projects.unshift(active);
  sel.replaceChildren();
  for (const p of projects) {
    const opt = document.createElement("option");
    opt.value = p;
    opt.textContent = p.split(/[\\/]/).filter(Boolean).pop() || p;
    opt.selected = p === active;
    sel.appendChild(opt);
  }
}

function renderBotsSidebar() {
  const host = document.getElementById("botsListHost");
  host.replaceChildren();
  for (const b of bots) {
    const wrap = document.createElement("div");
    wrap.className = "bot-item" + (currentThread === b.id ? " active" : "");
    wrap.onclick = () => selectThread(b.id);

    const av = document.createElement("span");
    av.className = "bot-avatar";
    av.textContent = b.avatar;

    const meta = document.createElement("div");
    meta.className = "bot-meta";
    const top = document.createElement("div");
    top.className = "bot-name-row";
    const nm = document.createElement("span");
    nm.className = "bot-name";
    nm.textContent = b.name;
    const tag = document.createElement("span");
    tag.className = "bot-slot-tag";
    const slotShort = (b.preferred_slot || "auto").replace("-local", "").replace("-cloud", "");
    tag.textContent = b.model ? b.model : slotShort;
    top.append(nm, tag);

    const sub = document.createElement("div");
    sub.className = "bot-tagline";
    sub.textContent = b.tagline;
    meta.append(top, sub);

    const editBtn = document.createElement("button");
    editBtn.type = "button";
    editBtn.className = "bot-edit-btn";
    editBtn.textContent = "⚙";
    editBtn.title = "设置人设与绑定模型";
    editBtn.onclick = (e) => { e.stopPropagation(); openBotEditor(b.id); };

    wrap.append(av, meta, editBtn);
    host.appendChild(wrap);
  }
  document.getElementById("botBtn-team").className = "bot-item" + (currentThread === "team" ? " active" : "");
}

function renderMentionChips() {
  const bar = document.getElementById("mentionBar");
  bar.replaceChildren();
  if (currentThread === "team") {
    const lbl = document.createElement("span");
    lbl.className = "muted";
    lbl.style.fontSize = "11px";
    lbl.textContent = "指派角色：";
    bar.appendChild(lbl);
    for (const b of bots) {
      const chip = document.createElement("button");
      chip.type = "button";
      chip.className = "mention-chip";
      chip.textContent = `@${b.name}`;
      chip.onclick = () => {
        const ta = document.getElementById("chatInput");
        ta.value = `@${b.name} ` + ta.value;
        ta.focus();
      };
      bar.appendChild(chip);
    }
  }
}

function renderQuotaFooter(snaps) {
  const foot = document.getElementById("quotaFooter");
  foot.replaceChildren();
  if (!snaps.length) {
    const d = document.createElement("div");
    d.className = "muted";
    d.style.fontSize = "11px";
    d.textContent = "运行一次对话或 doctor --fix 同步真实额度";
    foot.appendChild(d);
    return;
  }
  for (const s of snaps) {
    const slot = s.slot || {};
    const lq = s.live_quota || {};
    const hr = s.headroom_pct ?? 100;
    const p5 = lq.primary_remaining_pct ?? hr;
    const pw = lq.secondary_remaining_pct ?? hr;
    const row = document.createElement("div");
    row.className = "quota-line";
    const left = document.createElement("span");
    left.textContent = slot.slot_id || "-";
    const right = document.createElement("span");
    right.className = "mono " + (hr >= 40 ? "q-good" : hr >= 15 ? "q-warn" : "q-bad");
    right.textContent = `5h ${p5}% · 周 ${pw}%`;
    row.append(left, right);
    foot.appendChild(row);
  }
}

function renderFilesStage(files) {
  const htmls = files.preview_html_files || [];
  const docs = files.doc_files || [];
  const dirty = files.recent_changed || [];

  const badge = document.getElementById("dirtyBadge");
  badge.textContent = dirty.length ? `${dirty.length} 个未提交改动` : "workspace clean";

  const sel = document.getElementById("previewSelect");
  const prevChoice = sel.value;
  sel.replaceChildren();
  if (!htmls.length) {
    const opt = document.createElement("option");
    opt.value = "";
    opt.textContent = "(暂无 HTML 页面，可让 @设计师 生成或访问预览根目录)";
    sel.appendChild(opt);
  } else {
    for (const h of htmls) {
      const opt = document.createElement("option");
      opt.value = h;
      opt.textContent = h;
      sel.appendChild(opt);
    }
    if (prevChoice && htmls.includes(prevChoice)) sel.value = prevChoice;
    else sel.value = htmls[0];
  }
  if (!document.getElementById("previewIframe").src || prevChoice !== sel.value) {
    loadSelectedPreview(false);
  }

  const docsHost = document.getElementById("docsListHost");
  docsHost.replaceChildren();
  const allReadable = [...new Set([...dirty, ...docs])];
  for (const f of allReadable) {
    const btn = document.createElement("button");
    btn.type = "button";
    btn.className = "doc-btn mono" + (f === currentDocPath ? " active" : "");
    btn.textContent = (dirty.includes(f) ? "● " : "") + f;
    btn.title = f;
    btn.onclick = () => openDoc(f);
    docsHost.appendChild(btn);
  }
}

function loadSelectedPreview(forceReload) {
  const sel = document.getElementById("previewSelect");
  const path = sel ? sel.value : "";
  const url = path ? `${BOOT.previewOrigin}/${encodeURI(path)}` : `${BOOT.previewOrigin}/`;
  const frame = document.getElementById("previewIframe");
  const ext = document.getElementById("previewExtLink");
  ext.href = url;
  if (forceReload || frame.dataset.curUrl !== url) {
    frame.dataset.curUrl = url;
    frame.src = forceReload ? `${url}?t=${Date.now()}` : url;
  }
}

async function openDoc(relPath) {
  currentDocPath = relPath;
  selectTab(document.getElementById("rtab-docs"));
  const res = await fetch(`/api/studio/file?path=${encodeURIComponent(relPath)}`);
  const d = await res.json();
  const host = document.getElementById("docViewerHost");
  if (!res.ok) {
    host.textContent = d.error || "无法读取文件";
    return;
  }
  if (relPath.toLowerCase().endsWith(".md")) {
    renderMarkdownSafe(d.content || "", host);
  } else {
    const pre = document.createElement("pre");
    pre.className = "mono";
    pre.textContent = d.content || "";
    host.replaceChildren(pre);
  }
  document.querySelectorAll(".doc-btn").forEach((b) => {
    b.classList.toggle("active", b.title === relPath);
  });
}

function selectThread(tid) {
  currentThread = tid;
  lastMsgCount = -1;
  const bot = bots.find((b) => b.id === tid);
  if (tid === "team" || !bot) {
    document.getElementById("hdrAvatar").textContent = "👥";
    document.getElementById("hdrTitle").textContent = "多角色协作群 (Team Room)";
    document.getElementById("hdrSub").textContent = "共享同一个本地项目与预览画面 · 支持 @调研官 @架构师 @设计师 @工程师 @验收官";
    document.getElementById("hdrConfigBtn").style.display = "none";
  } else {
    document.getElementById("hdrAvatar").textContent = bot.avatar;
    document.getElementById("hdrTitle").textContent = `${bot.name}`;
    const slotTxt = bot.preferred_slot || "auto";
    document.getElementById("hdrSub").textContent = `${bot.tagline} · 优先=${slotTxt}${bot.model ? " · 模型=" + bot.model : ""}`;
    document.getElementById("hdrConfigBtn").style.display = "inline-block";
  }
  renderBotsSidebar();
  renderMentionChips();
  pollChat();
}

async function pollChat() {
  try {
    const res = await fetch(`/api/studio/chat?thread=${encodeURIComponent(currentThread)}`);
    const d = await res.json();
    const msgs = d.messages || [];
    const rs = d.run_state || {};

    const wb = document.getElementById("workingBar");
    if (rs.running) {
      wb.style.display = "flex";
      document.getElementById("workingText").textContent = rs.status_line || "角色正在处理中...";
      wasRunning = true;
    } else {
      wb.style.display = "none";
      if (wasRunning) {
        wasRunning = false;
        refreshStudioMeta();
        loadSelectedPreview(true);
      }
    }

    if (msgs.length !== lastMsgCount) {
      lastMsgCount = msgs.length;
      renderMessages(msgs);
    }
  } catch (e) {}
}

function renderMessages(msgs) {
  const host = document.getElementById("messagesHost");
  host.replaceChildren();
  if (!msgs.length) {
    const empty = document.createElement("div");
    empty.className = "empty-chat";
    const h = document.createElement("div");
    h.style.fontWeight = "700";
    h.style.fontSize = "14px";
    h.textContent = currentThread === "team" ? "欢迎来到多角色协作群" : "开始与该角色直接协作";
    const p = document.createElement("div");
    p.className = "muted";
    p.style.marginTop = "4px";
    p.textContent = "在下方直接对话或拖入参考截图。所有角色共享当前本地代码库，多账号额度不足时自动切换衔接。";
    const qp = document.createElement("div");
    qp.className = "quick-prompts";
    for (const sample of [
      "@调研官 @架构师 先帮我梳理当前项目的清晰功能方案与目录架构",
      "@设计师 根据我的要求重做一版可直接操作的真实原型，并在右侧实时预览",
      "@工程师 修复核心问题并跑通本地测试",
      "@验收官 检查刚才的改动有没有明显 bug"
    ]) {
      const btn = document.createElement("button");
      btn.type = "button";
      btn.className = "quick-chip";
      btn.textContent = sample;
      btn.onclick = () => {
        document.getElementById("chatInput").value = sample;
        document.getElementById("chatInput").focus();
      };
      qp.appendChild(btn);
    }
    empty.append(h, p, qp);
    host.appendChild(empty);
    return;
  }

  for (const m of msgs) {
    const row = document.createElement("div");
    row.className = `msg-row ${m.role}`;
    const av = document.createElement("span");
    av.className = "bot-avatar";
    av.textContent = m.role === "user" ? "🧑" : (m.bot_avatar || "🤖");

    const bubble = document.createElement("div");
    bubble.className = "msg-bubble";
    const sender = document.createElement("div");
    sender.className = "msg-sender";
    sender.textContent = m.role === "user" ? "你" : m.bot_name;
    bubble.appendChild(sender);

    const body = document.createElement("div");
    body.className = "msg-md";
    renderMarkdownSafe(m.text, body);
    bubble.appendChild(body);

    if (m.attachments && m.attachments.length) {
      for (const att of m.attachments) {
        if (/\.(png|jpg|jpeg|webp|gif)$/i.test(att)) {
          const img = document.createElement("img");
          img.className = "attach-thumb";
          img.src = `${BOOT.previewOrigin}/${encodeURI(att)}`;
          img.alt = att;
          bubble.appendChild(img);
        } else {
          const tag = document.createElement("div");
          tag.className = "mono muted";
          tag.textContent = `📎 ${att}`;
          bubble.appendChild(tag);
        }
      }
    }

    if (m.slot_used || (m.changed_files && m.changed_files.length) || m.checkpoint_sha) {
      const foot = document.createElement("div");
      foot.className = "msg-footer";
      if (m.slot_used) {
        const badge = document.createElement("span");
        badge.className = "mono";
        const mdl = m.model_used ? ` · ${m.model_used}` : "";
        const eff = m.effort_used ? ` (${m.effort_used})` : "";
        const tok = m.tokens ? ` · ${m.tokens}t` : "";
        badge.textContent = `${m.slot_used}${mdl}${eff}${tok}`;
        foot.appendChild(badge);
      }
      for (const cf of (m.changed_files || [])) {
        const fbtn = document.createElement("button");
        fbtn.type = "button";
        fbtn.className = "file-chip-btn mono";
        fbtn.textContent = cf;
        fbtn.onclick = () => {
          if (/\.(html|htm)$/i.test(cf)) {
            const sel = document.getElementById("previewSelect");
            if (Array.from(sel.options).some((o) => o.value === cf)) { sel.value = cf; }
            selectTab(document.getElementById("rtab-preview"));
            loadSelectedPreview(true);
          } else {
            openDoc(cf);
          }
        };
        foot.appendChild(fbtn);
      }
      if (m.checkpoint_sha) {
        const ubtn = document.createElement("button");
        ubtn.type = "button";
        ubtn.style.marginLeft = "auto";
        ubtn.style.fontSize = "11px";
        ubtn.textContent = "↩ 撤销本次代码改动";
        ubtn.onclick = () => undoCheckpoint(m.checkpoint_sha);
        foot.appendChild(ubtn);
      }
      bubble.appendChild(foot);
    }

    row.append(av, bubble);
    host.appendChild(row);
  }
  host.scrollTop = host.scrollHeight;
}

async function sendChat() {
  const ta = document.getElementById("chatInput");
  const text = ta.value.trim();
  if (!text && !pendingAttachments.length) return;
  ta.value = "";
  const atts = [...pendingAttachments];
  pendingAttachments = [];
  renderAttachStrip();

  const res = await apiPost("/api/studio/chat", {
    thread_id: currentThread,
    text: text || "请结合附带的参考截图分析并处理。",
    attachments: atts
  });
  if (res.ok) {
    pollChat();
  } else {
    showToast("发送失败，请检查控制鉴权或仓库状态");
  }
}

async function clearCurrentChat() {
  await apiPost("/api/studio/chat/clear", { thread_id: currentThread, text: "" });
  lastMsgCount = -1;
  pollChat();
}

async function undoCheckpoint(sha) {
  if (!confirm(`确定回滚未提交的工作区改动到检查点 ${sha.slice(0, 7)} ？`)) return;
  const res = await apiPost("/api/studio/undo", { checkpoint_sha: sha });
  if (res.ok) {
    showToast("已恢复到该轮执行前的项目状态");
    refreshStudioMeta();
    loadSelectedPreview(true);
  } else {
    showToast("回滚失败");
  }
}

/* Upload drag/drop & paste screenshots */
function renderAttachStrip() {
  const strip = document.getElementById("attachStrip");
  strip.replaceChildren();
  strip.style.display = pendingAttachments.length ? "flex" : "none";
  pendingAttachments.forEach((p, idx) => {
    const pill = document.createElement("span");
    pill.className = "attach-pill mono";
    const span = document.createElement("span");
    span.textContent = p.split("/").pop();
    const x = document.createElement("button");
    x.type = "button";
    x.style.border = "none";
    x.style.padding = "0 3px";
    x.textContent = "✕";
    x.onclick = () => { pendingAttachments.splice(idx, 1); renderAttachStrip(); };
    pill.append(span, x);
    strip.appendChild(pill);
  });
}

async function uploadFileObj(file) {
  const reader = new FileReader();
  reader.onload = async () => {
    const res = await apiPost("/api/studio/upload", {
      filename: file.name || "pasted.png",
      data_base64: String(reader.result || "")
    });
    if (res.ok) {
      const d = await res.json();
      if (d.path) {
        pendingAttachments.push(d.path);
        renderAttachStrip();
        showToast("已附带参考文件：" + file.name);
      }
    }
  };
  reader.readAsDataURL(file);
}
function handlePickedFiles(fileList) {
  for (const f of Array.from(fileList || [])) uploadFileObj(f);
}
const dropZone = document.getElementById("composerDrop");
dropZone.addEventListener("dragover", (e) => { e.preventDefault(); });
dropZone.addEventListener("drop", (e) => {
  e.preventDefault();
  if (e.dataTransfer && e.dataTransfer.files) handlePickedFiles(e.dataTransfer.files);
});
document.getElementById("chatInput").addEventListener("paste", (e) => {
  const items = e.clipboardData ? Array.from(e.clipboardData.items || []) : [];
  for (const it of items) {
    if (it.kind === "file") {
      const f = it.getAsFile();
      if (f) uploadFileObj(f);
    }
  }
});
document.getElementById("chatInput").addEventListener("keydown", (e) => {
  if (e.key === "Enter" && !e.shiftKey && !e.isComposing) {
    e.preventDefault();
    sendChat();
  }
});

/* Role Bot Create/Edit native <dialog> */
const botDialog = document.getElementById("botDialog");
let editingBotId = null;
function openBotEditor(botId) {
  editingBotId = botId;
  const b = botId ? bots.find((x) => x.id === botId) : null;
  document.getElementById("botDialogTitle").textContent = b ? `编辑角色：${b.name}` : "新建角色机器人";
  document.getElementById("fAvatar").value = b ? b.avatar : "🤖";
  document.getElementById("fId").value = b ? b.id : "";
  document.getElementById("fId").disabled = !!b;
  document.getElementById("fName").value = b ? b.name : "";
  document.getElementById("fTagline").value = b ? b.tagline : "";
  document.getElementById("fKind").value = b ? b.subtask_kind : "implement";
  document.getElementById("fSlot").value = (b && b.preferred_slot) ? b.preferred_slot : "auto";
  document.getElementById("fModel").value = (b && b.model) ? b.model : "";
  document.getElementById("fEffort").value = (b && b.reasoning_effort) ? b.reasoning_effort : "";
  document.getElementById("fPersona").value = b ? b.persona_prompt : "";
  document.getElementById("btnDeleteBot").style.display = (b && !b.built_in) ? "inline-block" : "none";
  botDialog.showModal();
}
botDialog.addEventListener("close", async () => {
  const rv = botDialog.returnValue;
  botDialog.returnValue = "";
  if (rv !== "save") return;
  const payload = {
    id: document.getElementById("fId").value.trim(),
    name: document.getElementById("fName").value.trim(),
    avatar: document.getElementById("fAvatar").value.trim() || "🤖",
    tagline: document.getElementById("fTagline").value.trim(),
    persona_prompt: document.getElementById("fPersona").value.trim(),
    subtask_kind: document.getElementById("fKind").value,
    preferred_slot: document.getElementById("fSlot").value,
    model: document.getElementById("fModel").value.trim() || null,
    reasoning_effort: document.getElementById("fEffort").value || null,
    avoid_same_vendor_as: null,
    built_in: false
  };
  const res = await apiPost("/api/studio/bots", payload);
  if (res.ok) {
    showToast("角色配置已保存");
    refreshStudioMeta();
    selectThread(payload.id);
  }
});
async function deleteEditingBot() {
  if (!editingBotId) return;
  const res = await apiPost("/api/studio/bots/delete", { id: editingBotId });
  botDialog.close("cancel");
  if (res.ok) {
    showToast("已删除自定义角色");
    currentThread = "team";
    refreshStudioMeta();
    selectThread("team");
  }
}

/* Switch / Add Repo */
async function switchRepo(repo) {
  const res = await apiPost("/api/switch_repo", { repo });
  if (res.ok) {
    showToast("已切换项目工作区");
    lastMsgCount = -1;
    currentDocPath = "";
    document.getElementById("previewIframe").dataset.curUrl = "";
    await refreshStudioMeta();
    selectThread(currentThread);
  } else {
    showToast("项目目录不存在或无法切换");
  }
}
const repoDialog = document.getElementById("repoDialog");
function openAddRepoDialog() {
  document.getElementById("fNewRepoPath").value = "";
  repoDialog.showModal();
}
repoDialog.addEventListener("close", async () => {
  const rv = repoDialog.returnValue;
  repoDialog.returnValue = "";
  if (rv === "open") {
    const p = document.getElementById("fNewRepoPath").value.trim();
    if (p) switchRepo(p);
  }
});

refreshStudioMeta().then(() => selectThread("team"));
setInterval(pollChat, 1200);
setInterval(refreshStudioMeta, 6000);
</script>
</body>
</html>
"##;

#[derive(Clone)]
struct ControlServerCtx {
    active_repo: Arc<RwLock<PathBuf>>,
    store_lock: Arc<RwLock<Option<SqliteStore>>>,
    run_states: StudioRunMap,
    steer_broker: SteerBroker,
    control_port: u16,
    preview_port: u16,
    control_token: String,
}

async fn handle_control_connection(mut stream: TcpStream, ctx: ControlServerCtx) {
    let ControlServerCtx {
        active_repo,
        store_lock,
        run_states,
        steer_broker,
        control_port,
        preview_port,
        control_token,
    } = ctx;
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
        let html = render_studio_html(preview_port, &control_token);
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

    if req.method == "GET" && req.path == "/console" {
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

    if req.method == "GET" && req.path == "/api/studio/bots" {
        let current_repo = active_repo.read().await.clone();
        let target_repo = query_param(req.query.as_deref(), "repo")
            .map(PathBuf::from)
            .filter(|p| p.is_dir())
            .unwrap_or_else(|| current_repo.clone());
        let bots = load_bots(&target_repo);
        let snapshots = load_snapshots_for_repo(&target_repo, &current_repo, &store_lock).await;
        let mut projects = list_registered_projects();
        let active_str = target_repo.display().to_string();
        if !projects.contains(&active_str) {
            projects.insert(0, active_str.clone());
        }
        let body = serde_json::to_vec(&serde_json::json!({
            "active_repo": active_str,
            "projects": projects,
            "bots": bots,
            "snapshots": snapshots,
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

    if req.method == "POST" && req.path == "/api/studio/bots" {
        if let Err((status, msg)) = check_write_auth(&req, control_port, &control_token) {
            write_http_response(&mut stream, status, "application/json", &sec_headers, msg).await;
            return;
        }
        let Ok(bot) = serde_json::from_slice::<RoleBot>(&req.body) else {
            write_http_response(
                &mut stream,
                "400 Bad Request",
                "application/json",
                &sec_headers,
                br#"{"error":"invalid role bot JSON"}"#,
            )
            .await;
            return;
        };
        let repo = active_repo.read().await.clone();
        match save_bot(&repo, bot) {
            Ok(bots) => {
                let body =
                    serde_json::to_vec(&serde_json::json!({ "bots": bots })).unwrap_or_default();
                write_http_response(
                    &mut stream,
                    "200 OK",
                    "application/json",
                    &sec_headers,
                    &body,
                )
                .await;
            }
            Err(e) => {
                let body = serde_json::to_vec(&serde_json::json!({ "error": e.to_string() }))
                    .unwrap_or_default();
                write_http_response(
                    &mut stream,
                    "400 Bad Request",
                    "application/json",
                    &sec_headers,
                    &body,
                )
                .await;
            }
        }
        return;
    }

    if req.method == "POST" && req.path == "/api/studio/bots/delete" {
        if let Err((status, msg)) = check_write_auth(&req, control_port, &control_token) {
            write_http_response(&mut stream, status, "application/json", &sec_headers, msg).await;
            return;
        }
        let Ok(parsed) = serde_json::from_slice::<StudioBotDeleteBody>(&req.body) else {
            write_http_response(
                &mut stream,
                "400 Bad Request",
                "application/json",
                &sec_headers,
                br#"{"error":"invalid delete bot payload"}"#,
            )
            .await;
            return;
        };
        let repo = active_repo.read().await.clone();
        match delete_bot(&repo, &parsed.id) {
            Ok(bots) => {
                let body =
                    serde_json::to_vec(&serde_json::json!({ "bots": bots })).unwrap_or_default();
                write_http_response(
                    &mut stream,
                    "200 OK",
                    "application/json",
                    &sec_headers,
                    &body,
                )
                .await;
            }
            Err(e) => {
                let body = serde_json::to_vec(&serde_json::json!({ "error": e.to_string() }))
                    .unwrap_or_default();
                write_http_response(
                    &mut stream,
                    "400 Bad Request",
                    "application/json",
                    &sec_headers,
                    &body,
                )
                .await;
            }
        }
        return;
    }

    if req.method == "GET" && req.path == "/api/studio/chat" {
        let repo = active_repo.read().await.clone();
        let tid = query_param(req.query.as_deref(), "thread").unwrap_or_else(|| "team".into());
        let messages = load_chat_history(&repo, &tid);
        let rs = run_states
            .read()
            .await
            .get(&repo.display().to_string())
            .cloned()
            .unwrap_or_else(|| StudioRunState {
                running: false,
                thread_id: tid.clone(),
                ..Default::default()
            });
        let body = serde_json::to_vec(&serde_json::json!({
            "thread_id": tid,
            "messages": messages,
            "run_state": rs,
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

    if req.method == "POST" && req.path == "/api/studio/chat" {
        if let Err((status, msg)) = check_write_auth(&req, control_port, &control_token) {
            write_http_response(&mut stream, status, "application/json", &sec_headers, msg).await;
            return;
        }
        let Ok(parsed) = serde_json::from_slice::<StudioChatSendBody>(&req.body) else {
            write_http_response(
                &mut stream,
                "400 Bad Request",
                "application/json",
                &sec_headers,
                br#"{"error":"invalid chat payload"}"#,
            )
            .await;
            return;
        };
        let repo = active_repo.read().await.clone();
        let user_msg = ChatMessage {
            id: uuid::Uuid::new_v4().to_string(),
            thread_id: parsed.thread_id.clone(),
            role: "user".into(),
            bot_id: None,
            bot_name: "你".into(),
            bot_avatar: "🧑".into(),
            text: parsed.text.clone(),
            attachments: parsed.attachments.clone(),
            slot_used: None,
            model_used: None,
            effort_used: None,
            tokens: None,
            checkpoint_sha: None,
            changed_files: vec![],
            created_at: Utc::now(),
        };
        let _ = append_chat_message(&repo, &user_msg);
        let rs_clone = Arc::clone(&run_states);
        let repo_clone = repo.clone();
        let tid_clone = parsed.thread_id.clone();
        tokio::spawn(async move {
            execute_studio_chat_turn(
                repo_clone,
                tid_clone,
                parsed.text,
                parsed.attachments,
                rs_clone,
            )
            .await;
        });
        let body = serde_json::to_vec(&serde_json::json!({
            "accepted": true,
            "message": user_msg
        }))
        .unwrap_or_default();
        write_http_response(
            &mut stream,
            "202 Accepted",
            "application/json",
            &sec_headers,
            &body,
        )
        .await;
        return;
    }

    if req.method == "POST" && req.path == "/api/studio/chat/clear" {
        if let Err((status, msg)) = check_write_auth(&req, control_port, &control_token) {
            write_http_response(&mut stream, status, "application/json", &sec_headers, msg).await;
            return;
        }
        let Ok(parsed) = serde_json::from_slice::<StudioChatSendBody>(&req.body) else {
            write_http_response(
                &mut stream,
                "400 Bad Request",
                "application/json",
                &sec_headers,
                br#"{"error":"invalid clear payload"}"#,
            )
            .await;
            return;
        };
        let repo = active_repo.read().await.clone();
        let _ = clear_chat_history(&repo, &parsed.thread_id);
        write_http_response(
            &mut stream,
            "200 OK",
            "application/json",
            &sec_headers,
            br#"{"cleared":true}"#,
        )
        .await;
        return;
    }

    if req.method == "POST" && req.path == "/api/studio/upload" {
        if let Err((status, msg)) = check_write_auth(&req, control_port, &control_token) {
            write_http_response(&mut stream, status, "application/json", &sec_headers, msg).await;
            return;
        }
        let Ok(parsed) = serde_json::from_slice::<StudioUploadBody>(&req.body) else {
            write_http_response(
                &mut stream,
                "400 Bad Request",
                "application/json",
                &sec_headers,
                br#"{"error":"invalid upload payload"}"#,
            )
            .await;
            return;
        };
        let repo = active_repo.read().await.clone();
        match save_uploaded_attachment(&repo, &parsed.filename, &parsed.data_base64) {
            Ok(rel) => {
                let body =
                    serde_json::to_vec(&serde_json::json!({ "path": rel })).unwrap_or_default();
                write_http_response(
                    &mut stream,
                    "200 OK",
                    "application/json",
                    &sec_headers,
                    &body,
                )
                .await;
            }
            Err(e) => {
                let body = serde_json::to_vec(&serde_json::json!({ "error": e.to_string() }))
                    .unwrap_or_default();
                write_http_response(
                    &mut stream,
                    "400 Bad Request",
                    "application/json",
                    &sec_headers,
                    &body,
                )
                .await;
            }
        }
        return;
    }

    if req.method == "GET" && req.path == "/api/studio/files" {
        let repo = active_repo.read().await.clone();
        let files = list_workspace_files(&repo);
        let body = serde_json::to_vec(&files).unwrap_or_default();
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

    if req.method == "GET" && req.path == "/api/studio/file" {
        let repo = active_repo.read().await.clone();
        let rel = query_param(req.query.as_deref(), "path").unwrap_or_default();
        match read_workspace_file(&repo, &rel) {
            Ok(content) => {
                let body = serde_json::to_vec(&serde_json::json!({
                    "path": rel,
                    "content": content,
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
            }
            Err(e) => {
                let body = serde_json::to_vec(&serde_json::json!({ "error": e.to_string() }))
                    .unwrap_or_default();
                write_http_response(
                    &mut stream,
                    "400 Bad Request",
                    "application/json",
                    &sec_headers,
                    &body,
                )
                .await;
            }
        }
        return;
    }

    if req.method == "POST" && req.path == "/api/studio/undo" {
        if let Err((status, msg)) = check_write_auth(&req, control_port, &control_token) {
            write_http_response(&mut stream, status, "application/json", &sec_headers, msg).await;
            return;
        }
        let Ok(parsed) = serde_json::from_slice::<StudioUndoBody>(&req.body) else {
            write_http_response(
                &mut stream,
                "400 Bad Request",
                "application/json",
                &sec_headers,
                br#"{"error":"invalid undo payload"}"#,
            )
            .await;
            return;
        };
        let repo = active_repo.read().await.clone();
        match undo_to_checkpoint(&repo, &parsed.checkpoint_sha).await {
            Ok(sha) => {
                let body =
                    serde_json::to_vec(&serde_json::json!({ "restored": sha })).unwrap_or_default();
                write_http_response(
                    &mut stream,
                    "200 OK",
                    "application/json",
                    &sec_headers,
                    &body,
                )
                .await;
            }
            Err(e) => {
                let body = serde_json::to_vec(&serde_json::json!({ "error": e.to_string() }))
                    .unwrap_or_default();
                write_http_response(
                    &mut stream,
                    "400 Bad Request",
                    "application/json",
                    &sec_headers,
                    &body,
                )
                .await;
            }
        }
        return;
    }

    if req.method == "GET" && req.path == "/api/studio/context" {
        let repo = active_repo.read().await.clone();
        let studio_root = repo.join(".studio");
        let plans = list_md_names(&studio_root.join("plans"));
        let docs = list_md_names(&studio_root.join("docs"));
        let designs = list_md_names(&studio_root.join("designs"));
        let tasks = list_md_names(&studio_root.join("tasks"));
        let skills = list_skills(&repo);
        let core_mem =
            std::fs::read_to_string(studio_root.join("memories").join("PROJECT_MEMORY.md"))
                .unwrap_or_default();
        let mem_entries = parse_memory_entries(&core_mem, Utc::now().date_naive());
        let body = serde_json::to_vec(&serde_json::json!({
            "initialized": studio_root.is_dir(),
            "plans": plans,
            "docs": docs,
            "designs": designs,
            "tasks": tasks,
            "skills": skills.iter().map(|s| serde_json::json!({
                "id": s.id,
                "slug": s.slug,
                "title": s.title,
                "status": s.status,
                "rel_path": s.rel_path,
            })).collect::<Vec<_>>(),
            "memories_count": mem_entries.iter().filter(|e| !e.expired).count(),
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

    if req.method == "GET" && req.path == "/api/studio/assignments" {
        let Some(store) = get_or_init_store(&active_repo, &store_lock).await else {
            write_http_response(
                &mut stream,
                "503 Service Unavailable",
                "application/json",
                &sec_headers,
                br#"{"error":"store unavailable"}"#,
            )
            .await;
            return;
        };
        let rt = AssignmentRuntime::new(store.pool());
        let aid = query_param(req.query.as_deref(), "id");
        let assignee = query_param(req.query.as_deref(), "assignee");
        let status_q = query_param(req.query.as_deref(), "status")
            .and_then(|s| AssignmentStatus::from_str_checked(&s).ok());
        let assignments = rt
            .list_assignments(status_q, assignee.as_deref())
            .await
            .unwrap_or_default();
        let events = match aid {
            Some(ref id) => rt.list_events(id).await.unwrap_or_default(),
            None => Vec::new(),
        };
        let body = serde_json::to_vec(&serde_json::json!({
            "assignments": assignments,
            "events": events,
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

    if req.method == "POST" && req.path == "/api/studio/assignments" {
        if let Err((status, msg)) = check_write_auth(&req, control_port, &control_token) {
            write_http_response(&mut stream, status, "application/json", &sec_headers, msg).await;
            return;
        }
        let Ok(parsed) = serde_json::from_slice::<StudioAssignmentCreateBody>(&req.body) else {
            write_http_response(
                &mut stream,
                "400 Bad Request",
                "application/json",
                &sec_headers,
                br#"{"error":"invalid assignment payload"}"#,
            )
            .await;
            return;
        };
        let Some(store) = get_or_init_store(&active_repo, &store_lock).await else {
            write_http_response(
                &mut stream,
                "503 Service Unavailable",
                "application/json",
                &sec_headers,
                br#"{"error":"store unavailable"}"#,
            )
            .await;
            return;
        };
        let repo = active_repo.read().await.clone();
        let bots = load_bots(&repo);
        let can_delegate = parsed
            .requester_bot_id
            .as_deref()
            .and_then(|rid| bots.iter().find(|b| b.id == rid))
            .is_some_and(|b| b.can_delegate);
        let Ok(mode) = AssignmentMode::from_str_checked(&parsed.mode) else {
            write_http_response(
                &mut stream,
                "400 Bad Request",
                "application/json",
                &sec_headers,
                br#"{"error":"invalid assignment mode"}"#,
            )
            .await;
            return;
        };
        let rt = AssignmentRuntime::new(store.pool());
        match rt
            .enqueue(EnqueueAssignmentRequest {
                root_id: parsed.root_id,
                parent_id: parsed.parent_id,
                origin: parsed.origin,
                requester_bot_id: parsed.requester_bot_id,
                requester_can_delegate: can_delegate,
                assignee_bot_id: parsed.assignee_bot_id,
                thread_id: parsed.thread_id,
                in_room: parsed.in_room,
                mode,
                title: parsed.title,
                brief: parsed.brief,
                rework: parsed.rework,
            })
            .await
        {
            Ok(outcome) => {
                let body = serde_json::to_vec(&outcome).unwrap_or_default();
                write_http_response(
                    &mut stream,
                    "201 Created",
                    "application/json",
                    &sec_headers,
                    &body,
                )
                .await;
            }
            Err(e) => {
                let body = serde_json::to_vec(&serde_json::json!({ "error": e.to_string() }))
                    .unwrap_or_default();
                write_http_response(
                    &mut stream,
                    "400 Bad Request",
                    "application/json",
                    &sec_headers,
                    &body,
                )
                .await;
            }
        }
        return;
    }

    if req.method == "POST" && req.path == "/api/studio/assignments/transition" {
        if let Err((status, msg)) = check_write_auth(&req, control_port, &control_token) {
            write_http_response(&mut stream, status, "application/json", &sec_headers, msg).await;
            return;
        }
        let Ok(parsed) = serde_json::from_slice::<StudioAssignmentTransitionBody>(&req.body) else {
            write_http_response(
                &mut stream,
                "400 Bad Request",
                "application/json",
                &sec_headers,
                br#"{"error":"invalid transition payload"}"#,
            )
            .await;
            return;
        };
        let Some(store) = get_or_init_store(&active_repo, &store_lock).await else {
            write_http_response(
                &mut stream,
                "503 Service Unavailable",
                "application/json",
                &sec_headers,
                br#"{"error":"store unavailable"}"#,
            )
            .await;
            return;
        };
        let rt = AssignmentRuntime::new(store.pool());
        let res = match parsed.action.as_str() {
            "admit" => rt
                .admit_or_wait(&parsed.id, &parsed.busy_bots)
                .await
                .map(|a| serde_json::json!({ "assignment": a })),
            "wake" => rt
                .wake_waiting_for(&parsed.id)
                .await
                .map(|list| serde_json::json!({ "woken": list })),
            _ => {
                let Some(st_str) = parsed.status.as_deref() else {
                    write_http_response(
                        &mut stream,
                        "400 Bad Request",
                        "application/json",
                        &sec_headers,
                        br#"{"error":"missing status"}"#,
                    )
                    .await;
                    return;
                };
                match AssignmentStatus::from_str_checked(st_str) {
                    Ok(st) => rt
                        .transition(
                            &parsed.id,
                            st,
                            &parsed.actor,
                            &parsed.detail,
                            parsed.result_summary,
                            None,
                        )
                        .await
                        .map(|a| serde_json::json!({ "assignment": a })),
                    Err(e) => Err(e),
                }
            }
        };
        match res {
            Ok(val) => {
                let body = serde_json::to_vec(&val).unwrap_or_default();
                write_http_response(
                    &mut stream,
                    "200 OK",
                    "application/json",
                    &sec_headers,
                    &body,
                )
                .await;
            }
            Err(e) => {
                let body = serde_json::to_vec(&serde_json::json!({ "error": e.to_string() }))
                    .unwrap_or_default();
                write_http_response(
                    &mut stream,
                    "400 Bad Request",
                    "application/json",
                    &sec_headers,
                    &body,
                )
                .await;
            }
        }
        return;
    }

    if req.method == "GET" && req.path == "/api/studio/queue" {
        let Some(store) = get_or_init_store(&active_repo, &store_lock).await else {
            write_http_response(
                &mut stream,
                "503 Service Unavailable",
                "application/json",
                &sec_headers,
                br#"{"error":"store unavailable"}"#,
            )
            .await;
            return;
        };
        let tid = query_param(req.query.as_deref(), "thread_id").unwrap_or_else(|| "team".into());
        let items = steer_broker
            .list_queue(store.pool(), &tid)
            .await
            .unwrap_or_default();
        let active = steer_broker.is_turn_active(&tid).await;
        let body = serde_json::to_vec(&serde_json::json!({
            "thread_id": tid,
            "turn_active": active,
            "items": items,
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

    if req.method == "POST" && req.path == "/api/studio/queue" {
        if let Err((status, msg)) = check_write_auth(&req, control_port, &control_token) {
            write_http_response(&mut stream, status, "application/json", &sec_headers, msg).await;
            return;
        }
        let Ok(parsed) = serde_json::from_slice::<StudioQueueBody>(&req.body) else {
            write_http_response(
                &mut stream,
                "400 Bad Request",
                "application/json",
                &sec_headers,
                br#"{"error":"invalid queue payload"}"#,
            )
            .await;
            return;
        };
        let Some(store) = get_or_init_store(&active_repo, &store_lock).await else {
            write_http_response(
                &mut stream,
                "503 Service Unavailable",
                "application/json",
                &sec_headers,
                br#"{"error":"store unavailable"}"#,
            )
            .await;
            return;
        };
        let res: Result<serde_json::Value> = match parsed.action.as_str() {
            "enqueue" => steer_broker
                .enqueue(
                    store.pool(),
                    &parsed.thread_id,
                    &parsed.text,
                    parsed.attachments,
                )
                .await
                .map(|item| serde_json::json!({ "item": item })),
            "edit" => {
                let id = parsed.item_id.unwrap_or_default();
                steer_broker
                    .edit_item(store.pool(), &id, &parsed.text)
                    .await
                    .map(|item| serde_json::json!({ "item": item }))
            }
            "delete" => {
                let id = parsed.item_id.unwrap_or_default();
                steer_broker
                    .delete_item(store.pool(), &id)
                    .await
                    .map(|deleted| serde_json::json!({ "deleted": deleted }))
            }
            "reorder" => steer_broker
                .reorder_queue(store.pool(), &parsed.thread_id, &parsed.ordered_ids)
                .await
                .map(|items| serde_json::json!({ "items": items })),
            other => Err(KernelError::StoreError(format!(
                "unknown queue action '{other}'"
            ))),
        };
        match res {
            Ok(val) => {
                let body = serde_json::to_vec(&val).unwrap_or_default();
                write_http_response(
                    &mut stream,
                    "200 OK",
                    "application/json",
                    &sec_headers,
                    &body,
                )
                .await;
            }
            Err(e) => {
                let body = serde_json::to_vec(&serde_json::json!({ "error": e.to_string() }))
                    .unwrap_or_default();
                write_http_response(
                    &mut stream,
                    "400 Bad Request",
                    "application/json",
                    &sec_headers,
                    &body,
                )
                .await;
            }
        }
        return;
    }

    if req.method == "POST" && req.path == "/api/studio/steer" {
        if let Err((status, msg)) = check_write_auth(&req, control_port, &control_token) {
            write_http_response(&mut stream, status, "application/json", &sec_headers, msg).await;
            return;
        }
        let Ok(parsed) = serde_json::from_slice::<StudioSteerBody>(&req.body) else {
            write_http_response(
                &mut stream,
                "400 Bad Request",
                "application/json",
                &sec_headers,
                br#"{"error":"invalid steer payload"}"#,
            )
            .await;
            return;
        };
        let Some(store) = get_or_init_store(&active_repo, &store_lock).await else {
            write_http_response(
                &mut stream,
                "503 Service Unavailable",
                "application/json",
                &sec_headers,
                br#"{"error":"store unavailable"}"#,
            )
            .await;
            return;
        };
        match steer_broker
            .steer_turn(
                store.pool(),
                &parsed.thread_id,
                parsed.item_id.as_deref(),
                &parsed.text,
                parsed.timeout_ms,
            )
            .await
        {
            Ok(outcome) => {
                let body = serde_json::to_vec(&outcome).unwrap_or_default();
                write_http_response(
                    &mut stream,
                    "200 OK",
                    "application/json",
                    &sec_headers,
                    &body,
                )
                .await;
            }
            Err(e) => {
                let body = serde_json::to_vec(&serde_json::json!({ "error": e.to_string() }))
                    .unwrap_or_default();
                write_http_response(
                    &mut stream,
                    "400 Bad Request",
                    "application/json",
                    &sec_headers,
                    &body,
                )
                .await;
            }
        }
        return;
    }

    if req.method == "GET" && req.path == "/api/studio/memories" {
        let repo = active_repo.read().await.clone();
        let q = query_param(req.query.as_deref(), "q").unwrap_or_default();
        let recalled = recall_for_prompt(&repo, &q, Utc::now().date_naive(), 6_000);
        let journal = list_memory_journal(&repo);
        let body = serde_json::to_vec(&serde_json::json!({
            "recall": recalled,
            "journal": journal,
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

    if req.method == "POST" && req.path == "/api/studio/memories" {
        if let Err((status, msg)) = check_write_auth(&req, control_port, &control_token) {
            write_http_response(&mut stream, status, "application/json", &sec_headers, msg).await;
            return;
        }
        let Ok(parsed) = serde_json::from_slice::<StudioMemoryBody>(&req.body) else {
            write_http_response(
                &mut stream,
                "400 Bad Request",
                "application/json",
                &sec_headers,
                br#"{"error":"invalid memory payload"}"#,
            )
            .await;
            return;
        };
        let repo = active_repo.read().await.clone();
        let res: Result<serde_json::Value> = match parsed.action.as_str() {
            "append" => append_memory_entry(
                &repo,
                &parsed.actor,
                &parsed.source,
                &parsed.text,
                parsed.until_date.as_deref(),
            )
            .map(|(entry, journal)| serde_json::json!({ "entry": entry, "journal": journal })),
            "tidy" => tidy_expired_to_archive(&repo, &parsed.actor, Utc::now().date_naive())
                .map(|archived| serde_json::json!({ "archived": archived })),
            other => Err(KernelError::StoreError(format!(
                "unknown memory action '{other}'"
            ))),
        };
        match res {
            Ok(val) => {
                let body = serde_json::to_vec(&val).unwrap_or_default();
                write_http_response(
                    &mut stream,
                    "200 OK",
                    "application/json",
                    &sec_headers,
                    &body,
                )
                .await;
            }
            Err(e) => {
                let body = serde_json::to_vec(&serde_json::json!({ "error": e.to_string() }))
                    .unwrap_or_default();
                write_http_response(
                    &mut stream,
                    "400 Bad Request",
                    "application/json",
                    &sec_headers,
                    &body,
                )
                .await;
            }
        }
        return;
    }

    if req.method == "POST" && req.path == "/api/studio/memories/undo" {
        if let Err((status, msg)) = check_write_auth(&req, control_port, &control_token) {
            write_http_response(&mut stream, status, "application/json", &sec_headers, msg).await;
            return;
        }
        let Ok(parsed) = serde_json::from_slice::<StudioMemoryUndoBody>(&req.body) else {
            write_http_response(
                &mut stream,
                "400 Bad Request",
                "application/json",
                &sec_headers,
                br#"{"error":"invalid memory undo payload"}"#,
            )
            .await;
            return;
        };
        let repo = active_repo.read().await.clone();
        match undo_journal_entry(&repo, &parsed.entry_id) {
            Ok(rec) => {
                let body =
                    serde_json::to_vec(&serde_json::json!({ "undone": rec })).unwrap_or_default();
                write_http_response(
                    &mut stream,
                    "200 OK",
                    "application/json",
                    &sec_headers,
                    &body,
                )
                .await;
            }
            Err(e) => {
                let body = serde_json::to_vec(&serde_json::json!({ "error": e.to_string() }))
                    .unwrap_or_default();
                write_http_response(
                    &mut stream,
                    "400 Bad Request",
                    "application/json",
                    &sec_headers,
                    &body,
                )
                .await;
            }
        }
        return;
    }

    if req.method == "GET" && req.path == "/api/studio/skills" {
        let repo = active_repo.read().await.clone();
        let skills = list_skills(&repo);
        let body = serde_json::to_vec(&serde_json::json!({ "skills": skills })).unwrap_or_default();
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

    if req.method == "POST" && req.path == "/api/studio/skills/import" {
        if let Err((status, msg)) = check_write_auth(&req, control_port, &control_token) {
            write_http_response(&mut stream, status, "application/json", &sec_headers, msg).await;
            return;
        }
        let Ok(parsed) = serde_json::from_slice::<StudioSkillImportBody>(&req.body) else {
            write_http_response(
                &mut stream,
                "400 Bad Request",
                "application/json",
                &sec_headers,
                br#"{"error":"invalid skill import payload"}"#,
            )
            .await;
            return;
        };
        let repo = active_repo.read().await.clone();
        match import_skill_markdown(&repo, &parsed.raw_markdown, &parsed.source_label) {
            Ok(skill) => {
                let body =
                    serde_json::to_vec(&serde_json::json!({ "skill": skill })).unwrap_or_default();
                write_http_response(
                    &mut stream,
                    "201 Created",
                    "application/json",
                    &sec_headers,
                    &body,
                )
                .await;
            }
            Err(e) => {
                let body = serde_json::to_vec(&serde_json::json!({ "error": e.to_string() }))
                    .unwrap_or_default();
                write_http_response(
                    &mut stream,
                    "400 Bad Request",
                    "application/json",
                    &sec_headers,
                    &body,
                )
                .await;
            }
        }
        return;
    }

    if req.method == "POST" && req.path == "/api/studio/skills/status" {
        if let Err((status, msg)) = check_write_auth(&req, control_port, &control_token) {
            write_http_response(&mut stream, status, "application/json", &sec_headers, msg).await;
            return;
        }
        let Ok(parsed) = serde_json::from_slice::<StudioSkillStatusBody>(&req.body) else {
            write_http_response(
                &mut stream,
                "400 Bad Request",
                "application/json",
                &sec_headers,
                br#"{"error":"invalid skill status payload"}"#,
            )
            .await;
            return;
        };
        let repo = active_repo.read().await.clone();
        if parsed.status.eq_ignore_ascii_case("deny") {
            match deny_and_remove_staged_skill(&repo, &parsed.slug_or_id) {
                Ok(removed) => {
                    let body = serde_json::to_vec(&serde_json::json!({ "denied": removed }))
                        .unwrap_or_default();
                    write_http_response(
                        &mut stream,
                        "200 OK",
                        "application/json",
                        &sec_headers,
                        &body,
                    )
                    .await;
                }
                Err(e) => {
                    let body = serde_json::to_vec(&serde_json::json!({ "error": e.to_string() }))
                        .unwrap_or_default();
                    write_http_response(
                        &mut stream,
                        "400 Bad Request",
                        "application/json",
                        &sec_headers,
                        &body,
                    )
                    .await;
                }
            }
            return;
        }
        let Ok(target) = SkillStatus::from_str_checked(&parsed.status) else {
            write_http_response(
                &mut stream,
                "400 Bad Request",
                "application/json",
                &sec_headers,
                br#"{"error":"unknown skill status"}"#,
            )
            .await;
            return;
        };
        match set_skill_status(&repo, &parsed.slug_or_id, target) {
            Ok(skill) => {
                let body =
                    serde_json::to_vec(&serde_json::json!({ "skill": skill })).unwrap_or_default();
                write_http_response(
                    &mut stream,
                    "200 OK",
                    "application/json",
                    &sec_headers,
                    &body,
                )
                .await;
            }
            Err(e) => {
                let body = serde_json::to_vec(&serde_json::json!({ "error": e.to_string() }))
                    .unwrap_or_default();
                write_http_response(
                    &mut stream,
                    "400 Bad Request",
                    "application/json",
                    &sec_headers,
                    &body,
                )
                .await;
            }
        }
        return;
    }

    if req.method == "GET" && req.path == "/api/studio/skills/export" {
        let repo = active_repo.read().await.clone();
        let bots = load_bots(&repo);
        match export_sanitized_team_package(&repo, &bots) {
            Ok(md) => {
                write_http_response(
                    &mut stream,
                    "200 OK",
                    "text/markdown; charset=utf-8",
                    &sec_headers,
                    md.as_bytes(),
                )
                .await;
            }
            Err(e) => {
                let body = serde_json::to_vec(&serde_json::json!({ "error": e.to_string() }))
                    .unwrap_or_default();
                write_http_response(
                    &mut stream,
                    "500 Internal Server Error",
                    "application/json",
                    &sec_headers,
                    &body,
                )
                .await;
            }
        }
        return;
    }

    if req.method == "GET" && req.path == "/api/diff" {
        let repo = active_repo.read().await.clone();
        let base_ref = query_param(req.query.as_deref(), "base");
        let payload = build_read_only_diff_json(&repo, base_ref.as_deref()).await;
        let body = serde_json::to_vec(&payload).unwrap_or_default();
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

    if req.method == "GET" && req.path == "/api/events/stream" {
        let repo = active_repo.read().await.clone();
        let once = query_param(req.query.as_deref(), "once").as_deref() == Some("1");
        let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream; charset=utf-8\r\nCache-Control: no-cache\r\nConnection: keep-alive\r\nX-Content-Type-Options: nosniff\r\n\r\n";
        if stream.write_all(head.as_bytes()).await.is_err() {
            return;
        }
        let live_state = read_live_state(&repo).ok().flatten();
        let rs = run_states
            .read()
            .await
            .get(&repo.display().to_string())
            .cloned()
            .unwrap_or_default();
        let snap = serde_json::json!({
            "repo": repo.display().to_string(),
            "live_state": live_state,
            "run_state": rs,
        });
        let snap_evt = format!("event: snapshot\ndata: {}\n\n", snap);
        if stream.write_all(snap_evt.as_bytes()).await.is_err() {
            return;
        }

        let events_path = repo.join(".agent-kernel").join("live").join("events.jsonl");
        let mut sent_lines = 0usize;
        if let Ok(raw) = std::fs::read_to_string(&events_path) {
            for line in raw.lines().filter(|l| !l.trim().is_empty()) {
                let evt = format!("event: delta\ndata: {line}\n\n");
                if stream.write_all(evt.as_bytes()).await.is_err() {
                    return;
                }
                sent_lines += 1;
            }
        }
        let _ = stream.flush().await;
        if once {
            let _ = stream.shutdown().await;
            return;
        }

        for tick in 0..120u32 {
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            let cur_repo = active_repo.read().await.clone();
            let ev_path = cur_repo
                .join(".agent-kernel")
                .join("live")
                .join("events.jsonl");
            if let Ok(raw) = std::fs::read_to_string(&ev_path) {
                let lines: Vec<&str> = raw.lines().filter(|l| !l.trim().is_empty()).collect();
                if lines.len() > sent_lines {
                    for line in &lines[sent_lines..] {
                        let evt = format!("event: delta\ndata: {line}\n\n");
                        if stream.write_all(evt.as_bytes()).await.is_err() {
                            return;
                        }
                    }
                    sent_lines = lines.len();
                    let _ = stream.flush().await;
                }
            }
            if tick % 10 == 9 && stream.write_all(b": keepalive\n\n").await.is_err() {
                return;
            }
        }
        let _ = stream.shutdown().await;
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

    if req.method == "GET" && req.path == "/api/a2ui/surface" {
        let current_repo = active_repo.read().await.clone();
        let target_repo = query_param(req.query.as_deref(), "repo")
            .map(PathBuf::from)
            .filter(|p| p.is_dir())
            .unwrap_or_else(|| current_repo.clone());
        let live_state = read_live_state(&target_repo).ok().flatten();
        let snapshots = load_snapshots_for_repo(&target_repo, &current_repo, &store_lock).await;
        let tel_dir = target_repo.join(".agent-kernel").join("telemetry");
        let proposals = propose_evolutions(&tel_dir).unwrap_or_default();
        let a2ui = build_a2ui_surface_messages(
            &target_repo,
            live_state.as_ref(),
            &snapshots,
            &proposals,
            preview_port,
        );
        let body = serde_json::to_vec_pretty(&a2ui).unwrap_or_default();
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
        let pending_gates = if let Some(ref st) = live_state {
            if target_repo == current_repo {
                let guard = store_lock.read().await;
                if let Some(ref s) = *guard {
                    s.list_task_gates(&st.task_id)
                        .await
                        .unwrap_or_default()
                        .into_iter()
                        .filter(|g| g.status == GateStatus::Pending)
                        .collect()
                } else {
                    Vec::new()
                }
            } else {
                Vec::new()
            }
        } else {
            Vec::new()
        };
        let tel_dir = target_repo.join(".agent-kernel").join("telemetry");
        let evolution_proposals = propose_evolutions(&tel_dir).unwrap_or_default();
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
            pending_gates,
            evolution_proposals,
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
            "pause"
                | "resume"
                | "cancel"
                | "inject_note"
                | "accept_current"
                | "approve_gate"
                | "reject_gate"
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
            Some(ref s) => {
                if parsed.action == "approve_gate" {
                    let gate_name = parsed
                        .note
                        .as_deref()
                        .map(str::trim)
                        .filter(|v| !v.is_empty())
                        .unwrap_or("intent");
                    let _ = s
                        .set_task_gate(
                            &parsed.task_id,
                            gate_name,
                            GateStatus::Approved,
                            1,
                            Some("approved in Mission Control"),
                        )
                        .await;
                } else if parsed.action == "reject_gate" {
                    let gate_name = parsed
                        .note
                        .as_deref()
                        .map(str::trim)
                        .filter(|v| !v.is_empty())
                        .unwrap_or("intent");
                    let _ = s
                        .set_task_gate(
                            &parsed.task_id,
                            gate_name,
                            GateStatus::Rejected,
                            1,
                            Some("rejected in Mission Control"),
                        )
                        .await;
                }
                s.enqueue_control_command(&parsed.task_id, &parsed.action, parsed.note.as_deref())
                    .await
                    .ok()
            }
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
        let _ = AssignmentRuntime::new(s.pool())
            .pause_unfinished_on_boot()
            .await;
    }
    let store_lock = Arc::new(RwLock::new(store));

    let (shutdown_tx, mut shutdown_rx) = oneshot::channel::<()>();
    let active_repo = Arc::new(RwLock::new(repo));
    let repo_ctrl = Arc::clone(&active_repo);
    let repo_prev = Arc::clone(&active_repo);
    let tok_ctrl = control_token.clone();
    let run_states: StudioRunMap = Arc::new(RwLock::new(HashMap::new()));
    let steer_broker = SteerBroker::new();

    tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = &mut shutdown_rx => break,
                res = control_listener.accept() => {
                    if let Ok((stream, _)) = res {
                        let ctx = ControlServerCtx {
                            active_repo: Arc::clone(&repo_ctrl),
                            store_lock: Arc::clone(&store_lock),
                            run_states: Arc::clone(&run_states),
                            steer_broker: steer_broker.clone(),
                            control_port: actual_control_port,
                            preview_port: actual_preview_port,
                            control_token: tok_ctrl.clone(),
                        };
                        tokio::spawn(handle_control_connection(stream, ctx));
                    }
                }
                res = preview_listener.accept() => {
                    if let Ok((stream, _)) = res {
                        let r = repo_prev.read().await.clone();
                        let pref = preview_ref.clone();
                        tokio::spawn(handle_preview_connection(stream, r, pref, actual_control_port));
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
