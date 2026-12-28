use crate::account_vault::{ensure_isolated_macos_keychain_unlocked, AccountVendor, LoginMode};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::io::Read;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Condvar, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use studio_glacier::egress_client::scrub_child_env;
use studio_glacier::estop_controller::DirectEStopController;
use studio_glacier::process_supervisor::ProcessGroupHandle;

pub const LOGIN_DEADLINE: Duration = Duration::from_secs(600);
const STATUS_DEADLINE: Duration = Duration::from_secs(20);
const POLL: Duration = Duration::from_millis(50);
const TERMINATE_GRACE_MS: u64 = 500;
const END_WAIT: Duration = Duration::from_secs(5);
const MAX_LINE: usize = 4096;
const MAX_URL: usize = 2048;
const MAX_STATUS_OUTPUT: u64 = 16 * 1024;
const STATUS_DRAIN_WAIT: Duration = Duration::from_millis(200);

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize)]
pub struct LoginStatusDetails {
    pub signed_in: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub account_email: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auth_method: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LoginPhase {
    Starting,
    Waiting,
    Checking,
    Succeeded,
    Failed,
    Cancelled,
    TimedOut,
}

impl LoginPhase {
    pub fn is_live(self) -> bool {
        matches!(self, Self::Starting | Self::Waiting | Self::Checking)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LoginView {
    pub slot_id: String,
    pub vendor: AccountVendor,
    pub mode: LoginMode,
    pub phase: LoginPhase,
    pub reason: Option<&'static str>,
    pub exit_code: Option<i32>,
    pub url: Option<String>,
    pub device_code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub account_email: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auth_method: Option<String>,
    pub started_at_ms: u64,
    pub deadline_ms: u64,
    pub ended_at_ms: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoginRefusal {
    AlreadyRunning,
    AccountClosing,
    EstopEngaged,
    ShuttingDown,
}

impl LoginRefusal {
    pub fn code(self) -> &'static str {
        match self {
            Self::AlreadyRunning => "login_already_running",
            Self::AccountClosing => "account_closing",
            Self::EstopEngaged => "estop_engaged",
            Self::ShuttingDown => "server_shutting_down",
        }
    }
}

// RATIONALE: everything a vendor command needs is copied out of the vault first, so no vendor process ever runs while the vault is locked.
#[derive(Debug, Clone)]
pub struct SlotCommand {
    pub slot_id: String,
    pub vendor: AccountVendor,
    pub executable: PathBuf,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub profile_dir: PathBuf,
    pub keychain_home: Option<PathBuf>,
    pub invocations: Arc<AtomicU64>,
}

impl SlotCommand {
    pub fn spawn(
        &self,
        args: &[String],
        [stdin, stdout, stderr]: [Stdio; 3],
        estop: &Arc<DirectEStopController>,
    ) -> Result<ProcessGroupHandle, &'static str> {
        if estop.is_engaged() {
            return Err("estop_engaged");
        }
        if let Some(home) = &self.keychain_home {
            ensure_isolated_macos_keychain_unlocked(&self.profile_dir, home)
                .map_err(|_| "keychain_unavailable")?;
        }
        let inherited: BTreeMap<String, String> = env::vars().collect();
        let mut command = Command::new(&self.executable);
        command
            .args(args)
            .current_dir(&self.profile_dir)
            .env_clear()
            .envs(scrub_child_env(&inherited))
            .envs(&self.env)
            .stdin(stdin)
            .stdout(stdout)
            .stderr(stderr);
        self.invocations.fetch_add(1, Ordering::SeqCst);
        ProcessGroupHandle::spawn_command(command, Some(Arc::clone(estop)))
            .map_err(|_| "could_not_start")
    }
}

// RATIONALE: whether an account is signed in is answered by the vendor's own exit code; no credential file is opened and no output is read.
pub fn login_status_args(vendor: AccountVendor) -> Option<&'static [&'static str]> {
    match vendor {
        AccountVendor::Codex => Some(&["login", "status"]),
        AccountVendor::Antigravity => Some(&["login", "--status"]),
        AccountVendor::Claude => Some(&["auth", "status"]),
        AccountVendor::Gemini | AccountVendor::CustomApi => None,
    }
}

pub fn launchable_login_modes(vendor: AccountVendor) -> &'static [LoginMode] {
    match vendor {
        AccountVendor::Codex => &[LoginMode::Browser, LoginMode::DeviceCode],
        AccountVendor::Antigravity | AccountVendor::Claude => &[LoginMode::Browser],
        AccountVendor::Gemini | AccountVendor::CustomApi => &[],
    }
}

