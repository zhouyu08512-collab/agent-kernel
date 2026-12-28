use crate::http_frame;
use crate::proc_tree::{self, ProcInfo, ReapReport};
use crate::redact::redact_line;
use crate::restart_policy::{Decision, RestartPolicy};
use crate::rotating_log::RotatingLog;
use serde_json::Value;
use std::fs::File;
use std::io::{BufRead, BufReader, Read};
use std::net::TcpListener;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(20);
pub const QUIT_BUDGET: Duration = Duration::from_millis(1800);
const POLL: Duration = Duration::from_millis(400);
const TREE_REFRESH: Duration = Duration::from_secs(2);

#[derive(Debug, Clone)]
pub struct ServerSpec {
    pub bin: PathBuf,
    pub workspace: PathBuf,
    pub web_dir: Option<PathBuf>,
    pub hyperdive_bin: Option<PathBuf>,
    pub data_dir: Option<PathBuf>,
    pub log_dir: PathBuf,
    pub bundle_contents: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Handshake {
    pub url: String,
    pub token: String,
    pub pid: u32,
    pub instance: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SupEvent {
    Ready(Handshake),
    Crashed {
        code: Option<i32>,
        signal: Option<i32>,
    },
    Restarting {
        delay_ms: u64,
        attempt: usize,
    },
    GaveUp {
        reason: String,
    },
    StartFailed {
        reason: String,
    },
}

// Security invariant: shell events are logged from this fixed description, which never includes the token or nonce.
pub fn describe(e: &SupEvent) -> String {
    match e {
        SupEvent::Ready(h) => format!("server_ready pid={} url={}", h.pid, h.url),
        SupEvent::Crashed { code, signal } => {
            format!("server_exited code={code:?} signal={signal:?}")
        }
        SupEvent::Restarting { delay_ms, attempt } => {
            format!("server_restarting attempt={attempt} delay_ms={delay_ms}")
        }
        SupEvent::GaveUp { reason } => format!("server_gave_up reason={reason}"),
        SupEvent::StartFailed { reason } => format!("server_start_failed reason={reason}"),
    }
}

pub fn random_hex(bytes: usize) -> String {
    let mut buf = vec![0u8; bytes];
    if File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut buf))
        .is_err()
    {
        let t = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        return format!("{:032x}{:08x}", t, std::process::id());
    }
    buf.iter().map(|b| format!("{b:02x}")).collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadyLine {
    pub url: String,
    pub token: String,
    pub instance: Option<String>,
    pub pid: Option<u32>,
}

pub fn parse_ready_line(line: &str) -> Option<ReadyLine> {
    let json_part = line.trim().strip_prefix("STUDIO_SERVER_READY=")?;
    let v: Value = serde_json::from_str(json_part).ok()?;
    let url = v.get("url")?.as_str()?.to_string();
    let token = v.get("token")?.as_str()?.to_string();
    if !url.starts_with("http://127.0.0.1:") || token.len() < 16 {
        return None;
    }
    Some(ReadyLine {
        url,
        token,
        instance: v
            .get("instance")
            .and_then(Value::as_str)
            .map(str::to_string),
        pid: v.get("pid").and_then(Value::as_u64).map(|p| p as u32),
    })
}

// Security invariant: a server is adopted only if both its READY line and a live /api/shell/identity answer carry the nonce this shell generated and the pid of the child it spawned; anything else is refused and that child is reaped, so the shell never borrows another instance.
pub fn verify_identity(
    ready: &ReadyLine,
    nonce: &str,
    child_pid: u32,
) -> Result<Handshake, String> {
    if ready.instance.as_deref() != Some(nonce) {
        return Err("identity_nonce_mismatch".into());
    }
    if ready.pid != Some(child_pid) {
        return Err("identity_pid_mismatch".into());
    }
    let resp = http_frame::request(&ready.url, "GET", "/api/shell/identity", &ready.token, None)
        .map_err(str::to_string)?;
    if resp.status != 200 {
        return Err(format!("identity_http_{}", resp.status));
    }
    let v: Value =
        serde_json::from_slice(&resp.body).map_err(|_| "identity_body_unreadable".to_string())?;
    if v["instance"].as_str() != Some(nonce) {
        return Err("identity_live_nonce_mismatch".into());
    }
    if v["pid"].as_u64() != Some(child_pid as u64) {
        return Err("identity_live_pid_mismatch".into());
    }
    Ok(Handshake {
        url: ready.url.clone(),
        token: ready.token.clone(),
        pid: child_pid,
        instance: nonce.to_string(),
    })
}

#[derive(Debug)]
pub struct OwnedChild {
    child: Child,
    pub pid: u32,
    reaped: bool,
}

impl OwnedChild {
    pub fn is_reaped(&self) -> bool {
        self.reaped
    }

