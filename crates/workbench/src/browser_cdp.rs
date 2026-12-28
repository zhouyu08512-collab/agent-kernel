use serde_json::{json, Value};
use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};
use studio_glacier::estop_controller::DirectEStopController;
use studio_glacier::process_supervisor::ProcessGroupHandle;

const MAX_MESSAGE_BYTES: u64 = 64 * 1024 * 1024;
const MAX_PENDING_EVENTS: usize = 2_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CdpError {
    Spawn(String),
    Closed,
    Timeout(&'static str),
    Protocol(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChromeLaunch {
    pub binary: PathBuf,
    pub profile_dir: PathBuf,
    pub home_dir: PathBuf,
    pub headed: bool,
    pub blocked_port: Option<u16>,
}

impl ChromeLaunch {
    pub fn args(&self) -> Vec<String> {
        let mut args = vec![
            "--remote-debugging-pipe".to_string(),
            format!("--user-data-dir={}", self.profile_dir.display()),
            "--use-mock-keychain".to_string(),
            "--password-store=basic".to_string(),
        ];
        for flag in [
            "--no-first-run",
            "--no-default-browser-check",
            "--disable-sync",
            "--disable-extensions",
            "--disable-background-networking",
            "--disable-component-update",
            "--disable-default-apps",
            "--disable-breakpad",
            "--disable-features=Translate,MediaRouter",
            "--disk-cache-size=33554432",
            "--window-size=1280,800",
        ] {
            args.push(flag.to_string());
        }
        if !self.headed {
            args.push("--headless=new".to_string());
            args.push("--force-device-scale-factor=1".to_string());
            args.push("--hide-scrollbars".to_string());
            args.push("--mute-audio".to_string());
        }
        if let Some(port) = self.blocked_port {
            // Security invariant: a page must never reach the control server, or it could approve its own tickets; the rule matches every hostname because any name may resolve to loopback.
            args.push(format!("--host-resolver-rules=MAP *:{port} ~NOTFOUND"));
        }
        args.push("about:blank".to_string());
        args
    }

    fn command(&self) -> Command {
        // OS-INVARIANT: Chrome reads commands on fd 3 and answers on fd 4; the shell only renames its own stdio and is then replaced, so the pid and process group stay ours.
        let mut cmd = Command::new("/bin/sh");
        cmd.arg("-c")
            .arg("exec \"$@\" 3<&0 4>&1 0</dev/null 1>/dev/null")
            .arg("sh")
            .arg(&self.binary)
            .args(self.args())
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", &self.home_dir)
            .env("CFFIXED_USER_HOME", &self.home_dir)
            .env("LANG", "zh_CN.UTF-8")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        if let Some(tmp) = std::env::var_os("TMPDIR") {
            cmd.env("TMPDIR", tmp);
        }
        cmd
    }
}

pub fn discover_chrome() -> Option<PathBuf> {
    [
        "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
        "/Applications/Chromium.app/Contents/MacOS/Chromium",
    ]
    .into_iter()
    .map(Path::new)
    .find(|p| p.is_file())
    .map(Path::to_path_buf)
}

#[derive(Debug, Default)]
struct Shared {
    replies: Mutex<HashMap<u64, mpsc::Sender<Value>>>,
    events: Mutex<VecDeque<Value>>,
    writer: Mutex<Option<ChildStdin>>,
    next_id: AtomicU64,
    closed: AtomicBool,
    keep_dialogs: AtomicBool,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Shared {
    fn send(&self, method: &str, params: &Value, session: Option<&str>) -> Result<u64, CdpError> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed) + 1;
        self.send_with_id(id, method, params, session)?;
        Ok(id)
    }

    fn send_with_id(
        &self,
        id: u64,
        method: &str,
        params: &Value,
        session: Option<&str>,
    ) -> Result<(), CdpError> {
        let mut msg = json!({"id": id, "method": method, "params": params});
        if let Some(sid) = session {
            msg["sessionId"] = json!(sid);
        }
        let mut raw = msg.to_string().into_bytes();
        raw.push(0);
        let mut writer = lock(&self.writer);
        let pipe = writer.as_mut().ok_or(CdpError::Closed)?;
        pipe.write_all(&raw).map_err(|_| CdpError::Closed)
    }

    fn on_event(&self, msg: Value) {
        if msg["method"] == "Page.javascriptDialogOpening"
            && !self.keep_dialogs.load(Ordering::SeqCst)
        {
            // CONCURRENCY: an open dialog freezes the page, so the reader answers it; waiting for a caller would deadlock the call that raised it.
            let accept = msg["params"]["type"] == "beforeunload";
            let _ = self.send(
                "Page.handleJavaScriptDialog",
                &json!({"accept": accept}),
                msg["sessionId"].as_str(),
            );
        }
        let mut events = lock(&self.events);
        if events.len() == MAX_PENDING_EVENTS {
            events.pop_front();
        }
        events.push_back(msg);
    }

    fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
        lock(&self.replies).clear();
    }
}

fn read_loop(stdout: impl Read, shared: &Shared) {
    let mut reader = BufReader::new(stdout);
    loop {
        let mut raw = Vec::new();
        match reader
            .by_ref()
            .take(MAX_MESSAGE_BYTES)
            .read_until(0, &mut raw)
        {
            Ok(n) if n > 0 && raw.last() == Some(&0) => {}
            _ => break,
        }
        raw.pop();
        let Ok(msg) = serde_json::from_slice::<Value>(&raw) else {
            break;
        };
        match msg["id"].as_u64() {
            Some(id) => {
                if let Some(tx) = lock(&shared.replies).remove(&id) {
                    let _ = tx.send(msg);
                }
            }
            None => shared.on_event(msg),
        }
    }
    shared.close();
}

pub struct CdpPipe {
    shared: Arc<Shared>,
    process: Mutex<ProcessGroupHandle>,
}

impl fmt::Debug for CdpPipe {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CdpPipe")
            .field("closed", &self.is_closed())
            .finish_non_exhaustive()
    }
}

