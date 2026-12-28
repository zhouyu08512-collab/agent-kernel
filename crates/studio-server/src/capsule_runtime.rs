use crate::studio_runtime::{now_epoch_ms, StudioAppState};
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{ChildStdin, Command, Stdio};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};
use studio_gateway::official_quota::is_extra_pool;
use studio_gateway::quota_and_attribution::QuotaHierarchySnapshot;
use studio_glacier::process_supervisor::ProcessGroupHandle;
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::mpsc::{unbounded_channel, UnboundedSender};
use tokio::sync::watch;
use tokio::time::MissedTickBehavior;

const CAPSULE_EXE: &str = "HyperDive.app/Contents/MacOS/HyperDive";
const VIEW_TICK: Duration = Duration::from_millis(200);
const WATCH_TICK: Duration = Duration::from_millis(500);
const SILENT_AFTER: Duration = Duration::from_secs(4);
const HINT_FOR: Duration = Duration::from_secs(6);
const SAY_WAIT: Duration = Duration::from_secs(2);
const MAX_LAUNCHES_PER_MINUTE: usize = 3;
const MISSES_BEFORE_RETIRE: u8 = 2;
const MAX_FRAME_BYTES: usize = 64 * 1024;
const MAX_SAY_BYTES: usize = 8000;
const MAX_TEXT_CHARS: usize = 400;
const LEVEL_CELLS: u8 = 6;
const PASSED_ENV: [&str; 6] = [
    "HOME",
    "USER",
    "LOGNAME",
    "TMPDIR",
    "LANG",
    "__CF_USER_TEXT_ENCODING",
];