// Security invariant: only exit code plus strictly whitelisted public non-secret fields (email and auth method) leave this check; every other byte of CLI output is discarded immediately.
pub fn query_login_status(
    command: &SlotCommand,
    estop: &Arc<DirectEStopController>,
) -> Result<LoginStatusDetails, &'static str> {
    let args = login_status_args(command.vendor).ok_or("login_status_unsupported")?;
    let args: Vec<String> = args.iter().map(ToString::to_string).collect();
    let mut process = command.spawn(
        &args,
        [Stdio::null(), Stdio::piped(), Stdio::piped()],
        estop,
    )?;
    let (tx, rx) = mpsc::channel();
    for stream in [
        process
            .take_stdout()
            .map(|s| Box::new(s) as Box<dyn Read + Send>),
        process
            .take_stderr()
            .map(|s| Box::new(s) as Box<dyn Read + Send>),
    ]
    .into_iter()
    .flatten()
    {
        let tx = tx.clone();
        thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = stream.take(MAX_STATUS_OUTPUT).read_to_end(&mut buf);
            let _ = tx.send(String::from_utf8_lossy(&buf).into_owned());
        });
    }
    drop(tx);
    let deadline = Instant::now() + STATUS_DEADLINE;
    let code = loop {
        match process.reap_exited_group() {
            Ok(Some(_)) if estop.is_engaged() => return Err("estop_engaged"),
            Ok(Some(status)) => break status.code(),
            Ok(None) if Instant::now() < deadline => thread::sleep(POLL),
            _ => {
                process.terminate_and_reap(TERMINATE_GRACE_MS);
                return Err("login_status_unclear");
            }
        }
    };
    let mut combined = String::new();
    let drain_until = Instant::now() + STATUS_DRAIN_WAIT;
    while let Some(left) = drain_until.checked_duration_since(Instant::now()) {
        match rx.recv_timeout(left) {
            Ok(part) => {
                if !combined.is_empty() {
                    combined.push('\n');
                }
                combined.push_str(&part);
            }
            Err(_) => break,
        }
    }
    match code {
        Some(0) => {
            let (account_email, auth_method) =
                extract_public_login_identity(command.vendor, &combined);
            Ok(LoginStatusDetails {
                signed_in: true,
                account_email,
                auth_method,
            })
        }
        Some(1) => Ok(LoginStatusDetails {
            signed_in: false,
            account_email: None,
            auth_method: None,
        }),
        _ => Err("login_status_unclear"),
    }
}

pub fn query_signed_in(
    command: &SlotCommand,
    estop: &Arc<DirectEStopController>,
) -> Result<bool, &'static str> {
    query_login_status(command, estop).map(|d| d.signed_in)
}

fn looks_like_secret(raw: &str) -> bool {
    let low = raw.to_ascii_lowercase();
    raw.len() > 100
        || raw.chars().any(|c| c.is_control())
        || low.contains("sk-")
        || low.contains("eyj")
        || low.contains("bearer")
        || low.contains("token")
        || low.contains("secret")
        || low.contains("password")
        || low.contains("api_key")
        || low.contains("apikey")
}

fn valid_public_email(raw: &str) -> Option<String> {
    let s = raw.trim().trim_end_matches(['.', ',', ';', ')']);
    if s.is_empty() || s.len() > 96 || looks_like_secret(s) {
        return None;
    }
    let (local, domain) = s.split_once('@')?;
    if local.is_empty() || domain.is_empty() || !domain.contains('.') || domain.contains('@') {
        return None;
    }
    let ok_char = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '+');
    if local.chars().all(ok_char)
        && domain
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-'))
    {
        Some(s.to_string())
    } else {
        None
    }
}

fn valid_public_method(raw: &str) -> Option<String> {
    let s = raw.trim().trim_end_matches(['.', ')']);
    if s.is_empty() || s.len() > 32 || looks_like_secret(s) {
        return None;
    }
    if s.chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, ' ' | '-' | '_' | '.'))
    {
        Some(s.to_string())
    } else {
        None
    }
}

