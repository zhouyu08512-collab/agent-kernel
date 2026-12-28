use crate::studio_runtime::{
    begin_wal_side_effect, finish_wal_side_effect_err, finish_wal_side_effect_ok, now_epoch_ms,
    AuthQuery, SideEffectIntentParams, StudioAppState,
};
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};
use std::fs;
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use studio_glacier::egress_client::sha256_hex;
use studio_seams::{CapabilityGrant, MemoryRecallHit, MemoryRecordKind, RepoTrustState};
use studio_workbench::file_ops::backup_to_recovery;

pub const MAX_TEXT_BYTES: usize = 512 * 1024;
pub const MAX_IMAGE_BYTES: u64 = 5 * 1024 * 1024;
pub const RULES_DIR: &str = ".studio/rules";
pub const RULES_CHAR_LIMIT: usize = 6000;
const RULES_TRUST_DISABLED: &str = "disabled";
const MAX_LIST: usize = 500;
const MAX_DEPTH: usize = 6;
const EDITABLE_DIRS: [&str; 4] = [
    ".studio/rules",
    ".studio/plans",
    ".studio/design",
    ".studio/docs",
];
const AGENT_FILES: [&str; 3] = ["AGENTS.md", "CLAUDE.md", "GEMINI.md"];
const TEXT_EXT: [&str; 2] = ["md", "txt"];
const IMAGE_EXT: [&str; 6] = ["png", "jpg", "jpeg", "gif", "webp", "svg"];
static SEQ: AtomicU64 = AtomicU64::new(0);

pub fn routes() -> Router<Arc<StudioAppState>> {
    Router::new()
        .route("/api/project-center/overview", get(api_overview))
        .route("/api/project-center/pillar/{pillar}", get(api_pillar))
        .route(
            "/api/project-center/file",
            get(api_file_read).post(api_file_save),
        )
        .route("/api/project-center/raw", get(api_raw))
        .route("/api/project-center/rules/trust", post(api_rules_trust))
}

fn reply(status: StatusCode, body: Value) -> Response {
    (status, Json(body)).into_response()
}

fn fail(status: StatusCode, error: &str) -> Response {
    reply(status, json!({"ok": false, "error": error}))
}

fn authorized(state: &StudioAppState, headers: &HeaderMap, q: &AuthQuery) -> bool {
    state.verify_token(headers, q.token.as_deref())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Access {
    Editable,
    ReadOnlyText,
    Image,
}

fn ext_of(rel: &str) -> String {
    Path::new(rel)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase()
}

fn under(rel: &str, dir: &str) -> bool {
    rel.strip_prefix(dir).is_some_and(|r| r.starts_with('/'))
}

// Security invariant: the project center only ever touches an explicit allow-list; memory-pages, skills and everything else stay out of reach.
fn classify(rel: &str) -> Option<Access> {
    let ext = ext_of(rel);
    if EDITABLE_DIRS.iter().any(|d| under(rel, d)) {
        if TEXT_EXT.contains(&ext.as_str()) {
            return Some(Access::Editable);
        }
        if under(rel, ".studio/design") && IMAGE_EXT.contains(&ext.as_str()) {
            return Some(Access::Image);
        }
        return None;
    }
    if AGENT_FILES.contains(&rel) || (under(rel, "docs") && ext == "md") {
        return Some(Access::ReadOnlyText);
    }
    None
}

// Security invariant: a path is accepted only if it is relative, has no dot-dot or hidden-escape parts and no existing component is a symlink.
fn resolve(root: &Path, rel: &str) -> Result<(PathBuf, Access), &'static str> {
    let rel = rel.trim();
    if rel.is_empty() || rel.contains('\0') || rel.contains('\\') || rel.len() > 512 {
        return Err("invalid_path");
    }
    let p = Path::new(rel);
    if p.is_absolute() || p.components().any(|c| !matches!(c, Component::Normal(_))) {
        return Err("invalid_path");
    }
    let access = classify(rel).ok_or("path_not_allowed")?;
    let mut cur = root.to_path_buf();
    for c in p.components() {
        cur.push(c);
        match fs::symlink_metadata(&cur) {
            Ok(m) if m.file_type().is_symlink() => return Err("symlink_forbidden"),
            Ok(_) => {}
            Err(_) => break,
        }
    }
    Ok((root.join(rel), access))
}

