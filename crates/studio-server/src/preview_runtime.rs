use crate::studio_runtime::{AuthQuery, StudioAppState};
use axum::body::Body;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::io::{Read, Seek, SeekFrom};
use std::net::{Ipv4Addr, SocketAddr};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use studio_glacier::egress_client::sha256_hex;
use tokio::net::TcpListener;

const PREFERRED_PORT: u16 = 17421;
const MAX_PREVIEW_BYTES: u64 = 64 * 1024 * 1024;
const MAX_SOURCE_BYTES: u64 = 1024 * 1024;
const MAX_ALLOWED_DEV_ORIGINS: usize = 16;
const SAFE_FRAMEWORK_DOT_DIRS: [&str; 3] = [".vite", ".next", ".well-known"];
const BRIDGE_NAME: &str = "__studio_bridge.js";
const BRIDGE: &str = include_str!("preview_bridge.js");
const CSP: &str = include_str!("preview_csp.txt");

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DevPreviewTarget {
    pub url: String,
    pub origin: String,
    pub port: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DevUrlError {
    PreviewUnavailable,
    InvalidUrl,
    InvalidScheme,
    NonLoopbackHost,
    MissingOrInvalidPort,
    ControlPortForbidden,
    PreviewPortForbidden,
}

impl DevUrlError {
    pub fn code(self) -> &'static str {
        match self {
            Self::PreviewUnavailable => "preview_unavailable",
            Self::InvalidUrl => "invalid_dev_url",
            Self::InvalidScheme => "dev_url_must_be_http",
            Self::NonLoopbackHost => "dev_url_must_be_loopback",
            Self::MissingOrInvalidPort => "dev_url_port_required",
            Self::ControlPortForbidden => "dev_url_control_port_forbidden",
            Self::PreviewPortForbidden => "dev_url_preview_port_forbidden",
        }
    }

    fn status(self) -> StatusCode {
        match self {
            Self::PreviewUnavailable => StatusCode::SERVICE_UNAVAILABLE,
            Self::ControlPortForbidden | Self::PreviewPortForbidden | Self::NonLoopbackHost => {
                StatusCode::FORBIDDEN
            }
            Self::InvalidUrl | Self::InvalidScheme | Self::MissingOrInvalidPort => {
                StatusCode::BAD_REQUEST
            }
        }
    }
}

#[derive(Default)]
pub struct PreviewRuntime {
    running: OnceLock<Running>,
    dev_origins: Mutex<VecDeque<String>>,
    active_dev_url: Mutex<Option<String>>,
}

struct Running {
    secret: [u8; 32],
    control_port: u16,
    preview_port: u16,
}

impl std::fmt::Debug for PreviewRuntime {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PreviewRuntime").finish_non_exhaustive()
    }
}

impl Running {
    // Security invariant: each project has its own capability, so a page in one project cannot address the files of another.
    fn capability(&self, workspace_id: &str) -> String {
        let seed = [&self.secret[..], workspace_id.as_bytes()].concat();
        sha256_hex(&seed)[..32].to_string()
    }
}

impl PreviewRuntime {
    pub fn frame_policy(&self) -> Option<HeaderValue> {
        // Security invariant: frame-ancestors 'none' prevents clickjacking of Studio's control page,
        // while frame-src permits Studio's preview port plus validated loopback dev-server origins so
        // connecting a local dev server works immediately without reloading the SPA document.
        let port = self.running.get()?.preview_port;
        let mut policy = format!(
            "frame-ancestors 'none'; frame-src http://127.0.0.1:{port} http://127.0.0.1:* http://localhost:*"
        );
        let origins = self
            .dev_origins
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        for origin in origins.iter() {
            policy.push(' ');
            policy.push_str(origin);
        }
        HeaderValue::from_str(&policy).ok()
    }

    pub fn allowed_dev_origins(&self) -> Vec<String> {
        self.dev_origins
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .cloned()
            .collect()
    }

    /// Validates a local dev-server URL (`http://127.0.0.1:<port>` or `http://localhost:<port>`),
    /// strictly rejecting non-loopback hosts as well as Studio's own control and preview ports.
    pub fn validate_dev_url(&self, raw: &str) -> Result<DevPreviewTarget, DevUrlError> {
        let running = self.running.get().ok_or(DevUrlError::PreviewUnavailable)?;
        validate_loopback_dev_url(raw, running.control_port, running.preview_port)
    }

