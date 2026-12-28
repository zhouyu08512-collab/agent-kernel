use crate::egress_client::scrub_child_env;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::{self, Write as _};
use std::fs;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

pub const MACOS_SANDBOX_EXEC_PATH: &str = "/usr/bin/sandbox-exec";
pub const TIER1_OFFLINE_SEATBELT_PROFILE: &str =
    "(version 1)(allow default)(deny network-outbound)(deny network-inbound)";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tier1SandboxResult {
    pub exit_code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    pub scrubbed_env_keys: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Tier1SandboxError {
    SandboxExecUnavailable,
    UnsafePath(String),
    SpawnFailed(String),
}

impl fmt::Display for Tier1SandboxError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for Tier1SandboxError {}

pub fn is_tier1_sandbox_available() -> bool {
    Path::new(MACOS_SANDBOX_EXEC_PATH).is_file()
}

pub fn build_tier1_profile(allow_unix_socket_path: Option<&str>) -> String {
    match allow_unix_socket_path {
        Some(sock) if !sock.is_empty() && !sock.contains('"') && !sock.contains('\n') => format!(
            "(version 1)(allow default)(deny network-outbound)(deny network-inbound)(allow network-outbound (local unix-socket (literal \"{sock}\")))"
        ),
        _ => TIER1_OFFLINE_SEATBELT_PROFILE.to_string(),
    }
}

fn checked_sbpl_path(path: &Path) -> Result<String, Tier1SandboxError> {
    let raw = path
        .to_str()
        .filter(|s| path.is_absolute() && !s.is_empty() && !s.chars().any(char::is_control))
        .ok_or_else(|| Tier1SandboxError::UnsafePath(path.display().to_string()))?;
    Ok(format!(
        "\"{}\"",
        raw.replace('\\', "\\\\").replace('"', "\\\"")
    ))
}

fn regex_escape_sbpl(path: &Path) -> Result<String, Tier1SandboxError> {
    let raw = path
        .to_str()
        .filter(|s| path.is_absolute() && !s.is_empty() && !s.chars().any(char::is_control))
        .ok_or_else(|| Tier1SandboxError::UnsafePath(path.display().to_string()))?;
    let mut out = String::with_capacity(raw.len() + 8);
    for ch in raw.chars() {
        if r".\+*?^$()[]{}|".contains(ch) {
            out.push('\\');
        }
        out.push(ch);
    }
    Ok(out)
}

fn expand_path_variants(path: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    if seen.insert(path.to_path_buf()) {
        out.push(path.to_path_buf());
    }
    if let Ok(canon) = fs::canonicalize(path) {
        if seen.insert(canon.clone()) {
            out.push(canon);
        }
    }
    out
}

/// Returns `true` when `dir` is an absolute, non-system directory safe to expose as an extra
/// writable build cache (such as a user-configured `CARGO_TARGET_DIR`).
pub fn is_safe_extra_write_dir(dir: &Path) -> bool {
    let Some(raw) = dir
        .to_str()
        .filter(|s| dir.is_absolute() && !s.is_empty() && !s.chars().any(char::is_control))
    else {
        return false;
    };
    let candidate = fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
    let forbidden_prefixes = [
        "/System",
        "/usr",
        "/bin",
        "/sbin",
        "/etc",
        "/private/etc",
        "/Library",
        "/Applications",
        "/dev",
        "/private/var/db",
        "/var/db",
    ];
    if candidate == Path::new("/") || raw == "/" {
        return false;
    }
    if candidate == Path::new("/Users") || candidate == Path::new("/Volumes") {
        return false;
    }
    for prefix in forbidden_prefixes {
        let p = Path::new(prefix);
        if candidate == p || candidate.starts_with(p) {
            return false;
        }
    }
    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
        let home_variants = expand_path_variants(&home);
        for h in home_variants {
            if candidate == h {
                return false;
            }
            for sensitive in [
                ".ssh",
                ".aws",
                ".gnupg",
                "Library/Keychains",
                "Library/Cookies",
                ".cargo",
            ] {
                let s = h.join(sensitive);
                if candidate == s || candidate.starts_with(&s) {
                    return false;
                }
            }
        }
    }
    true
}

