use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, BufReader, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub const LOCK_FILE: &str = "instance.lock";
pub const WAKE_SOCKET: &str = "instance.sock";
const WAKE_TIMEOUT: Duration = Duration::from_secs(2);
// OS-INVARIANT: sockaddr_un.sun_path is 104 bytes on macOS including the trailing NUL, so a socket path may use at most 103 bytes.
pub const SOCKET_PATH_MAX: usize = 103;
pub const QUIT_CONFIRM_TIMEOUT: Duration = Duration::from_secs(30);
pub const QUIT_HEARTBEAT: Duration = Duration::from_secs(5);

#[derive(Debug)]
pub struct InstanceLock {
    _file: File,
    listener: UnixListener,
    socket_path: PathBuf,
    lock_path: PathBuf,
}

#[derive(Debug)]
pub enum Acquire {
    Primary(InstanceLock),
    Secondary { woke: bool, installing: bool },
}

// Security invariant: the lock directory must be a real directory owned by this user with mode 0700, and both lock and wake socket are 0600, so another account can neither steal the lock nor send wake requests.
pub fn ensure_private_dir(dir: &Path) -> io::Result<()> {
    if let Ok(meta) = fs::symlink_metadata(dir) {
        if meta.file_type().is_symlink() || !meta.is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "lock_dir_not_a_directory",
            ));
        }
    } else {
        fs::create_dir_all(dir)?;
    }
    fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    Ok(())
}

fn open_lock_file(dir: &Path) -> io::Result<File> {
    let path = dir.join(LOCK_FILE);
    if let Ok(meta) = fs::symlink_metadata(&path) {
        if meta.file_type().is_symlink() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "lock_file_is_symlink",
            ));
        }
    }
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(&path)?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
    let dir_uid = fs::metadata(dir)?.uid();
    if file.metadata()?.uid() != dir_uid {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "lock_file_foreign_owner",
        ));
    }
    Ok(file)
}

fn fnv64(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, b| {
        (h ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3)
    })
}

// Security invariant: the short fallback folder must be a real directory owned by the same user as the data directory and closed to everyone else (no group or other bits), the same protection the data directory itself has; otherwise it is not used.
fn private_runtime_dir(runtime: &Path, owner_uid: u32) -> Option<PathBuf> {
    let meta = fs::symlink_metadata(runtime).ok()?;
    if meta.file_type().is_symlink()
        || !meta.is_dir()
        || meta.uid() != owner_uid
        || meta.mode() & 0o077 != 0
    {
        return None;
    }
    Some(runtime.to_path_buf())
}

// RATIONALE: the wake socket lives next to the lock when that path fits the OS limit. A deeper data directory gets a socket in the per-user private temp folder, named after a hash of the data directory, so both the primary and a second launch compute the same name. If neither fits, launching fails with a reason a person can read.
pub fn wake_socket_path(dir: &Path, runtime: Option<&Path>) -> io::Result<PathBuf> {
    let direct = dir.join(WAKE_SOCKET);
    if direct.as_os_str().len() <= SOCKET_PATH_MAX {
        return Ok(direct);
    }
    let canon = fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
    let name = format!(
        "aks-{:016x}.sock",
        fnv64(canon.as_os_str().as_encoded_bytes())
    );
    let owner_uid = fs::metadata(dir)?.uid();
    if let Some(rt) = runtime.and_then(|r| private_runtime_dir(r, owner_uid)) {
        let short = rt.join(name);
        if short.as_os_str().len() <= SOCKET_PATH_MAX {
            return Ok(short);
        }
    }
    Err(path_too_long(dir, direct.as_os_str().len()))
}

pub fn path_too_long(dir: &Path, len: usize) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        format!(
            "数据目录路径太长：{} 需要 {len} 字节，系统上限是 {SOCKET_PATH_MAX} 字节，请换一个更短的路径（STUDIO_DESKTOP_DATA_DIR）。/ Data directory path is too long: {} needs {len} bytes; the system limit is {SOCKET_PATH_MAX} bytes. Choose a shorter path (STUDIO_DESKTOP_DATA_DIR).",
            dir.display(),
            dir.display()
        ),
    )
}

// CONCURRENCY: the advisory lock is held for the life of the process and released by the kernel on any exit, including SIGKILL, so a crashed primary never blocks the next launch.
pub fn acquire(dir: &Path) -> io::Result<Acquire> {
    let runtime = std::env::var_os("TMPDIR").map(PathBuf::from);
    acquire_with_runtime(dir, runtime.as_deref())
}

