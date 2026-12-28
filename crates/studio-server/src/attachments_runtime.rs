use crate::studio_runtime::{now_epoch_ms, StudioAppState};
use axum::body::Bytes;
use axum::extract::{Path as AxPath, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use studio_gateway::live_adapters::TurnImage;
use studio_glacier::egress_client::sha256_hex;
use studio_glacier::freeze_boundary::generate_owner_token_hex;

pub const MAX_ATTACHMENT_BYTES: usize = 10 * 1024 * 1024;
pub const MAX_ATTACHMENTS_PER_MESSAGE: usize = 10;
const MAX_FILE_RESULTS: usize = 50;
const IMAGE_PROVIDERS: [&str; 4] = [
    "codex_app_server",
    "claude_stream_json",
    "antigravity_acp",
    "gemini_cli",
];

#[derive(Debug, Deserialize)]
pub struct AttachAuthQuery {
    token: Option<String>,
    #[serde(default)]
    name: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct FilesQuery {
    token: Option<String>,
    #[serde(default)]
    q: Option<String>,
    #[serde(default)]
    limit: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttachmentMeta {
    pub attachment_id: String,
    pub name: String,
    pub mime: String,
    pub size: u64,
    pub sha256: String,
    pub kind: String,
    pub blob: String,
}

impl AttachmentMeta {
    pub fn view(&self) -> Value {
        json!({"attachment_id": self.attachment_id, "name": self.name, "mime": self.mime, "size": self.size, "kind": self.kind})
    }
}

fn unauthorized() -> Response {
    (
        StatusCode::UNAUTHORIZED,
        Json(json!({"error": "unauthorized"})),
    )
        .into_response()
}

fn fail(status: StatusCode, error: &str, extra: Value) -> Response {
    let mut body = json!({"ok": false, "error": error});
    if let (Some(obj), Value::Object(more)) = (body.as_object_mut(), extra) {
        obj.extend(more);
    }
    (status, Json(body)).into_response()
}

// Security invariant: the type comes only from magic bytes; extension and Content-Type are ignored, and SVG (scriptable) is never an image.
pub fn sniff(bytes: &[u8]) -> (&'static str, &'static str, &'static str) {
    if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        ("image/png", "image", "png")
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        ("image/jpeg", "image", "jpg")
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        ("image/gif", "image", "gif")
    } else if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        ("image/webp", "image", "webp")
    } else if bytes.starts_with(b"%PDF-") {
        ("application/pdf", "file", "pdf")
    } else if !bytes.contains(&0) && std::str::from_utf8(bytes).is_ok() {
        ("text/plain; charset=utf-8", "file", "txt")
    } else {
        ("application/octet-stream", "file", "bin")
    }
}

fn clean_name(raw: &str) -> String {
    let base = raw.rsplit(['/', '\\']).next().unwrap_or(raw);
    let cleaned: String = base
        .chars()
        .filter(|c| !c.is_control() && !matches!(c, '"' | '\\'))
        .take(200)
        .collect();
    let t = cleaned.trim().trim_start_matches('.').to_string();
    if t.is_empty() {
        "attachment".to_string()
    } else {
        t
    }
}

fn valid_id(id: &str) -> bool {
    id.len() == 36 && id.starts_with("att-") && id[4..].chars().all(|c| c.is_ascii_hexdigit())
}

fn attachments_root(state: &StudioAppState) -> PathBuf {
    state.data_dir.join("attachments")
}

fn private_dir(path: &Path) -> std::io::Result<()> {
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))
}

fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?;
    f.write_all(bytes)?;
    f.sync_all()
}

pub fn load_meta(state: &StudioAppState, id: &str) -> Option<AttachmentMeta> {
    if !valid_id(id) {
        return None;
    }
    let raw = std::fs::read_to_string(attachments_root(state).join(id).join("meta.json")).ok()?;
    serde_json::from_str(&raw).ok()
}

fn blob_path(state: &StudioAppState, meta: &AttachmentMeta) -> PathBuf {
    attachments_root(state)
        .join(&meta.attachment_id)
        .join(&meta.blob)
}