/// Discovers `.git` metadata directories for `ws_root`, handling both regular repositories
/// and linked git worktrees (resolving both `gitdir` and `commondir`).
pub fn discover_git_metadata_dirs(ws_root: &Path) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    let mut seen = BTreeSet::new();
    let mut push = |p: PathBuf| {
        for variant in expand_path_variants(&p) {
            if seen.insert(variant.clone()) {
                dirs.push(variant);
            }
        }
    };

    for root in expand_path_variants(ws_root) {
        let dot_git = root.join(".git");
        push(dot_git.clone());
        let Ok(meta) = fs::symlink_metadata(&dot_git) else {
            continue;
        };
        if meta.file_type().is_file() {
            if let Ok(text) = fs::read_to_string(&dot_git) {
                if let Some(rest) = text
                    .lines()
                    .find_map(|line| line.trim().strip_prefix("gitdir:"))
                {
                    let raw_gitdir = Path::new(rest.trim());
                    let resolved_gitdir = if raw_gitdir.is_absolute() {
                        raw_gitdir.to_path_buf()
                    } else {
                        root.join(raw_gitdir)
                    };
                    push(resolved_gitdir.clone());
                    let commondir_file = resolved_gitdir.join("commondir");
                    if let Ok(common_raw) = fs::read_to_string(&commondir_file) {
                        let common_trim = common_raw.trim();
                        if !common_trim.is_empty() {
                            let common_path = Path::new(common_trim);
                            let resolved_common = if common_path.is_absolute() {
                                common_path.to_path_buf()
                            } else {
                                resolved_gitdir.join(common_path)
                            };
                            push(resolved_common);
                        }
                    }
                }
            }
        }
    }
    dirs
}

/// Builds a pragmatic macOS Seatbelt profile for StudioTools `run_command`:
/// - Denies all non-loopback network; allows loopback `localhost:*` except `blocked_loopback_ports`.
/// - Restricts file writes to `/dev/null`, `/dev/tty`, `/dev/dtracehelper`, `ws_root`,
///   `scratch_tmp`, validated `extra_write_dirs`, and `~/.cargo/.package-cache*`.
/// - Explicitly denies writes to resolved `git_dirs` (covering git worktrees' `git_dir` & `common_dir`).
/// - Explicitly denies reading sensitive user credential files/directories.
pub fn build_workspace_command_seatbelt_profile(
    ws_root: &Path,
    scratch_tmp: &Path,
    extra_write_dirs: &[PathBuf],
    blocked_loopback_ports: &[u16],
    git_dirs: &[PathBuf],
) -> Result<String, Tier1SandboxError> {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    build_workspace_command_seatbelt_profile_with_home(
        ws_root,
        scratch_tmp,
        extra_write_dirs,
        blocked_loopback_ports,
        git_dirs,
        home.as_deref(),
    )
}

