use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, VecDeque};
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};
use studio_glacier::bash_guard::{
    evaluate_bash_command, ExecutionMode, GuardAvailability, GuardDecision, SafetyPolarity,
};
use studio_glacier::egress_client::scrub_child_env;
use studio_glacier::estop_controller::DirectEStopController;
use studio_glacier::freeze_boundary::FreezeBoundary;
use studio_glacier::process_supervisor::{
    terminate_process_group_verified_esrch, ProcessGroupHandle,
};

const HANDOVER_TTL: Duration = Duration::from_secs(30);

const PTY_BRIDGE_PY: &str = r#"import base64, fcntl, json, os, pty, select, signal, struct, sys, termios
cwd = sys.argv[1]
mode = sys.argv[2] if len(sys.argv) > 2 else "clean"
pid, master_fd = pty.fork()
if pid == 0:
    os.chdir(cwd)
    os.environ["TERM"] = "xterm-256color"
    if os.path.exists("/bin/zsh"):
        if mode == "interactive":
            os.execvp("/bin/zsh", ["/bin/zsh", "-i"])
        else:
            os.execvp("/bin/zsh", ["/bin/zsh", "-f", "+m", "+Z"])
    else:
        if mode == "interactive":
            os.execvp("/bin/sh", ["/bin/sh", "-i"])
        else:
            os.execvp("/bin/sh", ["/bin/sh", "+m"])
out = sys.stdout
out.write(json.dumps({"type":"meta","shell_pgid":pid}) + "\n")
out.flush()
flags = fcntl.fcntl(master_fd, fcntl.F_GETFL)
fcntl.fcntl(master_fd, fcntl.F_SETFL, flags | os.O_NONBLOCK)
stdin_fd = sys.stdin.fileno()
buf = b""
while True:
    r, _, _ = select.select([master_fd, stdin_fd], [], [], 0.2)
    if master_fd in r:
        try:
            chunk = os.read(master_fd, 4096)
            if not chunk:
                break
            out.write(json.dumps({"type":"out","b64":base64.b64encode(chunk).decode("ascii")}) + "\n")
            out.flush()
        except OSError:
            break
    if stdin_fd in r:
        data = os.read(stdin_fd, 4096)
        if not data:
            break
        buf += data
        while b"\n" in buf:
            line, buf = buf.split(b"\n", 1)
            if not line.strip():
                continue
            try:
                cmd = json.loads(line.decode("utf-8"))
            except Exception:
                continue
            t = cmd.get("type")
            if t == "in":
                os.write(master_fd, cmd.get("data", "").encode("utf-8"))
            elif t == "resize":
                rows = max(10, min(200, int(cmd.get("rows", 24))))
                cols = max(40, min(400, int(cmd.get("cols", 80))))
                fcntl.ioctl(master_fd, termios.TIOCSWINSZ, struct.pack("HHHH", rows, cols, 0, 0))
            elif t == "close":
                try:
                    os.kill(pid, signal.SIGTERM)
                except OSError:
                    pass
                sys.exit(0)
try:
    os.kill(pid, signal.SIGTERM)
except OSError:
    pass
"#;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PtyShellMode {
    #[default]
    Clean,
    InteractiveHuman,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PtyOutputChunk {
    pub seq: u64,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PtySessionInfo {
    pub session_id: String,
    pub cwd: PathBuf,
    pub alive: bool,
    pub latest_seq: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PtyEvent {
    Output {
        session_id: String,
        seq: u64,
        text: String,
    },
    Exit {
        session_id: String,
    },
}

type PtySink = Box<dyn Fn(PtyEvent) + Send + Sync>;

#[derive(Default)]
struct SinkSlot(OnceLock<PtySink>);

impl std::fmt::Debug for SinkSlot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "SinkSlot(set={})", self.0.get().is_some())
    }
}

