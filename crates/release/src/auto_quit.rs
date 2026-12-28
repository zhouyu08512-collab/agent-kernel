use serde_json::Value;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

const LOCK_FILE: &str = "instance.lock";
pub const WAKE_SOCKET: &str = "instance.sock";
// OS-INVARIANT: sockaddr_un.sun_path is 104 bytes on macOS including the trailing NUL, so a socket path may use at most 103 bytes.
const SOCKET_PATH_MAX: usize = 103;
const TOOL_LIMIT: Duration = Duration::from_secs(10);
const POLL: Duration = Duration::from_millis(50);

// RATIONALE: the app sends a line at least every 5 seconds while the user decides, so 15 silent seconds mean it is stuck. The app limits the user's decision itself (2 minutes to choose, then at most 10.5 minutes of waiting); `decision` only guards against an app that keeps talking forever.
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub silence: Duration,
    pub decision: Duration,
    pub release: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            silence: Duration::from_secs(15),
            decision: Duration::from_secs(800),
            release: Duration::from_secs(30),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QuitRefusal {
    // RATIONALE: The app cannot be asked: no answer on the socket, an older version, or not the copy at the install location.
    CannotAsk(String),
    Declined(String),
    DidNotQuit { pid: u32, waited_secs: u64 },
}

fn fnv64(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, b| {
        (h ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3)
    })
}

// CONCURRENCY: must name the same socket as studio-desktop's instance_lock::wake_socket_path; a desktop test compares the two.
pub fn wake_socket_path(dir: &Path, runtime: Option<&Path>) -> Option<PathBuf> {
    let direct = dir.join(WAKE_SOCKET);
    if direct.as_os_str().len() <= SOCKET_PATH_MAX {
        return Some(direct);
    }
    let canon = fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
    let owner = fs::metadata(dir).ok()?.uid();
    let rt = runtime?;
    let meta = fs::symlink_metadata(rt).ok()?;
    if meta.file_type().is_symlink()
        || !meta.is_dir()
        || meta.uid() != owner
        || meta.mode() & 0o077 != 0
    {
        return None;
    }
    let short = rt.join(format!(
        "aks-{:016x}.sock",
        fnv64(canon.as_os_str().as_encoded_bytes())
    ));
    (short.as_os_str().len() <= SOCKET_PATH_MAX).then_some(short)
}

fn socket_for(dir: &Path) -> Option<PathBuf> {
    let runtime = std::env::var_os("TMPDIR").map(PathBuf::from);
    wake_socket_path(dir, runtime.as_deref())
}

fn new_nonce() -> Option<String> {
    let mut raw = [0u8; 16];
    File::open("/dev/urandom").ok()?.read_exact(&mut raw).ok()?;
    Some(raw.iter().map(|b| format!("{b:02x}")).collect())
}

// RATIONALE: a read-only system tool with a time limit; only this helper itself is ever killed, never the app.
fn tool_output(program: &str, args: &[&str]) -> Option<String> {
    let mut child = Command::new(program)
        .args(args)
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut out = child.stdout.take()?;
    let reader = std::thread::spawn(move || {
        let mut text = Vec::new();
        let _ = out.read_to_end(&mut text);
        String::from_utf8_lossy(&text).into_owned()
    });
    let deadline = Instant::now() + TOOL_LIMIT;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(POLL),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
    reader.join().ok()
}

fn started_at(pid: u32) -> Option<String> {
    let text = tool_output("/bin/ps", &["-p", &pid.to_string(), "-o", "lstart="])?;
    Some(text.trim().to_string()).filter(|t| !t.is_empty())
}

type FileId = (u64, u64);

fn file_id(path: &Path) -> Option<FileId> {
    fs::metadata(path).ok().map(|m| (m.dev(), m.ino()))
}

