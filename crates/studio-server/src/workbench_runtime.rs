use crate::studio_runtime::{
    active_workspace_root_or_response, begin_wal_side_effect, checkpoint_scope_key,
    enforce_thread_permission_gate, finish_wal_side_effect_err, finish_wal_side_effect_ok,
    now_epoch_ms, AuthQuery, SideEffectIntentParams, StudioAppState,
};
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use studio_glacier::kernel_store::{OutboxLane, StoredDiffAnnotation};
use studio_seams::CapabilityGrant;
use studio_workbench::cow_worktree::{covers, create_lane, list_lanes, remove_lane, LaneError};
use studio_workbench::diff_annotations::{anchor_at, resolve_anchor, AnchorState, LineAnchor};
use studio_workbench::file_ops::{
    describe_file, describe_files, revert_file, stage_file, unstage_file, FileOpError, FileVersion,
};
use studio_workbench::git_undo::GitUndoError;
use studio_workbench::merge_preflight::preflight_merge;
use studio_workbench::pty_host::PtyHostError;
use studio_workbench::repo_identity::Doubt;
use studio_workbench::safe_git;

const MAX_ANNOTATED_FILE_BYTES: u64 = 4 * 1024 * 1024;
const MAX_NOTE_CHARS: usize = 2_000;

static OP_SEQ: AtomicU64 = AtomicU64::new(0);

pub fn routes() -> Router<Arc<StudioAppState>> {
    Router::new()
        .route("/api/git/diff", get(api_git_diff))
        .route("/api/git/file/{op}", post(api_git_file_op))
        .route(
            "/api/git/worktrees",
            get(api_worktrees_list).post(api_worktree_create),
        )
        .route("/api/git/worktrees/remove", post(api_worktree_remove))
        .route("/api/git/preflight-merge", post(api_preflight_merge))
        .route("/api/git/undo/restore-file", post(api_undo_restore_file))
        .route("/api/pty/sessions", get(api_pty_sessions))
        .route("/api/pty/resize", post(api_pty_resize))
        .route("/api/pty/interrupt", post(api_pty_interrupt))
        .route(
            "/api/git/annotations",
            get(api_annotations_list).post(api_annotation_create),
        )
        .route(
            "/api/git/annotations/status",
            post(api_annotations_set_status),
        )
        .route(
            "/api/git/annotations/{annotation_id}",
            delete(api_annotation_delete),
        )
}

#[derive(Debug, Deserialize)]
struct RestoreKeptBody {
    checkpoint_id: String,
    path: String,
    expected_current_oid: String,
    #[serde(default)]
    approval_id: Option<String>,
    // RATIONALE: "pre_undo" puts a file listed by an interrupted undo back to its pre-undo content; empty means a file the guarded undo kept.
    #[serde(default)]
    source: String,
}

// Security invariant: restoring a file the guarded undo kept passes the same gates as every other write (estop, project boundary, freeze, Plan mode and approvals, .git) and only succeeds while the file still matches what the user was shown.
async fn api_undo_restore_file(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    Json(body): Json<RestoreKeptBody>,
) -> Response {
    if let Err(resp) = authorize(&state, &headers, &q) {
        return *resp;
    }
    if state.estop.is_engaged() {
        return reply(
            StatusCode::CONFLICT,
            json!({"ok": false, "error": "estop_engaged"}),
        );
    }
    let rel = body.path.trim().to_string();
    let bad = rel.is_empty()
        || Path::new(&rel)
            .components()
            .any(|c| !matches!(c, std::path::Component::Normal(part) if part != ".git"));
    if bad {
        return reply(
            StatusCode::BAD_REQUEST,
            json!({"ok": false, "error": "unsafe_restore_target", "path": rel}),
        );
    }
    let ws_root = match active_workspace_root_or_response(&state) {
        Ok(root) => root,
        Err(resp) => return resp,
    };
    let (ws_id, thr_id) = state.active_scope();
    let scope_ok = state.checkpoint_ledger.lock().ok().is_some_and(|l| {
        l.list_checkpoints().iter().any(|c| {
            c.checkpoint_id == body.checkpoint_id
                && c.dialogue_scope == checkpoint_scope_key(&ws_id, &thr_id)
        })
    });
    if !scope_ok {
        return reply(
            StatusCode::CONFLICT,
            json!({"ok": false, "error": "checkpoint_scope_mismatch"}),
        );
    }
    // OS-INVARIANT: the file is replaced without following it, so the parent directory is the write target.
    let dir = Path::new(&rel).parent().unwrap_or_else(|| Path::new(""));
    if let Err(err) = state.verify_workspace_target(&ws_root, &ws_root.join(dir), false) {
        return reply(
            StatusCode::FORBIDDEN,
            json!({"ok": false, "error": "freeze_boundary_violation", "path": rel, "detail": format!("{err:?}")}),
        );
    }
    let payload = json!({"checkpoint_id": body.checkpoint_id, "path": rel, "expected": body.expected_current_oid, "source": body.source}).to_string();
    if let Err(resp) = enforce_thread_permission_gate(
        &state,
        "git_undo",
        &format!("回滚单个文件：{rel}"),
        &payload,
        body.approval_id.as_deref(),
    ) {
        return resp;
    }
    let params = SideEffectIntentParams {
        action_id: format!(
            "git-undo-file-{}-{}",
            now_epoch_ms(),
            OP_SEQ.fetch_add(1, Ordering::Relaxed)
        ),
        task_id: "task-git-undo-file".to_string(),
        root_task_id: "root-git-undo".to_string(),
        lease_epoch: None,
        expires_at_ms: None,
        estimated_cost_units: 0,
        permission: CapabilityGrant::WorkspaceWrite,
        payload_digest_input: format!("git_undo_file|{payload}"),
    };
    let action_id = match begin_wal_side_effect(&state, &params) {
        Ok(id) => id,
        Err(resp) => return resp,
    };
    let outcome = match state.checkpoint_ledger.lock() {
        Ok(mut ledger) if body.source == "pre_undo" => ledger.restore_pre_undo_path(
            &ws_root,
            &body.checkpoint_id,
            &rel,
            body.expected_current_oid.trim(),
        ),
        Ok(ledger) => ledger.restore_kept_path(
            &ws_root,
            &body.checkpoint_id,
            &rel,
            body.expected_current_oid.trim(),
        ),
        Err(_) => Err(GitUndoError::GitCommandFailed(
            "checkpoint_lock_poisoned".to_string(),
        )),
    };
    match outcome {
        Ok(()) => {
            finish_wal_side_effect_ok(&state, &action_id, &params.root_task_id, &params.task_id, 0);
            state.emit_push(
                "git_file_changed",
                json!({"op": "git_undo_file", "path": rel}),
            );
            reply(
                StatusCode::OK,
                json!({"ok": true, "action_id": action_id.as_str(), "path": rel}),
            )
        }
        Err(err) => {
            let code = undo_error_code(&err);
            finish_wal_side_effect_err(&state, &action_id, code);
            reply(
                StatusCode::CONFLICT,
                json!({"ok": false, "error": code, "path": rel, "detail": format!("{err:?}")}),
            )
        }
    }
}