pub fn acquire_with_runtime(dir: &Path, runtime: Option<&Path>) -> io::Result<Acquire> {
    ensure_private_dir(dir)?;
    let socket_path = wake_socket_path(dir, runtime)?;
    let mut file = open_lock_file(dir)?;
    match file.try_lock() {
        Ok(()) => {}
        Err(fs::TryLockError::WouldBlock) => {
            let reply = send_wake(&socket_path);
            return Ok(Acquire::Secondary {
                woke: reply == WakeReply::Ok,
                installing: reply == WakeReply::Installing,
            });
        }
        Err(fs::TryLockError::Error(e)) => return Err(e),
    }
    file.set_len(0)?;
    writeln!(file, "{}", std::process::id())?;
    let _ = fs::remove_file(&socket_path);
    let listener = UnixListener::bind(&socket_path)?;
    fs::set_permissions(&socket_path, fs::Permissions::from_mode(0o600))?;
    Ok(Acquire::Primary(InstanceLock {
        _file: file,
        listener,
        socket_path,
        lock_path: fs::canonicalize(dir.join(LOCK_FILE)).unwrap_or_else(|_| dir.join(LOCK_FILE)),
    }))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WakeReply {
    Ok,
    Installing,
    NoAnswer,
}

// RATIONALE: while an installer is replacing the app it holds the lock and answers "installing", so a second launch can say so instead of quitting without a word.
pub fn send_wake(socket_path: &Path) -> WakeReply {
    let Ok(mut s) = UnixStream::connect(socket_path) else {
        return WakeReply::NoAnswer;
    };
    let _ = s.set_read_timeout(Some(WAKE_TIMEOUT));
    let _ = s.set_write_timeout(Some(WAKE_TIMEOUT));
    if s.write_all(b"wake\n").is_err() {
        return WakeReply::NoAnswer;
    }
    let mut line = String::new();
    if BufReader::new(s).read_line(&mut line).is_err() {
        return WakeReply::NoAnswer;
    }
    match line.trim() {
        "ok" => WakeReply::Ok,
        "installing" => WakeReply::Installing,
        _ => WakeReply::NoAnswer,
    }
}

pub fn valid_nonce(n: &str) -> bool {
    (16..=64).contains(&n.len()) && n.chars().all(|c| c.is_ascii_hexdigit())
}

#[derive(Debug)]
pub enum QuitEvent {
    Confirmed(QuitSession),
    Cancelled(u64),
}

pub type QuitHandler = Arc<dyn Fn(QuitEvent) + Send + Sync>;

// RATIONALE: one confirmed quit request from an installer. The app answers it exactly once with accept or decline; until then the installer is kept informed by a heartbeat. Dropping the session frees the single request slot.
#[derive(Debug)]
pub struct QuitSession {
    pub id: u64,
    conn: Mutex<UnixStream>,
    done: Arc<AtomicBool>,
    slot: Arc<AtomicBool>,
}

impl QuitSession {
    fn answer(&self, line: &str) -> bool {
        if self.done.swap(true, Ordering::SeqCst) {
            return false;
        }
        self.conn
            .lock()
            .map(|mut c| c.write_all(line.as_bytes()).is_ok())
            .unwrap_or(false)
    }

    pub fn accept(&self) -> bool {
        self.answer("quit-accepted\n")
    }

    pub fn decline(&self, reason: &str) -> bool {
        let clean: String = reason
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | ',' | ':' | '-'))
            .take(120)
            .collect();
        self.answer(&format!("quit-declined {clean}\n"))
    }

    pub fn is_done(&self) -> bool {
        self.done.load(Ordering::SeqCst)
    }
}

impl Drop for QuitSession {
    fn drop(&mut self) {
        self.done.store(true, Ordering::SeqCst);
        self.slot.store(false, Ordering::SeqCst);
    }
}

fn identity_line(socket_path: &Path, lock_path: &Path) -> String {
    let exe = std::env::current_exe()
        .ok()
        .and_then(|e| fs::canonicalize(e).ok())
        .map(|e| e.display().to_string())
        .unwrap_or_default();
    format!(
        "quit-identity {}\n",
        serde_json::json!({
            "pid": std::process::id(),
            "exe": exe,
            "socket": socket_path.display().to_string(),
            "lock": lock_path.display().to_string(),
        })
    )
}

static NEXT_QUIT_ID: AtomicU64 = AtomicU64::new(1);