fn active_root(state: &StudioAppState) -> Result<(String, PathBuf), Response> {
    let (ws, _) = state.active_scope();
    state
        .workspace_root_for(&ws)
        .map(|r| (ws, r))
        .map_err(|_| fail(StatusCode::CONFLICT, "active_workspace_unavailable"))
}

fn mtime_ms(meta: &fs::Metadata) -> u64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_millis() as u64)
}

fn walk(root: &Path, dir: &str, out: &mut Vec<Value>) {
    fn go(root: &Path, rel: &str, depth: usize, out: &mut Vec<Value>) {
        if depth > MAX_DEPTH || out.len() >= MAX_LIST {
            return;
        }
        let Ok(rd) = fs::read_dir(root.join(rel)) else {
            return;
        };
        let mut entries: Vec<_> = rd.flatten().collect();
        entries.sort_by_key(|e| e.file_name());
        for e in entries {
            let name = e.file_name().to_string_lossy().to_string();
            if name.starts_with('.') {
                continue;
            }
            let child = format!("{rel}/{name}");
            let Ok(meta) = fs::symlink_metadata(e.path()) else {
                continue;
            };
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.is_dir() {
                go(root, &child, depth + 1, out);
            } else if let Some(access) = classify(&child) {
                if out.len() >= MAX_LIST {
                    return;
                }
                out.push(json!({
                    "path": child,
                    "size": meta.len(),
                    "mtime_ms": mtime_ms(&meta),
                    "editable": access == Access::Editable,
                    "kind": if access == Access::Image { "image" } else { "text" }
                }));
            }
        }
    }
    if fs::symlink_metadata(root.join(dir)).is_ok_and(|m| m.is_dir()) {
        go(root, dir, 0, out);
    }
}

fn agent_files(root: &Path) -> Vec<Value> {
    AGENT_FILES
        .iter()
        .filter_map(|f| {
            let meta = fs::symlink_metadata(root.join(f)).ok()?;
            (meta.is_file()).then(|| {
                json!({"path": f, "size": meta.len(), "mtime_ms": mtime_ms(&meta), "editable": false, "kind": "text"})
            })
        })
        .collect()
}