pub(crate) fn reply(status: StatusCode, body: Value) -> Response {
    (status, Json(body)).into_response()
}

pub(crate) fn authorize(
    state: &StudioAppState,
    headers: &HeaderMap,
    q: &AuthQuery,
) -> Result<(), Box<Response>> {
    if state.verify_token(headers, q.token.as_deref()) {
        Ok(())
    } else {
        Err(Box::new(reply(
            StatusCode::UNAUTHORIZED,
            json!({"error": "unauthorized"}),
        )))
    }
}

fn git_text(ws_root: &Path, args: &[&str]) -> Option<String> {
    safe_git::git(ws_root, args)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
}

// RATIONALE: a Git that was stopped or that must not be used here must not be shown as "nothing changed". Every other failure, such as a project without commits, keeps giving an empty answer.
pub(crate) fn git_or_reason(ws_root: &Path, args: &[&str]) -> Result<String, Response> {
    let done = safe_git::git(ws_root, args).output();
    let err = match done {
        Ok(out) if out.status.success() => {
            return Ok(String::from_utf8_lossy(&out.stdout).into_owned());
        }
        Ok(out) => {
            GitUndoError::GitCommandFailed(String::from_utf8_lossy(&out.stderr).trim().to_string())
        }
        Err(err) => safe_git::failure(&err),
    };
    git_trouble(&err).map_or(Ok(String::new()), |(status, code)| {
        Err(reply(
            status,
            json!({"ok": false, "error": code, "detail": format!("{err:?}")}),
        ))
    })
}

fn nul_separated(raw: &str) -> Vec<String> {
    raw.split('\0')
        .filter(|p| !p.is_empty())
        .map(str::to_string)
        .collect()
}

#[derive(Debug, Clone, Serialize)]
struct GitDiffFileEntry {
    path: String,
    added: usize,
    removed: usize,
    diff_text: String,
    version: Option<FileVersion>,
    unsupported: Option<String>,
}

fn split_diff_by_file(raw: &str, names: &[String]) -> Vec<GitDiffFileEntry> {
    let mut entries: Vec<GitDiffFileEntry> = Vec::new();
    let mut last_header = "";
    for line in raw.split('\n') {
        if line.starts_with("diff --git ") {
            // RATIONALE: a file whose type changed is emitted as two sections with the same header.
            if line != last_header || entries.is_empty() {
                let Some(path) = names.get(entries.len()) else {
                    break;
                };
                entries.push(GitDiffFileEntry {
                    path: path.clone(),
                    added: 0,
                    removed: 0,
                    diff_text: String::new(),
                    version: None,
                    unsupported: None,
                });
            }
            last_header = line;
        }
        let Some(entry) = entries.last_mut() else {
            continue;
        };
        if line.starts_with('+') && !line.starts_with("+++ ") {
            entry.added += 1;
        } else if line.starts_with('-') && !line.starts_with("--- ") {
            entry.removed += 1;
        }
        entry.diff_text.push_str(line);
        entry.diff_text.push('\n');
    }
    for entry in &mut entries {
        entry.diff_text.truncate(entry.diff_text.trim_end().len());
    }
    entries
}