pub(crate) fn routes() -> Router<Arc<StudioAppState>> {
    Router::new()
        .route("/api/capsule", get(api_status))
        .route("/api/capsule/link", get(api_link))
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Phase {
    #[default]
    Idle,
    Asked,
    Starting,
    Listening,
    Finishing,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Lang {
    #[default]
    Zh,
    En,
}

impl Lang {
    fn pick<'a>(self, zh: &'a str, en: &'a str) -> &'a str {
        match self {
            Self::Zh => zh,
            Self::En => en,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Talk {
    phase: Phase,
    #[serde(default)]
    caption: String,
    #[serde(default)]
    status: String,
    #[serde(default)]
    error: bool,
    #[serde(default)]
    waiting: bool,
    #[serde(default)]
    lang: Lang,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum WindowSays {
    State(Talk),
    Level { cells: u8 },
    Focus,
    Said { id: String },
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum CapsuleSays {
    Mic { on: bool },
    Say { id: String, text: String },
    Hide,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct CapsuleView {
    r#type: &'static str,
    window: bool,
    #[serde(flatten)]
    talk: Talk,
    cells: u8,
    estop: bool,
    halted: bool,
    driving: bool,
    sharing: bool,
    yielding: bool,
    draw_guides: bool,
    highlight_window: u32,
    highlight_owner: i32,
    highlight_session: String,
    lease_active: bool,
    quota: String,
}

#[derive(Debug)]
struct WindowLink {
    id: u64,
    out: UnboundedSender<Value>,
    talk: Talk,
    cells: u8,
    focus_rank: u64,
    starting_since: Option<Instant>,
}

#[derive(Debug)]
struct Asked {
    window: u64,
    at: Instant,
}

#[derive(Debug)]
struct WaitingSay {
    id: String,
    window: u64,
    at: Instant,
}

#[derive(Debug, Default)]
struct Hub {
    next_id: u64,
    next_rank: u64,
    windows: Vec<WindowLink>,
    capsules: Vec<(u64, UnboundedSender<Value>)>,
    asked: Option<Asked>,
    says: Vec<WaitingSay>,
    last_lang: Lang,
}

impl Hub {
    fn alloc_id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }

    fn rank(&mut self) -> u64 {
        self.next_rank += 1;
        self.next_rank
    }

    fn current(&self) -> Option<&WindowLink> {
        self.windows
            .iter()
            .max_by_key(|w| (w.talk.phase != Phase::Idle, w.focus_rank))
    }

    fn tell_capsules(&self, message: &Value) {
        for (_, out) in &self.capsules {
            let _ = out.send(message.clone());
        }
    }

    fn tell_windows(&self, message: &Value) {
        for window in &self.windows {
            let _ = window.out.send(message.clone());
        }
    }

    fn refuse(&self, id: &str, reason: &str) {
        self.tell_capsules(&json!({ "type": "said", "id": id, "ok": false, "error": reason }));
    }

    fn window_left(&mut self, id: u64) {
        self.windows.retain(|w| w.id != id);
        if self.asked.as_ref().is_some_and(|a| a.window == id) {
            self.asked = None;
        }
        let (gone, kept) = self.says.drain(..).partition(|s| s.window == id);
        self.says = kept;
        for say in gone {
            let say: WaitingSay = say;
            self.refuse(&say.id, "window_gone");
        }
    }

    fn window_said(&mut self, id: u64, message: WindowSays) {
        if let WindowSays::Said { id: say } = message {
            if let Some(at) = self.says.iter().position(|s| s.id == say && s.window == id) {
                self.says.remove(at);
                self.tell_capsules(&json!({ "type": "said", "id": say, "ok": true }));
            }
            return;
        }
        let rank = self.rank();
        let Some(window) = self.windows.iter_mut().find(|w| w.id == id) else {
            return;
        };
        match message {
            WindowSays::State(talk) => {
                self.last_lang = talk.lang;
                let answered = talk.phase != Phase::Idle || !talk.status.is_empty();
                window.starting_since = match (talk.phase, window.starting_since) {
                    (Phase::Starting, since) => since.or_else(|| Some(Instant::now())),
                    _ => None,
                };
                if talk.phase != Phase::Listening {
                    window.cells = 0;
                }
                window.talk = Talk {
                    caption: last_chars(&talk.caption),
                    status: last_chars(&talk.status),
                    ..talk
                };
                if answered && self.asked.as_ref().is_some_and(|a| a.window == id) {
                    self.asked = None;
                }
            }
            WindowSays::Level { cells } => window.cells = cells.min(LEVEL_CELLS),
            WindowSays::Focus => window.focus_rank = rank,
            WindowSays::Said { .. } => {}
        }
    }

    fn capsule_said(&mut self, message: CapsuleSays) {
        match message {
            CapsuleSays::Mic { on: true } => {
                let Some(window) = self.current().filter(|w| w.talk.phase == Phase::Idle) else {
                    return;
                };
                let _ = window.out.send(json!({ "type": "mic", "on": true }));
                self.asked = Some(Asked {
                    window: window.id,
                    at: Instant::now(),
                });
            }
            CapsuleSays::Mic { on: false } => {
                self.asked = None;
                self.tell_windows(&json!({ "type": "mic", "on": false }));
            }
            CapsuleSays::Hide => {
                self.asked = None;
                self.tell_windows(&json!({ "type": "hide" }));
            }
            CapsuleSays::Say { id, text } => {
                let text = text.trim();
                let refusal = if text.is_empty() || text.len() > MAX_SAY_BYTES {
                    Some("text_length")
                } else if self.windows.is_empty() {
                    Some("no_window")
                } else {
                    None
                };
                if let Some(reason) = refusal {
                    self.refuse(&id, reason);
                    return;
                }
                let Some(window) = self.current() else { return };
                let _ = window
                    .out
                    .send(json!({ "type": "say", "id": id, "text": text }));
                let window = window.id;
                self.says.push(WaitingSay {
                    id,
                    window,
                    at: Instant::now(),
                });
            }
        }
    }

    fn expire(&mut self, now: Instant) {
        let (late, kept) = self
            .says
            .drain(..)
            .partition(|s: &WaitingSay| now.duration_since(s.at) >= SAY_WAIT);
        self.says = kept;
        for say in late {
            self.refuse(&say.id, "window_silent");
        }
        if self
            .asked
            .as_ref()
            .is_some_and(|a| now.duration_since(a.at) >= SILENT_AFTER + HINT_FOR)
        {
            self.asked = None;
        }
    }

    fn lang(&self) -> Lang {
        self.current().map_or(self.last_lang, |w| w.talk.lang)
    }

    fn talk(&self, now: Instant) -> Talk {
        let lang = self.lang();
        let Some(window) = self.current() else {
            return Talk {
                lang,
                ..Talk::default()
            };
        };
        let mut talk = window.talk.clone();
        if let Some(asked) = &self.asked {
            if now.duration_since(asked.at) < SILENT_AFTER {
                talk.phase = Phase::Asked;
            } else {
                talk.status = lang
                    .pick(
                        "Studio 窗口没有回应，请点开它再试。",
                        "The Studio window is not responding. Open it and try again.",
                    )
                    .to_string();
                talk.error = true;
            }
        } else if window
            .starting_since
            .is_some_and(|since| now.duration_since(since) >= SILENT_AFTER)
        {
            talk.status = lang
                .pick(
                    "麦克风还没打开，请到 Studio 窗口看看是否在等你允许。",
                    "The microphone is not on yet. Check whether the Studio window is asking for permission.",
                )
                .to_string();
            talk.error = true;
        }
        talk
    }
}

fn last_chars(text: &str) -> String {
    let extra = text.chars().count().saturating_sub(MAX_TEXT_CHARS);
    text.chars().skip(extra).collect()
}

#[derive(Debug)]
struct Helper {
    proc: ProcessGroupHandle,
    _lifeline: ChildStdin,
}

#[derive(Debug)]
pub struct CapsuleRuntime {
    exe: Option<PathBuf>,
    hub: Mutex<Hub>,
    changed: watch::Sender<u64>,
    helper: Mutex<Option<Helper>>,
    last_error: Mutex<Option<String>>,
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl CapsuleRuntime {
    pub fn new(hyperdive_bin: Option<&Path>) -> Self {
        Self {
            exe: hyperdive_bin.and_then(find_capsule),
            hub: Mutex::new(Hub::default()),
            changed: watch::Sender::new(0),
            helper: Mutex::new(None),
            last_error: Mutex::new(None),
        }
    }

    pub fn is_running(&self) -> bool {
        let mut helper = locked(&self.helper);
        if helper
            .as_mut()
            .is_some_and(|h| h.proc.try_wait().ok().flatten().is_some())
        {
            *helper = None;
        }
        helper.is_some()
    }

    pub fn notify_changed(&self) {
        self.changed.send_modify(|n| *n = n.wrapping_add(1));
    }

    fn update<T>(&self, change: impl FnOnce(&mut Hub) -> T) -> T {
        let out = change(&mut locked(&self.hub));
        self.changed.send_modify(|n| *n = n.wrapping_add(1));
        out
    }

    fn launch(&self, port: u16, token: &str) {
        if self.is_running() {
            return;
        }
        let started = self
            .exe
            .as_deref()
            .ok_or_else(|| "capsule_app_missing".to_string())
            .and_then(|exe| spawn_helper(exe, port, token));
        let error = started.as_ref().err().cloned();
        *locked(&self.helper) = started.ok();
        *locked(&self.last_error) = error;
    }

    fn retire(&self) {
        let helper = locked(&self.helper).take();
        drop(helper);
    }
}

fn find_capsule(hyperdive_bin: &Path) -> Option<PathBuf> {
    let dir = hyperdive_bin.parent()?;
    [
        dir.join(CAPSULE_EXE),
        dir.join("../Helpers").join(CAPSULE_EXE),
    ]
    .into_iter()
    .find(|exe| exe.is_file())
}

// Security invariant: the access token travels over the child's stdin only, so it never shows up in the process list, a file or a log.
fn spawn_helper(exe: &Path, port: u16, token: &str) -> Result<Helper, String> {
    let mut cmd = Command::new(exe);
    cmd.arg("--parent-pid")
        .arg(std::process::id().to_string())
        .env_clear()
        .envs(
            PASSED_ENV
                .iter()
                .filter_map(|k| Some((k, std::env::var_os(k)?))),
        )
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let mut proc = ProcessGroupHandle::spawn_command(cmd, None)
        .map_err(|e| format!("capsule_spawn_failed:{e}"))?;
    let mut lifeline = proc.take_stdin().ok_or("capsule_stdin_missing")?;
    writeln!(lifeline, "{}", json!({ "port": port, "token": token }))
        .and_then(|()| lifeline.flush())
        .map_err(|e| format!("capsule_handover_failed:{e}"))?;
    Ok(Helper {
        proc,
        _lifeline: lifeline,
    })
}

enum Step {
    Hyperdive(bool),
    Lagged,
    Tick,
}

pub(crate) fn follow_hyperdive(state: &Arc<StudioAppState>, port: u16) {
    crate::desktop_gate::register_estop_release_hook(state);
    let mut events = state.event_tx.subscribe();
    let weak = Arc::downgrade(state);
    tokio::spawn(async move {
        let mut wanted = false;
        let mut misses = 0u8;
        let mut launches: Vec<Instant> = Vec::new();
        let mut tick = tokio::time::interval(WATCH_TICK);
        tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
        loop {
            let step = tokio::select! {
                event = events.recv() => match event {
                    Ok(ev) if ev.event_type == "hyperdive_state" => {
                        Step::Hyperdive(ev.payload["running"] == true)
                    }
                    Ok(_) => continue,
                    Err(RecvError::Lagged(_)) => Step::Lagged,
                    Err(RecvError::Closed) => return,
                },
                _ = tick.tick() => Step::Tick,
            };
            let Some(state) = weak.upgrade() else { return };
            let stopping = state.shutting_down.load(Ordering::SeqCst);
            if matches!(step, Step::Tick) && !wanted && !stopping {
                continue;
            }
            match step {
                Step::Hyperdive(running) => {
                    wanted = running;
                    misses = 0;
                    launches.clear();
                }
                Step::Lagged => wanted = state.hyperdive.is_alive(),
                Step::Tick => {
                    // RATIONALE: an emergency stop shuts the daemon down too, and the paused capsule must stay so the user can resume from it.
                    let gone = !state.estop.is_engaged() && !state.hyperdive.is_alive();
                    misses = if gone { misses.saturating_add(1) } else { 0 };
                    if misses == MISSES_BEFORE_RETIRE {
                        wanted = false;
                        let st = state.hyperdive.status();
                        state.emit_push("hyperdive_state", json!(st));
                    }
                }
            }
            if wanted && !stopping && !state.capsule.is_running() {
                launches.retain(|at| at.elapsed() < Duration::from_secs(60));
                if launches.len() < MAX_LAUNCHES_PER_MINUTE {
                    launches.push(Instant::now());
                    state.capsule.launch(port, &state.bearer_token);
                }
            }
            if stopping || !wanted {
                let owner = Arc::clone(&state);
                let _ = tokio::task::spawn_blocking(move || owner.capsule.retire()).await;
            }
            if stopping {
                return;
            }
        }
    });
}

#[derive(Debug, Deserialize)]
struct LinkQuery {
    token: Option<String>,
    role: String,
}

async fn api_status(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<crate::studio_runtime::AuthQuery>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({ "error": "unauthorized" })),
        )
            .into_response();
    }
    let capsule = &state.capsule;
    Json(json!({
        "ok": true,
        "available": capsule.exe.is_some(),
        "running": capsule.is_running(),
        "windows": locked(&capsule.hub).windows.len(),
        "error": *locked(&capsule.last_error),
    }))
    .into_response()
}

async fn api_link(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<LinkQuery>,
    ws: WebSocketUpgrade,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let ws = ws.max_message_size(MAX_FRAME_BYTES);
    match q.role.as_str() {
        "window" => ws.on_upgrade(|socket| serve_window(socket, state)),
        "capsule" => ws.on_upgrade(|socket| serve_capsule(socket, state)),
        _ => StatusCode::BAD_REQUEST.into_response(),
    }
}

async fn send_json(socket: &mut WebSocket, value: &impl Serialize) -> bool {
    let Ok(raw) = serde_json::to_string(value) else {
        return true;
    };
    socket.send(Message::Text(raw.into())).await.is_ok()
}

fn parse<T: for<'de> Deserialize<'de>>(frame: Message) -> Option<T> {
    match frame {
        Message::Text(raw) => serde_json::from_str(&raw).ok(),
        _ => None,
    }
}

async fn serve_window(mut socket: WebSocket, state: Arc<StudioAppState>) {
    let (out, mut commands) = unbounded_channel();
    let id = state.capsule.update(|hub| {
        let id = hub.alloc_id();
        let focus_rank = hub.rank();
        hub.windows.push(WindowLink {
            id,
            out,
            talk: Talk::default(),
            cells: 0,
            focus_rank,
            starting_since: None,
        });
        id
    });
    loop {
        tokio::select! {
            command = commands.recv() => match command {
                Some(command) if send_json(&mut socket, &command).await => {}
                _ => break,
            },
            incoming = socket.recv() => match incoming {
                Some(Ok(frame)) => {
                    if let Some(message) = parse(frame) {
                        state.capsule.update(|hub| hub.window_said(id, message));
                    }
                }
                _ => break,
            },
        }
    }
    state.capsule.update(|hub| hub.window_left(id));
}

async fn serve_capsule(mut socket: WebSocket, state: Arc<StudioAppState>) {
    let (out, mut replies) = unbounded_channel();
    let mut changed = state.capsule.changed.subscribe();
    let id = state.capsule.update(|hub| {
        let id = hub.alloc_id();
        hub.capsules.push((id, out));
        id
    });
    let mut tick = tokio::time::interval(VIEW_TICK);
    tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut shown: Option<CapsuleView> = None;
    loop {
        let view = compose_view(&state, shown.as_ref());
        if shown.as_ref() != Some(&view) {
            if !send_json(&mut socket, &view).await {
                break;
            }
            shown = Some(view);
        }
        tokio::select! {
            _ = changed.changed() => {}
            _ = tick.tick() => {}
            Some(reply) = replies.recv() => {
                if !send_json(&mut socket, &reply).await {
                    break;
                }
            }
            incoming = socket.recv() => match incoming {
                Some(Ok(frame)) => {
                    if let Some(message) = parse(frame) {
                        state.capsule.update(|hub| hub.capsule_said(message));
                    }
                }
                _ => break,
            },
        }
    }
    state
        .capsule
        .update(|hub| hub.capsules.retain(|(other, _)| *other != id));
}

fn compose_view(state: &StudioAppState, shown: Option<&CapsuleView>) -> CapsuleView {
    let now = Instant::now();
    let estop = state.estop.is_engaged();
    let halted = state.desktop_gate.is_halted();
    let lang = locked(&state.capsule.hub).lang();
    // Phase J5: never emit noisy "额度未知 / Quota unknown" placeholders onto the compact capsule.
    let quota = if estop {
        quota_line(state, lang)
            .filter(|q| !q.is_empty())
            .unwrap_or_else(|| shown.map(|v| v.quota.clone()).unwrap_or_default())
    } else {
        String::new()
    };
    let desktop_waits = state.desktop_gate.is_waiting(now_epoch_ms());
    let lease_active = !estop
        && !halted
        && state
            .desktop_gate
            .has_any_valid_session_lease(state.estop.current_epoch());
    let stream = state.desktop_gate.live_stream(state, None);
    // Toolbar avoidance needs the live window identity even when its visual guides are off.
    let guide = stream.as_ref();
    let draw_guides =
        guide.is_some() && crate::desktop_gate::load_hyperdive_settings(state).multi_color_cursor;
    let mut hub = locked(&state.capsule.hub);
    hub.expire(now);
    let mut talk = hub.talk(now);
    talk.waiting |= desktop_waits;
    CapsuleView {
        r#type: "view",
        window: !hub.windows.is_empty(),
        talk,
        cells: hub.current().map_or(0, |w| w.cells),
        estop,
        halted,
        driving: state.desktop_gate.is_driving(),
        sharing: stream.is_some(),
        yielding: stream.as_ref().is_some_and(|m| m["yielding"] == true),
        draw_guides,
        highlight_owner: guide.and_then(|v| v["pid"].as_i64()).unwrap_or_default() as i32,
        highlight_window: guide
            .and_then(|v| v["window_id"].as_u64())
            .unwrap_or_default() as u32,
        highlight_session: guide
            .and_then(|v| v["id"].as_str()?.split('-').nth(2))
            .filter(|tag| tag.len() == 4 && tag.bytes().all(|b| b.is_ascii_hexdigit()))
            .unwrap_or_default()
            .to_string(),
        lease_active,
        quota,
    }
}

fn quota_line(state: &StudioAppState, lang: Lang) -> Option<String> {
    let accounts = state.account_vault.try_lock().ok()?.list_accounts();
    let now = now_epoch_ms();
    let snapshot = state
        .quota_registry
        .try_lock()
        .ok()?
        .build_hierarchy(&accounts, now);
    Some(summarize_quota(&snapshot, now, lang))
}

fn summarize_quota(snapshot: &QuotaHierarchySnapshot, now_ms: u64, lang: Lang) -> String {
    let parts: Vec<String> = snapshot
        .vendors
        .iter()
        .filter_map(|vendor| {
            let best = vendor
                .accounts
                .iter()
                .filter_map(|account| {
                    account
                        .pools
                        .iter()
                        .filter(|p| p.reset_epoch_ms.is_none_or(|at| at > now_ms))
                        .filter(|p| !is_extra_pool(&p.pool_id))
                        .filter_map(|p| p.remaining_percent)
                        .min()
                })
                .max()?;
            let name = &vendor.display_name;
            Some(match lang {
                Lang::Zh => format!("{name}\u{a0}剩\u{a0}{best}%"),
                Lang::En => format!("{name}\u{a0}{best}%\u{a0}left"),
            })
        })
        .collect();
    parts.join(" · ")
}