pub async fn api_attachments_upload(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AttachAuthQuery>,
    body: Bytes,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return unauthorized();
    }
    if body.is_empty() {
        return fail(StatusCode::BAD_REQUEST, "empty_attachment", json!({}));
    }
    if body.len() > MAX_ATTACHMENT_BYTES {
        return fail(
            StatusCode::PAYLOAD_TOO_LARGE,
            "attachment_too_large",
            json!({"max_bytes": MAX_ATTACHMENT_BYTES}),
        );
    }
    let name = clean_name(q.name.as_deref().unwrap_or("attachment"));
    let (mime, kind, ext) = sniff(&body);
    let Ok(rand) = generate_owner_token_hex() else {
        return fail(
            StatusCode::INTERNAL_SERVER_ERROR,
            "entropy_unavailable",
            json!({}),
        );
    };
    let meta = AttachmentMeta {
        attachment_id: format!("att-{rand}"),
        name,
        mime: mime.to_string(),
        size: body.len() as u64,
        sha256: sha256_hex(&body),
        kind: kind.to_string(),
        blob: format!("blob.{ext}"),
    };
    let root = attachments_root(&state);
    let dir = root.join(&meta.attachment_id);
    let stored = (|| -> std::io::Result<()> {
        private_dir(&root)?;
        private_dir(&dir)?;
        write_private(&dir.join(&meta.blob), &body)?;
        write_private(
            &dir.join("meta.json"),
            serde_json::to_string(&meta).unwrap_or_default().as_bytes(),
        )
    })();
    if let Err(e) = stored {
        let _ = std::fs::remove_dir_all(&dir);
        return fail(
            StatusCode::INTERNAL_SERVER_ERROR,
            "attachment_store_failed",
            json!({"detail": e.to_string()}),
        );
    }
    let mut view = meta.view();
    view["sha256"] = json!(meta.sha256);
    view["created_at_ms"] = json!(now_epoch_ms());
    Json(view).into_response()
}

pub async fn api_attachment_get(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    AxPath(id): AxPath<String>,
    Query(q): Query<AttachAuthQuery>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return unauthorized();
    }
    let Some(meta) = load_meta(&state, &id) else {
        return fail(StatusCode::NOT_FOUND, "attachment_not_found", json!({}));
    };
    let Ok(bytes) = std::fs::read(blob_path(&state, &meta)) else {
        return fail(StatusCode::NOT_FOUND, "attachment_blob_missing", json!({}));
    };
    let mut resp = (StatusCode::OK, bytes).into_response();
    let h = resp.headers_mut();
    let ctype = if meta.kind == "image" {
        meta.mime.as_str()
    } else {
        "application/octet-stream"
    };
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_str(ctype)
            .unwrap_or(HeaderValue::from_static("application/octet-stream")),
    );
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    h.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("default-src 'none'; sandbox"),
    );
    h.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-store"),
    );
    if meta.kind != "image" {
        let ascii: String = meta
            .name
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || "._-".contains(c) {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        let disp = format!("attachment; filename=\"{ascii}\"");
        if let Ok(v) = HeaderValue::from_str(&disp) {
            h.insert(header::CONTENT_DISPOSITION, v);
        }
    }
    resp
}

// RATIONALE: one place turns a request's attachment ids into stored metadata and enforces what this release can send to a model.
pub fn prepare_attachments(
    state: &StudioAppState,
    ids: &[String],
    provider: &str,
) -> Result<Vec<AttachmentMeta>, Response> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    if ids.len() > MAX_ATTACHMENTS_PER_MESSAGE {
        return Err(fail(
            StatusCode::BAD_REQUEST,
            "too_many_attachments",
            json!({"max": MAX_ATTACHMENTS_PER_MESSAGE}),
        ));
    }
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for id in ids {
        if !seen.insert(id.clone()) {
            continue;
        }
        let Some(meta) = load_meta(state, id) else {
            return Err(fail(
                StatusCode::BAD_REQUEST,
                "attachment_not_found",
                json!({"attachment_id": id}),
            ));
        };
        out.push(meta);
    }
    if let Some(f) = out.iter().find(|m| m.kind != "image") {
        return Err(fail(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "file_attachments_not_supported_yet",
            json!({"attachment_id": f.attachment_id, "mime": f.mime}),
        ));
    }
    if !IMAGE_PROVIDERS.contains(&provider) {
        return Err(fail(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "provider_does_not_accept_images",
            json!({"provider": provider}),
        ));
    }
    Ok(out)
}

