use std::fs::{self, File};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use studio_release::auto_quit::{
    ask_app_to_quit, parse_open_files, InstallingAnswer, Limits, QuitRefusal,
};

const TMP_PREFIX: &str = "/tmp/sn-p02-aq-";

const QUICK: Limits = Limits {
    silence: Duration::from_secs(2),
    decision: Duration::from_secs(20),
    release: Duration::from_secs(2),
};

// RATIONALE: this test binary, copied to <target>/Contents/MacOS/studio-desktop and started from there, plays the running app: it holds the lock, answers on the socket and writes down every line it receives. It is a separate process, so the PID, start time, program and open-file checks are the real ones.
#[test]
fn child_fake_app() {
    let Ok(mode) = std::env::var("SN_FAKE_APP") else {
        return;
    };
    let data = PathBuf::from(std::env::var("SN_FAKE_DATA").expect("data"));
    let lock = File::create(data.join("instance.lock")).expect("lock");
    if mode == "no-lock" {
        // plays a process that only claims to be the app; the test itself holds the lock
        drop(lock);
    } else {
        lock.try_lock().expect("free");
        std::mem::forget(lock);
    }
    let listener = UnixListener::bind(data.join("instance.sock")).expect("bind");
    fs::write(data.join("ready"), b"").expect("ready");
    let note = |l: &str| {
        let mut f = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(data.join("received"))
            .expect("log");
        writeln!(f, "{l}").expect("log");
    };
    for conn in listener.incoming().flatten() {
        let mut r = BufReader::new(conn.try_clone().expect("clone"));
        let mut w = conn;
        let mut line = String::new();
        let _ = r.read_line(&mut line);
        note(line.trim());
        if mode == "old" || !line.starts_with("quit-request ") {
            continue;
        }
        let nonce = line["quit-request ".len()..].trim().to_string();
        let exe = match mode.as_str() {
            "other-exe" => PathBuf::from("/bin/sleep"),
            _ => fs::canonicalize(std::env::current_exe().expect("exe")).expect("canon"),
        };
        let pid = match mode.as_str() {
            "other-pid" => std::os::unix::process::parent_id(),
            _ => std::process::id(),
        };
        let _ = writeln!(
            w,
            "quit-identity {}",
            serde_json::json!({"pid": pid, "exe": exe})
        );
        line.clear();
        let _ = r.read_line(&mut line);
        if line.trim() != format!("quit-confirm {nonce}") {
            note("no-confirm");
            continue;
        }
        note("confirmed");
        match mode.as_str() {
            "polite" => {
                let _ = w.write_all(b"quit-waiting\nquit-accepted\n");
                std::process::exit(0);
            }
            "gone" => std::process::exit(0),
            "stubborn" => {
                let _ = w.write_all(b"quit-accepted\n");
            }
            "cancel" => {
                let _ = w.write_all(b"quit-declined user\n");
            }
            _ => {
                // silent: keeps the connection and says nothing until the installer leaves
                line.clear();
                let _ = r.read_line(&mut line);
                note("installer-left");
            }
        }
    }
}

struct App {
    child: Child,
    base: PathBuf,
    data: PathBuf,
    target: PathBuf,
}