#[derive(Debug)]
pub struct RuleFiles {
    pub files: Vec<(String, String)>,
    pub skipped: Vec<(String, &'static str)>,
}

fn rule_files(root: &Path) -> RuleFiles {
    let mut listed = Vec::new();
    walk(root, RULES_DIR, &mut listed);
    let mut out = RuleFiles {
        files: Vec::new(),
        skipped: Vec::new(),
    };
    for v in &listed {
        let Some(rel) = v["path"].as_str() else {
            continue;
        };
        match read_text(&root.join(rel)) {
            Ok(Some(text)) => out.files.push((rel.to_string(), text)),
            Ok(None) => {}
            Err(reason) => out.skipped.push((rel.to_string(), reason)),
        }
    }
    out
}

// RATIONALE: the set hash is order-independent, so "rules before the save + this save" can be compared with what is on disk afterwards.
pub fn rules_set_sha256(files: &[(String, String)]) -> String {
    let mut sorted: Vec<&(String, String)> = files.iter().collect();
    sorted.sort_by(|a, b| a.0.cmp(&b.0));
    let mut buf = Vec::new();
    for (rel, text) in sorted {
        buf.extend_from_slice(rel.as_bytes());
        buf.push(0);
        buf.extend_from_slice(text.as_bytes());
        buf.push(0);
    }
    sha256_hex(&buf)
}

pub fn rules_sha_after_save(before: &[(String, String)], rel: &str, content: &str) -> String {
    let mut expected: Vec<(String, String)> =
        before.iter().filter(|(p, _)| p != rel).cloned().collect();
    expected.push((rel.to_string(), content.to_string()));
    rules_set_sha256(&expected)
}

pub fn carries_trust(expected_sha: &str, on_disk: &[(String, String)]) -> bool {
    rules_set_sha256(on_disk) == expected_sha
}

fn trust_key(repo_id: &str) -> String {
    format!("studio_rules_trusted:{repo_id}")
}

fn heading_of(line: &str) -> Option<(usize, &str)> {
    let t = line.trim_start();
    let level = t.chars().take_while(|c| *c == '#').count();
    if level == 0 || level > 6 {
        return None;
    }
    let rest = &t[level..];
    if !rest.starts_with([' ', '\t']) {
        return None;
    }
    let title = rest.trim().trim_end_matches('#').trim();
    (!title.is_empty()).then_some((level, title))
}

fn strip_list_marker(line: &str) -> &str {
    let t = line.trim();
    for m in ["- ", "* ", "+ "] {
        if let Some(rest) = t.strip_prefix(m) {
            return rest.trim_start();
        }
    }
    t
}

// RATIONALE: a rule keeps the headings it sits under ("[禁止] 用 rm -rf"), otherwise a list item under "## 禁止" would read as an instruction to do it.
pub fn rule_lines(text: &str) -> Vec<String> {
    let mut stack: Vec<(usize, String)> = Vec::new();
    let mut pending_heading = false;
    let mut out = Vec::new();
    let label = |stack: &[(usize, String)]| {
        stack
            .iter()
            .map(|(_, t)| t.as_str())
            .collect::<Vec<_>>()
            .join(" / ")
    };
    for line in text.lines() {
        if let Some((level, title)) = heading_of(line) {
            let is_child = stack.last().is_some_and(|(l, _)| level > *l);
            if pending_heading && !is_child {
                out.push(format!("[{}]", label(&stack)));
            }
            while stack.last().is_some_and(|(l, _)| *l >= level) {
                stack.pop();
            }
            stack.push((level, title.to_string()));
            pending_heading = true;
            continue;
        }
        let body = strip_list_marker(line);
        if body.is_empty() {
            continue;
        }
        pending_heading = false;
        out.push(if stack.is_empty() {
            body.to_string()
        } else {
            format!("[{}] {body}", label(&stack))
        });
    }
    if pending_heading {
        out.push(format!("[{}]", label(&stack)));
    }
    out
}

#[derive(Debug, Clone)]
pub struct RulesStatus {
    pub repo_trusted: bool,
    pub rules_trusted: bool,
    pub changed_since_trust: bool,
    pub sha256: String,
    pub hits: Vec<MemoryRecallHit>,
    pub total_chars: usize,
    pub truncated: bool,
    pub files: Vec<(String, String)>,
    pub skipped: Vec<(String, &'static str)>,
    pub not_injected: Vec<String>,
}

// Per User Decision A2 ("所有项目都应该给出信任"): when the repo is trusted (ReadWrite),
// .studio/rules defaults to active (rules_trusted = true) unless explicitly opted out
// via `trusted: false`, or explicitly pinned to a SHA that has since drifted on disk.
pub fn rules_status(state: &StudioAppState, workspace_id: &str) -> Option<RulesStatus> {
    let root = state.workspace_root_for(workspace_id).ok()?;
    let repo_id = state.memory_repo_id_for(workspace_id).ok()?;
    let RuleFiles { files, skipped } = rule_files(&root);
    let sha = rules_set_sha256(&files);
    let (repo_trusted, trusted_meta) = {
        let store = state.memory_store.lock().ok()?;
        (
            store.get_repo_trust(&repo_id).ok() == Some(RepoTrustState::ReadWrite),
            store.get_meta(&trust_key(&repo_id)).ok().flatten(),
        )
    };
    let (rules_trusted, changed_since_trust) = match trusted_meta.as_deref() {
        None => (repo_trusted, false),
        Some(RULES_TRUST_DISABLED) => (false, false),
        Some(pinned_sha) => {
            let matches = pinned_sha == sha.as_str();
            (repo_trusted && matches, !matches)
        }
    };
    let mut hits = Vec::new();
    let mut total = 0usize;
    let mut truncated = false;
    let mut not_injected = Vec::new();
    for (rel, text) in &files {
        let mut any = false;
        for (i, l) in rule_lines(text).iter().enumerate() {
            let n = l.chars().count();
            if truncated || total + n > RULES_CHAR_LIMIT {
                truncated = true;
                continue;
            }
            total += n;
            any = true;
            hits.push(MemoryRecallHit {
                item_id: format!("studio-rule:{rel}:{i}:{}", &sha256_hex(l.as_bytes())[..8]),
                repo_id: repo_id.clone(),
                kind: MemoryRecordKind::UserRule,
                entity_key: rel.clone(),
                body: l.clone(),
                source_ref: format!("studio-rules:{rel}"),
            });
        }
        if truncated && !any {
            not_injected.push(rel.clone());
        }
    }
    Some(RulesStatus {
        repo_trusted,
        rules_trusted,
        changed_since_trust,
        sha256: sha,
        hits,
        total_chars: total,
        truncated,
        files,
        skipped,
        not_injected,
    })
}

pub fn rules_for_injection(state: &StudioAppState, workspace_id: &str) -> Vec<MemoryRecallHit> {
    match rules_status(state, workspace_id) {
        Some(s) if s.repo_trusted && s.rules_trusted => s.hits,
        _ => Vec::new(),
    }
}

fn rules_json(s: &RulesStatus) -> Value {
    json!({
        "repo_trusted": s.repo_trusted,
        "rules_trusted": s.rules_trusted,
        "changed_since_trust": s.changed_since_trust,
        "injected": s.repo_trusted && s.rules_trusted && !s.hits.is_empty(),
        "sha256": s.sha256,
        "line_count": s.hits.len(),
        "total_chars": s.total_chars,
        "char_limit": RULES_CHAR_LIMIT,
        "truncated": s.truncated,
        "skipped": s.skipped.iter().map(|(p, r)| json!({"path": p, "reason": r})).collect::<Vec<_>>(),
        "over_limit": s.not_injected
    })
}

fn tasks_json(state: &StudioAppState, ws: &str) -> Value {
    let Ok(store) = state.kernel_store.lock() else {
        return json!({"threads": [], "unresolved_intents": 0});
    };
    let threads: Vec<Value> = store
        .list_threads(ws, false)
        .unwrap_or_default()
        .into_iter()
        .map(|t| {
            let queue: Vec<Value> = store
                .list_thread_queue(ws, &t.thread_id)
                .unwrap_or_default()
                .into_iter()
                .map(|q| json!({"queue_id": q.queue_id, "status": q.status, "prompt": q.prompt.chars().take(200).collect::<String>(), "created_at_ms": q.created_at_ms}))
                .collect();
            json!({"thread_id": t.thread_id, "title": t.title, "permission_mode": t.permission_mode, "updated_at_ms": t.updated_at_ms, "queue": queue})
        })
        .collect();
    let unresolved = store
        .list_unresolved_or_unknown()
        .map(|v| v.len())
        .unwrap_or(0);
    json!({"threads": threads, "unresolved_intents": unresolved})
}

fn pillar_items(root: &Path, pillar: &str) -> Option<Vec<Value>> {
    let mut out = Vec::new();
    match pillar {
        "rules" => {
            walk(root, RULES_DIR, &mut out);
            out.extend(agent_files(root));
        }
        "plans" => walk(root, ".studio/plans", &mut out),
        "design" => walk(root, ".studio/design", &mut out),
        "docs" => {
            walk(root, ".studio/docs", &mut out);
            walk(root, "docs", &mut out);
        }
        _ => return None,
    }
    Some(out)
}

fn skills_count(root: &Path) -> usize {
    fs::read_dir(root.join(".studio/skills"))
        .map(|rd| {
            rd.flatten()
                .filter(|e| e.file_name().to_string_lossy().ends_with(".md"))
                .count()
        })
        .unwrap_or(0)
}

async fn api_overview(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
) -> Response {
    if !authorized(&state, &headers, &q) {
        return fail(StatusCode::UNAUTHORIZED, "unauthorized");
    }
    let (ws, root) = match active_root(&state) {
        Ok(v) => v,
        Err(r) => return r,
    };
    let st = Arc::clone(&state);
    let out = tokio::task::spawn_blocking(move || {
        let count = |p: &str| pillar_items(&root, p).map_or(0, |v| v.len());
        let memory = st
            .memory_repo_id_for(&ws)
            .ok()
            .and_then(|repo| {
                st.memory_store
                    .lock()
                    .ok()
                    .and_then(|s| s.list_active_items_for_repo(&repo, now_epoch_ms()).ok())
            })
            .map_or(0, |v| v.len());
        let tasks = tasks_json(&st, &ws);
        let task_count = tasks["threads"].as_array().map_or(0, |t| {
            t.iter()
                .map(|x| x["queue"].as_array().map_or(0, |q| q.len()))
                .sum::<usize>()
        }) + tasks["unresolved_intents"].as_u64().unwrap_or(0) as usize;
        let rules = rules_status(&st, &ws);
        json!({
            "ok": true,
            "workspace_id": ws,
            "counts": {
                "rules": count("rules"),
                "tasks": task_count,
                "plans": count("plans"),
                "design": count("design"),
                "docs": count("docs"),
                "skills": skills_count(&root),
                "memory": memory
            },
            "rules": rules.as_ref().map(rules_json)
        })
    })
    .await;
    match out {
        Ok(v) => Json(v).into_response(),
        Err(_) => fail(StatusCode::INTERNAL_SERVER_ERROR, "project_center_failed"),
    }
}

async fn api_pillar(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    AxumPath(pillar): AxumPath<String>,
) -> Response {
    if !authorized(&state, &headers, &q) {
        return fail(StatusCode::UNAUTHORIZED, "unauthorized");
    }
    let (ws, root) = match active_root(&state) {
        Ok(v) => v,
        Err(r) => return r,
    };
    if pillar == "tasks" {
        let mut v = tasks_json(&state, &ws);
        v["ok"] = json!(true);
        return Json(v).into_response();
    }
    match pillar_items(&root, &pillar) {
        Some(items) => {
            let mut v = json!({"ok": true, "pillar": pillar, "items": items});
            if pillar == "rules" {
                v["rules"] = rules_status(&state, &ws)
                    .as_ref()
                    .map(rules_json)
                    .unwrap_or(Value::Null);
            }
            Json(v).into_response()
        }
        None => fail(StatusCode::NOT_FOUND, "unknown_pillar"),
    }
}

#[derive(Debug, Deserialize)]
pub struct FileQuery {
    token: Option<String>,
    path: String,
}

fn read_text(target: &Path) -> Result<Option<String>, &'static str> {
    match fs::symlink_metadata(target) {
        Err(_) => Ok(None),
        Ok(m) if !m.is_file() => Err("not_a_file"),
        Ok(m) if m.len() as usize > MAX_TEXT_BYTES => Err("file_too_large"),
        Ok(_) => fs::read(target)
            .map_err(|_| "read_failed")
            .and_then(|b| String::from_utf8(b).map_err(|_| "not_utf8_text"))
            .map(Some),
    }
}

async fn api_file_read(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<FileQuery>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return fail(StatusCode::UNAUTHORIZED, "unauthorized");
    }
    let (_, root) = match active_root(&state) {
        Ok(v) => v,
        Err(r) => return r,
    };
    let (target, access) = match resolve(&root, &q.path) {
        Ok(v) => v,
        Err(e) => return fail(StatusCode::FORBIDDEN, e),
    };
    if access == Access::Image {
        return fail(StatusCode::BAD_REQUEST, "use_raw_for_images");
    }
    match read_text(&target) {
        Ok(Some(text)) => Json(json!({"ok": true, "path": q.path, "content": text, "sha256": sha256_hex(text.as_bytes()), "editable": access == Access::Editable})).into_response(),
        Ok(None) => fail(StatusCode::NOT_FOUND, "file_not_found"),
        Err(e) => fail(StatusCode::UNPROCESSABLE_ENTITY, e),
    }
}