async fn api_git_diff(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
) -> Response {
    if let Err(resp) = authorize(&state, &headers, &q) {
        return *resp;
    }
    let ws_root = match active_workspace_root_or_response(&state) {
        Ok(root) => root,
        Err(resp) => return resp,
    };
    // OS-INVARIANT: in a folder Git refuses, `git diff` only prints its usage; `rev-parse` names the reason.
    let branch = match git_or_reason(&ws_root, &["rev-parse", "--abbrev-ref", "HEAD"]) {
        Ok(raw) if raw.trim().is_empty() => "detached".to_string(),
        Ok(raw) => raw.trim().to_string(),
        Err(resp) => return resp,
    };
    let head = git_text(&ws_root, &["rev-parse", "--short=12", "HEAD"])
        .map_or_else(|| "unknown".to_string(), |s| s.trim().to_string());
    let base = [
        "diff",
        "HEAD",
        "--no-renames",
        "--relative",
        "--no-color",
        "--src-prefix=a/",
        "--dst-prefix=b/",
    ];
    let names_args = [&base[..], &["--name-only", "-z"]].concat();
    let raw = git_or_reason(&ws_root, &names_args)
        .and_then(|names| Ok((names, git_or_reason(&ws_root, &base)?)));
    let (names, raw) = match raw {
        Ok((names, raw)) => (nul_separated(&names), raw),
        Err(resp) => return resp,
    };
    let mut files = split_diff_by_file(&raw, &names);
    if let Ok(versions) = describe_files(&ws_root, &names) {
        for (entry, version) in files.iter_mut().zip(versions) {
            match version {
                Ok(v) => entry.version = Some(v),
                Err(FileOpError::Unsupported(reason)) => entry.unsupported = Some(reason),
                Err(_) => entry.unsupported = Some("unreadable".to_string()),
            }
        }
    }
    let untracked_files = git_text(
        &ws_root,
        &["ls-files", "-z", "--others", "--exclude-standard"],
    )
    .map(|s| nul_separated(&s))
    .unwrap_or_default();
    let (scope_ws, scope_thr) = state.active_scope();
    let scope_key = checkpoint_scope_key(&scope_ws, &scope_thr);
    let (checkpoints, owner) = state
        .checkpoint_ledger
        .lock()
        .map(|l| {
            let list = l
                .list_checkpoints()
                .into_iter()
                .filter(|c| c.dialogue_scope == scope_key)
                .collect::<Vec<_>>();
            (list, l.owner().to_string())
        })
        .unwrap_or_default();
    let checkpoints: Vec<Value> = checkpoints
        .iter()
        .map(|c| {
            let mut v = json!(c);
            v["ignored"] = json!(state.ignored_backups.view(&c.checkpoint_id));
            if c.undo_state == "interrupted" {
                v["interrupted"] = interrupted_view(c, &owner, &ws_root);
            }
            v
        })
        .collect();
    reply(
        StatusCode::OK,
        json!({
            "ok": true,
            "branch": branch,
            "head": head,
            "files": files,
            "untracked_files": untracked_files,
            "checkpoints": checkpoints,
            "submodules": safe_git::submodule_paths(&ws_root)
        }),
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FileOp {
    Stage,
    Unstage,
    Revert,
}

impl FileOp {
    fn parse(raw: &str) -> Option<Self> {
        match raw {
            "stage" => Some(Self::Stage),
            "unstage" => Some(Self::Unstage),
            "revert" => Some(Self::Revert),
            _ => None,
        }
    }

    fn tool(self) -> &'static str {
        match self {
            Self::Stage => "git_file_stage",
            Self::Unstage => "git_file_unstage",
            Self::Revert => "git_file_revert",
        }
    }

    fn summary(self, path: &str) -> String {
        match self {
            Self::Stage => format!("暂存文件：{path}"),
            Self::Unstage => format!("取消暂存：{path}"),
            Self::Revert => format!("撤回未暂存的改动：{path}"),
        }
    }
}

#[derive(Debug, Deserialize)]
struct FileOpBody {
    path: String,
    version: Option<FileVersion>,
    #[serde(default)]
    approval_id: Option<String>,
}

async fn api_git_file_op(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    AxumPath(op): AxumPath<String>,
    Json(body): Json<FileOpBody>,
) -> Response {
    if let Err(resp) = authorize(&state, &headers, &q) {
        return *resp;
    }
    let Some(op) = FileOp::parse(&op) else {
        return reply(
            StatusCode::NOT_FOUND,
            json!({"ok": false, "error": "unknown_file_operation"}),
        );
    };
    if state.estop.is_engaged() {
        return reply(
            StatusCode::CONFLICT,
            json!({"ok": false, "error": "estop_engaged"}),
        );
    }
    let ws_root = match active_workspace_root_or_response(&state) {
        Ok(root) => root,
        Err(resp) => return resp,
    };
    let version = match body.version {
        Some(v) if v.path == body.path => v,
        Some(_) => {
            return reply(
                StatusCode::BAD_REQUEST,
                json!({"ok": false, "error": "version_path_mismatch"}),
            )
        }
        // RATIONALE: only staging may omit the version, because untracked files have no diff entry to carry one.
        None if op == FileOp::Stage => match describe_file(&ws_root, &body.path) {
            Ok(v) => v,
            Err(err) => return file_op_error(err),
        },
        None => {
            return reply(
                StatusCode::BAD_REQUEST,
                json!({"ok": false, "error": "version_required"}),
            )
        }
    };
    if op == FileOp::Revert {
        // OS-INVARIANT: revert replaces the leaf without following it, so the parent directory is the write target.
        let dir = Path::new(&body.path)
            .parent()
            .unwrap_or_else(|| Path::new(""));
        if let Err(err) = state.verify_workspace_target(&ws_root, &ws_root.join(dir), false) {
            return reply(
                StatusCode::FORBIDDEN,
                json!({
                    "ok": false,
                    "error": "freeze_boundary_violation",
                    "path": body.path,
                    "detail": format!("{err:?}")
                }),
            );
        }
    }
    let payload = json!({"path": body.path, "version": version}).to_string();
    if let Err(resp) = enforce_thread_permission_gate(
        &state,
        op.tool(),
        &op.summary(&body.path),
        &payload,
        body.approval_id.as_deref(),
    ) {
        return resp;
    }

    let params = SideEffectIntentParams {
        action_id: format!(
            "{}-{}-{}",
            op.tool(),
            now_epoch_ms(),
            OP_SEQ.fetch_add(1, Ordering::Relaxed)
        ),
        task_id: "task-git-file".to_string(),
        root_task_id: "root-git-file".to_string(),
        lease_epoch: None,
        expires_at_ms: None,
        estimated_cost_units: 0,
        permission: CapabilityGrant::WorkspaceWrite,
        payload_digest_input: format!("{}|{payload}", op.tool()),
    };
    let action_id = match begin_wal_side_effect(&state, &params) {
        Ok(id) => id,
        Err(resp) => return resp,
    };
    let outcome = match op {
        FileOp::Stage => stage_file(&ws_root, &version),
        FileOp::Unstage => unstage_file(&ws_root, &version),
        FileOp::Revert => revert_file(&ws_root, &version),
    };
    state.emit_push_in_lane(
        OutboxLane::Audit,
        "tool_completed",
        json!({
            "tool": op.tool(),
            "action_id": action_id.as_str(),
            "path": body.path,
            "ok": outcome.is_ok()
        }),
    );
    match outcome {
        Ok(receipt) => {
            finish_wal_side_effect_ok(&state, &action_id, &params.root_task_id, &params.task_id, 0);
            state.emit_push(
                "git_file_changed",
                json!({"op": op.tool(), "path": body.path}),
            );
            reply(
                StatusCode::OK,
                json!({"ok": true, "action_id": action_id.as_str(), "receipt": receipt}),
            )
        }
        Err(err) => {
            finish_wal_side_effect_err(&state, &action_id, &format!("{err:?}"));
            file_op_error(err)
        }
    }
}

fn file_op_error(err: FileOpError) -> Response {
    match err {
        FileOpError::ConcurrentEdit {
            current,
            recovery_path,
        } => reply(
            StatusCode::CONFLICT,
            json!({
                "ok": false,
                "error": "concurrent_edit_detected",
                "current": current,
                "recovery_path": recovery_path
            }),
        ),
        FileOpError::NothingToDo(path) => reply(
            StatusCode::CONFLICT,
            json!({"ok": false, "error": "nothing_to_change", "path": path}),
        ),
        FileOpError::Unsupported(reason) => reply(
            StatusCode::UNPROCESSABLE_ENTITY,
            json!({"ok": false, "error": reason}),
        ),
        FileOpError::Git(GitUndoError::ForeignGitLockPresent(lock)) => reply(
            StatusCode::CONFLICT,
            json!({
                "ok": false,
                "error": "foreign_git_lock_present",
                "lock_path": lock.display().to_string()
            }),
        ),
        FileOpError::Git(GitUndoError::UnsafeRestoreTarget(path)) => reply(
            StatusCode::BAD_REQUEST,
            json!({"ok": false, "error": "unsafe_path", "path": path}),
        ),
        FileOpError::Git(other) => {
            let (status, code) =
                git_trouble(&other).unwrap_or((StatusCode::BAD_REQUEST, "git_failed"));
            reply(
                status,
                json!({"ok": false, "error": code, "detail": format!("{other:?}")}),
            )
        }
    }
}

fn read_annotated_file(ws_root: &Path, rel: &str) -> Option<(String, String)> {
    let oid = describe_file(ws_root, rel).ok()?.worktree?;
    if oid.mode == "120000" {
        return None;
    }
    let path = ws_root.join(rel);
    if fs::metadata(&path).ok()?.len() > MAX_ANNOTATED_FILE_BYTES {
        return None;
    }
    Some((fs::read_to_string(path).ok()?, oid.oid))
}

fn store_error(detail: &str) -> Response {
    reply(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"ok": false, "error": "annotation_store_unavailable", "detail": detail}),
    )
}

