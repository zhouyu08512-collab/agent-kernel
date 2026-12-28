use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use studio_desktop::bridge::{
    banner_script, parse_ipc, reload_script, restart_url, session_init_script, IpcMessage,
};
use studio_desktop::folder_pick::validate;
use studio_desktop::http_frame::parse_response;
use studio_desktop::instance_lock::{acquire, Acquire};
use studio_desktop::notifier::{Notifier, NotifyKind, NotifyOutcome, NotifySink};
use studio_desktop::proc_tree::{bundle_members, descendants, parse_ps};
use studio_desktop::redact::redact_line;
use studio_desktop::restart_policy::{Decision, RestartPolicy};
use studio_desktop::rotating_log::RotatingLog;
use studio_desktop::supervisor::{parse_ready_line, preferred_port, verify_identity, ReadyLine};

fn tmp(tag: &str) -> PathBuf {
    let root = fs::canonicalize(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")).unwrap();
    let d = root.join(format!("target/tmp/dev805-{tag}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

// RATIONALE: unix socket paths are limited to 104 bytes on macOS, so lock tests use a short /tmp dir named with this test process id.
fn short_tmp(tag: &str) -> PathBuf {
    let d = PathBuf::from(format!("/tmp/sn-805-{}-{tag}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

fn mode(p: &std::path::Path) -> u32 {
    fs::metadata(p).unwrap().permissions().mode() & 0o777
}

#[test]
fn contract_restart_policy_positive_backs_off_1_3_8_then_window_resets() {
    let mut p = RestartPolicy::default();
    let t0 = Instant::now();
    assert_eq!(
        p.on_crash(t0),
        Decision::RestartAfter(Duration::from_secs(1))
    );
    assert_eq!(
        p.on_crash(t0 + Duration::from_secs(10)),
        Decision::RestartAfter(Duration::from_secs(3))
    );
    assert_eq!(
        p.on_crash(t0 + Duration::from_secs(20)),
        Decision::RestartAfter(Duration::from_secs(8))
    );
    assert_eq!(
        p.on_crash(t0 + Duration::from_secs(301)),
        Decision::RestartAfter(Duration::from_secs(8)),
        "the oldest restart left the 300 s window"
    );
    p.reset();
    assert_eq!(
        p.on_crash(t0 + Duration::from_secs(302)),
        Decision::RestartAfter(Duration::from_secs(1))
    );
}

#[test]
fn contract_restart_policy_negative_fourth_crash_in_window_gives_up() {
    let mut p = RestartPolicy::default();
    let t0 = Instant::now();
    for i in 0..3 {
        assert!(matches!(
            p.on_crash(t0 + Duration::from_secs(i)),
            Decision::RestartAfter(_)
        ));
    }
    assert_eq!(p.on_crash(t0 + Duration::from_secs(299)), Decision::GiveUp);
    assert_eq!(
        p.on_crash(t0 + Duration::from_secs(299)),
        Decision::GiveUp,
        "giving up does not consume budget"
    );
}

#[test]
fn contract_redact_positive_masks_tokens_keys_and_conversation_bodies() {
    let token = "a1b2c3d4e5f60718293a4b5c6d7e8f90a1b2c3d4e5f60718".to_string();
    let line = format!(
        r#"STUDIO_SERVER_READY={{"url":"http://127.0.0.1:5000","token":"{token}","instance":"00112233445566778899aabbccddeeff"}}"#
    );
    let out = redact_line(&line, std::slice::from_ref(&token));
    assert!(
        !out.contains(&token) && !out.contains("00112233445566778899aabbccddeeff"),
        "{out}"
    );
    assert!(out.contains("http://127.0.0.1:5000"));
    for (raw, leak) in [
        (
            "Authorization: Bearer abcdefghijklmnop.qrstu",
            "abcdefghijklmnop",
        ),
        (
            "calling with api_key=sk-live-1234567890abcdef",
            "1234567890abcdef",
        ),
        ("OPENAI sk-proj-AAAABBBBCCCCDDDD", "AAAABBBBCCCCDDDD"),
        (
            r#"{"role":"user","content":"我的银行卡密码是 123456"}"#,
            "银行卡",
        ),
        (r#"{"prompt":"secret plan for launch"}"#, "secret plan"),
        (
            "GET /api/x?token=deadbeefdeadbeef HTTP/1.1",
            "deadbeefdeadbeef",
        ),
        ("ghp_ABCDEFGHIJKLMNOPQRSTUVWXYZ012345", "ABCDEFGHIJKLMNOP"),
    ] {
        let out = redact_line(raw, &[]);
        assert!(!out.contains(leak), "{raw} -> {out}");
    }
    assert!(redact_line(r#"{"content":"abc"}"#, &[]).contains("len=3"));
    let keep = "workspace 1b4e28ba-2fa1-11d2-883f-0016d3cca427 at /Users/me/projects/demo";
    assert_eq!(
        redact_line(keep, &[]),
        keep,
        "uuids and ordinary paths stay readable"
    );
}

#[test]
fn contract_redact_negative_long_lines_are_truncated() {
    let out = redact_line(&"x ".repeat(5000), &[]);
    assert!(out.ends_with("…[truncated]") && out.chars().count() < 4100);
}

#[test]
fn contract_rotating_log_positive_modes_and_rotation_at_limit() {
    let d = tmp("log").join("logs");
    fs::create_dir_all(&d).unwrap();
    fs::set_permissions(&d, fs::Permissions::from_mode(0o755)).unwrap();
    let mut log = RotatingLog::open_with_limit(&d, 100).unwrap();
    assert_eq!(mode(&d), 0o700, "a loose existing dir is tightened");
    assert_eq!(mode(log.path()), 0o600);
    for i in 0..10 {
        log.write_line(&format!("line {i} ........")).unwrap();
    }
    let rotated = d.join("sidecar-studio.log.1");
    assert!(rotated.exists());
    assert_eq!(mode(&rotated), 0o600);
    assert!(fs::metadata(log.path()).unwrap().len() <= 100);
    assert!(fs::metadata(&rotated).unwrap().len() <= 100);
}

#[test]
fn contract_rotating_log_negative_symlinked_log_refused() {
    let d = tmp("logsym");
    let real = d.join("real");
    fs::create_dir_all(&real).unwrap();
    std::os::unix::fs::symlink(&real, d.join("logs")).unwrap();
    assert!(RotatingLog::open(&d.join("logs")).is_err());
}

#[test]
fn contract_http_frame_positive_exact_content_length() {
    let r = parse_response(b"HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: 11\r\n\r\n{\"ok\":true}").unwrap();
    assert_eq!(
        (r.status, r.body.as_slice()),
        (200, b"{\"ok\":true}".as_slice())
    );
}

#[test]
fn contract_http_frame_negative_missing_short_duplicate_or_chunked() {
    assert_eq!(
        parse_response(b"HTTP/1.1 200 OK\r\n\r\n{}"),
        Err("http_missing_content_length")
    );
    assert_eq!(
        parse_response(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\n{}"),
        Err("http_content_length_mismatch")
    );
    assert_eq!(
        parse_response(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nContent-Length: 2\r\n\r\n{}"),
        Err("http_duplicate_content_length")
    );
    assert_eq!(
        parse_response(
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n2\r\n{}\r\n0\r\n\r\n"
        ),
        Err("http_chunked_refused")
    );
    assert_eq!(
        parse_response(b"SSH-2.0-OpenSSH\r\n\r\n"),
        Err("http_bad_status_line")
    );
}

#[test]
fn contract_supervisor_negative_nonce_or_pid_mismatch_refused_before_any_http() {
    let r = ReadyLine {
        url: "http://127.0.0.1:1".into(),
        token: "t".repeat(20),
        instance: Some("aa".repeat(16)),
        pid: Some(42),
    };
    assert_eq!(
        verify_identity(&r, &"bb".repeat(16), 42),
        Err("identity_nonce_mismatch".into())
    );
    assert_eq!(
        verify_identity(&r, &"aa".repeat(16), 43),
        Err("identity_pid_mismatch".into())
    );
    let legacy = parse_ready_line(
        r#"STUDIO_SERVER_READY={"url":"http://127.0.0.1:5000","token":"abcdef0123456789"}"#,
    )
    .unwrap();
    assert_eq!(
        verify_identity(&legacy, &"aa".repeat(16), 1),
        Err("identity_nonce_mismatch".into()),
        "a server without the nonce is never adopted"
    );
    assert!(parse_ready_line(
        r#"STUDIO_SERVER_READY={"url":"http://0.0.0.0:5000","token":"abcdef0123456789"}"#
    )
    .is_none());
}

#[test]
fn contract_supervisor_positive_ready_line_fields() {
    let r = parse_ready_line(r#"STUDIO_SERVER_READY={"url":"http://127.0.0.1:5000","token":"abcdef0123456789","instance":"ff00","pid":77}"#).unwrap();
    assert_eq!((r.instance.as_deref(), r.pid), (Some("ff00"), Some(77)));
}

#[test]
fn contract_instance_lock_positive_private_modes_and_second_acquire_is_secondary() {
    let base = short_tmp("lock");
    let d = base.join("data");
    let Acquire::Primary(lock) = acquire(&d).unwrap() else {
        panic!("first must be primary")
    };
    assert_eq!(mode(&d), 0o700);
    assert_eq!(mode(&d.join("instance.lock")), 0o600);
    assert_eq!(
        fs::symlink_metadata(lock.socket_path())
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
    let woke = Arc::new(Mutex::new(0));
    let w = woke.clone();
    lock.serve_wakes(move || *w.lock().unwrap() += 1).unwrap();
    match acquire(&d).unwrap() {
        Acquire::Secondary { woke, .. } => assert!(woke),
        Acquire::Primary(_) => panic!("second must not become primary"),
    }
    assert_eq!(*woke.lock().unwrap(), 1);
    drop(lock);
    assert!(
        matches!(acquire(&d).unwrap(), Acquire::Primary(_)),
        "released lock is reusable"
    );
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn contract_instance_lock_negative_symlinked_dir_refused() {
    let d = short_tmp("locksym");
    fs::create_dir_all(d.join("real")).unwrap();
    std::os::unix::fs::symlink(d.join("real"), d.join("data")).unwrap();
    assert!(acquire(&d.join("data")).is_err());
    let _ = fs::remove_dir_all(&d);
}

#[test]
fn contract_bridge_positive_known_messages_and_restart_url() {
    assert_eq!(parse_ipc(r#"{"type":"retry"}"#), Some(IpcMessage::Retry));
    assert_eq!(
        parse_ipc(r#"{"type":"pick_folder"}"#),
        Some(IpcMessage::PickFolder)
    );
    assert_eq!(
        parse_ipc(r#"{"type":"notify","kind":"task_done"}"#),
        Some(IpcMessage::Notify("task_done".into()))
    );
    assert_eq!(
        restart_url("http://127.0.0.1:9/", "abc-DEF_1"),
        "http://127.0.0.1:9/#token=abc-DEF_1"
    );
    assert_eq!(
        reload_script("abc-1'\"</script>"),
        "history.replaceState(null,'',\"/#token=abc-1script\");location.reload();"
    );
}

// RATIONALE: osascript runs the script on JavaScriptCore, the engine of the real window, without opening anything on screen.
fn injected_session(origin: &str, hash: &str, stored: &str, framed: bool) -> (String, String) {
    let script = session_init_script("http://127.0.0.1:9", "first-token-1");
    let page = format!(
        "var kept={stored:?};var window={{}};window.top={top};\
         var location={{origin:{origin:?},hash:{hash:?}}};\
         var sessionStorage={{getItem:function(){{return kept||null}},setItem:function(k,v){{kept=v}}}};\
         {script}\
         var s=window.__STUDIO_SESSION__;(s?s.apiBase+' '+s.token:'none')+'|'+kept;",
        top = if framed { "{}" } else { "window" },
    );
    let out = std::process::Command::new("/usr/bin/osascript")
        .args(["-l", "JavaScript", "-e", &page])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let text = String::from_utf8(out.stdout).unwrap();
    let (session, kept) = text.trim().split_once('|').unwrap();
    (session.to_string(), kept.to_string())
}

#[test]
fn contract_bridge_positive_a_plain_reload_after_a_restart_keeps_the_fresh_token() {
    let home = "http://127.0.0.1:9";
    assert_eq!(
        injected_session(home, "", "", false).0,
        "http://127.0.0.1:9 first-token-1"
    );
    for origin in [home, "http://127.0.0.1:10"] {
        let (session, kept) = injected_session(origin, "#token=fresh-token-2", "", false);
        assert_eq!((session.as_str(), kept.as_str()), ("none", "fresh-token-2"));
        assert_eq!(
            injected_session(origin, "", &kept, false).0,
            format!("{origin} fresh-token-2")
        );
    }
}

#[test]
fn contract_bridge_negative_preview_frames_and_other_addresses_get_no_session() {
    assert_eq!(
        injected_session("http://127.0.0.1:10", "", "", false).0,
        "none"
    );
    assert_eq!(
        injected_session("http://127.0.0.1:9", "", "", true).0,
        "none"
    );
    let framed = injected_session("http://127.0.0.1:9", "#token=x", "", true);
    assert_eq!(framed, ("none".to_string(), String::new()));
}

#[test]
fn contract_supervisor_negative_a_busy_or_broken_saved_port_is_never_reused() {
    let file = std::env::temp_dir().join(format!("sn-port-{}", std::process::id()));
    assert_eq!(preferred_port(&file), 0);
    let taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = taken.local_addr().unwrap().port();
    std::fs::write(&file, port.to_string()).unwrap();
    assert_eq!(preferred_port(&file), 0, "someone else is listening");
    drop(taken);
    assert_eq!(preferred_port(&file), port);
    for bad in ["80", "99999", "abc", ""] {
        std::fs::write(&file, bad).unwrap();
        assert_eq!(preferred_port(&file), 0, "{bad}");
    }
    std::fs::remove_file(&file).unwrap();
}

#[test]
fn contract_bridge_negative_unknown_or_oversized_and_banner_uses_text_content() {
    assert_eq!(parse_ipc(r#"{"type":"exec","cmd":"rm"}"#), None);
    assert_eq!(parse_ipc("not json"), None);
    assert_eq!(
        parse_ipc(&format!(
            r#"{{"type":"retry","pad":"{}"}}"#,
            "x".repeat(600)
        )),
        None
    );
    let s = banner_script("<img src=x onerror=alert(1)>", "</script>", true);
    assert!(!s.contains("innerHTML"));
    assert!(s.contains("textContent=p.title"));
    assert!(
        s.contains("\\u003c") || s.contains("<img"),
        "payload is JSON-encoded data, not markup"
    );
}

#[derive(Default, Clone)]
struct Rec(Arc<Mutex<Vec<(String, String)>>>);
impl NotifySink for Rec {
    fn deliver(&self, t: &str, b: &str) -> Result<(), String> {
        self.0.lock().unwrap().push((t.into(), b.into()));
        Ok(())
    }
}

#[test]
fn contract_notifier_positive_fixed_text_when_unfocused() {
    let rec = Rec::default();
    let n = Notifier::new(rec.clone());
    assert_eq!(
        n.notify(NotifyKind::NeedsApproval, false, Instant::now()),
        NotifyOutcome::Sent
    );
    assert_eq!(rec.0.lock().unwrap()[0].1, "有一步需要你审批");
}

#[test]
fn contract_notifier_negative_focused_rate_limited_and_unknown_kind() {
    let rec = Rec::default();
    let n = Notifier::new(rec.clone());
    let t = Instant::now();
    assert_eq!(
        n.notify(NotifyKind::TaskDone, true, t),
        NotifyOutcome::WindowFocused
    );
    assert_eq!(
        n.notify(NotifyKind::TaskDone, false, t),
        NotifyOutcome::Sent
    );
    assert_eq!(
        n.notify(NotifyKind::TaskDone, false, t + Duration::from_secs(3)),
        NotifyOutcome::RateLimited
    );
    assert_eq!(rec.0.lock().unwrap().len(), 1);
    assert_eq!(NotifyKind::parse("rm -rf"), None);
}

#[test]
fn contract_folder_pick_positive_plain_project_dir() {
    let d = tmp("pick").join("proj");
    fs::create_dir_all(&d).unwrap();
    assert_eq!(validate(&d, None).unwrap(), fs::canonicalize(&d).unwrap());
}

#[test]
fn contract_folder_pick_negative_home_root_system_symlink_and_relative() {
    let d = tmp("picksym");
    fs::create_dir_all(d.join("real")).unwrap();
    std::os::unix::fs::symlink(d.join("real"), d.join("link")).unwrap();
    assert!(validate(&d.join("link"), None)
        .unwrap_err()
        .contains("symlink"));
    assert!(validate(std::path::Path::new("/"), None).is_err());
    assert!(validate(std::path::Path::new("/System"), None).is_err());
    assert!(validate(std::path::Path::new("relative/dir"), None).is_err());
    let home = PathBuf::from(std::env::var("HOME").unwrap());
    assert!(
        validate(&home, Some(&home)).is_err(),
        "the whole home folder is not a project"
    );
}

#[test]
fn contract_proc_tree_positive_parse_and_descendants() {
    let ps = "  10     1    10 Ss   Thu Dec 25 04:41:58 2026 /Applications/Studio.app/Contents/MacOS/studio-desktop\n  20    10    20 S    Thu Dec 25 04:41:59 2026 /Applications/Studio.app/Contents/MacOS/studio-server\n  30    20    30 S    Thu Dec 25 04:42:00 2026 /bin/bash\n  31    30    30 Z    Thu Dec 25 04:42:01 2026 (sleep)\n  40     1    40 S    Thu Dec 25 04:42:02 2026 /Applications/Studio.app/Contents/Helpers/HyperDive.app/Contents/MacOS/HyperDive\n  50     1    50 S    Thu Dec 25 04:42:02 2026 /Applications/Other Tool.app/Contents/MacOS/Other Tool\n";
    let snap = parse_ps(ps);
    assert_eq!(snap.len(), 6);
    assert_eq!(
        snap[5].comm,
        "/Applications/Other Tool.app/Contents/MacOS/Other Tool"
    );
    assert!(snap[3].zombie);
    let d: Vec<u32> = descendants(&snap, 20).iter().map(|p| p.pid).collect();
    assert_eq!(d.len(), 2);
    assert!(d.contains(&30) && d.contains(&31));
    let b: Vec<u32> = bundle_members(&snap, "/Applications/Studio.app/Contents/", 10)
        .iter()
        .map(|p| p.pid)
        .collect();
    assert_eq!(
        b,
        vec![20, 40],
        "helpers re-parented to launchd are still claimed, other apps are not"
    );
}

#[test]
fn contract_proc_tree_negative_outside_a_bundle_nothing_is_claimed() {
    let ps =
        "  20     1    20 S    Thu Dec 25 04:41:59 2026 /Users/me/target/debug/studio-server\n";
    assert!(
        bundle_members(&parse_ps(ps), "/Users/me/target/debug/", 1).is_empty(),
        "dev builds never sweep by path"
    );
    assert!(parse_ps("garbage line\n").is_empty());
    assert!(descendants(&parse_ps(ps), 999).is_empty());
}

#[test]
fn contract_info_plist_positive_microphone_usage_and_own_bundle_id() {
    let p = fs::read_to_string(
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../packaging/studio-desktop/Info.plist"),
    )
    .unwrap();
    let after = p
        .split("<key>NSMicrophoneUsageDescription</key>")
        .nth(1)
        .expect("microphone usage key");
    assert!(after.trim_start().starts_with("<string>") && after.contains("麦克风"));
    assert!(p.contains("<string>com.agentkernel.studio.next.desktop</string>"));
}

#[test]
fn contract_info_plist_negative_never_reuses_the_installed_studio_bundle_id() {
    let p = fs::read_to_string(
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../packaging/studio-desktop/Info.plist"),
    )
    .unwrap();
    assert!(!p.contains("dev.agentkernel.studio.personal.review"));
}

// RATIONALE: SN-BUG-044. A data directory whose wake socket would not fit the 103-byte socket path limit still gets one working instance, through a short socket in a private folder.
fn long_dir(base: &std::path::Path) -> PathBuf {
    let d = base.join("a".repeat(60)).join("b".repeat(60)).join("data");
    assert!(
        d.join("instance.sock").as_os_str().len() > studio_desktop::instance_lock::SOCKET_PATH_MAX
    );
    d
}

#[test]
fn contract_instance_lock_positive_long_data_dir_uses_a_short_private_socket() {
    use studio_desktop::instance_lock::{acquire_with_runtime, SOCKET_PATH_MAX};
    let base = short_tmp("longlock");
    let runtime = base.join("rt");
    fs::create_dir_all(&runtime).unwrap();
    fs::set_permissions(&runtime, fs::Permissions::from_mode(0o700)).unwrap();
    let d = long_dir(&base);
    let Acquire::Primary(lock) = acquire_with_runtime(&d, Some(&runtime)).unwrap() else {
        panic!("first must be primary")
    };
    assert!(
        lock.socket_path().starts_with(&runtime),
        "{:?}",
        lock.socket_path()
    );
    assert!(lock.socket_path().as_os_str().len() <= SOCKET_PATH_MAX);
    assert_eq!(mode(lock.socket_path()), 0o600);
    assert_eq!(mode(&d), 0o700);
    assert_eq!(mode(&d.join("instance.lock")), 0o600);
    let woke = Arc::new(Mutex::new(0));
    let w = woke.clone();
    lock.serve_wakes(move || *w.lock().unwrap() += 1).unwrap();
    match acquire_with_runtime(&d, Some(&runtime)).unwrap() {
        Acquire::Secondary { woke, .. } => {
            assert!(woke, "the second launch finds the same short socket")
        }
        Acquire::Primary(_) => panic!("second must not become primary"),
    }
    assert_eq!(*woke.lock().unwrap(), 1);
    // Another data directory gets its own socket name.
    let other = base.join("c".repeat(60)).join("d".repeat(60)).join("data");
    let Acquire::Primary(lock2) = acquire_with_runtime(&other, Some(&runtime)).unwrap() else {
        panic!("a different data directory is its own instance")
    };
    assert_ne!(lock.socket_path(), lock2.socket_path());
    let gone = lock.socket_path().to_path_buf();
    drop(lock);
    assert!(!gone.exists(), "the short socket is removed on exit");
    drop(lock2);
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn contract_instance_lock_negative_long_data_dir_without_a_private_short_folder_says_why() {
    use studio_desktop::instance_lock::{acquire_with_runtime, SOCKET_PATH_MAX};
    let base = short_tmp("longneg");
    let d = long_dir(&base);
    let open = base.join("open");
    fs::create_dir_all(&open).unwrap();
    fs::set_permissions(&open, fs::Permissions::from_mode(0o777)).unwrap();
    let deep = base.join("e".repeat(110));
    fs::create_dir_all(&deep).unwrap();
    fs::set_permissions(&deep, fs::Permissions::from_mode(0o700)).unwrap();
    let real = base.join("real-rt");
    fs::create_dir_all(&real).unwrap();
    fs::set_permissions(&real, fs::Permissions::from_mode(0o700)).unwrap();
    std::os::unix::fs::symlink(&real, base.join("link-rt")).unwrap();
    for runtime in [
        None,
        Some(open.as_path()),
        Some(deep.as_path()),
        Some(base.join("link-rt").as_path()),
    ] {
        let err = acquire_with_runtime(&d, runtime).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidInput, "{runtime:?}");
        let msg = err.to_string();
        assert!(
            msg.contains("路径太长") && msg.contains("too long"),
            "{msg}"
        );
        assert!(msg.contains(&format!("{SOCKET_PATH_MAX}")), "{msg}");
        assert!(msg.contains("STUDIO_DESKTOP_DATA_DIR"), "{msg}");
    }
    assert!(
        fs::read_dir(&open).unwrap().next().is_none(),
        "nothing is placed in a shared folder"
    );
    let _ = fs::remove_dir_all(&base);
}

fn check_contents(app: &std::path::Path) -> (bool, String) {
    let script = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../packaging/check-app-contents.sh"
    );
    let out = std::process::Command::new("/bin/bash")
        .arg(script)
        .arg(app)
        .env("STUDIO_LARGEST_APP_FILE_MB", "1")
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&out.stderr).into_owned();
    (out.status.success(), said)
}

#[test]
fn contract_app_package_negative_refuses_model_weights_python_and_user_data() {
    let base = short_tmp("contents");
    let app = base.join("Some App.app");
    let web = app.join("Contents/Resources/web/assets");
    fs::create_dir_all(&web).unwrap();
    fs::create_dir_all(app.join("Contents/MacOS")).unwrap();
    fs::write(app.join("Contents/MacOS/studio-server"), "x").unwrap();
    fs::write(web.join("index-abc.js"), "x").unwrap();
    assert_eq!(check_contents(&app), (true, String::new()));

    for name in [
        "model.safetensors",
        "Qwen3-ASR.GGUF",
        "voice.onnx",
        "auth.json",
        "memory.sqlite",
        "memory.sqlite-wal",
        ".env",
    ] {
        fs::write(web.join(name), "x").unwrap();
        let (ok, said) = check_contents(&app);
        assert!(!ok && said.contains(name), "{name}: {said}");
        fs::remove_file(web.join(name)).unwrap();
    }
    for name in [".venv", "node_modules", "__pycache__"] {
        fs::create_dir(web.join(name)).unwrap();
        let (ok, said) = check_contents(&app);
        assert!(!ok && said.contains(name), "{name}: {said}");
        fs::remove_dir(web.join(name)).unwrap();
    }
    fs::write(web.join("plain-name"), vec![0u8; 1024 * 1024 + 512]).unwrap();
    assert!(!check_contents(&app).0, "a large file under any name");
    fs::remove_file(web.join("plain-name")).unwrap();
    std::os::unix::fs::symlink("/Users", web.join("outside")).unwrap();
    assert!(!check_contents(&app).0, "a link out of the app");
    fs::remove_file(web.join("outside")).unwrap();
    assert!(check_contents(&app).0);
    let _ = fs::remove_dir_all(&base);
}