impl App {
    fn start(mode: &str) -> Self {
        let base = PathBuf::from(format!("{TMP_PREFIX}{mode}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let data = base.join("数据");
        let target = base.join("应用/AK Studio Next.app");
        let program = target.join("Contents/MacOS/studio-desktop");
        fs::create_dir_all(&data).expect("data");
        fs::create_dir_all(program.parent().expect("p")).expect("target");
        fs::copy(std::env::current_exe().expect("exe"), &program).expect("copy");
        let child = Command::new(&program)
            .args(["--exact", "child_fake_app", "--nocapture"])
            .env("SN_FAKE_APP", mode)
            .env("SN_FAKE_DATA", &data)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn");
        let app = Self {
            child,
            base,
            data,
            target,
        };
        let deadline = Instant::now() + Duration::from_secs(20);
        while !app.data.join("ready").exists() {
            assert!(Instant::now() < deadline, "{mode}: fake app did not start");
            std::thread::sleep(Duration::from_millis(20));
        }
        app
    }

    fn ask(&self, target: &Path) -> (Result<(), QuitRefusal>, File, Vec<String>) {
        let file = File::open(self.data.join("instance.lock")).expect("lock file");
        let said = Mutex::new(Vec::new());
        let result = ask_app_to_quit(&file, &self.data, target, QUICK, &|m| {
            said.lock().expect("said").push(m.to_string());
        });
        (result, file, said.into_inner().expect("said"))
    }

    fn received(&self) -> String {
        fs::read_to_string(self.data.join("received")).unwrap_or_default()
    }

    fn alive(&mut self) -> bool {
        self.child.try_wait().expect("wait").is_none()
    }
}

impl Drop for App {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        assert!(self.base.to_string_lossy().starts_with(TMP_PREFIX));
        let _ = fs::remove_dir_all(&self.base);
    }
}

fn cannot(why: &str) -> Result<(), QuitRefusal> {
    Err(QuitRefusal::CannotAsk(why.to_string()))
}

#[test]
fn contract_auto_quit_positive_the_installed_copy_quits_by_itself_and_the_lock_is_taken() {
    for mode in ["polite", "gone"] {
        let mut app = App::start(mode);
        let (result, file, said) = app.ask(&app.target);
        assert_eq!(result, Ok(()), "{mode}");
        assert!(app.child.wait().expect("exit").success(), "{mode}");
        let other = File::open(app.data.join("instance.lock")).expect("open");
        assert!(other.try_lock().is_err(), "the caller now holds the lock");
        drop(file);
        assert!(said[0].contains("请切到 AK Studio Next 窗口确认"));
        assert_eq!(said.len(), if mode == "polite" { 2 } else { 1 });
    }
}

#[test]
fn contract_auto_quit_negative_a_process_that_is_not_the_installed_copy_is_never_confirmed() {
    for (mode, why) in [
        ("other-exe", "another_copy_is_running"),
        ("other-pid", "process_runs_another_program"),
        ("no-lock", "process_does_not_hold_the_lock"),
    ] {
        let mut app = App::start(mode);
        assert_eq!(app.ask(&app.target).0, cannot(why), "{mode}");
        std::thread::sleep(Duration::from_millis(200));
        assert!(app.received().ends_with("no-confirm\n"), "{mode}");
        assert!(app.alive(), "{mode}");
    }
    // the real app, but installed somewhere else than the place being updated
    let mut app = App::start("polite");
    let elsewhere = app.base.join("elsewhere/AK Studio Next.app");
    let program = elsewhere.join("Contents/MacOS/studio-desktop");
    fs::create_dir_all(program.parent().expect("p")).expect("mkdir");
    fs::write(&program, b"x").expect("write");
    assert_eq!(app.ask(&elsewhere).0, cannot("another_copy_is_running"));
    assert!(app.alive());
}

#[test]
fn contract_auto_quit_negative_refusals_and_time_limits_never_stop_the_app() {
    let declined = Err(QuitRefusal::Declined("user".to_string()));
    let stuck = |pid| {
        Err(QuitRefusal::DidNotQuit {
            pid,
            waited_secs: 2,
        })
    };
    for mode in ["cancel", "stubborn", "silent", "old"] {
        let mut app = App::start(mode);
        let (result, file, _) = app.ask(&app.target);
        let expected = match mode {
            "cancel" => declined.clone(),
            "stubborn" => stuck(app.child.id()),
            "silent" => cannot("app_stopped_answering"),
            _ => cannot("not_supported_by_running_version"),
        };
        assert_eq!(result, expected, "{mode}");
        assert!(file.try_lock().is_err(), "{mode}: the app still holds it");
        assert!(app.alive(), "{mode}");
        assert!(
            !app.received().contains("wake"),
            "{mode}: never brought forward"
        );
        if mode == "silent" {
            std::thread::sleep(Duration::from_millis(200));
            assert!(app.received().ends_with("installer-left\n"));
        }
    }
}

#[test]
fn contract_auto_quit_positive_opening_the_app_during_an_install_hears_why() {
    let dir = PathBuf::from(format!("{TMP_PREFIX}answer-{}", std::process::id()));
    fs::create_dir_all(&dir).expect("dir");
    let sock = dir.join("instance.sock");
    fs::write(&sock, b"left over from a crash").expect("stale");
    let ask = |l: &str| {
        let mut s = UnixStream::connect(&sock).expect("connect");
        writeln!(s, "{l}").expect("send");
        let mut a = String::new();
        let _ = BufReader::new(s).read_line(&mut a);
        a
    };
    let answer = InstallingAnswer::start(&dir).expect("answer");
    assert_eq!(ask("wake"), "installing\n");
    assert_eq!(ask("quit-request 00112233445566778899aabbccddeeff"), "");
    drop(answer);
    assert!(!sock.exists(), "removed when the install ends");
    // a socket that belongs to someone else by then is left alone
    let answer = InstallingAnswer::start(&dir).expect("answer");
    fs::rename(&sock, dir.join("moved")).expect("move");
    let theirs = UnixListener::bind(&sock).expect("bind");
    drop(answer);
    assert!(sock.exists());
    drop(theirs);
    fs::remove_dir_all(&dir).expect("clean");
}

#[test]
fn contract_auto_quit_positive_open_file_listing_is_read_by_device_and_inode() {
    let listing = "p42\nfcwd\nD0x10\ni1\nn/\nftxt\nD0x10\ni7\nn/a\\xe4\nftxt\nD0x10\ni8\nn/lib\nf3\nD0x11\ni9\nn/lock\nf4\ni5\n";
    let (program, opened) = parse_open_files(listing);
    assert_eq!(program, Some((16, 7)), "the first program entry");
    assert_eq!(
        opened,
        [(16, 1), (17, 9)],
        "entries without a device are skipped"
    );
    assert_eq!(parse_open_files(""), (None, vec![]));
}
