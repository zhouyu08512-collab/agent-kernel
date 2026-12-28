use serde_json::Value;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};
use studio_desktop::http_frame;
use studio_desktop::proc_tree::{descendants, snapshot, ProcInfo};

// RATIONALE: these tests run the real studio-desktop (headless) and studio-server binaries with an isolated data dir and random port, and only ever signal pids they spawned.
fn root() -> PathBuf {
    fs::canonicalize(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")).unwrap()
}

fn target_dir() -> PathBuf {
    std::env::var_os("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| root().join("target"))
}

struct Shell {
    child: Child,
    stdin: Option<ChildStdin>,
    lines: mpsc::Receiver<String>,
    seen: Vec<String>,
    data: PathBuf,
    work: PathBuf,
}

fn env_for(cmd: &mut Command, data: &Path, work: &Path) {
    cmd.env("STUDIO_DESKTOP_DATA_DIR", data)
        .env("STUDIO_DESKTOP_WORKSPACE", work.join("proj"))
        .env("STUDIO_DESKTOP_SERVER_DATA_DIR", work.join("server-data"))
        .env(
            "STUDIO_DESKTOP_SERVER_BIN",
            target_dir().join("debug/studio-server"),
        )
        .env("STUDIO_DESKTOP_NOTIFIER", "/usr/bin/true");
}

impl Shell {
    fn start(tag: &str) -> Self {
        let data = PathBuf::from(format!("/tmp/sn-805-{}-{tag}", std::process::id()));
        let work = target_dir().join(format!("tmp/dev805-proc-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&data);
        let _ = fs::remove_dir_all(&work);
        fs::create_dir_all(work.join("proj")).unwrap();
        Command::new("git")
            .args(["init", "-q"])
            .current_dir(work.join("proj"))
            .output()
            .unwrap();
        assert!(
            target_dir().join("debug/studio-server").is_file(),
            "build studio-server first"
        );
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_studio-desktop"));
        cmd.arg("--headless")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        env_for(&mut cmd, &data, &work);
        let mut child = cmd.spawn().unwrap();
        let stdin = child.stdin.take();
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
            stdin,
            lines: rx,
            seen: Vec::new(),
            data,
            work,
        }
    }

    fn wait_for(&mut self, prefix: &str, timeout: Duration) -> String {
        let deadline = Instant::now() + timeout;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.lines.recv_timeout(left) {
                Ok(l) => {
                    self.seen.push(l.clone());
                    if l.starts_with(prefix) {
                        return l;
                    }
                }
                Err(_) => panic!("timeout waiting for {prefix}; seen: {:#?}", self.seen),
            }
        }
    }

    fn ready(&mut self, timeout: Duration) -> Value {
        let l = self.wait_for("READY ", timeout);
        serde_json::from_str(&l["READY ".len()..]).unwrap()
    }

    fn send(&mut self, s: &str) {
        let w = self.stdin.as_mut().unwrap();
        writeln!(w, "{s}").unwrap();
        w.flush().unwrap();
    }
}

impl Drop for Shell {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = fs::remove_dir_all(&self.data);
        let _ = fs::remove_dir_all(&self.work);
    }
}

fn alive(id: &(u32, String)) -> bool {
    snapshot()
        .iter()
        .any(|p| !p.zombie && p.pid == id.0 && p.start == id.1)
}

fn tree(pid: u32) -> Vec<ProcInfo> {
    let snap = snapshot();
    let mut t = descendants(&snap, pid);
    if let Some(me) = snap.iter().find(|p| p.pid == pid) {
        t.push(me.clone());
    }
    t
}

fn kill9(pid: u32) {
    Command::new("/bin/kill")
        .args(["-KILL", &pid.to_string()])
        .status()
        .unwrap();
}

fn api(r: &Value, method: &str, path: &str, body: Option<&str>) -> (u16, Value) {
    let resp = http_frame::request(
        r["url"].as_str().unwrap(),
        method,
        path,
        r["token"].as_str().unwrap(),
        body,
    )
    .unwrap();
    (
        resp.status,
        serde_json::from_slice(&resp.body).unwrap_or(Value::Null),
    )
}

fn start_children(r: &Value) -> usize {
    let (st, _) = api(r, "POST", "/api/pty/spawn", Some("{}"));
    assert_eq!(st, 200, "pty spawn");
    let hd = target_dir().join("debug/studio-hyperdive").is_file();
    if hd {
        let (st, v) = api(r, "POST", "/api/hyperdive/start", Some("{}"));
        assert_eq!(st, 200, "hyperdive start {v}");
    }
    std::thread::sleep(Duration::from_millis(800));
    usize::from(hd)
}

#[test]
fn contract_desktop_process_positive_second_launch_wakes_first_and_exits() {
    let mut a = Shell::start("dbl");
    a.ready(Duration::from_secs(30));
    assert_eq!(
        fs::metadata(&a.data).unwrap().permissions().mode() & 0o777,
        0o700
    );
    assert_eq!(
        fs::metadata(a.data.join("instance.lock"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_studio-desktop"));
    cmd.arg("--headless")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    env_for(&mut cmd, &a.data, &a.work);
    let started = Instant::now();
    let out = cmd.output().unwrap();
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).trim(),
        "SECONDARY woke=true"
    );
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "second launch only wakes and exits"
    );
    a.wait_for("WAKE", Duration::from_secs(3));
    assert!(
        a.child.try_wait().unwrap().is_none(),
        "the first shell keeps running"
    );
}

#[test]
fn contract_desktop_process_positive_sigkill_server_self_heals_logs_redacted_and_quit_reaps_tree() {
    let mut s = Shell::start("heal");
    let r1 = s.ready(Duration::from_secs(30));
    let log = PathBuf::from(&s.wait_for("LOG ", Duration::from_secs(5))["LOG ".len()..]);
    let pid1 = r1["pid"].as_u64().unwrap() as u32;
    let started_daemon = start_children(&r1);
    let before: Vec<(u32, String)> = tree(pid1).iter().map(ProcInfo::identity).collect();
    assert!(
        before.len() >= 2 + started_daemon,
        "server plus children: {before:?}"
    );
    kill9(pid1);
    s.wait_for("EVENT server_exited", Duration::from_secs(5));
    let restarting = s.wait_for("EVENT server_restarting", Duration::from_secs(5));
    assert!(
        restarting.contains("attempt=1") && restarting.contains("delay_ms=1000"),
        "{restarting}"
    );
    let r2 = s.ready(Duration::from_secs(30));
    let pid2 = r2["pid"].as_u64().unwrap() as u32;
    assert_ne!(pid1, pid2);
    assert_ne!(r1["token"], r2["token"]);
    assert_eq!(
        r1["url"], r2["url"],
        "same origin, so saved preferences survive a restart"
    );
    assert!(
        before.iter().all(|id| !alive(id)),
        "every process of the killed server was swept"
    );
    let (st, _) = api(&r2, "GET", "/api/shell/identity", None);
    assert_eq!(st, 200);
    if started_daemon == 1 {
        let (_, hd) = api(&r2, "GET", "/api/hyperdive/status", None);
        assert_eq!(
            hd["session"]["running"], false,
            "the daemon started before the crash is not restarted: nothing is replayed"
        );
    }

    start_children(&r2);
    let live: Vec<(u32, String)> = tree(pid2).iter().map(ProcInfo::identity).collect();
    let port = r2["url"]
        .as_str()
        .unwrap()
        .rsplit(':')
        .next()
        .unwrap()
        .to_string();
    s.send("quit");
    let q: Value =
        serde_json::from_str(&s.wait_for("QUIT ", Duration::from_secs(10))["QUIT ".len()..])
            .unwrap();
    assert!(q["ms"].as_u64().unwrap() < 2000, "quit took {q}");
    assert_eq!(q["survivors"], serde_json::json!([]));
    assert!(
        live.iter().all(|id| !alive(id)),
        "quit left processes behind"
    );
    assert!(
        http_frame::request(
            &format!("http://127.0.0.1:{port}"),
            "GET",
            "/api/shell/identity",
            "x",
            None
        )
        .is_err(),
        "port is closed"
    );

    let text = fs::read_to_string(&log).unwrap();
    for secret in [r1["token"].as_str().unwrap(), r2["token"].as_str().unwrap()] {
        assert!(!text.contains(secret), "token leaked into the log");
    }
    assert!(
        text.contains("server_exited") && text.contains("server_ready"),
        "{text}"
    );
    assert_eq!(
        fs::metadata(&log).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert_eq!(
        fs::metadata(log.parent().unwrap())
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o700
    );
}

#[test]
fn contract_desktop_process_negative_fourth_crash_gives_up_until_manual_retry() {
    let mut s = Shell::start("giveup");
    let mut r = s.ready(Duration::from_secs(30));
    for attempt in 1..=3 {
        kill9(r["pid"].as_u64().unwrap() as u32);
        let line = s.wait_for("EVENT server_restarting", Duration::from_secs(5));
        assert!(line.contains(&format!("attempt={attempt}")), "{line}");
        r = s.ready(Duration::from_secs(40));
    }
    kill9(r["pid"].as_u64().unwrap() as u32);
    s.wait_for("EVENT server_gave_up", Duration::from_secs(5));
    std::thread::sleep(Duration::from_secs(2));
    assert!(
        !s.seen.iter().rev().take(2).any(|l| l.starts_with("READY")),
        "no automatic restart after the limit"
    );
    s.send("retry");
    let r = s.ready(Duration::from_secs(30));
    let (st, _) = api(&r, "GET", "/api/shell/identity", None);
    assert_eq!(st, 200, "manual retry brings up a verified server");
    s.send("quit");
    s.wait_for("QUIT ", Duration::from_secs(10));
}

#[test]
fn contract_desktop_process_negative_force_quit_shell_leaves_no_children() {
    let mut s = Shell::start("force");
    let r = s.ready(Duration::from_secs(30));
    let pid = r["pid"].as_u64().unwrap() as u32;
    start_children(&r);
    let live: Vec<(u32, String)> = tree(pid).iter().map(ProcInfo::identity).collect();
    kill9(s.child.id());
    let _ = s.child.wait();
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline && live.iter().any(alive) {
        std::thread::sleep(Duration::from_millis(50));
    }
    let left: Vec<_> = live.iter().filter(|id| alive(id)).collect();
    assert!(
        left.is_empty(),
        "after SIGKILL of the shell these survived 2 s: {left:?}"
    );
}
