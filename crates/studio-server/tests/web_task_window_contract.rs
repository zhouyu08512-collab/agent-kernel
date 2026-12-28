use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};
use studio_glacier::estop_controller::DirectEStopController;
use studio_server::web_task_window::{open, shell_beside};

fn shell(tag: &str, body: &str) -> (PathBuf, PathBuf) {
    let dir = std::env::temp_dir().join(format!("sn-web-{tag}-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let bin = dir.join("studio-desktop");
    fs::write(
        &bin,
        format!("#!/bin/bash\necho \"$@\" > \"$0.args\"\necho \"$STUDIO_TASK_WINDOW_HEARTBEAT\" > \"$0.heartbeat\"\n{body}\n"),
    )
    .unwrap();
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
    (dir, bin)
}

fn running(pid: u32) -> bool {
    let out = Command::new("ps")
        .args(["-o", "stat=", "-p", &pid.to_string()])
        .output()
        .unwrap();
    let stat = String::from_utf8_lossy(&out.stdout).trim().to_string();
    !stat.is_empty() && !stat.starts_with('Z')
}

fn ends(pid: u32) -> bool {
    let until = Instant::now() + Duration::from_secs(2);
    while Instant::now() < until {
        if !running(pid) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    false
}

const OPENED: &str = r#"echo "{\"event\":\"open\",\"pid\":$$,\"content_top\":28}""#;

#[test]
fn contract_web_task_window_positive_waits_for_the_page_and_closes_with_the_task() {
    let body = format!("{OPENED}\nsleep 0.3\necho '{{\"event\":\"loaded\"}}'\nsleep 30");
    let (dir, bin) = shell("ok", &body);
    assert_eq!(
        shell_beside(&dir.join("studio-hyperdive")),
        Some(bin.clone())
    );
    let estop = Arc::new(DirectEStopController::new(1));
    let started = Instant::now();
    let window = open(&bin, "https://example.com/game", &estop, &dir).unwrap();
    assert!(started.elapsed() >= Duration::from_millis(300));
    assert_eq!(window.content_top, 28.0);
    let args = fs::read_to_string(dir.join("studio-desktop.args")).unwrap();
    assert_eq!(args.trim(), "--web-task https://example.com/game");
    let pid = window.pid;
    assert!(running(pid));
    drop(window);
    assert!(ends(pid));

    let window = open(&bin, "https://example.com/", &estop, &dir).unwrap();
    assert!(!window.address_ready);
    estop.trigger_estop("user".to_string());
    assert!(ends(window.pid));
    fs::remove_dir_all(&dir).unwrap();

    // Interactive address-bar flow: window emits `address_ready` so HyperDive can physically type URL + Return.
    let addr_body = format!("{OPENED}\necho '{{\"event\":\"address_ready\"}}'\nsleep 30");
    let (addr_dir, addr_bin) = shell("addr", &addr_body);
    let estop2 = Arc::new(DirectEStopController::new(1));
    let addr_win = open(&addr_bin, "http://localhost:3000/app", &estop2, &addr_dir).unwrap();
    assert!(addr_win.address_ready);
    assert_eq!(
        fs::read_to_string(addr_bin.with_extension("heartbeat"))
            .unwrap()
            .trim(),
        addr_dir.join("stream.json").to_str().unwrap()
    );
    assert_eq!(addr_win.content_top, 28.0);
    let addr_pid = addr_win.pid;
    drop(addr_win);
    assert!(ends(addr_pid));
    fs::remove_dir_all(&addr_dir).unwrap();
}

#[test]
fn contract_web_task_window_negative_a_closed_or_foreign_window_is_refused() {
    let cases = [
        ("gone", "exit 1".to_string(), "web_window_closed"),
        ("early", format!("{OPENED}\nexit 0"), "web_window_closed"),
        (
            "other",
            r#"echo '{"event":"open","pid":1,"content_top":0}'; sleep 30"#.to_string(),
            "web_window_identity_mismatch",
        ),
    ];
    for (tag, body, want) in cases {
        let (dir, bin) = shell(tag, &body);
        let estop = Arc::new(DirectEStopController::new(1));
        assert_eq!(open(&bin, "https://a.b/", &estop, &dir).unwrap_err(), want);
        fs::remove_dir_all(&dir).unwrap();
    }
    assert_eq!(
        shell_beside(Path::new("/nonexistent/studio-hyperdive")),
        None
    );
}