    // OS-INVARIANT: once waited on, the pid may be recycled, so the reaped flag is set at the same moment and no signal path consults this pid again.
    pub fn reap(&mut self) -> Option<ExitStatus> {
        if self.reaped {
            return None;
        }
        let st = self.child.wait().ok();
        self.reaped = true;
        st
    }
}

// RATIONALE: `ps -o stat=` reads state without waiting, so a dead server stays a zombie (its pid reserved) until the shell has swept its descendants.
pub fn exited_unreaped(pid: u32) -> bool {
    let out = Command::new("/bin/ps")
        .args(["-o", "stat=", "-p", &pid.to_string()])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output();
    match out {
        Ok(o) => {
            let s = String::from_utf8_lossy(&o.stdout).trim().to_string();
            s.is_empty() || s.starts_with('Z')
        }
        Err(_) => false,
    }
}

type Log = Arc<Mutex<Option<RotatingLog>>>;

fn log_line(log: &Log, secrets: &Arc<Mutex<Vec<String>>>, stream: &str, line: &str) {
    let s = secrets.lock().map(|v| v.clone()).unwrap_or_default();
    let clean = redact_line(line.trim_end(), &s);
    if let Ok(mut g) = log.lock() {
        if let Some(l) = g.as_mut() {
            let ts = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis())
                .unwrap_or(0);
            let _ = l.write_line(&format!("{ts} {stream} {clean}"));
        }
    }
}

fn port_file(spec: &ServerSpec) -> PathBuf {
    spec.log_dir.with_file_name("server.port")
}

// RATIONALE: the web view keys saved preferences by origin, so a random port would forget language, layout and send key on every launch; the last port is reused only while it is free.
pub fn preferred_port(file: &Path) -> u16 {
    std::fs::read_to_string(file)
        .ok()
        .and_then(|s| s.trim().parse::<u16>().ok())
        .filter(|p| *p >= 1024 && TcpListener::bind(("127.0.0.1", *p)).is_ok())
        .unwrap_or(0)
}

fn remember_port(file: &Path, url: &str) {
    if let Some(port) = url.rsplit(':').next().and_then(|p| p.parse::<u16>().ok()) {
        let _ = std::fs::write(file, port.to_string());
    }
}

pub fn spawn_server(spec: &ServerSpec, log: &Log) -> Result<(OwnedChild, Handshake), String> {
    let file = port_file(spec);
    let port = preferred_port(&file);
    let started = match spawn_on_port(spec, log, port) {
        Err(e) if port != 0 && e == "studio_server_exited_before_ready" => {
            spawn_on_port(spec, log, 0)
        }
        other => other,
    }?;
    remember_port(&file, &started.1.url);
    Ok(started)
}

fn spawn_on_port(
    spec: &ServerSpec,
    log: &Log,
    port: u16,
) -> Result<(OwnedChild, Handshake), String> {
    let nonce = random_hex(16);
    let secrets = Arc::new(Mutex::new(vec![nonce.clone()]));
    let mut cmd = Command::new(&spec.bin);
    cmd.arg("--port")
        .arg(port.to_string())
        .arg("--workspace")
        .arg(&spec.workspace);
    cmd.arg("--instance-nonce")
        .arg(&nonce)
        .arg("--parent-pid")
        .arg(std::process::id().to_string());
    if let Some(d) = &spec.web_dir {
        cmd.arg("--web-dir").arg(d);
    }
    if let Some(h) = &spec.hyperdive_bin {
        cmd.arg("--hyperdive-bin").arg(h);
    }
    if let Some(d) = &spec.data_dir {
        cmd.arg("--data-dir").arg(d);
    }
    // OS-INVARIANT: the server leads its own process group, so its group can be swept without touching the shell or the terminal that launched it.
    cmd.process_group(0)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("spawn_studio_server_failed:{}", e.kind()))?;
    let pid = child.id();
    let stdout = child.stdout.take().ok_or("studio_server_missing_stdout")?;
    let stderr = child.stderr.take().ok_or("studio_server_missing_stderr")?;
    let (tx, rx) = mpsc::channel::<ReadyLine>();
    {
        let log = log.clone();
        let secrets = secrets.clone();
        std::thread::Builder::new()
            .name("server-stdout".into())
            .spawn(move || {
                let mut sent = false;
                for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                    if !sent {
                        if let Some(r) = parse_ready_line(&line) {
                            if let Ok(mut s) = secrets.lock() {
                                s.push(r.token.clone());
                            }
                            sent = tx.send(r).is_ok();
                        }
                    }
                    log_line(&log, &secrets, "out", &line);
                }
            })
            .map_err(|_| "spawn_reader_failed")?;
    }
    {
        let log = log.clone();
        let secrets = secrets.clone();
        std::thread::Builder::new()
            .name("server-stderr".into())
            .spawn(move || {
                for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                    log_line(&log, &secrets, "err", &line);
                }
            })
            .map_err(|_| "spawn_reader_failed")?;
    }
    let mut owned = OwnedChild {
        child,
        pid,
        reaped: false,
    };
    let deadline = Instant::now() + HANDSHAKE_TIMEOUT;
    let ready = loop {
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(r) => break Ok(r),
            Err(mpsc::RecvTimeoutError::Timeout)
                if Instant::now() < deadline && !exited_unreaped(pid) =>
            {
                continue
            }
            Err(mpsc::RecvTimeoutError::Timeout) if Instant::now() < deadline => {
                break Err("studio_server_exited_before_ready".to_string())
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                break Err("studio_server_handshake_timeout".to_string())
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                break Err("studio_server_exited_before_ready".to_string())
            }
        }
    };
    let verified = ready.and_then(|r| verify_identity(&r, &nonce, pid));
    match verified {
        Ok(h) => Ok((owned, h)),
        Err(e) => {
            proc_tree::reap_tree(pid, false, Vec::new(), QUIT_BUDGET);
            owned.reap();
            Err(e)
        }
    }
}

