use crate::acp_write_tools::{is_studio_permission_call, TurnDoor, WriteTools};
use crate::acp_writes::TurnWrites;
use crate::activity_timeline::{ActivityStep, ActivityTracker};
use crate::claude_writes;
use crate::model_gateway::{ModelRuntimeAdapter, RawAdapterTurnOutput, TurnRequest};
use crate::turn_stop::{StopLease, TurnStop, TURN_STOPPED};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, TryLockError};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use studio_glacier::acp_sandbox::{
    acp_model_announced, asks_for_sign_in, blocked_startup, confine, sandbox_refused_to_start,
    AcpScratch, AcpVendor, ACP_SIGN_IN_NEEDED,
};
use studio_glacier::egress_client::scrub_child_env;
use studio_glacier::estop_controller::DirectEStopController;
use studio_glacier::process_supervisor::{
    kill_process_group_immediate, terminate_process_group_verified_esrch, ProcessGroupHandle,
};
use studio_seams::{
    ModelCapabilities, ProviderProtocol, ReasoningEffort, TurnTerminalEvent, UsageTotals,
};

pub const CLAUDE_EXITED_SILENTLY: &str = "claude_exited_without_output_no_auto_retry";
pub const UPSTREAM_REFUSES_IMAGES: &str = "upstream_does_not_accept_images";
pub const UPSTREAM_SESSION_UNAVAILABLE: &str = "upstream_session_unavailable_no_auto_retry";

pub const ACP_SANDBOX_REFUSED_TO_START: &str = "acp_sandbox_refused_to_start";
pub const ACP_MODEL_SWITCH_REFUSED: &str = "acp_model_switch_refused";

pub const CHATGPT_APP_CODEX_BIN: &str =
    "/Applications/ChatGPT.app/Contents/Resources/codex-cli/bin/codex";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoveredOfficialCli {
    pub protocol: ProviderProtocol,
    pub binary_path: Option<PathBuf>,
    pub available: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OfficialCliInventory {
    pub codex: DiscoveredOfficialCli,
    pub agy_acp: DiscoveredOfficialCli,
    pub claude: DiscoveredOfficialCli,
    pub gemini: DiscoveredOfficialCli,
}

impl OfficialCliInventory {
    pub fn discover() -> Self {
        let codex_path = find_in_path("codex").or_else(|| {
            let p = PathBuf::from(CHATGPT_APP_CODEX_BIN);
            p.is_file().then_some(p)
        });
        let agy_path = find_in_path("agy").or_else(|| {
            env::var_os("HOME")
                .map(|h| PathBuf::from(h).join(".local/bin/agy"))
                .filter(|p| p.is_file())
        });
        let claude_path = find_in_path("claude");
        let gemini_path = find_in_path("gemini");

        Self {
            codex: DiscoveredOfficialCli {
                protocol: ProviderProtocol::CodexAppServer,
                available: codex_path.is_some(),
                binary_path: codex_path,
            },
            agy_acp: DiscoveredOfficialCli {
                protocol: ProviderProtocol::AcpOfficial,
                available: agy_path.is_some(),
                binary_path: agy_path,
            },
            claude: DiscoveredOfficialCli {
                protocol: ProviderProtocol::ClaudeBidirectionalStream,
                available: claude_path.is_some(),
                binary_path: claude_path,
            },
            gemini: DiscoveredOfficialCli {
                protocol: ProviderProtocol::AcpOfficial,
                available: gemini_path.is_some(),
                binary_path: gemini_path,
            },
        }
    }
}

fn find_in_path(bin: &str) -> Option<PathBuf> {
    let path_var = env::var_os("PATH")?;
    for dir in env::split_paths(&path_var) {
        let cand = dir.join(bin);
        if cand.is_file() {
            return Some(cand);
        }
    }
    None
}

#[derive(Debug, Clone)]
pub struct StdioProviderConfig {
    pub protocol: ProviderProtocol,
    pub account_slot: String,
    pub executable: PathBuf,
    pub args: Vec<String>,
    pub working_dir: PathBuf,
    pub isolated_home: Option<PathBuf>,
    pub env_profile_key: Option<String>,
    pub context_window_tokens: u64,
    pub extra_env: BTreeMap<String, String>,
    pub acp_vendor: Option<AcpVendor>,
    pub studio_writes: bool,
}

impl StdioProviderConfig {
    // Security invariant: these programs cannot write directly (or lack Studio's sandboxed command tool);
    // enabling StudioTools mounts our per-process loopback MCP server for Antigravity, Gemini, and Claude.
    pub fn with_studio_writes(mut self) -> Self {
        self.studio_writes = self.acp_vendor.is_some()
            || self.protocol == ProviderProtocol::ClaudeBidirectionalStream;
        if self.studio_writes && self.acp_vendor == Some(AcpVendor::Gemini) {
            self.args = gemini_studio_launch_args().map(str::to_string).collect();
        }
        self
    }

    fn hands_writes_over(&self) -> bool {
        self.studio_writes && self.acp_vendor == Some(AcpVendor::Gemini)
    }

    fn mounts_studio_mcp(&self) -> bool {
        self.studio_writes
            && (self.acp_vendor.is_some()
                || self.protocol == ProviderProtocol::ClaudeBidirectionalStream)
    }

    pub fn with_extra_env(mut self, extra_env: BTreeMap<String, String>) -> Self {
        self.extra_env = extra_env;
        self
    }

    pub fn codex_app_server(
        account_slot: impl Into<String>,
        executable: PathBuf,
        working_dir: PathBuf,
        isolated_home: Option<PathBuf>,
    ) -> Self {
        Self {
            protocol: ProviderProtocol::CodexAppServer,
            account_slot: account_slot.into(),
            executable,
            args: vec![
                "-c".to_string(),
                "mcp_servers={}".to_string(),
                "app-server".to_string(),
            ],
            working_dir,
            isolated_home,
            env_profile_key: Some("CODEX_HOME".to_string()),
            context_window_tokens: 128_000,
            extra_env: BTreeMap::new(),
            acp_vendor: None,
            studio_writes: false,
        }
    }

    fn acp(
        vendor: AcpVendor,
        account_slot: impl Into<String>,
        executable: PathBuf,
        working_dir: PathBuf,
        isolated_home: Option<PathBuf>,
    ) -> Self {
        let env_profile_key = match vendor {
            AcpVendor::Antigravity => "AGY_PROFILE",
            AcpVendor::Gemini => "GEMINI_CONFIG_DIR",
        };
        Self {
            protocol: ProviderProtocol::AcpOfficial,
            account_slot: account_slot.into(),
            executable,
            args: acp_launch_args(vendor).map(str::to_string).collect(),
            working_dir,
            isolated_home,
            env_profile_key: Some(env_profile_key.to_string()),
            context_window_tokens: 128_000,
            extra_env: BTreeMap::new(),
            acp_vendor: Some(vendor),
            studio_writes: false,
        }
    }

    pub fn agy_acp(
        account_slot: impl Into<String>,
        executable: PathBuf,
        working_dir: PathBuf,
        isolated_home: Option<PathBuf>,
    ) -> Self {
        Self::acp(
            AcpVendor::Antigravity,
            account_slot,
            executable,
            working_dir,
            isolated_home,
        )
    }

    pub fn gemini_acp(
        account_slot: impl Into<String>,
        executable: PathBuf,
        working_dir: PathBuf,
        isolated_home: Option<PathBuf>,
    ) -> Self {
        Self::acp(
            AcpVendor::Gemini,
            account_slot,
            executable,
            working_dir,
            isolated_home,
        )
    }

    pub fn claude_stream_json(
        account_slot: impl Into<String>,
        executable: PathBuf,
        working_dir: PathBuf,
        isolated_home: Option<PathBuf>,
    ) -> Self {
        Self {
            protocol: ProviderProtocol::ClaudeBidirectionalStream,
            account_slot: account_slot.into(),
            executable,
            args: claude_writes::LAUNCH_ARGS.map(str::to_string).to_vec(),
            working_dir,
            isolated_home,
            env_profile_key: Some("CLAUDE_CONFIG_DIR".to_string()),
            context_window_tokens: 200_000,
            extra_env: BTreeMap::new(),
            acp_vendor: None,
            studio_writes: false,
        }
    }
}

pub(crate) fn acp_launch_args(vendor: AcpVendor) -> impl Iterator<Item = &'static str> {
    // Security invariant: Gemini needs its own interpreter to start, so untrusted MCP servers are blocked.
    // Model-list probes and non-writing turns allow `none`; writing turns switch to `studio` only.
    let args: &[&str] = match vendor {
        AcpVendor::Antigravity => &["acp"],
        AcpVendor::Gemini => &["--experimental-acp", "--allowed-mcp-server-names", "none"],
    };
    args.iter().copied()
}

pub(crate) fn gemini_studio_launch_args() -> impl Iterator<Item = &'static str> {
    ["--experimental-acp", "--allowed-mcp-server-names", "studio"].into_iter()
}

pub fn should_trigger_codex_compaction(input_tokens: u64, context_window: u64) -> bool {
    context_window > 0 && input_tokens.saturating_mul(100) >= context_window.saturating_mul(75)
}