// Security invariant: only the same user can reach the 0600 socket. A quit request only reserves the single slot and reports who this process is; nothing happens until the same connection sends "quit-confirm" with the same nonce, and a dropped connection before that changes nothing.
fn handle_quit_request(
    conn: UnixStream,
    nonce: &str,
    slot: &Arc<AtomicBool>,
    identity: &str,
    on_quit: &QuitHandler,
) {
    let mut conn = conn;
    if slot
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        let _ = conn.write_all(b"quit-refused another_request\n");
        return;
    }
    let release = |slot: &Arc<AtomicBool>| slot.store(false, Ordering::SeqCst);
    if conn.write_all(identity.as_bytes()).is_err() {
        release(slot);
        return;
    }
    let _ = conn.set_read_timeout(Some(QUIT_CONFIRM_TIMEOUT));
    let Ok(reader_conn) = conn.try_clone() else {
        release(slot);
        return;
    };
    let mut reader = BufReader::new(reader_conn);
    let mut line = String::new();
    let confirmed =
        reader.read_line(&mut line).is_ok() && line.trim() == format!("quit-confirm {nonce}");
    if !confirmed {
        release(slot);
        return;
    }
    let id = NEXT_QUIT_ID.fetch_add(1, Ordering::SeqCst);
    let done = Arc::new(AtomicBool::new(false));
    let Ok(beat_conn) = conn.try_clone() else {
        release(slot);
        return;
    };
    let session = QuitSession {
        id,
        conn: Mutex::new(conn),
        done: Arc::clone(&done),
        slot: Arc::clone(slot),
    };
    // CONCURRENCY: the watcher turns a closed connection (installer stopped or interrupted) into a Cancelled event, so the app withdraws its prompt and keeps running.
    {
        let done = Arc::clone(&done);
        let on_quit = Arc::clone(on_quit);
        let _ = reader.get_ref().set_read_timeout(None);
        let _ = std::thread::Builder::new()
            .name("instance-quit-watch".into())
            .spawn(move || {
                let mut sink = String::new();
                loop {
                    sink.clear();
                    match reader.read_line(&mut sink) {
                        Ok(0) | Err(_) => break,
                        Ok(_) => {}
                    }
                }
                if !done.swap(true, Ordering::SeqCst) {
                    on_quit(QuitEvent::Cancelled(id));
                }
            });
    }
    {
        let done = Arc::clone(&done);
        let mut beat = beat_conn;
        let _ = std::thread::Builder::new()
            .name("instance-quit-beat".into())
            .spawn(move || {
                while !done.load(Ordering::SeqCst) {
                    std::thread::sleep(QUIT_HEARTBEAT);
                    if done.load(Ordering::SeqCst) || beat.write_all(b"quit-waiting\n").is_err() {
                        break;
                    }
                }
            });
    }
    on_quit(QuitEvent::Confirmed(session));
}

impl InstanceLock {
    pub fn socket_path(&self) -> &Path {
        &self.socket_path
    }

    // RATIONALE: the wake channel only understands one fixed word; anything else is dropped, so it cannot be used to drive the app.
    pub fn serve_wakes(&self, on_wake: impl Fn() + Send + 'static) -> io::Result<()> {
        self.serve(on_wake, None)
    }

    // RATIONALE: besides "wake", the channel understands a quit request from an installer when the app passes a handler; without one such a request is ignored exactly like before.
    pub fn serve(
        &self,
        on_wake: impl Fn() + Send + 'static,
        on_quit: Option<QuitHandler>,
    ) -> io::Result<()> {
        let listener = self.listener.try_clone()?;
        let slot = Arc::new(AtomicBool::new(false));
        let identity = identity_line(&self.socket_path, &self.lock_path);
        std::thread::Builder::new()
            .name("instance-wake".into())
            .spawn(move || {
                for conn in listener.incoming().flatten() {
                    let _ = conn.set_read_timeout(Some(WAKE_TIMEOUT));
                    let mut line = String::new();
                    let Ok(read_conn) = conn.try_clone() else {
                        continue;
                    };
                    let mut reader = BufReader::new(read_conn);
                    if reader.read_line(&mut line).is_err() {
                        continue;
                    }
                    let line = line.trim().to_string();
                    if line == "wake" {
                        on_wake();
                        let _ = (&conn).write_all(b"ok\n");
                    } else if let (Some(nonce), Some(handler)) =
                        (line.strip_prefix("quit-request "), on_quit.as_ref())
                    {
                        if !valid_nonce(nonce) {
                            continue;
                        }
                        let (nonce, slot, identity, handler) = (
                            nonce.to_string(),
                            Arc::clone(&slot),
                            identity.clone(),
                            Arc::clone(handler),
                        );
                        let _ = std::thread::Builder::new()
                            .name("instance-quit".into())
                            .spawn(move || {
                                handle_quit_request(conn, &nonce, &slot, &identity, &handler)
                            });
                    }
                }
            })?;
        Ok(())
    }
}

impl Drop for InstanceLock {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.socket_path);
    }
}
