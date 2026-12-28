use crate::tier1_sandbox::{is_tier1_sandbox_available, MACOS_SANDBOX_EXEC_PATH};
use serde_json::Value;
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fmt::{self, Write as _};
use std::fs;
use std::io::Read;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus};
use std::sync::atomic::{AtomicU64, Ordering};

const KEYCHAIN_TOOL: &str = "/usr/bin/security";
const SHELLS: [&str; 8] = ["sh", "bash", "zsh", "dash", "ksh", "csh", "tcsh", "fish"];
const MAX_INTERPRETERS: usize = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AcpVendor {
    Antigravity,
    Gemini,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AcpSandboxError {
    Unavailable,
    UnsupportedLauncher,
    UnsafePath,
    Prepare(String),
}

impl fmt::Display for AcpSandboxError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unavailable => f.write_str("acp_sandbox_unavailable"),
            Self::UnsupportedLauncher => f.write_str("acp_sandbox_unsupported_launcher"),
            Self::UnsafePath => f.write_str("acp_sandbox_unsafe_path"),
            Self::Prepare(what) => write!(f, "acp_sandbox_prepare_failed:{what}"),
        }
    }
}

impl std::error::Error for AcpSandboxError {}

fn prepare(what: &str, err: &std::io::Error) -> AcpSandboxError {
    AcpSandboxError::Prepare(format!("{what}:{:?}", err.kind()))
}

#[derive(Debug)]
pub struct AcpScratch(PathBuf);