struct LiveChildIo {
    proc: ProcessGroupHandle,
    _scratch: Option<AcpScratch>,
    active_pgid: Arc<AtomicU32>,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    initialized: bool,
    accepts_images: bool,
    upstream_session_id: Option<String>,
    loaded_sessions: BTreeSet<String>,
    selection_args: Vec<String>,
    rate_limit_events: Vec<Value>,
    lease: Option<StopLease>,
    write_tools: Option<Arc<WriteTools>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum SessionSelection {
    Fresh,
    Resume(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContextUsage {
    pub context_tokens: u64,
    pub window_tokens: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum TurnAccess {
    #[default]
    ReadOnly,
    AskFirst,
    WorkspaceWrite {
        root: PathBuf,
        allow_temp_dir: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FileChangeProposal {
    pub path: String,
    pub kind: String,
    pub move_path: Option<String>,
    pub diff: String,
    // RATIONALE: the diff ignores line ends, so this is the only sign that they change as well.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub new_line_ends: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum WriteProposal {
    Files {
        changes: Vec<FileChangeProposal>,
    },
    Command {
        command: String,
        cwd: String,
        reason: Option<String>,
    },
}

const ACP_WRITE_TOOLS_UNAVAILABLE: &str = "acp_write_tools_unavailable";
const TOOL_RULE: &str = "This session runs inside Studio. Built-in file/command tools cannot write here. Always use Studio MCP tools: mcp_studio_edit_project_file, mcp_studio_write_project_file, mcp_studio_delete_project_file, mcp_studio_move_project_file, mcp_studio_run_command, mcp_studio_hyperdive_status, mcp_studio_desktop_task, or mcp_studio_hyperdive_stop.";
const REMINDER: &str = "[STUDIO] 刚才的文件没有保存：自带的 write_file、edit_file 在这里不能写项目文件。请改用 Studio MCP 工具（mcp_studio_edit_project_file、mcp_studio_write_project_file、mcp_studio_delete_project_file、mcp_studio_move_project_file、mcp_studio_run_command）完成同样的操作，已经说过的话不用重复。";
const REMINDER_NOTE: &str = "模型用了自带的写文件工具，文件没有保存。已自动提醒它改用 Studio 的工具，只提醒一次，用量照常计入。";

pub type Recheck = Box<dyn Fn(&WriteProposal) -> Result<(), String> + Send>;
pub type HostAuthorizer = Arc<dyn Fn(&WriteProposal) -> Result<Recheck, String> + Send + Sync>;
pub type ToolAuthorizer = Arc<dyn Fn(&WriteProposal) -> Result<(), String> + Send + Sync>;
pub type DesktopTaskHandler = Arc<dyn Fn(&str, &str) -> Result<String, String> + Send + Sync>;
pub type HyperDiveStatusHandler = Arc<dyn Fn() -> Result<String, String> + Send + Sync>;
pub type HyperDiveStopHandler = Arc<dyn Fn(Option<&str>) -> Result<String, String> + Send + Sync>;

/// Thread-safe context handed to StudioTools MCP (`acp_write_tools`) for an open turn.
#[derive(Clone)]
pub struct TurnToolContext {
    pub root: PathBuf,
    pub access: TurnAccess,
    pub host_authorize: Option<HostAuthorizer>,
    pub host_full: bool,
    pub authorize: ToolAuthorizer,
    pub recheck: ToolAuthorizer,
    pub stop: Arc<TurnStop>,
    pub estop: Option<Arc<DirectEStopController>>,
    pub blocked_loopback_ports: Vec<u16>,
    pub desktop_task: Option<DesktopTaskHandler>,
    pub hyperdive_status: Option<HyperDiveStatusHandler>,
    pub hyperdive_stop: Option<HyperDiveStopHandler>,
}

impl std::fmt::Debug for TurnToolContext {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TurnToolContext")
            .field("root", &self.root)
            .field("access", &self.access)
            .field("blocked_loopback_ports", &self.blocked_loopback_ports)
            .field("has_desktop_task", &self.desktop_task.is_some())
            .field("has_hyperdive_status", &self.hyperdive_status.is_some())
            .field("has_hyperdive_stop", &self.hyperdive_stop.is_some())
            .finish_non_exhaustive()
    }
}

pub trait WriteDesk {
    fn approve(&mut self, proposal: &WriteProposal) -> Result<(), String>;

    // CONCURRENCY: the same last check for the thread that saves files while this one waits for the vendor program or for the person.
    fn recheck(&self) -> Recheck;

    // Security invariant: asked again right before Studio itself writes, because the person may have stopped the turn or changed the mode since the approval.
    fn still_allowed(&mut self, proposal: &WriteProposal) -> Result<(), String>;

    /// Optional thread-safe authoritative approval/checkpoint callback used directly inside
    /// StudioTools MCP `tools/call` (avoids holding turn locks across human approval or commands).
    fn host_authorizer(&self) -> Option<HostAuthorizer> {
        None
    }
    fn host_full(&self) -> bool {
        false
    }
    fn tool_authorizer(&self) -> Option<ToolAuthorizer> {
        None
    }

    /// Optional `desktop_task(target, goal)` callback enforced dynamically at call time.
    fn desktop_task_handler(&self) -> Option<DesktopTaskHandler> {
        None
    }

    /// Optional read-only `hyperdive_status()` callback for checking HyperDive availability without triggering capture.
    fn hyperdive_status_handler(&self) -> Option<HyperDiveStatusHandler> {
        None
    }

    /// Optional `hyperdive_stop(session_id)` callback that halts ONLY HyperDive tasks (never Studio global E-Stop).
    fn hyperdive_stop_handler(&self) -> Option<HyperDiveStopHandler> {
        None
    }

    /// Studio loopback ports (control/preview) that `run_command` Seatbelt must deny.
    fn blocked_loopback_ports(&self) -> Vec<u16> {
        Vec::new()
    }
}

struct YesOrNo<F>(F);

impl<F: FnMut(&WriteProposal) -> bool> WriteDesk for YesOrNo<F> {
    fn approve(&mut self, proposal: &WriteProposal) -> Result<(), String> {
        (self.0)(proposal)
            .then_some(())
            .ok_or_else(|| claude_writes::NOT_APPROVED.to_string())
    }

    fn recheck(&self) -> Recheck {
        Box::new(|_| Ok(()))
    }

    fn still_allowed(&mut self, _proposal: &WriteProposal) -> Result<(), String> {
        Ok(())
    }
}

pub(crate) struct WriteGate<'a> {
    pub(crate) access: &'a TurnAccess,
    pub(crate) desk: &'a mut dyn WriteDesk,
    pub(crate) stop: &'a Arc<TurnStop>,
}

fn codex_turn_policy(access: &TurnAccess, working_dir: &Path) -> (Value, &'static str, PathBuf) {
    let read_only = json!({ "type": "readOnly", "networkAccess": false });
    match access {
        TurnAccess::ReadOnly => (read_only, "never", working_dir.to_path_buf()),
        TurnAccess::AskFirst => (read_only, "on-request", working_dir.to_path_buf()),
        TurnAccess::WorkspaceWrite {
            root,
            allow_temp_dir,
        } => (
            json!({
                "type": "workspaceWrite",
                "writableRoots": [],
                "networkAccess": false,
                "excludeSlashTmp": true,
                "excludeTmpdirEnvVar": !allow_temp_dir
            }),
            "never",
            root.clone(),
        ),
    }
}

fn parse_file_changes(changes: Option<&Value>) -> Option<Vec<FileChangeProposal>> {
    changes?
        .as_array()?
        .iter()
        .map(|c| {
            let kind = c.get("kind")?;
            Some(FileChangeProposal {
                path: c.get("path")?.as_str()?.to_string(),
                kind: kind.get("type")?.as_str()?.to_string(),
                move_path: kind
                    .get("move_path")
                    .and_then(Value::as_str)
                    .map(str::to_string),
                diff: c.get("diff")?.as_str()?.to_string(),
                new_line_ends: false,
            })
        })
        .collect()
}

fn write_proposal(
    msg: &Value,
    thread_id: &str,
    announced: &BTreeMap<String, Vec<FileChangeProposal>>,
) -> Option<WriteProposal> {
    let params = msg.get("params")?;
    let text = |key: &str| params.get(key).and_then(Value::as_str);
    let is_set = |key: &str| params.get(key).is_some_and(|v| !v.is_null());
    if text("threadId") != Some(thread_id) {
        return None;
    }
    match msg.get("method")?.as_str()? {
        "item/fileChange/requestApproval" if !is_set("grantRoot") => {
            let changes = announced.get(text("itemId")?)?.clone();
            (!changes.is_empty()).then_some(WriteProposal::Files { changes })
        }
        "item/commandExecution/requestApproval"
            if !is_set("networkApprovalContext")
                && text("kind").is_none_or(|kind| kind == "command") =>
        {
            Some(WriteProposal::Command {
                command: text("command")?.to_string(),
                cwd: text("cwd")?.to_string(),
                reason: text("reason").map(str::to_string),
            })
        }
        _ => None,
    }
}

struct TurnObserver<'a> {
    tracker: ActivityTracker,
    on_activity: &'a mut dyn FnMut(&ActivityStep),
}

impl TurnObserver<'_> {
    fn frame(&mut self, msg: &Value) {
        for step in self.tracker.observe(msg, wall_clock_ms()) {
            (self.on_activity)(&step);
        }
    }

    fn declined(&mut self, id: &str, title: &str, reason: &str) {
        let why = claude_writes::told_to_the_person(reason);
        if let Some(step) = self.tracker.declined(id, title, why, wall_clock_ms()) {
            (self.on_activity)(&step);
        }
    }

    fn planned(&mut self, id: &str, proposal: &WriteProposal) {
        if let Some(step) = self.tracker.planned(id, proposal, wall_clock_ms()) {
            (self.on_activity)(&step);
        }
    }

    fn noted(&mut self, id: &str, detail: &str) {
        if let Some(step) = self.tracker.noted(id, detail, wall_clock_ms()) {
            (self.on_activity)(&step);
        }
    }

    fn finish(&mut self, succeeded: bool) {
        for step in self.tracker.finish(wall_clock_ms(), succeeded) {
            (self.on_activity)(&step);
        }
    }
}

fn wall_clock_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

impl Drop for LiveChildIo {
    fn drop(&mut self) {
        self.lease = None;
        let _ = self.proc.terminate_and_reap(250);
        self.active_pgid.store(0, Ordering::SeqCst);
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnImage {
    pub mime: String,
    pub path: PathBuf,
    pub sha256: String,
}

fn image_blocks_base64(images: &[TurnImage]) -> Result<Vec<(String, String)>, String> {
    images
        .iter()
        .map(|img| {
            std::fs::read(&img.path)
                .map(|bytes| {
                    (
                        img.mime.clone(),
                        studio_glacier::egress_client::encode_base64(&bytes),
                    )
                })
                .map_err(|e| format!("turn_image_unreadable:{e}"))
        })
        .collect()
}

#[derive(Debug)]
pub struct PersistentStdioModelAdapter {
    cfg: StdioProviderConfig,
    pending_images: Mutex<Option<(String, Vec<TurnImage>)>>,
    estop: Option<Arc<DirectEStopController>>,
    active_pgid: Arc<AtomicU32>,
    next_id: AtomicU64,
    pending_session: Mutex<Option<SessionSelection>>,
    last_context_usage: Mutex<Option<ContextUsage>>,
    reported_limits: Mutex<Vec<Value>>,
    last_compaction_triggered: AtomicBool,
    control_requests_denied: AtomicU64,
    last_turn_refused_changes: AtomicBool,
    io: Mutex<Option<LiveChildIo>>,
}

impl std::fmt::Debug for LiveChildIo {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LiveChildIo")
            .field("pgid", &self.proc.pgid())
            .field("initialized", &self.initialized)
            .field("upstream_session_id", &self.upstream_session_id)
            .finish()
    }
}

impl PersistentStdioModelAdapter {
    pub fn new(cfg: StdioProviderConfig) -> Self {
        Self {
            cfg,
            pending_images: Mutex::new(None),
            estop: None,
            active_pgid: Arc::new(AtomicU32::new(0)),
            next_id: AtomicU64::new(1),
            pending_session: Mutex::new(None),
            last_context_usage: Mutex::new(None),
            reported_limits: Mutex::new(Vec::new()),
            last_compaction_triggered: AtomicBool::new(false),
            control_requests_denied: AtomicU64::new(0),
            last_turn_refused_changes: AtomicBool::new(false),
            io: Mutex::new(None),
        }
    }

    pub fn with_estop(cfg: StdioProviderConfig, estop: Arc<DirectEStopController>) -> Self {
        Self {
            cfg,
            pending_images: Mutex::new(None),
            estop: Some(estop),
            active_pgid: Arc::new(AtomicU32::new(0)),
            next_id: AtomicU64::new(1),
            pending_session: Mutex::new(None),
            last_context_usage: Mutex::new(None),
            reported_limits: Mutex::new(Vec::new()),
            last_compaction_triggered: AtomicBool::new(false),
            control_requests_denied: AtomicU64::new(0),
            last_turn_refused_changes: AtomicBool::new(false),
            io: Mutex::new(None),
        }
    }

    // CONCURRENCY: images are bound to one turn_id, so a concurrent turn on the same adapter can never pick them up.
    pub fn set_turn_images(&self, turn_id: &str, images: Vec<TurnImage>) {
        if let Ok(mut slot) = self.pending_images.lock() {
            *slot = (!images.is_empty()).then(|| (turn_id.to_string(), images));
        }
    }

    fn take_turn_images(&self, turn_id: &str) -> Vec<TurnImage> {
        let Ok(mut slot) = self.pending_images.lock() else {
            return Vec::new();
        };
        match slot.take() {
            Some((id, imgs)) if id == turn_id => imgs,
            other => {
                *slot = other;
                Vec::new()
            }
        }
    }

    pub fn set_resume_session_id(&self, sid: Option<String>) {
        if let Ok(mut pending) = self.pending_session.lock() {
            *pending = Some(match sid.filter(|s| !s.trim().is_empty()) {
                Some(s) => SessionSelection::Resume(s),
                None => SessionSelection::Fresh,
            });
        }
    }

    pub fn last_context_usage(&self) -> Option<ContextUsage> {
        self.last_context_usage.lock().ok().and_then(|g| *g)
    }

    fn record_context_usage(&self, context_tokens: u64, window_tokens: u64) {
        if let Ok(mut slot) = self.last_context_usage.lock() {
            *slot = Some(ContextUsage {
                context_tokens,
                window_tokens,
            });
        }
    }

    pub fn last_compaction_triggered(&self) -> bool {
        self.last_compaction_triggered.load(Ordering::SeqCst)
    }

    pub fn last_turn_refused_changes(&self) -> bool {
        self.last_turn_refused_changes.load(Ordering::SeqCst)
    }

    pub fn writes_through_studio(&self) -> bool {
        self.cfg.studio_writes
    }

    pub fn control_requests_denied(&self) -> u64 {
        self.control_requests_denied.load(Ordering::SeqCst)
    }

    pub fn working_dir(&self) -> &Path {
        &self.cfg.working_dir
    }

    pub fn active_pgid(&self) -> Option<u32> {
        let pgid = self.active_pgid.load(Ordering::SeqCst);
        (pgid != 0).then_some(pgid)
    }

    // CONCURRENCY: for the emergency stop only; it signals and returns, and the cleanup thread reaps.
    pub fn kill_active_group_now(&self) {
        kill_process_group_immediate(self.active_pgid.load(Ordering::SeqCst));
    }

    pub fn terminate_active_group(&self) {
        // OS-INVARIANT: macOS keeps answering for a group whose leader is dead but not reaped, and nobody else reaps an idle program, so waiting for it to vanish would always run into the time limit (SN-BUG-037).
        if let Ok(mut idle) = self.io.try_lock() {
            *idle = None;
            return;
        }
        let pgid = self.active_pgid.load(Ordering::SeqCst);
        if pgid != 0 {
            let _ = terminate_process_group_verified_esrch(pgid, 150);
        }
    }

    // CONCURRENCY: taken, not copied, so a reading is dated by the turn that delivered it and an old one never overwrites a newer refresh.
    pub fn take_rate_limit_events(&self) -> Vec<Value> {
        self.reported_limits
            .lock()
            .map(|mut events| std::mem::take(&mut *events))
            .unwrap_or_default()
    }

    pub fn shutdown(&self) {
        // CONCURRENCY: terminate PGID lock-free first so any blocked read_line yields EOF and releases self.io.
        self.terminate_active_group();
        if let Ok(mut guard) = self.io.lock() {
            *guard = None;
        }
    }

    fn alloc_id(&self) -> u64 {
        self.next_id.fetch_add(1, Ordering::Relaxed)
    }

    fn ensure_started<'a>(
        &self,
        slot: &'a mut Option<LiveChildIo>,
        claude_resume: Option<&str>,
        selection_args: &[String],
        stop: &Arc<TurnStop>,
    ) -> Result<&'a mut LiveChildIo, String> {
        if let Err(err) = self.start_and_handshake(slot, claude_resume, selection_args, stop) {
            // RATIONALE: a child that failed its handshake would otherwise stay in the slot and fail every later turn.
            *slot = None;
            return Err(err);
        }
        slot.as_mut().ok_or_else(|| "child_slot_empty".to_string())
    }

    fn start_and_handshake(
        &self,
        slot: &mut Option<LiveChildIo>,
        claude_resume: Option<&str>,
        selection_args: &[String],
        stop: &Arc<TurnStop>,
    ) -> Result<(), String> {
        if slot.is_none() {
            if !self.cfg.executable.is_file() {
                return Err(format!(
                    "official_cli_missing:{}",
                    self.cfg.executable.display()
                ));
            }
            let raw_env: BTreeMap<String, String> = env::vars().collect();
            let clean_env = scrub_child_env(&raw_env);
            let mut cmd = Command::new(&self.cfg.executable);
            cmd.args(&self.cfg.args).args(selection_args);
            if let Some(sid) = claude_resume {
                cmd.args(["--resume", sid]);
            }
            cmd.current_dir(&self.cfg.working_dir)
                .env_clear()
                .envs(&clean_env);
            if let Some(ref home) = self.cfg.isolated_home {
                if let Some(ref key) = self.cfg.env_profile_key {
                    cmd.env(key, home);
                }
                if self.cfg.protocol != ProviderProtocol::CodexAppServer {
                    cmd.env("HOME", home);
                }
            }
            if !self.cfg.extra_env.is_empty() {
                cmd.envs(&self.cfg.extra_env);
            }
            // Pre-start StudioTools MCP server BEFORE spawning the child (pgid = 0 initially, attached right after spawn).
            let write_tools = self
                .cfg
                .mounts_studio_mcp()
                .then(|| WriteTools::start(0).map(Arc::new))
                .transpose()
                .map_err(|_| ACP_WRITE_TOOLS_UNAVAILABLE.to_string())?;

            // Security invariant: these programs obey settings and hooks that Studio cannot switch off,
            // so ACP vendors run inside macOS Seatbelt and Claude gets an isolated 0600 `--mcp-config` inside 0700 AcpScratch.
            let scratch = match (self.cfg.protocol, self.cfg.acp_vendor) {
                (ProviderProtocol::AcpOfficial, None) => {
                    return Err("acp_sandbox_unavailable".to_string());
                }
                (_, Some(vendor)) => {
                    let (confined, scratch) = confine(&cmd, vendor).map_err(|e| e.to_string())?;
                    cmd = confined;
                    Some(scratch)
                }
                (ProviderProtocol::ClaudeBidirectionalStream, None) => {
                    if let Some(ref tools) = write_tools {
                        let scratch = AcpScratch::create().map_err(|e| e.to_string())?;
                        let cfg_path = tools
                            .write_claude_mcp_config(scratch.path())
                            .map_err(|_| ACP_WRITE_TOOLS_UNAVAILABLE.to_string())?;
                        cmd.args(["--mcp-config", &cfg_path.display().to_string()]);
                        Some(scratch)
                    } else {
                        None
                    }
                }
                (_, None) => None,
            };
            cmd.stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null());
            let mut proc = ProcessGroupHandle::spawn_command(cmd, self.estop.clone())
                .map_err(|e| format!("spawn_official_cli_failed:{e}"))?;
            self.active_pgid.store(proc.pgid(), Ordering::SeqCst);
            if let Some(ref tools) = write_tools {
                tools.attach_pgid(proc.pgid());
            }
            let Some(stdin) = proc.take_stdin() else {
                let _ = proc.terminate_and_reap(150);
                self.active_pgid.store(0, Ordering::SeqCst);
                return Err("missing_child_stdin".to_string());
            };
            let Some(stdout) = proc.take_stdout() else {
                let _ = proc.terminate_and_reap(150);
                self.active_pgid.store(0, Ordering::SeqCst);
                return Err("missing_child_stdout".to_string());
            };
            *slot = Some(LiveChildIo {
                write_tools,
                proc,
                _scratch: scratch,
                active_pgid: Arc::clone(&self.active_pgid),
                stdin,
                stdout: BufReader::new(stdout),
                initialized: false,
                accepts_images: true,
                upstream_session_id: None,
                loaded_sessions: BTreeSet::new(),
                selection_args: selection_args.to_vec(),
                rate_limit_events: Vec::new(),
                lease: None,
            });
        }

        let io = slot
            .as_mut()
            .ok_or_else(|| "child_slot_empty".to_string())?;
        io.lease = Some(
            stop.bind(io.proc.pgid())
                .ok_or_else(|| TURN_STOPPED.to_string())?,
        );
        if !io.initialized {
            if self.cfg.protocol == ProviderProtocol::ClaudeBidirectionalStream {
                io.initialized = true;
                return Ok(());
            }
            let init_id = self.alloc_id();
            let init_req = match self.cfg.protocol {
                ProviderProtocol::CodexAppServer => json!({
                    "jsonrpc": "2.0",
                    "id": init_id,
                    "method": "initialize",
                    "params": {
                        "clientInfo": { "name": "studio-next", "version": "0.1.0" }
                    }
                }),
                _ => json!({
                    "jsonrpc": "2.0",
                    "id": init_id,
                    "method": "initialize",
                    "params": {
                        "protocolVersion": 1,
                        "clientCapabilities": if self.cfg.hands_writes_over() {
                            json!({ "fs": { "writeTextFile": true, "readTextFile": false } })
                        } else {
                            json!({})
                        },
                        "clientInfo": { "name": "studio-next", "version": "0.1.0" }
                    }
                }),
            };
            let ready = write_json_line(&mut io.stdin, &init_req)
                .and_then(|()| read_until_id(&mut io.stdout, init_id, &mut io.rate_limit_events));
            let ready = match ready {
                Err(_) if io._scratch.is_some() && ended_in_sandbox_failure(&mut io.proc) => {
                    return Err(ACP_SANDBOX_REFUSED_TO_START.to_string());
                }
                Err(err) if self.cfg.protocol == ProviderProtocol::AcpOfficial => {
                    return Err(blocked_startup(err));
                }
                other => other?,
            };
            if self.cfg.protocol == ProviderProtocol::AcpOfficial {
                io.accepts_images = ready
                    .pointer("/result/agentCapabilities/promptCapabilities/image")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
            }
            if self.cfg.protocol == ProviderProtocol::CodexAppServer {
                write_json_line(
                    &mut io.stdin,
                    &json!({ "jsonrpc": "2.0", "method": "initialized" }),
                )?;
            }
            io.initialized = true;
        }
        Ok(())
    }