    pub fn blocked_ports(&self) -> Vec<u16> {
        match self.running.get() {
            Some(r) => vec![r.control_port, r.preview_port],
            None => Vec::new(),
        }
    }

    pub fn active_dev_url(&self) -> Option<String> {
        self.active_dev_url
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    pub fn clear_dev_url(&self) {
        *self
            .active_dev_url
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = None;
    }

    /// Validates a local dev-server URL and adds its origin to the allowed `frame-src` set.
    pub fn allow_dev_url(&self, raw: &str) -> Result<DevPreviewTarget, DevUrlError> {
        let target = self.validate_dev_url(raw)?;
        let mut origins = self
            .dev_origins
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if !origins.iter().any(|existing| existing == &target.origin) {
            if origins.len() >= MAX_ALLOWED_DEV_ORIGINS {
                origins.pop_front();
            }
            origins.push_back(target.origin.clone());
        }
        *self
            .active_dev_url
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(target.url.clone());
        Ok(target)
    }
}

pub fn validate_loopback_dev_url(
    raw: &str,
    control_port: u16,
    preview_port: u16,
) -> Result<DevPreviewTarget, DevUrlError> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.chars().any(|c| c.is_whitespace() || c.is_control())
        || trimmed.contains('\\')
    {
        return Err(DevUrlError::InvalidUrl);
    }
    let Some(rest) = trimmed.strip_prefix("http://") else {
        return Err(DevUrlError::InvalidScheme);
    };
    let split_at = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..split_at];
    let suffix = &rest[split_at..];
    if authority.is_empty() || authority.contains('@') {
        return Err(DevUrlError::InvalidUrl);
    }
    let Some((host_raw, port_str)) = authority.split_once(':') else {
        return Err(DevUrlError::MissingOrInvalidPort);
    };
    if port_str.contains(':')
        || port_str.is_empty()
        || !port_str.bytes().all(|b| b.is_ascii_digit())
    {
        return Err(DevUrlError::MissingOrInvalidPort);
    }
    let host = if host_raw == "127.0.0.1" {
        "127.0.0.1"
    } else if host_raw.eq_ignore_ascii_case("localhost") {
        "localhost"
    } else {
        return Err(DevUrlError::NonLoopbackHost);
    };
    let port = port_str
        .parse::<u16>()
        .ok()
        .filter(|&p| p > 0)
        .ok_or(DevUrlError::MissingOrInvalidPort)?;
    if port == control_port {
        return Err(DevUrlError::ControlPortForbidden);
    }
    if port == preview_port {
        return Err(DevUrlError::PreviewPortForbidden);
    }
    let origin = format!("http://{host}:{port}");
    let url = if suffix.is_empty() {
        format!("{origin}/")
    } else {
        format!("{origin}{suffix}")
    };
    Ok(DevPreviewTarget { url, origin, port })
}

pub fn routes() -> Router<Arc<StudioAppState>> {
    Router::new().route(
        "/api/preview/dev-url",
        get(api_preview_dev_url_get).post(api_preview_dev_url),
    )
}

fn fail(status: StatusCode, error: &str, extra: Value) -> Response {
    let mut body = json!({"ok": false, "error": error});
    if let (Some(obj), Value::Object(more)) = (body.as_object_mut(), extra) {
        obj.extend(more);
    }
    (status, Json(body)).into_response()
}

fn looks_secret(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    if SAFE_FRAMEWORK_DOT_DIRS.contains(&lower.as_str()) {
        return false;
    }
    lower.starts_with('.')
        || lower.starts_with("id_rsa")
        || lower.starts_with("id_ed25519")
        || [
            ".pem",
            ".key",
            ".p12",
            ".pfx",
            ".keychain",
            ".sqlite",
            ".db",
        ]
        .iter()
        .any(|ext| lower.ends_with(ext))
}

// Security invariant: a page may only read regular files inside the project; hidden files, key material and links that leave the project look missing.
fn open_project_file(root: &Path, relative: &str) -> Option<(PathBuf, std::fs::File, u64)> {
    let rel = Path::new(relative);
    let mut plain = PathBuf::new();
    for part in rel.components() {
        match part {
            Component::Normal(p) => plain.push(p),
            Component::CurDir => {}
            _ => return None,
        }
    }
    let canon_root = std::fs::canonicalize(root).ok()?;
    let mut target = std::fs::canonicalize(canon_root.join(&plain)).ok()?;
    if target.is_dir() {
        target = std::fs::canonicalize(target.join("index.html")).ok()?;
    }
    for path in [plain.as_path(), target.strip_prefix(&canon_root).ok()?] {
        if path
            .components()
            .any(|c| looks_secret(&c.as_os_str().to_string_lossy()))
        {
            return None;
        }
    }
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(&target)
        .ok()?;
    let meta = file.metadata().ok()?;
    meta.is_file().then_some((target, file, meta.len()))
}

