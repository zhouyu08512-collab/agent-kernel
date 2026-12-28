use crate::browser_cdp::{CdpPipe, ChromeLaunch};
use crate::browser_native::{self, NativeShot};
use crate::browser_sandbox::{
    BrowserCapabilityToken, BrowserSandboxError, HandoffReceipt, IsolatedBrowserManager,
};
use crate::browser_session::{
    validate_page_url, BrowserSession, ElementAction, PageError, PageIssue, PageSnapshot, PageState,
};
use crate::browser_visual::{
    base64_decode, base64_encode, crop, decode_png, diff_rgba, encode_png, is_ui_path, RgbaImage,
    VisualDiff, VisualError,
};
use rustix::fs::OFlags;
use serde::Serialize;
use std::collections::{BTreeMap, VecDeque};
use std::fs;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, TryLockError};
use std::thread;
use std::time::{Duration, SystemTime};
use studio_glacier::egress_client::sha256_hex;
use studio_glacier::estop_controller::DirectEStopController;
use studio_glacier::freeze_boundary::generate_owner_token_hex;
use studio_seams::{AriaElementRef, BrowserTokenScope};

const WATCH_INTERVAL: Duration = Duration::from_secs(1);
const MAX_BASELINES: usize = 64;
const BASELINES_DIR: &str = "baselines";
const CHANNEL_TOLERANCE: u8 = 8;
const MAX_ROI_CROPS: usize = 4;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BrowserError {
    Sandbox(BrowserSandboxError),
    Page(PageError),
    Visual(VisualError),
    UnknownToken,
    NoSession,
    SessionExists,
    EstopEngaged,
    ShuttingDown,
    Io(String),
}

impl From<BrowserSandboxError> for BrowserError {
    fn from(err: BrowserSandboxError) -> Self {
        Self::Sandbox(err)
    }
}

impl From<PageError> for BrowserError {
    fn from(err: PageError) -> Self {
        Self::Page(err)
    }
}

impl From<VisualError> for BrowserError {
    fn from(err: VisualError) -> Self {
        Self::Visual(err)
    }
}

#[derive(Debug, Default)]
pub struct BrowserTokenVault {
    tokens: BTreeMap<String, BrowserCapabilityToken>,
}

impl BrowserTokenVault {
    pub fn issue(
        &mut self,
        scope: BrowserTokenScope,
        bound_tab_id: Option<&str>,
    ) -> Result<String, BrowserError> {
        let token_id =
            generate_owner_token_hex().map_err(|_| BrowserError::Io("token_source".to_string()))?;
        self.tokens.insert(
            token_id.clone(),
            BrowserCapabilityToken {
                token_id: token_id.clone(),
                scope,
                bound_tab_id: bound_tab_id.map(str::to_string),
            },
        );
        Ok(token_id)
    }

    pub fn resolve(&self, token_id: &str) -> Result<&BrowserCapabilityToken, BrowserError> {
        self.tokens.get(token_id).ok_or(BrowserError::UnknownToken)
    }

    pub fn revoke(&mut self, scope: BrowserTokenScope) -> usize {
        let before = self.tokens.len();
        self.tokens.retain(|_, t| t.scope != scope);
        before - self.tokens.len()
    }