// RATIONALE: files are compared by device and inode, not by the printed name, because lsof escapes non-ASCII paths. The first "txt" entry is the program itself.
pub fn parse_open_files(lsof: &str) -> (Option<FileId>, Vec<FileId>) {
    let (mut program, mut opened) = (None, Vec::new());
    let (mut is_program, mut dev) = (false, None);
    for line in lsof.lines() {
        let Some(tag) = line.chars().next() else {
            continue;
        };
        let value = &line[tag.len_utf8()..];
        match tag {
            'f' => (is_program, dev) = (value == "txt", None),
            'D' => dev = u64::from_str_radix(value.trim_start_matches("0x"), 16).ok(),
            'i' => {
                if let (Some(d), Ok(ino)) = (dev, value.parse()) {
                    if !is_program {
                        opened.push((d, ino));
                    } else if program.is_none() {
                        program = Some((d, ino));
                    }
                }
            }
            _ => {}
        }
    }
    (program, opened)
}

// Security invariant: the answer on the socket is only a claim. The process it names must run the program at the install location and have this data folder's lock file open, and its start time must be the same before and after those checks, so a reused PID, a development copy sharing the folder or an impostor is never asked to quit.
fn verify_identity(identity: &Value, data_dir: &Path, target: &Path) -> Result<u32, String> {
    let pid = identity["pid"]
        .as_u64()
        .and_then(|p| u32::try_from(p).ok())
        .filter(|p| *p > 1)
        .ok_or("identity_without_pid")?;
    let program = target.join("Contents/MacOS/studio-desktop");
    let wanted = fs::canonicalize(&program).map_err(|_| "no_app_at_install_location")?;
    if identity["exe"].as_str().map(Path::new) != Some(wanted.as_path()) {
        return Err("another_copy_is_running".to_string());
    }
    let before = started_at(pid).ok_or("process_not_found")?;
    let listing = tool_output("/usr/sbin/lsof", &["-nPw", "-p", &pid.to_string(), "-FfDi"])
        .ok_or("open_files_unreadable")?;
    let (running, opened) = parse_open_files(&listing);
    if running.is_none() || running != file_id(&program) {
        return Err("process_runs_another_program".to_string());
    }
    if !file_id(&data_dir.join(LOCK_FILE)).is_some_and(|id| opened.contains(&id)) {
        return Err("process_does_not_hold_the_lock".to_string());
    }
    if started_at(pid).as_ref() != Some(&before) {
        return Err("process_changed_while_checking".to_string());
    }
    Ok(pid)
}

// CONCURRENCY: takes the lock as soon as the app lets go of it. No signal is ever sent; when the time is up this only reports.
fn wait_for_lock(file: &File, pid: u32, limit: Duration) -> Result<(), QuitRefusal> {
    let started = Instant::now();
    loop {
        if file.try_lock().is_ok() {
            return Ok(());
        }
        if started.elapsed() >= limit {
            return Err(QuitRefusal::DidNotQuit {
                pid,
                waited_secs: limit.as_secs(),
            });
        }
        std::thread::sleep(POLL);
    }
}

