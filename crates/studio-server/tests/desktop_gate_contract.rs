use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

static RIG_SEQ: AtomicU64 = AtomicU64::new(1);

fn install_fake_clis_once() {
    static READY: OnceLock<PathBuf> = OnceLock::new();
    READY.get_or_init(|| {
        let dir = PathBuf::from(format!("/tmp/dg-clis-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        for name in ["codex", "claude", "gemini"] {
            let p = dir.join(name);
            fs::write(&p, "#!/bin/sh\nexit 0\n").unwrap();
            fs::set_permissions(&p, fs::Permissions::from_mode(0o755)).unwrap();
        }
        let old = std::env::var("PATH").unwrap_or_default();
        std::env::set_var("PATH", format!("{}:{old}", dir.display()));
        dir
    });
}
use studio_server::studio_runtime::{build_studio_router, StudioAppState, StudioServerConfig};
use tower::ServiceExt;

const TOKEN: &str = "desktop-gate-token-0123456789";
const WINDOW: &str = "window-aaaa-1111";
const CALC: &str = "com.apple.calculator";

const FAKE_HYPERDIVE: &str = r#"#!/bin/bash
if [ "$1" = "serve" ]; then
  sock=""
  shift
  while [ $# -gt 0 ]; do
    if [ "$1" = "--socket" ]; then sock="$2"; shift 2; else shift; fi
  done
  exec python3 - "$sock" "$0.uds_methods" <<'PY'
import json, os, socket, sys
sock_path = sys.argv[1]
log_path = sys.argv[2]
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
        with open(log_path, "a", encoding="utf-8") as fh:
            fh.write(method + "\n")
        if method == "shutdown":
            resp = {"id": mid, "ok": True, "result": {"shutdown": True}}
            conn.sendall((json.dumps(resp) + "\n").encode("utf-8"))
            running = False
        else:
            resp = {"id": mid, "ok": True, "result": {"ok": True, "mode": "idle", "capture_active": False, "event_tap_active": False, "held_tickets": 0, "ax_in_use": False}}
            conn.sendall((json.dumps(resp) + "\n").encode("utf-8"))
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
if [ "$1" = "find-app" ]; then
  case "$2" in
    计算器|Calculator|calculator)
      echo '{"ok":true,"app":{"path":"/System/Applications/Calculator.app","bundle_id":"com.apple.calculator","name":"计算器","running_pid":7}}'
      exit 0 ;;
    终端|Terminal|terminal)
      echo '{"ok":true,"app":{"path":"/System/Applications/Utilities/Terminal.app","bundle_id":"com.apple.Terminal","name":"终端","running_pid":0}}'
      exit 0 ;;
    *)
      echo '{"ok":false,"error":"app_not_found"}'
      exit 1 ;;
  esac
fi
if [ "$1" = "release-all" ]; then
  echo "release-all" >> "$0.releases"
  echo '{"ok":true,"released":true}'
  exit 0
fi
if [ "$1" = "audit-evidence" ]; then
  if [ -e "$0.tampered" ]; then echo '{"ok":false,"problems":["event_3_chain_broken"]}'; exit 1; fi
  echo '{"ok":true,"dispatched_steps":2,"verified_steps":1}'; exit 0
fi
[ "$1" = "doctor" ] && { echo '{"capabilities":{}}'; exit 0; }
for a in "$@"; do if [ "$a" = "--dry-run" ]; then echo '{"ok":true,"dry_run":true}'; exit 0; fi; done
echo "$CODEX_HOME" >> "$0.homes"
printf '%s|' "$@" >> "$0.calls"; echo >> "$0.calls"
case "$*" in
  *慢慢来*) sleep 30 ;;
  *没有打开*) echo 'target_app_not_running' >&2; exit 1 ;;
  *算错*) echo '{"ok":true,"display_check":{"expected":"4","matched":false,"read":["5"]}}'; exit 0 ;;
esac
echo '{"ok":true,"display_check":{"matched":true}}'
"#;

const FAKE_SHELL: &str = r#"#!/bin/bash
echo "$2 $$" >> "$0.opened"
echo "{\"event\":\"open\",\"pid\":$$,\"content_top\":28}"
echo '{"event":"loaded"}'
sleep 30
"#;

struct Rig {
    base: PathBuf,
    bin: PathBuf,
    state: Arc<StudioAppState>,
    app: axum::Router,
}

impl Rig {
    fn new(tag: &str) -> Self {
        install_fake_clis_once();
        let seq = RIG_SEQ.fetch_add(1, Ordering::Relaxed);
        let base = PathBuf::from(format!("/tmp/dg-{tag}-{}-{seq}", std::process::id()));
        let ws = base.join("ws");
        fs::create_dir_all(&ws).unwrap();
        let bin = base.join("studio-hyperdive");
        fs::write(&bin, FAKE_HYPERDIVE).unwrap();
        let shell = base.join("studio-desktop");
        fs::write(&shell, FAKE_SHELL).unwrap();
        for p in [&bin, &shell] {
            fs::set_permissions(p, fs::Permissions::from_mode(0o755)).unwrap();
        }
        let state = StudioAppState::try_new(StudioServerConfig {
            workspace_root: ws,
            data_dir: base.join("data"),
            web_dir: None,
            hyperdive_bin: Some(bin.clone()),
            bearer_token: TOKEN.to_string(),
        })
        .unwrap();
        let app = build_studio_router(state.clone());
        Self {
            base,
            bin,
            state,
            app,
        }
    }

