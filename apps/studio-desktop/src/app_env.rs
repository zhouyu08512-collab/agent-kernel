use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use studio_seams::SafeRepoPath;

const SHELL_WAIT: Duration = Duration::from_secs(4);
const MARK: &str = "__STUDIO_PATH__";
const DEFAULT_FOLDER: &str = "AK Studio";

pub fn bundled_web_dir(bundle_contents: Option<&str>) -> Option<PathBuf> {
    let dir = Path::new(bundle_contents?).join("Resources/web");
    dir.join("index.html").is_file().then_some(dir)
}

// RATIONALE: an app opened from Finder starts in "/", which is never a project; it gets its own folder in the home directory instead.
pub fn usable_workspace(start: &Path, home: Option<&Path>) -> PathBuf {
    if SafeRepoPath::parse_with_home(start, home).is_ok() {
        return start.to_path_buf();
    }
    let Some(own) = home.map(|h| h.join(DEFAULT_FOLDER)) else {
        return start.to_path_buf();
    };
    let _ = fs::create_dir_all(&own);
    own
}

pub fn merged_path(from_shell: Option<&str>, inherited: &str, home: Option<&Path>) -> String {
    let mut dirs: Vec<String> = Vec::new();
    let usual = [
        "/opt/homebrew/bin".to_string(),
        "/usr/local/bin".to_string(),
        home.map(|h| h.join(".local/bin").display().to_string())
            .unwrap_or_default(),
    ];
    let known = from_shell.unwrap_or_default().split(':');
    for dir in known
        .chain(inherited.split(':'))
        .chain(usual.iter().map(String::as_str))
    {
        if dir.starts_with('/') && !dirs.iter().any(|d| d == dir) {
            dirs.push(dir.to_string());
        }
    }
    dirs.join(":")
}

// RATIONALE: Finder starts apps with a bare PATH, so the official command-line tools would look uninstalled; ask the user's own shell once, and never wait long for it.
pub fn shell_path(shell: &Path) -> Option<String> {
    let mut child = Command::new(shell)
        .args(["-ilc", &format!("printf '{MARK}%s{MARK}' \"$PATH\"")])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut stdout = child.stdout.take()?;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        use std::io::Read;
        let mut text = Vec::new();
        let _ = stdout.read_to_end(&mut text);
        let _ = tx.send(String::from_utf8_lossy(&text).into_owned());
    });
    let deadline = Instant::now() + SHELL_WAIT;
    let text = rx.recv_timeout(SHELL_WAIT).ok();
    while text.is_some() && Instant::now() < deadline {
        if matches!(child.try_wait(), Ok(Some(_)) | Err(_)) {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let _ = child.kill();
    let _ = child.wait();
    let found = text?.split(MARK).nth(1)?.to_string();
    (!found.is_empty()).then_some(found)
}

pub fn prepare_when_bundled(bundle_contents: Option<&str>) {
    if bundle_contents.is_none() {
        return;
    }
    let home = env::var_os("HOME").map(PathBuf::from);
    let shell = env::var_os("SHELL").map_or_else(|| PathBuf::from("/bin/zsh"), PathBuf::from);
    let inherited = env::var("PATH").unwrap_or_default();
    env::set_var(
        "PATH",
        merged_path(shell_path(&shell).as_deref(), &inherited, home.as_deref()),
    );
}