fn mime_of(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase()
        .as_str()
    {
        "html" | "htm" => "text/html; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "json" | "map" => "application/json",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "avif" => "image/avif",
        "ico" => "image/x-icon",
        "mp4" => "video/mp4",
        "mov" => "video/quicktime",
        "webm" => "video/webm",
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        "m4a" => "audio/mp4",
        "woff2" => "font/woff2",
        "woff" => "font/woff",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "pdf" => "application/pdf",
        "wasm" => "application/wasm",
        _ => "text/plain; charset=utf-8",
    }
}

fn parse_range(headers: &HeaderMap, len: u64) -> Option<(u64, u64)> {
    let raw = headers.get(header::RANGE)?.to_str().ok()?;
    let (start, end) = raw.strip_prefix("bytes=")?.split_once('-')?;
    let last = len.checked_sub(1)?;
    let (from, to) = match (start.parse::<u64>().ok(), end.parse::<u64>().ok()) {
        (Some(a), Some(b)) => (a, b.min(last)),
        (Some(a), None) => (a, last),
        (None, Some(tail)) if start.is_empty() && tail > 0 => (len.saturating_sub(tail), last),
        _ => return None,
    };
    (from <= to).then_some((from, to))
}

fn has_base_tag(lower_html: &str) -> bool {
    let mut rest = lower_html;
    while let Some(idx) = rest.find("<base") {
        let after = &rest[idx + 5..];
        if after
            .chars()
            .next()
            .is_some_and(|c| c.is_whitespace() || c == '>' || c == '/')
        {
            return true;
        }
        rest = after;
    }
    false
}

fn with_bridge(html: &str, bridge_dir: &str) -> String {
    let lower = html.to_ascii_lowercase();
    let base_tag = if has_base_tag(&lower) {
        String::new()
    } else {
        format!("<base href=\"{bridge_dir}\">")
    };
    let tag = format!("{base_tag}<script src=\"{bridge_dir}{BRIDGE_NAME}\"></script>");
    let at = ["<head", "<html", "<!doctype"].iter().find_map(|open| {
        let start = lower.find(open)?;
        lower[start..].find('>').map(|end| start + end + 1)
    });
    let at = at.unwrap_or(0);
    format!("{}{tag}{}", &html[..at], &html[at..])
}

fn secure(mut resp: Response, control_port: u16, preview_port: u16) -> Response {
    let own = format!("http://127.0.0.1:{preview_port}");
    let is_pdf = resp
        .headers()
        .get(header::CONTENT_TYPE)
        .is_some_and(|v| v == "application/pdf");
    // OS-INVARIANT: Chrome refuses to show a PDF inside a sandboxed frame, so only PDF responses go without the sandbox directive.
    let sandbox = if is_pdf {
        ""
    } else {
        "; sandbox allow-scripts allow-same-origin allow-forms allow-modals allow-downloads allow-popups"
    };
    // Security invariant: a previewed page can run its own scripts but cannot reach the network, the control port, or be framed by anything except the studio.
    let csp = format!(
        "{}{sandbox}",
        CSP.trim()
            .replace("__OWN__", &own)
            .replace("__CONTROL_PORT__", &control_port.to_string())
    );
    let h = resp.headers_mut();
    if let Ok(v) = HeaderValue::from_str(&csp) {
        h.insert(header::CONTENT_SECURITY_POLICY, v);
    }
    for (name, value) in [
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        (header::REFERRER_POLICY, "no-referrer"),
        (header::CACHE_CONTROL, "no-store"),
    ] {
        h.insert(name, HeaderValue::from_static(value));
    }
    resp
}

