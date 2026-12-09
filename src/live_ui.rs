use std::collections::HashMap;
use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::process::Command;
use tokio::sync::oneshot;

use crate::domain::{KernelError, Result};
use crate::quota::{QuotaLedger, SlotSnapshot};
use crate::store::sqlite::{ControlCommandRecord, SqliteStore};
use crate::store::KernelStore;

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
    headers: HashMap<String, String>,
    body: Vec<u8>,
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
    let path = raw_target
        .split('?')
        .next()
        .unwrap_or(raw_target)
        .to_string();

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
        let items: String = files
            .iter()
            .map(|f| format!("<li><a href=\"/{f}\">{f}</a></li>"))
            .collect::<Vec<_>>()
            .join("\n");
        let html = format!(
            "<!doctype html><html><head><meta charset='utf-8'><title>Artifact Preview ({git_ref})</title></head>\
             <body style='font-family:system-ui;background:#111;color:#eee;padding:24px'>\
             <h2>Isolated Artifact Preview ({git_ref})</h2><ul>{items}</ul></body></html>"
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

#[derive(Serialize)]
struct ControlStatePayload {
    live_state: Option<LiveTaskState>,
    snapshots: Vec<SlotSnapshot>,
    preview_origin: String,
    control_origin: String,
}

async fn handle_control_connection(
    mut stream: TcpStream,
    repo: PathBuf,
    store: Option<SqliteStore>,
    control_port: u16,
    preview_port: u16,
    control_token: String,
) {
    let Some(req) = read_http_request(&mut stream).await else {
        return;
    };
    let sec_headers = [("X-Content-Type-Options", "nosniff")];

    if req.method == "GET" && req.path == "/" {
        let html = format!(
            r#"<!doctype html><html><head><meta charset='utf-8'><title>agent-kernel Mission Control</title></head>
<body style='font-family:system-ui;background:#0e1116;color:#e6edf3;padding:24px;max-width:960px;margin:auto'>
<h1>agent-kernel Mission Control</h1>
<p>Preview Origin (Isolated): <a style='color:#58a6ff' href='http://127.0.0.1:{preview_port}/' target='_blank'>http://127.0.0.1:{preview_port}/</a></p>
<div style='margin:12px 0'>
  <input id='note' placeholder='Inject steering note...' style='padding:6px;width:320px'>
  <button onclick="sendCmd('inject_note')">Inject Note</button>
  <button onclick="sendCmd('pause')">Pause</button>
  <button onclick="sendCmd('accept_current')">Accept Current</button>
</div>
<pre id='state' style='background:#161b22;padding:16px;border-radius:8px;overflow:auto'></pre>
<script>
const TOKEN = "{control_token}";
let currentTask = "active";
async function refresh() {{
  const r = await fetch('/api/state');
  const d = await r.json();
  if (d.live_state && d.live_state.task_id) currentTask = d.live_state.task_id;
  document.getElementById('state').textContent = JSON.stringify(d, null, 2);
}}
async function sendCmd(action) {{
  await fetch('/api/control', {{
    method: 'POST',
    headers: {{ 'Content-Type': 'application/json', 'X-Kernel-Control-Token': TOKEN }},
    body: JSON.stringify({{ task_id: currentTask, action, note: document.getElementById('note').value }})
  }});
  refresh();
}}
refresh(); setInterval(refresh, 2000);
</script></body></html>"#
        );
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

    if req.method == "GET" && req.path == "/api/state" {
        let live_state = read_live_state(&repo).ok().flatten();
        let snapshots = match store {
            Some(ref s) => s.list_slot_snapshots().await.unwrap_or_default(),
            None => vec![],
        };
        let payload = ControlStatePayload {
            live_state,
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

    if req.method == "POST" && req.path == "/api/control" {
        let tok_ok = req
            .headers
            .get("x-kernel-control-token")
            .is_some_and(|t| t == &control_token);
        if !tok_ok {
            write_http_response(
                &mut stream,
                "403 Forbidden",
                "application/json",
                &sec_headers,
                br#"{"error":"missing or invalid X-Kernel-Control-Token"}"#,
            )
            .await;
            return;
        }
        if let Some(origin) = req.headers.get("origin") {
            let allowed_ip = format!("http://127.0.0.1:{control_port}");
            let allowed_host = format!("http://localhost:{control_port}");
            if origin != &allowed_ip && origin != &allowed_host {
                write_http_response(
                    &mut stream,
                    "403 Forbidden",
                    "application/json",
                    &sec_headers,
                    br#"{"error":"cross-origin control request rejected"}"#,
                )
                .await;
                return;
            }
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
        let rec: Option<ControlCommandRecord> = match store {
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
    let store = SqliteStore::connect(&db_url).await.ok();
    if let Some(ref s) = store {
        let _ = s.migrate().await;
    }

    let (shutdown_tx, mut shutdown_rx) = oneshot::channel::<()>();
    let repo_ctrl = repo.clone();
    let repo_prev = repo;
    let tok_ctrl = control_token.clone();

    tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = &mut shutdown_rx => break,
                res = control_listener.accept() => {
                    if let Ok((stream, _)) = res {
                        let r = repo_ctrl.clone();
                        let s = store.clone();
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
                        let r = repo_prev.clone();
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