pub fn extract_public_login_identity(
    vendor: AccountVendor,
    raw_output: &str,
) -> (Option<String>, Option<String>) {
    let clean = without_terminal_codes(raw_output);
    match vendor {
        AccountVendor::Antigravity => {
            for line in clean.lines() {
                let trimmed = line.trim();
                let Some(rest) = trimmed.strip_prefix("Signed in as ") else {
                    continue;
                };
                let (head, tail) = rest
                    .split_once(" (")
                    .map_or((rest, None), |(h, t)| (h, Some(t)));
                let email = valid_public_email(head);
                let method = tail
                    .and_then(|t| t.split(')').next())
                    .and_then(valid_public_method);
                return (email, method);
            }
            (None, None)
        }
        AccountVendor::Codex => {
            let low = clean.to_ascii_lowercase();
            let method = if low.contains("logged in using chatgpt") {
                Some("ChatGPT".to_string())
            } else if low.contains("logged in using an api key") {
                Some("API Key".to_string())
            } else {
                None
            };
            (None, method)
        }
        AccountVendor::Claude => {
            let mut email = None;
            let mut method = None;
            for candidate in std::iter::once(clean.trim()).chain(clean.lines().map(str::trim)) {
                if !candidate.starts_with('{') {
                    continue;
                }
                let Ok(val) = serde_json::from_str::<serde_json::Value>(candidate) else {
                    continue;
                };
                if email.is_none() {
                    email = val
                        .get("email")
                        .or_else(|| val.get("accountEmail"))
                        .and_then(serde_json::Value::as_str)
                        .and_then(valid_public_email);
                }
                if method.is_none() {
                    method = val
                        .get("subscriptionType")
                        .or_else(|| val.get("plan"))
                        .or_else(|| val.get("authMethod"))
                        .and_then(serde_json::Value::as_str)
                        .and_then(valid_public_method);
                }
                if email.is_some() || method.is_some() {
                    break;
                }
            }
            (email, method)
        }
        AccountVendor::Gemini | AccountVendor::CustomApi => (None, None),
    }
}

pub type LoginListener = Arc<dyn Fn(&LoginView) + Send + Sync>;

struct LoginSession {
    view: Mutex<LoginView>,
    ended: Condvar,
    cancel: Mutex<Option<&'static str>>,
}

impl LoginSession {
    fn snapshot(&self) -> LoginView {
        locked(&self.view).clone()
    }

    fn cancel(&self, reason: &'static str) {
        locked(&self.cancel).get_or_insert(reason);
    }

    fn wait_ended(&self, limit: Duration) -> bool {
        let waited = self
            .ended
            .wait_timeout_while(locked(&self.view), limit, |v| v.phase.is_live());
        match waited {
            Ok((view, _)) => !view.phase.is_live(),
            Err(poisoned) => !poisoned.into_inner().0.phase.is_live(),
        }
    }
}

#[derive(Default)]
struct Registry {
    sessions: BTreeMap<String, Arc<LoginSession>>,
    closing: BTreeSet<String>,
    shut: bool,
}

#[derive(Default)]
pub struct OfficialLogins {
    registry: Mutex<Registry>,
}

impl std::fmt::Debug for OfficialLogins {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OfficialLogins").finish_non_exhaustive()
    }
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