fn annotation_scope(state: &Arc<StudioAppState>) -> Result<(String, PathBuf), Box<Response>> {
    let root = active_workspace_root_or_response(state).map_err(Box::new)?;
    Ok((state.active_scope().0, root))
}

async fn api_annotations_list(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
) -> Response {
    if let Err(resp) = authorize(&state, &headers, &q) {
        return *resp;
    }
    let (ws, root) = match annotation_scope(&state) {
        Ok(scope) => scope,
        Err(resp) => return *resp,
    };
    let stored = match state.kernel_store.lock() {
        Ok(store) => store.list_diff_annotations(&ws),
        Err(_) => return store_error("lock_poisoned"),
    };
    let stored = match stored {
        Ok(rows) => rows,
        Err(e) => return store_error(&e.to_string()),
    };
    let mut cached: Option<(String, Option<(String, String)>)> = None;
    let mut prompt = String::new();
    let mut items = Vec::new();
    for row in stored {
        if cached.as_ref().is_none_or(|(path, _)| *path != row.path) {
            cached = Some((row.path.clone(), read_annotated_file(&root, &row.path)));
        }
        let file = cached.as_ref().and_then(|(_, f)| f.as_ref());
        let anchor = serde_json::from_str::<LineAnchor>(&row.anchor_json).ok();
        let resolved = match (file, &anchor) {
            (Some((content, oid)), Some(anchor)) => resolve_anchor(content, oid, anchor),
            _ => AnchorState::AnchorMissing,
        };
        if let (Some(line), "open") = (resolved.line(), row.status.as_str()) {
            prompt.push_str(&format!("[file:{}#L{line}] {}\n", row.path, row.note));
            if let Some(ref anchor) = anchor {
                let text: String = anchor.text.trim_end().chars().take(400).collect();
                prompt.push_str(&format!("  该行原文：{text}\n"));
            }
        }
        items.push(json!({
            "annotation_id": row.annotation_id,
            "path": row.path,
            "note": row.note,
            "status": row.status,
            "created_at_ms": row.created_at_ms,
            "line_text": anchor.as_ref().map(|a| a.text.clone()),
            "original_line": anchor.as_ref().map(|a| a.line),
            "anchor": resolved
        }));
    }
    reply(
        StatusCode::OK,
        json!({"ok": true, "annotations": items, "prompt": prompt}),
    )
}

#[derive(Debug, Deserialize)]
struct AnnotationBody {
    path: String,
    line: usize,
    note: String,
    worktree_oid: String,
}

