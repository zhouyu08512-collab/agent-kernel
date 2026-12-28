use crate::freeze_boundary::FreezeBoundary;
use std::path::{Component, Path, PathBuf};
use tree_sitter::{Node, Parser};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum SafetyPolarity {
    Low,
    Medium,
    High,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExecutionMode {
    Interactive,
    Unattended,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GuardAvailability {
    Available,
    Unavailable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GuardDecision {
    Allow,
    RequireConfirmation,
    Deny,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BashGuardReport {
    pub polarity: SafetyPolarity,
    pub decision: GuardDecision,
    pub reasons: Vec<String>,
}

const READONLY_COMMANDS: &[&str] = &[
    "ls", "pwd", "cat", "head", "tail", "rg", "grep", "wc", "echo", "printf", "true", "false",
    "which", "dirname", "basename", "stat", "file", "diff", "sort", "uniq", "cut", "tr", "date",
    "uname", "jq", "realpath", "readlink", "test", "[", "env",
];

const WORKSPACE_DEV_COMMANDS: &[&str] = &[
    "npm", "pnpm", "yarn", "npx", "bun", "node", "python3", "python", "pytest", "uv", "go", "make",
    "cmake", "tsc", "rustc", "swift", "rustfmt", "vitest", "jest", "eslint", "prettier",
];

const SHELL_INTERPRETERS: &[&str] = &[
    "sh", "bash", "zsh", "dash", "ksh", "python", "python3", "perl", "ruby", "node",
];

const DOWNLOAD_COMMANDS: &[&str] = &["curl", "wget"];

const HARD_DENY_COMMANDS: &[&str] = &[
    "sudo",
    "su",
    "doas",
    "eval",
    "shutdown",
    "reboot",
    "halt",
    "poweroff",
    "killall",
    "launchctl",
    "osascript",
];

const SCOPED_FILE_COMMANDS: &[&str] = &["mkdir", "touch", "cp", "mv"];
const CONFIRM_FILE_COMMANDS: &[&str] = &["chmod", "tee"];

const DANGEROUS_GIT_CONFIG_KEYS: &[&str] = &[
    "core.sshcommand",
    "core.hookspath",
    "core.fsmonitor",
    "core.editor",
    "core.pager",
    "diff.external",
    "credential.helper",
    "protocol.ext.allow",
];

pub fn evaluate_bash_command(
    command: &str,
    cwd: &Path,
    boundary: Option<&FreezeBoundary>,
    mode: ExecutionMode,
    availability: GuardAvailability,
) -> BashGuardReport {
    if availability == GuardAvailability::Unavailable {
        return BashGuardReport {
            polarity: SafetyPolarity::High,
            decision: match mode {
                ExecutionMode::Unattended => GuardDecision::Deny,
                ExecutionMode::Interactive => GuardDecision::RequireConfirmation,
            },
            reasons: vec!["guard_unavailable_fail_closed".to_string()],
        };
    }

    if command.trim().is_empty() {
        return BashGuardReport {
            polarity: SafetyPolarity::High,
            decision: GuardDecision::Deny,
            reasons: vec!["empty_command_rejected".to_string()],
        };
    }

    let mut parser = Parser::new();
    if parser
        .set_language(&tree_sitter_bash::LANGUAGE.into())
        .is_err()
    {
        return BashGuardReport {
            polarity: SafetyPolarity::High,
            decision: GuardDecision::Deny,
            reasons: vec!["bash_grammar_init_failed".to_string()],
        };
    }

    let Some(tree) = parser.parse(command, None) else {
        return BashGuardReport {
            polarity: SafetyPolarity::High,
            decision: GuardDecision::Deny,
            reasons: vec!["bash_parse_failed".to_string()],
        };
    };

    let root = tree.root_node();
    if root.has_error() {
        return BashGuardReport {
            polarity: SafetyPolarity::High,
            decision: match mode {
                ExecutionMode::Unattended => GuardDecision::Deny,
                ExecutionMode::Interactive => GuardDecision::RequireConfirmation,
            },
            reasons: vec!["bash_syntax_error_fail_closed".to_string()],
        };
    }

    let mut polarity = SafetyPolarity::Low;
    let mut reasons = Vec::new();
    walk_node(
        root,
        command.as_bytes(),
        cwd,
        boundary,
        &mut polarity,
        &mut reasons,
    );

    let decision = match polarity {
        SafetyPolarity::Low => GuardDecision::Allow,
        SafetyPolarity::Medium => GuardDecision::RequireConfirmation,
        SafetyPolarity::High => GuardDecision::Deny,
    };

    BashGuardReport {
        polarity,
        decision,
        reasons,
    }
}

fn escalate(
    polarity: &mut SafetyPolarity,
    reasons: &mut Vec<String>,
    level: SafetyPolarity,
    reason: impl Into<String>,
) {
    if level > *polarity {
        *polarity = level;
    }
    reasons.push(reason.into());
}

fn walk_node(
    node: Node<'_>,
    src: &[u8],
    cwd: &Path,
    boundary: Option<&FreezeBoundary>,
    polarity: &mut SafetyPolarity,
    reasons: &mut Vec<String>,
) {
    match node.kind() {
        "pipeline" => {
            inspect_pipeline(node, src, polarity, reasons);
        }
        "file_redirect" => {
            inspect_file_redirect(node, src, cwd, boundary, polarity, reasons);
        }
        "command" => {
            inspect_command(node, src, cwd, boundary, polarity, reasons);
        }
        _ => {}
    }

    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        walk_node(child, src, cwd, boundary, polarity, reasons);
    }
}

fn inspect_pipeline(
    node: Node<'_>,
    src: &[u8],
    polarity: &mut SafetyPolarity,
    reasons: &mut Vec<String>,
) {
    let mut saw_downloader = false;
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        if child.kind() == "command" {
            let tokens = extract_command_tokens(child, src);
            if let Some(cmd) = tokens.first().map(|s| basename_str(s)) {
                if DOWNLOAD_COMMANDS.contains(&cmd) {
                    saw_downloader = true;
                } else if saw_downloader && SHELL_INTERPRETERS.contains(&cmd) {
                    escalate(
                        polarity,
                        reasons,
                        SafetyPolarity::High,
                        format!("remote_pipe_to_interpreter:{cmd}"),
                    );
                }
            }
        }
    }
}

fn inspect_file_redirect(
    node: Node<'_>,
    src: &[u8],
    cwd: &Path,
    boundary: Option<&FreezeBoundary>,
    polarity: &mut SafetyPolarity,
    reasons: &mut Vec<String>,
) {
    let raw = node_text(node, src);
    let is_write_redirect = raw.contains('>') && !raw.trim_start().starts_with('<');
    if !is_write_redirect {
        return;
    }

    if let Some(dest) = node.child_by_field_name("destination") {
        let dest_str = strip_quotes(node_text(dest, src));
        // Discard-to-null and fd duplications (e.g. `> /dev/null`, `2>/dev/null`, `2>&1`) do not mutate files.
        if dest_str == "/dev/null" {
            return;
        }
        if raw.contains(">&")
            && (dest_str == "-"
                || dest_str
                    .strip_prefix('&')
                    .unwrap_or(&dest_str)
                    .chars()
                    .all(|c| c.is_ascii_digit()))
        {
            return;
        }
        if dest_str.starts_with("/dev/") {
            escalate(
                polarity,
                reasons,
                SafetyPolarity::High,
                format!("raw_device_write_redirect:{dest_str}"),
            );
            return;
        }
        let target = resolve_against_cwd(cwd, &dest_str);
        if touches_git_metadata(&target) {
            escalate(
                polarity,
                reasons,
                SafetyPolarity::High,
                format!("redirect_targets_git_metadata:{dest_str}"),
            );
            return;
        }
        if let Some(fb) = boundary {
            if fb.verify_write_target(&target, false).is_err() {
                escalate(
                    polarity,
                    reasons,
                    SafetyPolarity::High,
                    format!("redirect_escapes_freeze_boundary:{dest_str}"),
                );
                return;
            }
        }
    }

    escalate(
        polarity,
        reasons,
        SafetyPolarity::Medium,
        "write_redirect".to_string(),
    );
}

fn inspect_command(
    node: Node<'_>,
    src: &[u8],
    cwd: &Path,
    boundary: Option<&FreezeBoundary>,
    polarity: &mut SafetyPolarity,
    reasons: &mut Vec<String>,
) {
    let tokens = extract_command_tokens(node, src);
    let Some(raw_cmd) = tokens.first() else {
        return;
    };
    let cmd = basename_str(raw_cmd);
    let args = &tokens[1..];

    if HARD_DENY_COMMANDS.contains(&cmd) || cmd.starts_with("mkfs") {
        escalate(
            polarity,
            reasons,
            SafetyPolarity::High,
            format!("high_risk_command:{cmd}"),
        );
        return;
    }

    if cmd == "security"
        && args
            .first()
            .is_some_and(|sub| sub.starts_with("find-") || sub.starts_with("dump-"))
    {
        escalate(
            polarity,
            reasons,
            SafetyPolarity::High,
            "keychain_cli_access_forbidden".to_string(),
        );
        return;
    }

    if cmd == "diskutil"
        && args
            .iter()
            .any(|a| a.to_ascii_lowercase().contains("erase") || a == "deleteVolume")
    {
        escalate(
            polarity,
            reasons,
            SafetyPolarity::High,
            "diskutil_destructive_operation".to_string(),
        );
        return;
    }

    if cmd == "dd"
        && args
            .iter()
            .any(|a| a.starts_with("of=/dev/") || a.starts_with("of=/System"))
    {
        escalate(
            polarity,
            reasons,
            SafetyPolarity::High,
            "dd_raw_device_write".to_string(),
        );
        return;
    }

    if cmd == "git" {
        inspect_git_command(args, cwd, boundary, polarity, reasons);
        return;
    }

    if cmd == "cargo" {
        let sub = args
            .iter()
            .find(|a| !a.starts_with('+'))
            .map_or("", String::as_str);
        if matches!(
            sub,
            "build"
                | "run"
                | "test"
                | "check"
                | "clippy"
                | "fmt"
                | "doc"
                | "metadata"
                | "tree"
                | "add"
                | "update"
                | "bench"
                | "fetch"
                | "fix"
                | "clean"
                | "nextest"
                | "version"
                | "--version"
                | "--help"
        ) {
            return;
        }
        escalate(
            polarity,
            reasons,
            SafetyPolarity::Medium,
            format!("cargo_subcommand:{sub}"),
        );
        return;
    }

    if WORKSPACE_DEV_COMMANDS.contains(&cmd) {
        if matches!(cmd, "npm" | "pnpm" | "yarn" | "bun")
            && args.first().is_some_and(|sub| sub == "publish")
        {
            escalate(
                polarity,
                reasons,
                SafetyPolarity::Medium,
                format!("package_publish_requires_confirmation:{cmd}"),
            );
        }
        return;
    }

    if cmd == "cd" {
        inspect_cd_command(args, cwd, boundary, polarity, reasons);
        return;
    }

    if cmd == "find" {
        if args
            .iter()
            .any(|a| a == "-delete" || a == "-exec" || a == "-execdir")
        {
            escalate(
                polarity,
                reasons,
                SafetyPolarity::Medium,
                "find_mutating_flag".to_string(),
            );
        }
        return;
    }

    if cmd == "rm" {
        inspect_rm_command(args, cwd, boundary, polarity, reasons);
        return;
    }

    if SCOPED_FILE_COMMANDS.contains(&cmd) {
        inspect_scoped_file_command(cmd, args, cwd, boundary, polarity, reasons);
        return;
    }

    if CONFIRM_FILE_COMMANDS.contains(&cmd) {
        escalate(
            polarity,
            reasons,
            SafetyPolarity::Medium,
            format!("mutating_command:{cmd}"),
        );
        if cmd == "chmod"
            && args
                .iter()
                .any(|a| a == "777" || a == "0777" || a == "/" || a == "/System")
        {
            escalate(
                polarity,
                reasons,
                SafetyPolarity::High,
                "chmod_unsafe_permission_or_root".to_string(),
            );
        }
        if let Some(fb) = boundary {
            for arg in args.iter().filter(|a| !a.starts_with('-')) {
                let target = resolve_against_cwd(cwd, arg);
                if touches_git_metadata(&target) {
                    escalate(
                        polarity,
                        reasons,
                        SafetyPolarity::High,
                        format!("command_targets_git_metadata:{cmd}:{arg}"),
                    );
                } else if fb.verify_write_target(&target, false).is_err() {
                    escalate(
                        polarity,
                        reasons,
                        SafetyPolarity::High,
                        format!("command_escapes_freeze_boundary:{cmd}:{arg}"),
                    );
                }
            }
        }
        return;
    }

    if READONLY_COMMANDS.contains(&cmd) {
        return;
    }

    escalate(
        polarity,
        reasons,
        SafetyPolarity::Medium,
        format!("unclassified_command:{cmd}"),
    );
}

fn inspect_cd_command(
    args: &[String],
    cwd: &Path,
    boundary: Option<&FreezeBoundary>,
    polarity: &mut SafetyPolarity,
    reasons: &mut Vec<String>,
) {
    let target_arg = args
        .iter()
        .find(|a| !a.starts_with('-') || a.as_str() == "-")
        .map(String::as_str);
    let Some(raw) = target_arg else {
        escalate(
            polarity,
            reasons,
            SafetyPolarity::Medium,
            "cd_without_target_leaves_workspace".to_string(),
        );
        return;
    };
    if raw == "-" || raw == "~" || raw.starts_with("~/") || raw == "$HOME" || raw == "${HOME}" {
        escalate(
            polarity,
            reasons,
            SafetyPolarity::Medium,
            format!("cd_outside_workspace:{raw}"),
        );
        return;
    }
    let target = resolve_against_cwd(cwd, raw);
    if let Some(fb) = boundary {
        if fb.verify_write_target(&target, false).is_err() {
            escalate(
                polarity,
                reasons,
                SafetyPolarity::High,
                format!("cd_escapes_freeze_boundary:{raw}"),
            );
        }
    }
}

fn inspect_scoped_file_command(
    cmd: &str,
    args: &[String],
    cwd: &Path,
    boundary: Option<&FreezeBoundary>,
    polarity: &mut SafetyPolarity,
    reasons: &mut Vec<String>,
) {
    let path_args: Vec<&str> = args
        .iter()
        .filter(|a| !a.starts_with('-'))
        .map(String::as_str)
        .collect();
    let is_move = cmd == "mv";

    for arg in &path_args {
        let target = resolve_against_cwd(cwd, arg);
        if touches_git_metadata(&target) {
            escalate(
                polarity,
                reasons,
                SafetyPolarity::High,
                format!("command_targets_git_metadata:{cmd}:{arg}"),
            );
            continue;
        }
        if let Some(fb) = boundary {
            if fb.verify_write_target(&target, is_move).is_err() {
                escalate(
                    polarity,
                    reasons,
                    SafetyPolarity::High,
                    format!("command_escapes_freeze_boundary:{cmd}:{arg}"),
                );
            }
        }
    }

    if boundary.is_none() || path_args.is_empty() {
        escalate(
            polarity,
            reasons,
            SafetyPolarity::Medium,
            format!("mutating_command:{cmd}"),
        );
    }
}

fn is_dangerous_git_config(kv: &str) -> bool {
    let key = kv
        .split('=')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    key.starts_with("alias.") || DANGEROUS_GIT_CONFIG_KEYS.contains(&key.as_str())
}

fn inspect_git_command(
    args: &[String],
    cwd: &Path,
    boundary: Option<&FreezeBoundary>,
    polarity: &mut SafetyPolarity,
    reasons: &mut Vec<String>,
) {
    let mut i = 0usize;
    let mut effective_dir: Option<PathBuf> = None;
    while i < args.len() {
        let arg = args[i].as_str();
        if arg == "--" {
            i += 1;
            break;
        }
        match arg {
            "-C" => {
                if let Some(val) = args.get(i + 1) {
                    let base = effective_dir.as_deref().unwrap_or(cwd);
                    effective_dir = Some(resolve_against_cwd(base, val));
                    i += 2;
                    continue;
                }
                i += 1;
            }
            "-c" => {
                if let Some(val) = args.get(i + 1) {
                    if is_dangerous_git_config(val) {
                        escalate(
                            polarity,
                            reasons,
                            SafetyPolarity::High,
                            format!("git_dangerous_config_override:{val}"),
                        );
                    }
                    i += 2;
                    continue;
                }
                i += 1;
            }
            "--git-dir" | "--work-tree" | "--namespace" | "--super-prefix" | "--config-env"
            | "--exec-path" => {
                if arg == "--work-tree" {
                    if let Some(val) = args.get(i + 1) {
                        effective_dir = Some(resolve_against_cwd(cwd, val));
                    }
                }
                i = (i + 2).min(args.len());
            }
            "-p"
            | "--paginate"
            | "-P"
            | "--no-pager"
            | "--bare"
            | "--no-replace-objects"
            | "--literal-pathspecs"
            | "--glob-pathspecs"
            | "--noglob-pathspecs"
            | "--icase-pathspecs"
            | "--no-optional-locks"
            | "--no-advice"
            | "--no-lazy-fetch" => {
                i += 1;
            }
            _ if arg.starts_with("-C") && arg.len() > 2 => {
                let val = &arg[2..];
                let base = effective_dir.as_deref().unwrap_or(cwd);
                effective_dir = Some(resolve_against_cwd(base, val));
                i += 1;
            }
            _ if arg.starts_with("-c") && arg.len() > 2 => {
                let val = &arg[2..];
                if is_dangerous_git_config(val) {
                    escalate(
                        polarity,
                        reasons,
                        SafetyPolarity::High,
                        format!("git_dangerous_config_override:{val}"),
                    );
                }
                i += 1;
            }
            _ if arg.starts_with("--git-dir=")
                || arg.starts_with("--work-tree=")
                || arg.starts_with("--namespace=")
                || arg.starts_with("--super-prefix=")
                || arg.starts_with("--config-env=")
                || arg.starts_with("--exec-path=") =>
            {
                if let Some(val) = arg.strip_prefix("--work-tree=") {
                    effective_dir = Some(resolve_against_cwd(cwd, val));
                }
                i += 1;
            }
            _ if arg.starts_with('-') => {
                // Unknown global flag: stop skipping and let subcommand match handle it conservatively.
                break;
            }
            _ => break,
        }
    }

    let sub = args.get(i).map(String::as_str).unwrap_or("");
    let sub_args = if i < args.len() { &args[i + 1..] } else { &[] };

    let readonly_sub = matches!(
        sub,
        "status"
            | "diff"
            | "log"
            | "show"
            | "rev-parse"
            | "ls-files"
            | "rev-list"
            | "describe"
            | "blame"
            | "shortlog"
            | "grep"
            | "cat-file"
            | "ls-tree"
            | "merge-base"
            | "check-ignore"
            | "version"
            | "--version"
            | "--help"
    );
    if !readonly_sub {
        if let (Some(fb), Some(dir)) = (boundary, effective_dir.as_ref()) {
            if fb.verify_write_target(dir, false).is_err() {
                escalate(
                    polarity,
                    reasons,
                    SafetyPolarity::High,
                    format!("git_target_escapes_freeze_boundary:{}", dir.display()),
                );
            }
        }
    }

    match sub {
        s if readonly_sub => {
            let _ = s;
        }
        "branch" => {
            if sub_args
                .iter()
                .any(|a| matches!(a.as_str(), "-D" | "-d" | "--delete" | "-f" | "--force"))
            {
                escalate(
                    polarity,
                    reasons,
                    SafetyPolarity::Medium,
                    "git_branch_mutating".to_string(),
                );
            }
        }
        "add" | "commit" => {}
        "stash" => {
            if sub_args
                .first()
                .is_some_and(|s| matches!(s.as_str(), "drop" | "clear"))
            {
                escalate(
                    polarity,
                    reasons,
                    SafetyPolarity::Medium,
                    "git_stash_destructive".to_string(),
                );
            }
        }
        "checkout" | "switch" => {
            if sub_args
                .iter()
                .any(|a| a == "-f" || a == "--force" || a == "--discard-changes")
            {
                escalate(
                    polarity,
                    reasons,
                    SafetyPolarity::Medium,
                    format!("git_{sub}_force_requires_confirmation"),
                );
            }
        }
        "push" => {
            if sub_args.iter().any(|a| {
                a == "--force"
                    || a == "-f"
                    || a.starts_with("--force-with-lease")
                    || a == "--mirror"
            }) {
                escalate(
                    polarity,
                    reasons,
                    SafetyPolarity::High,
                    "git_force_push_forbidden".to_string(),
                );
            } else {
                escalate(
                    polarity,
                    reasons,
                    SafetyPolarity::Medium,
                    "git_push_requires_confirmation".to_string(),
                );
            }
        }
        "reset" => {
            if sub_args.iter().any(|a| a == "--hard") {
                escalate(
                    polarity,
                    reasons,
                    SafetyPolarity::High,
                    "git_reset_hard_forbidden".to_string(),
                );
            } else {
                escalate(
                    polarity,
                    reasons,
                    SafetyPolarity::Medium,
                    "git_reset_requires_confirmation".to_string(),
                );
            }
        }
        "clean" => {
            if sub_args.iter().any(|a| {
                a == "--force"
                    || (a.starts_with('-')
                        && !a.starts_with("--")
                        && a.contains('f')
                        && (a.contains('d') || a.contains('x')))
            }) {
                escalate(
                    polarity,
                    reasons,
                    SafetyPolarity::High,
                    "git_clean_destructive_forbidden".to_string(),
                );
            } else {
                escalate(
                    polarity,
                    reasons,
                    SafetyPolarity::Medium,
                    "git_clean_requires_confirmation".to_string(),
                );
            }
        }
        _ => escalate(
            polarity,
            reasons,
            SafetyPolarity::Medium,
            format!("git_mutating_subcommand:{sub}"),
        ),
    }
}

fn inspect_rm_command(
    args: &[String],
    cwd: &Path,
    boundary: Option<&FreezeBoundary>,
    polarity: &mut SafetyPolarity,
    reasons: &mut Vec<String>,
) {
    let mut recursive = false;
    let mut targets = Vec::new();
    for a in args {
        if a.starts_with('-') {
            if a.contains('r') || a.contains('R') || a == "--recursive" {
                recursive = true;
            }
        } else {
            targets.push(a.as_str());
        }
    }

    for t in &targets {
        let dangerous_target = *t == "/"
            || *t == "/*"
            || *t == "~"
            || t.starts_with("~/")
            || *t == "$HOME"
            || *t == "${HOME}"
            || t.starts_with("/System")
            || (t.starts_with("/Users/") && t.matches('/').count() <= 2)
            || (recursive && (*t == "." || *t == ".."));
        if dangerous_target {
            escalate(
                polarity,
                reasons,
                SafetyPolarity::High,
                format!("rm_catastrophic_target:{t}"),
            );
            continue;
        }
        let path = resolve_against_cwd(cwd, t);
        if touches_git_metadata(&path) {
            escalate(
                polarity,
                reasons,
                SafetyPolarity::High,
                format!("rm_targets_git_metadata:{t}"),
            );
            continue;
        }
        if let Some(fb) = boundary {
            if fb.verify_write_target(&path, true).is_err() {
                escalate(
                    polarity,
                    reasons,
                    SafetyPolarity::High,
                    format!("rm_escapes_freeze_boundary:{t}"),
                );
            }
        }
    }

    if boundary.is_none() || targets.is_empty() {
        escalate(
            polarity,
            reasons,
            SafetyPolarity::Medium,
            "rm_requires_confirmation".to_string(),
        );
    }
}

fn touches_git_metadata(path: &Path) -> bool {
    path.components().any(|c| match c {
        Component::Normal(n) => n.to_str().is_some_and(|s| s.eq_ignore_ascii_case(".git")),
        _ => false,
    })
}

fn extract_command_tokens(node: Node<'_>, src: &[u8]) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        if matches!(
            child.kind(),
            "command_name"
                | "word"
                | "string"
                | "raw_string"
                | "concatenation"
                | "number"
                | "simple_expansion"
                | "expansion"
        ) {
            let text = strip_quotes(node_text(child, src));
            if !text.is_empty() {
                tokens.push(text);
            }
        }
    }
    tokens
}

fn node_text<'a>(node: Node<'_>, src: &'a [u8]) -> &'a str {
    node.utf8_text(src).unwrap_or("")
}

fn strip_quotes(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.len() >= 2
        && ((trimmed.starts_with('"') && trimmed.ends_with('"'))
            || (trimmed.starts_with('\'') && trimmed.ends_with('\'')))
    {
        trimmed[1..trimmed.len() - 1].to_string()
    } else {
        trimmed.to_string()
    }
}

fn basename_str(cmd: &str) -> &str {
    cmd.rsplit('/').next().unwrap_or(cmd)
}

fn resolve_against_cwd(cwd: &Path, raw: &str) -> PathBuf {
    let p = Path::new(raw);
    if p.is_absolute() {
        p.to_path_buf()
    } else {
        cwd.join(p)
    }
}