impl OfficialLogins {
    pub fn begin(
        &self,
        command: SlotCommand,
        mode: LoginMode,
        limit: Duration,
        estop: Arc<DirectEStopController>,
        listener: LoginListener,
    ) -> Result<LoginView, LoginRefusal> {
        let mut registry = locked(&self.registry);
        if registry.shut {
            return Err(LoginRefusal::ShuttingDown);
        }
        if estop.is_engaged() {
            return Err(LoginRefusal::EstopEngaged);
        }
        if registry.closing.contains(&command.slot_id) {
            return Err(LoginRefusal::AccountClosing);
        }
        let live = |s: &Arc<LoginSession>| s.snapshot().phase.is_live();
        if registry.sessions.get(&command.slot_id).is_some_and(live) {
            return Err(LoginRefusal::AlreadyRunning);
        }
        let started_at_ms = epoch_ms();
        let view = LoginView {
            slot_id: command.slot_id.clone(),
            vendor: command.vendor,
            mode,
            phase: LoginPhase::Starting,
            reason: None,
            exit_code: None,
            url: None,
            device_code: None,
            account_email: None,
            auth_method: None,
            started_at_ms,
            deadline_ms: started_at_ms + limit.as_millis() as u64,
            ended_at_ms: None,
        };
        let session = Arc::new(LoginSession {
            view: Mutex::new(view.clone()),
            ended: Condvar::new(),
            cancel: Mutex::new(None),
        });
        registry
            .sessions
            .insert(command.slot_id.clone(), Arc::clone(&session));
        let run = Run {
            session: Arc::clone(&session),
            command,
            mode,
            deadline: Instant::now() + limit,
            epoch: estop.current_epoch(),
            estop,
            listener,
        };
        let started = thread::Builder::new()
            .name("official-login".to_string())
            .spawn(move || run.drive());
        if started.is_err() {
            finish(&session, Ending::failed("could_not_start"));
        }
        Ok(session.snapshot())
    }

    pub fn views(&self) -> Vec<LoginView> {
        locked(&self.registry)
            .sessions
            .values()
            .map(|s| s.snapshot())
            .collect()
    }

    pub fn view(&self, slot_id: &str) -> Option<LoginView> {
        self.session(slot_id).map(|s| s.snapshot())
    }

    pub fn cancel(&self, slot_id: &str) -> Option<LoginView> {
        let session = self.session(slot_id)?;
        session.cancel("cancelled_by_user");
        session.wait_ended(END_WAIT);
        Some(session.snapshot())
    }

    // CONCURRENCY: while the returned guard lives no sign-in can start for this account, so a vendor process cannot write into a profile that is being deleted.
    pub fn close_account(&self, slot_id: &str) -> Result<ClosedAccount<'_>, LoginRefusal> {
        let session = {
            let mut registry = locked(&self.registry);
            if !registry.closing.insert(slot_id.to_string()) {
                return Err(LoginRefusal::AccountClosing);
            }
            registry.sessions.get(slot_id).cloned()
        };
        let guard = ClosedAccount {
            logins: self,
            slot_id: slot_id.to_string(),
        };
        if let Some(session) = session {
            session.cancel("account_deleted");
            if !session.wait_ended(END_WAIT) {
                return Err(LoginRefusal::AlreadyRunning);
            }
        }
        Ok(guard)
    }

    pub fn forget_ended(&self, slot_id: &str) {
        locked(&self.registry)
            .sessions
            .retain(|slot, session| slot != slot_id || session.snapshot().phase.is_live());
    }

    pub fn shutdown(&self) {
        let sessions: Vec<_> = {
            let mut registry = locked(&self.registry);
            registry.shut = true;
            registry.sessions.values().cloned().collect()
        };
        for session in &sessions {
            session.cancel("server_shutting_down");
        }
        for session in &sessions {
            session.wait_ended(END_WAIT);
        }
    }

    fn session(&self, slot_id: &str) -> Option<Arc<LoginSession>> {
        locked(&self.registry).sessions.get(slot_id).cloned()
    }
}

#[derive(Debug)]
pub struct ClosedAccount<'a> {
    logins: &'a OfficialLogins,
    slot_id: String,
}

impl Drop for ClosedAccount<'_> {
    fn drop(&mut self) {
        locked(&self.logins.registry).closing.remove(&self.slot_id);
    }
}

struct Ending {
    phase: LoginPhase,
    reason: Option<&'static str>,
    exit_code: Option<i32>,
    account_email: Option<String>,
    auth_method: Option<String>,
}

impl Ending {
    fn failed(reason: &'static str) -> Self {
        Self {
            phase: LoginPhase::Failed,
            reason: Some(reason),
            exit_code: None,
            account_email: None,
            auth_method: None,
        }
    }

    fn cancelled(reason: &'static str) -> Self {
        Self {
            phase: LoginPhase::Cancelled,
            reason: Some(reason),
            exit_code: None,
            account_email: None,
            auth_method: None,
        }
    }
}