async fn api_annotation_create(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    Json(body): Json<AnnotationBody>,
) -> Response {
    if let Err(resp) = authorize(&state, &headers, &q) {
        return *resp;
    }
    let (ws, root) = match annotation_scope(&state) {
        Ok(scope) => scope,
        Err(resp) => return *resp,
    };
    let note = body.note.split_whitespace().collect::<Vec<_>>().join(" ");
    if note.is_empty() || note.chars().count() > MAX_NOTE_CHARS {
        return reply(
            StatusCode::BAD_REQUEST,
            json!({"ok": false, "error": "invalid_note", "max_chars": MAX_NOTE_CHARS}),
        );
    }
    let Some((content, oid)) = read_annotated_file(&root, &body.path) else {
        return reply(
            StatusCode::UNPROCESSABLE_ENTITY,
            json!({"ok": false, "error": "file_not_annotatable"}),
        );
    };
    if oid != body.worktree_oid {
        return reply(
            StatusCode::CONFLICT,
            json!({"ok": false, "error": "concurrent_edit_detected"}),
        );
    }
    let Some(anchor) = anchor_at(&content, body.line, &oid) else {
        return reply(
            StatusCode::BAD_REQUEST,
            json!({"ok": false, "error": "line_out_of_range"}),
        );
    };
    let now = now_epoch_ms();
    let row = StoredDiffAnnotation {
        annotation_id: format!("ann-{now}-{}", OP_SEQ.fetch_add(1, Ordering::Relaxed)),
        workspace_id: ws,
        path: body.path,
        anchor_json: serde_json::to_string(&anchor).unwrap_or_default(),
        note,
        status: "open".to_string(),
        created_at_ms: now,
    };
    let saved = match state.kernel_store.lock() {
        Ok(mut store) => store
            .insert_diff_annotation(&row)
            .map_err(|e| e.to_string()),
        Err(_) => Err("lock_poisoned".to_string()),
    };
    if let Err(detail) = saved {
        return store_error(&detail);
    }
    state.emit_push("git_annotations_changed", json!({"path": row.path}));
    reply(
        StatusCode::OK,
        json!({"ok": true, "annotation_id": row.annotation_id}),
    )
}

#[derive(Debug, Deserialize)]
struct AnnotationStatusBody {
    annotation_ids: Vec<String>,
    status: String,
}

async fn api_annotations_set_status(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    Json(body): Json<AnnotationStatusBody>,
) -> Response {
    if let Err(resp) = authorize(&state, &headers, &q) {
        return *resp;
    }
    if !matches!(body.status.as_str(), "open" | "sent" | "resolved") {
        return reply(
            StatusCode::BAD_REQUEST,
            json!({"ok": false, "error": "invalid_annotation_status"}),
        );
    }
    let ws = state.active_scope().0;
    let Ok(mut store) = state.kernel_store.lock() else {
        return store_error("lock_poisoned");
    };
    let mut updated = 0;
    for id in &body.annotation_ids {
        match store.set_diff_annotation_status(&ws, id, &body.status) {
            Ok(changed) => updated += usize::from(changed),
            Err(e) => return store_error(&e.to_string()),
        }
    }
    drop(store);
    state.emit_push("git_annotations_changed", json!({"updated": updated}));
    reply(StatusCode::OK, json!({"ok": true, "updated": updated}))
}

async fn api_annotation_delete(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    AxumPath(annotation_id): AxumPath<String>,
) -> Response {
    if let Err(resp) = authorize(&state, &headers, &q) {
        return *resp;
    }
    let ws = state.active_scope().0;
    let deleted = match state.kernel_store.lock() {
        Ok(mut store) => store
            .delete_diff_annotation(&ws, &annotation_id)
            .map_err(|e| e.to_string()),
        Err(_) => Err("lock_poisoned".to_string()),
    };
    match deleted {
        Ok(true) => {
            state.emit_push("git_annotations_changed", json!({"deleted": annotation_id}));
            reply(StatusCode::OK, json!({"ok": true}))
        }
        Ok(false) => reply(
            StatusCode::NOT_FOUND,
            json!({"ok": false, "error": "annotation_not_found"}),
        ),
        Err(detail) => store_error(&detail),
    }
}

async fn api_pty_sessions(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
) -> Response {
    if let Err(resp) = authorize(&state, &headers, &q) {
        return *resp;
    }
    match active_workspace_root_or_response(&state) {
        Ok(root) => reply(
            StatusCode::OK,
            json!({"ok": true, "sessions": state.pty_host.list_sessions(&root)}),
        ),
        Err(resp) => resp,
    }
}

pub(crate) fn pty_session_guard(
    state: &Arc<StudioAppState>,
    session_id: &str,
) -> Result<(), Box<Response>> {
    let root = active_workspace_root_or_response(state).map_err(Box::new)?;
    match state.pty_host.session_cwd(session_id) {
        Some(cwd) if cwd == root => Ok(()),
        Some(_) => Err(Box::new(reply(
            StatusCode::CONFLICT,
            json!({"ok": false, "error": "pty_session_workspace_mismatch"}),
        ))),
        None => Err(Box::new(reply(
            StatusCode::NOT_FOUND,
            json!({"ok": false, "error": "pty_session_not_found"}),
        ))),
    }
}

fn pty_result(result: Result<(), PtyHostError>) -> Response {
    match result {
        Ok(()) => reply(StatusCode::OK, json!({"ok": true})),
        Err(err) => reply(
            StatusCode::CONFLICT,
            json!({"ok": false, "error": "pty_unavailable", "detail": format!("{err:?}")}),
        ),
    }
}

#[derive(Debug, Deserialize)]
struct PtyResizeBody {
    session_id: String,
    cols: u16,
    rows: u16,
}

async fn api_pty_resize(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    Json(body): Json<PtyResizeBody>,
) -> Response {
    if let Err(resp) = authorize(&state, &headers, &q) {
        return *resp;
    }
    if let Err(resp) = pty_session_guard(&state, &body.session_id) {
        return *resp;
    }
    pty_result(
        state
            .pty_host
            .resize(&body.session_id, body.cols, body.rows),
    )
}

#[derive(Debug, Deserialize)]
struct PtyInterruptBody {
    session_id: String,
}