async fn serve_file(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    AxumPath(tail): AxumPath<String>,
) -> Response {
    let Some(running) = state.preview.running.get() else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let (control_port, preview_port) = (running.control_port, running.preview_port);
    let host_ok = headers
        .get(header::HOST)
        .and_then(|h| h.to_str().ok())
        .is_some_and(|h| h == format!("127.0.0.1:{preview_port}"));
    let mut parts = tail.splitn(3, '/');
    let (cap, ws, path) = (
        parts.next().unwrap_or_default(),
        parts.next().unwrap_or_default(),
        parts.next().unwrap_or_default().to_string(),
    );
    let allowed = host_ok && constant_time_eq(cap, &running.capability(ws));
    let resp = if !allowed {
        StatusCode::NOT_FOUND.into_response()
    } else if path == BRIDGE_NAME {
        (
            [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
            BRIDGE.replace(
                "__CONTROL_ORIGIN__",
                &format!("http://127.0.0.1:{control_port}"),
            ),
        )
            .into_response()
    } else if let Ok(root) = state.workspace_root_for(ws) {
        let bridge_dir = format!("/p/{cap}/{ws}/");
        tokio::task::spawn_blocking(move || file_response(&root, &path, &headers, &bridge_dir))
            .await
            .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
    } else {
        StatusCode::NOT_FOUND.into_response()
    };
    secure(resp, control_port, preview_port)
}

fn constant_time_eq(a: &str, b: &str) -> bool {
    a.len() == b.len()
        && a.bytes()
            .zip(b.bytes())
            .fold(0, |acc, (x, y)| acc | (x ^ y))
            == 0
}

fn file_response(root: &Path, relative: &str, headers: &HeaderMap, bridge_dir: &str) -> Response {
    let Some((path, mut file, len)) = open_project_file(root, relative) else {
        return (StatusCode::NOT_FOUND, "文件不存在，或不允许预览。").into_response();
    };
    if len > MAX_PREVIEW_BYTES {
        return (StatusCode::PAYLOAD_TOO_LARGE, "文件超过 64 MB，不能预览。").into_response();
    }
    let mime = mime_of(&path);
    let html = mime.starts_with("text/html");
    let range = (!html && headers.contains_key(header::RANGE)).then(|| parse_range(headers, len));
    if range == Some(None) {
        return (
            StatusCode::RANGE_NOT_SATISFIABLE,
            [(header::CONTENT_RANGE, format!("bytes */{len}"))],
        )
            .into_response();
    }
    let (from, to) = range.flatten().unwrap_or((0, len.saturating_sub(1)));
    let mut bytes = Vec::new();
    let read = file
        .seek(SeekFrom::Start(from))
        .and_then(|_| file.take(to - from + 1).read_to_end(&mut bytes));
    if read.is_err() {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    }
    if html {
        let text = String::from_utf8_lossy(&bytes);
        return (
            [(header::CONTENT_TYPE, mime)],
            with_bridge(&text, bridge_dir),
        )
            .into_response();
    }
    let mut resp = Body::from(bytes).into_response();
    resp.headers_mut()
        .insert(header::CONTENT_TYPE, HeaderValue::from_static(mime));
    resp.headers_mut()
        .insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    if range.is_some() {
        *resp.status_mut() = StatusCode::PARTIAL_CONTENT;
        if let Ok(v) = HeaderValue::from_str(&format!("bytes {from}-{to}/{len}")) {
            resp.headers_mut().insert(header::CONTENT_RANGE, v);
        }
    }
    resp
}

pub async fn spawn_preview_server(
    state: Arc<StudioAppState>,
    control_port: u16,
    stop: tokio::sync::oneshot::Receiver<()>,
) -> Result<(), String> {
    let at = |port| SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let listener = match TcpListener::bind(at(PREFERRED_PORT)).await {
        Ok(l) => l,
        Err(_) => TcpListener::bind(at(0))
            .await
            .map_err(|e| format!("bind_preview_failed:{e}"))?,
    };
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    let mut secret = [0u8; 32];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut secret))
        .map_err(|e| format!("preview_secret_failed:{e}"))?;
    state
        .preview
        .running
        .set(Running {
            secret,
            control_port,
            preview_port: port,
        })
        .map_err(|_| "preview_already_running".to_string())?;
    let router = Router::new()
        .route("/p/{*tail}", get(serve_file))
        .with_state(state);
    tokio::spawn(async move {
        let _ = axum::serve(listener, router)
            .with_graceful_shutdown(async {
                let _ = stop.await;
            })
            .await;
    });
    Ok(())
}