    fn run_codex_turn(
        &self,
        io: &mut LiveChildIo,
        req: &TurnRequest,
        resume_candidate: Option<String>,
        on_delta: &mut dyn FnMut(&str),
        observer: &mut TurnObserver<'_>,
        gate: &mut WriteGate<'_>,
    ) -> Result<RawAdapterTurnOutput, String> {
        let thread_id = if let Some(ref existing) = io.upstream_session_id {
            existing.clone()
        } else {
            let resumed = if let Some(prev_tid) = resume_candidate {
                let resume_id = self.alloc_id();
                let resume_req = json!({
                    "jsonrpc": "2.0",
                    "id": resume_id,
                    "method": "thread/resume",
                    "params": {
                        "threadId": prev_tid
                    }
                });
                write_json_line(&mut io.stdin, &resume_req)?;
                match read_until_id(&mut io.stdout, resume_id, &mut io.rate_limit_events) {
                    Ok(resp) => {
                        let tid = resp
                            .pointer("/result/thread/id")
                            .or_else(|| resp.pointer("/result/threadId"))
                            .and_then(Value::as_str)
                            .unwrap_or(&prev_tid)
                            .to_string();
                        Some(tid)
                    }
                    Err(_) => None,
                }
            } else {
                None
            };
            if let Some(tid) = resumed {
                io.upstream_session_id = Some(tid.clone());
                io.loaded_sessions.insert(tid.clone());
                tid
            } else {
                let start_id = self.alloc_id();
                let start_req = json!({
                    "jsonrpc": "2.0",
                    "id": start_id,
                    "method": "thread/start",
                    "params": {
                        "model": req.selection.model_id,
                        "sandbox": "read-only",
                        "cwd": self.cfg.working_dir.display().to_string(),
                        "approvalPolicy": "never",
                        "ephemeral": false
                    }
                });
                write_json_line(&mut io.stdin, &start_req)?;
                let resp = read_until_id(&mut io.stdout, start_id, &mut io.rate_limit_events)?;
                let tid = resp
                    .pointer("/result/thread/id")
                    .or_else(|| resp.pointer("/result/threadId"))
                    .and_then(Value::as_str)
                    .ok_or_else(|| "codex_thread_start_missing_id".to_string())?
                    .to_string();
                io.upstream_session_id = Some(tid.clone());
                io.loaded_sessions.insert(tid.clone());
                tid
            }
        };

        let turn_req_id = self.alloc_id();
        // Security invariant: every turn states its own access, so an earlier writable turn never carries over.
        let (sandbox_policy, approval_policy, turn_cwd) =
            codex_turn_policy(gate.access, &self.cfg.working_dir);
        // Only interactive Studio turns offer host requests. The provider receives
        // a decision for one action, never a blanket directory or session grant.
        let approval_policy = if matches!(gate.access, TurnAccess::WorkspaceWrite { .. })
            && gate.desk.host_authorizer().is_some()
        {
            "on-request"
        } else {
            approval_policy
        };
        let mut codex_input = vec![json!({ "type": "text", "text": req.prompt })];
        for img in self.take_turn_images(&req.turn_id) {
            codex_input
                .push(json!({ "type": "localImage", "path": img.path.display().to_string() }));
        }
        let turn_req = json!({
            "jsonrpc": "2.0",
            "id": turn_req_id,
            "method": "turn/start",
            "params": {
                "threadId": thread_id,
                "cwd": turn_cwd.display().to_string(),
                "sandboxPolicy": sandbox_policy,
                "approvalPolicy": approval_policy,
                "approvalsReviewer": "user",
                "model": req.selection.model_id,
                "effort": effort_wire_name(req.selection.effort),
                "input": codex_input
            }
        });
        write_json_line(&mut io.stdin, &turn_req)?;

        let mut announced: BTreeMap<String, Vec<FileChangeProposal>> = BTreeMap::new();
        let mut chunks = Vec::new();
        let mut last_message_item: Option<String> = None;
        let mut reported_init_model: Option<String> = None;
        let mut reported_model: Option<String> = None;
        let mut reported_effort: Option<ReasoningEffort> = None;
        let mut terminal_events: Vec<TurnTerminalEvent> = Vec::new();
        let mut streamed_usage: Option<UsageTotals> = None;
        let mut terminal_usage: Option<UsageTotals> = None;
        let mut token_baseline: Option<UsageTotals> = None;
        let mut context_tokens: Option<u64> = None;
        let mut context_window = self.cfg.context_window_tokens;
        let mut line = String::new();
        loop {
            line.clear();
            let n = io
                .stdout
                .read_line(&mut line)
                .map_err(|e| format!("prompt_dispatched_io_error_no_auto_retry:{e}"))?;
            if n == 0 {
                return Err("prompt_dispatched_incomplete_eof_no_auto_retry".to_string());
            }
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let msg: Value =
                serde_json::from_str(trimmed).map_err(|e| format!("invalid_jsonrpc_frame:{e}"))?;
            observer.frame(&msg);
            if self.answer_write_request(io, &msg, &thread_id, &announced, gate)? {
                continue;
            }
            if self.decline_server_request(io, &msg)? {
                continue;
            }

            if let Some(method) = msg.get("method").and_then(Value::as_str) {
                match method {
                    "account/rateLimits/updated" => {
                        io.rate_limit_events.extend(msg.get("params").cloned());
                    }
                    "item/started" | "item/fileChange/patchUpdated" => {
                        let (id, changes) = if method == "item/started" {
                            ("/params/item/id", "/params/item/changes")
                        } else {
                            ("/params/itemId", "/params/changes")
                        };
                        if let Some(id) = msg.pointer(id).and_then(Value::as_str) {
                            if let Some(changes) = msg.pointer(changes) {
                                announced.insert(
                                    id.to_string(),
                                    parse_file_changes(Some(changes)).unwrap_or_default(),
                                );
                            }
                        }
                    }
                    "item/agentMessage/delta" => {
                        if let Some(delta) = msg.pointer("/params/delta").and_then(Value::as_str) {
                            if !delta.is_empty() {
                                let item = msg.pointer("/params/itemId").and_then(Value::as_str);
                                if let Some(item) = item {
                                    if last_message_item.as_deref().is_some_and(|l| l != item) {
                                        on_delta("\n\n");
                                        chunks.push("\n\n".to_string());
                                    }
                                    last_message_item = Some(item.to_string());
                                }
                                on_delta(delta);
                                chunks.push(delta.to_string());
                            }
                        }
                    }
                    "item/usage/delta" | "turn/usage/delta" => {
                        if let Some(u) = parse_usage_value(
                            msg.pointer("/params/usage").or_else(|| msg.get("params")),
                        ) {
                            let acc = streamed_usage.get_or_insert_with(UsageTotals::default);
                            acc.input_tokens = acc.input_tokens.saturating_add(u.input_tokens);
                            acc.output_tokens = acc.output_tokens.saturating_add(u.output_tokens);
                            acc.cache_read_tokens =
                                acc.cache_read_tokens.saturating_add(u.cache_read_tokens);
                            acc.reasoning_tokens =
                                acc.reasoning_tokens.saturating_add(u.reasoning_tokens);
                        }
                    }
                    "thread/tokenUsage/updated" => {
                        let total = parse_usage_value(msg.pointer("/params/tokenUsage/total"));
                        let last = parse_usage_value(msg.pointer("/params/tokenUsage/last"));
                        if let (Some(total), Some(last)) = (total, last) {
                            // RATIONALE: `total` spans the whole Codex thread, so this turn is the growth since its first update.
                            let base = *token_baseline
                                .get_or_insert_with(|| usage_difference(&total, &last));
                            terminal_usage = Some(usage_difference(&total, &base));
                            context_tokens =
                                Some(last.input_tokens.saturating_add(last.output_tokens));
                        }
                        if let Some(w) = msg
                            .pointer("/params/tokenUsage/modelContextWindow")
                            .and_then(Value::as_u64)
                            .filter(|w| *w > 0)
                        {
                            context_window = w;
                        }
                    }
                    "turn/rejected" => {
                        let r = msg
                            .pointer("/params/reason")
                            .or_else(|| msg.pointer("/params/message"))
                            .and_then(Value::as_str)
                            .unwrap_or("turn_rejected")
                            .to_string();
                        terminal_events.push(TurnTerminalEvent::TurnRejected(r));
                    }
                    "turn/aborted" => {
                        let r = msg
                            .pointer("/params/reason")
                            .or_else(|| msg.pointer("/params/message"))
                            .and_then(Value::as_str)
                            .unwrap_or("turn_aborted")
                            .to_string();
                        terminal_events.push(TurnTerminalEvent::TurnAborted(r));
                    }
                    "error" => {
                        if msg.pointer("/params/willRetry").and_then(Value::as_bool) == Some(true) {
                            continue;
                        }
                        let r = msg
                            .pointer("/params/error/message")
                            .or_else(|| msg.pointer("/params/message"))
                            .and_then(Value::as_str)
                            .unwrap_or("protocol_error")
                            .to_string();
                        terminal_events.push(TurnTerminalEvent::ProtocolError(r));
                    }
                    "turn/completed" => {
                        if let Some(m) = msg
                            .pointer("/params/turn/model")
                            .or_else(|| msg.pointer("/params/model"))
                            .and_then(Value::as_str)
                        {
                            reported_model = Some(m.to_string());
                        }
                        if let Some(e) = msg
                            .pointer("/params/turn/effort")
                            .or_else(|| msg.pointer("/params/effort"))
                            .and_then(Value::as_str)
                            .and_then(parse_effort_wire_name)
                        {
                            reported_effort = Some(e);
                        }
                        if let Some(u) = parse_usage_value(
                            msg.pointer("/params/turn/usage")
                                .or_else(|| msg.pointer("/params/usage")),
                        ) {
                            terminal_usage = Some(u);
                        }
                        match msg.pointer("/params/turn/status").and_then(Value::as_str) {
                            Some("failed") => {
                                let r = msg
                                    .pointer("/params/turn/error/message")
                                    .and_then(Value::as_str)
                                    .unwrap_or("codex_turn_failed");
                                terminal_events.push(TurnTerminalEvent::TurnRejected(r.into()));
                            }
                            Some("interrupted") => terminal_events.push(
                                TurnTerminalEvent::TurnAborted("codex_turn_interrupted".into()),
                            ),
                            _ => terminal_events.push(TurnTerminalEvent::TurnCompleted),
                        }
                        break;
                    }
                    _ => {}
                }
            } else if msg.get("id").and_then(Value::as_u64) == Some(turn_req_id) {
                if let Some(err) = msg.get("error") {
                    return Err(format!("codex_turn_error:{err}"));
                }
                if let Some(m) = msg.pointer("/result/turn/model").and_then(Value::as_str) {
                    reported_init_model = Some(m.to_string());
                    if reported_model.is_none() {
                        reported_model = Some(m.to_string());
                    }
                }
            }
        }

        let observed_input_tokens = context_tokens.unwrap_or_else(|| {
            terminal_usage
                .or(streamed_usage)
                .map_or(0, |u| u.input_tokens)
        });
        self.record_context_usage(observed_input_tokens, context_window);
        if should_trigger_codex_compaction(observed_input_tokens, context_window) {
            let compact_id = self.alloc_id();
            let compact_req = json!({
                "jsonrpc": "2.0",
                "id": compact_id,
                "method": "thread/compact/start",
                "params": {
                    "threadId": thread_id
                }
            });
            if write_json_line(&mut io.stdin, &compact_req).is_ok()
                && read_until_id(&mut io.stdout, compact_id, &mut io.rate_limit_events).is_ok()
            {
                self.last_compaction_triggered.store(true, Ordering::SeqCst);
                self.record_context_usage(0, context_window);
            }
        }

        Ok(RawAdapterTurnOutput {
            text_chunks: chunks,
            reported_slot: Some(self.cfg.account_slot.clone()),
            reported_init_model,
            reported_model,
            reported_effort,
            upstream_session_id: thread_id,
            terminal_events,
            streamed_usage,
            terminal_usage,
        })
    }