async fn api_pty_interrupt(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    Json(body): Json<PtyInterruptBody>,
) -> Response {
    if let Err(resp) = authorize(&state, &headers, &q) {
        return *resp;
    }
    if let Err(resp) = pty_session_guard(&state, &body.session_id) {
        return *resp;
    }
    pty_result(state.pty_host.interrupt(&body.session_id))
}

fn lane_error(err: LaneError) -> Response {
    let (status, body) = match err {
        LaneError::Uncommitted(paths) => (
            StatusCode::CONFLICT,
            json!({"error": "lane_has_uncommitted_work", "paths": paths}),
        ),
        LaneError::Git(GitUndoError::ConcurrentLanePathOverlap {
            lane_a,
            overlapping_paths,
            ..
        }) => (
            StatusCode::CONFLICT,
            json!({"error": "lane_path_overlap", "other_lane": lane_a, "paths": overlapping_paths}),
        ),
        LaneError::Git(GitUndoError::ForeignGitLockPresent(_)) => (
            StatusCode::CONFLICT,
            json!({"error": "foreign_git_lock_present"}),
        ),
        LaneError::AlreadyExists(name) => (
            StatusCode::CONFLICT,
            json!({"error": "lane_already_exists", "detail": name}),
        ),
        LaneError::NotManaged(_) => (StatusCode::NOT_FOUND, json!({"error": "lane_not_found"})),
        LaneError::InvalidLane(code) => (StatusCode::BAD_REQUEST, json!({"error": code})),
        LaneError::Unsupported(code) => (StatusCode::CONFLICT, json!({"error": code})),
        LaneError::Git(err) => {
            let (status, code) =
                git_trouble(&err).unwrap_or((StatusCode::UNPROCESSABLE_ENTITY, "git_failed"));
            (status, json!({"error": code, "detail": format!("{err:?}")}))
        }
    };
    let mut body = body;
    body["ok"] = json!(false);
    reply(status, body)
}

async fn off_thread<T: Send + 'static>(
    job: impl FnOnce() -> T + Send + 'static,
) -> Result<T, Box<Response>> {
    tokio::task::spawn_blocking(job).await.map_err(|_| {
        Box::new(reply(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"ok": false, "error": "worker_failed"}),
        ))
    })
}

async fn api_worktrees_list(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
) -> Response {
    if let Err(resp) = authorize(&state, &headers, &q) {
        return *resp;
    }
    let root = match active_workspace_root_or_response(&state) {
        Ok(root) => root,
        Err(resp) => return resp,
    };
    match off_thread(move || list_lanes(&root)).await {
        Ok(Ok(lanes)) => reply(StatusCode::OK, json!({"ok": true, "lanes": lanes})),
        Ok(Err(err)) => lane_error(err),
        Err(resp) => *resp,
    }
}

#[derive(Debug, Deserialize)]
struct LaneBody {
    lane_id: String,
    #[serde(default)]
    planned_paths: Vec<String>,
    #[serde(default)]
    approval_id: Option<String>,
}

async fn api_worktree_create(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    Json(body): Json<LaneBody>,
) -> Response {
    if let Err(resp) = authorize(&state, &headers, &q) {
        return *resp;
    }
    let summary = format!("新建并行工作树：{}", body.lane_id);
    change_lane(
        state,
        body,
        "git_worktree_create",
        summary,
        |root, home, body| {
            create_lane(&root, &home, &body.lane_id, &body.planned_paths).map(|r| json!(r))
        },
    )
    .await
}

async fn api_worktree_remove(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    Json(body): Json<LaneBody>,
) -> Response {
    if let Err(resp) = authorize(&state, &headers, &q) {
        return *resp;
    }
    let summary = format!("回收并行工作树（保留分支）：{}", body.lane_id);
    change_lane(
        state,
        body,
        "git_worktree_remove",
        summary,
        |root, home, body| remove_lane(&root, &home, &body.lane_id).map(|lane| json!(lane)),
    )
    .await
}

async fn change_lane(
    state: Arc<StudioAppState>,
    body: LaneBody,
    tool: &'static str,
    summary: String,
    action: fn(PathBuf, PathBuf, &LaneBody) -> Result<Value, LaneError>,
) -> Response {
    if state.estop.is_engaged() {
        return reply(
            StatusCode::CONFLICT,
            json!({"ok": false, "error": "estop_engaged"}),
        );
    }
    let root = match active_workspace_root_or_response(&state) {
        Ok(root) => root,
        Err(resp) => return resp,
    };
    let payload = json!({
        "workspace": root,
        "lane_id": body.lane_id,
        "planned_paths": body.planned_paths
    })
    .to_string();
    if let Err(resp) = enforce_thread_permission_gate(
        &state,
        tool,
        &summary,
        &payload,
        body.approval_id.as_deref(),
    ) {
        return resp;
    }
    let params = SideEffectIntentParams {
        action_id: format!(
            "{tool}-{}-{}",
            now_epoch_ms(),
            OP_SEQ.fetch_add(1, Ordering::Relaxed)
        ),
        task_id: "task-git-worktree".to_string(),
        root_task_id: "root-git-worktree".to_string(),
        lease_epoch: None,
        expires_at_ms: None,
        estimated_cost_units: 0,
        permission: CapabilityGrant::WorkspaceWrite,
        payload_digest_input: format!("{tool}|{payload}"),
    };
    let action_id = match begin_wal_side_effect(&state, &params) {
        Ok(id) => id,
        Err(resp) => return resp,
    };
    let home = state.data_dir.join("worktrees");
    let outcome = match off_thread(move || action(root, home, &body)).await {
        Ok(outcome) => outcome,
        Err(resp) => {
            finish_wal_side_effect_err(&state, &action_id, "worker_failed");
            return *resp;
        }
    };
    state.emit_push_in_lane(
        OutboxLane::Audit,
        "tool_completed",
        json!({"tool": tool, "action_id": action_id.as_str(), "ok": outcome.is_ok()}),
    );
    match outcome {
        Ok(receipt) => {
            finish_wal_side_effect_ok(&state, &action_id, &params.root_task_id, &params.task_id, 0);
            state.emit_push("git_file_changed", json!({"op": tool}));
            reply(StatusCode::OK, json!({"ok": true, "receipt": receipt}))
        }
        Err(err) => {
            finish_wal_side_effect_err(&state, &action_id, &format!("{err:?}"));
            lane_error(err)
        }
    }
}