#[derive(Debug, Deserialize)]
pub struct PreviewTargetQuery {
    #[serde(default)]
    pub token: Option<String>,
    #[serde(default)]
    pub dev_url: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct PreviewDevUrlBody {
    pub url: String,
}

pub(crate) async fn api_preview_dev_url_get(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return fail(StatusCode::UNAUTHORIZED, "unauthorized", json!({}));
    }
    let url = state.preview.active_dev_url();
    Json(json!({
        "ok": true,
        "url": url,
        "preview_url": url,
        "allowed_dev_origins": state.preview.allowed_dev_origins(),
        "frame_policy": state.preview.frame_policy().and_then(|v| v.to_str().ok().map(str::to_string)),
    }))
    .into_response()
}

pub(crate) async fn api_preview_dev_url(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    Json(body): Json<PreviewDevUrlBody>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return fail(StatusCode::UNAUTHORIZED, "unauthorized", json!({}));
    }
    if body.url.trim().is_empty() {
        state.preview.clear_dev_url();
        return Json(json!({
            "ok": true,
            "url": "",
            "preview_url": "",
            "allowed_dev_origins": state.preview.allowed_dev_origins(),
            "frame_policy": state.preview.frame_policy().and_then(|v| v.to_str().ok().map(str::to_string)),
        }))
        .into_response();
    }
    match state.preview.allow_dev_url(&body.url) {
        Ok(target) => Json(json!({
            "ok": true,
            "url": target.url,
            "preview_url": target.url,
            "origin": target.origin,
            "port": target.port,
            "allowed_dev_origins": state.preview.allowed_dev_origins(),
            "frame_policy": state.preview.frame_policy().and_then(|v| v.to_str().ok().map(str::to_string)),
        }))
        .into_response(),
        Err(err) => fail(err.status(), err.code(), json!({})),
    }
}

pub(crate) async fn api_preview_target(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<PreviewTargetQuery>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return fail(StatusCode::UNAUTHORIZED, "unauthorized", json!({}));
    }
    let Some(running) = state.preview.running.get() else {
        return fail(
            StatusCode::SERVICE_UNAVAILABLE,
            "preview_unavailable",
            json!({}),
        );
    };
    let dev_target = match q
        .dev_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw) => match state.preview.allow_dev_url(raw) {
            Ok(target) => Some(target),
            Err(err) => return fail(err.status(), err.code(), json!({})),
        },
        None => None,
    };
    let (ws, _) = state.active_scope();
    let origin = format!("http://127.0.0.1:{}", running.preview_port);
    let base = format!("{origin}/p/{}/{ws}/", running.capability(&ws));
    let mut payload = json!({
        "ok": true,
        "origin": origin,
        "base": base,
        "workspace_id": ws,
        "allowed_dev_origins": state.preview.allowed_dev_origins(),
    });
    if let (Some(obj), Some(dev)) = (payload.as_object_mut(), dev_target) {
        obj.insert("dev_url".to_string(), json!(dev.url));
        obj.insert("dev_origin".to_string(), json!(dev.origin));
        obj.insert("dev_port".to_string(), json!(dev.port));
    }
    Json(payload).into_response()
}

#[derive(Debug, Deserialize)]
pub struct SourceQuery {
    path: String,
    #[serde(default)]
    token: Option<String>,
}

pub(crate) async fn api_workspace_source(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<SourceQuery>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return fail(StatusCode::UNAUTHORIZED, "unauthorized", json!({}));
    }
    let Ok(root) = state.active_workspace_root() else {
        return fail(
            StatusCode::CONFLICT,
            "active_workspace_unavailable",
            json!({}),
        );
    };
    let read = tokio::task::spawn_blocking(move || {
        let (path, file, len) = open_project_file(&root, &q.path)?;
        let mut bytes = Vec::new();
        file.take(MAX_SOURCE_BYTES).read_to_end(&mut bytes).ok()?;
        Some((mime_of(&path), bytes, len))
    })
    .await
    .ok()
    .flatten();
    match read {
        None => fail(StatusCode::NOT_FOUND, "preview_file_not_found", json!({})),
        Some((_, bytes, _)) if bytes.contains(&0) => fail(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "preview_file_is_binary",
            json!({}),
        ),
        Some((mime, bytes, len)) => Json(json!({
            "ok": true,
            "mime": mime,
            "text": String::from_utf8_lossy(&bytes),
            "size": len,
            "truncated": len > MAX_SOURCE_BYTES
        }))
        .into_response(),
    }
}