    fn run_acp_turn(
        &self,
        io: &mut LiveChildIo,
        req: &TurnRequest,
        resume_candidate: Option<String>,
        on_delta: &mut dyn FnMut(&str),
        observer: &mut TurnObserver<'_>,
        gate: &mut WriteGate<'_>,
    ) -> Result<RawAdapterTurnOutput, String> {
        let images = image_blocks_base64(&self.take_turn_images(&req.turn_id))?;
        if !images.is_empty() && !io.accepts_images {
            return Err(UPSTREAM_REFUSES_IMAGES.to_string());
        }
        let mut reported_model = None;
        let mut terminal_events: Vec<TurnTerminalEvent> = Vec::new();
        let mut streamed_usage: Option<UsageTotals> = None;
        let mut terminal_usage: Option<UsageTotals> = None;
        let session_id = if let Some(ref existing) = io.upstream_session_id {
            existing.clone()
        } else {
            let loaded = if let Some(prev_sid) = resume_candidate {
                let load_id = self.alloc_id();
                let params = self.session_params(io, Some(&prev_sid));
                write_json_line(
                    &mut io.stdin,
                    &json!({
                        "jsonrpc": "2.0",
                        "id": load_id,
                        "method": "session/load",
                        "params": params
                    }),
                )?;
                match acp_reply(io, load_id) {
                    Ok(_) => Some(prev_sid),
                    Err(_) => None,
                }
            } else {
                None
            };
            if let Some(sid) = loaded {
                io.upstream_session_id = Some(sid.clone());
                io.loaded_sessions.insert(sid.clone());
                sid
            } else {
                let new_id = self.alloc_id();
                let new_req = json!({
                    "jsonrpc": "2.0",
                    "id": new_id,
                    "method": "session/new",
                    "params": self.session_params(io, None)
                });
                write_json_line(&mut io.stdin, &new_req)?;
                let resp = acp_reply(io, new_id).map_err(blocked_startup)?;
                let sid = resp
                    .pointer("/result/sessionId")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "acp_session_new_missing_id".to_string())?
                    .to_string();
                io.upstream_session_id = Some(sid.clone());
                io.loaded_sessions.insert(sid.clone());
                sid
            }
        };