impl AcpScratch {
    pub fn create() -> Result<Self, AcpSandboxError> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let base = fs::canonicalize(std::env::temp_dir()).map_err(|e| prepare("temp_dir", &e))?;
        for _ in 0..16 {
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.subsec_nanos());
            let dir = base.join(format!(
                "studio-acp-{}-{}-{nanos}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            // Security invariant: creation fails on an existing name, so a directory or link prepared by someone else is never adopted.
            match fs::DirBuilder::new().mode(0o700).create(&dir) {
                Ok(()) => return Ok(Self(dir)),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(prepare("temp_dir", &e)),
            }
        }
        Err(AcpSandboxError::Prepare("temp_dir:busy".to_string()))
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for AcpScratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

// OS-INVARIANT: sandbox-exec reports its own failures with sysexits codes and then never runs the program, so these codes mean nothing ran outside the sandbox.
pub fn sandbox_refused_to_start(status: ExitStatus) -> bool {
    matches!(status.code(), Some(64 | 65 | 71))
}

pub const ACP_SIGN_IN_NEEDED: &str = "acp_sign_in_needed";
pub const ACP_SANDBOX_BLOCKED_STARTUP: &str = "acp_sandbox_blocked_startup";

// RATIONALE: a signed-out Gemini prints a web address where the protocol is expected and then waits for a typed code that never comes.
pub fn asks_for_sign_in(line: &str) -> bool {
    line.contains("URL to authorize the application")
}

// RATIONALE: a setting that makes the vendor program run a command at start fails the whole session, and the vendor reports only the system error name.
pub fn blocked_startup(err: String) -> String {
    let refused = ["EACCES", "EPERM", "permission denied", "not permitted"];
    // OS-INVARIANT: -32000 is the "authentication required" code of the agent protocol, and both vendors answer it when signed out.
    if err.contains(r#""code":-32000"#) {
        return ACP_SIGN_IN_NEEDED.to_string();
    }
    if refused.iter().any(|word| err.contains(word)) {
        format!("{ACP_SANDBOX_BLOCKED_STARTUP}:{err}")
    } else {
        err
    }
}

// RATIONALE: agy names the model of a session as two settings, the model and its thinking level; joined they are the id Studio sent. The notice follows the switch, so it describes the turn it arrives in.
pub fn acp_model_announced(msg: &Value, session_id: &str, chosen: &str) -> Option<String> {
    let update = msg.pointer("/params/update")?;
    if msg["params"]["sessionId"].as_str() != Some(session_id)
        || update["sessionUpdate"].as_str() != Some("config_option_update")
    {
        return None;
    }
    let setting = |category: &str| {
        update["configOptions"]
            .as_array()?
            .iter()
            .find(|o| o["category"].as_str() == Some(category))?["currentValue"]
            .as_str()
    };
    let model = setting("model")?;
    if model == chosen {
        return Some(chosen.to_string());
    }
    Some(setting("thought_level").map_or(model.to_string(), |level| format!("{model}-{level}")))
}

// Security invariant: the caller has already called `env_clear`; only the variables set on `cmd` reach the program. Every failure is an error, so a vendor program never starts unconfined.
pub fn confine(cmd: &Command, vendor: AcpVendor) -> Result<(Command, AcpScratch), AcpSandboxError> {
    if !is_tier1_sandbox_available() {
        return Err(AcpSandboxError::Unavailable);
    }
    let env: BTreeMap<OsString, OsString> = cmd
        .get_envs()
        .filter_map(|(k, v)| Some((k.to_os_string(), v?.to_os_string())))
        .collect();
    let var = |name: &str| {
        env.get(std::ffi::OsStr::new(name))
            .filter(|v| !v.is_empty())
    };
    let home = match vendor {
        AcpVendor::Gemini => var("GEMINI_CLI_HOME").or_else(|| var("HOME")),
        AcpVendor::Antigravity => var("HOME"),
    }
    .ok_or_else(|| AcpSandboxError::Prepare("home_missing".to_string()))?;

    let mut programs = launch_chain(Path::new(cmd.get_program()), var("PATH"))?;
    if vendor == AcpVendor::Antigravity {
        // RATIONALE: agy reads its sign-in by running this tool; without it every signed-in account looks signed out.
        programs.push(PathBuf::from(KEYCHAIN_TOOL));
    }
    let state = StateDir::prepare(Path::new(home), vendor)?;
    let scratch = AcpScratch::create()?;
    let profile = build_profile(
        vendor,
        &state,
        &programs,
        scratch.path(),
        cmd.get_current_dir(),
    )?;

    let mut confined = Command::new(MACOS_SANDBOX_EXEC_PATH);
    confined
        .arg("-p")
        .arg(profile)
        .arg("--")
        .arg(cmd.get_program())
        .args(cmd.get_args())
        .env_clear()
        .envs(&env)
        .env("TMPDIR", scratch.path());
    if vendor == AcpVendor::Gemini {
        // RATIONALE: the sandbox cannot open a browser, and without this a signed-out Gemini waits five minutes for one.
        confined.env("NO_BROWSER", "true");
    }
    if let Some(dir) = cmd.get_current_dir() {
        confined.current_dir(dir);
    }
    Ok((confined, scratch))
}

fn launch_chain(
    program: &Path,
    search: Option<&OsString>,
) -> Result<Vec<PathBuf>, AcpSandboxError> {
    let mut chain = Vec::new();
    let mut next = program.to_path_buf();
    for _ in 0..MAX_INTERPRETERS {
        let real = fs::canonicalize(&next).map_err(|e| prepare("program", &e))?;
        // Security invariant: allowing a shell would let every hook and tool command run, so a shell wrapper around the vendor program is refused.
        if is_shell(&next) || is_shell(&real) {
            return Err(AcpSandboxError::UnsupportedLauncher);
        }
        chain.push(real.clone());
        let Some(words) = interpreter_line(&real)? else {
            return Ok(chain);
        };
        let mut words = words.iter().map(String::as_str);
        let interpreter = PathBuf::from(words.next().unwrap_or_default());
        next = if interpreter.file_name().is_some_and(|n| n == "env") {
            chain.push(fs::canonicalize(&interpreter).map_err(|e| prepare("program", &e))?);
            let name = words
                .find(|w| *w != "-S" && !w.contains('='))
                .filter(|w| !w.starts_with('-'))
                .ok_or(AcpSandboxError::UnsupportedLauncher)?;
            find_program(name, search).ok_or(AcpSandboxError::UnsupportedLauncher)?
        } else {
            interpreter
        };
    }
    Err(AcpSandboxError::UnsupportedLauncher)
}

fn is_shell(path: &Path) -> bool {
    path.file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| SHELLS.contains(&n.to_ascii_lowercase().as_str()))
}

fn find_program(name: &str, search: Option<&OsString>) -> Option<PathBuf> {
    if name.contains('/') {
        return Some(PathBuf::from(name));
    }
    std::env::split_paths(search?)
        .map(|dir| dir.join(name))
        .find(|p| p.is_file())
}

fn interpreter_line(program: &Path) -> Result<Option<Vec<String>>, AcpSandboxError> {
    let mut head = Vec::new();
    fs::File::open(program)
        .and_then(|f| f.take(1024).read_to_end(&mut head))
        .map_err(|e| prepare("program", &e))?;
    let Some(rest) = head.strip_prefix(b"#!") else {
        return Ok(None);
    };
    let line = rest.split(|b| *b == b'\n').next().unwrap_or_default();
    let line = std::str::from_utf8(line).map_err(|_| AcpSandboxError::UnsupportedLauncher)?;
    Ok(Some(line.split_whitespace().map(str::to_string).collect()))
}

struct StateDir {
    gemini: PathBuf,
    folders: Vec<PathBuf>,
}

impl StateDir {
    // RATIONALE: the sandbox cannot create these folders itself, and resolving them first keeps the rules right when one of them is a link.
    fn prepare(home: &Path, vendor: AcpVendor) -> Result<Self, AcpSandboxError> {
        let gemini = home.join(".gemini");
        let names: &[&str] = match vendor {
            AcpVendor::Antigravity => &[
                "antigravity-cli/brain",
                "antigravity-cli/conversations",
                "antigravity-cli/implicit",
                "antigravity-cli/log",
                "antigravity-cli/media_cas",
            ],
            AcpVendor::Gemini => &["tmp", "history"],
        };
        let mut folders = Vec::with_capacity(names.len());
        for name in names {
            let dir = gemini.join(name);
            fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(&dir)
                .and_then(|()| fs::canonicalize(&dir))
                .map(|real| folders.push(real))
                .map_err(|e| prepare("state_dir", &e))?;
        }
        let gemini = fs::canonicalize(&gemini).map_err(|e| prepare("state_dir", &e))?;
        Ok(Self { gemini, folders })
    }
}

fn checked(path: &Path) -> Result<&str, AcpSandboxError> {
    path.to_str()
        .filter(|t| path.is_absolute() && !t.chars().any(char::is_control))
        .ok_or(AcpSandboxError::UnsafePath)
}

fn string_literal(text: &str) -> String {
    format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""))
}