#[derive(Debug, Deserialize)]
struct PreflightBody {
    source: String,
    #[serde(default)]
    target: Option<String>,
}

async fn api_preflight_merge(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    Json(body): Json<PreflightBody>,
) -> Response {
    if let Err(resp) = authorize(&state, &headers, &q) {
        return *resp;
    }
    let root = match active_workspace_root_or_response(&state) {
        Ok(root) => root,
        Err(resp) => return resp,
    };
    let job = move || {
        let target = body.target.as_deref().unwrap_or("HEAD");
        let found = preflight_merge(&root, target, &body.source)?;
        let lane = list_lanes(&root)?
            .into_iter()
            .find(|l| l.lane.branch == body.source);
        let outside: Vec<String> = lane.as_ref().map_or_else(Vec::new, |l| {
            found
                .changed_files
                .iter()
                .filter(|path| !covers(&l.lane.planned_paths, path))
                .cloned()
                .collect()
        });
        Ok::<_, LaneError>(json!({
            "ok": true,
            "preflight": found,
            "outside_plan": outside,
            "source_uncommitted": lane.map(|l| l.uncommitted).unwrap_or_default()
        }))
    };
    match off_thread(job).await {
        Ok(Ok(body)) => reply(StatusCode::OK, body),
        Ok(Err(err)) => lane_error(err),
        Err(resp) => *resp,
    }
}

// RATIONALE: makes checkpoints restart-proof. Records go to kernel.sqlite through their own connection (CheckpointRecords); refs are namespaced by a tag of this data directory so another Studio data directory opening the same repository never removes them.
#[derive(Debug)]
pub struct KernelCheckpointStore {
    records: std::sync::Mutex<studio_glacier::kernel_store::CheckpointRecords>,
    owner: String,
}

impl KernelCheckpointStore {
    pub fn open(data_dir: &Path) -> Result<Self, String> {
        let records =
            studio_glacier::kernel_store::CheckpointRecords::open(&data_dir.join("kernel.sqlite"))
                .map_err(|e| format!("{e:?}"))?;
        let canon = fs::canonicalize(data_dir).unwrap_or_else(|_| data_dir.to_path_buf());
        let tag = studio_glacier::egress_client::sha256_hex(canon.display().to_string().as_bytes());
        Ok(Self {
            records: std::sync::Mutex::new(records),
            owner: format!("d{}", &tag[..16]),
        })
    }
}

impl studio_workbench::git_undo::CheckpointStore for KernelCheckpointStore {
    fn owner(&self) -> String {
        self.owner.clone()
    }

    fn save(&self, handle: &studio_workbench::git_undo::CheckpointHandle) -> Result<(), String> {
        let json = serde_json::to_string(handle).map_err(|e| e.to_string())?;
        self.records
            .lock()
            .map_err(|_| "checkpoint_records_lock_poisoned".to_string())?
            .upsert(
                &handle.checkpoint_id,
                &handle.repo_root,
                &json,
                now_epoch_ms(),
            )
            .map_err(|e| format!("{e:?}"))
    }

    fn remove(&self, checkpoint_id: &str) -> Result<(), String> {
        self.records
            .lock()
            .map_err(|_| "checkpoint_records_lock_poisoned".to_string())?
            .remove(checkpoint_id)
            .map_err(|e| format!("{e:?}"))
    }

    fn save_all(
        &self,
        handles: &[studio_workbench::git_undo::CheckpointHandle],
    ) -> Result<(), String> {
        let mut rows = Vec::with_capacity(handles.len());
        for h in handles {
            rows.push((
                h.checkpoint_id.clone(),
                h.repo_root.clone(),
                serde_json::to_string(h).map_err(|e| e.to_string())?,
            ));
        }
        self.records
            .lock()
            .map_err(|_| "checkpoint_records_lock_poisoned".to_string())?
            .upsert_many(&rows, now_epoch_ms())
            .map_err(|e| format!("{e:?}"))
    }

    fn ids(&self) -> Result<Vec<String>, String> {
        self.records
            .lock()
            .map_err(|_| "checkpoint_records_lock_poisoned".to_string())?
            .ids()
            .map_err(|e| format!("{e:?}"))
    }

    fn load(&self) -> Result<Vec<studio_workbench::git_undo::StoredCheckpoint>, String> {
        let rows = self
            .records
            .lock()
            .map_err(|_| "checkpoint_records_lock_poisoned".to_string())?
            .list()
            .map_err(|e| format!("{e:?}"))?;
        Ok(rows
            .into_iter()
            .map(|(id, raw, updated_at_ms)| {
                let record =
                    serde_json::from_str::<studio_workbench::git_undo::CheckpointHandle>(&raw)
                        .map_err(|e| e.to_string())
                        .and_then(|h| {
                            if h.checkpoint_id == id {
                                Ok(h)
                            } else {
                                Err("record_id_mismatch".to_string())
                            }
                        });
                studio_workbench::git_undo::StoredCheckpoint {
                    id,
                    updated_at_ms,
                    record,
                }
            })
            .collect())
    }
}

