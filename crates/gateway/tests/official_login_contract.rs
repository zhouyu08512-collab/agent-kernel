use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use studio_gateway::account_vault::{AccountVault, AccountVendor, CreateAccountRequest, LoginMode};
use studio_gateway::live_adapters::OfficialCliInventory;
use studio_gateway::official_login::{
    extract_public_login_identity, is_vendor_login_url, query_signed_in, Hint, HintReader,
    LoginListener, LoginPhase, LoginRefusal, LoginView, OfficialLogins, SlotCommand,
    LOGIN_DEADLINE,
};
use studio_glacier::estop_controller::DirectEStopController;

const TOKEN: &str = "sk-fake-0123456789abcdefTOKEN";
const URL: &str = "https://auth.openai.com/codex/device";

struct Rig {
    dir: PathBuf,
    profile: PathBuf,
    vault: AccountVault,
    inventory: OfficialCliInventory,
    logins: OfficialLogins,
    estop: Arc<DirectEStopController>,
    seen: Arc<Mutex<Vec<LoginView>>>,
}

impl Rig {
    // RATIONALE: the fake program answers `login status` from the file `signed-in` and otherwise runs `script`.
    fn new(tag: &str, script: &str) -> Self {
        let dir = PathBuf::from(format!(
            "/tmp/sn-official-login-{tag}-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let bin = dir.join("codex");
        fs::write(
            &bin,
            format!(
                "#!/bin/sh\ncd \"$CODEX_HOME\" || exit 90\necho \"$*\" >> calls\nif [ \"$2\" = status ]; then echo '{TOKEN}'; test -f signed-in; exit $?; fi\necho $$ > leader\n{script}\n"
            ),
        )
        .unwrap();
        fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
        let mut inventory = OfficialCliInventory::discover();
        inventory.codex.binary_path = Some(bin.clone());
        inventory.claude.binary_path = Some(bin.clone());
        inventory.gemini.binary_path = Some(bin);
        let mut vault = AccountVault::open(&dir).unwrap();
        let view = vault
            .create_account(account("work", AccountVendor::Codex), 1)
            .unwrap();
        Self {
            profile: PathBuf::from(view.profile_dir),
            dir,
            vault,
            inventory,
            logins: OfficialLogins::default(),
            estop: Arc::new(DirectEStopController::new(0)),
            seen: Arc::default(),
        }
    }

    fn command(&self, mode: LoginMode) -> SlotCommand {
        self.vault
            .prepare_official_login("work", mode, &self.inventory)
            .unwrap()
    }

    fn begin(&self, mode: LoginMode, limit: Duration) -> Result<LoginView, LoginRefusal> {
        let seen = Arc::clone(&self.seen);
        let listener: LoginListener = Arc::new(move |v| seen.lock().unwrap().push(v.clone()));
        self.logins.begin(
            self.command(mode),
            mode,
            limit,
            Arc::clone(&self.estop),
            listener,
        )
    }

    fn until(&self, what: &str, done: impl Fn(&LoginView) -> bool) -> LoginView {
        let started = Instant::now();
        loop {
            let view = self.logins.view("work").unwrap();
            if done(&view) {
                return view;
            }
            assert!(
                started.elapsed() < Duration::from_secs(15),
                "{what}: {view:?}"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn ended(&self) -> LoginView {
        self.until("ended", |v| !v.phase.is_live())
    }

    fn pid(&self, file: &str) -> u32 {
        let started = Instant::now();
        loop {
            if let Ok(pid) = fs::read_to_string(self.profile.join(file))
                .unwrap_or_default()
                .trim()
                .parse()
            {
                return pid;
            }
            assert!(started.elapsed() < Duration::from_secs(10), "{file}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn calls(&self) -> String {
        fs::read_to_string(self.profile.join("calls")).unwrap_or_default()
    }

    fn assert_no_token(&self) {
        let mut all = serde_json::to_string(&self.logins.views()).unwrap();
        all.push_str(&serde_json::to_string(&*self.seen.lock().unwrap()).unwrap());
        all.push_str(&format!("{:?}", self.seen.lock().unwrap()));
        assert!(!all.contains("sk-fake"), "{all}");
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        self.logins.shutdown();
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn account(slot_id: &str, vendor: AccountVendor) -> CreateAccountRequest {
    CreateAccountRequest {
        slot_id: slot_id.to_string(),
        label: slot_id.to_string(),
        vendor,
        use_default_host_home: false,
        custom_api: None,
        api_key: None,
    }
}

fn gone(pid: u32) -> bool {
    let started = Instant::now();
    while started.elapsed() < Duration::from_secs(5) {
        let alive = Command::new("/bin/kill")
            .args(["-0", &pid.to_string()])
            .output()
            .unwrap()
            .status
            .success();
        if !alive {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    false
}

fn wait_for_file(path: &Path) {
    let started = Instant::now();
    while !path.exists() {
        assert!(started.elapsed() < Duration::from_secs(10), "{path:?}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn contract_official_login_positive_slow_sign_in_stays_open_until_the_user_finishes() {
    let rig = Rig::new(
        "slow",
        &format!(
            "echo 'Open this link: {URL}'\necho\necho '   JXCM-NQKLU'\necho 'access {TOKEN}'\nwhile [ ! -f finish ]; do [ -e leader ] && [ $SECONDS -lt 60 ] || exit 9; sleep 0.05; done\ntouch signed-in"
        ),
    );
    let first = rig.begin(LoginMode::DeviceCode, LOGIN_DEADLINE).unwrap();
    assert!(first.phase.is_live());
    assert_eq!(first.deadline_ms - first.started_at_ms, 600_000);
    let open = rig.until("hints", |v| v.url.is_some() && v.device_code.is_some());
    assert_eq!(open.phase, LoginPhase::Waiting);
    assert_eq!(open.url.as_deref(), Some(URL));
    assert_eq!(open.device_code.as_deref(), Some("JXCM-NQKLU"));

    std::thread::sleep(Duration::from_millis(1200));
    let later = rig.logins.view("work").unwrap();
    assert_eq!(later.phase, LoginPhase::Waiting, "{later:?}");
    assert_eq!(
        rig.begin(LoginMode::Browser, LOGIN_DEADLINE),
        Err(LoginRefusal::AlreadyRunning)
    );

    fs::write(rig.profile.join("finish"), "").unwrap();
    let done = rig.ended();
    assert_eq!(done.phase, LoginPhase::Succeeded, "{done:?}");
    assert_eq!((done.url, done.device_code), (None, None));
    assert!(done.ended_at_ms.is_some());
    assert_eq!(rig.calls(), "login --device-auth\nlogin status\n");
    assert_eq!(rig.vault.external_cli_invocations(), 2);
    assert_eq!(rig.estop.registered_pgid_count(), 0);
    rig.assert_no_token();

    let phases: Vec<_> = rig.seen.lock().unwrap().iter().map(|v| v.phase).collect();
    assert_eq!(phases.first(), Some(&LoginPhase::Waiting));
    assert_eq!(
        phases[phases.len() - 2..],
        [LoginPhase::Checking, LoginPhase::Succeeded]
    );
    assert!(rig.begin(LoginMode::Browser, LOGIN_DEADLINE).is_ok());
}

#[test]
fn contract_official_login_negative_failure_and_unfinished_sign_in_are_not_success() {
    let rig = Rig::new("fail", &format!("echo '{TOKEN}' >&2\nexit 3"));
    rig.begin(LoginMode::Browser, LOGIN_DEADLINE).unwrap();
    let failed = rig.ended();
    assert_eq!(
        (failed.phase, failed.reason, failed.exit_code),
        (LoginPhase::Failed, Some("login_command_failed"), Some(3))
    );
    assert_eq!(rig.calls(), "login\n");
    rig.assert_no_token();

    let rig = Rig::new("unfinished", "exit 0");
    rig.begin(LoginMode::Browser, LOGIN_DEADLINE).unwrap();
    let failed = rig.ended();
    assert_eq!(
        (failed.phase, failed.reason),
        (LoginPhase::Failed, Some("not_signed_in_after_login"))
    );

    let mut missing = rig.command(LoginMode::Browser);
    missing.executable = rig.dir.join("absent");
    rig.logins
        .begin(
            missing,
            LoginMode::Browser,
            LOGIN_DEADLINE,
            Arc::clone(&rig.estop),
            Arc::new(|_| {}),
        )
        .unwrap();
    assert_eq!(rig.ended().reason, Some("could_not_start"));
}

#[test]
fn contract_official_login_negative_programs_that_never_exit_are_ended_with_their_children() {
    let stubborn = "trap '' TERM\n(trap '' TERM; echo $$ > /dev/null; exec sleep 60) &\necho $! > child\nwhile [ -e leader ] && [ $SECONDS -lt 60 ]; do sleep 0.05; done";

    let rig = Rig::new("timeout", stubborn);
    rig.begin(LoginMode::Browser, Duration::from_secs(3))
        .unwrap();
    let (leader, child) = (rig.pid("leader"), rig.pid("child"));
    let ended = rig.ended();
    assert_eq!(ended.phase, LoginPhase::TimedOut, "{ended:?}");
    assert!(gone(leader) && gone(child));

    let rig = Rig::new("cancel", &format!("echo {URL}\n{stubborn}"));
    rig.begin(LoginMode::Browser, LOGIN_DEADLINE).unwrap();
    rig.until("address", |v| v.url.is_some());
    let (leader, child) = (rig.pid("leader"), rig.pid("child"));
    let ended = rig.logins.cancel("work").unwrap();
    assert_eq!(
        (ended.phase, ended.reason),
        (LoginPhase::Cancelled, Some("cancelled_by_user"))
    );
    assert_eq!(ended.url, None);
    assert!(gone(leader) && gone(child));

    let rig = Rig::new("estop", stubborn);
    rig.begin(LoginMode::Browser, LOGIN_DEADLINE).unwrap();
    let (leader, child) = (rig.pid("leader"), rig.pid("child"));
    rig.estop.trigger_estop("test");
    let ended = rig.ended();
    assert_eq!(
        (ended.phase, ended.reason),
        (LoginPhase::Cancelled, Some("estop_engaged"))
    );
    assert!(gone(leader) && gone(child));
    assert_eq!(
        rig.begin(LoginMode::Browser, LOGIN_DEADLINE),
        Err(LoginRefusal::EstopEngaged)
    );

    let rig = Rig::new("shutdown", stubborn);
    rig.begin(LoginMode::Browser, LOGIN_DEADLINE).unwrap();
    let (leader, child) = (rig.pid("leader"), rig.pid("child"));
    rig.logins.shutdown();
    let ended = rig.logins.view("work").unwrap();
    assert_eq!(
        (ended.phase, ended.reason),
        (LoginPhase::Cancelled, Some("server_shutting_down"))
    );
    assert!(gone(leader) && gone(child));
    assert_eq!(
        rig.begin(LoginMode::Browser, LOGIN_DEADLINE),
        Err(LoginRefusal::ShuttingDown)
    );
}

#[test]
fn contract_official_login_negative_a_child_left_behind_does_not_outlive_the_sign_in() {
    let rig = Rig::new(
        "leftover",
        "sleep 60 &\necho $! > child\ntouch signed-in\nexit 0",
    );
    rig.begin(LoginMode::Browser, LOGIN_DEADLINE).unwrap();
    let ended = rig.ended();
    assert_eq!(ended.phase, LoginPhase::Succeeded, "{ended:?}");
    assert!(gone(rig.pid("child")));
}

#[test]
fn contract_official_login_negative_deleting_an_account_ends_its_sign_in_first() {
    let rig = Rig::new(
        "closing",
        "while [ -e leader ] && [ $SECONDS -lt 60 ]; do sleep 0.05; done",
    );
    rig.begin(LoginMode::Browser, LOGIN_DEADLINE).unwrap();
    let leader = rig.pid("leader");
    let closed = rig.logins.close_account("work").unwrap();
    assert!(gone(leader));
    assert_eq!(
        rig.logins.view("work").unwrap().reason,
        Some("account_deleted")
    );
    assert_eq!(
        rig.begin(LoginMode::Browser, LOGIN_DEADLINE),
        Err(LoginRefusal::AccountClosing)
    );
    assert!(rig.logins.close_account("work").is_err());
    drop(closed);
    assert!(rig.begin(LoginMode::Browser, LOGIN_DEADLINE).is_ok());
}

#[test]
fn contract_official_login_positive_signed_in_is_the_vendor_exit_code() {
    let rig = Rig::new("status", "exit 0");
    let ask = |rig: &Rig| {
        let command = rig
            .vault
            .prepare_login_check("work", &rig.inventory)
            .unwrap();
        query_signed_in(&command, &rig.estop)
    };
    assert_eq!(ask(&rig), Ok(false));
    fs::write(rig.profile.join("signed-in"), "").unwrap();
    wait_for_file(&rig.profile.join("signed-in"));
    assert_eq!(ask(&rig), Ok(true));
    assert_eq!(rig.calls(), "login status\nlogin status\n");
    rig.estop.trigger_estop("test");
    assert_eq!(ask(&rig), Err("estop_engaged"));
}

#[test]
fn contract_official_login_negative_vendors_without_unattended_sign_in_say_so() {
    let mut rig = Rig::new("vendors", "exit 0");
    for vendor in [AccountVendor::Claude, AccountVendor::Gemini] {
        rig.vault
            .create_account(account(vendor.as_str(), vendor), 2)
            .unwrap();
    }
    let claude = rig
        .vault
        .prepare_official_login("claude", LoginMode::Browser, &rig.inventory)
        .unwrap();
    assert_eq!(claude.args, ["auth", "login"]);
    for (slot, mode) in [
        ("claude", LoginMode::DeviceCode),
        ("gemini", LoginMode::Browser),
        ("work", LoginMode::Terminal),
    ] {
        let err = rig
            .vault
            .prepare_official_login(slot, mode, &rig.inventory)
            .unwrap_err();
        assert_eq!(err.code(), "login_needs_terminal", "{slot}");
        let hint = rig
            .vault
            .plan_official_login(slot, mode, &rig.inventory)
            .unwrap()
            .shell_hint;
        assert!(!hint.contains("setup-token"), "{hint}");
        assert_eq!(err.message(), hint);
    }
    let gemini = rig.vault.prepare_login_check("gemini", &rig.inventory);
    assert_eq!(gemini.unwrap_err().code(), "vendor_query_unsupported");
    let modes: Vec<_> = rig
        .vault
        .list_accounts()
        .into_iter()
        .map(|a| (a.slot_id, a.login_modes.len(), a.can_check_login))
        .collect();
    assert_eq!(
        modes,
        [
            ("work".to_string(), 2, true),
            ("claude".to_string(), 1, true),
            ("gemini".to_string(), 0, false)
        ]
    );
    assert_eq!(rig.vault.external_cli_invocations(), 0);
}

#[test]
fn contract_official_login_negative_only_the_vendor_address_leaves_the_output() {
    let ok = [
        (AccountVendor::Codex, URL),
        (
            AccountVendor::Codex,
            "https://auth.openai.com/oauth/authorize?response_type=code&state=x",
        ),
        (AccountVendor::Codex, "https://AUTH.openai.com/x"),
        (
            AccountVendor::Claude,
            "https://claude.ai/oauth/authorize?code=true&client_id=9d1c",
        ),
        (
            AccountVendor::Antigravity,
            "https://accounts.google.com/o/oauth2/auth?client_id=1",
        ),
    ];
    for (vendor, url) in ok {
        assert!(is_vendor_login_url(vendor, url), "{url}");
    }
    for url in [
        "http://auth.openai.com/x",
        "https://auth.openai.com.evil.example/x",
        "https://evil.example/https://auth.openai.com/x",
        "https://auth.openai.com@evil.example/",
        "https://user@auth.openai.com/",
        "https://auth.openai.com:8443/",
        "https://auth.openai.com\\@evil.example/",
        "https://evilauth.openai.com/",
        "https://openai.com/",
        "https://localhost:1455/auth",
        "https://claude.ai/oauth/authorize",
        "https://auth.openai.com/cb?access_token=abc",
        "https://auth.openai.com/cb#Refresh_Token=abc",
        "https://auth.openai.com/cb?a=1&id_token=abc",
        "https://auth.openai.com/\u{202e}x",
        "file:///etc/passwd",
        "https://",
    ] {
        assert!(!is_vendor_login_url(AccountVendor::Codex, url), "{url}");
    }
    let long = format!("https://auth.openai.com/{}", "a".repeat(2048));
    assert!(!is_vendor_login_url(AccountVendor::Codex, &long));
}

#[test]
fn contract_official_login_positive_reader_handles_split_coloured_and_linked_output() {
    let read = |mode, chunks: &[&str]| {
        let mut reader = HintReader::new(AccountVendor::Codex, mode);
        let mut found: Vec<Hint> = chunks
            .iter()
            .flat_map(|c| reader.feed(c.as_bytes()))
            .collect();
        found.extend(reader.end());
        found
    };
    let url = || Hint::Url(URL.to_string());
    assert_eq!(
        read(
            LoginMode::Browser,
            &["go to https://auth.ope", "nai.com/codex/dev", "ice.\r\n"]
        ),
        [url()]
    );
    assert_eq!(
        read(LoginMode::Browser, &[&format!("\u{1b}[94m{URL}\u{1b}[0m")]),
        [url()]
    );
    assert_eq!(
        read(
            LoginMode::Browser,
            &[&format!(
                "\u{1b}]8;;https://evil.example/\u{7}{URL}\u{1b}]8;;\u{1b}\\ (open)\n"
            )]
        ),
        [url()]
    );
    assert_eq!(
        read(LoginMode::DeviceCode, &["\u{1b}[94mJXCM-NQKLU\u{1b}[0m\n"]),
        [Hint::Code("JXCM-NQKLU".to_string())]
    );
    assert!(read(LoginMode::Browser, &["JXCM-NQKLU\n"]).is_empty());
    for line in [
        "code JXCM-NQKLU",
        "JXCM-NQKLUX",
        "jxcm-nqklu",
        "JXCM NQKLU",
        "JXC-NQKLU",
        TOKEN,
    ] {
        assert!(
            read(LoginMode::DeviceCode, &[line, "\n"]).is_empty(),
            "{line}"
        );
    }
    let flood = format!("{}{URL}\n{URL}\n", "x".repeat(5000));
    assert_eq!(read(LoginMode::Browser, &[&flood]), [url()]);
}

#[test]
fn contract_official_login_positive_extracts_public_identity_and_drops_secrets() {
    assert_eq!(
        extract_public_login_identity(
            AccountVendor::Antigravity,
            "Signed in as dev.user@example.com (Google OAuth).\n",
        ),
        (
            Some("dev.user@example.com".to_string()),
            Some("Google OAuth".to_string()),
        )
    );
    assert_eq!(
        extract_public_login_identity(AccountVendor::Codex, "Logged in using ChatGPT\n"),
        (None, Some("ChatGPT".to_string()))
    );
    assert_eq!(
        extract_public_login_identity(
            AccountVendor::Claude,
            r#"{"email":"dev@example.com","subscriptionType":"Pro","access_token":"sk-ant-secret"}"#,
        ),
        (Some("dev@example.com".to_string()), Some("Pro".to_string()))
    );
    assert_eq!(
        extract_public_login_identity(
            AccountVendor::Antigravity,
            "Signed in as sk-fake-123@evil.com (Bearer eyJhbGciOiJIUzI1NiJ9).\n",
        ),
        (None, None)
    );
    assert_eq!(
        extract_public_login_identity(AccountVendor::Codex, TOKEN),
        (None, None)
    );
}