        let set_id = self.alloc_id();
        write_json_line(
            &mut io.stdin,
            &json!({
                "jsonrpc": "2.0",
                "id": set_id,
                "method": "session/set_model",
                "params": {
                    "sessionId": session_id,
                    "modelId": req.selection.model_id
                }
            }),
        )?;
        let set_resp = acp_reply(io, set_id).map_err(refused_model_switch)?;
        // RATIONALE: a session opens on the vendor's own default model and both vendors answer the switch with an empty result, so the name reported before the switch says nothing about this turn.
        let reported_init_model = set_resp
            .pointer("/result/modelId")
            .or_else(|| set_resp.pointer("/result/currentModelId"))
            .and_then(Value::as_str)
            .map(str::to_string);

        let write_tools = io.write_tools.clone();
        let door = write_tools
            .as_ref()
            .map(|tools| tools.open(self.build_turn_tool_context(gate)));
        let mut tool_use = ToolUse::default();

        let mut prompt_id = self.alloc_id();
        let mut acp_prompt = vec![json!({ "type": "text", "text": req.prompt })];
        for (mime, data) in images {
            acp_prompt.push(json!({ "type": "image", "mimeType": mime, "data": data }));
        }
        write_json_line(
            &mut io.stdin,
            &prompt_message(prompt_id, &session_id, &json!(acp_prompt)),
        )?;

        self.last_turn_refused_changes
            .store(false, Ordering::SeqCst);
        let mut chunks = Vec::new();
        let mut announced: Vec<String> = Vec::new();
        let mut writes = TurnWrites::new(&self.cfg.working_dir);
        let mut context = 0;
        let mut line = String::new();
        loop {
            line.clear();
            let n = io
                .stdout
                .read_line(&mut line)
                .map_err(|e| format!("prompt_dispatched_io_error_no_auto_retry:{e}"))?;
            if n == 0 {
                return Err("prompt_dispatched_incomplete_eof_no_auto_retry".to_string());
            }
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let msg: Value =
                serde_json::from_str(trimmed).map_err(|e| format!("invalid_jsonrpc_frame:{e}"))?;

            if let Some(door) = &door {
                self.note_refused_calls(door, &mut tool_use, observer);
                if self.answer_tool_request(io, &msg, &session_id, gate)? {
                    tool_use.studio = true;
                    continue;
                }
                tool_use.built_in |= own_edit_refused(&msg);
            }
            if self.answer_acp_write(io, &msg, &session_id, &mut writes, gate, observer)? {
                continue;
            }
            observer.frame(&msg);
            announced.extend(acp_model_announced(
                &msg,
                &session_id,
                &req.selection.model_id,
            ));
            if acp_change_was_refused(&msg) {
                self.last_turn_refused_changes.store(true, Ordering::SeqCst);
            }
            if self.decline_server_request(io, &msg)? {
                continue;
            }
            if msg.get("method").and_then(Value::as_str) == Some("session/update") {
                let is_answer = msg
                    .pointer("/params/update/sessionUpdate")
                    .and_then(Value::as_str)
                    .is_none_or(|k| k == "agent_message_chunk");
                if let Some(text) = msg
                    .pointer("/params/update/content/text")
                    .or_else(|| msg.pointer("/params/delta"))
                    .and_then(Value::as_str)
                    .filter(|_| is_answer)
                {
                    if !text.is_empty() {
                        on_delta(text);
                        chunks.push(text.to_string());
                    }
                }
                if let Some(u) = parse_usage_value(msg.pointer("/params/usage")) {
                    add_usage(&mut streamed_usage, &u);
                }
            } else if msg.get("method").and_then(Value::as_str) == Some("error") {
                let r = msg
                    .pointer("/params/message")
                    .and_then(Value::as_str)
                    .unwrap_or("acp_protocol_error")
                    .to_string();
                terminal_events.push(TurnTerminalEvent::ProtocolError(r));
            } else if msg.get("id").and_then(Value::as_u64) == Some(prompt_id) {
                if let Some(err) = msg.get("error") {
                    return Err(format!("acp_prompt_error:{err}"));
                }
                let chosen = &req.selection.model_id;
                let mut reports: Vec<String> = msg
                    .pointer("/result/modelId")
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .into_iter()
                    .chain(acp_model_used(&msg["result"], chosen))
                    .chain(std::mem::take(&mut announced))
                    .chain(reported_model.take())
                    .collect();
                // Security invariant: one report of another model outweighs any number of matching ones.
                reports.sort_by_key(|m| m == chosen);
                reported_model = reports.into_iter().next();
                if let Some(u) = parse_usage_value(msg.pointer("/result/usage")) {
                    add_usage(&mut terminal_usage, &u);
                    context = u.input_tokens;
                }
                let unsaved = door
                    .as_ref()
                    .is_some_and(|d| !d.saved() && !tool_use.studio)
                    && !writes.saved
                    && self.cfg.acp_vendor == Some(AcpVendor::Antigravity);
                let finished = msg.pointer("/result/stopReason").and_then(Value::as_str);
                if unsaved
                    && tool_use.built_in
                    && !tool_use.reminded
                    && *gate.access != TurnAccess::ReadOnly
                    && finished == Some("end_turn")
                    && !gate.stop.is_stopped()
                {
                    tool_use.reminded = true;
                    observer.noted("write-tools-reminder", REMINDER_NOTE);
                    if !chunks.is_empty() {
                        on_delta("\n\n");
                        chunks.push("\n\n".to_string());
                    }
                    prompt_id = self.alloc_id();
                    let reminder = json!([{"type": "text", "text": REMINDER}]);
                    write_json_line(
                        &mut io.stdin,
                        &prompt_message(prompt_id, &session_id, &reminder),
                    )?;
                    continue;
                }
                terminal_events.push(TurnTerminalEvent::TurnCompleted);
                break;
            }
        }

