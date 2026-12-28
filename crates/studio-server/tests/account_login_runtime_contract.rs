use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};
use studio_kernel_rpc::loopback_rpc::LoopbackBindAddr;
use studio_server::studio_runtime::{
    build_studio_router, spawn_studio_server, StudioAppState, StudioServerConfig,
};
use tower::ServiceExt;

const TOKEN: &str = "account-login-token-1234567890";
const SECRET: &str = "sk-fake-0123456789abcdefTOKEN";
const URL: &str = "https://auth.openai.com/codex/device";
const CODE: &str = "JXCM-NQKLU";

const FAKE_CODEX: &str = r#"#!/usr/bin/env python3
import json, os, subprocess, sys, time
home = os.environ.get("CODEX_HOME") or sys.exit(90)
at = lambda name: os.path.join(home, name)
has = lambda name: os.path.exists(at(name))
born = time.monotonic()
abandoned = lambda: not os.path.isdir(home) or time.monotonic() - born > 60
with open(at("calls"), "a") as f:
    f.write(" ".join(sys.argv[1:]) + "\n")
if sys.argv[1:] == ["login", "status"]:
    print("__SECRET__")
    sys.exit(0 if has("signed-in") else 1)
if sys.argv[1] == "login":
    child = subprocess.Popen(["/bin/sleep", "60"])
    with open(at("pids"), "w") as f:
        f.write(f"{os.getpid()} {child.pid}\n")
    print("Follow https://auth.openai.com.evil.example/steal first")
    print("Open __URL__\n\n   __CODE__\n\nsession __SECRET__", flush=True)
    while not has("finish"):
        if abandoned():
            sys.exit(9)
        time.sleep(0.03)
    open(at("signed-in"), "w").close()
    sys.exit(0)
limits = lambda used: {"rateLimits": {"limitId": "codex",
    "primary": {"usedPercent": used, "windowDurationMins": 300, "resetsAt": 4000000000},
    "secondary": {"usedPercent": 20, "windowDurationMins": 10080, "resetsAt": 4000500000}}}
for raw in sys.stdin:
    msg = json.loads(raw)
    mid, m = msg.get("id"), msg.get("method")
    say = lambda **kv: print(json.dumps({"jsonrpc": "2.0", **kv}), flush=True)
    if m == "initialize":
        say(id=mid, result={"ok": True})
    elif m == "account/rateLimits/read":
        known = has("signed-in")
        if has("slow"):
            open(at("asked"), "w").close()
        while has("slow") and not abandoned():
            time.sleep(0.03)
        if known:
            say(id=mid, result=limits(35))
        else:
            say(id=mid, error={"code": -32600, "message": "auth required __SECRET__"})
    elif m == "model/list":
        open(at("models-asked"), "w").close()
        while has("silent") and not abandoned():
            time.sleep(0.03)
        say(id=mid, result={"models": [{"id": "gpt-6-luna"}]})
    elif m == "thread/start":
        say(id=mid, result={"thread": {"id": "thr-1"}})
    elif m == "turn/start":
        full = has("limit-hit")
        say(method="account/rateLimits/updated", params=limits(100 if full else 60))
        if full:
            sys.exit(1)
        say(method="item/agentMessage/delta", params={"delta": "fine"})
        say(method="turn/completed", params={"turn": {"id": "t", "status": "completed"}})
"#;