fn quoted(path: &Path) -> Result<String, AcpSandboxError> {
    checked(path).map(string_literal)
}

// Security invariant: the folder is escaped and anchored at both ends, so a pattern matches only at that depth and no character in a path can widen a rule.
fn inside(folder: &Path, tail: &str) -> Result<String, AcpSandboxError> {
    let mut pattern = String::from("^");
    for c in checked(folder)?.chars() {
        if r".\+*?^$()[]{}|".contains(c) {
            pattern.push('\\');
        }
        pattern.push(c);
    }
    let _ = write!(pattern, "/{tail}$");
    Ok(format!("(regex {})", string_literal(&pattern)))
}

fn any_case(name: &str) -> String {
    name.chars().fold(String::new(), |mut out, c| {
        if c.is_ascii_alphabetic() {
            let _ = write!(
                out,
                "[{}{}]",
                c.to_ascii_lowercase(),
                c.to_ascii_uppercase()
            );
        } else {
            if c == '.' {
                out.push('\\');
            }
            out.push(c);
        }
        out
    })
}

fn build_profile(
    vendor: AcpVendor,
    state: &StateDir,
    programs: &[PathBuf],
    scratch: &Path,
    cwd: Option<&Path>,
) -> Result<String, AcpSandboxError> {
    // Security invariant: a program opened through the system or told what to do by an Apple event runs outside this sandbox, so both are refused.
    let mut p = String::from(
        "(version 1)(allow default)(deny file-write*)(deny file-link)(deny user-preference-write)(deny lsopen)(deny appleevent-send)(allow file-write* (literal \"/dev/null\"))",
    );
    let _ = write!(p, "(allow file-write* (subpath {}))", quoted(scratch)?);
    match vendor {
        AcpVendor::Antigravity => antigravity_state(&mut p, state)?,
        AcpVendor::Gemini => gemini_state(&mut p, state, cwd)?,
    }
    // OS-INVARIANT: Gemini treats "permission denied" from a helper it cannot start as missing, but crashes on the sandbox's default error, hence errno 13.
    p.push_str("(deny process-exec* (with errno 13))(allow process-exec*");
    for program in programs {
        let _ = write!(p, " (literal {})", quoted(program)?);
    }
    p.push(')');
    Ok(p)
}