fn finish(session: &LoginSession, ending: Ending) -> LoginView {
    let mut view = locked(&session.view);
    view.phase = ending.phase;
    view.reason = ending.reason;
    view.exit_code = ending.exit_code;
    view.url = None;
    view.device_code = None;
    view.account_email = ending.account_email;
    view.auth_method = ending.auth_method;
    view.ended_at_ms = Some(epoch_ms());
    session.ended.notify_all();
    view.clone()
}

struct Run {
    session: Arc<LoginSession>,
    command: SlotCommand,
    mode: LoginMode,
    deadline: Instant,
    epoch: u64,
    estop: Arc<DirectEStopController>,
    listener: LoginListener,
}

impl Run {
    fn drive(self) {
        let ending = self.supervise();
        let view = finish(&self.session, ending);
        (self.listener)(&view);
    }

    fn change(&self, edit: impl FnOnce(&mut LoginView)) {
        let view = {
            let mut view = locked(&self.session.view);
            edit(&mut view);
            view.clone()
        };
        (self.listener)(&view);
    }

    fn stop_reason(&self) -> Option<Ending> {
        if self.estop.is_engaged() || self.estop.current_epoch() != self.epoch {
            return Some(Ending::cancelled("estop_engaged"));
        }
        if let Some(reason) = *locked(&self.session.cancel) {
            return Some(Ending::cancelled(reason));
        }
        (Instant::now() >= self.deadline).then_some(Ending {
            phase: LoginPhase::TimedOut,
            reason: None,
            exit_code: None,
            account_email: None,
            auth_method: None,
        })
    }