impl SinkSlot {
    fn send(&self, event: PtyEvent) {
        if let Some(sink) = self.0.get() {
            sink(event);
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HandoverTicket {
    pub session_id: String,
    pub next_epoch: u64,
    pub latest_seq: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PtyHostError {
    SessionNotFound(String),
    CommandBlockedByBashGuard(String),
    InvalidWorkingDir(String),
    StaleController { current_epoch: u64 },
    HandoverNotPrepared(String),
    Io(String),
}

struct ManagedPty {
    cwd: PathBuf,
    proc: ProcessGroupHandle,
    shell_pgid: Arc<Mutex<Option<u32>>>,
    estop: Option<Arc<DirectEStopController>>,
    stdin: ChildStdin,
    ring: Arc<Mutex<VecDeque<PtyOutputChunk>>>,
    seq: Arc<AtomicU64>,
    alive: Arc<Mutex<bool>>,
    controller_epoch: u64,
    handover_until: Option<Instant>,
}

impl ManagedPty {
    fn send(&mut self, frame: &Value) -> Result<(), PtyHostError> {
        writeln!(self.stdin, "{frame}")
            .and_then(|()| self.stdin.flush())
            .map_err(|e| PtyHostError::Io(e.to_string()))
    }
}

impl Drop for ManagedPty {
    fn drop(&mut self) {
        let _ = writeln!(self.stdin, r#"{{"type":"close"}}"#);
        let _ = self.stdin.flush();
        if let Ok(mut spgid) = self.shell_pgid.lock() {
            if let Some(pgid) = spgid.take() {
                let _ = terminate_process_group_verified_esrch(pgid, 150);
                if let Some(ref ctrl) = self.estop {
                    ctrl.unregister_process_group(pgid);
                }
            }
        }
        let _ = self.proc.terminate_and_reap(250);
    }
}

impl std::fmt::Debug for ManagedPty {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ManagedPty")
            .field("cwd", &self.cwd)
            .field("pgid", &self.proc.pgid())
            .finish()
    }
}

#[derive(Debug, Default)]
pub struct PtyHost {
    estop: Option<Arc<DirectEStopController>>,
    sessions: Mutex<BTreeMap<String, ManagedPty>>,
    id_counter: AtomicU64,
    sink: Arc<SinkSlot>,
}

impl PtyHost {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_estop(estop: Arc<DirectEStopController>) -> Self {
        Self {
            estop: Some(estop),
            sessions: Mutex::new(BTreeMap::new()),
            id_counter: AtomicU64::new(0),
            sink: Arc::default(),
        }
    }

    pub fn set_sink(&self, sink: impl Fn(PtyEvent) + Send + Sync + 'static) {
        let _ = self.sink.0.set(Box::new(sink));
    }

    pub fn list_sessions(&self, cwd: &std::path::Path) -> Vec<PtySessionInfo> {
        let Ok(map) = self.sessions.lock() else {
            return Vec::new();
        };
        map.iter()
            .filter(|(_, sess)| sess.cwd == cwd)
            .map(|(id, sess)| PtySessionInfo {
                session_id: id.clone(),
                cwd: sess.cwd.clone(),
                alive: sess.alive.lock().map(|f| *f).unwrap_or(false),
                latest_seq: sess.seq.load(Ordering::SeqCst),
            })
            .collect()
    }

    fn with_session<T>(
        &self,
        session_id: &str,
        action: impl FnOnce(&mut ManagedPty) -> Result<T, PtyHostError>,
    ) -> Result<T, PtyHostError> {
        let mut map = self
            .sessions
            .lock()
            .map_err(|_| PtyHostError::Io("pty_host_mutex_poisoned".to_string()))?;
        let sess = map
            .get_mut(session_id)
            .ok_or_else(|| PtyHostError::SessionNotFound(session_id.to_string()))?;
        action(sess)
    }

    pub fn interrupt(&self, session_id: &str) -> Result<(), PtyHostError> {
        self.with_session(session_id, |sess| {
            sess.send(&json!({ "type": "in", "data": "\u{3}" }))
        })
    }

    pub fn prepare_handover(&self, session_id: &str) -> Result<HandoverTicket, PtyHostError> {
        self.with_session(session_id, |sess| {
            sess.handover_until = Some(Instant::now() + HANDOVER_TTL);
            Ok(HandoverTicket {
                session_id: session_id.to_string(),
                next_epoch: sess.controller_epoch + 1,
                latest_seq: sess.seq.load(Ordering::SeqCst),
            })
        })
    }

    pub fn claim_controller(&self, ticket: &HandoverTicket) -> Result<u64, PtyHostError> {
        self.with_session(&ticket.session_id, |sess| {
            let open = sess.handover_until.is_some_and(|t| Instant::now() < t);
            if !open || ticket.next_epoch != sess.controller_epoch + 1 {
                return Err(PtyHostError::HandoverNotPrepared(ticket.session_id.clone()));
            }
            sess.handover_until = None;
            sess.controller_epoch = ticket.next_epoch;
            Ok(sess.controller_epoch)
        })
    }

    pub fn assert_controller(&self, session_id: &str, epoch: u64) -> Result<(), PtyHostError> {
        self.with_session(session_id, |sess| {
            if sess.controller_epoch == epoch {
                Ok(())
            } else {
                Err(PtyHostError::StaleController {
                    current_epoch: sess.controller_epoch,
                })
            }
        })
    }

    // RATIONALE: read-only for the quit check: the shell pid of every live session (None while the helper has not reported it yet), so the caller can see whether a program is running inside.
    pub fn live_shell_pids(&self) -> Option<Vec<Option<u32>>> {
        let map = self.sessions.lock().ok()?;
        Some(
            map.values()
                .filter(|s| s.alive.lock().map(|f| *f).unwrap_or(true))
                .map(|s| s.shell_pgid.lock().ok().and_then(|g| *g))
                .collect(),
        )
    }

    pub fn session_pgids(&self, session_id: &str) -> Option<(u32, Option<u32>)> {
        let map = self.sessions.lock().ok()?;
        let sess = map.get(session_id)?;
        let inner = sess.shell_pgid.lock().ok().and_then(|g| *g);
        Some((sess.proc.pgid(), inner))
    }

    pub fn session_cwd(&self, session_id: &str) -> Option<PathBuf> {
        let map = self.sessions.lock().ok()?;
        map.get(session_id).map(|sess| sess.cwd.clone())
    }

    pub fn spawn_session(&self, cwd: PathBuf) -> Result<PtySessionInfo, PtyHostError> {
        self.spawn_session_with_mode(cwd, PtyShellMode::Clean)
    }

    pub fn spawn_interactive_session(&self, cwd: PathBuf) -> Result<PtySessionInfo, PtyHostError> {
        self.spawn_session_with_mode(cwd, PtyShellMode::InteractiveHuman)
    }

    pub fn spawn_session_with_mode(
        &self,
        cwd: PathBuf,
        mode: PtyShellMode,
    ) -> Result<PtySessionInfo, PtyHostError> {
        if !cwd.is_dir() {
            return Err(PtyHostError::InvalidWorkingDir(cwd.display().to_string()));
        }
        let session_id = format!("pty-{}", self.id_counter.fetch_add(1, Ordering::SeqCst) + 1);
        let raw_env: BTreeMap<String, String> = std::env::vars().collect();
        let clean_env = scrub_child_env(&raw_env);
        let mode_arg = match mode {
            PtyShellMode::Clean => "clean",
            PtyShellMode::InteractiveHuman => "interactive",
        };
        let mut cmd = Command::new("/usr/bin/python3");
        cmd.arg("-u")
            .arg("-c")
            .arg(PTY_BRIDGE_PY)
            .arg(&cwd)
            .arg(mode_arg)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .env_clear()
            .envs(&clean_env);
        let mut proc = ProcessGroupHandle::spawn_command(cmd, self.estop.clone())
            .map_err(|e| PtyHostError::Io(e.to_string()))?;

        let stdin = proc
            .take_stdin()
            .ok_or_else(|| PtyHostError::Io("pty_missing_stdin".to_string()))?;
        let stdout = proc
            .take_stdout()
            .ok_or_else(|| PtyHostError::Io("pty_missing_stdout".to_string()))?;

        let ring = Arc::new(Mutex::new(VecDeque::with_capacity(256)));
        let seq = Arc::new(AtomicU64::new(0));
        let alive = Arc::new(Mutex::new(true));
        let shell_pgid = Arc::new(Mutex::new(None));

        let ring_bg = Arc::clone(&ring);
        let seq_bg = Arc::clone(&seq);
        let alive_bg = Arc::clone(&alive);
        let shell_pgid_bg = Arc::clone(&shell_pgid);
        let estop_bg = self.estop.clone();
        let sink_bg = Arc::clone(&self.sink);
        let session_bg = session_id.clone();
        thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            let mut line = String::new();
            let mut partial: Vec<u8> = Vec::new();
            loop {
                line.clear();
                match reader.read_line(&mut line) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {
                        if let Ok(val) = serde_json::from_str::<Value>(line.trim()) {
                            match val.get("type").and_then(Value::as_str) {
                                Some("meta") => {
                                    if let Some(pid) = val.get("shell_pgid").and_then(Value::as_u64)
                                    {
                                        let pgid = pid as u32;
                                        if pgid > 0 {
                                            if let Ok(mut g) = shell_pgid_bg.lock() {
                                                *g = Some(pgid);
                                            }
                                            if let Some(ref ctrl) = estop_bg {
                                                ctrl.register_process_group(pgid);
                                            }
                                        }
                                    }
                                }
                                Some("out") => {
                                    if let Some(b64) = val.get("b64").and_then(Value::as_str) {
                                        if let Ok(bytes) = decode_base64(b64) {
                                            partial.extend_from_slice(&bytes);
                                            let text = take_complete_utf8(&mut partial);
                                            if text.is_empty() {
                                                continue;
                                            }
                                            let next_seq = seq_bg
                                                .fetch_add(1, Ordering::SeqCst)
                                                .saturating_add(1);
                                            if let Ok(mut guard) = ring_bg.lock() {
                                                guard.push_back(PtyOutputChunk {
                                                    seq: next_seq,
                                                    text: text.clone(),
                                                });
                                                while guard.len() > 256 {
                                                    guard.pop_front();
                                                }
                                            }
                                            sink_bg.send(PtyEvent::Output {
                                                session_id: session_bg.clone(),
                                                seq: next_seq,
                                                text,
                                            });
                                        }
                                    }
                                }
                                _ => {}
                            }
                        }
                    }
                }
            }
            if let Ok(mut flag) = alive_bg.lock() {
                *flag = false;
            }
            sink_bg.send(PtyEvent::Exit {
                session_id: session_bg,
            });
        });

        let managed = ManagedPty {
            cwd: cwd.clone(),
            proc,
            shell_pgid,
            estop: self.estop.clone(),
            stdin,
            ring,
            seq,
            alive,
            controller_epoch: 1,
            handover_until: None,
        };
        let mut map = self
            .sessions
            .lock()
            .map_err(|_| PtyHostError::Io("pty_host_mutex_poisoned".to_string()))?;
        map.insert(session_id.clone(), managed);
        Ok(PtySessionInfo {
            session_id,
            cwd,
            alive: true,
            latest_seq: 0,
        })
    }

    /// Sends raw keystrokes typed by the human user directly to the PTY master without
    /// appending `\n` or filtering through AI `BashGuard`.
    ///
    /// AI and unattended commands must continue to use `write_command_with_policy`.
    pub fn write_raw_human_input(&self, session_id: &str, data: &str) -> Result<(), PtyHostError> {
        self.with_session(session_id, |sess| {
            if data.is_empty() {
                return Ok(());
            }
            sess.send(&json!({ "type": "in", "data": data }))
        })
    }

    pub fn write_command(&self, session_id: &str, command_line: &str) -> Result<(), PtyHostError> {
        self.write_command_with_policy(
            session_id,
            command_line,
            None,
            ExecutionMode::Interactive,
            GuardAvailability::Available,
        )
    }

    pub fn write_command_with_policy(
        &self,
        session_id: &str,
        command_line: &str,
        boundary: Option<&FreezeBoundary>,
        mode: ExecutionMode,
        availability: GuardAvailability,
    ) -> Result<(), PtyHostError> {
        let mut map = self
            .sessions
            .lock()
            .map_err(|_| PtyHostError::Io("pty_host_mutex_poisoned".to_string()))?;
        let sess = map
            .get_mut(session_id)
            .ok_or_else(|| PtyHostError::SessionNotFound(session_id.to_string()))?;
        let report = evaluate_bash_command(command_line, &sess.cwd, boundary, mode, availability);
        let blocked = report.polarity == SafetyPolarity::High
            || report.decision == GuardDecision::Deny
            || (mode == ExecutionMode::Unattended && report.decision != GuardDecision::Allow);
        if blocked {
            return Err(PtyHostError::CommandBlockedByBashGuard(
                report.reasons.join("; "),
            ));
        }
        let payload = json!({
            "type": "in",
            "data": if command_line.ends_with('\n') {
                command_line.to_string()
            } else {
                format!("{command_line}\n")
            }
        });
        sess.send(&payload)
    }

    pub fn resize(&self, session_id: &str, cols: u16, rows: u16) -> Result<(), PtyHostError> {
        self.with_session(session_id, |sess| {
            sess.send(&json!({ "type": "resize", "cols": cols, "rows": rows }))
        })
    }

    pub fn read_since(
        &self,
        session_id: &str,
        after_seq: u64,
    ) -> Result<(Vec<PtyOutputChunk>, u64, bool), PtyHostError> {
        let map = self
            .sessions
            .lock()
            .map_err(|_| PtyHostError::Io("pty_host_mutex_poisoned".to_string()))?;
        let sess = map
            .get(session_id)
            .ok_or_else(|| PtyHostError::SessionNotFound(session_id.to_string()))?;
        let chunks = sess
            .ring
            .lock()
            .map(|r| r.iter().filter(|c| c.seq > after_seq).cloned().collect())
            .unwrap_or_default();
        let latest_seq = sess.seq.load(Ordering::SeqCst);
        let alive = sess.alive.lock().map(|f| *f).unwrap_or(false);
        Ok((chunks, latest_seq, alive))
    }

    pub fn close_session(&self, session_id: &str) -> bool {
        self.sessions
            .lock()
            .ok()
            .and_then(|mut map| map.remove(session_id))
            .is_some()
    }

    pub fn close_all(&self) {
        if let Ok(mut map) = self.sessions.lock() {
            map.clear();
        }
    }
}

fn take_complete_utf8(pending: &mut Vec<u8>) -> String {
    let keep = match std::str::from_utf8(pending) {
        Err(e) if e.error_len().is_none() => pending.len() - e.valid_up_to(),
        _ => 0,
    };
    // RATIONALE: a multi-byte character can straddle two reads, so an incomplete tail waits for the next chunk.
    let tail = pending.split_off(pending.len() - keep);
    let text = String::from_utf8_lossy(pending).into_owned();
    *pending = tail;
    text
}

fn decode_base64(input: &str) -> Result<Vec<u8>, &'static str> {
    let mut out = Vec::with_capacity(input.len() * 3 / 4);
    let mut buf: u32 = 0;
    let mut bits: u8 = 0;
    for b in input.bytes() {
        let val = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' | b'\n' | b'\r' | b' ' => continue,
            _ => return Err("invalid_base64_char"),
        };
        buf = (buf << 6) | u32::from(val);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((buf >> bits) & 0xff) as u8);
        }
    }
    Ok(out)
}