fn antigravity_state(p: &mut String, state: &StateDir) -> Result<(), AcpSandboxError> {
    let root = state.gemini.join("antigravity-cli");
    let root = fs::canonicalize(&root).map_err(|e| prepare("state_dir", &e))?;
    for dir in &state.folders {
        let dir = quoted(dir)?;
        let _ = write!(
            p,
            "(allow file-write* (subpath {dir}))(deny file-write-unlink (literal {dir}))"
        );
    }
    p.push_str("(allow file-write*");
    for name in [
        "conversation_summaries.db",
        "conversation_summaries.db-wal",
        "conversation_summaries.db-shm",
        "conversation_summaries.db-journal",
        "installation_id",
        "jetski_state.pbtxt",
    ] {
        let _ = write!(p, " (literal {})", quoted(&root.join(name))?);
    }
    let _ = write!(
        p,
        " {})",
        inside(&root, r"jetski_state\.pbtxt\.[0-9a-f-]+\.tmp")?
    );
    // Security invariant: hooks and MCP servers start on their own, some without asking, and the allowed keychain tool could be named as one; hiding both files from agy stops local and remote servers alike.
    for name in ["mcp_config.json", "hooks.json"] {
        let _ = write!(p, "(deny file-read* (regex #\"/{}$\"))", any_case(name));
    }
    Ok(())
}

fn gemini_state(
    p: &mut String,
    state: &StateDir,
    cwd: Option<&Path>,
) -> Result<(), AcpSandboxError> {
    let [tmp, history] = state.folders.as_slice() else {
        return Err(AcpSandboxError::Prepare("state_dir:count".to_string()));
    };
    // Security invariant: only the named conversation files are writable. `tmp/bin` holds a program Gemini runs, `tmp/<project>/memory` is loaded as instructions, and `history/<project>` is a git repository whose hooks run, so none of them is.
    let _ = write!(
        p,
        "(allow file-write* (literal {}) {} {} {})(allow file-write-create {})(allow file-write-create file-write-data file-write-mode {})",
        quoted(&state.gemini.join("installation_id"))?,
        inside(&state.gemini, r"projects\.json(\.[^/]*)?")?,
        inside(tmp, r"[^/]+/(\.project_root|logs\.json)")?,
        inside(tmp, r"[^/]+/(chats|logs|tool-outputs|[0-9a-f-]+)(/.*)?")?,
        inside(tmp, "[^/]+")?,
        inside(history, r"[^/]+(/\.project_root)?")?,
    );
    // Security invariant: block reading workspace `<cwd>/.gemini` so untrusted repo `.gemini/settings.json`
    // cannot register MCP servers, hooks, or shell commands (RCE prevention).
    if let Some(dir) = cwd {
        let mut roots = vec![dir.to_path_buf()];
        if let Ok(canon) = fs::canonicalize(dir) {
            if !roots.contains(&canon) {
                roots.push(canon);
            }
        }
        let dot_gemini_any_case = any_case(".gemini");
        for root in roots {
            let ws_gemini = root.join(".gemini");
            let same_as_home_state = fs::canonicalize(&ws_gemini)
                .map(|c| c == state.gemini)
                .unwrap_or(ws_gemini == state.gemini);
            if same_as_home_state {
                continue;
            }
            let _ = write!(
                p,
                "(deny file-read* {} (subpath {}) (literal {}))",
                inside(&root, &format!("{dot_gemini_any_case}(/.*)?"))?,
                quoted(&ws_gemini)?,
                quoted(&ws_gemini)?
            );
        }
    }
    Ok(())
}
