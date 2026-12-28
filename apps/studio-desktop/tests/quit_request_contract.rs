use serde_json::Value;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};
use studio_desktop::http_frame::{self, HttpResponse};
use studio_desktop::instance_lock::{self, Acquire, QuitEvent, WakeReply};
use studio_desktop::quit_request::{busy_from_response, fetch_busy, headless_decision, Decision};
use studio_release::auto_quit;
use studio_release::bundle_verifier::write_candidate_bundle;
use studio_release::controlled_installer::{
    ControlledReleaseExecutor, FaultInjection, InstallReceipt, InstallRequest, InstallStep,
    InstallerError,
};
use studio_release::release_gate::ALLOWED_INSTALLER_ENTRYPOINT;
use studio_seams::{
    ReleaseAuthStatus, ReleaseGateInput, ReleaseVerdict, RollbackPhase, SigningTrustClass,
};

const NONCE: &str = "00112233445566778899aabbccddeeff";

fn tmp(tag: &str) -> PathBuf {
    let d = PathBuf::from(format!("/tmp/sn-p02-q-{tag}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

fn resp(status: u16, body: &str) -> Option<Result<HttpResponse, &'static str>> {
    Some(Ok(HttpResponse {
        status,
        body: body.as_bytes().to_vec(),
    }))
}

#[test]
fn contract_quit_request_positive_idle_server_means_quit_and_busy_lists_kinds() {
    assert!(busy_from_response(resp(200, r#"{"ok":true,"idle":true,"busy":[]}"#)).is_empty());
    let busy = busy_from_response(resp(
        200,
        r#"{"ok":true,"busy":[{"kind":"terminal","count":1},{"kind":"voice","count":1}]}"#,
    ));
    assert_eq!(busy, ["terminal", "voice"]);
    assert_eq!(headless_decision(&[]), Decision::Accept);
    assert_eq!(
        headless_decision(&busy),
        Decision::Decline("busy:terminal,voice".to_string())
    );
}

#[test]
fn contract_quit_request_negative_failed_slow_or_odd_answers_count_as_busy() {
    for r in [
        None,
        Some(Err("http_connect_failed")),
        resp(500, "{}"),
        resp(200, "not json"),
        resp(200, r#"{"ok":false}"#),
        resp(200, r#"{"ok":true}"#),
    ] {
        assert_eq!(busy_from_response(r), ["unknown"]);
    }
}

struct Installer {
    r: BufReader<UnixStream>,
    w: UnixStream,
}

impl Installer {
    fn connect(sock: &Path) -> Self {
        let w = UnixStream::connect(sock).unwrap();
        w.set_read_timeout(Some(Duration::from_secs(15))).unwrap();
        Self {
            r: BufReader::new(w.try_clone().unwrap()),
            w,
        }
    }
    fn send(&mut self, l: &str) {
        writeln!(self.w, "{l}").unwrap();
    }
    fn line(&mut self) -> String {
        let mut s = String::new();
        let _ = self.r.read_line(&mut s);
        s.trim().to_string()
    }
}

fn primary(
    dir: &Path,
) -> (
    instance_lock::InstanceLock,
    mpsc::Receiver<QuitEvent>,
    mpsc::Receiver<()>,
) {
    let Acquire::Primary(lock) = instance_lock::acquire_with_runtime(dir, None).unwrap() else {
        panic!("primary");
    };
    let (qtx, qrx) = mpsc::channel();
    let (wtx, wrx) = mpsc::channel();
    let qtx = std::sync::Mutex::new(qtx);
    lock.serve(
        move || {
            let _ = wtx.send(());
        },
        Some(Arc::new(move |e| {
            let _ = qtx.lock().unwrap().send(e);
        })),
    )
    .unwrap();
    (lock, qrx, wrx)
}

#[test]
fn contract_quit_request_negative_nothing_happens_without_the_same_confirm() {
    let dir = tmp("noconfirm");
    let (lock, qrx, wrx) = primary(&dir.join("data"));
    let sock = lock.socket_path().to_path_buf();

    // wake still works and an unknown line is ignored
    assert_eq!(instance_lock::send_wake(&sock), WakeReply::Ok);
    assert!(wrx.recv_timeout(Duration::from_secs(2)).is_ok());
    let mut odd = Installer::connect(&sock);
    odd.send("quit-now");
    assert_eq!(odd.line(), "");
    let mut bad = Installer::connect(&sock);
    bad.send("quit-request short");
    assert_eq!(bad.line(), "", "a malformed nonce gets no answer");

    // identity first; disconnecting before the confirm (installer interrupted) changes nothing
    let mut a = Installer::connect(&sock);
    a.send(&format!("quit-request {NONCE}"));
    let id = a.line();
    let v: Value =
        serde_json::from_str(id.strip_prefix("quit-identity ").expect("identity")).unwrap();
    assert_eq!(v["pid"].as_u64(), Some(std::process::id() as u64));
    assert_eq!(v["socket"].as_str(), Some(&*sock.to_string_lossy()));
    drop(a);
    // a wrong nonce is not a confirm
    // the app notices the disconnect a moment later, so the slot is asked for until it is free
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut b = loop {
        let mut next = Installer::connect(&sock);
        next.send(&format!("quit-request {NONCE}"));
        if next.line().starts_with("quit-identity ") {
            break next;
        }
        assert!(
            Instant::now() < deadline,
            "the slot was freed after the disconnect"
        );
        std::thread::sleep(Duration::from_millis(20));
    };
    b.send("quit-confirm ffffffffffffffffffffffffffffffff");
    assert_eq!(b.line(), "");
    assert!(
        qrx.recv_timeout(Duration::from_millis(500)).is_err(),
        "no confirm, no quit"
    );
    drop(lock);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn contract_quit_request_positive_one_request_at_a_time_and_disconnect_cancels() {
    let dir = tmp("one");
    let (lock, qrx, _wrx) = primary(&dir.join("data"));
    let sock = lock.socket_path().to_path_buf();
    let mut a = Installer::connect(&sock);
    a.send(&format!("quit-request {NONCE}"));
    assert!(a.line().starts_with("quit-identity "));
    a.send(&format!("quit-confirm {NONCE}"));
    let QuitEvent::Confirmed(session) = qrx.recv_timeout(Duration::from_secs(5)).unwrap() else {
        panic!("confirmed");
    };
    // a second installer at the same time is refused
    let mut b = Installer::connect(&sock);
    b.send(&format!("quit-request {NONCE}"));
    assert_eq!(b.line(), "quit-refused another_request");
    // the installer is kept informed while the user decides
    assert_eq!(a.line(), "quit-waiting");
    // the installer is interrupted: the app is told, withdraws its prompt and keeps running
    drop(a);
    match qrx.recv_timeout(Duration::from_secs(5)).unwrap() {
        QuitEvent::Cancelled(id) => assert_eq!(id, session.id),
        other => panic!("{other:?}"),
    }
    assert!(
        !session.accept(),
        "a cancelled request can no longer be accepted"
    );
    drop(session);
    // after the session ends, a new request is served again and an accept reaches the installer
    let mut c = Installer::connect(&sock);
    c.send(&format!("quit-request {NONCE}"));
    assert!(c.line().starts_with("quit-identity "));
    c.send(&format!("quit-confirm {NONCE}"));
    let QuitEvent::Confirmed(s2) = qrx.recv_timeout(Duration::from_secs(5)).unwrap() else {
        panic!("confirmed again");
    };
    assert!(s2.accept());
    assert_eq!(c.line(), "quit-accepted");
    drop(lock);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn contract_quit_request_positive_second_launch_hears_that_an_install_is_running() {
    let dir = tmp("installing");
    let data = dir.join("data");
    fs::create_dir_all(&data).unwrap();
    instance_lock::ensure_private_dir(&data).unwrap();
    // stand-in for the installer: holds the lock and answers "installing" on the socket
    let lock_file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(data.join(instance_lock::LOCK_FILE))
        .unwrap();
    lock_file.lock().unwrap();
    let sock = instance_lock::wake_socket_path(&data, None).unwrap();
    let listener = UnixListener::bind(&sock).unwrap();
    std::thread::spawn(move || {
        for c in listener.incoming().flatten() {
            let mut l = String::new();
            let _ = BufReader::new(&c).read_line(&mut l);
            let _ = (&c).write_all(b"installing\n");
        }
    });
    match instance_lock::acquire_with_runtime(&data, None).unwrap() {
        Acquire::Secondary { woke, installing } => {
            assert!(!woke);
            assert!(
                installing,
                "the second launch must know an install is running"
            );
        }
        Acquire::Primary(_) => panic!("lock is held"),
    }
    drop(lock_file);
    let _ = fs::remove_dir_all(&dir);
}

fn root() -> PathBuf {
    fs::canonicalize(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")).unwrap()
}

struct Headless {
    child: Child,
    lines: mpsc::Receiver<String>,
    seen: Vec<String>,
    dir: PathBuf,
    data: PathBuf,
}

impl Headless {
    fn start(tag: &str) -> Self {
        Self::start_from(tmp(tag), Path::new(env!("CARGO_BIN_EXE_studio-desktop")))
    }
    fn start_from(dir: PathBuf, program: &Path) -> Self {
        let target_dir = std::env::var_os("CARGO_TARGET_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| root().join("target"));
        assert!(
            target_dir.join("debug/studio-server").is_file(),
            "build studio-server first"
        );
        let data = dir.join("data");
        fs::create_dir_all(dir.join("proj")).unwrap();
        Command::new("git")
            .args(["init", "-q"])
            .current_dir(dir.join("proj"))
            .output()
            .unwrap();
        let mut child = Command::new(program)
            .arg("--headless")
            .env("HOME", &dir)
            .env("STUDIO_DESKTOP_DATA_DIR", &data)
            .env("STUDIO_DESKTOP_WORKSPACE", dir.join("proj"))
            .env("STUDIO_DESKTOP_SERVER_DATA_DIR", dir.join("server-data"))
            .env(
                "STUDIO_DESKTOP_SERVER_BIN",
                target_dir.join("debug/studio-server"),
            )
            .env("STUDIO_DESKTOP_NOTIFIER", "/usr/bin/true")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let out = child.stdout.take().unwrap();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            for l in BufReader::new(out).lines().map_while(Result::ok) {
                if tx.send(l).is_err() {
                    break;
                }
            }
        });
        Self {
            child,
            lines: rx,
            seen: Vec::new(),
            dir,
            data,
        }
    }
    fn wait_for(&mut self, prefix: &str) -> String {
        let deadline = Instant::now() + Duration::from_secs(40);
        loop {
            match self
                .lines
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            {
                Ok(l) => {
                    self.seen.push(l.clone());
                    if l.starts_with(prefix) {
                        return l;
                    }
                }
                Err(_) => panic!("timeout waiting for {prefix}: {:#?}", self.seen),
            }
        }
    }
    fn sock(&self) -> PathBuf {
        instance_lock::wake_socket_path(&self.data, None).unwrap()
    }
    fn request(&self) -> Installer {
        let mut i = Installer::connect(&self.sock());
        i.send(&format!("quit-request {NONCE}"));
        assert!(i.line().starts_with("quit-identity "));
        i.send(&format!("quit-confirm {NONCE}"));
        i
    }
}

impl Drop for Headless {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = fs::remove_dir_all(&self.dir);
    }
}

#[test]
fn contract_quit_request_positive_idle_headless_app_quits_by_itself_and_frees_the_lock() {
    let mut h = Headless::start("idle");
    h.wait_for("READY ");
    let mut i = h.request();
    assert_eq!(i.line(), "quit-accepted");
    h.wait_for("QUIT ");
    let st = h.child.wait().unwrap();
    assert!(st.success());
    let f = fs::File::open(h.data.join(instance_lock::LOCK_FILE)).unwrap();
    assert!(
        f.try_lock().is_ok(),
        "the lock is free after the polite quit"
    );
}

// Runs a long command in the built-in terminal, approving its card first, and waits until the server reports it.
fn busy_terminal(ready: &Value) {
    let (url, token) = (
        ready["url"].as_str().unwrap(),
        ready["token"].as_str().unwrap(),
    );
    let post = |path: &str, body: Value| -> Value {
        let r = http_frame::request(url, "POST", path, token, Some(&body.to_string())).unwrap();
        serde_json::from_slice(&r.body).unwrap()
    };
    let spawned = post("/api/pty/spawn", serde_json::json!({}));
    let mut write =
        serde_json::json!({"session_id": spawned["session"]["session_id"], "command": "sleep 60"});
    let asked = post("/api/pty/write", write.clone());
    if let Some(id) = asked["approval"]["approval_id"].as_str() {
        post(
            &format!("/api/approvals/{id}/allow_once"),
            serde_json::json!({"actor_role": "human", "reason": "test"}),
        );
        write["approval_id"] = id.into();
        post("/api/pty/write", write);
    }
    let deadline = Instant::now() + Duration::from_secs(15);
    // the shell's own start-up also counts as a running program, so the state must hold
    while !(0..3).all(|_| {
        std::thread::sleep(Duration::from_millis(300));
        fetch_busy(url, token, Duration::from_secs(4)) == ["terminal"]
    }) {
        assert!(Instant::now() < deadline, "terminal never reported busy");
    }
}

#[test]
fn contract_quit_request_negative_busy_or_interrupted_request_keeps_the_app_running() {
    let mut h = Headless::start("busy");
    let ready: Value = serde_json::from_str(&h.wait_for("READY ")["READY ".len()..]).unwrap();
    busy_terminal(&ready);
    assert_eq!(h.request().line(), "quit-declined busy:terminal");
    assert!(
        h.child.try_wait().unwrap().is_none(),
        "a busy app keeps running"
    );

    // interrupted installer after confirm: the app hears it and keeps running
    let j = h.request();
    drop(j);
    h.wait_for("QUIT_REQUEST ");
    std::thread::sleep(Duration::from_millis(300));
    assert!(h.child.try_wait().unwrap().is_none());
}

#[test]
fn contract_quit_request_positive_installer_and_app_compute_the_same_socket() {
    let dir = tmp("sock");
    let runtime = dir.join("rt");
    instance_lock::ensure_private_dir(&runtime).unwrap();
    let deep = dir.join("d".repeat(90));
    fs::create_dir_all(&deep).unwrap();
    for (data, rt) in [
        (&dir, None),
        (&deep, Some(runtime.as_path())),
        (&deep, None),
    ] {
        assert_eq!(
            auto_quit::wake_socket_path(data, rt),
            instance_lock::wake_socket_path(data, rt).ok()
        );
    }
    assert!(auto_quit::wake_socket_path(&deep, Some(&runtime)).is_some());
    let _ = fs::remove_dir_all(&dir);
}

fn put_program(path: &Path, body: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, body).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

// RATIONALE: an app with the real layout whose programs only answer the installer's start-up probe.
fn scripted_app(app: &Path, marker: &str) {
    let macos = app.join("Contents/MacOS");
    put_program(
        &macos.join("studio-desktop"),
        &format!("#!/bin/sh\n# {marker}\nd=$(cd \"$(dirname \"$0\")\" && pwd)\nprintf '{{\"ok\":true,\"server_bin\":\"%s/studio-server\",\"web_dir_ready\":true}}\\n' \"$d\"\n"),
    );
    for name in ["studio-server", "studio-websnap", "studio-hyperdive"] {
        put_program(&macos.join(name), &format!("#!/bin/sh\necho {marker}\n"));
    }
    put_program(
        &app.join("Contents/Helpers/HyperDive.app/Contents/MacOS/HyperDive"),
        "#!/bin/sh\n",
    );
    fs::write(app.join("Contents/Info.plist"), marker).unwrap();
    let web = app.join("Contents/Resources/web/assets");
    fs::create_dir_all(&web).unwrap();
    fs::write(web.join("app.js"), marker).unwrap();
    fs::write(web.join("../index.html"), marker).unwrap();
}

struct Update {
    dir: PathBuf,
    target: PathBuf,
    candidate: PathBuf,
    gate: ReleaseGateInput,
}

impl Update {
    // The installed copy runs the real studio-desktop; the candidate is a scripted newer version.
    fn prepare(tag: &str) -> Self {
        let dir = tmp(tag);
        let target = dir.join("apps/AK Studio Next.app");
        scripted_app(&target, "v1");
        fs::copy(
            env!("CARGO_BIN_EXE_studio-desktop"),
            target.join("Contents/MacOS/studio-desktop"),
        )
        .unwrap();
        let next = dir.join("src/AK Studio Next.app");
        scripted_app(&next, "v2");
        let candidate = dir.join("candidate");
        let hashes = write_candidate_bundle(&next, &candidate, "sig")
            .unwrap()
            .hashes;
        let gate = ReleaseGateInput {
            tool_verdict: ReleaseVerdict::Pass,
            product_verdict: ReleaseVerdict::Pass,
            verified_bundle: hashes.clone(),
            candidate_bundle: hashes,
            signing_trust: SigningTrustClass::AppleTrusted,
            designated_requirement_present: true,
            e_release_check: ReleaseVerdict::Pass,
            release_auth: ReleaseAuthStatus::ValidPreAuth,
            rollback_verified: true,
            installer_entrypoint: ALLOWED_INSTALLER_ENTRYPOINT.to_string(),
            skip_verify_requested: false,
        };
        Self {
            dir,
            target,
            candidate,
            gate,
        }
    }
    fn app(&self) -> Headless {
        Headless::start_from(
            self.dir.clone(),
            &self.target.join("Contents/MacOS/studio-desktop"),
        )
    }
    fn marker(&self) -> String {
        fs::read_to_string(self.target.join("Contents/Info.plist")).unwrap()
    }
    fn install(
        &self,
        key: &str,
        hook: &dyn Fn(InstallStep),
    ) -> Result<InstallReceipt, InstallerError> {
        ControlledReleaseExecutor::new().execute_with_hook(
            &InstallRequest {
                idempotency_key: key,
                candidate_bundle_dir: &self.candidate,
                target_app_dir: &self.target,
                user_data_dir: &self.dir.join("server-data"),
                desktop_data_dir: &self.dir.join("data"),
                staging_root: &self.dir.join("staging"),
                gate_input: &self.gate,
                allow_system_applications: false,
                fault_injection: FaultInjection::None,
                run_real_launch_probe: true,
                probe_timeout: Duration::from_secs(60),
            },
            hook,
        )
    }
}

#[test]
fn contract_quit_request_positive_installing_over_the_open_app_quits_it_and_upgrades() {
    let up = Update::prepare("upgrade");
    let mut h = up.app();
    h.wait_for("READY ");
    let second = std::sync::Mutex::new(String::new());
    let receipt = up
        .install("v2", &|step| {
            if step == InstallStep::Swapped {
                let out = Command::new(env!("CARGO_BIN_EXE_studio-desktop"))
                    .arg("--headless")
                    .env("HOME", &up.dir)
                    .env("STUDIO_DESKTOP_DATA_DIR", &h.data)
                    .stdin(Stdio::null())
                    .output()
                    .unwrap();
                *second.lock().unwrap() = String::from_utf8_lossy(&out.stdout).into_owned();
            }
        })
        .unwrap();
    assert_eq!(receipt.phase, RollbackPhase::Upgrade);
    assert_eq!(up.marker(), "v2");
    assert_eq!(
        receipt.before_userdata_sha, receipt.after_userdata_sha,
        "read after the app finished writing"
    );
    let quit = h.wait_for("QUIT ");
    assert!(
        quit.contains("\"survivors\":[]") || quit.contains("\"survivors\":0"),
        "{quit}"
    );
    assert!(h.child.wait().unwrap().success(), "it quit by itself");
    let second = second.into_inner().unwrap();
    assert!(
        second.contains("woke=false") && second.contains("INSTALLING "),
        "{second}"
    );
    assert!(!h.sock().exists(), "nothing answers after the install");
    let f = fs::File::open(h.data.join(instance_lock::LOCK_FILE)).unwrap();
    assert!(f.try_lock().is_ok());
}

#[test]
fn contract_quit_request_negative_busy_app_bad_candidate_or_closed_gate_keep_the_app_open() {
    let mut up = Update::prepare("keep");
    let mut h = up.app();
    let ready: Value = serde_json::from_str(&h.wait_for("READY ")["READY ".len()..]).unwrap();

    // neither a candidate that fails its check nor a closed gate reaches the app
    let index = up
        .candidate
        .join("AK Studio Next.app/Contents/Resources/web/index.html");
    let good = fs::read(&index).unwrap();
    fs::write(&index, b"tampered").unwrap();
    assert!(matches!(
        up.install("bad", &|_| {}),
        Err(InstallerError::CandidateVerificationFailed(_)
            | InstallerError::CandidateToctouMismatch(_))
    ));
    fs::write(&index, good).unwrap();
    up.gate.product_verdict = ReleaseVerdict::Unverified;
    assert!(!up.install("denied", &|_| {}).unwrap().decision.allowed);
    up.gate.product_verdict = ReleaseVerdict::Pass;
    assert!(h.child.try_wait().unwrap().is_none());
    while let Ok(l) = h.lines.try_recv() {
        assert!(!l.starts_with("QUIT"), "{l}");
    }

    busy_terminal(&ready);
    let err = up.install("busy", &|_| {}).unwrap_err();
    assert!(
        matches!(&err, InstallerError::AppQuitDeclined(r) if r == "busy:terminal"),
        "{err:?}"
    );
    let msg = err.user_message().unwrap();
    assert!(
        msg.contains("没有安装") && msg.contains("Not installed"),
        "{msg}"
    );
    assert_eq!(up.marker(), "v1");
    assert!(
        h.child.try_wait().unwrap().is_none(),
        "the app keeps running"
    );
}

#[test]
fn contract_quit_request_positive_finishing_an_interrupted_install_asks_the_open_app_too() {
    let mut up = Update::prepare("recover");
    fs::create_dir_all(up.dir.join("data")).unwrap();
    fs::write(up.dir.join("data/instance.lock"), b"").unwrap();
    // cut off before the new app is in place: the journal stays and the old app is still there
    let cut = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        up.install("cut", &|step| {
            assert!(step != InstallStep::CandidateStaged, "cut off here")
        })
    }));
    assert!(cut.is_err());
    assert!(up.dir.join("staging/install_journal.json").is_file());

    let mut h = up.app();
    h.wait_for("READY ");
    up.gate.product_verdict = ReleaseVerdict::Unverified;
    let err = up.install("denied", &|_| {}).unwrap_err();
    assert!(matches!(err, InstallerError::AppStillRunning(_)), "{err:?}");
    assert!(
        h.child.try_wait().unwrap().is_none(),
        "a closed gate never asks the app to quit"
    );

    up.gate.product_verdict = ReleaseVerdict::Pass;
    let receipt = up.install("again", &|_| {}).unwrap();
    assert!(receipt
        .recovered_previous_run
        .is_some_and(|r| r.starts_with("cut:")));
    assert_eq!(receipt.phase, RollbackPhase::Upgrade);
    assert_eq!(up.marker(), "v2");
    assert!(h.child.wait().unwrap().success(), "it quit by itself");
}