fn write_exec(path: &Path, body: &str) {
    fs::write(path, body).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

fn fake_programs() -> &'static Path {
    static READY: OnceLock<PathBuf> = OnceLock::new();
    READY.get_or_init(|| {
        let dir = PathBuf::from(format!("/tmp/sn-account-login-bin-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let codex = FAKE_CODEX
            .replace("__SECRET__", SECRET)
            .replace("__URL__", URL)
            .replace("__CODE__", CODE);
        write_exec(&dir.join("codex"), &codex);
        for other in ["claude", "gemini", "agy"] {
            write_exec(&dir.join(other), "#!/bin/sh\nexit 97\n");
        }
        write_exec(
            &dir.join("opener"),
            &format!("#!/bin/sh\necho \"$*\" >> {}/opened\n", dir.display()),
        );
        std::env::set_var(
            "PATH",
            format!(
                "{}:{}",
                dir.display(),
                std::env::var("PATH").unwrap_or_default()
            ),
        );
        std::env::set_var("STUDIO_LOGIN_OPENER", dir.join("opener"));
        dir
    })
}

struct Rig {
    base: PathBuf,
    state: Arc<StudioAppState>,
    app: axum::Router,
}

impl Rig {
    async fn new(tag: &str) -> Self {
        fake_programs();
        let base = PathBuf::from(format!(
            "/tmp/sn-account-login-{tag}-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&base);
        let ws = base.join("ws");
        fs::create_dir_all(&ws).unwrap();
        Command::new("git")
            .args(["init", "-q"])
            .current_dir(&ws)
            .output()
            .unwrap();
        let state = StudioAppState::try_new(StudioServerConfig {
            workspace_root: ws,
            data_dir: base.join("data"),
            web_dir: None,
            hyperdive_bin: None,
            bearer_token: TOKEN.to_string(),
        })
        .unwrap();
        let app = build_studio_router(Arc::clone(&state));
        let rig = Self { base, state, app };
        rig.add("work", "codex").await;
        rig
    }

    async fn call_as(
        &self,
        token: &str,
        method: &str,
        uri: &str,
        body: Value,
    ) -> (StatusCode, Value) {
        let request = Request::builder()
            .method(method)
            .uri(uri)
            .header("authorization", format!("Bearer {token}"))
            .header("content-type", "application/json")
            .body(Body::from(if body.is_null() {
                String::new()
            } else {
                body.to_string()
            }))
            .unwrap();
        let resp = self.app.clone().oneshot(request).await.unwrap();
        let status = resp.status();
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    async fn call(&self, method: &str, uri: &str, body: Value) -> (StatusCode, Value) {
        self.call_as(TOKEN, method, uri, body).await
    }

    async fn add(&self, slot: &str, vendor: &str) {
        let (status, body) = self
            .call(
                "POST",
                "/api/accounts",
                json!({"slot_id": slot, "vendor": vendor}),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
    }

    async fn launch(&self) -> (StatusCode, Value) {
        self.call(
            "POST",
            "/api/accounts/work/login",
            json!({"mode": "device_code", "launch": true}),
        )
        .await
    }

    async fn accounts(&self) -> Value {
        let (status, body) = self.call("GET", "/api/accounts", Value::Null).await;
        assert_eq!(status, StatusCode::OK);
        body
    }

    async fn login_when(&self, what: &str, done: impl Fn(&Value) -> bool) -> Value {
        let started = Instant::now();
        loop {
            let login = self.accounts().await["logins"]["work"].clone();
            if done(&login) {
                return login;
            }
            assert!(
                started.elapsed() < Duration::from_secs(20),
                "{what}: {login}"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    async fn quota_when(&self, what: &str, done: impl Fn(&Value) -> bool) -> Value {
        let started = Instant::now();
        loop {
            let (_, body) = self.call("GET", "/api/quota", Value::Null).await;
            let nodes: Vec<Value> = body["quota"]["vendors"]
                .as_array()
                .unwrap()
                .iter()
                .flat_map(|v| v["accounts"].as_array().unwrap().clone())
                .collect();
            let work = nodes
                .iter()
                .find(|n| n["slot_id"] == "work")
                .cloned()
                .unwrap_or_default();
            if done(&work) {
                assert_eq!(nodes.len(), 1, "{nodes:?}");
                return work;
            }
            assert!(
                started.elapsed() < Duration::from_secs(20),
                "{what}: {work}"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    fn profile(&self) -> PathBuf {
        self.state
            .account_vault
            .lock()
            .unwrap()
            .get_record("work")
            .unwrap()
            .profile_dir
    }

    fn pids(&self) -> Vec<u32> {
        fs::read_to_string(self.profile().join("pids"))
            .unwrap()
            .split_whitespace()
            .map(|p| p.parse().unwrap())
            .collect()
    }

    fn events(&self) -> String {
        serde_json::to_string(&*self.state.push_history.lock().unwrap()).unwrap()
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        self.state.logins.end_all();
        let _ = fs::remove_dir_all(&self.base);
    }
}

fn all_gone(pids: &[u32]) -> bool {
    let alive = |pid: &u32| {
        Command::new("/bin/kill")
            .args(["-0", &pid.to_string()])
            .output()
            .unwrap()
            .status
            .success()
    };
    let started = Instant::now();
    while pids.iter().any(alive) {
        if started.elapsed() > Duration::from_secs(5) {
            return false;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    true
}

fn files_under(dir: &Path) -> Vec<PathBuf> {
    fs::read_dir(dir)
        .unwrap()
        .flat_map(|e| {
            let path = e.unwrap().path();
            if path.is_dir() {
                files_under(&path)
            } else {
                vec![path]
            }
        })
        .collect()
}

fn ready(login: &Value) -> bool {
    login["url"].is_string() && login["device_code"].is_string()
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_account_login_runtime_positive_the_user_has_time_to_sign_in_and_nothing_leaks() {
    let rig = Rig::new("flow").await;
    let before = rig.accounts().await;
    assert_eq!(before["external_cli_invocations"], 0);
    assert_eq!(before["logins"], json!({}));
    assert_eq!(before["login_checks"], json!({}));
    assert_eq!(
        before["accounts"][0]["login_modes"],
        json!(["browser", "device_code"])
    );

    let (status, started) = rig.launch().await;
    assert_eq!(status, StatusCode::ACCEPTED, "{started}");
    let open = rig.login_when("address", ready).await;
    assert_eq!(open["phase"], "waiting");
    assert_eq!(open["url"], URL);
    assert_eq!(open["device_code"], CODE);

    tokio::time::sleep(Duration::from_millis(1200)).await;
    let asked = Instant::now();
    rig.add("other", "codex").await;
    assert_eq!(rig.accounts().await["logins"]["work"]["phase"], "waiting");
    assert!(
        asked.elapsed() < Duration::from_secs(1),
        "the vault is free while the user signs in"
    );
    let (status, again) = rig.launch().await;
    assert_eq!(
        (status, &again["error"]),
        (StatusCode::CONFLICT, &json!("login_already_running"))
    );
    let (status, busy) = rig
        .call("POST", "/api/accounts/work/login/check", Value::Null)
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{busy}");

    let opened = fake_programs().join("opened");
    assert!(!opened.exists(), "only a click opens the browser");
    let (status, _) = rig
        .call("POST", "/api/accounts/work/login/open", Value::Null)
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(fs::read_to_string(&opened).unwrap(), format!("{URL}\n"));

    fs::write(rig.profile().join("finish"), "").unwrap();
    let done = rig
        .login_when("finished", |l| l["phase"] == "succeeded")
        .await;
    assert!(done["url"].is_null() && done["device_code"].is_null());
    assert!(all_gone(&rig.pids()));
    let after = rig.accounts().await;
    assert_eq!(after["login_checks"]["work"]["signed_in"], true);
    assert_eq!(after["external_cli_invocations"], 2);
    let (status, _) = rig
        .call("POST", "/api/accounts/work/login/open", Value::Null)
        .await;
    assert_eq!(status, StatusCode::CONFLICT);
    let (_, check) = rig
        .call("POST", "/api/accounts/work/login/check", Value::Null)
        .await;
    assert_eq!(check["check"]["signed_in"], true);
    assert_eq!(rig.accounts().await["logins"], json!({}));

    let events = rig.events();
    assert!(events.contains(r#""action":"login""#));
    for hidden in [SECRET, URL, CODE, "evil.example"] {
        assert!(!events.contains(hidden), "{hidden}");
        assert!(!after.to_string().contains(hidden), "{hidden}");
        for file in files_under(&rig.base.join("data")) {
            let bytes = fs::read(&file).unwrap();
            assert!(
                !bytes.windows(hidden.len()).any(|w| w == hidden.as_bytes()),
                "{hidden} in {file:?}"
            );
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_account_login_runtime_negative_cancel_delete_and_emergency_stop_end_the_program()
{
    let rig = Rig::new("ends").await;
    let (status, _) = rig
        .call("DELETE", "/api/accounts/work/login", Value::Null)
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    rig.launch().await;
    rig.login_when("address", ready).await;
    let pids = rig.pids();
    let (status, body) = rig
        .call("DELETE", "/api/accounts/work/login", Value::Null)
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["login"]["phase"], "cancelled");
    assert!(all_gone(&pids));

    rig.launch().await;
    rig.login_when("address", ready).await;
    let pids = rig.pids();
    let profile = rig.profile();
    let (status, body) = rig.call("DELETE", "/api/accounts/work", Value::Null).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(all_gone(&pids));
    assert!(!profile.exists());
    let left = rig.accounts().await;
    assert_eq!(left["logins"], json!({}));
    let (_, quota) = rig.call("GET", "/api/quota", Value::Null).await;
    assert_eq!(quota["quota"]["vendors"], json!([]));

    rig.add("work", "codex").await;
    rig.launch().await;
    rig.login_when("address", ready).await;
    let pids = rig.pids();
    rig.state.estop.trigger_estop("login_guard");
    assert!(rig.state.estop.is_engaged());
    let ended = rig
        .login_when("stopped", |l| l["phase"] == "cancelled")
        .await;
    assert_eq!(ended["reason"], "estop_engaged");
    assert!(all_gone(&pids));
    let (status, body) = rig.launch().await;
    assert_eq!(
        (status, &body["error"]),
        (StatusCode::LOCKED, &json!("estop_engaged"))
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_account_login_runtime_negative_quitting_leaves_no_program_behind() {
    let rig = Rig::new("quit").await;
    let handle = spawn_studio_server(
        LoopbackBindAddr::try_new("127.0.0.1:0".parse().unwrap()).unwrap(),
        Arc::clone(&rig.state),
    )
    .await
    .unwrap();
    rig.launch().await;
    rig.login_when("address", ready).await;
    let pids = rig.pids();
    handle.shutdown();
    let running = pids.iter().any(|pid| {
        Command::new("/bin/kill")
            .args(["-0", &pid.to_string()])
            .output()
            .unwrap()
            .status
            .success()
    });
    assert!(!running, "ended before shutdown returned");
    let (status, body) = rig.launch().await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_account_login_runtime_negative_unsupported_vendors_and_strangers_are_refused() {
    let rig = Rig::new("refuse").await;
    rig.add("gem", "gemini").await;
    let (status, body) = rig
        .call(
            "POST",
            "/api/accounts/gem/login",
            json!({"mode": "browser", "launch": true}),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], "login_needs_terminal");
    let (status, plan) = rig
        .call(
            "POST",
            "/api/accounts/gem/login",
            json!({"mode": "terminal"}),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let hint = plan["outcome"]["plan"]["shell_hint"].as_str().unwrap();
    assert!(hint.ends_with("/gemini"), "{hint}");
    for uri in ["/api/accounts/gem/login/check"] {
        let (status, body) = rig.call("POST", uri, Value::Null).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(body["error"], "vendor_query_unsupported");
    }
    let (status, body) = rig
        .call("POST", "/api/quota/refresh", json!({"slot_id": "gem"}))
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], "vendor_query_unsupported");

    for (method, uri) in [
        ("POST", "/api/accounts/work/login"),
        ("DELETE", "/api/accounts/work/login"),
        ("POST", "/api/accounts/work/login/open"),
        ("POST", "/api/accounts/work/login/check"),
    ] {
        let body = json!({"mode": "browser", "launch": true});
        let (status, _) = rig.call_as("wrong", method, uri, body).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{method} {uri}");
    }
    let (status, _) = rig
        .call(
            "POST",
            "/api/accounts/nobody/login",
            json!({"mode": "browser", "launch": true}),
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(rig.accounts().await["external_cli_invocations"], 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_account_login_runtime_positive_quota_comes_from_the_vendor_or_says_why_not() {
    let rig = Rig::new("quota").await;
    let refresh = |force: bool| {
        rig.call(
            "POST",
            "/api/quota/refresh",
            json!({"slot_id": "work", "force": force}),
        )
    };
    let (_, check) = rig
        .call("POST", "/api/accounts/work/login/check", Value::Null)
        .await;
    assert_eq!(check["check"]["signed_in"], false);

    assert_eq!(refresh(false).await.0, StatusCode::ACCEPTED);
    let failed = rig
        .quota_when("refused", |n| n["last_refresh_error"].is_string())
        .await;
    assert_eq!(
        failed["last_refresh_error"],
        "quota_query_refused_by_vendor"
    );
    assert!(failed["pools"]
        .as_array()
        .unwrap()
        .iter()
        .all(|p| p["remaining_percent"].is_null()));
    assert_eq!(refresh(false).await.1["status"], "in_failure_backoff");

    fs::write(rig.profile().join("signed-in"), "").unwrap();
    assert_eq!(refresh(true).await.0, StatusCode::ACCEPTED);
    let known = rig
        .quota_when("known", |n| n["availability"] == "healthy")
        .await;
    assert!(known["last_refresh_error"].is_null());
    let pools = known["pools"].as_array().unwrap();
    assert_eq!(pools.len(), 2);
    assert_eq!(pools[0]["remaining_percent"], 65);
    assert_eq!(pools[0]["source"], "official_cli_refresh");
    assert_eq!(pools[0]["reset_epoch_ms"], 4_000_000_000_000_u64);
    assert_eq!(pools[1]["remaining_percent"], 80);
    assert_eq!(refresh(false).await.1["status"], "within_healthy_ttl");
    assert!(!rig.events().contains(SECRET));

    let send = || {
        rig.call(
            "POST",
            "/api/chat/send",
            json!({
                "text": "hello", "provider": "codex_app_server", "model_id": "gpt-6-luna",
                "effort": "low", "account_slot": "work"
            }),
        )
    };
    let (status, reply) = send().await;
    assert_eq!(status, StatusCode::OK, "{reply}");
    rig.quota_when("reply", |n| n["pools"][0]["remaining_percent"] == 40)
        .await;

    fs::write(rig.profile().join("limit-hit"), "").unwrap();
    let (_, failed) = send().await;
    assert_ne!(failed["assistant_message"]["content"], "fine");
    let used_up = rig
        .quota_when("limit", |n| n["pools"][0]["remaining_percent"] == 0)
        .await;
    assert_eq!(used_up["availability"], "strict_wait_exhausted");
    assert_eq!(used_up["pools"][0]["source"], "stream_push");
    let (status, refused) = send().await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{refused}");
    assert_eq!(refused["switched_slot"], false);

    fs::write(rig.profile().join("slow"), "").unwrap();
    assert_eq!(refresh(true).await.0, StatusCode::ACCEPTED);
    rig.quota_when("asking", |n| {
        n["refresh_in_flight"] == true && rig.profile().join("asked").exists()
    })
    .await;
    let (status, _) = rig.call("DELETE", "/api/accounts/work", Value::Null).await;
    assert_eq!(status, StatusCode::OK);
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let (_, after) = rig.call("GET", "/api/quota", Value::Null).await;
    assert_eq!(after["quota"]["vendors"], json!([]), "{after}");
}

// RATIONALE: F03-05. Sending must never wait for a quota refresh. The fake vendor program is held mid-answer by a file, so the refresh is provably still running while the message goes through; no timing threshold is involved. A used-up project budget must also stop only that project's work, not ordinary chat.
#[tokio::test(flavor = "multi_thread")]
async fn contract_account_login_runtime_positive_sending_never_waits_for_a_hanging_quota_refresh() {
    let rig = Rig::new("hang").await;
    let profile = rig.profile();
    fs::write(profile.join("signed-in"), "").unwrap();
    fs::write(profile.join("slow"), "").unwrap();
    let (status, _) = rig
        .call(
            "POST",
            "/api/quota/refresh",
            json!({"slot_id": "work", "force": true}),
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    rig.quota_when("the refresh to hang", |n| {
        n["refresh_in_flight"] == true && profile.join("asked").exists()
    })
    .await;

    let (status, budget) = rig
        .call(
            "POST",
            "/api/kernel/budget",
            json!({"root_task_id": "proj-root-f0305", "limit_units": 0}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{budget}");
    let send = |root: Option<&str>| {
        let mut body = json!({
            "text": "hello", "provider": "codex_app_server", "model_id": "gpt-6-luna",
            "effort": "low", "account_slot": "work"
        });
        if let Some(r) = root {
            body["root_task_id"] = json!(r);
        }
        rig.call("POST", "/api/chat/send", body)
    };
    // RATIONALE: the timeout only turns a blocked send into a failure instead of a hung test; the refresh it races is held open indefinitely.
    let (status, reply) = tokio::time::timeout(Duration::from_secs(20), send(None))
        .await
        .expect("sending waited for the hanging refresh");
    assert_eq!(status, StatusCode::OK, "{reply}");
    assert_eq!(reply["assistant_message"]["content"], "fine", "{reply}");
    let (status, refused) = send(Some("proj-root-f0305")).await;
    assert_eq!(status, StatusCode::CONFLICT, "{refused}");
    assert_eq!(refused["error"], "root_budget_exhausted");

    let (_, now) = rig.call("GET", "/api/quota", Value::Null).await;
    assert!(
        now.to_string().contains("\"refresh_in_flight\":true"),
        "the reply arrived while the refresh was still hanging: {now}"
    );
    fs::remove_file(profile.join("slow")).unwrap();
    rig.quota_when("the refresh to finish", |n| n["refresh_in_flight"] == false)
        .await;
}

// RATIONALE: SN-BUG-053. The program is held mid-answer by a file, so everything below provably happens while it is still silent.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn contract_account_login_runtime_positive_a_silent_model_query_blocks_nothing_else() {
    let rig = Rig::new("silent").await;
    let profile = rig.profile();
    fs::write(profile.join("signed-in"), "").unwrap();
    fs::write(profile.join("silent"), "").unwrap();
    let refresh = || rig.call("POST", "/api/accounts/work/refresh-models", json!({}));
    let meanwhile = async {
        while !profile.join("models-asked").exists() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let (status, body) = refresh().await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        assert_eq!(body["error"], "model_refresh_running");
        let (status, body) = rig.call("GET", "/api/accounts", Value::Null).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["accounts"][0]["discovered_models"], json!([]));
        assert_eq!(rig.call("GET", "/api/quota", Value::Null).await.0, 200);
        let hello = json!({
            "text": "hello", "provider": "codex_app_server", "model_id": "gpt-6-luna",
            "effort": "low", "account_slot": "work"
        });
        let (status, reply) = rig.call("POST", "/api/chat/send", hello).await;
        assert_eq!(status, StatusCode::OK, "{reply}");
        assert_eq!(reply["assistant_message"]["content"], "fine", "{reply}");
        fs::remove_file(profile.join("silent")).unwrap();
    };
    let both = async { tokio::join!(refresh(), meanwhile) };
    let ((status, body), ()) = tokio::time::timeout(Duration::from_secs(25), both)
        .await
        .expect("something waited for the silent program");
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["models"][0]["model_id"], "gpt-6-luna");
    assert_eq!(refresh().await.0, StatusCode::OK, "and it can run again");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn contract_account_login_runtime_positive_a_queued_message_keeps_role_account_and_effort() {
    let rig = Rig::new("queued").await;
    rig.add("other", "codex").await;
    let other = rig.profile().with_file_name("other");
    for profile in [rig.profile(), other.clone()] {
        fs::write(profile.join("signed-in"), "").unwrap();
    }
    let queue = |targets: Value| {
        rig.call(
            "POST",
            "/api/chat/queue",
            json!({
                "text": "hello", "provider": "codex_app_server", "model_id": "gpt-6-luna",
                "effort": "high", "account_slot": "other", "target_bot_ids": targets,
                "bot_id": "partner"
            }),
        )
    };
    let dispatch = |item: &Value| {
        let id = item["queue_id"].as_str().unwrap().to_string();
        let uri = format!("/api/chat/queue/{id}/dispatch");
        let rig = &rig;
        async move { rig.call("POST", &uri, json!({})).await }
    };

    let (status, added) = queue(json!(["critic"])).await;
    assert_eq!(status, StatusCode::OK, "{added}");
    assert_eq!(added["item"]["target_bot_ids"], json!(["critic"]));
    let (status, reply) = dispatch(&added["item"]).await;
    assert_eq!(status, StatusCode::OK, "{reply}");
    let answer = &reply["assistant_message"];
    assert_eq!(answer["bot_id"], "critic", "{answer}");
    assert_eq!(answer["effort_requested"], "high");
    assert!(answer["account_label"].as_str().unwrap().contains("other"));
    assert!(other.join("calls").exists(), "the chosen account answered");
    assert!(
        !rig.profile().join("calls").exists(),
        "no other account was used"
    );

    let (_, added) = queue(json!([])).await;
    let (_, reply) = dispatch(&added["item"]).await;
    assert_eq!(
        reply["assistant_message"]["bot_id"], "critic",
        "without a choice the current owner answers"
    );

    let (_, added) = queue(json!(["nobody"])).await;
    let (status, refused) = dispatch(&added["item"]).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{refused}");
    let (_, list) = rig.call("GET", "/api/chat/queue", Value::Null).await;
    assert_eq!(list["items"][0]["status"], "queued", "{list}");
    assert_eq!(list["items"][0]["target_bot_ids"], json!(["nobody"]));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn contract_account_login_runtime_positive_discover_local_and_update_account() {
    let rig = Rig::new("discover-upd").await;

    let (unauth, _) = rig
        .call_as(
            "wrong-token",
            "POST",
            "/api/accounts/discover-local",
            json!({}),
        )
        .await;
    assert_eq!(unauth, StatusCode::UNAUTHORIZED);

    let (status, disc) = rig
        .call("POST", "/api/accounts/discover-local", json!({}))
        .await;
    assert_eq!(status, StatusCode::OK, "{disc}");
    let items = disc["discovered"].as_array().unwrap();
    assert_eq!(items.len(), 4);
    assert!(!disc.to_string().contains(SECRET), "{disc}");
    assert!(!rig.events().contains(SECRET));

    let (status, created) = rig
        .call(
            "POST",
            "/api/accounts",
            json!({
                "slot_id": "codex-local",
                "label": "Local Codex",
                "vendor": "codex",
                "use_default_host_home": true
            }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{created}");
    assert_eq!(created["account"]["use_default_host_home"], true);
    assert_eq!(created["account"]["isolation_env_keys"], json!([]));

    let (dup_status, _) = rig
        .call(
            "POST",
            "/api/accounts",
            json!({
                "slot_id": "codex-local-2",
                "label": "Dup Local",
                "vendor": "codex",
                "use_default_host_home": true
            }),
        )
        .await;
    assert_eq!(dup_status, StatusCode::CONFLICT);

    let (upd_status, updated) = rig
        .call(
            "POST",
            "/api/accounts/codex-local/update",
            json!({"label": "Renamed Codex"}),
        )
        .await;
    assert_eq!(upd_status, StatusCode::OK, "{updated}");
    assert_eq!(updated["account"]["label"], "Renamed Codex");

    let (missing_status, _) = rig
        .call(
            "POST",
            "/api/accounts/ghost/update",
            json!({"label": "Nope"}),
        )
        .await;
    assert_eq!(missing_status, StatusCode::NOT_FOUND);

    rig.state.estop.trigger_estop("test");
    let (locked, _) = rig
        .call("POST", "/api/accounts/discover-local", json!({}))
        .await;
    assert_eq!(locked, StatusCode::LOCKED);
}