// RATIONALE: an undo also takes back the later turns of the same conversation.
pub(crate) fn checkpoints_from(
    ledger: &studio_workbench::git_undo::WorkspaceCheckpointLedger,
    checkpoint_id: &str,
) -> BTreeSet<String> {
    let all = ledger.list_checkpoints();
    let Some(target) = all.iter().find(|c| c.checkpoint_id == checkpoint_id) else {
        return BTreeSet::new();
    };
    all.iter()
        .filter(|c| {
            let later = c.kind == "turn"
                && !c.consumed
                && c.repo_root == target.repo_root
                && c.dialogue_scope == target.dialogue_scope
                && c.dialogue_seq_at_capture >= target.dialogue_seq_at_capture;
            later || c.checkpoint_id == checkpoint_id
        })
        .map(|c| c.checkpoint_id.clone())
        .collect()
}

// RATIONALE: if the record store cannot be opened the server still starts; checkpoints then live for this run only and each one says so (durable = false).
pub fn open_checkpoint_ledger(
    data_dir: &Path,
) -> studio_workbench::git_undo::WorkspaceCheckpointLedger {
    KernelCheckpointStore::open(data_dir)
        .and_then(|store| {
            studio_workbench::git_undo::WorkspaceCheckpointLedger::with_store(Box::new(store))
        })
        .unwrap_or_default()
}

const GIT_TIMED_OUT: &str = "git_timed_out";
const GIT_BARE_REPOSITORY: &str = "git_bare_repository";

const GIT_REPOSITORY_CHANGED: &str = "git_repository_changed";
const GIT_REPOSITORY_UNKNOWN: &str = "git_repository_unknown";

// OS-INVARIANT: the wording is Git's own when `safe.bareRepository=explicit` makes it leave a folder alone.
pub(crate) fn git_trouble(err: &GitUndoError) -> Option<(StatusCode, &'static str)> {
    match err {
        GitUndoError::GitTimedOut(_) => Some((StatusCode::GATEWAY_TIMEOUT, GIT_TIMED_OUT)),
        GitUndoError::RepositoryInDoubt(Doubt::Changed) => {
            Some((StatusCode::CONFLICT, GIT_REPOSITORY_CHANGED))
        }
        GitUndoError::RepositoryInDoubt(Doubt::Unknown) => {
            Some((StatusCode::CONFLICT, GIT_REPOSITORY_UNKNOWN))
        }
        GitUndoError::GitCommandFailed(said) if said.contains("safe.bareRepository") => {
            Some((StatusCode::CONFLICT, GIT_BARE_REPOSITORY))
        }
        _ => None,
    }
}

pub fn undo_error_code(err: &GitUndoError) -> &'static str {
    match err {
        GitUndoError::CheckpointRecordCorrupt(_) => "checkpoint_record_corrupt",
        GitUndoError::CheckpointObjectsMissing(_) => "checkpoint_objects_missing",
        GitUndoError::CheckpointNotPersisted(_) => "checkpoint_not_persisted",
        GitUndoError::CheckpointUndoInterrupted(_) => "checkpoint_undo_interrupted",
        GitUndoError::CheckpointRepoMismatch { .. } => "checkpoint_repo_mismatch",
        GitUndoError::ChangedSinceListed(_) => "changed_since_listed",
        GitUndoError::UnsafeRestoreTarget(_) => "unsafe_restore_target",
        GitUndoError::ForeignGitLockPresent(_) => "foreign_git_lock_present",
        GitUndoError::UnknownCheckpoint(_) => "unknown_checkpoint",
        GitUndoError::StaleCheckpointAlreadyConsumed(_) => "stale_checkpoint_already_consumed",
        GitUndoError::DialogueRollbackMustPrecedeFileRestore => "dialogue_rollback_failed",
        other => git_trouble(other).map_or("git_undo_failed", |(_, code)| code),
    }
}

// RATIONALE: What an interrupted undo tells the user: whether the dialogue was rolled back ("yes" only when that was stored, otherwise "maybe"), which files may be half-written with their current content id (for the per-file restore), and the ref that keeps the pre-undo content. Nothing is resumed automatically.
pub fn interrupted_view(
    cp: &studio_workbench::git_undo::CheckpointHandle,
    owner: &str,
    repo_dir: &Path,
) -> Value {
    json!({
        "ok": false,
        "error": "checkpoint_undo_interrupted",
        "checkpoint_id": cp.checkpoint_id,
        "dialogue_rolled_back": cp.dialogue_rolled_back,
        "dialogue_state": if cp.dialogue_rolled_back { "rolled_back" } else { "maybe" },
        "files_maybe_partial": cp.pending_paths,
        "files": interrupted_files(cp, repo_dir),
        "pre_undo_tree_oid": cp.pre_undo_oid,
        "pre_undo_ref": if cp.pre_undo_oid.is_empty() { String::new() } else { studio_workbench::git_undo::pre_undo_ref(owner, &cp.checkpoint_id) },
    })
}

fn interrupted_files(
    cp: &studio_workbench::git_undo::CheckpointHandle,
    repo_dir: &Path,
) -> Vec<Value> {
    let oids = studio_workbench::git_undo::current_oids(repo_dir, &cp.pending_paths);
    cp.pending_paths
        .iter()
        .zip(oids)
        .map(|(p, oid)| json!({"path": p, "current_oid": oid}))
        .collect()
}

// RATIONALE: age-based retention runs once in the background after start, so an idle repository is cleaned too. The ledger lock is held only for the record deletions; git work runs after it is released.
pub fn spawn_checkpoint_expiry(state: &Arc<StudioAppState>) {
    let weak = Arc::downgrade(state);
    let _ = std::thread::Builder::new()
        .name("checkpoint-expiry".to_string())
        .spawn(move || {
            let Some(state) = weak.upgrade() else {
                return;
            };
            let cleanup = match state.checkpoint_ledger.lock() {
                Ok(mut ledger) => ledger.expire_stale(now_epoch_ms()),
                Err(_) => return,
            };
            drop(state);
            let _ = cleanup.run();
        });
}
