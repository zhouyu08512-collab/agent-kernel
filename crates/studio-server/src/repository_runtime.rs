use crate::git_run_files::{programs_of, RepositoryProgram};
use crate::studio_runtime::{active_workspace_root_or_response, AuthQuery, StudioAppState};
use crate::workbench_runtime::{authorize, git_trouble, reply};
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use studio_glacier::egress_client::sha256_hex;
use studio_workbench::git_undo::GitUndoError;
use studio_workbench::repo_identity::{self, Doubt, Review};

const RECORDS: &str = "repositories.json";

pub(crate) fn records_file(data_dir: &Path) -> PathBuf {
    data_dir.join(RECORDS)
}

/// Smoothly records the initial repository identity for a freshly opened legitimate project
/// when no prior identity was on record (`before.is_none()` and `Doubt::Unknown`), avoiding
/// hard-freezing diff/undo on first open while NEVER overriding a mid-session mutation
/// (`Doubt::Changed`).
pub(crate) fn auto_record_initial_identity(ws_root: &Path, data_dir: &Path) -> bool {
    let Ok(review) = repo_identity::review(ws_root) else {
        return false;
    };
    if review.before.is_none() && review.doubt == Some(Doubt::Unknown) {
        let file = records_file(data_dir);
        return repo_identity::accept(ws_root, &file, review.now).is_ok();
    }
    false
}

pub(crate) fn routes() -> Router<Arc<StudioAppState>> {
    Router::new()
        .route("/api/git/repository", get(api_repository))
        .route("/api/git/repository/confirm", post(api_confirm))
}

struct Shown {
    review: Review,
    programs: Vec<RepositoryProgram>,
    ticket: String,
}

// Security invariant: the ticket stands for exactly what the user was shown, so a repository that changes again before the click is not accepted.
fn look(ws_root: &Path) -> Result<Shown, GitUndoError> {
    let review = repo_identity::review(ws_root)?;
    let programs = programs_of(ws_root, &review.now)
        .ok_or_else(|| GitUndoError::GitCommandFailed("git config".to_string()))?;
    let shown = json!([review.now, programs]).to_string();
    Ok(Shown {
        review,
        programs,
        ticket: sha256_hex(shown.as_bytes()),
    })
}

fn refused(err: &GitUndoError) -> Response {
    let (status, code) = git_trouble(err).unwrap_or((StatusCode::CONFLICT, "git_failed"));
    reply(
        status,
        json!({"ok": false, "error": code, "detail": format!("{err:?}")}),
    )
}

fn view(shown: &Shown, auto_recorded: bool) -> Value {
    let review = &shown.review;
    let warning = match review.doubt {
        Some(Doubt::Changed) => Some("repository_mutated_mid_session"),
        Some(Doubt::Unknown) => Some("repository_identity_unverified"),
        None => None,
    };
    json!({
        "ok": true,
        "state": match review.doubt {
            None => "known",
            Some(Doubt::Changed) => "changed",
            Some(Doubt::Unknown) => "unknown",
        },
        "recorded": review.before.is_some(),
        "auto_recorded": auto_recorded,
        "warning": warning,
        "before": review.before.as_ref().and_then(|b| b.git_dir()),
        "now": review.now.git_dir(),
        "programs": shown.programs,
        "ticket": shown.ticket
    })
}

async fn api_repository(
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
    let auto_recorded = auto_record_initial_identity(&ws_root, &state.data_dir);
    match look(&ws_root) {
        Ok(shown) => reply(StatusCode::OK, view(&shown, auto_recorded)),
        Err(err) => refused(&err),
    }
}

#[derive(Debug, Deserialize)]
struct ConfirmBody {
    ticket: String,
}

async fn api_confirm(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    Json(body): Json<ConfirmBody>,
) -> Response {
    if let Err(resp) = authorize(&state, &headers, &q) {
        return *resp;
    }
    let ws_root = match active_workspace_root_or_response(&state) {
        Ok(root) => root,
        Err(resp) => return resp,
    };
    let shown = match look(&ws_root) {
        Ok(shown) => shown,
        Err(err) => return refused(&err),
    };
    if shown.ticket != body.ticket {
        return reply(
            StatusCode::CONFLICT,
            json!({"ok": false, "error": "git_repository_changed_again"}),
        );
    }
    let file = records_file(&state.data_dir);
    if let Err(err) = repo_identity::accept(&ws_root, &file, shown.review.now) {
        return reply(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"ok": false, "error": "git_repository_not_saved", "detail": err.to_string()}),
        );
    }
    state.emit_push(
        "git_file_changed",
        json!({"op": "repository_confirmed", "paths": []}),
    );
    reply(StatusCode::OK, json!({"ok": true}))
}
