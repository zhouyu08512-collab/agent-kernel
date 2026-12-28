use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::Router;
use http_body_util::BodyExt;
use serde_json::{json, Value};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::Command;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use studio_server::studio_runtime::{build_studio_router, StudioAppState, StudioServerConfig};
use tower::ServiceExt;

const TOKEN: &str = "studio-bug060-contract-token-123456";

// RATIONALE: both fakes log the model, the effort and the account folder they were started with, so the tests compare what really reached the vendor program and not what the server says about it.
const FAKE_CLI: &str = r#"#!/usr/bin/env python3
import json, os, re, sys, time
def out(o): print(json.dumps(o), flush=True)
def rpc(mid, r): out({"jsonrpc":"2.0","id":mid,"result":r})
def note(m, p): out({"jsonrpc":"2.0","method":m,"params":p})
def work(vendor, home, model, effort, text, say):
    cmd = (re.findall(r"CMD:(\S+)", text) or ["none"])[-1]
    with open(os.path.join(".git", "turns.log"), "a") as f:
        f.write(json.dumps({"vendor":vendor,"home":os.path.basename(os.environ.get(home, "")),"model":model,"effort":effort,"cmd":cmd}) + "\n")
    if cmd == "endless": time.sleep(60)
    say(f"{model} did {cmd}")
    if cmd.startswith("handoff:"): say(f"\n<<handoff:{cmd[8:]}|better suited>>")
flag = lambda name: next((a.split("=", 1)[1] for a in sys.argv if a.startswith(name + "=")), "")
for raw in sys.stdin:
    msg = json.loads(raw)
    mid, m, p = msg.get("id"), msg.get("method"), msg.get("params", {})
    if msg.get("type") == "user":
        model = flag("--model")
        out({"type":"system","subtype":"init","session_id":"cl-1","model":model})
        work("claude", "CLAUDE_CONFIG_DIR", model, flag("--effort"), msg["message"]["content"][0]["text"], lambda t: out({"type":"content_block_delta","delta":{"text":t}}))
        out({"type":"result","session_id":"cl-1","model":model,"is_error":False,"usage":{"input_tokens":1,"output_tokens":1}})
    elif m == "initialize": rpc(mid, {"protocolVersion":1})
    elif m in ("thread/start", "thread/resume"): rpc(mid, {"thread":{"id":"th-1"}})
    elif m == "turn/start":
        rpc(mid, {"turn":{"id":"t"}})
        work("codex", "CODEX_HOME", p["model"], p["effort"], p["input"][0]["text"], lambda t: note("item/agentMessage/delta", {"delta":t}))
        note("turn/completed", {"turn":{"id":"t","status":"completed","model":p["model"],"effort":p["effort"]}})
"#;

// OS-INVARIANT: macOS `python3` is a launcher that starts a second program, and the sandbox refuses that, so a confined fake names the real interpreter.
fn confined_python(script: &str) -> String {
    let ask = "import os,subprocess;print(subprocess.check_output(['/bin/ps','-o','comm=','-p',str(os.getpid())]).decode())";
    let out = Command::new("python3")
        .args(["-c", ask])
        .output()
        .expect("python3");
    let real = String::from_utf8_lossy(&out.stdout).trim().to_string();
    script.replacen("#!/usr/bin/env python3", &format!("#!{real}"), 1)
}

fn install_fakes() {
    static READY: OnceLock<()> = OnceLock::new();
    READY.get_or_init(|| {
        let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("bind-bin-{}", std::process::id()));
        fs::create_dir_all(dir.join("home")).unwrap();
        for name in ["claude", "codex"] {
            let exe = dir.join(name);
            fs::write(&exe, confined_python(FAKE_CLI)).unwrap();
            fs::set_permissions(&exe, fs::Permissions::from_mode(0o755)).unwrap();
        }
        std::env::set_var("HOME", dir.join("home"));
        let old = std::env::var("PATH").unwrap_or_default();
        std::env::set_var("PATH", format!("{}:{old}", dir.display()));
    });
}

