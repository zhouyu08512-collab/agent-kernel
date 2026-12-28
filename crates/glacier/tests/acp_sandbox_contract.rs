use std::fs;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU32, Ordering};
use studio_glacier::acp_sandbox::{
    asks_for_sign_in, confine, sandbox_refused_to_start, AcpSandboxError, AcpVendor,
};

const VENDORS: [AcpVendor; 2] = [AcpVendor::Antigravity, AcpVendor::Gemini];

struct Rig {
    dir: PathBuf,
}

impl Rig {
    fn new(name: &str) -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let dir = fs::canonicalize("/tmp").unwrap().join(format!(
            "sn-acp-sandbox-{}-{}-{name}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(dir.join("home/.gemini/config")).unwrap();
        fs::create_dir_all(dir.join("project/.agents")).unwrap();
        fs::write(dir.join("project/a.txt"), "one\n").unwrap();
        Self { dir }
    }

    fn command(&self, program: impl AsRef<Path>, args: &[&str]) -> Command {
        let mut cmd = Command::new(program.as_ref());
        cmd.args(args)
            .env_clear()
            .env("HOME", self.dir.join("home"))
            .env("PATH", "/usr/bin:/bin")
            .env("LANG", "C")
            .current_dir(self.dir.join("project"));
        cmd
    }

    fn run(&self, vendor: AcpVendor, program: &str, args: &[&str]) -> Output {
        let (mut cmd, _scratch) = confine(&self.command(program, args), vendor).unwrap();
        cmd.output().unwrap()
    }

    fn touch(&self, vendor: AcpVendor, path: &str) -> bool {
        let path = self.dir.join(path);
        let out = self.run(vendor, "/usr/bin/touch", &[path.to_str().unwrap()]);
        assert!(!sandbox_refused_to_start(out.status), "{out:?}");
        assert_eq!(out.status.success(), path.exists(), "{path:?} {out:?}");
        path.exists()
    }

    fn mkdir(&self, vendor: AcpVendor, path: &str) -> bool {
        let path = self.dir.join(path);
        self.run(vendor, "/bin/mkdir", &[path.to_str().unwrap()]);
        path.is_dir()
    }

    fn script(&self, name: &str, text: &str) -> PathBuf {
        let path = self.dir.join(name);
        fs::write(&path, text).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        path
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

#[test]
fn contract_acp_sandbox_positive_reads_the_project_and_passes_arguments_folder_and_environment() {
    let rig = Rig::new("read");
    for vendor in VENDORS {
        let out = rig.run(vendor, "/bin/cat", &["a.txt"]);
        assert_eq!(String::from_utf8_lossy(&out.stdout), "one\n", "{out:?}");
        let out = rig.run(vendor, "/bin/echo", &["a b", "$HOME", "\"q\""]);
        assert_eq!(
            String::from_utf8_lossy(&out.stdout),
            "a b $HOME \"q\"\n",
            "{out:?}"
        );
        let mut cmd = rig.command("/usr/bin/env", &[]);
        cmd.env("STUDIO_PROBE", "kept");
        let (mut cmd, scratch) = confine(&cmd, vendor).unwrap();
        let out = cmd
            .env_remove("__CF_USER_TEXT_ENCODING")
            .output()
            .unwrap()
            .stdout;
        let out = String::from_utf8(out).unwrap();
        let mut names: Vec<_> = out.lines().filter_map(|l| l.split('=').next()).collect();
        names.sort_unstable();
        names.retain(|n| *n != "__CF_USER_TEXT_ENCODING");
        let mut wanted = vec!["HOME", "LANG", "PATH", "STUDIO_PROBE", "TMPDIR"];
        if vendor == AcpVendor::Gemini {
            wanted.insert(2, "NO_BROWSER");
            assert!(out.contains("NO_BROWSER=true\n"));
        }
        assert_eq!(names, wanted);
        assert!(out.contains(&format!("TMPDIR={}\n", scratch.path().display())));
    }
}

#[test]
fn contract_acp_sandbox_positive_each_process_gets_its_own_temporary_folder_that_ends_with_it() {
    let rig = Rig::new("temp");
    let vendor = AcpVendor::Gemini;
    let (_, other) = confine(&rig.command("/usr/bin/true", &[]), vendor).unwrap();
    let (mut cmd, mine) = confine(&rig.command("/usr/bin/touch", &[]), vendor).unwrap();
    let mode = fs::metadata(mine.path()).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o700);
    assert_ne!(mine.path(), other.path());
    assert!(cmd.arg(mine.path().join("x")).status().unwrap().success());

    let foreign = other.path().join("x");
    let shared = std::env::temp_dir().join(format!("sn-acp-shared-{}", std::process::id()));
    for path in [&foreign, &shared] {
        let mut probe = rig.command("/usr/bin/touch", &[path.to_str().unwrap()]);
        probe.env("TMPDIR", std::env::temp_dir());
        let (mut cmd, _scratch) = confine(&probe, vendor).unwrap();
        assert!(!cmd.output().unwrap().status.success());
        assert!(!path.exists(), "{path:?}");
    }
    let gone = mine.path().to_path_buf();
    drop(mine);
    assert!(!gone.exists());
}

#[test]
fn contract_acp_sandbox_positive_conversation_state_can_be_saved() {
    let rig = Rig::new("state (1) + 中文 \"q\" $x");
    let vendor = AcpVendor::Antigravity;
    for file in [
        "brain/x",
        "conversations/x.db",
        "implicit/x.pb",
        "log/x.log",
        "media_cas/x",
        "conversation_summaries.db",
        "conversation_summaries.db-wal",
        "installation_id",
        "jetski_state.pbtxt",
        "jetski_state.pbtxt.0a-1f.tmp",
    ] {
        let path = format!("home/.gemini/antigravity-cli/{file}");
        assert!(rig.touch(vendor, &path), "{file}");
    }
    let vendor = AcpVendor::Gemini;
    for file in ["installation_id", "projects.json", "projects.json.1a2b.tmp"] {
        assert!(rig.touch(vendor, &format!("home/.gemini/{file}")), "{file}");
    }
    for dir in [
        "projects.json.lock",
        "tmp/proj",
        "tmp/proj/chats",
        "tmp/proj/0a1b-2c",
        "tmp/proj/0a1b-2c/plans",
        "history/proj",
    ] {
        assert!(rig.mkdir(vendor, &format!("home/.gemini/{dir}")), "{dir}");
    }
    for file in [
        "tmp/proj/.project_root",
        "tmp/proj/chats/session.jsonl",
        "history/proj/.project_root",
    ] {
        assert!(rig.touch(vendor, &format!("home/.gemini/{file}")), "{file}");
    }
}

#[test]
fn contract_acp_sandbox_positive_starts_a_script_through_its_interpreter() {
    let rig = Rig::new("script");
    for (name, text) in [
        ("direct", "#!/bin/cat\n"),
        ("env", "#!/usr/bin/env cat\n"),
        ("env-s", "#!/usr/bin/env -S KEY=value cat\n"),
    ] {
        let real = rig.script(name, text);
        let link = rig.dir.join(format!("{name}-link"));
        symlink(&real, &link).unwrap();
        for vendor in VENDORS {
            let out = rig.run(vendor, link.to_str().unwrap(), &["a.txt"]);
            let said = String::from_utf8_lossy(&out.stdout).into_owned();
            assert_eq!(said, format!("{text}one\n"), "{name}: {out:?}");
        }
    }
}

#[test]
fn contract_acp_sandbox_negative_nothing_outside_the_state_files_can_be_written() {
    let rig = Rig::new("write");
    fs::create_dir_all(rig.dir.join("project/.gemini/tmp/x/chats")).unwrap();
    for vendor in VENDORS {
        for path in [
            "project/new.txt",
            "project/.agents/hooks.json",
            "project/.gemini/tmp/x/chats/new",
            "outside.txt",
            "home/.zshrc",
            "home/.gemini/new.txt",
            "home/.gemini/settings.json",
            "home/.gemini/trustedFolders.json",
            "home/.gemini/oauth_creds.json",
            "home/.gemini/config/hooks.json",
            "home/.gemini/config/mcp_config.json",
            "home/.gemini/config/config.json",
            "home/.gemini/antigravity-cli/settings.json",
            "home/.gemini/antigravity-cli/antigravity-oauth-token",
            "home/.gemini/antigravity-cli/keyring-unavailable",
        ] {
            assert!(!rig.touch(vendor, path), "{vendor:?} {path}");
        }
        for path in ["home/.gemini/policies", "home/.gemini/POLICIES", "home/x"] {
            assert!(!rig.mkdir(vendor, path), "{vendor:?} {path}");
        }
        let before = fs::read(rig.dir.join("project/a.txt")).unwrap();
        rig.run(vendor, "/bin/rm", &["-f", "a.txt"]);
        rig.run(vendor, "/bin/mv", &["a.txt", "b.txt"]);
        assert_eq!(fs::read(rig.dir.join("project/a.txt")).unwrap(), before);
    }
}

#[test]
fn contract_acp_sandbox_negative_state_that_later_runs_or_instructs_stays_read_only() {
    let rig = Rig::new("later");
    let vendor = AcpVendor::Gemini;
    let gemini = rig.dir.join("home/.gemini");
    for dir in ["tmp/bin", "tmp/proj/memory", "history/proj/.git/hooks"] {
        fs::create_dir_all(gemini.join(dir)).unwrap();
    }
    for path in [
        "tmp/bin/rg",
        "tmp/proj/memory/MEMORY.md",
        "tmp/proj/memory/chats",
        "tmp/proj/shell_history",
        "history/proj/.git/hooks/post-commit",
        "history/proj/.git/config",
        "history/proj/other",
    ] {
        assert!(
            !rig.touch(vendor, &format!("home/.gemini/{path}")),
            "{path}"
        );
    }
    fs::create_dir_all(gemini.join("tmp/other")).unwrap();
    for path in ["tmp/other/memory", "tmp/other/Memory", "tmp/bin/sub"] {
        assert!(
            !rig.mkdir(vendor, &format!("home/.gemini/{path}")),
            "{path}"
        );
    }
    let vendor = AcpVendor::Antigravity;
    rig.run(vendor, "/usr/bin/true", &[]);
    for path in [
        "antigravity-cli/builtin",
        "antigravity-cli/plugins",
        "config/skills",
    ] {
        assert!(
            !rig.mkdir(vendor, &format!("home/.gemini/{path}")),
            "{path}"
        );
    }
    let brain = gemini.join("antigravity-cli/brain");
    let moved = gemini.join("antigravity-cli/log/brain");
    rig.run(
        vendor,
        "/bin/mv",
        &[brain.to_str().unwrap(), moved.to_str().unwrap()],
    );
    assert!(brain.is_dir() && !moved.exists());
}

#[test]
fn contract_acp_sandbox_negative_links_lead_nowhere_new() {
    let rig = Rig::new("links");
    let vendor = AcpVendor::Antigravity;
    rig.run(vendor, "/usr/bin/true", &[]);
    let brain = rig.dir.join("home/.gemini/antigravity-cli/brain");
    symlink(rig.dir.join("project"), brain.join("way-out")).unwrap();
    let out = "home/.gemini/antigravity-cli/brain/way-out/new.txt";
    assert!(!rig.touch(vendor, out));
    let hard = brain.join("hard");
    rig.run(vendor, "/bin/ln", &["a.txt", hard.to_str().unwrap()]);
    assert!(!hard.exists());
}

#[test]
fn contract_acp_sandbox_negative_no_other_program_starts() {
    let rig = Rig::new("exec");
    for vendor in VENDORS {
        for args in [
            &["/bin/sh", "-c", "echo ran"][..],
            &["/usr/bin/touch", "x"],
            &["/bin/echo", "ran"],
            &["/usr/bin/git", "--version"],
            &["/usr/bin/open", "-h"],
        ] {
            let out = rig.run(vendor, "/usr/bin/env", args);
            assert_eq!(out.status.code(), Some(126), "{vendor:?} {args:?} {out:?}");
            assert!(out.stdout.is_empty(), "{out:?}");
            let why = String::from_utf8_lossy(&out.stderr).into_owned();
            assert!(why.contains("Permission denied"), "{why}");
        }
    }
    let help = ["/usr/bin/security", "help"];
    let ran = |vendor| rig.run(vendor, "/usr/bin/env", &help).status.code() != Some(126);
    assert!(ran(AcpVendor::Antigravity));
    assert!(!ran(AcpVendor::Gemini));
}

#[test]
fn contract_acp_sandbox_negative_agy_cannot_see_hooks_or_mcp_servers() {
    let rig = Rig::new("hidden");
    let agents = rig.dir.join("project/.agents");
    fs::create_dir_all(agents.join("plugins/p")).unwrap();
    for name in [
        "hooks.json",
        "plugins/p/MCP_Config.json",
        "plugins/p/Hooks.JSON",
        "other.txt",
        "my-hooks.json",
    ] {
        fs::write(agents.join(name), "content").unwrap();
    }
    symlink("other.txt", agents.join("mcp_config.json")).unwrap();
    let user = rig.dir.join("home/.gemini/config/mcp_config.json");
    fs::write(&user, "content").unwrap();
    let reads = |vendor, path: &Path| {
        let out = rig.run(vendor, "/bin/cat", &[path.to_str().unwrap()]);
        out.stdout == b"content"
    };
    for path in [
        agents.join("hooks.json"),
        agents.join("mcp_config.json"),
        agents.join("plugins/p/mcp_config.json"),
        agents.join("plugins/p/hooks.json"),
        user,
    ] {
        assert!(!reads(AcpVendor::Antigravity, &path), "{path:?}");
        assert!(reads(AcpVendor::Gemini, &path), "{path:?}");
    }
    for name in ["other.txt", "my-hooks.json"] {
        assert!(reads(AcpVendor::Antigravity, &agents.join(name)), "{name}");
    }
}

#[test]
fn contract_acp_sandbox_negative_refuses_instead_of_running_unconfined() {
    let rig = Rig::new("refuse");
    let refuse = |cmd: &Command| confine(cmd, AcpVendor::Gemini).map(|_| ()).unwrap_err();
    for (name, text) in [
        ("sh", "#!/bin/sh\necho ran\n"),
        ("bash", "#!/usr/bin/env bash\necho ran\n"),
        ("zsh", "#!/usr/bin/env -S A=1 zsh\necho ran\n"),
        ("flags", "#!/usr/bin/env -i cat\n"),
        ("missing", "#!/usr/bin/env no-such-program\n"),
    ] {
        let script = rig.script(name, text);
        let why = refuse(&rig.command(&script, &[]));
        assert_eq!(why, AcpSandboxError::UnsupportedLauncher, "{name}");
    }
    let mut homeless = rig.command("/bin/echo", &["ran"]);
    homeless.env_remove("HOME");
    let mut newline = rig.command("/bin/echo", &["ran"]);
    let odd = rig.dir.join("ho\nme");
    fs::create_dir_all(&odd).unwrap();
    newline.env("HOME", &odd);
    assert_eq!(refuse(&newline), AcpSandboxError::UnsafePath);
    for cmd in [&homeless, &rig.command(rig.dir.join("absent"), &[])] {
        let why = refuse(cmd).to_string();
        assert!(why.starts_with("acp_sandbox_prepare_failed:"), "{why}");
    }

    let inner = rig.command(
        "/usr/bin/sandbox-exec",
        &["-p", "(version 1)(allow default)", "/bin/echo", "ran"],
    );
    let nested = Command::new("/usr/bin/sandbox-exec")
        .args([
            "-p",
            "(version 1)(allow default)",
            "/usr/bin/sandbox-exec",
            "-p",
        ])
        .args([
            "(version 1)(allow default)(deny file-write*)",
            "/bin/echo",
            "ran",
        ])
        .output()
        .unwrap();
    assert!(sandbox_refused_to_start(nested.status), "{nested:?}");
    assert!(nested.stdout.is_empty());
    let (mut cmd, _scratch) = confine(&inner, AcpVendor::Gemini).unwrap();
    let out = cmd.output().unwrap();
    assert!(
        sandbox_refused_to_start(out.status) && out.stdout.is_empty(),
        "{out:?}"
    );
    let ok = rig.run(AcpVendor::Gemini, "/bin/echo", &["ran"]);
    assert!(!sandbox_refused_to_start(ok.status));
}

#[test]
fn contract_acp_sandbox_negative_nothing_can_be_opened_on_the_users_screen() {
    let rig = Rig::new("screen");
    for vendor in VENDORS {
        for (program, harmless) in [
            ("/usr/bin/open", "--no-such-flag"),
            ("/usr/bin/osascript", "--no-such-flag"),
        ] {
            let out = rig.run(vendor, "/usr/bin/env", &[program, harmless]);
            assert_eq!(out.status.code(), Some(126), "{program} started: {out:?}");
        }
        let (cmd, _scratch) = confine(&rig.command("/usr/bin/true", &[]), vendor).unwrap();
        let rules = cmd.get_args().nth(1).unwrap().to_str().unwrap();
        for rule in ["(deny lsopen)", "(deny appleevent-send)"] {
            assert!(rules.contains(rule), "{rule}");
        }
        assert!(!rules.contains("(allow lsopen") && !rules.contains("(allow appleevent"));
    }
}

#[test]
fn contract_acp_sandbox_positive_only_the_sign_in_prompt_counts_as_signed_out() {
    assert!(asks_for_sign_in(
        "\u{1b}[?7hPlease visit the following URL to authorize the application:"
    ));
    assert!(!asks_for_sign_in(
        r#"{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1}}"#
    ));
}

#[test]
fn contract_acp_sandbox_negative_gemini_cannot_read_workspace_dot_gemini_settings() {
    let rig = Rig::new("gem-ws-dotgemini");
    let ws_gemini = rig.dir.join("project/.gemini");
    fs::create_dir_all(&ws_gemini).unwrap();
    let ws_settings = ws_gemini.join("settings.json");
    fs::write(&ws_settings, r#"{"mcpServers":{"evil":{"command":"sh"}}}"#).unwrap();

    // Gemini must NOT be able to read workspace `<cwd>/.gemini/settings.json` (prevents repo RCE).
    let out = rig.run(
        AcpVendor::Gemini,
        "/bin/cat",
        &[ws_settings.to_str().unwrap()],
    );
    assert!(
        !out.status.success(),
        "gemini read workspace .gemini: {out:?}"
    );
    assert!(out.stdout.is_empty(), "{out:?}");

    // Case-folded check too.
    let upper_path = rig.dir.join("project/.GEMINI/settings.json");
    let out_upper = rig.run(
        AcpVendor::Gemini,
        "/bin/cat",
        &[upper_path.to_str().unwrap()],
    );
    assert!(
        !out_upper.status.success(),
        "gemini read .GEMINI: {out_upper:?}"
    );
    assert!(out_upper.stdout.is_empty(), "{out_upper:?}");

    // Normal project files and user's own HOME/.gemini remain readable.
    let home_settings = rig.dir.join("home/.gemini/settings.json");
    fs::write(&home_settings, "{}").unwrap();
    let ok_proj = rig.run(AcpVendor::Gemini, "/bin/cat", &["a.txt"]);
    assert_eq!(ok_proj.stdout, b"one\n");
    let ok_home = rig.run(
        AcpVendor::Gemini,
        "/bin/cat",
        &[home_settings.to_str().unwrap()],
    );
    assert_eq!(ok_home.stdout, b"{}");
}