async fn api_raw(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<FileQuery>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return fail(StatusCode::UNAUTHORIZED, "unauthorized");
    }
    let (_, root) = match active_root(&state) {
        Ok(v) => v,
        Err(r) => return r,
    };
    let target = match resolve(&root, &q.path) {
        Ok((t, Access::Image)) => t,
        Ok(_) => return fail(StatusCode::BAD_REQUEST, "not_an_image"),
        Err(e) => return fail(StatusCode::FORBIDDEN, e),
    };
    match fs::symlink_metadata(&target) {
        Ok(m) if m.is_file() && m.len() <= MAX_IMAGE_BYTES => {}
        Ok(m) if m.is_file() => return fail(StatusCode::UNPROCESSABLE_ENTITY, "file_too_large"),
        _ => return fail(StatusCode::NOT_FOUND, "file_not_found"),
    }
    let Ok(bytes) = fs::read(&target) else {
        return fail(StatusCode::NOT_FOUND, "file_not_found");
    };
    let mime = match ext_of(&q.path).as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        _ => "image/svg+xml",
    };
    let mut resp = bytes.into_response();
    let h = resp.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static(mime));
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    // Security invariant: an svg from the repo can never run script, even if opened directly.
    h.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("default-src 'none'; sandbox"),
    );
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp
}