    pub fn revoke_all(&mut self) {
        self.tokens.clear();
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BrowserTokens {
    pub read_only: Option<String>,
    pub interact: Option<String>,
    pub admin: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BrowserStatus {
    pub available: bool,
    pub active: bool,
    pub busy: bool,
    pub session_id: Option<String>,
    pub owner_scope: Option<String>,
    pub headed: bool,
    pub human_in_control: bool,
    pub can_interact: bool,
    pub last_stop: Option<&'static str>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct VisualVerdict {
    pub level: &'static str,
    pub verdict: &'static str,
    pub reason: &'static str,
    pub page: Option<PageState>,
    pub issues: Vec<PageIssue>,
    pub native_webview: &'static str,
    pub native_png_base64: Option<String>,
    pub diff: Option<VisualDiff>,
    pub roi_png_base64: Vec<String>,
}

#[derive(Debug)]
struct ActiveBrowser {
    session: BrowserSession,
    session_id: String,
    owner_scope: String,
    dir: PathBuf,
}

#[derive(Debug, Default)]
struct ControllerState {
    active: Option<ActiveBrowser>,
    vault: BrowserTokenVault,
    baselines: BTreeMap<String, RgbaImage>,
    baseline_lru: VecDeque<String>,
}

#[derive(Debug)]
pub struct BrowserController {
    root: PathBuf,
    binary: Option<PathBuf>,
    native_helper: Option<PathBuf>,
    estop: Arc<DirectEStopController>,
    system_dialog_open: fn() -> bool,
    blocked_port: Mutex<Option<u16>>,
    state: Mutex<ControllerState>,
    sandbox: Mutex<IsolatedBrowserManager>,
    live: Mutex<Option<Arc<CdpPipe>>>,
    last_stop: Mutex<Option<&'static str>>,
    human_in_control: AtomicBool,
    stopping: AtomicBool,
    seq: AtomicU64,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

pub fn system_password_dialog_open() -> bool {
    // OS-INVARIANT: macOS runs SecurityAgent only while it is asking the person for a password.
    quiet("/usr/bin/pgrep", &["-x", "SecurityAgent"])
}

fn quiet(program: &str, args: &[&str]) -> bool {
    Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

fn sweep_abandoned(root: &Path) {
    for entry in fs::read_dir(root).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(pid) = name.split('-').next().filter(|p| p.parse::<u32>().is_ok()) else {
            continue;
        };
        // RATIONALE: another running Studio may share this directory, so only folders of dead owners are removed.
        if pid != std::process::id().to_string() && !quiet("/bin/kill", &["-0", pid]) {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
}

impl BrowserController {
    pub fn with_environment(
        root: PathBuf,
        estop: Arc<DirectEStopController>,
        binary: Option<PathBuf>,
        system_dialog_open: fn() -> bool,
    ) -> Self {
        Self {
            root,
            sandbox: Mutex::new(IsolatedBrowserManager::new(binary.is_some())),
            binary,
            native_helper: None,
            estop,
            system_dialog_open,
            blocked_port: Mutex::new(None),
            state: Mutex::new(ControllerState::default()),
            live: Mutex::new(None),
            last_stop: Mutex::new(None),
            human_in_control: AtomicBool::new(false),
            stopping: AtomicBool::new(false),
            seq: AtomicU64::new(0),
        }
    }

    pub fn with_native_helper(mut self, helper: Option<PathBuf>) -> Self {
        self.native_helper = helper;
        self
    }

    pub fn block_control_port(&self, port: u16) {
        *lock(&self.blocked_port) = Some(port);
    }

    pub fn status(&self) -> BrowserStatus {
        let mut status = BrowserStatus {
            available: self.binary.is_some(),
            active: lock(&self.live).as_ref().is_some_and(|c| !c.is_closed()),
            busy: false,
            session_id: None,
            owner_scope: None,
            headed: false,
            human_in_control: false,
            can_interact: false,
            last_stop: *lock(&self.last_stop),
        };
        let state = match self.state.try_lock() {
            Ok(state) => state,
            Err(TryLockError::Poisoned(p)) => p.into_inner(),
            Err(TryLockError::WouldBlock) => {
                status.busy = true;
                return status;
            }
        };
        if let Some(active) = state.active.as_ref().filter(|a| !a.session.is_closed()) {
            status.session_id = Some(active.session_id.clone());
            status.owner_scope = Some(active.owner_scope.clone());
            status.headed = active.session.is_headed();
            status.human_in_control = active.session.human_in_control();
            status.can_interact = state
                .vault
                .tokens
                .values()
                .any(|t| t.scope == BrowserTokenScope::OwnTabInteract);
        }
        status
    }

    pub fn process_group(&self) -> Option<u32> {
        lock(&self.live).as_ref().map(|c| c.pgid())
    }

    fn admit(&self) -> Result<(), BrowserError> {
        if self.stopping.load(Ordering::SeqCst) {
            return Err(BrowserError::ShuttingDown);
        }
        if self.estop.is_engaged() {
            return Err(BrowserError::EstopEngaged);
        }
        let dialog = (self.system_dialog_open)();
        lock(&self.sandbox).set_system_dialog_active(dialog);
        if dialog {
            self.kill("system_dialog");
            return Err(BrowserSandboxError::UnexpectedSystemDialogStopWithoutPassword.into());
        }
        Ok(())
    }

    fn stop_reason(&self, otherwise: &'static str) -> &'static str {
        if self.estop.is_engaged() {
            "estop"
        } else {
            otherwise
        }
    }

    fn kill(&self, reason: &'static str) -> bool {
        let live = lock(&self.live).take();
        match live {
            Some(pipe) => {
                *lock(&self.last_stop) = Some(reason);
                pipe.shutdown(Duration::ZERO)
            }
            None => true,
        }
    }

    fn discard(&self, state: &mut ControllerState) {
        self.human_in_control.store(false, Ordering::SeqCst);
        state.vault.revoke_all();
        if let Some(active) = state.active.take() {
            active.session.shutdown();
            lock(&self.sandbox).close_session(&active.session_id);
            let _ = fs::remove_dir_all(&active.dir);
        }
        lock(&self.live).take();
    }

    fn state(&self) -> MutexGuard<'_, ControllerState> {
        let mut state = lock(&self.state);
        if state.active.as_ref().is_some_and(|a| a.session.is_closed()) {
            lock(&self.last_stop).get_or_insert(self.stop_reason("process_exited"));
            self.discard(&mut state);
        }
        state
    }

    fn register_live(&self, pipe: &Arc<CdpPipe>) {
        *lock(&self.live) = Some(Arc::clone(pipe));
        // CONCURRENCY: shutdown sets the flag before it looks for a live process, so one side always sees the other.
        if self.stopping.load(Ordering::SeqCst) {
            pipe.shutdown(Duration::ZERO);
        }
    }

    pub fn launch(
        self: &Arc<Self>,
        url: &str,
        owner_scope: &str,
        allow_interact: bool,
    ) -> Result<(String, BrowserTokens, PageState), BrowserError> {
        let url = validate_page_url(url)?;
        self.admit()?;
        let mut state = self.state();
        if state.active.is_some() {
            return Err(BrowserError::SessionExists);
        }
        let binary = self
            .binary
            .clone()
            .ok_or(BrowserSandboxError::BrowserRuntimeMissing)?;
        let io = |e: std::io::Error| BrowserError::Io(e.to_string());
        fs::create_dir_all(&self.root).map_err(io)?;
        let root = fs::canonicalize(&self.root).map_err(io)?;
        sweep_abandoned(&root);
        let n = self.seq.fetch_add(1, Ordering::Relaxed);
        let session_id = format!("{}-{n}", std::process::id());
        let dir = root.join(&session_id);
        let profile_dir = dir.join("profile");
        lock(&self.sandbox).launch_isolated_session(&session_id, profile_dir.clone(), "pending")?;
        *lock(&self.last_stop) = None;
        let started = fs::create_dir_all(dir.join("home"))
            .map_err(io)
            .and_then(|()| {
                let launch = ChromeLaunch {
                    binary,
                    profile_dir,
                    home_dir: dir.join("home"),
                    headed: false,
                    blocked_port: *lock(&self.blocked_port),
                };
                Ok(BrowserSession::start(
                    launch,
                    Some(Arc::clone(&self.estop)),
                    |pipe| self.register_live(pipe),
                )?)
            });
        let session = match started {
            Ok(session) => session,
            Err(err) => {
                lock(&self.sandbox).close_session(&session_id);
                lock(&self.live).take();
                let _ = fs::remove_dir_all(&dir);
                return Err(err);
            }
        };
        state.active = Some(ActiveBrowser {
            session,
            session_id: session_id.clone(),
            owner_scope: owner_scope.to_string(),
            dir,
        });
        let opened = Self::issue_tokens(&mut state, allow_interact, true).and_then(|tokens| {
            let active = state.active.as_mut().ok_or(BrowserError::NoSession)?;
            Ok((tokens, active.session.navigate(&url)?))
        });
        match opened {
            Ok((tokens, page)) => {
                self.watch();
                Ok((session_id, tokens, page))
            }
            Err(err) => {
                self.discard(&mut state);
                Err(err)
            }
        }
    }

    fn issue_tokens(
        state: &mut ControllerState,
        allow_interact: bool,
        with_admin: bool,
    ) -> Result<BrowserTokens, BrowserError> {
        let tab = state
            .active
            .as_ref()
            .map(|a| a.session.tab_id().to_string())
            .ok_or(BrowserError::NoSession)?;
        Ok(BrowserTokens {
            read_only: Some(state.vault.issue(BrowserTokenScope::ReadOnly, Some(&tab))?),
            interact: if allow_interact {
                Some(
                    state
                        .vault
                        .issue(BrowserTokenScope::OwnTabInteract, Some(&tab))?,
                )
            } else {
                None
            },
            admin: if with_admin {
                Some(state.vault.issue(BrowserTokenScope::AdminControl, None)?)
            } else {
                None
            },
        })
    }

    fn watch(self: &Arc<Self>) {
        let weak = Arc::downgrade(self);
        let Some(pipe) = lock(&self.live).as_ref().map(Arc::downgrade) else {
            return;
        };
        // CONCURRENCY: the watcher holds only weak references, so it can neither keep a browser alive nor outlive one.
        thread::spawn(move || loop {
            thread::sleep(WATCH_INTERVAL);
            let Some(me) = weak.upgrade() else { return };
            let gone = pipe.upgrade().is_none_or(|p| p.is_closed());
            if gone {
                drop(me.state());
                return;
            }
            if (me.system_dialog_open)() {
                // Security invariant: while the human holds control (e.g. Touch ID / Passkey /
                // Keychain login), AI vault tokens are already revoked; do NOT kill the browser
                // underneath the human. `take_back()` re-checks `admit()` before issuing AI tokens.
                if me.human_in_control.load(Ordering::SeqCst) {
                    continue;
                }
                me.kill("system_dialog");
                drop(me.state());
                return;
            }
        });
    }

    fn require_admin(state: &ControllerState, token: &str) -> Result<(), BrowserError> {
        if state.vault.resolve(token)?.scope == BrowserTokenScope::AdminControl {
            Ok(())
        } else {
            Err(BrowserSandboxError::ScopeViolation("admin_control_token_required").into())
        }
    }

    fn require_reader(state: &ControllerState, token: &str) -> Result<(), BrowserError> {
        if state.vault.resolve(token)?.scope == BrowserTokenScope::AdminControl {
            Err(
                BrowserSandboxError::ScopeViolation("admin_control_token_isolated_from_page")
                    .into(),
            )
        } else {
            Ok(())
        }
    }

    fn with_page<T>(
        &self,
        authorize: impl FnOnce(&ControllerState) -> Result<(), BrowserError>,
        run: impl FnOnce(&mut BrowserSession) -> Result<T, BrowserError>,
    ) -> Result<T, BrowserError> {
        self.admit()?;
        let mut state = self.state();
        if state.active.is_none() {
            return Err(BrowserError::NoSession);
        }
        authorize(&state)?;
        let active = state.active.as_mut().ok_or(BrowserError::NoSession)?;
        run(&mut active.session)
    }

    pub fn snapshot(
        &self,
        token: &str,
        with_screenshot: bool,
    ) -> Result<(PageSnapshot, Option<String>), BrowserError> {
        self.with_page(
            |s| Self::require_reader(s, token),
            |page| {
                let snapshot = page.snapshot()?;
                let shot = if with_screenshot {
                    Some(page.screenshot_base64()?)
                } else {
                    None
                };
                Ok((snapshot, shot))
            },
        )
    }

    fn authorize_element(
        &self,
        state: &ControllerState,
        token: &str,
        element: &AriaElementRef,
    ) -> Result<(), BrowserError> {
        let token = state.vault.resolve(token)?;
        Ok(lock(&self.sandbox).interact_aria_ref(token, element)?)
    }

    fn require_interact(&self, state: &ControllerState, token: &str) -> Result<(), BrowserError> {
        let tab = state
            .active
            .as_ref()
            .map_or("", |a| a.session.tab_id())
            .to_string();
        let probe = AriaElementRef {
            ref_id: "@e0".to_string(),
            role: "page".to_string(),
            accessible_name: String::new(),
            tab_id: tab,
        };
        self.authorize_element(state, token, &probe)
    }

    pub fn precheck(
        &self,
        token: &str,
        snapshot_id: &str,
        ref_id: &str,
        action: &ElementAction,
    ) -> Result<AriaElementRef, BrowserError> {
        self.with_page(
            |s| self.require_interact(s, token),
            |page| Ok(page.precheck(snapshot_id, ref_id, action)?),
        )
    }

    pub fn interact(
        &self,
        token: &str,
        snapshot_id: &str,
        ref_id: &str,
        action: &ElementAction,
    ) -> Result<PageState, BrowserError> {
        self.with_page(
            |s| self.require_interact(s, token),
            |page| Ok(page.interact(snapshot_id, ref_id, action)?),
        )
    }

    pub fn check_navigation(&self, token: &str, url: &str) -> Result<String, BrowserError> {
        let url = validate_page_url(url)?;
        self.with_page(|s| self.require_interact(s, token), |_| Ok(url))
    }

    pub fn navigate(&self, token: &str, url: &str) -> Result<PageState, BrowserError> {
        self.with_page(
            |s| self.require_interact(s, token),
            |page| Ok(page.navigate(url)?),
        )
    }

    pub fn check_handed_off(&self, admin_token: &str) -> Result<(), BrowserError> {
        self.admit()?;
        let state = self.state();
        Self::require_admin(&state, admin_token)?;
        match state.active.as_ref() {
            Some(active) if active.session.human_in_control() => Ok(()),
            Some(_) => Err(PageError::InvalidAction("not_handed_off").into()),
            None => Err(BrowserError::NoSession),
        }
    }

    pub fn shrink_to_read_only(&self, admin_token: &str) -> Result<usize, BrowserError> {
        let mut state = self.state();
        Self::require_admin(&state, admin_token)?;
        Ok(state.vault.revoke(BrowserTokenScope::OwnTabInteract))
    }

    pub fn hand_to_human(
        self: &Arc<Self>,
        admin_token: &str,
    ) -> Result<HandoffReceipt, BrowserError> {
        self.admit()?;
        let mut state = self.state();
        let token = state.vault.resolve(admin_token)?.clone();
        let session_id = state
            .active
            .as_ref()
            .ok_or(BrowserError::NoSession)?
            .session_id
            .clone();
        let receipt = lock(&self.sandbox).handoff_headed_to_human(&session_id, "", &token)?;
        // Security invariant: mark human control and revoke all AI tokens BEFORE launching
        // the headed session so `watch()` never kills Touch ID / Keychain login dialogs and
        // the agent holds zero tokens throughout human control.
        state.vault.revoke(BrowserTokenScope::ReadOnly);
        state.vault.revoke(BrowserTokenScope::OwnTabInteract);
        self.human_in_control.store(true, Ordering::SeqCst);
        let active = state.active.as_mut().ok_or(BrowserError::NoSession)?;
        let handed = active
            .session
            .hand_to_human(|pipe| self.register_live(pipe));
        self.human_in_control
            .store(active.session.human_in_control(), Ordering::SeqCst);
        self.watch();
        Ok(HandoffReceipt {
            active_url: handed?,
            ..receipt
        })
    }

    pub fn take_back(
        &self,
        admin_token: &str,
        allow_interact: bool,
    ) -> Result<(BrowserTokens, PageState), BrowserError> {
        self.admit()?;
        let mut state = self.state();
        Self::require_admin(&state, admin_token)?;
        let active = state.active.as_mut().ok_or(BrowserError::NoSession)?;
        let page = active.session.take_back()?;
        self.human_in_control.store(false, Ordering::SeqCst);
        // Security invariant: re-verify `admit()` right before re-issuing AI tokens so a
        // system password dialog or E-Stop appearing during take-back never grants tokens.
        if let Err(err) = self.admit() {
            self.discard(&mut state);
            return Err(err);
        }
        let tokens = Self::issue_tokens(&mut state, allow_interact, false)?;
        Ok((tokens, page))
    }

    fn baselines_dir(&self) -> PathBuf {
        self.root.join(BASELINES_DIR)
    }

    fn baseline_path(&self, key: &str) -> PathBuf {
        self.baselines_dir()
            .join(format!("{}.png", sha256_hex(key.as_bytes())))
    }

    fn touch_lru(state: &mut ControllerState, key: &str) {
        if let Some(pos) = state.baseline_lru.iter().position(|k| k == key) {
            state.baseline_lru.remove(pos);
        }
        state.baseline_lru.push_back(key.to_string());
    }

    fn load_baseline(&self, state: &mut ControllerState, key: &str) -> Option<RgbaImage> {
        if let Some(img) = state.baselines.get(key).cloned() {
            Self::touch_lru(state, key);
            let path = self.baseline_path(key);
            if let Ok(file) = fs::OpenOptions::new()
                .write(true)
                .custom_flags(OFlags::NOFOLLOW.bits() as i32)
                .open(&path)
            {
                let _ = file.set_modified(SystemTime::now());
            }
            return Some(img);
        }
        let path = self.baseline_path(key);
        let meta = fs::symlink_metadata(&path).ok()?;
        if !meta.file_type().is_file() {
            return None;
        }
        let bytes = fs::read(&path).ok()?;
        let img = decode_png(&bytes).ok()?;
        if let Ok(file) = fs::OpenOptions::new()
            .write(true)
            .custom_flags(OFlags::NOFOLLOW.bits() as i32)
            .open(&path)
        {
            let _ = file.set_modified(SystemTime::now());
        }
        Self::touch_lru(state, key);
        state.baselines.insert(key.to_string(), img.clone());
        while state.baseline_lru.len() > MAX_BASELINES {
            if let Some(evicted) = state.baseline_lru.pop_front() {
                state.baselines.remove(&evicted);
            }
        }
        Some(img)
    }

    fn save_baseline(
        &self,
        state: &mut ControllerState,
        key: String,
        image: RgbaImage,
    ) -> Result<(), BrowserError> {
        let dir = self.baselines_dir();
        fs::create_dir_all(&dir).map_err(|e| BrowserError::Io(e.to_string()))?;
        let png = encode_png(&image)?;
        let target = self.baseline_path(&key);
        let tmp = dir.join(format!(
            ".tmp-{}-{}.png",
            std::process::id(),
            self.seq.fetch_add(1, Ordering::Relaxed)
        ));
        let written = (|| -> std::io::Result<()> {
            let mut file = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .custom_flags(OFlags::NOFOLLOW.bits() as i32)
                .open(&tmp)?;
            file.write_all(&png)?;
            file.sync_all()?;
            fs::rename(&tmp, &target)
        })();
        if let Err(err) = written {
            let _ = fs::remove_file(&tmp);
            return Err(BrowserError::Io(err.to_string()));
        }

        Self::touch_lru(state, &key);
        state.baselines.insert(key, image);
        while state.baseline_lru.len() > MAX_BASELINES {
            if let Some(evicted) = state.baseline_lru.pop_front() {
                state.baselines.remove(&evicted);
                let _ = fs::remove_file(self.baseline_path(&evicted));
            }
        }
        // Enforce bounded LRU on disk as well (covering baselines from prior sessions).
        self.prune_disk_baselines(&target);
        Ok(())
    }

    fn prune_disk_baselines(&self, keep: &Path) {
        let Ok(rd) = fs::read_dir(self.baselines_dir()) else {
            return;
        };
        let mut files: Vec<(SystemTime, PathBuf)> = rd
            .flatten()
            .filter_map(|entry| {
                let path = entry.path();
                let name = entry.file_name().to_string_lossy().into_owned();
                if name.starts_with('.') || !name.ends_with(".png") {
                    return None;
                }
                let meta = fs::symlink_metadata(&path).ok()?;
                if !meta.file_type().is_file() {
                    return None;
                }
                let mtime = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
                Some((mtime, path))
            })
            .collect();
        if files.len() <= MAX_BASELINES {
            return;
        }
        files.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        let mut excess = files.len() - MAX_BASELINES;
        for (_, path) in files {
            if excess == 0 {
                break;
            }
            if path == keep {
                continue;
            }
            if fs::remove_file(&path).is_ok() {
                excess -= 1;
            }
        }
    }

    fn native_shot(&self, url: &str) -> NativeShot {
        let port = *lock(&self.blocked_port);
        browser_native::capture(self.native_helper.as_deref(), url, port, &self.estop)
    }

    pub fn verify_visual(
        &self,
        token: &str,
        baseline_key: &str,
        changed_paths: Option<&[String]>,
        set_baseline: bool,
    ) -> Result<VisualVerdict, BrowserError> {
        let mut verdict = VisualVerdict {
            level: "L0",
            verdict: "skipped",
            reason: "no_ui_change",
            page: None,
            issues: Vec::new(),
            native_webview: "not_run",
            native_png_base64: None,
            diff: None,
            roi_png_base64: Vec::new(),
        };
        if changed_paths.is_some_and(|paths| !paths.iter().any(|p| is_ui_path(p))) {
            return Ok(verdict);
        }
        let (page, issues, shot) = self.with_page(
            |s| Self::require_reader(s, token),
            |page| {
                let state = page.page_state()?;
                let issues = page.issues().to_vec();
                Ok((state, issues, page.screenshot_base64()?))
            },
        )?;
        let blank = page.element_count == 0 || (page.text_chars == 0 && page.element_count < 3);
        let url = page.url.clone();
        let key = format!("{baseline_key}\n{url}");
        verdict.level = "L1";
        verdict.issues = issues;
        verdict.page = Some(page);
        if blank {
            verdict.verdict = "fail";
            verdict.reason = "blank_page";
            return Ok(verdict);
        }
        if !verdict.issues.is_empty() {
            verdict.verdict = "fail";
            verdict.reason = "page_errors";
            return Ok(verdict);
        }
        let image = decode_png(&base64_decode(&shot)?)?;
        let native = self.native_shot(&url);
        verdict.native_webview = native.status;
        let failure = native.failure();
        verdict.native_png_base64 = native.png_base64;
        if let Some(reason) = failure {
            verdict.level = "L2";
            verdict.verdict = "fail";
            verdict.reason = reason;
            return Ok(verdict);
        }
        verdict.level = "L3";
        let mut state = lock(&self.state);
        let before = if set_baseline {
            None
        } else {
            self.load_baseline(&mut state, &key)
        };
        let Some(before) = before else {
            self.save_baseline(&mut state, key, image)?;
            // RATIONALE: a first image proves nothing about change, so it is never reported as a pass.
            verdict.verdict = "baseline_saved";
            verdict.reason = "nothing_to_compare_yet";
            return Ok(verdict);
        };
        let diff = diff_rgba(&before, &image, CHANNEL_TOLERANCE);
        (verdict.verdict, verdict.reason) = if diff.size_changed {
            ("changed", "size_changed")
        } else if diff.changed_pixels == 0 {
            ("pass", "identical")
        } else {
            ("changed", "pixels_changed")
        };
        for roi in diff.rois.iter().take(MAX_ROI_CROPS) {
            if let Ok(part) = crop(&image, *roi) {
                verdict
                    .roi_png_base64
                    .push(base64_encode(&encode_png(&part)?));
            }
        }
        verdict.diff = Some(diff);
        Ok(verdict)
    }

    pub fn close(&self) -> bool {
        // CONCURRENCY: the process is killed before the state lock is taken, so a call that is still waiting on the page cannot delay closing.
        let clean = self.kill(self.stop_reason("closed"));
        let mut state = lock(&self.state);
        self.discard(&mut state);
        clean && lock(&self.sandbox).assert_clean_shutdown().is_ok()
    }

    pub fn shutdown(&self) -> bool {
        self.stopping.store(true, Ordering::SeqCst);
        self.close()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn tmp_dir(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!("sn-bc-{tag}-{}-{nanos}", std::process::id()))
    }

    fn tiny_img(r: u8) -> RgbaImage {
        RgbaImage {
            width: 2,
            height: 2,
            pixels: [r, 10, 20, 255].repeat(4),
        }
    }

    #[test]
    fn baselines_persist_under_root_with_bounded_lru_max_64() {
        let root = tmp_dir("lru64");
        let estop = Arc::new(DirectEStopController::new(0));
        let ctl =
            BrowserController::with_environment(root.clone(), Arc::clone(&estop), None, || false);

        {
            let mut st = lock(&ctl.state);
            for i in 0..70u8 {
                ctl.save_baseline(
                    &mut st,
                    format!("ws\nhttp://127.0.0.1:5173/p{i}"),
                    tiny_img(i),
                )
                .expect("save baseline");
            }
            // Touch key 6 (the oldest remaining after 0..5 evicted) so it becomes MRU.
            let loaded = ctl
                .load_baseline(&mut st, "ws\nhttp://127.0.0.1:5173/p6")
                .expect("p6 still present");
            assert_eq!(loaded.pixels[0], 6);

            // Adding one more evicts p7 (now LRU), NOT p6!
            ctl.save_baseline(
                &mut st,
                "ws\nhttp://127.0.0.1:5173/p70".to_string(),
                tiny_img(70),
            )
            .expect("save p70");
        }

        let png_count = fs::read_dir(root.join(BASELINES_DIR))
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().ends_with(".png"))
            .count();
        assert_eq!(png_count, MAX_BASELINES);
        assert!(ctl.baseline_path("ws\nhttp://127.0.0.1:5173/p6").is_file());
        assert!(!ctl.baseline_path("ws\nhttp://127.0.0.1:5173/p0").exists());
        assert!(!ctl.baseline_path("ws\nhttp://127.0.0.1:5173/p7").exists());

        // A fresh controller pointing at the same root reloads persisted baselines from disk.
        let ctl2 = BrowserController::with_environment(root.clone(), estop, None, || false);
        let reloaded = {
            let mut st = lock(&ctl2.state);
            ctl2.load_baseline(&mut st, "ws\nhttp://127.0.0.1:5173/p70")
                .expect("reloaded from disk")
        };
        assert_eq!(reloaded.pixels[0], 70);

        let _ = fs::remove_dir_all(&root);
    }
}
