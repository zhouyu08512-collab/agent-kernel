use crate::studio_runtime::{now_epoch_ms, StudioAppState};
use crate::voice_runtime::VoiceSessionMode;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};
use std::process::Command;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};

// RATIONALE: everything ⌘Q would end, gathered in one read-only answer so the shell can warn before an installer asks it to quit. A source that cannot be read is reported as unknown, which the caller treats as busy, never as idle.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Sources {
    pub replies: usize,
    pub turn_control_active: bool,
    pub desktop_task: bool,
    pub desktop_waiting: bool,
    pub approvals: Option<u64>,
    pub terminal_programs: Option<usize>,
    pub voice_on: bool,
    pub arena_runs: usize,
    pub review_running: bool,
}

pub fn busy_items(s: &Sources) -> Vec<Value> {
    let mut out = Vec::new();
    let mut push = |kind: &str, count: u64| out.push(json!({"kind": kind, "count": count}));
    if s.replies > 0 || s.turn_control_active {
        push("reply", s.replies.max(1) as u64);
    }
    if s.desktop_task {
        push("desktop_task", 1);
    }
    match s.approvals {
        Some(n) if n > 0 || s.desktop_waiting => push("approval", n.max(1)),
        None => push("approval_unknown", 1),
        _ if s.desktop_waiting => push("approval", 1),
        _ => {}
    }
    match s.terminal_programs {
        Some(0) => {}
        Some(n) => push("terminal", n as u64),
        None => push("terminal_unknown", 1),
    }
    if s.voice_on {
        push("voice", 1);
    }
    if s.arena_runs > 0 {
        push("arena", s.arena_runs as u64);
    }
    if s.review_running {
        push("auto_review", 1);
    }
    out
}

// RATIONALE: a program runs in a terminal when its shell has a child; a session whose shell pid is not known yet, or a failed process listing, counts as unknown.
pub fn count_terminal_programs(shells: &[Option<u32>], ps_output: Option<&str>) -> Option<usize> {
    if shells.is_empty() {
        return Some(0);
    }
    let ps = ps_output?;
    let parents: Vec<u32> = ps
        .lines()
        .filter_map(|l| {
            let mut it = l.split_whitespace();
            let _pid: u32 = it.next()?.parse().ok()?;
            it.next()?.parse().ok()
        })
        .collect();
    let mut busy = 0;
    for shell in shells {
        let pid = (*shell)?;
        if parents.contains(&pid) {
            busy += 1;
        }
    }
    Some(busy)
}

fn ps_parents() -> Option<String> {
    let out = Command::new("/bin/ps")
        .args(["-A", "-o", "pid=,ppid="])
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).to_string())
}

// CONCURRENCY: the store lock is only tried for a short while; if a long write holds it, the answer is unknown (busy) instead of making the shell wait.
fn pending_approvals(state: &StudioAppState) -> Option<u64> {
    let deadline = Instant::now() + Duration::from_millis(500);
    loop {
        if let Ok(store) = state.kernel_store.try_lock() {
            return store.count_pending_approval_tickets(now_epoch_ms()).ok();
        }
        if Instant::now() >= deadline {
            return None;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

pub fn collect(state: &StudioAppState) -> Sources {
    let shells = state.pty_host.live_shell_pids();
    let terminal_programs = match shells {
        Some(s) if s.is_empty() => Some(0),
        Some(s) => count_terminal_programs(&s, ps_parents().as_deref()),
        None => None,
    };
    Sources {
        replies: state.chat_turns.live_count() + state.questions_open.load(Ordering::SeqCst),
        turn_control_active: state
            .active_turn_cancel
            .try_lock()
            .map(|g| g.is_some())
            .unwrap_or(true),
        desktop_task: state.desktop_gate.is_driving(),
        desktop_waiting: state.desktop_gate.is_waiting(now_epoch_ms()),
        approvals: pending_approvals(state),
        terminal_programs,
        voice_on: state.voice.session_mode() != VoiceSessionMode::Off,
        arena_runs: state.arena.live_count(),
        review_running: crate::auto_review::review_running(),
    }
}

pub fn routes() -> Router<Arc<StudioAppState>> {
    Router::new().route("/api/shell/quit-readiness", get(api_quit_readiness))
}

#[derive(Debug, Deserialize)]
pub struct AuthQuery {
    token: Option<String>,
}

async fn api_quit_readiness(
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
    let st = Arc::clone(&state);
    let sources = tokio::task::spawn_blocking(move || collect(&st)).await;
    let busy = match sources {
        Ok(s) => busy_items(&s),
        Err(_) => vec![json!({"kind": "unknown", "count": 1})],
    };
    Json(json!({"ok": true, "idle": busy.is_empty(), "busy": busy})).into_response()
}