#[derive(Debug, Deserialize)]
pub struct SaveBody {
    path: String,
    content: String,
    #[serde(default)]
    base_sha256: String,
    #[serde(default)]
    overwrite_sha256: Option<String>,
}

fn save_lock() -> &'static Mutex<()> {
    static L: OnceLock<Mutex<()>> = OnceLock::new();
    L.get_or_init(|| Mutex::new(()))
}

fn atomic_write(target: &Path, content: &str) -> std::io::Result<()> {
    let dir = target.parent().ok_or(std::io::ErrorKind::InvalidInput)?;
    fs::create_dir_all(dir)?;
    let tmp = dir.join(format!(
        ".pc-{}-{}.tmp",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    let res = (|| {
        let mut f = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)?;
        f.write_all(content.as_bytes())?;
        f.sync_all()?;
        fs::rename(&tmp, target)
    })();
    if res.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    res
}

enum SaveOutcome {
    Saved {
        sha: String,
        recovery: Option<String>,
    },
    Conflict {
        current_sha: String,
        current: Option<String>,
    },
}

// CONCURRENCY: one process-wide save lock spans compare-then-rename, so two tabs cannot both pass the sha check; an outside editor is caught by the same compare.
fn save_blocking(
    state: &Arc<StudioAppState>,
    ws: &str,
    root: &Path,
    body: &SaveBody,
    target: &Path,
) -> Result<SaveOutcome, (StatusCode, &'static str)> {
    let _guard = save_lock()
        .lock()
        .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "project_center_failed"))?;
    if state.estop.is_engaged() {
        return Err((StatusCode::CONFLICT, "estop_engaged"));
    }
    let current = read_text(target).map_err(|e| (StatusCode::UNPROCESSABLE_ENTITY, e))?;
    let current_sha = current
        .as_deref()
        .map(|c| sha256_hex(c.as_bytes()))
        .unwrap_or_default();
    let base = body.base_sha256.trim();
    let overwrite = body.overwrite_sha256.as_deref().map(str::trim);
    let mut recovery = None;
    if current_sha != base {
        if overwrite != Some(current_sha.as_str()) {
            return Ok(SaveOutcome::Conflict {
                current_sha,
                current,
            });
        }
        if current.is_some() {
            recovery = backup_to_recovery(root, body.path.trim())
                .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "backup_failed"))?;
        }
    }
    let rel = body.path.trim().to_string();
    let rules_before = under(&rel, RULES_DIR)
        .then(|| rules_status(state, ws))
        .flatten();
    let payload = json!({"path": body.path, "base": base, "len": body.content.len()}).to_string();
    let params = SideEffectIntentParams {
        action_id: format!(
            "project-center-save-{}-{}",
            now_epoch_ms(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ),
        task_id: "task-project-center".to_string(),
        root_task_id: "root-project-center".to_string(),
        lease_epoch: None,
        expires_at_ms: None,
        estimated_cost_units: 0,
        permission: CapabilityGrant::WorkspaceWrite,
        payload_digest_input: format!("project_center_save|{payload}"),
    };
    let action_id = begin_wal_side_effect(state, &params)
        .map_err(|_| (StatusCode::CONFLICT, "wal_rejected"))?;
    if let Err(e) = atomic_write(target, &body.content) {
        finish_wal_side_effect_err(state, &action_id, &e.to_string());
        return Err((StatusCode::INTERNAL_SERVER_ERROR, "write_failed"));
    }
    finish_wal_side_effect_ok(state, &action_id, &params.root_task_id, &params.task_id, 0);
    // RATIONALE: the user's own edit keeps a rule set they already trusted trusted; a set changed outside the center still needs reconfirmation.
    // Security invariant: trust carries over only if disk now equals exactly "trusted set before + this save"; anything else written meanwhile stays untrusted.
    if let Some(before) = rules_before.filter(|b| b.rules_trusted) {
        let expected_sha = rules_sha_after_save(&before.files, &rel, &body.content);
        let on_disk = rules_status(state, ws).map(|a| a.files).unwrap_or_default();
        if carries_trust(&expected_sha, &on_disk) {
            if let Ok(repo) = state.memory_repo_id_for(ws) {
                if let Ok(mut s) = state.memory_store.lock() {
                    if s.get_meta(&trust_key(&repo)).ok().flatten().is_some() {
                        let _ = s.set_meta(&trust_key(&repo), Some(&expected_sha));
                    }
                }
            }
        }
    }
    Ok(SaveOutcome::Saved {
        sha: sha256_hex(body.content.as_bytes()),
        recovery,
    })
}