struct Inner {
    child: Option<OwnedChild>,
    known_tree: Vec<ProcInfo>,
    policy: RestartPolicy,
    stopping: bool,
    gave_up: bool,
    generation: u64,
}

#[derive(Clone)]
pub struct Supervisor {
    spec: Arc<ServerSpec>,
    inner: Arc<Mutex<Inner>>,
    log: Log,
    events: Arc<dyn Fn(SupEvent) + Send + Sync>,
}

impl Supervisor {
    pub fn new(spec: ServerSpec, events: impl Fn(SupEvent) + Send + Sync + 'static) -> Self {
        let log = Arc::new(Mutex::new(RotatingLog::open(&spec.log_dir).ok()));
        Self {
            spec: Arc::new(spec),
            inner: Arc::new(Mutex::new(Inner {
                child: None,
                known_tree: Vec::new(),
                policy: RestartPolicy::default(),
                stopping: false,
                gave_up: false,
                generation: 0,
            })),
            log,
            events: Arc::new(events),
        }
    }

    pub fn log_path(&self) -> Option<PathBuf> {
        self.log
            .lock()
            .ok()
            .and_then(|g| g.as_ref().map(|l| l.path().to_path_buf()))
    }

    pub fn current_pid(&self) -> Option<u32> {
        self.inner
            .lock()
            .ok()
            .and_then(|g| g.child.as_ref().map(|c| c.pid))
    }

    fn emit(&self, e: SupEvent) {
        log_line(
            &self.log,
            &Arc::new(Mutex::new(Vec::new())),
            "shell",
            &describe(&e),
        );
        (self.events)(e);
    }

    // RATIONALE: starting is synchronous for the first launch so the window opens on a verified server; later restarts run on the monitor thread.
    pub fn start(&self) -> Result<Handshake, String> {
        let (child, hs) = spawn_server(&self.spec, &self.log)?;
        let gen = {
            let mut g = self.inner.lock().map_err(|_| "supervisor_poisoned")?;
            g.child = Some(child);
            g.generation += 1;
            g.gave_up = false;
            g.generation
        };
        self.spawn_monitor(gen);
        Ok(hs)
    }

    fn spawn_monitor(&self, gen: u64) {
        let me = self.clone();
        let _ = std::thread::Builder::new()
            .name("server-monitor".into())
            .spawn(move || me.monitor(gen));
    }

    fn monitor(&self, gen: u64) {
        let mut last_tree = Instant::now() - TREE_REFRESH;
        loop {
            std::thread::sleep(POLL);
            let pid = {
                let Ok(g) = self.inner.lock() else { return };
                if g.stopping || g.generation != gen {
                    return;
                }
                match g.child.as_ref() {
                    Some(c) if !c.is_reaped() => c.pid,
                    _ => return,
                }
            };
            if last_tree.elapsed() >= TREE_REFRESH {
                let snap = proc_tree::snapshot();
                let tree = proc_tree::descendants(&snap, pid);
                if let Ok(mut g) = self.inner.lock() {
                    g.known_tree = tree;
                }
                last_tree = Instant::now();
            }
            if exited_unreaped(pid) {
                self.handle_crash(gen);
                return;
            }
        }
    }