#[derive(Clone)]
struct Rig {
    base: PathBuf,
    state: Arc<StudioAppState>,
    app: Router,
}

// RATIONALE: the choice the window sends along: never what a bound role should run on.
fn asked(extra: Value) -> Value {
    let mut body = json!({
        "provider": "claude_stream_json", "model_id": "asked-model", "effort": "low",
        "follow_bot_binding": true
    });
    for (key, value) in extra.as_object().unwrap() {
        body[key] = value.clone();
    }
    body
}

fn ran(vendor: &str, home: &str, model: &str, effort: &str, cmd: &str) -> Value {
    json!({"vendor": vendor, "home": home, "model": model, "effort": effort, "cmd": cmd})
}

fn writer(cmd: &str) -> Value {
    ran("codex", "work-codex", "writer-model", "medium", cmd)
}

fn checker(cmd: &str) -> Value {
    ran("claude", "work-claude", "checker-model", "high", cmd)
}

fn by_request(cmd: &str) -> Value {
    ran("claude", "", "asked-model", "low", cmd)
}

impl Rig {
    async fn new(tag: &str) -> Self {
        install_fakes();
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let base = PathBuf::from(format!("/tmp/sn-bind-{tag}-{}-{nanos}", std::process::id()));
        let ws = base.join("ws");
        fs::create_dir_all(&ws).unwrap();
        for args in [
            &["init", "-q"][..],
            &["config", "user.email", "t@studio-next.local"],
            &["config", "user.name", "T"],
            &["commit", "-q", "--allow-empty", "-m", "init"],
        ] {
            let done = Command::new("git").args(args).current_dir(&ws).status();
            assert!(done.unwrap().success());
        }
        let state = StudioAppState::try_new(StudioServerConfig {
            workspace_root: ws,
            data_dir: base.join("data"),
            web_dir: None,
            hyperdive_bin: None,
            bearer_token: TOKEN.to_string(),
        })
        .expect("state");
        let app = build_studio_router(state.clone());
        let rig = Self { base, state, app };
        for (slot, vendor) in [("work-codex", "codex"), ("work-claude", "claude")] {
            let account =
                json!({"slot_id": slot, "vendor": vendor, "label": format!("{slot} label")});
            rig.good("POST", "/api/accounts", account).await;
        }
        rig.bot(
            "POST",
            "writer",
            json!({"bound_provider": "codex_app_server", "bound_account_slot": "work-codex",
                "bound_model_id": "writer-model", "bound_effort": "medium"}),
        )
        .await;
        rig.bot(
            "POST",
            "checker",
            json!({"bound_provider": "claude_stream_json", "bound_account_slot": "work-claude",
                "bound_model_id": "checker-model", "bound_effort": "high"}),
        )
        .await;
        rig.bot("POST", "loose", json!({})).await;
        rig
    }

