use axum::body::Body;
use axum::http::{Request, StatusCode};
use futures_util::{SinkExt, StreamExt};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::slice::from_ref;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use studio_kernel_rpc::loopback_rpc::LoopbackBindAddr;
use studio_server::studio_runtime::{
    build_studio_router, spawn_studio_server, StudioAppState, StudioServerConfig,
    StudioServerHandle,
};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};
use tower::ServiceExt;

const TOKEN: &str = "capsule-token-0123456789abcdef";
const CALM_CAPSULE: &str = r#"#!/bin/bash
echo $$ >> "$0.pids"
echo "$*" > "$0.args"
env > "$0.env"
read -r line; echo "$line" > "$0.stdin"
cat > /dev/null
"#;
const DYING_CAPSULE: &str = "#!/bin/bash\necho $$ >> \"$0.pids\"\nexit 3\n";
const FAKE_HYPERDIVE: &str = r#"#!/bin/bash
if [ "$1" = "serve" ]; then
  sock=""
  shift
  while [ $# -gt 0 ]; do
    if [ "$1" = "--socket" ]; then sock="$2"; shift 2; else shift; fi
  done
  exec python3 - "$sock" <<'PY'
import json, os, socket, sys
sock_path = sys.argv[1]
try:
    os.unlink(sock_path)
except FileNotFoundError:
    pass
srv = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
srv.bind(sock_path)
srv.listen(8)
running = True
while running:
    conn, _ = srv.accept()
    with conn:
        buf = b""
        while b"\n" not in buf:
            chunk = conn.recv(4096)
            if not chunk:
                break
            buf += chunk
        if not buf:
            continue
        req = json.loads(buf.decode("utf-8").splitlines()[0])
        mid = req.get("id", 1)
        method = req.get("method", "")
        if method == "shutdown":
            conn.sendall((json.dumps({"id": mid, "ok": True, "result": {"shutdown": True}}) + "\n").encode("utf-8"))
            running = False
        else:
            conn.sendall((json.dumps({"id": mid, "ok": True, "result": {"ok": True, "mode": "idle", "capture_active": False, "event_tap_active": False, "held_tickets": 0, "ax_in_use": False}}) + "\n").encode("utf-8"))
srv.close()
try:
    os.unlink(sock_path)
except FileNotFoundError:
    pass
PY
fi
if [ "$1" = "apps" ]; then
  echo '{"ok":true,"apps":[{"bundle_id":"com.apple.calculator","name":"计算器","pid":7}]}'
  exit 0
fi
[ "$1" = "doctor" ] && { echo '{"capabilities":{}}'; exit 0; }
for a in "$@"; do if [ "$a" = "--dry-run" ]; then echo '{"ok":true,"dry_run":true}'; exit 0; fi; done
echo "$*" >> "$0.calls"
echo '{"ok":true}'
"#;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .unwrap()
        .to_path_buf()
}