    // Security invariant: a crash only respawns the server; no request, task or desktop action is resent, so recovery can never replay work.
    fn handle_crash(&self, gen: u64) {
        let (mut child, known) = {
            let Ok(mut g) = self.inner.lock() else { return };
            if g.stopping || g.generation != gen {
                return;
            }
            let Some(c) = g.child.take() else { return };
            (c, std::mem::take(&mut g.known_tree))
        };
        proc_tree::reap_tree(child.pid, false, known, QUIT_BUDGET);
        let st = child.reap();
        use std::os::unix::process::ExitStatusExt;
        self.emit(SupEvent::Crashed {
            code: st.and_then(|s| s.code()),
            signal: st.and_then(|s| s.signal()),
        });
        self.restart_loop(gen);
    }

    fn restart_loop(&self, gen: u64) {
        loop {
            let decision = {
                let Ok(mut g) = self.inner.lock() else { return };
                if g.stopping || g.generation != gen {
                    return;
                }
                g.policy.on_crash(Instant::now())
            };
            match decision {
                Decision::GiveUp => {
                    if let Ok(mut g) = self.inner.lock() {
                        g.gave_up = true;
                    }
                    self.emit(SupEvent::GaveUp {
                        reason: "restart_limit_reached".into(),
                    });
                    return;
                }
                Decision::RestartAfter(d) => {
                    let attempt = self.inner.lock().map(|g| g.policy.used()).unwrap_or(0);
                    self.emit(SupEvent::Restarting {
                        delay_ms: d.as_millis() as u64,
                        attempt,
                    });
                    std::thread::sleep(d);
                    if self.inner.lock().map(|g| g.stopping).unwrap_or(true) {
                        return;
                    }
                    match spawn_server(&self.spec, &self.log) {
                        Ok((child, hs)) => {
                            let new_gen = {
                                let Ok(mut g) = self.inner.lock() else { return };
                                if g.stopping {
                                    drop(g);
                                    let mut c = child;
                                    proc_tree::reap_tree(c.pid, false, Vec::new(), QUIT_BUDGET);
                                    c.reap();
                                    return;
                                }
                                g.child = Some(child);
                                g.generation += 1;
                                g.generation
                            };
                            self.emit(SupEvent::Ready(hs));
                            self.spawn_monitor(new_gen);
                            return;
                        }
                        Err(reason) => self.emit(SupEvent::StartFailed { reason }),
                    }
                }
            }
        }
    }

    // RATIONALE: retry is a human action after the automatic budget ran out; it resets the budget and starts one fresh server.
    pub fn retry(&self) {
        let ok = self.inner.lock().map(|mut g| {
            let can = g.gave_up && !g.stopping && g.child.is_none();
            if can {
                g.policy.reset();
                g.gave_up = false;
            }
            can
        });
        if !ok.unwrap_or(false) {
            return;
        }
        let me = self.clone();
        let _ = std::thread::Builder::new()
            .name("server-retry".into())
            .spawn(move || match spawn_server(&me.spec, &me.log) {
                Ok((child, hs)) => {
                    let gen = {
                        let Ok(mut g) = me.inner.lock() else { return };
                        g.child = Some(child);
                        g.generation += 1;
                        g.generation
                    };
                    me.emit(SupEvent::Ready(hs));
                    me.spawn_monitor(gen);
                }
                Err(reason) => {
                    if let Ok(mut g) = me.inner.lock() {
                        g.gave_up = true;
                    }
                    me.emit(SupEvent::GaveUp { reason });
                }
            });
    }

    // OS-INVARIANT: quitting sweeps the server, everything it spawned (seen live or remembered from the last snapshot) and, inside a .app, any helper from this bundle, within the quit budget.
    pub fn shutdown(&self) -> ReapReport {
        let (child, known) = {
            let Ok(mut g) = self.inner.lock() else {
                return ReapReport::default();
            };
            g.stopping = true;
            (g.child.take(), std::mem::take(&mut g.known_tree))
        };
        let mut extra = known;
        if let Some(b) = &self.spec.bundle_contents {
            extra.extend(proc_tree::bundle_members(
                &proc_tree::snapshot(),
                b,
                std::process::id(),
            ));
        }
        match child {
            Some(mut c) => {
                let r = proc_tree::reap_tree(c.pid, c.is_reaped(), extra, QUIT_BUDGET);
                c.reap();
                r
            }
            None => proc_tree::reap_tree(0, true, extra, QUIT_BUDGET),
        }
    }
}

impl std::fmt::Debug for Supervisor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Supervisor")
            .field("pid", &self.current_pid())
            .finish()
    }
}