        if let Some(door) = &door {
            self.note_refused_calls(door, &mut tool_use, observer);
        }
        if writes.saved || door.as_ref().is_some_and(TurnDoor::saved) {
            self.last_turn_refused_changes
                .store(false, Ordering::SeqCst);
        }
        if terminal_usage.is_none() {
            context = streamed_usage.map_or(0, |u| u.input_tokens);
        }
        self.record_context_usage(context, self.cfg.context_window_tokens);
        Ok(RawAdapterTurnOutput {
            text_chunks: chunks,
            reported_slot: Some(self.cfg.account_slot.clone()),
            reported_init_model,
            reported_model,
            reported_effort: None,
            upstream_session_id: session_id,
            terminal_events,
            streamed_usage,
            terminal_usage,
        })
    }
    fn run_claude_stream_turn(
        &self,
        io: &mut LiveChildIo,
        req: &TurnRequest,
        resume_candidate: Option<String>,
        on_delta: &mut dyn FnMut(&str),
        observer: &mut TurnObserver<'_>,
        gate: &mut WriteGate<'_>,
    ) -> Result<RawAdapterTurnOutput, String> {
        let resuming = resume_candidate.is_some();
        let session_hint = io.upstream_session_id.clone().or(resume_candidate);
        let mut claude_content = vec![json!({ "type": "text", "text": req.prompt })];
        for (mime, data) in image_blocks_base64(&self.take_turn_images(&req.turn_id))? {
            claude_content.push(json!({ "type": "image", "source": { "type": "base64", "media_type": mime, "data": data } }));
        }
        let mut user_frame = json!({
            "type": "user",
            "message": {
                "role": "user",
                "content": claude_content
            }
        });
        if let Some(ref sid) = session_hint {
            user_frame["session_id"] = json!(sid);
        }
        let no_reply = if resuming {
            UPSTREAM_SESSION_UNAVAILABLE
        } else {
            CLAUDE_EXITED_SILENTLY
        };
        let write_tools = io.write_tools.clone();
        let door = write_tools
            .as_ref()
            .map(|tools| tools.open(self.build_turn_tool_context(gate)));
        let mut tool_use = ToolUse::default();
        self.last_turn_refused_changes
            .store(false, Ordering::SeqCst);

        write_json_line(&mut io.stdin, &user_frame).map_err(|_| no_reply.to_string())?;

        let mut chunks = Vec::new();
        let mut reported_init_model: Option<String> = None;
        let mut reported_model: Option<String> = None;
        let mut terminal_events = Vec::new();
        let mut terminal_usage: Option<UsageTotals> = None;
        let mut resolved_session_id = session_hint.unwrap_or_else(|| req.session_id.clone());
        let mut context_tokens = 0;
        let mut frames_seen = 0u64;
        let mut block = String::new();
        let mut on_text = |text: &str, chunks: &mut Vec<String>, starts_block: bool| {
            if text.is_empty() {
                return;
            }
            if starts_block && !chunks.is_empty() {
                on_delta("\n\n");
                chunks.push("\n\n".to_string());
            }
            on_delta(text);
            chunks.push(text.to_string());
        };
        let asked = req.selection.model_id.as_str();
        let mut line = String::new();
        loop {
            line.clear();
            let n = io
                .stdout
                .read_line(&mut line)
                .map_err(|e| format!("prompt_dispatched_io_error_no_auto_retry:{e}"))?;
            if n == 0 && frames_seen == 0 {
                return Err(no_reply.to_string());
            }
            if n == 0 {
                return Err("prompt_dispatched_incomplete_eof_no_auto_retry".to_string());
            }
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let msg: Value =
                serde_json::from_str(trimmed).map_err(|e| format!("invalid_claude_frame:{e}"))?;
            frames_seen += 1;
            observer.frame(&msg);
            match msg.get("type").and_then(Value::as_str).unwrap_or("") {
                "system" => {
                    if let Some(sid) = msg.get("session_id").and_then(Value::as_str) {
                        resolved_session_id = sid.to_string();
                        io.upstream_session_id = Some(sid.to_string());
                    }
                    if let Some(m) = msg.get("model").and_then(Value::as_str) {
                        reported_init_model = Some(claude_writes::confirmed_model(asked, m));
                    }
                }
                "rate_limit_event" => {
                    io.rate_limit_events.push(msg.clone());
                }
                "control_request" => {
                    self.answer_claude_request(io, &msg, gate)?;
                    if let Some(door) = &door {
                        self.note_refused_calls(door, &mut tool_use, observer);
                    }
                }
                "stream_event" | "content_block_delta" => {
                    if let Some(delta) = msg
                        .pointer("/event/delta/text")
                        .or_else(|| msg.pointer("/delta/text"))
                        .and_then(Value::as_str)
                    {
                        on_text(delta, &mut chunks, block.is_empty());
                        block.push_str(delta);
                    }
                }
                "assistant" => {
                    if let Some(arr) = msg.pointer("/message/content").and_then(Value::as_array) {
                        for item in arr {
                            if let Some(t) = item.get("text").and_then(Value::as_str) {
                                // RATIONALE: a finished block repeats the text that was already streamed, while a reply that was not streamed arrives only here.
                                if block.is_empty() {
                                    on_text(t, &mut chunks, true);
                                }
                                block.clear();
                            }
                        }
                    }
                    if let Some(u) = parse_usage_value(msg.pointer("/message/usage")) {
                        context_tokens = u.input_tokens.saturating_add(u.output_tokens);
                    }
                    if let Some(m) = msg.pointer("/message/model").and_then(Value::as_str) {
                        if m != "<synthetic>" {
                            reported_model = Some(claude_writes::confirmed_model(asked, m));
                        }
                    }
                }
                "error" => {
                    let r = msg
                        .pointer("/error/message")
                        .or_else(|| msg.get("message"))
                        .and_then(Value::as_str)
                        .unwrap_or("claude_protocol_error")
                        .to_string();
                    terminal_events.push(TurnTerminalEvent::ProtocolError(r));
                }
                "result" => {
                    // OS-INVARIANT: Claude Code 2.1 answers a conversation it no longer has with an error result of zero turns, sent before it exits. Nothing was asked of the model yet.
                    if resuming && chunks.is_empty() && conversation_is_gone(&msg) {
                        return Err(UPSTREAM_SESSION_UNAVAILABLE.to_string());
                    }
                    if let Some(sid) = msg.get("session_id").and_then(Value::as_str) {
                        resolved_session_id = sid.to_string();
                        io.upstream_session_id = Some(sid.to_string());
                    }
                    if let Some(m) = msg.get("model").and_then(Value::as_str) {
                        reported_model = Some(claude_writes::confirmed_model(asked, m));
                    }
                    if let Some(u) = parse_usage_value(msg.get("usage")) {
                        terminal_usage = Some(u);
                    }
                    if msg.get("is_error").and_then(Value::as_bool) == Some(true) {
                        let r = msg
                            .get("result")
                            .and_then(Value::as_str)
                            .unwrap_or("claude_result_error")
                            .to_string();
                        terminal_events.push(TurnTerminalEvent::TurnRejected(r));
                    } else {
                        terminal_events.push(TurnTerminalEvent::TurnCompleted);
                    }
                    break;
                }
                _ => {}
            }
        }

        if let Some(door) = &door {
            self.note_refused_calls(door, &mut tool_use, observer);
            if door.saved() {
                self.last_turn_refused_changes
                    .store(false, Ordering::SeqCst);
            }
        }
        if context_tokens == 0 {
            context_tokens = terminal_usage.map_or(0, |u| u.input_tokens);
        }
        self.record_context_usage(context_tokens, self.cfg.context_window_tokens);
        Ok(RawAdapterTurnOutput {
            text_chunks: chunks,
            reported_slot: Some(self.cfg.account_slot.clone()),
            reported_init_model,
            reported_model,
            reported_effort: None,
            upstream_session_id: resolved_session_id,
            terminal_events,
            streamed_usage: None,
            terminal_usage,
        })
    }

    pub fn start_turn_streaming(
        &self,
        req: &TurnRequest,
        on_delta: impl FnMut(&str),
    ) -> Result<RawAdapterTurnOutput, String> {
        self.start_turn_observed(req, on_delta, |_| {})
    }

    pub fn start_turn_observed(
        &self,
        req: &TurnRequest,
        on_delta: impl FnMut(&str),
        on_activity: impl FnMut(&ActivityStep),
    ) -> Result<RawAdapterTurnOutput, String> {
        self.start_turn_with_access(req, &TurnAccess::ReadOnly, on_delta, on_activity, |_| false)
    }

    pub fn start_turn_with_access(
        &self,
        req: &TurnRequest,
        access: &TurnAccess,
        on_delta: impl FnMut(&str),
        on_activity: impl FnMut(&ActivityStep),
        approve: impl FnMut(&WriteProposal) -> bool,
    ) -> Result<RawAdapterTurnOutput, String> {
        let never = Arc::default();
        self.start_turn_stoppable(req, access, &never, on_delta, on_activity, approve)
    }

    // CONCURRENCY: turns of one account share a child, so a stopped turn that is still waiting leaves without touching it.
    fn lock_io_unless_stopped(
        &self,
        stop: &TurnStop,
    ) -> Result<MutexGuard<'_, Option<LiveChildIo>>, String> {
        loop {
            if stop.is_stopped() {
                return Err(TURN_STOPPED.to_string());
            }
            match self.io.try_lock() {
                Ok(guard) => return Ok(guard),
                Err(TryLockError::Poisoned(_)) => return Err("adapter_mutex_poisoned".to_string()),
                Err(TryLockError::WouldBlock) => thread::sleep(Duration::from_millis(10)),
            }
        }
    }

    pub fn start_turn_stoppable(
        &self,
        req: &TurnRequest,
        access: &TurnAccess,
        stop: &Arc<TurnStop>,
        on_delta: impl FnMut(&str),
        on_activity: impl FnMut(&ActivityStep),
        approve: impl FnMut(&WriteProposal) -> bool,
    ) -> Result<RawAdapterTurnOutput, String> {
        let desk = &mut YesOrNo(approve);
        self.start_turn_writing(req, access, stop, on_delta, on_activity, desk)
    }

    pub fn start_turn_writing(
        &self,
        req: &TurnRequest,
        access: &TurnAccess,
        stop: &Arc<TurnStop>,
        mut on_delta: impl FnMut(&str),
        mut on_activity: impl FnMut(&ActivityStep),
        desk: &mut dyn WriteDesk,
    ) -> Result<RawAdapterTurnOutput, String> {
        let mut guard = self.lock_io_unless_stopped(stop)?;
        if let Ok(mut slot) = self.last_context_usage.lock() {
            *slot = None;
        }
        let mut selection = self.pending_session.lock().ok().and_then(|mut p| p.take());
        // OS-INVARIANT: an exited child is dropped before the session is chosen, so the replacement resumes the same conversation.
        if guard
            .as_mut()
            .is_some_and(|io| matches!(io.proc.try_wait(), Ok(Some(_))))
        {
            *guard = None;
        }
        let is_claude = self.cfg.protocol == ProviderProtocol::ClaudeBidirectionalStream;
        let selection_args = if is_claude {
            claude_writes::selection_args(&req.selection.model_id, req.selection.effort)
        } else {
            Vec::new()
        };
        // RATIONALE: Claude takes the model and effort only when it starts, so another choice needs a new process on the same conversation.
        if guard
            .as_ref()
            .is_some_and(|io| io.selection_args != selection_args)
        {
            let current = guard.take().and_then(|io| io.upstream_session_id.clone());
            selection = selection.or(current.map(SessionSelection::Resume));
        }
        let resume = select_upstream_session(&mut guard, selection, self.cfg.protocol);
        let claude_resume = resume.as_deref().filter(|_| is_claude);
        let io = self
            .ensure_started(&mut guard, claude_resume, &selection_args, stop)
            .map_err(|err| stopped_or(stop, err))?;
        let mut observer = TurnObserver {
            tracker: ActivityTracker::new(self.cfg.protocol),
            on_activity: &mut on_activity,
        };
        let obs = &mut observer;
        let mut gate = WriteGate { access, desk, stop };
        let res = match self.cfg.protocol {
            ProviderProtocol::CodexAppServer => {
                self.run_codex_turn(io, req, resume, &mut on_delta, obs, &mut gate)
            }
            ProviderProtocol::AcpOfficial => {
                self.run_acp_turn(io, req, resume, &mut on_delta, obs, &mut gate)
            }
            ProviderProtocol::ClaudeBidirectionalStream => {
                self.run_claude_stream_turn(io, req, resume, &mut on_delta, obs, &mut gate)
            }
            _ => Err("unsupported_stdio_protocol".to_string()),
        };
        observer.finish(res.is_ok());
        // RATIONALE: a failed turn drops its child below, and the turn that hits a limit is the one whose readings matter most.
        if let (Some(io), Ok(mut events)) = (guard.as_mut(), self.reported_limits.lock()) {
            events.append(&mut io.rate_limit_events);
        }
        // CONCURRENCY: a stop can land just as the turn ends, and the next turn must not write to that dying child.
        if stop.is_stopped() {
            stop.keep_conversation(guard.as_ref().and_then(|io| io.upstream_session_id.clone()));
        }
        if res.is_err() || stop.is_stopped() {
            *guard = None;
        } else if let Some(io) = guard.as_mut() {
            io.lease = None;
        }
        res.map_err(|err| stopped_or(stop, err))
    }

    fn answer_write_request(
        &self,
        io: &mut LiveChildIo,
        msg: &Value,
        thread_id: &str,
        announced: &BTreeMap<String, Vec<FileChangeProposal>>,
        gate: &mut WriteGate<'_>,
    ) -> Result<bool, String> {
        if *gate.access != TurnAccess::AskFirst
            && (!matches!(gate.access, TurnAccess::WorkspaceWrite { .. })
                || gate.desk.host_authorizer().is_none())
        {
            return Ok(false);
        }
        let Some(id) = msg.get("id").filter(|v| !v.is_null()) else {
            return Ok(false);
        };
        let Some(proposal) = write_proposal(msg, thread_id, announced) else {
            return Ok(false);
        };
        let approved = gate.desk.approve(&proposal).is_ok();
        if !approved {
            self.control_requests_denied.fetch_add(1, Ordering::SeqCst);
        }
        let decision = if approved { "accept" } else { "decline" };
        let reply = json!({"jsonrpc": "2.0", "id": id, "result": {"decision": decision}});
        write_json_line(&mut io.stdin, &reply)?;
        Ok(true)
    }

    fn build_turn_tool_context(&self, gate: &WriteGate<'_>) -> TurnToolContext {
        let recheck_box = Mutex::new(gate.desk.recheck());
        let recheck: ToolAuthorizer = Arc::new(move |proposal| {
            let guard = recheck_box
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            (*guard)(proposal)
        });
        let authorize = gate
            .desk
            .tool_authorizer()
            .unwrap_or_else(|| Arc::clone(&recheck));
        TurnToolContext {
            root: self.cfg.working_dir.clone(),
            access: gate.access.clone(),
            host_authorize: gate.desk.host_authorizer(),
            host_full: gate.desk.host_full(),
            authorize,
            recheck,
            stop: Arc::clone(gate.stop),
            estop: self.estop.clone(),
            blocked_loopback_ports: gate.desk.blocked_loopback_ports(),
            desktop_task: gate.desk.desktop_task_handler(),
            hyperdive_status: gate.desk.hyperdive_status_handler(),
            hyperdive_stop: gate.desk.hyperdive_stop_handler(),
        }
    }

    fn answer_claude_request(
        &self,
        io: &mut LiveChildIo,
        msg: &Value,
        gate: &mut WriteGate<'_>,
    ) -> Result<(), String> {
        let request = &msg["request"];
        // Security invariant: nothing is written unless this turn may write and Studio agreed to this exact change.
        let verdict = if *gate.access == TurnAccess::ReadOnly {
            Err(claude_writes::READ_ONLY_TURN.to_string())
        } else if claude_writes::is_studio_mcp_tool_request(request) {
            // Authoritative authorization, human approval, recheck, checkpointing, and sandboxed execution
            // run directly inside Studio's MCP `tools/call` handler (avoiding double prompts).
            if io.write_tools.is_some() {
                Ok(())
            } else {
                Err("Studio MCP 工具未挂载。".to_string())
            }
        } else {
            let needs_person = *gate.access == TurnAccess::AskFirst;
            let proposed = claude_writes::write_proposal(request, needs_person);
            proposed.map_err(str::to_string).and_then(|proposal| {
                gate.desk.approve(&proposal)?;
                if claude_writes::write_proposal(request, needs_person).as_ref() != Ok(&proposal) {
                    return Err(claude_writes::CHANGED_WHILE_WAITING.to_string());
                }
                Ok(())
            })
        };
        let response = match verdict {
            Ok(()) => json!({"behavior": "allow", "updatedInput": request["input"]}),
            Err(reason) => {
                self.control_requests_denied.fetch_add(1, Ordering::SeqCst);
                json!({"behavior": "deny", "message": reason})
            }
        };
        write_json_line(
            &mut io.stdin,
            &json!({
                "type": "control_response",
                "response": {
                    "subtype": "success",
                    "request_id": msg.get("request_id"),
                    "response": response
                }
            }),
        )
    }

    fn answer_acp_write(
        &self,
        io: &mut LiveChildIo,
        msg: &Value,
        session_id: &str,
        writes: &mut TurnWrites,
        gate: &mut WriteGate<'_>,
        observer: &mut TurnObserver<'_>,
    ) -> Result<bool, String> {
        let Some(id) = msg.get("id").filter(|v| !v.is_null()) else {
            return Ok(false);
        };
        let params = &msg["params"];
        if !self.cfg.hands_writes_over() || params["sessionId"].as_str() != Some(session_id) {
            return Ok(false);
        }
        let (step, title, verdict, reply) = match msg["method"].as_str() {
            Some("session/request_permission") => {
                let call = &params["toolCall"];
                let Some(mut verdict) = writes.permission(call, gate) else {
                    return Ok(false);
                };
                let once = permission_option(msg, &["allow_once"]);
                if once.is_none() {
                    verdict = verdict.and(Err(claude_writes::NOT_APPROVED.to_string()));
                }
                let answer = once.filter(|_| verdict.is_ok());
                let reply = json!({"result": answer.unwrap_or_else(|| permission_refusal(msg))});
                (&call["toolCallId"], &call["title"], verdict, reply)
            }
            Some("fs/write_text_file") => {
                let verdict = writes.write(params, gate);
                let reply = match &verdict {
                    Ok(()) => json!({"result": {}}),
                    Err(why) => json!({"error": {"code": -32000, "message": why}}),
                };
                (id, &params["path"], verdict, reply)
            }
            _ => return Ok(false),
        };
        if let Err(why) = &verdict {
            self.control_requests_denied.fetch_add(1, Ordering::SeqCst);
            self.last_turn_refused_changes.store(true, Ordering::SeqCst);
            let title = title.as_str().unwrap_or_default();
            observer.declined(&step.to_string(), title, why);
        }
        let mut reply = reply;
        reply["jsonrpc"] = json!("2.0");
        reply["id"] = id.clone();
        write_json_line(&mut io.stdin, &reply)?;
        Ok(true)
    }

    fn session_params(&self, io: &LiveChildIo, resumed: Option<&str>) -> Value {
        let mut params = json!({
            "cwd": self.cfg.working_dir.display().to_string(),
            "mcpServers": []
        });
        if let Some(sid) = resumed {
            params["sessionId"] = json!(sid);
        }
        if let Some(tools) = &io.write_tools {
            params["mcpServers"] = json!([tools.for_session()]);
            if self.cfg.acp_vendor == Some(AcpVendor::Antigravity) {
                params["_meta"] = json!({"antigravity": {"systemPrompt": {"append": TOOL_RULE}}});
            }
        }
        params
    }

    fn note_refused_calls(
        &self,
        door: &TurnDoor<'_>,
        tool_use: &mut ToolUse,
        observer: &mut TurnObserver<'_>,
    ) {
        for proposal in door.completed() {
            tool_use.studio = true;
            tool_use.completed += 1;
            let step = format!("studio-done-{}", tool_use.completed);
            observer.planned(&step, &proposal);
        }
        for refusal in door.refused() {
            tool_use.studio = true;
            tool_use.refused += 1;
            self.last_turn_refused_changes.store(true, Ordering::SeqCst);
            let step = refusal.step;
            let step = step.unwrap_or_else(|| format!("studio-{}", tool_use.refused));
            observer.declined(&step, &refusal.title, &refusal.reason);
        }
    }

    fn answer_tool_request(
        &self,
        io: &mut LiveChildIo,
        msg: &Value,
        session_id: &str,
        gate: &mut WriteGate<'_>,
    ) -> Result<bool, String> {
        let params = &msg["params"];
        let Some(id) = msg.get("id").filter(|v| !v.is_null()) else {
            return Ok(false);
        };
        if msg["method"].as_str() != Some("session/request_permission")
            || params["sessionId"].as_str() != Some(session_id)
        {
            return Ok(false);
        }
        // Security invariant: a request that offers only a standing permission is not one Studio can answer with a single yes, so nobody is asked.
        let Some(go_on) = permission_option(msg, &["allow_once"]) else {
            return Ok(false);
        };
        let call = &params["toolCall"];
        let is_gemini = self.cfg.acp_vendor == Some(AcpVendor::Gemini);
        if !is_studio_permission_call(call, is_gemini) {
            return Ok(false);
        }
        // Security invariant: stopped turns always refuse; Gemini ReadOnly turns (/plan, blind review)
        // refuse at permission time because Gemini omits `name`/`rawInput`; Antigravity `mcp_studio_*`
        // routes to Studio's own MCP `tools/call` handler where ReadOnly returns a localized refusal.
        let answer =
            if gate.stop.is_stopped() || (is_gemini && *gate.access == TurnAccess::ReadOnly) {
                permission_refusal(msg)
            } else {
                go_on
            };
        write_json_line(
            &mut io.stdin,
            &json!({"jsonrpc": "2.0", "id": id, "result": answer}),
        )?;
        Ok(true)
    }

    fn decline_server_request(&self, io: &mut LiveChildIo, msg: &Value) -> Result<bool, String> {
        let Some(reply) = declined(msg) else {
            return Ok(false);
        };
        if reply.get("result").is_some() {
            self.control_requests_denied.fetch_add(1, Ordering::SeqCst);
        }
        write_json_line(&mut io.stdin, &reply)?;
        Ok(true)
    }
}