impl CdpPipe {
    pub fn launch(
        launch: &ChromeLaunch,
        estop: Option<Arc<DirectEStopController>>,
    ) -> Result<Self, CdpError> {
        let mut process = ProcessGroupHandle::spawn_command(launch.command(), estop)
            .map_err(|e| CdpError::Spawn(e.to_string()))?;
        let (Some(stdin), Some(stdout)) = (process.take_stdin(), process.take_stdout()) else {
            return Err(CdpError::Spawn("pipe_unavailable".to_string()));
        };
        let shared = Arc::new(Shared {
            writer: Mutex::new(Some(stdin)),
            ..Shared::default()
        });
        let reader = Arc::clone(&shared);
        thread::spawn(move || read_loop(stdout, &reader));
        Ok(Self {
            shared,
            process: Mutex::new(process),
        })
    }

    pub fn pgid(&self) -> u32 {
        lock(&self.process).pgid()
    }

    pub fn is_closed(&self) -> bool {
        self.shared.closed.load(Ordering::SeqCst)
    }

    pub fn leave_dialogs_to_human(&self, keep: bool) {
        self.shared.keep_dialogs.store(keep, Ordering::SeqCst);
    }

    pub fn call(
        &self,
        method: &'static str,
        params: &Value,
        session: Option<&str>,
        timeout: Duration,
    ) -> Result<Value, CdpError> {
        let id = self.shared.next_id.fetch_add(1, Ordering::Relaxed) + 1;
        let (tx, rx) = mpsc::channel();
        lock(&self.shared.replies).insert(id, tx);
        // CONCURRENCY: the slot is registered before this check, so a reader that exits in between either clears it or is seen here.
        if self.is_closed() {
            lock(&self.shared.replies).remove(&id);
            return Err(CdpError::Closed);
        }
        if let Err(err) = self.shared.send_with_id(id, method, params, session) {
            lock(&self.shared.replies).remove(&id);
            return Err(err);
        }
        let mut msg = match rx.recv_timeout(timeout) {
            Ok(msg) => msg,
            Err(mpsc::RecvTimeoutError::Disconnected) => return Err(CdpError::Closed),
            Err(mpsc::RecvTimeoutError::Timeout) => {
                lock(&self.shared.replies).remove(&id);
                return Err(CdpError::Timeout(method));
            }
        };
        if let Some(err) = msg.get("error") {
            let text = err["message"].as_str().unwrap_or("unknown");
            return Err(CdpError::Protocol(format!("{method}: {text}")));
        }
        Ok(msg["result"].take())
    }

    pub fn drain_events(&self) -> Vec<Value> {
        lock(&self.shared.events).drain(..).collect()
    }

    pub fn shutdown(&self, graceful: Duration) -> bool {
        if !graceful.is_zero() && self.shared.send("Browser.close", &json!({}), None).is_ok() {
            let deadline = Instant::now() + graceful;
            while !self.is_closed() && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(20));
            }
        }
        // OS-INVARIANT: Chrome exits by itself once the command pipe closes, which also covers a crash of this process.
        lock(&self.shared.writer).take();
        lock(&self.process).terminate_and_reap(500)
    }
}

impl Drop for CdpPipe {
    fn drop(&mut self) {
        let _ = self.shutdown(Duration::ZERO);
    }
}