async fn api_file_save(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    Json(body): Json<SaveBody>,
) -> Response {
    if !authorized(&state, &headers, &q) {
        return fail(StatusCode::UNAUTHORIZED, "unauthorized");
    }
    if state.estop.is_engaged() {
        return fail(StatusCode::CONFLICT, "estop_engaged");
    }
    let (ws, root) = match active_root(&state) {
        Ok(v) => v,
        Err(r) => return r,
    };
    let target = match resolve(&root, &body.path) {
        Ok((t, Access::Editable)) => t,
        Ok(_) => return fail(StatusCode::FORBIDDEN, "path_read_only"),
        Err(e) => return fail(StatusCode::FORBIDDEN, e),
    };
    if body.content.len() > MAX_TEXT_BYTES {
        return fail(StatusCode::PAYLOAD_TOO_LARGE, "file_too_large");
    }
    // Security invariant: the target and every directory it may create must sit inside the project and the active freeze boundary.
    let mut probe = target.clone();
    while !probe.exists() {
        match probe.parent() {
            Some(p) if p.starts_with(&root) => probe = p.to_path_buf(),
            _ => break,
        }
    }
    for t in [&target, &probe] {
        if let Err(e) = state.verify_workspace_target(&root, t, false) {
            return reply(
                StatusCode::FORBIDDEN,
                json!({"ok": false, "error": "freeze_boundary_violation", "detail": format!("{e:?}")}),
            );
        }
    }
    let st = Arc::clone(&state);
    let ws2 = ws.clone();
    let path = body.path.trim().to_string();
    let out =
        tokio::task::spawn_blocking(move || save_blocking(&st, &ws2, &root, &body, &target)).await;
    match out {
        Ok(Ok(SaveOutcome::Saved { sha, recovery })) => {
            let pillar = path.split('/').nth(1).unwrap_or_default().to_string();
            state.emit_push(
                "project_center_changed",
                json!({"workspace_id": ws, "pillar": pillar, "path": path, "sha256": sha}),
            );
            Json(json!({"ok": true, "path": path, "sha256": sha, "recovery_path": recovery}))
                .into_response()
        }
        Ok(Ok(SaveOutcome::Conflict {
            current_sha,
            current,
        })) => reply(
            StatusCode::CONFLICT,
            json!({"ok": false, "error": "concurrent_edit_detected", "current_sha256": current_sha, "current": current, "path": path}),
        ),
        Ok(Err((status, code))) => fail(status, code),
        Err(_) => fail(StatusCode::INTERNAL_SERVER_ERROR, "project_center_failed"),
    }
}