    fn supervise(&self) -> Ending {
        let spawned = self.command.spawn(
            &self.command.args,
            [Stdio::null(), Stdio::piped(), Stdio::piped()],
            &self.estop,
        );
        let mut process = match spawned {
            Ok(process) => process,
            Err("estop_engaged") => return Ending::cancelled("estop_engaged"),
            Err(reason) => return Ending::failed(reason),
        };
        let (sender, hints) = mpsc::channel();
        let reader = HintReader::new(self.command.vendor, self.mode);
        let streams: [Option<Box<dyn Read + Send>>; 2] = [
            process.take_stdout().map(|s| Box::new(s) as _),
            process.take_stderr().map(|s| Box::new(s) as _),
        ];
        for stream in streams.into_iter().flatten() {
            let (sender, reader) = (sender.clone(), reader.clone());
            thread::spawn(move || drain(stream, reader, &sender));
        }
        self.change(|view| view.phase = LoginPhase::Waiting);
        let status = loop {
            if let Some(ending) = self.stop_reason() {
                process.terminate_and_reap(TERMINATE_GRACE_MS);
                return ending;
            }
            match process.reap_exited_group() {
                Ok(Some(status)) => break status,
                Ok(None) => {}
                Err(_) => {
                    process.terminate_and_reap(TERMINATE_GRACE_MS);
                    return Ending::failed("login_command_lost");
                }
            }
            match hints.recv_timeout(POLL) {
                Ok(Hint::Url(url)) => self.change(|view| {
                    view.url.get_or_insert(url);
                }),
                Ok(Hint::Code(code)) => self.change(|view| {
                    view.device_code.get_or_insert(code);
                }),
                Err(_) => {}
            }
        };
        if let Some(ending) = self.stop_reason() {
            return ending;
        }
        if !status.success() {
            return Ending {
                exit_code: status.code(),
                ..Ending::failed("login_command_failed")
            };
        }
        self.change(|view| {
            view.phase = LoginPhase::Checking;
            view.url = None;
            view.device_code = None;
        });
        match query_login_status(&self.command, &self.estop) {
            Ok(details) if !details.signed_in => Ending::failed("not_signed_in_after_login"),
            Err("estop_engaged") => Ending::cancelled("estop_engaged"),
            Ok(details) => Ending {
                phase: LoginPhase::Succeeded,
                reason: None,
                exit_code: Some(0),
                account_email: details.account_email,
                auth_method: details.auth_method,
            },
            Err(_) => Ending {
                phase: LoginPhase::Succeeded,
                reason: None,
                exit_code: Some(0),
                account_email: None,
                auth_method: None,
            },
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Hint {
    Url(String),
    Code(String),
}

// Security invariant: sign-in output can contain tokens. Only an address on the vendor's own host and a device code leave this reader; every other byte is dropped here and never logged, stored or sent.
#[derive(Debug, Clone)]
pub struct HintReader {
    vendor: AccountVendor,
    wants_code: bool,
    line: Vec<u8>,
    overlong: bool,
}

impl HintReader {
    pub fn new(vendor: AccountVendor, mode: LoginMode) -> Self {
        Self {
            vendor,
            wants_code: mode == LoginMode::DeviceCode,
            line: Vec::new(),
            overlong: false,
        }
    }

    pub fn feed(&mut self, bytes: &[u8]) -> Vec<Hint> {
        let mut found = Vec::new();
        for &byte in bytes {
            if byte == b'\n' || byte == b'\r' {
                self.end_line(&mut found);
            } else if self.line.len() < MAX_LINE {
                self.line.push(byte);
            } else {
                self.overlong = true;
            }
        }
        found
    }

    pub fn end(&mut self) -> Vec<Hint> {
        let mut found = Vec::new();
        self.end_line(&mut found);
        found
    }

    fn end_line(&mut self, found: &mut Vec<Hint>) {
        let raw = std::mem::take(&mut self.line);
        if std::mem::take(&mut self.overlong) {
            return;
        }
        let text = without_terminal_codes(&String::from_utf8_lossy(&raw));
        if self.wants_code && is_device_code(text.trim()) {
            found.push(Hint::Code(text.trim().to_string()));
            return;
        }
        for (at, _) in text.match_indices("https://") {
            let word = text[at..]
                .split(|c: char| !c.is_ascii_graphic() || matches!(c, '"' | '\'' | '<' | '>' | '`'))
                .next()
                .unwrap_or_default()
                .trim_end_matches(['.', ',', ';', ')', ']']);
            if is_vendor_login_url(self.vendor, word) {
                found.push(Hint::Url(word.to_string()));
            }
        }
    }
}

fn drain(mut stream: Box<dyn Read + Send>, mut reader: HintReader, sender: &mpsc::Sender<Hint>) {
    let mut chunk = [0u8; 4096];
    loop {
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                for hint in reader.feed(&chunk[..n]) {
                    let _ = sender.send(hint);
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => break,
        }
    }
    for hint in reader.end() {
        let _ = sender.send(hint);
    }
}

fn without_terminal_codes(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\u{1b}' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('[') => {
                for c in chars.by_ref() {
                    if ('@'..='~').contains(&c) {
                        break;
                    }
                }
            }
            Some(']') => {
                while let Some(c) = chars.next() {
                    if c == '\u{7}' {
                        break;
                    }
                    if c == '\u{1b}' {
                        chars.next_if_eq(&'\\');
                        break;
                    }
                }
            }
            _ => {}
        }
    }
    out
}

fn is_device_code(text: &str) -> bool {
    let part = |p: &str| {
        (4..=5).contains(&p.len())
            && p.bytes()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
    };
    text.split_once('-')
        .is_some_and(|(left, right)| part(left) && part(right))
}

fn login_hosts(vendor: AccountVendor) -> &'static [&'static str] {
    match vendor {
        AccountVendor::Codex => &["auth.openai.com", "chatgpt.com"],
        AccountVendor::Antigravity => &["accounts.google.com", "antigravity.google"],
        AccountVendor::Claude => &[
            "claude.ai",
            "claude.com",
            "platform.claude.com",
            "console.anthropic.com",
        ],
        AccountVendor::Gemini | AccountVendor::CustomApi => &[],
    }
}

const SECRET_PARAMETERS: [&str; 5] = [
    "access_token",
    "refresh_token",
    "id_token",
    "api_key",
    "token",
];

// Security invariant: the host is compared as a whole, so a user name, a port, a backslash or a look-alike suffix in front of the first slash can never match.
pub fn is_vendor_login_url(vendor: AccountVendor, url: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://") else {
        return false;
    };
    let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let host = host.to_ascii_lowercase();
    url.len() <= MAX_URL
        && url.bytes().all(|b| b.is_ascii_graphic())
        && login_hosts(vendor).contains(&host.as_str())
        && !rest
            .split(['?', '#', '&'])
            .skip(1)
            .filter_map(|pair| pair.split('=').next())
            .any(|name| SECRET_PARAMETERS.contains(&name.to_ascii_lowercase().as_str()))
}