pub fn attachments_json(metas: &[AttachmentMeta]) -> String {
    serde_json::to_string(metas).unwrap_or_else(|_| "[]".to_string())
}

pub fn parse_attachments_json(raw: &str) -> Vec<AttachmentMeta> {
    serde_json::from_str(raw).unwrap_or_default()
}

pub fn view_attachments_json(raw: &str) -> Vec<Value> {
    parse_attachments_json(raw)
        .iter()
        .map(AttachmentMeta::view)
        .collect()
}

pub fn turn_images(state: &StudioAppState, metas: &[AttachmentMeta]) -> Vec<TurnImage> {
    metas
        .iter()
        .filter(|m| m.kind == "image")
        .map(|m| TurnImage {
            mime: m.mime.clone(),
            path: blob_path(state, m),
            sha256: m.sha256.clone(),
        })
        .collect()
}

fn list_candidates(root: &Path) -> Vec<String> {
    let list = [
        "ls-files",
        "-z",
        "--cached",
        "--others",
        "--exclude-standard",
    ];
    let out = studio_workbench::safe_git::git(root, &list).output();
    match out {
        Ok(o) if o.status.success() => String::from_utf8_lossy(&o.stdout)
            .split('\0')
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect(),
        _ => Vec::new(),
    }
}

// Security invariant: only files that resolve inside the workspace are listed; .git and symlinks escaping the root are dropped.
fn inside_workspace(root_canon: &Path, root: &Path, rel: &str) -> bool {
    if rel.split('/').any(|c| c == ".git" || c == "..") {
        return false;
    }
    let full = root.join(rel);
    match std::fs::symlink_metadata(&full) {
        Ok(m) if m.file_type().is_symlink() => std::fs::canonicalize(&full)
            .map(|t| t.starts_with(root_canon))
            .unwrap_or(false),
        Ok(m) => m.is_file(),
        Err(_) => false,
    }
}

fn score(path: &str, q: &str) -> Option<usize> {
    if q.is_empty() {
        return Some(path.len());
    }
    let p = path.to_lowercase();
    if let Some(i) = p.rsplit('/').next().and_then(|name| name.find(q)) {
        return Some(i);
    }
    p.find(q).map(|i| 1000 + i)
}

pub async fn api_workspace_files(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<FilesQuery>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return unauthorized();
    }
    let root = match state.active_workspace_root() {
        Ok(r) => r,
        Err(e) => {
            return fail(
                StatusCode::CONFLICT,
                "active_workspace_unavailable",
                json!({"detail": e}),
            )
        }
    };
    let limit = q.limit.unwrap_or(20).clamp(1, MAX_FILE_RESULTS);
    let query = q.q.unwrap_or_default().trim().to_lowercase();
    let listed = tokio::task::spawn_blocking(move || {
        let canon = std::fs::canonicalize(&root).unwrap_or_else(|_| root.clone());
        let mut hits: Vec<(usize, String)> = list_candidates(&root)
            .into_iter()
            .filter_map(|p| score(&p, &query).map(|s| (s, p)))
            .collect();
        hits.sort();
        let mut files = Vec::new();
        let mut truncated = false;
        for (_, p) in hits {
            if !inside_workspace(&canon, &root, &p) {
                continue;
            }
            if files.len() == limit {
                truncated = true;
                break;
            }
            files.push(json!({"path": p}));
        }
        (files, truncated)
    })
    .await;
    match listed {
        Ok((files, truncated)) => {
            Json(json!({"files": files, "truncated": truncated})).into_response()
        }
        Err(e) => fail(
            StatusCode::INTERNAL_SERVER_ERROR,
            "file_listing_failed",
            json!({"detail": e.to_string()}),
        ),
    }
}