#[derive(Default)]
struct ToolUse {
    built_in: bool,
    studio: bool,
    reminded: bool,
    completed: usize,
    refused: usize,
}

// RATIONALE: agy also keeps notes of its own with these tools; those succeed, and nobody needs to be reminded of anything.
fn own_edit_refused(msg: &Value) -> bool {
    let asks = &msg["params"]["toolCall"];
    let done = &msg["params"]["update"];
    let edit = |call: &Value| call["kind"].as_str() == Some("edit");
    edit(asks) || edit(done) && done["status"].as_str() == Some("failed")
}

fn add_usage(total: &mut Option<UsageTotals>, more: &UsageTotals) {
    let sum = total.get_or_insert_with(UsageTotals::default);
    sum.input_tokens = sum.input_tokens.saturating_add(more.input_tokens);
    sum.output_tokens = sum.output_tokens.saturating_add(more.output_tokens);
    sum.cache_read_tokens = sum.cache_read_tokens.saturating_add(more.cache_read_tokens);
    sum.reasoning_tokens = sum.reasoning_tokens.saturating_add(more.reasoning_tokens);
}

fn prompt_message(id: u64, session_id: &str, prompt: &Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": "session/prompt",
        "params": {"sessionId": session_id, "prompt": prompt}
    })
}

fn permission_option(msg: &Value, kinds: &[&str]) -> Option<Value> {
    let options = msg.pointer("/params/options")?.as_array()?;
    let chosen = kinds.iter().find_map(|kind| {
        options
            .iter()
            .find(|o| o.get("kind").and_then(Value::as_str) == Some(kind))?
            .get("optionId")
    })?;
    Some(json!({"outcome": {"outcome": "selected", "optionId": chosen}}))
}

fn permission_refusal(msg: &Value) -> Value {
    permission_option(msg, &["reject_once", "reject_always"])
        .unwrap_or_else(|| json!({"outcome": {"outcome": "cancelled"}}))
}

// Security invariant: upstream approval requests are refused because no human approved them.
fn declined(msg: &Value) -> Option<Value> {
    let id = msg.get("id").filter(|v| !v.is_null())?;
    let result = match msg.get("method").and_then(Value::as_str)? {
        "session/request_permission" => permission_refusal(msg),
        "item/commandExecution/requestApproval" | "item/fileChange/requestApproval" => {
            json!({"decision": "decline"})
        }
        _ => {
            return Some(json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": {"code": -32601, "message": "method_not_supported_by_client"}
            }))
        }
    };
    Some(json!({"jsonrpc": "2.0", "id": id, "result": result}))
}

pub(crate) fn ended_in_sandbox_failure(proc: &mut ProcessGroupHandle) -> bool {
    let deadline = std::time::Instant::now() + Duration::from_millis(500);
    loop {
        match proc.reap_exited_group() {
            Ok(Some(status)) => return sandbox_refused_to_start(status),
            Ok(None) if std::time::Instant::now() < deadline => {
                thread::sleep(Duration::from_millis(10));
            }
            _ => return false,
        }
    }
}

fn stopped_or(stop: &TurnStop, err: String) -> String {
    if stop.is_stopped() {
        TURN_STOPPED.to_string()
    } else {
        err
    }
}