#[derive(Debug, Deserialize)]
pub struct RulesTrustBody {
    trusted: bool,
    #[serde(default)]
    sha256: String,
}

async fn api_rules_trust(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    Json(body): Json<RulesTrustBody>,
) -> Response {
    if !authorized(&state, &headers, &q) {
        return fail(StatusCode::UNAUTHORIZED, "unauthorized");
    }
    if body.trusted && state.estop.is_engaged() {
        return fail(StatusCode::CONFLICT, "estop_engaged");
    }
    let (ws, _) = state.active_scope();
    let Ok(repo) = state.memory_repo_id_for(&ws) else {
        return fail(StatusCode::CONFLICT, "active_workspace_unavailable");
    };
    let Some(status) = rules_status(&state, &ws) else {
        return fail(StatusCode::CONFLICT, "active_workspace_unavailable");
    };
    if body.trusted && body.sha256.trim() != status.sha256 {
        return fail(StatusCode::CONFLICT, "rules_changed_reload");
    }
    let value = if body.trusted {
        Some(status.sha256.as_str())
    } else {
        Some(RULES_TRUST_DISABLED)
    };
    let saved = state
        .memory_store
        .lock()
        .map(|mut s| s.set_meta(&trust_key(&repo), value).is_ok())
        .unwrap_or(false);
    if !saved {
        return fail(StatusCode::INTERNAL_SERVER_ERROR, "project_center_failed");
    }
    let after = rules_status(&state, &ws);
    state.emit_push(
        "project_center_changed",
        json!({"workspace_id": ws, "pillar": "rules", "trust": body.trusted}),
    );
    let mut v = json!({"ok": true});
    v["rules"] = after.as_ref().map(rules_json).unwrap_or(Value::Null);
    Json(v).into_response()
}