// RATIONALE: asks the running app to quit the way ⌘Q does and returns once `lock_file` is locked by the caller. The connection stays open while the user decides; if the installer is interrupted it closes, and the app withdraws its prompt and keeps running.
pub fn ask_app_to_quit(
    lock_file: &File,
    data_dir: &Path,
    target: &Path,
    limits: Limits,
    say: &dyn Fn(&str),
) -> Result<(), QuitRefusal> {
    let cannot = |why: &str| QuitRefusal::CannotAsk(why.to_string());
    let socket = socket_for(data_dir).ok_or_else(|| cannot("no_socket"))?;
    let mut conn = UnixStream::connect(socket).map_err(|_| cannot("no_socket"))?;
    let nonce = new_nonce().ok_or_else(|| cannot("no_random"))?;
    let _ = conn.set_read_timeout(Some(limits.silence));
    let _ = conn.set_write_timeout(Some(limits.silence));
    let mut reader = BufReader::new(conn.try_clone().map_err(|_| cannot("no_socket"))?);
    let mut line = String::new();
    conn.write_all(format!("quit-request {nonce}\n").as_bytes())
        .and_then(|()| reader.read_line(&mut line))
        .map_err(|_| cannot("no_answer"))?;
    if line.trim() == "quit-refused another_request" {
        return Err(QuitRefusal::Declined("another_request".to_string()));
    }
    let identity: Value = line
        .strip_prefix("quit-identity ")
        .and_then(|raw| serde_json::from_str(raw).ok())
        .ok_or_else(|| cannot("not_supported_by_running_version"))?;
    let pid = verify_identity(&identity, data_dir, target).map_err(QuitRefusal::CannotAsk)?;
    conn.write_all(format!("quit-confirm {nonce}\n").as_bytes())
        .map_err(|_| cannot("no_answer"))?;
    say("已请 AK Studio Next 退出以便安装。如果它有提示，请切到 AK Studio Next 窗口确认。/ Asked AK Studio Next to quit for the install. If it shows a question, switch to the AK Studio Next window and answer it.");
    let asked = Instant::now();
    loop {
        line.clear();
        match reader.read_line(&mut line) {
            // RATIONALE: The app went away without an answer (for example it was quit by hand); the lock tells whether it is really gone.
            Ok(0) => return wait_for_lock(lock_file, pid, limits.release),
            Err(_) => return Err(cannot("app_stopped_answering")),
            Ok(_) => {}
        }
        let answer = line.trim();
        if answer == "quit-accepted" {
            return wait_for_lock(lock_file, pid, limits.release);
        }
        if let Some(reason) = answer.strip_prefix("quit-declined") {
            return Err(QuitRefusal::Declined(reason.trim().to_string()));
        }
        if asked.elapsed() >= limits.decision {
            return Err(QuitRefusal::Declined("no_answer".to_string()));
        }
        say(&format!(
            "还在等你在 AK Studio Next 窗口里确认（已等 {} 秒）… / Still waiting for your answer in the AK Studio Next window ({} s)…",
            asked.elapsed().as_secs(),
            asked.elapsed().as_secs()
        ));
    }
}

// RATIONALE: while the installer holds the app's lock, opening the app would fail without a word; this answers "installing" on the app's own socket so the app can say why. It never answers "ok", and it removes only the socket it created.
#[derive(Debug)]
pub struct InstallingAnswer {
    path: PathBuf,
    id: Option<FileId>,
    stop: Arc<AtomicBool>,
}

impl InstallingAnswer {
    // CONCURRENCY: only call while holding the instance lock, so a socket file already there is a leftover and can be replaced.
    pub fn start(data_dir: &Path) -> Option<Self> {
        let path = socket_for(data_dir)?;
        let _ = fs::remove_file(&path);
        let listener = UnixListener::bind(&path).ok()?;
        let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o600));
        let stop = Arc::new(AtomicBool::new(false));
        let answer = Self {
            id: file_id(&path),
            path,
            stop: Arc::clone(&stop),
        };
        std::thread::Builder::new()
            .name("installing-answer".into())
            .spawn(move || {
                for conn in listener.incoming().flatten() {
                    if stop.load(Ordering::SeqCst) {
                        return;
                    }
                    let _ = conn.set_read_timeout(Some(Duration::from_secs(2)));
                    let mut line = String::new();
                    let _ = BufReader::new((&conn).take(256)).read_line(&mut line);
                    if line.trim() == "wake" {
                        let _ = (&conn).write_all(b"installing\n");
                    }
                }
            })
            .ok()?;
        Some(answer)
    }
}

impl Drop for InstallingAnswer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if self.id.is_some() && file_id(&self.path) == self.id {
            let _ = UnixStream::connect(&self.path);
            let _ = fs::remove_file(&self.path);
        }
    }
}