// RATIONALE: Gemini lists every model a turn used, small helper models included. A list without the chosen model proves a switch; a mixed list proves neither, so it stays unconfirmed. An "auto" choice has no single right answer.
fn acp_model_used(result: &Value, chosen: &str) -> Option<String> {
    let plain = |m: &str| m.trim_end_matches("-customtools").to_string();
    let used: Vec<String> = result
        .pointer("/_meta/quota/model_usage")?
        .as_array()?
        .iter()
        .filter_map(|m| m["model"].as_str())
        .map(plain)
        .collect();
    if chosen.starts_with("auto") {
        return None;
    }
    let wanted = plain(chosen);
    if used.contains(&wanted) {
        return used
            .iter()
            .all(|m| *m == wanted)
            .then(|| chosen.to_string());
    }
    used.first().cloned()
}

// Security invariant: a refused switch leaves the session on the vendor's own default, so the message is never sent.
fn refused_model_switch(err: String) -> String {
    if err.starts_with("jsonrpc_error:") {
        format!("{ACP_MODEL_SWITCH_REFUSED}:{err}")
    } else {
        err
    }
}

// RATIONALE: agy reports a command that never started as "completed", and no command can start here, so any finished command counts.
fn acp_change_was_refused(msg: &Value) -> bool {
    if msg.get("method").and_then(Value::as_str) == Some("session/request_permission") {
        return true;
    }
    let update = |key: &str| msg["params"]["update"][key].as_str();
    matches!(
        (update("kind"), update("status")),
        (Some("edit" | "delete" | "move"), Some("failed"))
            | (Some("execute"), Some("failed" | "completed"))
    )
}

fn conversation_is_gone(result: &Value) -> bool {
    result["is_error"] == true
        && result["num_turns"] == 0
        && result["errors"].as_array().is_some_and(|errors| {
            errors
                .iter()
                .filter_map(Value::as_str)
                .any(|e| e.starts_with("No conversation found"))
        })
}

fn select_upstream_session(
    guard: &mut Option<LiveChildIo>,
    selection: Option<SessionSelection>,
    protocol: ProviderProtocol,
) -> Option<String> {
    let wanted = match selection? {
        SessionSelection::Fresh => None,
        SessionSelection::Resume(sid) => Some(sid),
    };
    let Some(io) = guard.as_mut() else {
        return wanted;
    };
    if io.upstream_session_id == wanted {
        return None;
    }
    if protocol == ProviderProtocol::ClaudeBidirectionalStream {
        // RATIONALE: one Claude stream-json process serves exactly one conversation.
        *guard = None;
        return wanted;
    }
    io.upstream_session_id = wanted
        .as_ref()
        .filter(|sid| io.loaded_sessions.contains(*sid))
        .cloned();
    if io.upstream_session_id.is_some() {
        None
    } else {
        wanted
    }
}

impl ModelRuntimeAdapter for PersistentStdioModelAdapter {
    fn capabilities(&self) -> ModelCapabilities {
        ModelCapabilities {
            protocol: self.cfg.protocol,
            supports_streaming: true,
            supports_image_input: true,
            supports_interrupt: true,
            supports_resume: true,
            supported_efforts: vec![
                ReasoningEffort::Low,
                ReasoningEffort::Medium,
                ReasoningEffort::High,
                ReasoningEffort::XHigh,
                ReasoningEffort::Max,
                ReasoningEffort::Ultra,
            ],
        }
    }

    fn start_turn(&self, req: &TurnRequest) -> Result<RawAdapterTurnOutput, String> {
        self.start_turn_streaming(req, |_| {})
    }

    fn interrupt(&self, turn_id: &str) -> Result<(), String> {
        let mut guard = self
            .io
            .lock()
            .map_err(|_| "adapter_mutex_poisoned".to_string())?;
        let Some(io) = guard.as_mut() else {
            return Ok(());
        };
        let Some(sid) = io.upstream_session_id.clone() else {
            return Ok(());
        };
        let msg = match self.cfg.protocol {
            ProviderProtocol::CodexAppServer => json!({
                "jsonrpc": "2.0",
                "id": self.alloc_id(),
                "method": "turn/interrupt",
                "params": { "threadId": sid, "turnId": turn_id }
            }),
            ProviderProtocol::ClaudeBidirectionalStream => json!({
                "type": "control_request",
                "request_id": format!("interrupt-{turn_id}"),
                "request": { "subtype": "interrupt" }
            }),
            _ => json!({
                "jsonrpc": "2.0",
                "method": "session/cancel",
                "params": { "sessionId": sid }
            }),
        };
        write_json_line(&mut io.stdin, &msg)
    }

    fn resume_session(&self, upstream_session_id: &str) -> Result<(), String> {
        let mut guard = self
            .io
            .lock()
            .map_err(|_| "adapter_mutex_poisoned".to_string())?;
        let io = self.ensure_started(&mut guard, None, &[], &Arc::default())?;
        io.lease = None;
        io.upstream_session_id = Some(upstream_session_id.to_string());
        Ok(())
    }
}

impl ModelRuntimeAdapter for Arc<PersistentStdioModelAdapter> {
    fn capabilities(&self) -> ModelCapabilities {
        (**self).capabilities()
    }

    fn start_turn(&self, req: &TurnRequest) -> Result<RawAdapterTurnOutput, String> {
        (**self).start_turn(req)
    }

    fn start_turn_streaming(
        &self,
        req: &TurnRequest,
        on_delta: &mut dyn FnMut(&str),
    ) -> Result<RawAdapterTurnOutput, String> {
        (**self).start_turn_streaming(req, on_delta)
    }

    fn interrupt(&self, turn_id: &str) -> Result<(), String> {
        (**self).interrupt(turn_id)
    }

    fn resume_session(&self, upstream_session_id: &str) -> Result<(), String> {
        (**self).resume_session(upstream_session_id)
    }
}

pub fn probe_adapter_summary(inventory: &OfficialCliInventory) -> BTreeMap<String, bool> {
    let mut out = BTreeMap::new();
    out.insert("codex_app_server".to_string(), inventory.codex.available);
    out.insert("antigravity_acp".to_string(), inventory.agy_acp.available);
    out.insert("claude_stream_json".to_string(), inventory.claude.available);
    out.insert("gemini_cli".to_string(), inventory.gemini.available);
    out
}

fn write_json_line(stdin: &mut ChildStdin, payload: &Value) -> Result<(), String> {
    let raw = serde_json::to_string(payload).map_err(|e| format!("serialize_jsonrpc:{e}"))?;
    writeln!(stdin, "{raw}").map_err(|e| format!("write_child_stdin:{e}"))?;
    stdin.flush().map_err(|e| format!("flush_child_stdin:{e}"))
}

fn read_until_id(
    stdout: &mut BufReader<ChildStdout>,
    expected_id: u64,
    rate_limit_sink: &mut Vec<Value>,
) -> Result<Value, String> {
    read_reply(stdout, expected_id, rate_limit_sink, None)
}

// Security invariant: a request that arrives between turns belongs to a turn that is over, so it is refused instead of reaching the next turn's approval.
fn acp_reply(io: &mut LiveChildIo, id: u64) -> Result<Value, String> {
    let late = Some(&mut io.stdin);
    read_reply(&mut io.stdout, id, &mut io.rate_limit_events, late)
}

fn read_reply(
    stdout: &mut BufReader<ChildStdout>,
    expected_id: u64,
    rate_limit_sink: &mut Vec<Value>,
    mut late: Option<&mut ChildStdin>,
) -> Result<Value, String> {
    let mut line = String::new();
    loop {
        line.clear();
        let n = stdout
            .read_line(&mut line)
            .map_err(|e| format!("read_child_stdout:{e}"))?;
        if n == 0 {
            return Err("unexpected_child_eof_before_response".to_string());
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if asks_for_sign_in(trimmed) {
            return Err(ACP_SIGN_IN_NEEDED.to_string());
        }
        let msg: Value =
            serde_json::from_str(trimmed).map_err(|e| format!("invalid_jsonrpc_line:{e}"))?;
        if msg.get("method").and_then(Value::as_str) == Some("account/rateLimits/updated") {
            rate_limit_sink.extend(msg.get("params").cloned());
            continue;
        }
        if let (Some(stdin), Some(refusal)) = (late.as_deref_mut(), declined(&msg)) {
            write_json_line(stdin, &refusal)?;
            continue;
        }
        if msg.get("id").and_then(Value::as_u64) == Some(expected_id) {
            if let Some(err) = msg.get("error") {
                return Err(format!("jsonrpc_error:{err}"));
            }
            return Ok(msg);
        }
    }
}

fn effort_wire_name(effort: ReasoningEffort) -> &'static str {
    match effort {
        ReasoningEffort::Low => "low",
        ReasoningEffort::Medium => "medium",
        ReasoningEffort::High => "high",
        ReasoningEffort::XHigh => "xhigh",
        ReasoningEffort::Max => "max",
        ReasoningEffort::Ultra => "ultra",
    }
}

fn parse_effort_wire_name(raw: &str) -> Option<ReasoningEffort> {
    match raw.to_ascii_lowercase().as_str() {
        "low" => Some(ReasoningEffort::Low),
        "medium" => Some(ReasoningEffort::Medium),
        "high" => Some(ReasoningEffort::High),
        "xhigh" | "extra_high" | "extra-high" => Some(ReasoningEffort::XHigh),
        "max" => Some(ReasoningEffort::Max),
        "ultra" => Some(ReasoningEffort::Ultra),
        _ => None,
    }
}

fn parse_usage_value(val: Option<&Value>) -> Option<UsageTotals> {
    let obj = val?.as_object()?;
    let get_u64 = |keys: &[&str]| -> u64 {
        keys.iter()
            .find_map(|k| obj.get(*k).and_then(Value::as_u64))
            .unwrap_or(0)
    };
    // RATIONALE: Anthropic reports cached input outside `input_tokens`; other vendors include it.
    let anthropic_cached = get_u64(&["cache_read_input_tokens"]);
    let anthropic_written = get_u64(&["cache_creation_input_tokens"]);
    Some(UsageTotals {
        input_tokens: get_u64(&["input_tokens", "inputTokens"])
            .saturating_add(anthropic_cached)
            .saturating_add(anthropic_written),
        output_tokens: get_u64(&["output_tokens", "outputTokens"]),
        cache_read_tokens: get_u64(&["cache_read_tokens", "cacheReadTokens", "cachedInputTokens"])
            .saturating_add(anthropic_cached),
        reasoning_tokens: get_u64(&[
            "reasoning_tokens",
            "reasoningTokens",
            "reasoningOutputTokens",
        ]),
    })
}

fn usage_difference(a: &UsageTotals, b: &UsageTotals) -> UsageTotals {
    UsageTotals {
        input_tokens: a.input_tokens.saturating_sub(b.input_tokens),
        output_tokens: a.output_tokens.saturating_sub(b.output_tokens),
        cache_read_tokens: a.cache_read_tokens.saturating_sub(b.cache_read_tokens),
        reasoning_tokens: a.reasoning_tokens.saturating_sub(b.reasoning_tokens),
    }
}

pub fn executable_exists(path: &Path) -> bool {
    path.is_file()
}