/// Same as [`build_workspace_command_seatbelt_profile`] with an explicit `home_dir`
/// for deterministic credential-read and cargo-cache testing.
pub fn build_workspace_command_seatbelt_profile_with_home(
    ws_root: &Path,
    scratch_tmp: &Path,
    extra_write_dirs: &[PathBuf],
    blocked_loopback_ports: &[u16],
    git_dirs: &[PathBuf],
    home_dir: Option<&Path>,
) -> Result<String, Tier1SandboxError> {
    command_profile(
        ws_root,
        scratch_tmp,
        extra_write_dirs,
        blocked_loopback_ports,
        git_dirs,
        home_dir,
        CommandScope::Workspace,
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CommandScope {
    Workspace,
    AuthorizedHost,
    LaunchApp,
}

pub fn build_scoped_command_profile(
    ws_root: &Path,
    scratch_tmp: &Path,
    extra_write_dirs: &[PathBuf],
    blocked_loopback_ports: &[u16],
    git_dirs: &[PathBuf],
    scope: CommandScope,
) -> Result<String, Tier1SandboxError> {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    command_profile(
        ws_root,
        scratch_tmp,
        extra_write_dirs,
        blocked_loopback_ports,
        git_dirs,
        home.as_deref(),
        scope,
    )
}

const PRIVATE_HOST_PATHS: &[&str] = &[
    ".ssh",
    ".aws",
    ".gnupg",
    ".kube",
    ".azure",
    ".docker",
    ".config/studio-next",
    ".config/gh",
    ".config/gcloud",
    ".config/git/credentials",
    ".codex",
    ".gemini",
    ".claude",
    ".claude.json",
    ".local/share/keyrings",
    ".local/share/studio-next",
    "Library/Keychains",
    "Library/Cookies",
    "Library/LaunchAgents",
    "Library/Application Support/Google/Chrome",
    "Library/Application Support/Firefox",
    "Library/Application Support/Chromium",
    "Library/Application Support/BraveSoftware",
    "Library/Safari",
    "Library/Containers/com.apple.Safari",
    ".cargo/credentials",
    ".cargo/credentials.toml",
    ".netrc",
    ".npmrc",
    ".pypirc",
    ".git-credentials",
    ".gitconfig",
    ".zshrc",
    ".zprofile",
    ".zshenv",
    ".profile",
    ".bash_profile",
    ".bashrc",
];

pub fn protected_host_path(path: &Path, home: &Path) -> bool {
    let lower = path.to_string_lossy().to_lowercase();
    let path = Path::new(&lower);
    let base = home.to_string_lossy().to_lowercase();
    if [
        "/system",
        "/bin",
        "/sbin",
        "/usr",
        "/library",
        "/applications",
        "/dev",
        "/etc",
        "/private/etc",
        "/private/var/db",
        "/var/db",
    ]
    .iter()
    .any(|prefix| path.starts_with(prefix))
    {
        return true;
    }
    if let Ok(relative) = path.strip_prefix(&base) {
        if PRIVATE_HOST_PATHS
            .iter()
            .any(|name| relative.starts_with(name.to_lowercase()))
        {
            return true;
        }
    }
    path.components().any(|c| {
        let name = c.as_os_str().to_str().unwrap_or("");
        matches!(
            name,
            ".git"
                | ".config"
                | ".ssh"
                | ".aws"
                | ".gnupg"
                | ".codex"
                | ".gemini"
                | ".claude"
                | "studio-next-codesign.keychain-db"
                | "auth.json"
                | ".netrc"
                | ".npmrc"
                | ".git-credentials"
                | "credentials.json"
                | "credentials"
                | "id_rsa"
                | "id_ed25519"
                | ".env"
        ) || name.starts_with(".env.")
            || [".p12", ".pem", ".key", ".keychain-db"]
                .iter()
                .any(|ext| name.ends_with(ext))
    })
}

fn command_profile(
    ws_root: &Path,
    scratch_tmp: &Path,
    extra_write_dirs: &[PathBuf],
    blocked_loopback_ports: &[u16],
    git_dirs: &[PathBuf],
    home_dir: Option<&Path>,
    scope: CommandScope,
) -> Result<String, Tier1SandboxError> {
    let mut p = String::from("(version 1)(allow default)");

    // OS-INVARIANT: macOS libsandbox optimizes `(remote ip "localhost:*")` in a way that can shadow
    // per-port `(deny ... (remote ip "localhost:PORT"))` rules; spelling out `tcp` and `udp`
    // separately makes per-port overrides deterministic across every port number.
    let host = scope == CommandScope::AuthorizedHost;
    let remote = if host { "*:*" } else { "localhost:*" };
    let _ = write!(
        p,
        "(deny network-outbound)(deny network-inbound)\
         (allow network-outbound (remote tcp \"{remote}\"))\
         (allow network-outbound (remote udp \"{remote}\"))\
         (allow network-inbound (local tcp \"localhost:*\"))\
         (allow network-inbound (local udp \"localhost:*\"))\
         (allow network-bind (local tcp \"localhost:*\"))\
         (allow network-bind (local udp \"localhost:*\"))",
    );
    for &port in blocked_loopback_ports {
        if port == 0 {
            continue;
        }
        let _ = write!(
            p,
            "(deny network-outbound (remote tcp \"localhost:{port}\"))\
             (deny network-outbound (remote udp \"localhost:{port}\"))\
             (deny network-inbound (local tcp \"localhost:{port}\"))\
             (deny network-inbound (local udp \"localhost:{port}\"))\
             (deny network-bind (local tcp \"localhost:{port}\"))\
             (deny network-bind (local udp \"localhost:{port}\"))"
        );
    }

    // File write policy: default-deny writes, then allow workspace, scratch temp, device nulls,
    // validated extra build directories (e.g., CARGO_TARGET_DIR), and Cargo's package cache lockfiles.
    p.push_str(
        "(deny file-write*)\
         (allow file-write* (literal \"/dev/null\") (literal \"/dev/tty\") (literal \"/dev/dtracehelper\"))",
    );

    for root in expand_path_variants(ws_root) {
        let _ = write!(
            p,
            "(allow file-write* (subpath {}))",
            checked_sbpl_path(&root)?
        );
    }
    for tmp in expand_path_variants(scratch_tmp) {
        let _ = write!(
            p,
            "(allow file-write* (subpath {}))",
            checked_sbpl_path(&tmp)?
        );
    }
    for extra in extra_write_dirs {
        if !is_safe_extra_write_dir(extra) {
            continue;
        }
        for variant in expand_path_variants(extra) {
            let _ = write!(
                p,
                "(allow file-write* (subpath {}))",
                checked_sbpl_path(&variant)?
            );
        }
    }

    if let Some(home) = home_dir {
        for h in expand_path_variants(home) {
            let cargo_dir = h.join(".cargo");
            let escaped = regex_escape_sbpl(&cargo_dir)?;
            let pattern = format!("^{escaped}/\\.package-cache.*$");
            let quoted_pattern =
                format!("\"{}\"", pattern.replace('\\', "\\\\").replace('"', "\\\""));
            let _ = write!(p, "(allow file-write* (regex {quoted_pattern}))");
        }
    }

    // OS-INVARIANT: only the fixed application launcher may hand work to Launch Services.
    if scope != CommandScope::LaunchApp {
        p.push_str("(deny lsopen)(deny appleevent-send)");
    }
    if host {
        let h = home_dir
            .filter(|h| h.is_absolute() && h.parent().is_some())
            .ok_or_else(|| Tier1SandboxError::UnsafePath("HOME".into()))?;
        for root in expand_path_variants(h) {
            if root.parent().is_none() {
                return Err(Tier1SandboxError::UnsafePath("HOME".into()));
            }
            let _ = write!(
                p,
                "(allow file-write* (subpath {}))",
                checked_sbpl_path(&root)?
            );
        }
        p.push_str("(deny file-link)(deny user-preference-write)");
    }

    // Explicitly deny writing `.git` metadata & worktree git_dir/common_dir (last-match-wins overrides ws_root).
    let mut all_git_dirs: Vec<PathBuf> = discover_git_metadata_dirs(ws_root);
    for gd in git_dirs {
        for variant in expand_path_variants(gd) {
            if !all_git_dirs.contains(&variant) {
                all_git_dirs.push(variant);
            }
        }
    }
    for gd in &all_git_dirs {
        let quoted = checked_sbpl_path(gd)?;
        let _ = write!(
            p,
            "(deny file-write* (subpath {quoted}))(deny file-write* (literal {quoted}))"
        );
    }

    p.push_str(r##"(deny file-write* (regex #"/\.[gG][iI][tT](/|$)"))"##);
    if let Some(home) = home_dir {
        for root in expand_path_variants(home) {
            for name in PRIVATE_HOST_PATHS {
                let path = checked_sbpl_path(&root.join(name))?;
                let _=write!(p,"(deny file-read* file-write* (subpath {path}))(deny file-read* file-write* (literal {path}))");
            }
        }
    }
    if host {
        p.push_str(r##"(deny file-read* file-write* (regex #"/(\.env(\..*)?|auth\.json|credentials(\.json)?|id_rsa|id_ed25519|[^/]*\.(pem|p12|key|keychain-db))$"))"##);
    }
    // Explicitly deny reading sensitive credential stores from HOME.
    if let Some(home) = home_dir {
        for h in expand_path_variants(home) {
            for rel_dir in [
                ".ssh",
                ".aws",
                ".gnupg",
                "Library/Keychains",
                "Library/Cookies",
            ] {
                let target = h.join(rel_dir);
                let quoted = checked_sbpl_path(&target)?;
                let _ = write!(
                    p,
                    "(deny file-read* (subpath {quoted}))(deny file-read* (literal {quoted}))"
                );
            }
            for rel_file in [
                ".cargo/credentials.toml",
                ".cargo/credentials",
                ".npmrc",
                ".netrc",
            ] {
                let target = h.join(rel_file);
                let quoted = checked_sbpl_path(&target)?;
                let _ = write!(p, "(deny file-read* (literal {quoted}))");
            }
        }
    }

    Ok(p)
}

pub fn build_tier1_sandbox_command(
    program: &Path,
    args: &[&str],
    raw_env: &BTreeMap<String, String>,
    allow_unix_socket_path: Option<&str>,
    enforce_sandbox: bool,
) -> Result<(Command, Vec<String>), Tier1SandboxError> {
    let clean_env = scrub_child_env(raw_env);
    let scrubbed_env_keys = clean_env.keys().cloned().collect();

    let mut cmd = if enforce_sandbox {
        if !is_tier1_sandbox_available() {
            return Err(Tier1SandboxError::SandboxExecUnavailable);
        }
        let profile = build_tier1_profile(allow_unix_socket_path);
        let mut c = Command::new(MACOS_SANDBOX_EXEC_PATH);
        c.arg("-p").arg(profile).arg("--").arg(program);
        c
    } else {
        Command::new(program)
    };
    cmd.args(args)
        .env_clear()
        .envs(&clean_env)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0);

    Ok((cmd, scrubbed_env_keys))
}

pub fn run_in_tier1_offline_sandbox(
    program: &str,
    args: &[&str],
    raw_env: &BTreeMap<String, String>,
    allow_unix_socket_path: Option<&str>,
) -> Result<Tier1SandboxResult, Tier1SandboxError> {
    let (mut cmd, scrubbed_env_keys) = build_tier1_sandbox_command(
        Path::new(program),
        args,
        raw_env,
        allow_unix_socket_path,
        true,
    )?;
    let output = cmd
        .output()
        .map_err(|e| Tier1SandboxError::SpawnFailed(e.to_string()))?;

    Ok(Tier1SandboxResult {
        exit_code: output.status.code(),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        scrubbed_env_keys,
    })
}

#[cfg(test)]
mod approved_host_tests {
    use super::*;

    #[test]
    fn host_profile_keeps_credential_and_studio_protections() {
        let home = Path::new("/Users/isolated-fixture");
        let profile = |scope| {
            command_profile(
                &home.join("work"),
                &home.join("scratch"),
                &[],
                &[42001],
                &[],
                Some(home),
                scope,
            )
            .unwrap()
        };
        let host = profile(CommandScope::AuthorizedHost);
        assert!(host.contains("(remote tcp \"*:*\")"));
        for p in [
            &host,
            &profile(CommandScope::Workspace),
            &profile(CommandScope::LaunchApp),
        ] {
            assert!(p.contains("(deny network-outbound (remote tcp \"localhost:42001\"))"));
            assert!(p.contains("/Users/isolated-fixture/.config"));
            assert!(p.contains("/Users/isolated-fixture/.ssh"));
            assert!(p.contains("/Users/isolated-fixture/work/.git"));
        }
        assert!(host.contains("(deny lsopen)"));
        assert!(!profile(CommandScope::LaunchApp).contains("(deny lsopen)"));
        assert!(!profile(CommandScope::Workspace).contains("(remote tcp \"*:*\")"));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn real_profiles_separate_temporary_workspace_and_downloads() {
        let root = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(format!("aks-mode-test-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        for dir in ["work", "tmp", "Downloads", ".config/studio-next"] {
            fs::create_dir_all(root.join(dir)).unwrap();
        }
        let call = |scope: CommandScope, script: &str| {
            let policy = command_profile(
                &root.join("work"),
                &root.join("tmp"),
                &[],
                &[42817],
                &[],
                Some(&root),
                scope,
            )
            .unwrap();
            Command::new(MACOS_SANDBOX_EXEC_PATH)
                .args(["-p", &policy, "--", "/bin/sh", "-c", script])
                .current_dir(root.join("work"))
                .env_clear()
                .env("HOME", &root)
                .output()
                .unwrap()
        };
        let save = r#"printf ok > "$HOME/Downloads/file.md""#;
        let local = call(CommandScope::Workspace, save);
        let absent = !root.join("Downloads/file.md").exists();
        let launch = call(CommandScope::LaunchApp, "/usr/bin/true");
        let host = call(CommandScope::AuthorizedHost, save);
        let contents = fs::read_to_string(root.join("Downloads/file.md")).ok();
        let settings = call(
            CommandScope::AuthorizedHost,
            r#"printf forbidden > "$HOME/.config/studio-next/host-access-v1.json""#,
        );
        let protected = !root
            .join(".config/studio-next/host-access-v1.json")
            .exists();
        fs::remove_dir_all(root).unwrap();
        assert!(!local.status.success() && absent);
        assert!(launch.status.success(), "{launch:?}");
        assert!(host.status.success(), "{host:?}");
        assert_eq!(contents.as_deref(), Some("ok"));
        assert!(!settings.status.success() && protected);
    }
}
