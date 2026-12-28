use crate::studio_runtime::StudioAppState;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::json;
use std::sync::{Arc, OnceLock};

static INSTANCE_NONCE: OnceLock<String> = OnceLock::new();

pub const MIN_NONCE_LEN: usize = 16;

// Security invariant: the nonce is set once at startup by the owning shell; a process that never received it can never answer the identity check.
pub fn set_instance_nonce(nonce: &str) -> bool {
    let n = nonce.trim();
    if n.len() < MIN_NONCE_LEN || n.len() > 128 || !n.chars().all(|c| c.is_ascii_hexdigit()) {
        return false;
    }
    INSTANCE_NONCE.set(n.to_string()).is_ok()
}

pub fn instance_nonce() -> Option<&'static str> {
    INSTANCE_NONCE.get().map(String::as_str)
}

pub fn routes() -> Router<Arc<StudioAppState>> {
    Router::new().route("/api/shell/identity", get(api_identity))
}

#[derive(Debug, Deserialize)]
pub struct AuthQuery {
    token: Option<String>,
}

async fn api_identity(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"ok": false, "error": "unauthorized"})),
        )
            .into_response();
    }
    Json(json!({
        "ok": true,
        "instance": instance_nonce(),
        "pid": std::process::id(),
    }))
    .into_response()
}