fn real_hyperdive() -> PathBuf {
    let bin = std::env::var_os("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| repo_root().join("target"))
        .join("debug/studio-hyperdive");
    if !bin.is_file() {
        let built = Command::new("cargo")
            .args(["build", "-q", "--bin", "studio-hyperdive"])
            .current_dir(repo_root())
            .status()
            .unwrap();
        assert!(built.success());
    }
    bin
}

fn write_exec(path: &Path, body: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, body).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

fn is_alive(pid: &str) -> bool {
    Command::new("/bin/kill")
        .args(["-0", pid])
        .output()
        .unwrap()
        .status
        .success()
}

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

struct Link(Socket);

impl Link {
    async fn say(&mut self, message: Value) {
        self.0
            .send(Message::Text(message.to_string().into()))
            .await
            .unwrap();
    }

    async fn until(&mut self, what: &str, wanted: impl Fn(&Value) -> bool) -> Value {
        let deadline = Instant::now() + Duration::from_secs(8);
        let mut last = Value::Null;
        while Instant::now() < deadline {
            let left = deadline.saturating_duration_since(Instant::now());
            let Ok(Some(Ok(frame))) = tokio::time::timeout(left, self.0.next()).await else {
                break;
            };
            if let Message::Text(raw) = frame {
                last = serde_json::from_str(&raw).unwrap();
                if wanted(&last) {
                    return last;
                }
            }
        }
        panic!("never saw {what}; last was {last}");
    }

    async fn is_quiet(&mut self) -> bool {
        tokio::time::timeout(Duration::from_millis(300), self.0.next())
            .await
            .is_err()
    }
}

struct Rig {
    base: PathBuf,
    capsule: PathBuf,
    state: Arc<StudioAppState>,
    app: axum::Router,
    server: Option<StudioServerHandle>,
}

impl Rig {
    async fn new(tag: &str, capsule: Option<&str>, fake_hyperdive: bool) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let base =
            std::env::temp_dir().join(format!("sn-cap-{tag}-{}-{nanos}", std::process::id()));
        fs::create_dir_all(base.join("ws")).unwrap();
        let hyperdive = base.join("MacOS/studio-hyperdive");
        if fake_hyperdive {
            write_exec(&hyperdive, FAKE_HYPERDIVE);
        } else {
            fs::create_dir_all(hyperdive.parent().unwrap()).unwrap();
            symlink(real_hyperdive(), &hyperdive).unwrap();
        }
        let exe = base.join("Helpers/HyperDive.app/Contents/MacOS/HyperDive");
        if let Some(body) = capsule {
            write_exec(&exe, body);
        }
        let state = StudioAppState::try_new(StudioServerConfig {
            workspace_root: base.join("ws"),
            data_dir: base.join("data"),
            web_dir: None,
            hyperdive_bin: Some(hyperdive),
            bearer_token: TOKEN.to_string(),
        })
        .unwrap();
        let bind =
            LoopbackBindAddr::try_new(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0)).unwrap();
        let server = spawn_studio_server(bind, Arc::clone(&state)).await.unwrap();
        Self {
            base,
            capsule: exe,
            app: build_studio_router(Arc::clone(&state)),
            state,
            server: Some(server),
        }
    }

    fn port(&self) -> u16 {
        self.server.as_ref().unwrap().local_addr.port()
    }

    async fn call(&self, method: &str, uri: &str, body: Value) -> (StatusCode, Value) {
        let request = Request::builder()
            .method(method)
            .uri(uri)
            .header("authorization", format!("Bearer {TOKEN}"))
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        let resp = self.app.clone().oneshot(request).await.unwrap();
        let status = resp.status();
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    async fn ok(&self, method: &str, uri: &str, body: Value) -> Value {
        let (status, reply) = self.call(method, uri, body).await;
        assert!(status.is_success(), "{uri}: {status} {reply}");
        reply
    }

    async fn link(&self, role: &str) -> Link {
        let url = format!(
            "ws://127.0.0.1:{}/api/capsule/link?role={role}&token={TOKEN}",
            self.port()
        );
        Link(tokio_tungstenite::connect_async(url).await.unwrap().0)
    }

    fn note(&self, kind: &str) -> String {
        fs::read_to_string(format!("{}.{kind}", self.capsule.display())).unwrap_or_default()
    }

    fn pids(&self) -> Vec<String> {
        self.note("pids").lines().map(str::to_string).collect()
    }

    async fn wait(&self, what: &str, limit: Duration, done: impl Fn(&Self) -> bool) -> Duration {
        let began = Instant::now();
        while !done(self) {
            assert!(began.elapsed() < limit, "{what} took over {limit:?}");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        began.elapsed()
    }

    async fn started(&self) -> String {
        self.ok("POST", "/api/hyperdive/start", json!({})).await;
        self.wait("handover", Duration::from_secs(3), |r| {
            r.note("stdin").ends_with('\n')
        })
        .await;
        self.pids().pop().unwrap()
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        if let Some(server) = self.server.take() {
            server.shutdown();
        }
        let _ = self.state.hyperdive.stop_daemon();
        let _ = fs::remove_dir_all(&self.base);
    }
}

const LIMIT: Duration = Duration::from_secs(2);

#[tokio::test(flavor = "multi_thread")]
async fn contract_capsule_runtime_positive_opens_and_closes_with_hyperdive_and_hides_the_token() {
    std::env::set_var("CAPSULE_TEST_SECRET", "must-not-travel");
    let rig = Rig::new("life", Some(CALM_CAPSULE), false).await;
    assert_eq!(
        rig.ok("GET", "/api/capsule", json!({})).await["running"],
        false
    );
    let pid = rig.started().await;

    assert_eq!(
        rig.note("args").trim(),
        format!("--parent-pid {}", std::process::id())
    );
    let handed: Value = serde_json::from_str(&rig.note("stdin")).unwrap();
    assert_eq!(handed, json!({ "port": rig.port(), "token": TOKEN }));
    let env = rig.note("env");
    assert!(env.contains("HOME=") && !env.contains(TOKEN) && !env.contains("must-not-travel"));

    rig.ok("POST", "/api/hyperdive/start", json!({})).await;
    tokio::time::sleep(Duration::from_millis(700)).await;
    assert_eq!(
        rig.pids(),
        from_ref(&pid),
        "a second start opens no second capsule"
    );

    rig.ok("POST", "/api/hyperdive/stop", json!({})).await;
    rig.wait("closing", LIMIT, |_| !is_alive(&pid)).await;
    assert_eq!(
        rig.ok("GET", "/api/capsule", json!({})).await["running"],
        false
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_studio_runtime_negative_k387_retired_guard_routes_have_no_effect() {
    let rig = Rig::new("retired-http", None, true).await;
    let guard = &rig.state.estop;
    let halt_epoch = rig.state.desktop_gate.halt_epoch();
    for engaged in [false, true] {
        let code = if engaged {
            guard.trigger_estop("http_guard");
            guard.issue_reset_code().unwrap()
        } else {
            "unused".to_string()
        };
        let epoch = guard.current_epoch();
        for (uri, body) in [
            ("/api/estop", json!({"reason":"legacy"})),
            ("/api/estop/reset-code", json!({})),
            ("/api/estop/reset", json!({"confirmation_token":code})),
        ] {
            let (status, reply) = rig.call("POST", uri, body).await;
            assert!(
                matches!(
                    status,
                    StatusCode::NOT_FOUND | StatusCode::METHOD_NOT_ALLOWED
                ),
                "{uri}: {status}"
            );
            assert!(reply.get("confirmation_token").is_none());
            assert_eq!(guard.is_engaged(), engaged);
            assert_eq!(guard.current_epoch(), epoch);
            assert_eq!(rig.state.desktop_gate.halt_epoch(), halt_epoch);
            assert!(!rig.state.desktop_gate.is_halted());
        }
        if engaged {
            // A retired reset endpoint must not consume even a valid internal ticket.
            guard.human_reset(&code).unwrap();
            assert!(!guard.is_engaged());
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_studio_runtime_negative_only_a_fresh_code_for_this_stop_releases_it() {
    let rig = Rig::new("reset-code", None, true).await;
    let guard = &rig.state.estop;
    assert_eq!(
        guard.issue_reset_code().unwrap_err().reset_error_code(),
        "estop_not_engaged"
    );
    guard.trigger_estop("first");
    for guess in ["", "HUMAN_CONFIRMED_RESET", "anything-long-enough"] {
        assert_eq!(
            guard.human_reset(guess).unwrap_err().reset_error_code(),
            "estop_reset_code_invalid"
        );
        assert!(guard.is_engaged());
    }
    let old = guard.issue_reset_code().unwrap();
    guard.trigger_estop("next");
    assert_eq!(
        guard.human_reset(&old).unwrap_err().reset_error_code(),
        "estop_reset_superseded"
    );
    assert!(guard.is_engaged());
    let code = guard.issue_reset_code().unwrap();
    guard.human_reset(&code).unwrap();
    assert!(!guard.is_engaged());
    assert_eq!(
        guard.human_reset(&code).unwrap_err().reset_error_code(),
        "estop_reset_code_invalid"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_studio_runtime_negative_k387_socket_estop_is_ignored() {
    let rig = Rig::new("socket-stop", Some(CALM_CAPSULE), false).await;
    let pid = rig.started().await;
    let url = format!("ws://127.0.0.1:{}/ws?token={TOKEN}", rig.port());
    let mut socket = Link(tokio_tungstenite::connect_async(url).await.unwrap().0);
    let epoch = rig.state.estop.current_epoch();
    let halt_epoch = rig.state.desktop_gate.halt_epoch();
    let before = rig.state.hyperdive.status().daemon_status.unwrap();
    assert_eq!(before["emergency_stopped"], false);
    socket
        .say(json!({ "lane": "control", "command": "estop", "reason": "socket" }))
        .await;
    // A pong on this same stream proves the server has handled the preceding command.
    let marker = b"k387";
    socket
        .0
        .send(Message::Ping(marker.to_vec().into()))
        .await
        .unwrap();
    tokio::time::timeout(LIMIT, async {
        loop {
            match socket.0.next().await.unwrap().unwrap() {
                Message::Pong(bytes) if &bytes[..] == marker => break,
                Message::Text(raw) => {
                    let event: Value = serde_json::from_str(&raw).unwrap();
                    assert!(!matches!(
                        event["event_type"].as_str(),
                        Some("estop_state" | "control_stop" | "hyperdive_halted")
                    ));
                }
                _ => {}
            }
        }
    })
    .await
    .expect("the socket must remain usable");
    assert_eq!(rig.state.estop.current_epoch(), epoch);
    assert!(!rig.state.estop.is_engaged());
    assert_eq!(rig.state.desktop_gate.halt_epoch(), halt_epoch);
    assert!(!rig.state.desktop_gate.is_halted());
    assert!(rig.state.hyperdive.is_alive());
    let after = rig.state.hyperdive.status().daemon_status.unwrap();
    assert_eq!(after["pid"], before["pid"]);
    assert_eq!(after["emergency_stopped"], false);
    assert!(is_alive(&pid));
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_capsule_runtime_positive_stays_through_an_emergency_stop_but_not_a_daemon_crash()
{
    let rig = Rig::new("estop", Some(CALM_CAPSULE), false).await;
    let pid = rig.started().await;
    let mut capsule = rig.link("capsule").await;

    rig.state.estop.trigger_estop("capsule_guard");
    assert!(rig.state.estop.is_engaged());
    let paused = capsule
        .until("the paused view", |v| v["estop"] == true)
        .await;
    assert_eq!(paused["quota"], "", "no noisy quota placeholder on capsule");
    // Verify the guard released input before simulating adapter shutdown.
    rig.wait("guard release", LIMIT, |r| {
        r.state
            .hyperdive
            .status()
            .daemon_status
            .is_some_and(|s| s["emergency_stopped"] == true)
    })
    .await;
    rig.state.shutdown_live_adapters();
    rig.wait("the daemon to stop", LIMIT, |r| {
        !r.state.hyperdive.is_alive()
    })
    .await;
    tokio::time::sleep(Duration::from_millis(1700)).await;
    assert!(is_alive(&pid), "the paused capsule must stay");

    let code = rig.state.estop.issue_reset_code().unwrap();
    rig.state.estop.human_reset(&code).unwrap();
    assert!(!rig.state.estop.is_engaged());
    rig.ok("POST", "/api/hyperdive/start", json!({})).await;
    capsule
        .until("the resumed view", |v| v["estop"] == false)
        .await;
    tokio::time::sleep(Duration::from_millis(1200)).await;
    assert_eq!(
        rig.pids(),
        from_ref(&pid),
        "resuming keeps the same capsule"
    );

    let mut events = rig.state.event_tx.subscribe();
    let _ = rig.state.hyperdive.stop_daemon();
    rig.wait("closing after the daemon died", LIMIT, |_| !is_alive(&pid))
        .await;
    let told = std::iter::from_fn(|| events.try_recv().ok())
        .any(|e| e.event_type == "hyperdive_state" && e.payload["running"] == false);
    assert!(told, "the windows must learn that HyperDive is off");
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_capsule_runtime_positive_leaves_with_the_server() {
    let mut rig = Rig::new("exit", Some(CALM_CAPSULE), false).await;
    let pid = rig.started().await;
    rig.server.take().unwrap().shutdown();
    rig.wait("closing with the server", LIMIT, |_| !is_alive(&pid))
        .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_capsule_runtime_positive_relays_between_the_capsule_and_the_focused_window() {
    let rig = Rig::new("relay", None, true).await;
    let mut capsule = rig.link("capsule").await;
    let first = capsule
        .until("the first view", |v| v["type"] == "view")
        .await;
    assert_eq!(first["window"], false);

    let mut one = rig.link("window").await;
    let mut two = rig.link("window").await;
    capsule.until("a window", |v| v["window"] == true).await;
    one.say(json!({ "type": "focus" })).await;
    tokio::time::sleep(Duration::from_millis(100)).await;

    capsule.say(json!({ "type": "mic", "on": true })).await;
    let order = one.until("the order", |_| true).await;
    assert_eq!(order, json!({ "type": "mic", "on": true }));
    assert!(two.is_quiet().await, "only the focused window may listen");
    capsule.until("asked", |v| v["phase"] == "asked").await;

    one.say(json!({ "type": "state", "phase": "listening", "caption": "头".repeat(500) + "尾" }))
        .await;
    one.say(json!({ "type": "level", "cells": 200 })).await;
    let live = capsule
        .until("the live view", |v| {
            v["phase"] == "listening" && v["cells"] == 6
        })
        .await;
    let caption = live["caption"].as_str().unwrap();
    assert!(caption.chars().count() == 400 && caption.ends_with('尾'));

    two.say(json!({ "type": "focus" })).await;
    two.say(json!({ "type": "state", "phase": "idle" })).await;
    capsule
        .say(json!({ "type": "say", "id": "a", "text": " 好的 " }))
        .await;
    let said = one.until("the text", |_| true).await;
    assert_eq!(said, json!({ "type": "say", "id": "a", "text": "好的" }));
    one.say(json!({ "type": "said", "id": "a" })).await;
    let receipt = capsule.until("the receipt", |v| v["type"] == "said").await;
    assert_eq!(receipt["ok"], true);

    capsule.say(json!({ "type": "hide" })).await;
    for window in [&mut one, &mut two] {
        assert_eq!(
            window.until("hiding", |_| true).await,
            json!({ "type": "hide" })
        );
    }
    capsule.say(json!({ "type": "mic", "on": true })).await;
    assert!(
        one.is_quiet().await,
        "a listening window is not asked again"
    );
    capsule.say(json!({ "type": "mic", "on": false })).await;
    let order = one.until("the microphone to close", |_| true).await;
    assert_eq!(order, json!({ "type": "mic", "on": false }));
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_capsule_runtime_negative_explains_missing_and_silent_windows() {
    let rig = Rig::new("silent", None, true).await;
    let mut capsule = rig.link("capsule").await;
    let refused = |id: &'static str, why: &'static str| {
        move |v: &Value| v["id"] == id && v["ok"] == false && v["error"] == why
    };
    capsule
        .say(json!({ "type": "say", "id": "a", "text": "在吗" }))
        .await;
    capsule.until("no window", refused("a", "no_window")).await;
    capsule
        .say(json!({ "type": "say", "id": "b", "text": "字".repeat(3000) }))
        .await;
    capsule.until("too long", refused("b", "text_length")).await;

    let mut window = rig.link("window").await;
    capsule.until("a window", |v| v["window"] == true).await;
    capsule
        .say(json!({ "type": "say", "id": "c", "text": "在吗" }))
        .await;
    capsule
        .until("silence", refused("c", "window_silent"))
        .await;
    window.say(json!({ "type": "said", "id": "c" })).await;

    capsule.say(json!({ "type": "nonsense" })).await;
    capsule.say(json!({ "type": "mic", "on": true })).await;
    let hint = capsule.until("the hint", |v| v["error"] == true).await;
    assert!(hint["status"].as_str().unwrap().contains("没有回应"));

    window
        .say(json!({ "type": "state", "phase": "starting" }))
        .await;
    capsule
        .until("starting", |v| v["phase"] == "starting")
        .await;
    let stuck = capsule.until("a stuck start", |v| v["error"] == true).await;
    assert!(stuck["status"].as_str().unwrap().contains("允许"));

    capsule
        .say(json!({ "type": "say", "id": "d", "text": "在吗" }))
        .await;
    window.until("the text", |v| v["id"] == "d").await;
    drop(window);
    let (mut told, mut shown) = (false, false);
    while !(told && shown) {
        let next = capsule.until("the window left", |_| true).await;
        told |= refused("d", "window_gone")(&next);
        shown |= next["window"] == false;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_capsule_runtime_positive_speaks_the_language_of_the_window() {
    let rig = Rig::new("english", None, true).await;
    let mut capsule = rig.link("capsule").await;
    let first = capsule
        .until("the first view", |v| v["type"] == "view")
        .await;
    assert_eq!(first["lang"], "zh");

    let mut window = rig.link("window").await;
    window
        .say(json!({ "type": "state", "phase": "starting", "lang": "en" }))
        .await;
    capsule.until("English", |v| v["lang"] == "en").await;
    let stuck = capsule.until("a stuck start", |v| v["error"] == true).await;
    assert!(stuck["status"].as_str().unwrap().contains("not on yet"));

    rig.ok(
        "POST",
        "/api/hyperdive/halt",
        json!({ "reason": "capsule_stop" }),
    )
    .await;
    let halted = capsule
        .until("the halted view", |v| v["halted"] == true)
        .await;
    assert_eq!(
        halted["estop"], false,
        "HyperDive halt never triggers global E-Stop"
    );
    assert_eq!(halted["quota"], "", "no noisy Quota unknown text");

    rig.state.estop.trigger_estop("capsule_guard");
    assert!(rig.state.estop.is_engaged());
    let paused = capsule
        .until("the paused view", |v| v["estop"] == true)
        .await;
    assert_eq!(paused["quota"], "", "no noisy Quota unknown text");

    window
        .say(json!({ "type": "state", "phase": "idle" }))
        .await;
    let switched = capsule.until("Chinese", |v| v["lang"] == "zh").await;
    assert_eq!(switched["quota"], "");
    window
        .say(json!({ "type": "state", "phase": "idle", "lang": "en" }))
        .await;
    capsule.until("English again", |v| v["lang"] == "en").await;
    drop(window);
    let alone = capsule.until("no window", |v| v["window"] == false).await;
    assert_eq!(alone["lang"], "en", "a closed window keeps the language");
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_capsule_runtime_negative_text_never_confirms_a_desktop_action() {
    let rig = Rig::new("confirm", None, true).await;
    std::env::set_var(
        "PATH",
        format!("{}:{}", rig.base.display(), std::env::var("PATH").unwrap()),
    );
    write_exec(&rig.base.join("codex"), "#!/bin/sh\nexit 0\n");
    rig.ok("POST", "/api/hyperdive/start", json!({})).await;
    let mut capsule = rig.link("capsule").await;
    let mut window = rig.link("window").await;
    let ask = json!({
        "goal": "在计算器里算 3+5",
        "target_app": "com.apple.calculator",
        "client_window_id": "window-aaaa-1111"
    });
    rig.ok("POST", "/api/hyperdive/visual-task", ask).await;
    capsule.until("waiting", |v| v["waiting"] == true).await;

    for words in ["好的", "确认执行", "继续"] {
        capsule
            .say(json!({ "type": "say", "id": words, "text": words }))
            .await;
        let got = window.until("plain text", |v| v["id"] == words).await;
        assert_eq!(got["type"], "say");
        window.say(json!({ "type": "said", "id": words })).await;
        capsule.until("the receipt", |v| v["id"] == words).await;
    }
    let mut late = rig.link("capsule").await;
    late.until("still waiting", |v| v["waiting"] == true).await;
    let runs = fs::read_to_string(rig.base.join("MacOS/studio-hyperdive.calls"));
    assert!(runs.is_err(), "nothing may run: {runs:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_capsule_runtime_negative_needs_a_token_and_survives_a_broken_or_missing_app() {
    let rig = Rig::new("broken", Some(DYING_CAPSULE), false).await;
    for uri in ["/api/capsule", "/api/capsule/link?role=capsule"] {
        let request = Request::builder().uri(uri).body(Body::empty()).unwrap();
        let resp = rig.app.clone().oneshot(request).await.unwrap();
        assert!(resp.status().is_client_error(), "{uri}: {}", resp.status());
    }
    for query in [
        "role=capsule",
        "role=capsule&token=wrong",
        &format!("role=admin&token={TOKEN}"),
    ] {
        let url = format!("ws://127.0.0.1:{}/api/capsule/link?{query}", rig.port());
        assert!(
            tokio_tungstenite::connect_async(url).await.is_err(),
            "{query}"
        );
    }

    rig.ok("POST", "/api/hyperdive/start", json!({})).await;
    tokio::time::sleep(Duration::from_millis(2600)).await;
    assert_eq!(
        rig.pids().len(),
        3,
        "a capsule that keeps dying is not relaunched forever"
    );
    assert!(
        rig.state.hyperdive.is_alive(),
        "HyperDive itself keeps running"
    );

    let bare = Rig::new("bare", None, false).await;
    bare.ok("POST", "/api/hyperdive/start", json!({})).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let status = bare.ok("GET", "/api/capsule", json!({})).await;
    assert_eq!(status["available"], false);
    assert_eq!(status["error"], "capsule_app_missing");
}

fn build_native(out: &Path, mode: &[&str]) {
    let built = Command::new("bash")
        .arg(repo_root().join("packaging/build-capsule.sh"))
        .arg(out)
        .args(mode)
        .output()
        .unwrap();
    assert!(
        built.status.success(),
        "{}",
        String::from_utf8_lossy(&built.stderr)
    );
}

struct Native {
    child: Child,
    stdin: Option<ChildStdin>,
    lines: tokio::sync::mpsc::UnboundedReceiver<String>,
}

impl Native {
    fn spawn(mut cmd: Command) -> Self {
        let mut child = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let (out, lines) = tokio::sync::mpsc::unbounded_channel();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        std::thread::spawn(move || {
            for line in stdout.lines().map_while(Result::ok) {
                let _ = out.send(line);
            }
        });
        Self {
            stdin: child.stdin.take(),
            child,
            lines,
        }
    }

    fn tell(&mut self, message: &Value) {
        writeln!(self.stdin.as_mut().unwrap(), "{message}").unwrap();
    }

    async fn line(&mut self) -> String {
        tokio::time::timeout(Duration::from_secs(8), self.lines.recv())
            .await
            .expect("the native client went silent")
            .expect("the native client ended")
    }

    async fn until(&mut self, wanted: impl Fn(&Value) -> bool) -> Value {
        loop {
            let value: Value = serde_json::from_str(&self.line().await).unwrap();
            if wanted(&value) {
                return value;
            }
        }
    }
}

impl Drop for Native {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_capsule_runtime_positive_native_client_works_against_the_real_server() {
    let rig = Rig::new("native", None, true).await;
    build_native(&rig.base, &["--check"]);
    let check = rig.base.join("capsule-check");
    let unit = Command::new(&check).arg("unit").output().unwrap();
    assert!(
        unit.status.success(),
        "{}",
        String::from_utf8_lossy(&unit.stderr)
    );

    let mut cmd = Command::new(&check);
    cmd.arg("drive");
    let mut native = Native::spawn(cmd);
    native.tell(&json!({ "port": rig.port(), "token": TOKEN }));
    native
        .until(|v| v["type"] == "view" && v["window"] == false)
        .await;
    let mut window = rig.link("window").await;
    native.until(|v| v["window"] == true).await;
    native.tell(&json!({ "send": { "type": "mic", "on": true } }));
    window.until("the order", |v| v["on"] == true).await;

    let epoch = rig.state.estop.current_epoch();
    native.tell(&json!({ "post": "/api/hyperdive/halt", "body": { "reason": "capsule_stop" } }));
    // The refreshed view and the HTTP reply may arrive in either order.
    tokio::time::timeout(LIMIT, async {
        let (mut posted, mut halted) = (false, false);
        while !posted || !halted {
            let value: Value = serde_json::from_str(&native.line().await).unwrap();
            if value["posted"] == "/api/hyperdive/halt" {
                assert_eq!(value["error"], "");
                posted = true;
            }
            if value["type"] == "view" && value["halted"] == true {
                assert_eq!(value["estop"], false);
                halted = true;
            }
        }
    })
    .await
    .expect("native local halt and matching view");
    assert!(rig.state.desktop_gate.is_halted());
    assert_eq!(rig.state.estop.current_epoch(), epoch);
    assert!(!rig.state.estop.is_engaged());
    native.tell(&json!({ "post": "/api/hyperdive/resume", "body": {} }));
    let released = native
        .until(|v| v["posted"] == "/api/hyperdive/resume")
        .await;
    assert_eq!(released["error"], "");
    assert!(!rig.state.desktop_gate.is_halted());
    assert_eq!(rig.state.estop.current_epoch(), epoch);
    assert!(!rig.state.estop.is_engaged());
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_capsule_runtime_positive_native_process_leaves_with_its_parent() {
    let rig = Rig::new("parent", None, true).await;
    build_native(&rig.base, &["--check"]);
    let check = rig.base.join("capsule-check");
    let handover = json!({ "port": 9, "token": "t" });

    let mut cmd = Command::new(&check);
    cmd.args(["live", "--parent-pid", &std::process::id().to_string()]);
    let mut native = Native::spawn(cmd);
    native.tell(&handover);
    assert_eq!(native.line().await, "alive");
    let pid = native.child.id().to_string();
    native.stdin = None;
    let began = Instant::now();
    while native.child.try_wait().unwrap().is_none() {
        assert!(began.elapsed() < LIMIT, "closing the pipe must end {pid}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let mut shell = Command::new("/bin/bash");
    shell
        .arg("-c")
        .arg("\"$0\" live --parent-pid $$ <&0 & echo $!; wait")
        .arg(&check);
    let mut native = Native::spawn(shell);
    native.tell(&handover);
    let pid = native.line().await;
    assert_eq!(native.line().await, "alive");
    native.child.kill().unwrap();
    native.child.wait().unwrap();
    rig.wait("leaving after the parent was killed", LIMIT, |_| {
        !is_alive(&pid)
    })
    .await;
    assert!(native.stdin.is_some(), "the pipe was still open");
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_capsule_runtime_negative_app_links_no_audio_and_refuses_a_stray_launch() {
    let rig = Rig::new("app", None, true).await;
    build_native(&rig.base, &[]);
    let exe = rig.base.join("HyperDive.app/Contents/MacOS/HyperDive");
    let linked = Command::new("/usr/bin/otool")
        .arg("-L")
        .arg(&exe)
        .output()
        .unwrap();
    let linked = String::from_utf8_lossy(&linked.stdout).to_string();
    assert!(linked.contains("AppKit") && linked.contains("Carbon"));
    let source = ["CapsuleController", "CapsuleHotKeys", "CapsuleLife"]
        .iter()
        .chain(&["CapsuleLink", "CapsuleModel", "CapsulePanel", "main"])
        .map(|f| {
            let path = format!("apps/hyperdive-capsule/native/{f}.m");
            fs::read_to_string(repo_root().join(path)).unwrap()
        })
        .collect::<String>();
    for banned in [
        "AVFoundation",
        "AVFAudio",
        "CoreAudio",
        "AudioToolbox",
        "Speech.h",
        "ScreenCaptureKit",
        "SkyLight",
        "NSWorkspace",
        "activateIgnoringOtherApps",
        "addGlobalMonitor",
        "CGEventTap",
        "NSLog",
    ] {
        assert!(!linked.contains(banned), "linked {banned}");
        assert!(!source.contains(banned), "used {banned}");
    }

    let plist = fs::read_to_string(rig.base.join("HyperDive.app/Contents/Info.plist")).unwrap();
    // Phase J5: Standalone Dock icon app while HyperDive is ON (no LSUIElement).
    assert!(
        plist.contains("com.agentkernel.studio.next.capsule") && !plist.contains("LSUIElement")
    );
    assert!(!plist.contains("NSMicrophoneUsageDescription"));
    assert!(rig
        .base
        .join("HyperDive.app/Contents/Resources/HyperDive.icns")
        .is_file());

    let me = std::process::id().to_string();
    let refusals: [(&[&str], &str); 4] = [
        (&[], "{\"port\":9,\"token\":\"t\"}\n"),
        (&["--parent-pid", "1"], "{\"port\":9,\"token\":\"t\"}\n"),
        (&["--parent-pid", &me], ""),
        (&["--parent-pid", &me], "{\"port\":0,\"token\":\"t\"}\n"),
    ];
    for (args, input) in refusals {
        let mut child = Command::new(&exe)
            .args(args)
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        let _ = child.stdin.take().unwrap().write_all(input.as_bytes());
        assert_eq!(child.wait().unwrap().code(), Some(64), "{args:?} {input}");
    }
}

// RATIONALE: F01-05. A Stop must reach the window ahead of everything already queued for it. On a single-threaded runtime the server task cannot run between the emits below, so fifty ordinary events are provably waiting, with the Stop issued last, when the socket gets its turn.
#[tokio::test(flavor = "current_thread")]
async fn contract_studio_runtime_positive_stop_overtakes_events_already_queued_for_the_window() {
    let rig = Rig::new("preempt", None, true).await;
    let url = format!("ws://127.0.0.1:{}/ws?token={TOKEN}", rig.port());
    let mut socket = Link(tokio_tungstenite::connect_async(url).await.unwrap().0);
    rig.state.emit_push("sync_marker", json!({}));
    socket
        .until("the socket loop to run", |v| {
            v["event_type"] == "sync_marker"
        })
        .await;

    let mut queued = Vec::new();
    for i in 0..50 {
        queued.push(
            rig.state
                .emit_push("queued_ordinary", json!({ "i": i }))
                .seq,
        );
    }
    let stop = rig.state.trigger_control_stop("preempt_order");
    assert!(
        queued.iter().all(|s| *s < stop.seq),
        "the stop was issued last"
    );

    let first = socket.until("anything", |_| true).await;
    assert_eq!(first["event_type"], "control_stop", "{first}");
    assert_eq!(first["lane"], "control");
    assert_eq!(first["seq"], stop.seq);
}

// RATIONALE: F01-05. A window that reconnects with a non-zero last_seq gets exactly what it missed: everything after that number, once each and in order, and nothing it already had.
#[tokio::test(flavor = "multi_thread")]
async fn contract_studio_runtime_positive_reconnect_from_a_nonzero_last_seq_gets_only_what_was_missed(
) {
    let rig = Rig::new("resume", None, true).await;
    let seqs: Vec<u64> = (0..10)
        .map(|i| rig.state.emit_push("resume_probe", json!({ "i": i })).seq)
        .collect();
    let seen_up_to = seqs[4];
    assert!(seen_up_to > 0);
    let url = format!(
        "ws://127.0.0.1:{}/ws?token={TOKEN}&last_seq={seen_up_to}",
        rig.port()
    );
    let mut socket = Link(tokio_tungstenite::connect_async(url).await.unwrap().0);
    let mut got = Vec::new();
    while got.last() != seqs.last() {
        let ev = socket.until("the missed events", |_| true).await;
        let seq = ev["seq"].as_u64().unwrap();
        assert!(
            seq > seen_up_to,
            "resent an event the window already had: {ev}"
        );
        if ev["event_type"] == "resume_probe" {
            got.push(seq);
        }
    }
    assert_eq!(got, seqs[5..].to_vec());
    assert!(socket.is_quiet().await, "nothing is sent twice");
}