    async fn call(&self, method: &str, uri: &str, body: Value) -> (StatusCode, Value) {
        let resp = self
            .app
            .clone()
            .oneshot(
                Request::builder()
                    .method(method)
                    .uri(uri)
                    .header("authorization", format!("Bearer {TOKEN}"))
                    .header("content-type", "application/json")
                    .body(Body::from(body.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = resp.status();
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    async fn start_hyperdive(&self) {
        let (status, body) = self.call("POST", "/api/hyperdive/start", json!({})).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["session"]["running"], true, "{body}");
    }

    async fn stop_hyperdive(&self) {
        let (status, body) = self.call("POST", "/api/hyperdive/stop", json!({})).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["session"]["running"], false, "{body}");
    }

    async fn ask(&self, target: &str, goal: &str) -> (StatusCode, Value) {
        self.call(
            "POST",
            "/api/hyperdive/visual-task",
            json!({ "goal": goal, "target_app": target, "client_window_id": WINDOW }),
        )
        .await
    }

    async fn propose(&self, target: &str, goal: &str) -> Value {
        let (status, body) = self.ask(target, goal).await;
        assert_eq!(status, StatusCode::ACCEPTED, "{body}");
        assert_eq!(body["executed"], false);
        body["pending"].clone()
    }

    async fn confirm(&self, pending: &Value, choice: &str) -> (StatusCode, Value) {
        let uri = format!(
            "/api/hyperdive/pending/{}/confirm",
            pending["pending_id"].as_str().unwrap()
        );
        let body = json!({
            "project_id": pending["project_id"],
            "thread_id": pending["thread_id"],
            "client_window_id": pending["client_window_id"],
            "intent_digest": pending["intent_digest"],
            "choice": choice,
        });
        self.call("POST", &uri, body).await
    }

    fn runs(&self) -> Vec<String> {
        fs::read_to_string(format!("{}.calls", self.bin.display()))
            .unwrap_or_default()
            .lines()
            .map(str::to_string)
            .collect()
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.base);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_desktop_gate_positive_runs_exactly_what_was_shown_once() {
    let rig = Rig::new("pos");
    rig.start_hyperdive().await;
    let (status, apps) = rig.call("GET", "/api/hyperdive/apps", Value::Null).await;
    assert_eq!(
        (status, &apps["apps"][0]["bundle_id"]),
        (StatusCode::OK, &json!(CALC))
    );

    let pending = rig.propose(CALC, "计算 2+3×4").await;
    assert_eq!(pending["target_app"], CALC);
    assert_eq!(pending["user_words"], "计算 2+3×4");
    assert_eq!(pending["options"][0]["choice"], "确认执行");
    assert_eq!(pending["plan"]["expected_display"], "14");
    assert!(rig.runs().is_empty());

    let attempts =
        futures_util::future::join_all((0..10).map(|_| rig.confirm(&pending, "确认执行"))).await;
    let won = attempts
        .iter()
        .filter(|(s, _)| *s == StatusCode::OK)
        .count();
    assert_eq!(won, 1, "{attempts:?}");
    let runs = rig.runs();
    assert_eq!(runs.len(), 1);
    for part in [
        "--goal|计算 2+3×4|",
        "--target|com.apple.calculator|",
        "--expect-display|14|",
    ] {
        assert!(runs[0].contains(part), "{}", runs[0]);
    }
    assert!(!runs[0].contains("--require-saved"));

    let scene = rig
        .propose("org.blenderfoundation.blender", "新建一个场景")
        .await;
    assert_eq!(scene["question"]["kind"], "saved_scene");
    let (status, body) = rig.confirm(&scene, "确认执行").await;
    assert_eq!(
        (status, body["error"].as_str()),
        (StatusCode::CONFLICT, Some("pending_invalid_choice"))
    );
    assert_eq!(
        rig.confirm(&scene, "已保存，确认执行").await.0,
        StatusCode::OK
    );
    assert!(rig.runs()[1].contains("--require-saved"));
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_desktop_gate_positive_leading_zero_uses_the_reading_the_user_picked() {
    let rig = Rig::new("zero");
    rig.start_hyperdive().await;
    let pending = rig.propose(CALC, "算 01+02").await;
    assert_eq!(
        pending["question"],
        json!({ "kind": "leading_zero", "token": "01" })
    );
    assert_eq!(
        pending["options"][1],
        json!({ "choice": "按整数:1", "literal": "算 1+02" })
    );
    let (status, body) = rig.confirm(&pending, "按整数:1").await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    assert!(rig.runs().is_empty());
    let second = body["pending"].clone();
    assert_eq!(second["user_words"], "算 01+02");
    assert_eq!(rig.confirm(&second, "按小数:0.2").await.0, StatusCode::OK);
    let runs = rig.runs();
    assert_eq!(runs.len(), 1);
    assert!(runs[0].contains("--goal|算 1+0.2|"), "{}", runs[0]);
    assert!(runs[0].contains("--expect-display|1.2|"), "{}", runs[0]);
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_desktop_gate_negative_vague_wrong_scope_stale_and_cancelled_never_run() {
    let rig = Rig::new("neg");
    // Raw low-level step still requires an already-running HyperDive daemon.
    let (_, body) = rig
        .call(
            "POST",
            "/api/hyperdive/step",
            json!({
                "owner": { "bundle_id": CALC },
                "mode": "drive_mouse_only",
                "action": { "kind": "click", "x": 1, "y": 1 },
                "client_window_id": WINDOW
            }),
        )
        .await;
    assert_eq!(body["error"], "hyperdive_daemon_not_running");

    // Initiating visual-task when daemon is stopped cleanly auto-starts HyperDive (no 409 contradiction).
    let (st_auto, body_auto) = rig.ask(CALC, "点击 13578").await;
    assert_eq!(st_auto, StatusCode::ACCEPTED, "{body_auto}");
    assert!(rig.state.hyperdive.status().running);

    let pending = rig.propose(CALC, "点击 13578").await;
    for vague in ["嗯", "好的", "继续", "ok", "", "确认"] {
        assert_eq!(rig.confirm(&pending, vague).await.0, StatusCode::CONFLICT);
    }
    for (field, code) in [
        ("project_id", "pending_scope_mismatch"),
        ("thread_id", "pending_scope_mismatch"),
        ("client_window_id", "pending_window_mismatch"),
        ("intent_digest", "pending_intent_mismatch"),
    ] {
        let mut altered = pending.clone();
        altered[field] = json!("another-value-1234");
        let (status, body) = rig.confirm(&altered, "确认执行").await;
        assert_eq!(
            (status, body["error"].as_str()),
            (StatusCode::CONFLICT, Some(code)),
            "{field}"
        );
    }

    let (status, body) = rig
        .call(
            "POST",
            &format!(
                "/api/hyperdive/pending/{}/cancel",
                pending["pending_id"].as_str().unwrap()
            ),
            json!({ "project_id": pending["project_id"], "thread_id": pending["thread_id"] }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        rig.confirm(&pending, "确认执行").await.1["error"],
        "pending_cancelled"
    );

    let before_stop = rig.propose(CALC, "点击 13578").await;
    let _ = rig.state.estop.trigger_estop("test");
    assert_eq!(
        rig.confirm(&before_stop, "确认执行").await.1["error"],
        "estop_engaged"
    );
    let code = rig.state.estop.issue_reset_code().unwrap();
    rig.state.estop.human_reset(&code).unwrap();
    assert_eq!(
        rig.confirm(&before_stop, "确认执行").await.1["error"],
        "pending_stale_estop"
    );

    for (target, goal, code) in [
        (CALC, "算 6/0", "division_by_zero"),
        ("", "点击 1", "target_app_required"),
        ("--args", "点击 1", "target_app_required"),
    ] {
        assert_eq!(rig.ask(target, goal).await.1["error"], code, "{goal}");
    }
    let (_, body) = rig
        .call(
            "POST",
            "/api/hyperdive/visual-task",
            json!({ "goal": "点击 1", "target_app": CALC }),
        )
        .await;
    assert_eq!(body["error"], "client_window_id_required");

    // Security invariant: old receipts must not start the daemon. A new explicit request still works.
    let stop_before_confirm = rig.propose(CALC, "点击 13578").await;
    rig.stop_hyperdive().await;
    let old = rig.confirm(&stop_before_confirm, "确认执行").await;
    assert_eq!(old.0, StatusCode::CONFLICT);
    assert_eq!(old.1["error"], "hyperdive_halted");
    assert!(!rig.state.hyperdive.status().running);
    assert!(rig.runs().is_empty());
    rig.start_hyperdive().await;
    let refused = rig.confirm(&stop_before_confirm, "确认执行").await;
    assert_ne!(refused.0, StatusCode::OK);
    let fresh = rig.propose(CALC, "点击 13578").await;
    let (st_confirm_auto, confirm_auto) = rig.confirm(&fresh, "确认执行").await;
    assert_eq!(st_confirm_auto, StatusCode::OK, "{confirm_auto}");
    assert!(rig.state.hyperdive.status().running);

    let kept = rig.propose(CALC, "点击 13578").await;
    let (ws, thread) = rig.state.active_scope();
    rig.state
        .kernel_store
        .lock()
        .unwrap()
        .update_thread_permission_mode(&ws, &thread, "plan", 1)
        .unwrap();
    for body in [
        rig.ask(CALC, "点击 1").await.1,
        rig.confirm(&kept, "确认执行").await.1,
    ] {
        assert_eq!(body["error"], "permission_mode_plan_readonly");
    }
    assert_eq!(rig.runs().len(), 1, "{:?}", rig.runs());
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_desktop_gate_negative_reports_wrong_results_and_stops_on_estop() {
    let rig = Rig::new("stop");
    rig.start_hyperdive().await;
    let wrong = rig.propose(CALC, "算错 2+2").await;
    let (status, body) = rig.confirm(&wrong, "确认执行").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        (&body["ok"], &body["error"]),
        (&json!(false), &json!("result_not_verified"))
    );
    let closed = rig.propose(CALC, "没有打开").await;
    assert_eq!(
        rig.confirm(&closed, "确认执行").await.1["error"],
        "target_app_not_running"
    );

    let slow = rig.propose(CALC, "慢慢来").await;
    let queued = rig.propose(CALC, "点击 1234").await;
    let started = Instant::now();
    let ((status, body), ()) = tokio::join!(rig.confirm(&slow, "确认执行"), async {
        while rig.runs().len() < 3 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(
            rig.confirm(&queued, "确认执行").await.1["error"],
            "desktop_task_running"
        );
        let (_, permissions) = rig
            .call("GET", "/api/desktop/permissions", Value::Null)
            .await;
        for item in permissions["items"].as_array().unwrap() {
            assert_eq!(
                (&item["active"], &item["active_detail"]),
                (&json!("yes"), &json!("desktop_task_driving"))
            );
        }
        let _ = rig.state.estop.trigger_estop("test");
    });
    assert_eq!(status, StatusCode::BAD_GATEWAY, "{body}");
    assert_eq!(body["ok"], false);
    assert!(started.elapsed() < Duration::from_secs(10));
    assert_eq!(rig.runs().len(), 3);
    let (_, permissions) = rig
        .call("GET", "/api/desktop/permissions", Value::Null)
        .await;
    assert_eq!(permissions["items"][0]["active"], "no");
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_desktop_gate_positive_a_web_task_shows_its_address_and_closes_its_window() {
    let rig = Rig::new("web");
    rig.start_hyperdive().await;
    let url = "https://example.com/game?level=1";
    for backend in ["codex", "claude", "gemini"] {
        let (status, body) = rig
            .call(
                "POST",
                "/api/hyperdive/visual-task",
                json!({
                    "goal": "通过第一关", "web_url": url, "backend": backend, "target_app": CALC,
                    "mode": "drive_mixed", "client_window_id": WINDOW
                }),
            )
            .await;
        assert_eq!(status, StatusCode::ACCEPTED, "{body}");
        let pending = &body["pending"];
        assert_eq!(pending["target_app"], url);
        assert_eq!(pending["plan"]["web_url"], url);
        let opened = rig.base.join("studio-desktop.opened");
        let before = fs::read_to_string(&opened)
            .unwrap_or_default()
            .lines()
            .count();
        let (status, body) = rig.confirm(pending, "确认执行").await;
        assert_eq!(
            (status, &body["ok"]),
            (StatusCode::OK, &json!(true)),
            "{body}"
        );
        assert_eq!(body["evidence_audit"]["verified_steps"], 1);
        let lines = fs::read_to_string(&opened).unwrap();
        assert_eq!(lines.lines().count(), before + 1);
        let (shown, pid) = lines.lines().last().unwrap().rsplit_once(' ').unwrap();
        assert_eq!(shown, url);
        let run = rig.runs().pop().unwrap();
        for part in [
            format!("--backend|{backend}|"),
            format!("--target-pid|{pid}|--content-top|28|"),
        ] {
            assert!(run.contains(&part), "{run}");
        }
        assert!(!run.contains("--target|"));
        let alive = std::process::Command::new("ps")
            .args(["-p", pid])
            .output()
            .unwrap();
        assert!(!alive.status.success());
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_desktop_gate_negative_bad_addresses_and_broken_records_are_not_success() {
    let rig = Rig::new("webneg");
    rig.start_hyperdive().await;
    for (field, value, want) in [
        ("web_url", "file:///etc/passwd", "invalid_web_url"),
        ("web_url", "https://bank.com@evil.com/", "invalid_web_url"),
        ("target_app", "https://example.com/", "target_app_required"),
    ] {
        let mut body = json!({ "goal": "看看", "client_window_id": WINDOW });
        body[field] = json!(value);
        let (status, body) = rig.call("POST", "/api/hyperdive/visual-task", body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(body["error"], want);
    }
    assert!(rig.runs().is_empty());

    fs::write(format!("{}.tampered", rig.bin.display()), "").unwrap();
    let pending = rig.propose(CALC, "点击 1234").await;
    let (_, body) = rig.confirm(&pending, "确认执行").await;
    assert_eq!(
        (&body["ok"], &body["error"]),
        (&json!(false), &json!("evidence_inconsistent"))
    );

    fs::remove_file(rig.base.join("studio-desktop")).unwrap();
    let (_, body) = rig
        .call(
            "POST",
            "/api/hyperdive/visual-task",
            json!({ "goal": "看看", "web_url": "https://example.com/", "client_window_id": WINDOW }),
        )
        .await;
    let (_, body) = rig.confirm(&body["pending"], "确认执行").await;
    assert_eq!(body["error"], "web_window_unavailable");
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_desktop_gate_positive_the_chosen_account_does_the_work() {
    let rig = Rig::new("account");
    rig.start_hyperdive().await;
    for (slot, vendor) in [("work", "codex"), ("other", "claude")] {
        let body = json!({ "slot_id": slot, "label": format!("My {slot}"), "vendor": vendor });
        let (status, made) = rig.call("POST", "/api/accounts", body).await;
        assert!(status.is_success(), "{made}");
    }
    let ask = |slot: &str| {
        let body = json!({ "goal": "计算 2+3×4", "target_app": CALC, "client_window_id": WINDOW, "account_slot": slot });
        rig.call("POST", "/api/hyperdive/visual-task", body)
    };
    for wrong in ["other", "gone"] {
        let (status, refused) = ask(wrong).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{wrong}: {refused}");
        assert_eq!(refused["error"], "account_slot_not_found");
    }
    let (_, asked) = ask("work").await;
    let pending = &asked["pending"];
    assert_eq!(pending["plan"]["account_label"], "My work", "{asked}");
    let (status, done) = rig.confirm(pending, "确认执行").await;
    assert_eq!(status, StatusCode::OK, "{done}");
    let homes = fs::read_to_string(format!("{}.homes", rig.bin.display())).unwrap();
    let home = Path::new(homes.trim());
    assert!(home.starts_with(rig.base.join("data")), "{homes}");
    assert!(home.ends_with("work"), "{homes}");

    let (_, asked) = ask("work").await;
    let (status, _) = rig.call("DELETE", "/api/accounts/work", Value::Null).await;
    assert!(status.is_success());
    let (status, refused) = rig.confirm(&asked["pending"], "确认执行").await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{refused}");
    assert_eq!(
        rig.runs().len(),
        1,
        "nothing runs without the chosen account"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_desktop_gate_positive_session_lease_efforts_rounds_and_high_risk_secondary_confirm(
) {
    let rig = Rig::new("lease");

    // 1. low/medium/high efforts with max_rounds=0 / 180 / 500 are accepted (no 12/32 cap!),
    // while autonomous unattended visual loops still cap effort at high (rejecting xhigh/max/persistent).
    for (effort, rounds) in [("low", 0u32), ("medium", 180u32), ("high", 500u32)] {
        let (status, body) = rig
            .call(
                "POST",
                "/api/hyperdive/visual-task",
                json!({
                    "goal": "点击 1",
                    "target_app": CALC,
                    "effort": effort,
                    "max_rounds": rounds,
                    "client_window_id": WINDOW
                }),
            )
            .await;
        assert_eq!(status, StatusCode::ACCEPTED, "{effort}/{rounds}: {body}");
        assert_eq!(body["pending"]["plan"]["effort"], effort);
        assert_eq!(body["pending"]["plan"]["max_rounds"], rounds);
    }
    for capped in ["xhigh", "max", "persistent"] {
        let (st_cap, body_cap) = rig
            .call(
                "POST",
                "/api/hyperdive/visual-task",
                json!({
                    "goal": "点击 1",
                    "target_app": CALC,
                    "effort": capped,
                    "client_window_id": WINDOW
                }),
            )
            .await;
        assert_eq!(st_cap, StatusCode::BAD_REQUEST, "{capped}: {body_cap}");
    }

    // 2. Grant single-session desktop lease -> GET confirms active, Routine task runs immediately!
    let (st_g0, lease0) = rig
        .call("GET", "/api/hyperdive/session-lease", Value::Null)
        .await;
    assert_eq!((st_g0, &lease0["active"]), (StatusCode::OK, &json!(false)));

    let (st_grant, granted) = rig
        .call(
            "POST",
            "/api/hyperdive/session-lease",
            json!({ "grant": true }),
        )
        .await;
    assert_eq!(
        (st_grant, &granted["active"]),
        (StatusCode::OK, &json!(true))
    );
    let epoch_at_grant = granted["estop_epoch"].as_u64().unwrap();
    assert_eq!(granted["lease"]["granted_estop_epoch"], epoch_at_grant);

    let (st_routine, routine_body) = rig
        .call(
            "POST",
            "/api/hyperdive/visual-task",
            json!({
                "goal": "点击 13578",
                "target_app": CALC,
                "max_rounds": 0,
                "client_window_id": WINDOW
            }),
        )
        .await;
    assert_eq!(
        (st_routine, &routine_body["ok"]),
        (StatusCode::OK, &json!(true)),
        "Routine task with valid session lease must dispatch immediately: {routine_body}"
    );
    let last_run = rig.runs().pop().unwrap();
    assert!(last_run.contains("--max-rounds|0|"), "{last_run}");
    assert!(last_run.contains("--max-duration-ms|0|"), "{last_run}");

    let (status, _) = rig
        .call(
            "POST",
            "/api/hyperdive/visual-task",
            json!({
                "goal":"点击 13578","target_app": CALC,"max_duration_ms": 60_000,
                "client_window_id": WINDOW
            }),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert!(rig
        .runs()
        .last()
        .unwrap()
        .contains("--max-duration-ms|60000|"));

    // 3. High-risk targets/goals ALWAYS require secondary click confirmation even with valid lease!
    for (target, goal) in [
        ("com.apple.Terminal", "查看当前目录"),
        ("com.apple.systempreferences", "打开网络面板"),
        ("com.apple.keychainaccess", "查看证书"),
        ("com.apple.DiskUtility", "查看卷信息"),
        ("com.1password.1password", "打开列表"),
        (CALC, "确认付款 200 元"),
        ("com.apple.Notes", "清空废纸篓并永久删除"),
    ] {
        let (st_hr, hr_body) = rig
            .call(
                "POST",
                "/api/hyperdive/visual-task",
                json!({
                    "goal": goal,
                    "target_app": target,
                    "client_window_id": WINDOW
                }),
            )
            .await;
        assert_eq!(
            st_hr,
            StatusCode::ACCEPTED,
            "HighRisk ({target}, {goal}) must NEVER bypass confirmation: {hr_body}"
        );
        assert_eq!(hr_body["executed"], false);
        assert_eq!(hr_body["pending"]["risk"], "high_risk");
    }

    // 4. E-Stop instantaneously invalidates the session lease AND fires host release hook!
    let receipt = rig.state.estop.trigger_estop("lease_invalidation_test");
    assert!(
        receipt.hooks_invoked >= 1,
        "host-side anti-stuck-key E-Stop release hook must be registered and invoked"
    );
    let (_, after_estop) = rig
        .call("GET", "/api/hyperdive/session-lease", Value::Null)
        .await;
    assert_eq!(after_estop["active"], false);

    // Wait briefly for the off-thread release hook to contact the UDS daemon.
    let uds_log_path = format!("{}.uds_methods", rig.bin.display());
    let mut saw_estop_rpc = false;
    for _ in 0..40 {
        if fs::read_to_string(&uds_log_path)
            .unwrap_or_default()
            .lines()
            .any(|l| l == "emergency_stop")
        {
            saw_estop_rpc = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(
        saw_estop_rpc,
        "host E-Stop release hook must signal running HyperDive daemon"
    );

    // After resetting E-Stop, the old lease epoch is stale -> lease stays invalid!
    let code = rig.state.estop.issue_reset_code().unwrap();
    rig.state.estop.human_reset(&code).unwrap();
    let (_, after_reset) = rig
        .call("GET", "/api/hyperdive/session-lease", Value::Null)
        .await;
    assert_eq!(
        after_reset["active"], false,
        "lease bound to pre-estop epoch must remain invalid after reset"
    );
    let (st_post_reset, post_reset_body) = rig.ask(CALC, "点击 12").await;
    assert_eq!(
        st_post_reset, StatusCode::ACCEPTED,
        "after E-Stop invalidates lease, routine task must require confirmation again: {post_reset_body}"
    );

    // 5. Grant and explicitly revoke lease.
    let (st_regrant, _) = rig
        .call(
            "POST",
            "/api/hyperdive/session-lease",
            json!({ "grant": true }),
        )
        .await;
    assert_eq!(st_regrant, StatusCode::OK);
    let (st_revoke, revoked) = rig
        .call(
            "POST",
            "/api/hyperdive/session-lease",
            json!({ "grant": false }),
        )
        .await;
    assert_eq!(
        (st_revoke, &revoked["active"]),
        (StatusCode::OK, &json!(false))
    );
    assert_eq!(rig.ask(CALC, "点击 34").await.0, StatusCode::ACCEPTED);
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_desktop_chat_bridge_resolves_chinese_apps_respects_lease_and_gates_high_risk() {
    use studio_server::desktop_gate::chat_bridge::run_chat_desktop_task;

    let rig = Rig::new("bridge");
    let (ws_id, thr_id) = rig.state.active_scope();

    // 0. J4 Security Invariant: when HyperDive is OFF, model calling desktop_task MUST be refused
    // and MUST NOT auto-start HyperDive or screen capture!
    let state_clone = Arc::clone(&rig.state);
    let (ws0, thr0) = (ws_id.clone(), thr_id.clone());
    let off_err = tokio::task::spawn_blocking(move || {
        run_chat_desktop_task(
            &state_clone,
            &ws0,
            &thr0,
            "计算器",
            "计算 2+3×4",
            "codex_app_server",
            None,
            None,
            "gpt-5.3-codex",
            "low",
        )
    })
    .await
    .unwrap()
    .unwrap_err();
    assert!(
        off_err.contains("hyperdive_disabled_enable_in_ui"),
        "expected refusal while HyperDive is off, got: {off_err}"
    );
    assert!(
        !rig.state.hyperdive.status().running,
        "model tool call must never auto-start HyperDive when off"
    );

    // Explicitly turn HyperDive ON as the user would.
    rig.start_hyperdive().await;

    // 1. Without a session lease, Chinese app name resolves to com.apple.calculator and stages a 1-click pending_confirmation card,
    // strictly preserving the turn's bound model and effort ("low", never silently overwritten to "medium"!).
    let state_clone = Arc::clone(&rig.state);
    let (ws1, thr1) = (ws_id.clone(), thr_id.clone());
    let pending_resp = tokio::task::spawn_blocking(move || {
        run_chat_desktop_task(
            &state_clone,
            &ws1,
            &thr1,
            "计算器",
            "计算 2+3×4",
            "codex_app_server",
            None,
            None,
            "gpt-6.1-sol",
            "low",
        )
    })
    .await
    .unwrap()
    .unwrap();
    assert_eq!(pending_resp["status"], "pending_confirmation");
    assert_eq!(pending_resp["executed"], false);
    assert_eq!(pending_resp["target_app"], "com.apple.calculator");
    assert_eq!(pending_resp["risk"], "routine");
    assert_eq!(pending_resp["visual_binding"]["backend"], "codex");
    assert_eq!(pending_resp["visual_binding"]["model_id"], "gpt-6.1-sol");
    assert_eq!(pending_resp["visual_binding"]["effort"], "low");

    // 1b. J2 Negative: unsupported provider, text-only model, or disallowed unattended effort fail closed (zero silent fallback).
    for (prov, mdl, eff, expected_sub) in [
        (
            "custom_api",
            "gpt-5.3-codex",
            "low",
            "visual_binding_provider_unsupported",
        ),
        (
            "codex_app_server",
            "text-embedding-3-large",
            "low",
            "visual_binding_model_no_vision",
        ),
        (
            "codex_app_server",
            "gpt-5.3-codex",
            "max",
            "visual_binding_effort_rejected",
        ),
    ] {
        let state_clone = Arc::clone(&rig.state);
        let (wsb, thrb) = (ws_id.clone(), thr_id.clone());
        let p = prov.to_string();
        let m = mdl.to_string();
        let e = eff.to_string();
        let err = tokio::task::spawn_blocking(move || {
            run_chat_desktop_task(
                &state_clone,
                &wsb,
                &thrb,
                "计算器",
                "点击 1",
                &p,
                None,
                None,
                &m,
                &e,
            )
        })
        .await
        .unwrap()
        .unwrap_err();
        assert!(err.contains(expected_sub), "{prov}/{mdl}/{eff}: got {err}");
    }

    // 2. Grant single-session lease -> Routine Chinese app & URL run directly with exact bound effort!
    let (st_grant, _) = rig
        .call(
            "POST",
            "/api/hyperdive/session-lease",
            json!({ "grant": true }),
        )
        .await;
    assert_eq!(st_grant, StatusCode::OK);

    let state_clone = Arc::clone(&rig.state);
    let (ws2, thr2) = (ws_id.clone(), thr_id.clone());
    let direct_resp = tokio::task::spawn_blocking(move || {
        run_chat_desktop_task(
            &state_clone,
            &ws2,
            &thr2,
            "计算器",
            "点击 13578",
            "codex_app_server",
            None,
            None,
            "gpt-6.1-sol",
            "low",
        )
    })
    .await
    .unwrap()
    .unwrap();
    assert_eq!(direct_resp["status"], "executed", "{direct_resp}");
    assert_eq!(direct_resp["dispatched_via_lease"], true);
    assert_eq!(direct_resp["ok"], true);
    assert_eq!(direct_resp["target_app"], "com.apple.calculator");
    let last_run = rig.runs().pop().unwrap();
    assert!(
        last_run.contains("--model|gpt-6.1-sol|--effort|low|"),
        "expected exact bound model+effort, got: {last_run}"
    );

    // 3. Even with valid lease, Chinese high-risk app ("终端") or high-risk goal ("付款") ALWAYS returns pending_confirmation!
    for (target, goal) in [("终端", "列出文件"), ("计算器", "转账付款 500 元")] {
        let state_clone = Arc::clone(&rig.state);
        let (ws3, thr3) = (ws_id.clone(), thr_id.clone());
        let t = target.to_string();
        let g = goal.to_string();
        let hr = tokio::task::spawn_blocking(move || {
            run_chat_desktop_task(
                &state_clone,
                &ws3,
                &thr3,
                &t,
                &g,
                "codex_app_server",
                None,
                None,
                "gpt-6.1-sol",
                "low",
            )
        })
        .await
        .unwrap()
        .unwrap();
        assert_eq!(
            hr["status"], "pending_confirmation",
            "{target}/{goal}: {hr}"
        );
        assert_eq!(hr["executed"], false);
        assert_eq!(hr["risk"], "high_risk");
    }

    // 4. Rejects malicious URLs/targets cleanly.
    for bad in ["file:///etc/passwd", "--args", "../Calculator"] {
        let state_clone = Arc::clone(&rig.state);
        let (ws4, thr4) = (ws_id.clone(), thr_id.clone());
        let b = bad.to_string();
        let err = tokio::task::spawn_blocking(move || {
            run_chat_desktop_task(
                &state_clone,
                &ws4,
                &thr4,
                &b,
                "打开",
                "codex_app_server",
                None,
                None,
                "gpt-6.1-sol",
                "low",
            )
        })
        .await
        .unwrap()
        .unwrap_err();
        assert!(
            err == "invalid_web_url" || err == "invalid_target_app",
            "{bad}: {err}"
        );
    }

    // 5. Web URL with interactive address_ready shell passes --navigate-url to studio-hyperdive!
    let addr_shell = r#"#!/bin/bash
echo "$2 $$" >> "$0.opened"
echo "{\"event\":\"open\",\"pid\":$$,\"content_top\":28}"
echo '{"event":"address_ready"}'
sleep 30
"#;
    let shell_path = rig.base.join("studio-desktop");
    fs::write(&shell_path, addr_shell).unwrap();
    fs::set_permissions(&shell_path, fs::Permissions::from_mode(0o755)).unwrap();
    let state_clone = Arc::clone(&rig.state);
    let (ws5, thr5) = (ws_id.clone(), thr_id.clone());
    let web_resp = tokio::task::spawn_blocking(move || {
        run_chat_desktop_task(
            &state_clone,
            &ws5,
            &thr5,
            "http://localhost:3000/dashboard?tab=1",
            "打开统计面板",
            "codex_app_server",
            None,
            None,
            "gpt-6.1-sol",
            "low",
        )
    })
    .await
    .unwrap()
    .unwrap();
    assert_eq!(web_resp["status"], "executed", "{web_resp}");
    let web_run = rig.runs().pop().unwrap();
    assert!(
        web_run.contains("--navigate-url|http://localhost:3000/dashboard?tab=1|"),
        "address_ready web task must pass --navigate-url: {web_run}"
    );

    // 6. J1: HyperDive halt NEVER engages global E-Stop, cancels pending cards/leases, and lets Studio chat continue unaffected.
    let (st_halt, halt_res) = rig
        .call(
            "POST",
            "/api/hyperdive/halt",
            json!({ "reason": "capsule_stop_button" }),
        )
        .await;
    assert_eq!(st_halt, StatusCode::OK);
    assert_eq!(halt_res["halted"], true);
    assert_eq!(halt_res["estop_engaged"], false);
    assert_eq!(halt_res["chat_unaffected"], true);
    assert!(rig.state.desktop_gate.is_halted());
    assert!(!rig.state.estop.is_engaged());

    // Lease was revoked by HyperDive halt; resume clears halt cleanly without E-Stop reset token.
    let (st_lease, lease_after) = rig
        .call("GET", "/api/hyperdive/session-lease", json!({}))
        .await;
    assert_eq!(
        (st_lease, &lease_after["active"]),
        (StatusCode::OK, &json!(false))
    );
    let (st_resume, resume_res) = rig.call("POST", "/api/hyperdive/resume", json!({})).await;
    assert_eq!(
        (st_resume, &resume_res["halted"]),
        (StatusCode::OK, &json!(false))
    );
    assert!(!rig.state.desktop_gate.is_halted());

    // 7. J5 Settings: round-trips valid HyperDive settings and rejects invalid enum/bounds.
    let (st_bad, _) = rig
        .call(
            "POST",
            "/api/hyperdive/settings",
            json!({ "model_speed": "warp_speed" }),
        )
        .await;
    assert_eq!(st_bad, StatusCode::BAD_REQUEST);
    let (st_bad2, _) = rig
        .call(
            "POST",
            "/api/hyperdive/settings",
            json!({ "max_concurrent_sessions": 99 }),
        )
        .await;
    assert_eq!(st_bad2, StatusCode::BAD_REQUEST);
    let (st_ok, saved) = rig
        .call(
            "POST",
            "/api/hyperdive/settings",
            json!({
                "hotkey": "Option+Space",
                "model_speed": "fast",
                "mouse_speed": "fast",
                "custom_instructions": "避免点击系统电源按钮",
                "type_while_working": true,
                "safety_policy": "confirm_high_risk",
                "default_execution_mode": "pure_vision",
                "multi_color_cursor": true,
                "max_concurrent_sessions": 3
            }),
        )
        .await;
    assert_eq!(st_ok, StatusCode::OK);
    assert_eq!(saved["settings"]["model_speed"], "fast");
    assert_eq!(saved["settings"]["max_concurrent_sessions"], 3);
    let (st_get, fetched) = rig.call("GET", "/api/hyperdive/settings", json!({})).await;
    assert_eq!(st_get, StatusCode::OK);
    assert_eq!(
        fetched["settings"]["custom_instructions"],
        "避免点击系统电源按钮"
    );
    let (st_clr, cleared) = rig
        .call("POST", "/api/hyperdive/memory/clear", json!({}))
        .await;
    assert_eq!(
        (st_clr, &cleared["cleared"]),
        (StatusCode::OK, &json!(true))
    );

    // 8. E-Stop when daemon is stopped falls back to `studio-hyperdive release-all` so keys/buttons never stick!
    rig.stop_hyperdive().await;
    let _ = rig.state.estop.trigger_estop("fallback_release_test");
    let rel_log = format!("{}.releases", rig.bin.display());
    let mut saw_fallback = false;
    for _ in 0..40 {
        if fs::read_to_string(&rel_log)
            .unwrap_or_default()
            .lines()
            .any(|l| l == "release-all")
        {
            saw_fallback = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(
        saw_fallback,
        "host E-Stop release hook must invoke release-all CLI fallback when daemon is stopped"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_desktop_gate_k_independent_ordinary_and_sensitive() {
    let rig = Rig::new("k-session");
    rig.start_hyperdive().await;
    let (project, thread) = rig.state.active_scope();
    let id = "hd-44a10527-57a7-41f8-a205-2e4caf583591";
    let request = |goal: &str| json!({"client_window_id":id,"session_id":id,"project_id":project,"target_app":"com.google.Chrome","goal":goal,"backend":"codex","model_id":"gpt-6.1-sol","effort":"low","mode":"drive_mixed"});
    let path = "/api/hyperdive/visual-task";
    let (status, res) = rig.call("POST", path, request("打开浏览器")).await;
    assert_eq!(status, StatusCode::OK, "{res}");
    assert!(res["pending"].is_null());
    assert_eq!(rig.runs().len(), 1);
    assert!(rig.runs()[0].contains("--model|gpt-6.1-sol|--effort|low|"));
    let (_, history) = rig
        .call("GET", &format!("/api/hyperdive/session/{id}"), Value::Null)
        .await;
    assert_eq!(history["history"][0]["goal"], "打开浏览器");
    assert_eq!(
        history["history"][0]["state"], "unverified",
        "no completion record"
    );
    assert_ne!(id, thread);
    for goal in [
        "上传附件",
        "填写银行卡号",
        "提交身份证",
        "支付",
        "enter credit card",
    ] {
        let (code, proposed) = rig.call("POST", path, request(goal)).await;
        assert_eq!(code, StatusCode::ACCEPTED, "{proposed}");
        let pending = &proposed["pending"];
        assert_eq!(pending["thread_id"], id);
        assert_eq!(pending["risk"], "high_risk");
        let cancel = format!(
            "/api/hyperdive/pending/{}/cancel",
            pending["pending_id"].as_str().unwrap()
        );
        let (status, _) = rig
            .call(
                "POST",
                &cancel,
                json!({"project_id":project,"thread_id":id}),
            )
            .await;
        assert_eq!(status, StatusCode::OK);
        assert_ne!(rig.confirm(pending, "确认执行").await.0, StatusCode::OK);
    }
    let mut wrong = request("普通浏览");
    wrong["project_id"] = json!("different-workspace");
    assert_eq!(rig.call("POST", path, wrong).await.0, StatusCode::CONFLICT);
    rig.call("POST", "/api/hyperdive/halt", json!({"reason":"contract"}))
        .await;
    let (_, refused) = rig.call("POST", path, request("打开浏览器")).await;
    assert_eq!(refused["error"], "hyperdive_halted");
    assert_eq!(rig.runs().len(), 1);
    rig.stop_hyperdive().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_desktop_gate_status_probe_error_preserves_daemon() {
    let rig = Rig::new("probe");
    rig.start_hyperdive().await;
    let path = PathBuf::from(rig.state.hyperdive.status().socket_path);
    let hidden = path.with_extension("hidden");
    fs::rename(&path, &hidden).unwrap();
    assert!(!rig.state.hyperdive.status().running);
    fs::rename(&hidden, &path).unwrap();
    assert!(rig.state.hyperdive.status().running);
    rig.stop_hyperdive().await;
}

#[tokio::test]
async fn contract_local_privacy_and_host_settings() {
    let rig = Rig::new("local-actions");
    let ops = "/api/diagnostics/local";
    let host = "/api/settings/host-access";
    for (path, body) in [
        (ops, json!({"op":"clear"})),
        (host, json!({"op":"mode","mode":"full","confirmed":true})),
    ] {
        let rsp = rig
            .app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(path)
                    .header("content-type", "application/json")
                    .body(Body::from(body.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(rsp.status(), StatusCode::UNAUTHORIZED);
    }
    assert_eq!(rig.call("GET", host, json!({})).await.1["mode"], "ask");
    assert_eq!(
        rig.call("POST", host, json!({"op":"mode","mode":"full"}))
            .await
            .0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        rig.call(
            "POST",
            host,
            json!({"op":"mode","mode":"full","confirmed":true})
        )
        .await
        .1["mode"],
        "full"
    );
    let (status, reply) = rig
        .call(
            "POST",
            &format!("{host}?private=PRIVATE_CANARY"),
            json!({"op":"mode","mode":"remember"}),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(reply, json!({"mode":"remember","grants":0}));
    let ui = json!({"area":"desktop","control":"dive_start","gesture":"click","ordinal":2,"interaction":7,"at":1});
    let mut bad = ui.clone();
    bad["text"] = json!("PRIVATE_CANARY");
    assert!(rig
        .call("POST", ops, json!({"op":"record","events":[bad]}))
        .await
        .0
        .is_client_error());
    let record = json!({"op":"record","events":[ui]});
    assert_eq!(
        rig.call("POST", ops, record.clone()).await.0,
        StatusCode::OK
    );
    let (status, r) = rig.call("POST", ops, json!({"op":"replay"})).await;
    assert_eq!(status, StatusCode::OK);
    let path = PathBuf::from(r["log"].as_str().unwrap());
    let file = fs::read_to_string(&path).unwrap();
    assert!(file.contains("dive_start") && file.contains("/api/settings/host-access"));
    for secret in [
        "PRIVATE_CANARY",
        TOKEN,
        "confirmed",
        "/api/diagnostics/local",
    ] {
        assert!(!file.contains(secret));
    }
    let html = fs::read_to_string(r["replay"].as_str().unwrap()).unwrap();
    assert!(
        html.contains("dive_start")
            && !html.contains("PRIVATE_CANARY")
            && !html.contains("/*OPERATIONS*/")
    );
    assert_eq!(
        rig.call("POST", ops, json!({"op":"disable"})).await.1["enabled"],
        false
    );
    rig.call("POST", ops, record).await;
    rig.call("POST", ops, json!({"op":"status"})).await;
    assert_eq!(file, fs::read_to_string(&path).unwrap());
    assert_eq!(
        rig.call("POST", ops, json!({"op":"clear"})).await.0,
        StatusCode::OK
    );
    assert!(!path.exists());
    assert_eq!(
        rig.call("POST", ops, json!({"op":"enable"})).await.1["enabled"],
        true
    );
}