    async fn call(&self, method: &str, uri: &str, body: Value) -> (StatusCode, Value) {
        let request = Request::builder()
            .method(method)
            .uri(uri)
            .header("authorization", format!("Bearer {TOKEN}"))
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

    async fn good(&self, method: &str, uri: &str, body: Value) -> Value {
        let (status, reply) = self.call(method, uri, body).await;
        assert!(status.is_success(), "{method} {uri}: {status} {reply}");
        reply
    }

    async fn bot(&self, method: &str, id: &str, binding: Value) {
        let mut body = binding;
        body["id"] = json!(id);
        body["display_name"] = json!(format!("{id} name"));
        body["system_instructions"] = json!("");
        let uri = if method == "POST" {
            "/api/bots".to_string()
        } else {
            format!("/api/bots/{id}")
        };
        self.good(method, &uri, body).await;
    }

    async fn send(&self, body: Value) -> Value {
        self.good("POST", "/api/chat/send", asked(body)).await
    }

    fn thread_uri(&self, rest: &str) -> String {
        format!("/api/threads/{}/{rest}", self.state.active_scope().1)
    }

    fn turns(&self) -> Vec<Value> {
        fs::read_to_string(self.base.join("ws/.git/turns.log"))
            .unwrap_or_default()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }

    fn messages(&self) -> Vec<(String, String)> {
        let (ws, thr) = self.state.active_scope();
        let store = self.state.kernel_store.lock().unwrap();
        store
            .list_messages(&ws, &thr)
            .unwrap()
            .into_iter()
            .map(|m| (m.message_id, m.role))
            .collect()
    }

    async fn settled(&self, count: usize) {
        for _ in 0..500 {
            if self.turns().len() >= count
                && self.state.active_turn_cancel.lock().unwrap().is_none()
            {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("only {:?} ran", self.turns());
    }

    async fn started(&self, count: usize) {
        for _ in 0..500 {
            if self.turns().len() >= count {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("only {:?} ran", self.turns());
    }

    fn last(&self, role: &str) -> String {
        let messages = self.messages();
        messages
            .into_iter()
            .rev()
            .find(|m| m.1 == role)
            .expect("a message")
            .0
    }

    fn close(self) {
        self.state.shutdown_live_adapters();
        let _ = fs::remove_dir_all(&self.base);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_bot_binding_positive_a_bound_role_runs_on_its_own_account_model_and_effort() {
    let rig = Rig::new("own").await;
    let one = rig.send(json!({"text": "@writer CMD:one"})).await;
    let two = rig.send(json!({"text": "@checker CMD:two"})).await;
    let three = rig.send(json!({"text": "@loose CMD:three"})).await;
    assert_eq!(
        rig.turns(),
        [writer("one"), checker("two"), by_request("three")]
    );
    for (reply, provider, label, model, effort) in [
        (
            &one,
            "codex_app_server",
            json!("work-codex label"),
            "writer-model",
            "medium",
        ),
        (
            &two,
            "claude_stream_json",
            json!("work-claude label"),
            "checker-model",
            "high",
        ),
        (
            &three,
            "claude_stream_json",
            Value::Null,
            "asked-model",
            "low",
        ),
    ] {
        let receipt = &reply["assistant_message"];
        assert_eq!(receipt["provider"], provider, "{receipt}");
        assert_eq!(receipt["account_label"], label, "{receipt}");
        assert_eq!(receipt["model_requested"], model, "{receipt}");
        assert_eq!(receipt["model_confirmed"], model, "{receipt}");
        assert_eq!(receipt["effort_requested"], effort, "{receipt}");
        assert_eq!(reply["user_message"]["model_requested"], model, "{reply}");
    }
    rig.send(json!({"text": "CMD:four"})).await;
    assert_eq!(
        rig.turns()[3],
        by_request("four"),
        "the thread stays with its last role"
    );
    rig.send(json!({"text": "CMD:five", "target_bot_ids": ["writer"]}))
        .await;
    assert_eq!(rig.turns()[4], writer("five"));
    rig.close();
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_bot_binding_positive_a_binding_may_leave_out_the_account_or_the_effort() {
    let rig = Rig::new("partial").await;
    rig.bot(
        "PUT",
        "loose",
        json!({"bound_provider": "codex_app_server", "bound_model_id": "default-login-model"}),
    )
    .await;
    rig.send(json!({"text": "@loose CMD:one", "account_slot": "work-claude", "effort": "high"}))
        .await;
    assert_eq!(
        rig.turns(),
        [ran("codex", "", "default-login-model", "high", "one")],
        "the vendor's own login is used, never the account that was asked for another channel"
    );
    rig.close();
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_bot_binding_negative_without_the_flag_or_a_whole_binding_the_request_decides() {
    let rig = Rig::new("asked").await;
    let old_client = json!({"text": "@writer CMD:one", "provider": "claude_stream_json",
        "model_id": "asked-model", "effort": "low"});
    rig.good("POST", "/api/chat/send", old_client).await;
    rig.send(json!({"text": "@checker CMD:two", "follow_bot_binding": false}))
        .await;
    for binding in [
        json!({"bound_model_id": "a name typed into the old form"}),
        json!({"bound_provider": "codex_app_server", "bound_account_slot": "work-codex"}),
        json!({"bound_effort": "max"}),
        json!({"bound_provider": "local_partner", "bound_model_id": "partner-local-planner"}),
    ] {
        rig.bot("PUT", "loose", binding).await;
        rig.send(json!({"text": "@loose CMD:three"})).await;
    }
    assert_eq!(
        rig.turns(),
        [
            by_request("one"),
            by_request("two"),
            by_request("three"),
            by_request("three"),
            by_request("three"),
            by_request("three")
        ]
    );
    rig.close();
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_bot_binding_positive_every_way_to_send_gives_each_role_its_own_model() {
    let rig = Rig::new("ways").await;
    let both = |cmd: &str| [writer(cmd), checker(cmd)];
    let round = rig
        .good(
            "POST",
            "/api/chat/group-turn",
            asked(json!({"text": "@writer @checker CMD:group"})),
        )
        .await;
    assert_eq!(round["targets"], json!(["writer", "checker"]));
    assert_eq!(rig.turns(), both("group"));
    let labels: Vec<&Value> = round["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| &r["assistant_message"]["account_label"])
        .collect();
    assert_eq!(labels, ["work-codex label", "work-claude label"]);
    assert_eq!(
        rig.messages().iter().filter(|m| m.1 == "user").count(),
        1,
        "one question, two answers"
    );

    let running = {
        let rig = rig.clone();
        tokio::spawn(async move { rig.send(json!({"text": "@loose CMD:endless"})).await })
    };
    rig.started(3).await;
    let queued = rig
        .good(
            "POST",
            "/api/chat/queue",
            asked(json!({"text": "@writer @checker CMD:queued"})),
        )
        .await;
    assert_eq!(queued["item"]["follow_bot_binding"], true);
    rig.good(
        "POST",
        "/api/chat/steer",
        asked(json!({"text": "@checker @writer CMD:steered"})),
    )
    .await;
    running.await.unwrap();
    rig.settled(7).await;
    assert_eq!(
        rig.turns()[3..],
        [
            checker("steered"),
            writer("steered"),
            writer("queued"),
            checker("queued")
        ]
    );

    let last_question = rig.last("user");
    rig.good(
        "POST",
        &rig.thread_uri(&format!("messages/{last_question}/edit")),
        asked(json!({"text": "@writer @checker CMD:edited"})),
    )
    .await;
    assert_eq!(rig.turns()[7..], both("edited"));

    for (which, expected) in [(0, checker("edited")), (1, writer("edited"))] {
        let replies: Vec<String> = rig
            .messages()
            .into_iter()
            .rev()
            .take_while(|m| m.1 == "assistant")
            .map(|m| m.0)
            .collect();
        rig.good(
            "POST",
            &rig.thread_uri(&format!("messages/{}/regenerate", replies[which])),
            asked(json!({})),
        )
        .await;
        assert_eq!(
            rig.turns().last(),
            Some(&expected),
            "the role that gave this reply gives the new one"
        );
    }

    let offer = rig.send(json!({"text": "@loose CMD:handoff:writer"})).await;
    let card = offer["assistant_message"]["message_id"].as_str().unwrap();
    rig.good(
        "POST",
        &rig.thread_uri("handoff/confirm"),
        asked(json!({"message_id": card})),
    )
    .await;
    assert_eq!(rig.turns().last(), Some(&writer("handoff:writer")));
    rig.close();
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_bot_binding_negative_a_missing_account_refuses_and_nothing_is_lost() {
    let rig = Rig::new("gone").await;
    let running = {
        let rig = rig.clone();
        tokio::spawn(async move { rig.send(json!({"text": "@loose CMD:first"})).await })
    };
    running.await.unwrap();
    rig.send(json!({"text": "@checker CMD:second"})).await;
    let offer = rig
        .send(json!({"text": "@loose CMD:handoff:checker"}))
        .await;
    let card = offer["assistant_message"]["message_id"]
        .as_str()
        .unwrap()
        .to_string();
    let answer = rig.messages()[3].0.clone();
    let question = rig.messages()[2].0.clone();
    let busy = {
        let rig = rig.clone();
        tokio::spawn(async move { rig.send(json!({"text": "@loose CMD:endless"})).await })
    };
    rig.started(4).await;
    let queued = rig
        .good(
            "POST",
            "/api/chat/queue",
            asked(json!({"text": "@writer @checker CMD:queued"})),
        )
        .await;
    let queue_id = queued["item"]["queue_id"].as_str().unwrap().to_string();

    rig.good("DELETE", "/api/accounts/work-claude", Value::Null)
        .await;
    let messages = rig.messages();
    let turns = rig.turns();
    let both = asked(json!({"text": "@writer @checker CMD:lost"}));
    for (uri, body) in [
        (
            "/api/chat/send".to_string(),
            asked(json!({"text": "@checker CMD:lost"})),
        ),
        ("/api/chat/group-turn".to_string(), both.clone()),
        ("/api/chat/steer".to_string(), both.clone()),
        ("/api/chat/queue".to_string(), both.clone()),
        (format!("/api/chat/queue/{queue_id}/dispatch"), json!({})),
        (rig.thread_uri(&format!("messages/{question}/edit")), both),
        (
            rig.thread_uri(&format!("messages/{answer}/regenerate")),
            asked(json!({})),
        ),
        (
            rig.thread_uri("handoff/confirm"),
            asked(json!({"message_id": card})),
        ),
    ] {
        let (status, refused) = rig.call("POST", &uri, body).await;
        assert_eq!(status, StatusCode::CONFLICT, "{uri}: {refused}");
        assert_eq!(refused["error"], "bot_account_missing", "{uri}");
        assert_eq!(refused["bot_id"], "checker", "{uri}");
        assert_eq!(refused["account_slot"], "work-claude", "{uri}");
        assert_eq!(rig.messages(), messages, "{uri} changed the thread");
        assert_eq!(rig.turns(), turns, "{uri} reached a model");
        assert!(
            rig.state.active_turn_cancel.lock().unwrap().is_some(),
            "{uri} stopped the reply that was running"
        );
    }
    let waiting = rig.good("GET", "/api/chat/queue", Value::Null).await;
    assert_eq!(waiting["items"].as_array().unwrap().len(), 1, "{waiting}");
    assert_eq!(waiting["items"][0]["status"], "queued", "{waiting}");

    rig.good("POST", "/api/chat/cancel", json!({})).await;
    busy.await.unwrap();
    rig.bot("PUT", "checker", json!({})).await;
    rig.good(
        "POST",
        &rig.thread_uri("handoff/confirm"),
        asked(json!({"message_id": card})),
    )
    .await;
    assert_eq!(
        rig.turns().last(),
        Some(&by_request("handoff:checker")),
        "the refused handoff was still open"
    );
    rig.close();
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_bot_binding_negative_an_edit_is_checked_for_the_role_that_answers_after_the_cut()
{
    let rig = Rig::new("cut").await;
    rig.send(json!({"text": "CMD:first"})).await;
    let default_role = json!({"role_id": "checker"});
    rig.good("POST", "/api/routing/team-default", default_role)
        .await;
    rig.good("DELETE", "/api/accounts/work-claude", Value::Null)
        .await;
    let messages = rig.messages();
    let (status, refused) = rig
        .call(
            "POST",
            &rig.thread_uri(&format!("messages/{}/edit", messages[0].0)),
            asked(json!({"text": "CMD:again"})),
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{refused}");
    assert_eq!(refused["error"], "bot_account_missing");
    assert_eq!(
        rig.messages(),
        messages,
        "the thread was cut before the refusal"
    );
    rig.close();
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_bot_binding_negative_a_refused_handoff_stays_open() {
    let rig = Rig::new("handoff").await;
    let offer = rig.send(json!({"text": "@loose CMD:handoff:writer"})).await;
    let card = &offer["assistant_message"]["message_id"];
    let turns = rig.turns();
    let too_much =
        asked(json!({"message_id": card, "follow_bot_binding": false, "effort": "persistent"}));
    let (status, refused) = rig
        .call("POST", &rig.thread_uri("handoff/confirm"), too_much)
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{refused}");
    assert_eq!(rig.turns(), turns);
    rig.good(
        "POST",
        &rig.thread_uri("handoff/confirm"),
        asked(json!({"message_id": card})),
    )
    .await;
    assert_eq!(rig.turns().last(), Some(&writer("handoff:writer")));
    rig.close();
}

impl Rig {
    fn commands(&self) -> Vec<String> {
        self.turns()
            .iter()
            .map(|t| t["cmd"].as_str().unwrap().to_string())
            .collect()
    }

    fn replied(&self) -> Vec<String> {
        let (ws, thr) = self.state.active_scope();
        let store = self.state.kernel_store.lock().unwrap();
        let messages = store.list_messages(&ws, &thr).unwrap();
        messages
            .into_iter()
            .filter(|m| m.role == "assistant")
            .map(|m| m.bot_id)
            .collect()
    }

    async fn thread(&self, kind: &str, bot: &str, mode: &str) {
        let made = json!({"channel_kind": kind, "active_bot_id": bot, "select": true});
        self.good("POST", "/api/threads", made).await;
        let stored = json!({"group_mode": mode});
        self.good("POST", &self.thread_uri("group-mode"), stored)
            .await;
    }

    async fn group(&self, body: Value) -> Value {
        self.good("POST", "/api/chat/group-turn", asked(body)).await
    }

    // RATIONALE: a turn too many starts right after the expected one, so the count is read only once nothing has run for a while.
    async fn quiet(&self, count: usize) {
        self.settled(count).await;
        let mut seen = 0;
        while seen != self.turns().len() {
            seen = self.turns().len();
            tokio::time::sleep(Duration::from_millis(400)).await;
            self.settled(count).await;
        }
    }
}

// RATIONALE: a blind turn starts a new session, sees no earlier answer and may not write, so in a one-to-one thread it would cost the role its memory as well.
fn blind(reply: &Value) -> bool {
    reply.to_string().contains("\"blind_context_applied\":true")
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_bot_binding_negative_a_one_to_one_thread_answers_once_whatever_mode_it_stores() {
    let rig = Rig::new("direct").await;
    let mut failed = Vec::new();
    for mode in ["parallel", "sequential", "independent"] {
        rig.thread("direct", "writer", mode).await;
        let from = rig.turns().len();
        rig.send(json!({"text": "CMD:send"})).await;
        let asked_for = rig
            .group(json!({"text": "CMD:group", "group_mode": mode}))
            .await;
        let stored = rig
            .group(
            json!({"text": "@checker @loose CMD:named", "target_bot_ids": ["checker", "loose"]}),
        )
        .await;
        let question = rig.last("user");
        let edited = rig
            .good(
                "POST",
                &rig.thread_uri(&format!("messages/{question}/edit")),
                asked(json!({"text": "CMD:edited"})),
            )
            .await;
        for (way, reply) in [
            ("asked for", &asked_for),
            ("stored", &stored),
            ("edit", &edited),
        ] {
            if blind(reply) {
                failed.push((mode, vec![format!("{way}: forgot what was said before")]));
            }
        }
        let answer = rig.last("assistant");
        rig.good(
            "POST",
            &rig.thread_uri(&format!("messages/{answer}/regenerate")),
            asked(json!({})),
        )
        .await;
        let before = rig.turns().len();
        let running = {
            let rig = rig.clone();
            tokio::spawn(async move { rig.send(json!({"text": "CMD:endless"})).await })
        };
        rig.started(before + 1).await;
        for (way, cmd) in [("queue", "queued"), ("steer", "steered")] {
            let body = asked(json!({"text": format!("CMD:{cmd}")}));
            rig.good("POST", &format!("/api/chat/{way}"), body).await;
        }
        running.await.unwrap();
        rig.quiet(before + 3).await;
        let ran = rig.commands()[from..].to_vec();
        let once = [
            "send", "group", "named", "edited", "edited", "endless", "steered", "queued",
        ];
        if ran != once {
            failed.push((mode, ran));
        }
        assert!(
            rig.replied().iter().all(|bot| bot == "writer"),
            "only the role of the thread answers: {:?}",
            rig.replied()
        );
        let (ws, thr) = rig.state.active_scope();
        let store = rig.state.kernel_store.lock().unwrap();
        let kept = store.get_thread(&ws, &thr).unwrap().unwrap().group_mode;
        assert_eq!(kept, mode, "what the thread stores is left alone");
    }
    assert!(failed.is_empty(), "not one full answer each: {failed:#?}");
    rig.close();
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_bot_binding_positive_a_team_thread_in_a_group_mode_still_asks_the_whole_group() {
    let rig = Rig::new("team").await;
    let expected_roster: Vec<String> = [
        "partner",
        "researcher",
        "architect",
        "designer",
        "engineer",
        "critic",
        "writer",
        "checker",
        "loose",
    ]
    .into_iter()
    .map(str::to_string)
    .collect();
    let roster_len = expected_roster.len();
    for mode in ["parallel", "sequential", "independent"] {
        rig.thread("team", "writer", mode).await;
        let from = rig.turns().len();
        let round = rig.group(json!({"text": "CMD:group"})).await;
        assert_eq!(blind(&round), mode == "independent", "{mode}");
        // Whole-group mode with empty target_bot_ids asks the actual active roster (including custom bots!).
        assert_eq!(rig.replied(), expected_roster, "{mode}");
        // Explicit @mention inside a whole-group thread narrows the reply to mentioned bots.
        let _ = rig.group(json!({"text": "@writer CMD:mention"})).await;
        assert_eq!(
            rig.replied().last().map(String::as_str),
            Some("writer"),
            "{mode}: @mention should narrow whole-group turn"
        );
        let running = {
            let rig = rig.clone();
            tokio::spawn(async move { rig.send(json!({"text": "CMD:endless"})).await })
        };
        rig.started(from + roster_len + 2).await;
        let more = asked(json!({"text": "CMD:steered"}));
        rig.good("POST", "/api/chat/steer", more).await;
        running.await.unwrap();
        rig.quiet(from + roster_len + 2 + roster_len).await;
        let mut expected_cmds = vec!["group"; roster_len];
        expected_cmds.push("mention");
        expected_cmds.push("endless");
        expected_cmds.extend(std::iter::repeat_n("steered", roster_len));
        assert_eq!(rig.commands()[from..], expected_cmds, "{mode}");
        let replied = rig.replied();
        assert_eq!(
            &replied[replied.len() - roster_len..],
            expected_roster.as_slice(),
            "{mode}: {replied:?}"
        );
    }
    rig.close();
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_bot_binding_negative_a_role_named_twice_answers_once() {
    let rig = Rig::new("twice").await;
    let mut failed = Vec::new();
    for mode in ["mentions", "parallel", "sequential", "independent"] {
        rig.thread("team", "writer", mode).await;
        let from = rig.turns().len();
        let twice = json!({"text": "CMD:twice", "group_mode": mode,
            "target_bot_ids": ["writer", "checker", " writer", "writer"]});
        rig.group(twice).await;
        if rig.replied() != ["writer", "checker"] || rig.commands()[from..].len() != 2 {
            failed.push((mode, "named twice", rig.replied()));
        }
        let messages = rig.messages();
        let unknown =
            json!({"text": "CMD:half", "group_mode": mode, "target_bot_ids": ["writer", "ghost"]});
        let (status, refused) = rig
            .call("POST", "/api/chat/group-turn", asked(unknown))
            .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{mode}: {refused}");
        if rig.messages() != messages {
            failed.push((mode, "half a round", rig.replied()));
        }
    }
    assert!(
        failed.is_empty(),
        "asked more often than named: {failed:#?}"
    );
    rig.close();
}
