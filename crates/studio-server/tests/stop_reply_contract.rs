use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::Router;
use http_body_util::BodyExt;
use serde_json::{json, Value};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use studio_gateway::account_vault::{AccountVendor, CreateAccountRequest, DiscoveredModelEntry};
use studio_gateway::live_adapters::{
    OfficialCliInventory, PersistentStdioModelAdapter, StdioProviderConfig,
};
use studio_gateway::model_gateway::{ModelRuntimeAdapter, TurnRequest};
use studio_glacier::process_supervisor::is_process_group_dead_esrch;
use studio_seams::{BillingPolicy, LockedModelSelection, ProviderProtocol, ReasoningEffort};
use studio_server::studio_runtime::{build_studio_router, StudioAppState, StudioServerConfig};
use tower::ServiceExt;

const TOKEN: &str = "studio-bug026-contract-token-123456";
const VENDORS: [&str; 4] = [
    "claude_stream_json",
    "codex_app_server",
    "antigravity_acp",
    "gemini_cli",
];

const FAKE_CLI: &str = r#"#!/usr/bin/env python3
import json, os, re, sys, time
def out(o): print(json.dumps(o), flush=True)
def rpc(mid, r): out({"jsonrpc":"2.0","id":mid,"result":r})
def note(m, p): out({"jsonrpc":"2.0","method":m,"params":p})
def work(text, say):
    cmd = re.findall(r"CMD:(\w+)", text)[-1]
    if cmd.startswith("endless") and os.fork() == 0:
        os.close(0); os.close(1); time.sleep(60); os._exit(0)
    if cmd.startswith("advise") and "[可选]" in text: return say(json.dumps({"choice": int(cmd[6:]), "reason": "fits the task"}))
    if cmd == "refused":
        out({"jsonrpc":"2.0","method":"session/update","params":{"update":{"sessionUpdate":"tool_call_update","kind":"edit","status":"failed"}}})
        return
    say(f"{cmd} ")
    if os.path.isdir(os.path.dirname(LOG)):
      with open(LOG, "a") as f: f.write(json.dumps({"cmd":cmd,"pid":os.getpid(),"dir":os.getcwd(),"args":sys.argv[1:]}) + "\n")
    if cmd.startswith("endless"): time.sleep(60)
    born = time.monotonic()
    while cmd == "wait" and not os.path.exists("go") and time.monotonic() - born < 20: time.sleep(0.01)
    if cmd == "crash": os._exit(1)
    if cmd.startswith("brief"): time.sleep(0.03)
    say("done")
LOG = os.path.join(".git", "turns.log")
if sys.argv[1:2] == ["acp"]: LOG = os.path.expanduser("~/.gemini/antigravity-cli/log/turns.log")
GEMINI = sys.argv[1:2] == ["--experimental-acp"]
if "--resume" in sys.argv and os.path.exists("cleaned-up"):
    out({"type":"result","subtype":"error_during_execution","is_error":True,"num_turns":0,"errors":["No conversation found with session ID: cl-1"]})
    sys.exit(1)
if GEMINI:
    os.makedirs(os.path.expanduser("~/.gemini/tmp/turns"), exist_ok=True)
    LOG = os.path.expanduser("~/.gemini/tmp/turns/logs.json")
for raw in sys.stdin:
    msg = json.loads(raw)
    mid, m, p = msg.get("id"), msg.get("method"), msg.get("params", {})
    if msg.get("type") == "user":
        out({"type":"system","subtype":"init","session_id":"cl-1","model":"m"})
        work(msg["message"]["content"][0]["text"], lambda t: out({"type":"content_block_delta","delta":{"text":t}}))
        out({"type":"result","session_id":"cl-1","model":"m","is_error":False,"usage":{"input_tokens":1,"output_tokens":1}})
    elif m == "initialize" and os.path.exists("startup-command"):
        out({"jsonrpc":"2.0","id":mid,"error":{"code":-32603,"message":"Internal error","data":{"details":"spawn sh EACCES"}}})
    elif m == "initialize": rpc(mid, {"protocolVersion":1})
    elif m in ("thread/start", "thread/resume"): rpc(mid, {"thread":{"id":"th-1"}})
    elif m == "turn/start":
        rpc(mid, {"turn":{"id":"t"}})
        work(p["input"][0]["text"], lambda t: note("item/agentMessage/delta", {"delta":t}))
        note("turn/completed", {"turn":{"id":"t","status":"completed"}})
    elif m == "session/new" and os.path.exists(os.path.join(p["cwd"], "signed-out")):
        out({"jsonrpc":"2.0","id":mid,"error":{"code":-32000,"message":"Authentication required"}})
    elif m in ("session/new", "session/load"): rpc(mid, {"sessionId":"acp-1","models":{"currentModelId":"auto" if GEMINI else "gemini-4-neon-high"}})
    elif m == "session/set_model" and os.path.exists("switch-refused"):
        out({"jsonrpc":"2.0","id":mid,"error":{"code":-32602,"message":"Unknown model ID"}})
    elif m == "session/set_model": rpc(mid, {})
    elif m == "session/prompt":
        work(p["prompt"][0]["text"], lambda t: note("session/update", {"update":{"content":{"text":t}}}))
        used = {"_meta":{"quota":{"model_usage":[{"model":"m"}]}}} if GEMINI else {}
        rpc(mid, {"stopReason":"end_turn", **used})
"#;

// OS-INVARIANT: macOS `python3` is a launcher that starts a second program, and the sandbox refuses that, so a confined fake names the real interpreter.
fn confined_python(script: &str) -> String {
    static REAL: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    let real = REAL.get_or_init(|| {
        let ask = "import os,subprocess;print(subprocess.check_output(['/bin/ps','-o','comm=','-p',str(os.getpid())]).decode())";
        let out = std::process::Command::new("python3")
            .args(["-c", ask])
            .output()
            .expect("python3");
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    });
    script.replacen("#!/usr/bin/env python3", &format!("#!{real}"), 1)
}

fn fake_bin_dir() -> &'static Path {
    static READY: OnceLock<PathBuf> = OnceLock::new();
    READY.get_or_init(|| {
        let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("stop-bin-{}", std::process::id()));
        fs::create_dir_all(&dir).expect("mkdir");
        for name in ["claude", "codex", "gemini", "agy"] {
            let exe = dir.join(name);
            fs::write(&exe, confined_python(FAKE_CLI)).expect("fake cli");
            fs::set_permissions(&exe, fs::Permissions::from_mode(0o755)).expect("chmod");
        }
        fs::create_dir_all(dir.join("home")).expect("home");
        std::env::set_var("HOME", dir.join("home"));
        let old = std::env::var("PATH").unwrap_or_default();
        std::env::set_var("PATH", format!("{}:{old}", dir.display()));
        dir
    })
}

#[derive(Clone)]
struct Rig {
    base: PathBuf,
    state: Arc<StudioAppState>,
    app: Router,
}

impl Rig {
    fn new(tag: &str) -> Self {
        fake_bin_dir();
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let base =
            std::env::temp_dir().join(format!("sn-halt-{tag}-{}-{nanos}", std::process::id()));
        let ws = base.join("ws");
        fs::create_dir_all(&ws).unwrap();
        for args in [
            &["init", "-q"][..],
            &["config", "user.email", "t@studio-next.local"],
            &["config", "user.name", "T"],
            &["commit", "-q", "--allow-empty", "-m", "init"],
        ] {
            let done = Command::new("git").args(args).current_dir(&ws).status();
            assert!(done.expect("git").success());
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
        Self { base, state, app }
    }

    async fn call(&self, uri: &str, body: Value) -> (StatusCode, Value) {
        let resp = self
            .app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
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

    fn start(&self, uri: &'static str, vendor: &str, cmd: &str) -> tokio::task::JoinHandle<Value> {
        let rig = self.clone();
        let body = json!({"text": format!("CMD:{cmd}"), "provider": vendor, "model_id": "m"});
        tokio::spawn(async move { rig.call(uri, body).await.1 })
    }

    fn turns(&self) -> Vec<(String, u32)> {
        let state = fake_bin_dir().join("home/.gemini");
        let ws = fs::canonicalize(self.base.join("ws")).unwrap();
        [
            ws.join(".git/turns.log"),
            state.join("antigravity-cli/log/turns.log"),
            state.join("tmp/turns/logs.json"),
        ]
        .map(|log| fs::read_to_string(log).unwrap_or_default())
        .concat()
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter(|v| v["dir"].as_str() == ws.to_str())
        .map(|v| {
            let pid = v["pid"].as_u64().unwrap() as u32;
            (v["cmd"].as_str().unwrap().to_string(), pid)
        })
        .collect()
    }

    async fn running(&self, cmd: &str) -> u32 {
        for _ in 0..500 {
            if let Some((_, pid)) = self.turns().into_iter().rev().find(|(c, _)| c == cmd) {
                return pid;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("{cmd} never reached the model");
    }

    fn active_request(&self) -> Option<String> {
        let slot = self.state.active_turn_cancel.lock().unwrap();
        slot.as_ref().map(|c| c.request_id.clone())
    }

    async fn stop(&self, extra: Value) -> Value {
        self.call("/api/chat/cancel", extra).await.1
    }

    fn close(self) {
        self.state.shutdown_live_adapters();
        let _ = fs::remove_dir_all(&self.base);
    }
}

async fn within(limit_ms: u64, reply: tokio::task::JoinHandle<Value>) -> Value {
    tokio::time::timeout(Duration::from_millis(limit_ms), reply)
        .await
        .expect("the reply request ended in time")
        .unwrap()
}

async fn gone(pgid: u32) -> bool {
    for _ in 0..25 {
        if is_process_group_dead_esrch(pgid) {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    false
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_chat_turns_positive_every_vendor_ends_within_a_second_and_can_talk_again() {
    for vendor in VENDORS {
        let rig = Rig::new("all");
        let reply = rig.start("/api/chat/send", vendor, "endless");
        let pid = rig.running("endless").await;
        let at = Instant::now();
        let stopped = rig.stop(json!({})).await;
        assert_eq!(stopped["final_state"], "cancelled", "{vendor}: {stopped}");
        let out = within(1_000, reply).await;
        assert!(at.elapsed() < Duration::from_secs(1), "{vendor}");
        assert_eq!(out["discarded"], true, "{vendor}: {out}");
        assert!(gone(pid).await, "{vendor} left a process behind");

        let next = rig.start("/api/chat/send", vendor, "quick").await.unwrap();
        assert_eq!(next["ok"], true, "{vendor}: {next}");
        assert_eq!(next["assistant_message"]["content"], "quick done");
        let failures = rig
            .state
            .push_history
            .lock()
            .unwrap()
            .iter()
            .filter(|e| e.event_type == "failure_attributed")
            .count();
        assert_eq!(failures, 0, "{vendor}: a stop is not a vendor failure");
        rig.close();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_chat_turns_negative_other_turns_of_the_same_vendor_keep_running() {
    for (vendor, key, bin, protocol) in [
        (
            "codex_app_server",
            "codex_default:arena-a",
            "codex",
            ProviderProtocol::CodexAppServer,
        ),
        (
            "claude_stream_json",
            "claude_default:arena-a",
            "claude",
            ProviderProtocol::ClaudeBidirectionalStream,
        ),
    ] {
        let rig = Rig::new("other");
        let side = rig.base.join("side");
        fs::create_dir_all(side.join(".git")).unwrap();
        let exe = fake_bin_dir().join(bin);
        let cfg = if bin == "codex" {
            StdioProviderConfig::codex_app_server(key, exe, side.clone(), None)
        } else {
            StdioProviderConfig::claude_stream_json(key, exe, side.clone(), None)
        };
        let other = Arc::new(PersistentStdioModelAdapter::new(cfg));
        rig.state
            .live_adapters
            .lock()
            .unwrap()
            .insert(key.to_string(), Arc::clone(&other));
        let worker = {
            let other = Arc::clone(&other);
            std::thread::spawn(move || {
                other.start_turn(&TurnRequest {
                    turn_id: "arena".to_string(),
                    session_id: "arena".to_string(),
                    prompt: "CMD:endless".to_string(),
                    selection: LockedModelSelection {
                        account_slot: key.to_string(),
                        provider: protocol,
                        model_id: "m".to_string(),
                        effort: ReasoningEffort::Low,
                        billing_policy: BillingPolicy::SubscriptionOnly,
                        allow_elastic_escalation: false,
                    },
                    overlay: None,
                    target_host: "chatgpt.com".to_string(),
                })
            })
        };
        while !side.join(".git/turns.log").exists() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let other_pid = other.active_pgid().expect("the other turn is running");

        let reply = rig.start("/api/chat/send", vendor, "endless");
        let pid = rig.running("endless").await;
        rig.stop(json!({})).await;
        within(1_000, reply).await;
        assert!(gone(pid).await);
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert!(
            !is_process_group_dead_esrch(other_pid) && !worker.is_finished(),
            "{vendor}: stopping the chat ended somebody else's turn"
        );
        other.shutdown();
        worker.join().unwrap().expect_err("ended by the test");
        rig.close();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_chat_turns_negative_second_click_and_stale_click_do_not_stop_the_next_reply() {
    let rig = Rig::new("twice");
    let vendor = "claude_stream_json";
    let reply = rig.start("/api/chat/send", vendor, "endless1");
    rig.running("endless1").await;
    let first_id = rig.active_request().expect("active");
    let named = json!({"request_id": first_id});
    let (a, b) = tokio::join!(rig.stop(named.clone()), rig.stop(named.clone()));
    let mut states = [a["final_state"].clone(), b["final_state"].clone()];
    states.sort_by_key(|s| s.to_string());
    assert_eq!(states, ["cancelled", "stop_unknown"]);
    within(1_000, reply).await;

    let reply = rig.start("/api/chat/send", vendor, "endless2");
    let pid = rig.running("endless2").await;
    let late = rig.stop(named).await;
    assert_eq!(late["final_state"], "stop_unknown");
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(!is_process_group_dead_esrch(pid) && !reply.is_finished());
    rig.stop(json!({})).await;
    within(1_000, reply).await;
    assert!(gone(pid).await);
    rig.close();
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_chat_turns_negative_stop_racing_the_natural_end_never_breaks_the_next_reply() {
    for vendor in ["claude_stream_json", "codex_app_server"] {
        let rig = Rig::new("race");
        rig.start("/api/chat/send", vendor, "quick").await.unwrap();
        let (mut kept, mut dropped) = (0, 0);
        for i in 0..30u64 {
            let reply = rig.start("/api/chat/send", vendor, "brief");
            tokio::time::sleep(Duration::from_millis(15 + i * 12)).await;
            let stopped = rig.stop(json!({})).await;
            let out = within(1_500, reply).await;
            if stopped["final_state"] == "cancelled" {
                dropped += 1;
                assert_eq!(out["discarded"], true, "round {i}: {out}");
            } else {
                kept += 1;
                assert_eq!(out["ok"], true, "round {i}: {out}");
            }
            let next = rig.start("/api/chat/send", vendor, "quick").await.unwrap();
            assert_eq!(
                next["assistant_message"]["content"], "quick done",
                "round {i}: {next}"
            );
        }
        eprintln!("{vendor}: kept {kept}, dropped {dropped}");
        assert!(dropped > 0 && kept > 0, "the delays cover both outcomes");
        rig.close();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_chat_turns_positive_steering_ends_the_old_reply_and_starts_at_once() {
    for vendor in VENDORS {
        let rig = Rig::new("steer");
        let first = rig.start("/api/chat/send", vendor, "endless1");
        let pid = rig.running("endless1").await;
        let second = rig.start("/api/chat/steer", vendor, "endless2");
        let out = within(1_500, first).await;
        assert_eq!(out["discarded"], true, "{vendor}: {out}");
        assert!(gone(pid).await, "{vendor} went on with the old reply");
        let next = rig.running("endless2").await;
        assert_ne!(next, pid, "{vendor}");
        if vendor == "claude_stream_json" {
            let log = fs::read_to_string(rig.base.join("ws/.git/turns.log")).unwrap();
            let args = |cmd: &str| {
                let line = log.lines().find(|l| l.contains(cmd)).unwrap();
                serde_json::from_str::<Value>(line).unwrap()["args"].to_string()
            };
            assert!(!args("endless1").contains("--resume"));
            assert!(
                args("endless2").contains(r#""--resume","cl-1""#),
                "the same conversation goes on: {}",
                args("endless2")
            );
        }
        let stopped = rig.stop(json!({})).await;
        assert_eq!(stopped["final_state"], "cancelled", "{vendor}: {stopped}");
        within(1_000, second).await;
        assert!(gone(next).await, "{vendor} left a process behind");
        rig.close();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_chat_turns_negative_one_stop_ends_the_whole_group_round() {
    let rig = Rig::new("group");
    let round = {
        let rig = rig.clone();
        let body = json!({
            "text": "CMD:endless",
            "provider": "claude_stream_json",
            "model_id": "m",
            "group_mode": "sequential",
            "target_bot_ids": ["architect", "critic"]
        });
        tokio::spawn(async move { rig.call("/api/chat/group-turn", body).await.1 })
    };
    let pid = rig.running("endless").await;
    rig.stop(json!({})).await;
    let out = within(1_000, round).await;
    assert_eq!(out["results"].as_array().map(Vec::len), Some(1), "{out}");
    assert!(gone(pid).await);
    assert_eq!(rig.turns().len(), 1, "the second role was not asked");
    rig.close();
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_chat_turns_positive_leaving_the_thread_ends_the_discarded_reply() {
    let rig = Rig::new("leave");
    let reply = rig.start("/api/chat/send", "claude_stream_json", "endless");
    let pid = rig.running("endless").await;
    let (st, made) = rig
        .call(
            "/api/threads",
            json!({"title": "另一个话题", "select": true}),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{made}");
    within(1_000, reply).await;
    assert!(gone(pid).await, "nobody will read that reply");
    rig.close();
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_chat_turns_positive_internal_guard_signals_and_shutdown_reaps_idle_programs() {
    let rig = Rig::new("idle");
    for vendor in VENDORS {
        let reply = rig.start("/api/chat/send", vendor, "quick").await.unwrap();
        assert_eq!(reply["ok"], true, "{vendor}: {reply}");
    }
    let pids: Vec<u32> = rig.turns().into_iter().map(|(_, pid)| pid).collect();
    assert_eq!(pids.len(), VENDORS.len());
    assert!(pids.iter().all(|p| !is_process_group_dead_esrch(*p)));

    let at = Instant::now();
    let receipt = rig.state.estop.trigger_estop("idle_adapter_guard");
    let answered = at.elapsed();
    assert!(rig.state.estop.is_engaged());
    assert_eq!(receipt.pgids_signaled, VENDORS.len());
    // The removed HTTP command used to schedule the reaper. The internal
    // guard only signals groups. Exercise the surviving shutdown path explicitly.
    rig.state.shutdown_live_adapters();
    for pid in pids {
        assert!(gone(pid).await, "a program outlived shutdown");
    }
    assert!(answered < Duration::from_millis(150), "{answered:?}");
    rig.close();
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_chat_turns_negative_read_only_vendors_explain_what_did_not_happen() {
    for (vendor, refused) in [
        ("antigravity_acp", "没有执行，也没有给出文字回复"),
        ("gemini_cli", "没有执行，也没有给出文字回复"),
    ] {
        for (cause, cmd, wanted) in [
            ("", "refused", refused),
            ("signed-out", "brief", "没有登录"),
            ("startup-command", "brief", "tools.discoveryCommand"),
            ("switch-refused", "brief", "没有接受切换到所选模型"),
        ] {
            let rig = Rig::new("explain");
            let thread = rig.state.active_scope().1;
            let (st, mode_resp) = rig
                .call(
                    &format!("/api/threads/{thread}/permission-mode"),
                    json!({"permission_mode": "plan"}),
                )
                .await;
            assert_eq!(st, StatusCode::OK, "{mode_resp}");
            if !cause.is_empty() {
                fs::write(rig.base.join("ws").join(cause), "").unwrap();
            }
            let reply = within(20_000, rig.start("/api/chat/send", vendor, cmd)).await;
            let text = reply["assistant_message"]["content"].as_str().unwrap();
            assert!(text.contains(wanted), "{vendor} {cause}: {text}");
            assert!(!text.contains("AdapterError"), "{text}");
            if cause == "switch-refused" {
                assert!(reply["turn_receipt"].is_null(), "{reply}");
                assert_eq!(rig.turns().len(), 0, "the message must not be sent");
            }
            rig.close();
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_chat_turns_negative_a_conversation_claude_cleaned_up_costs_one_message_not_the_thread(
) {
    let rig = Rig::new("cleaned");
    let vendor = "claude_stream_json";
    let send = |cmd: &str| rig.start("/api/chat/send", vendor, cmd);
    let first = send("quick").await.unwrap();
    assert_eq!(first["assistant_message"]["content"], "quick done");
    rig.state.shutdown_live_adapters();
    fs::write(rig.base.join("ws/cleaned-up"), "").unwrap();

    let lost = send("lost").await.unwrap();
    let said = lost["assistant_message"]["content"].as_str().unwrap();
    assert!(said.contains("找不到这个话题之前的会话"), "{lost}");
    let again = send("again").await.unwrap();
    assert_eq!(
        again["assistant_message"]["content"], "again done",
        "the next message starts a new conversation: {again}"
    );
    rig.close();
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_chat_turns_positive_a_conversation_survives_a_stopped_first_reply_and_a_shutdown()
{
    let rig = Rig::new("memory");
    let vendor = "claude_stream_json";
    let args = |cmd: &str| {
        let log = fs::read_to_string(rig.base.join("ws/.git/turns.log")).unwrap();
        let line = log.lines().find(|l| l.contains(cmd)).unwrap().to_string();
        serde_json::from_str::<Value>(&line).unwrap()["args"].to_string()
    };
    let first = rig.start("/api/chat/send", vendor, "endless");
    rig.running("endless").await;
    rig.stop(json!({})).await;
    within(1_000, first).await;
    rig.start("/api/chat/send", vendor, "after1").await.unwrap();
    assert!(
        args("after1").contains(r#""--resume","cl-1""#),
        "after a stop: {}",
        args("after1")
    );
    rig.state.shutdown_live_adapters();
    rig.start("/api/chat/send", vendor, "after2").await.unwrap();
    assert!(
        args("after2").contains(r#""--resume","cl-1""#),
        "after an emergency stop: {}",
        args("after2")
    );
    rig.close();
}

impl Rig {
    async fn queue(&self, cmd: &str, targets: Value) -> (String, Value) {
        let body = json!({"text": format!("CMD:{cmd}"), "provider": "claude_stream_json", "model_id": "m", "target_bot_ids": targets});
        let (status, added) = self.call("/api/chat/queue", body).await;
        assert_eq!(status, StatusCode::OK, "{added}");
        let id = added["item"]["queue_id"].as_str().unwrap().to_string();
        (id, added)
    }

    fn queued_status(&self, id: &str) -> String {
        let store = self.state.kernel_store.lock().unwrap();
        store.get_queue_item(id).unwrap().unwrap().status
    }

    async fn queue_reaches(&self, id: &str, wanted: &str) {
        for _ in 0..500 {
            if self.queued_status(id) == wanted {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("{id} stayed {}", self.queued_status(id));
    }

    async fn group_mode(&self, mode: &str) {
        let thread = self.state.active_scope().1;
        let uri = format!("/api/threads/{thread}/group-mode");
        let (status, body) = self.call(&uri, json!({"group_mode": mode})).await;
        assert_eq!(status, StatusCode::OK, "{body}");
    }

    fn answers(&self) -> Vec<(String, String)> {
        let (ws, thread) = self.state.active_scope();
        let store = self.state.kernel_store.lock().unwrap();
        let all = store.list_messages(&ws, &thread).unwrap();
        all.into_iter()
            .filter(|m| m.role == "assistant")
            .map(|m| (m.bot_id, m.content))
            .collect()
    }
}

fn pairs(wanted: &[(&str, &str)]) -> Vec<(String, String)> {
    wanted
        .iter()
        .map(|(bot, text)| (bot.to_string(), text.to_string()))
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_chat_queue_positive_waiting_messages_go_out_one_by_one_after_the_reply() {
    let rig = Rig::new("drain");
    let first = rig.start("/api/chat/send", "claude_stream_json", "wait");
    rig.running("wait").await;
    let (one, added) = rig.queue("quick1", json!(["critic"])).await;
    let (two, _) = rig.queue("quick2", json!(["architect"])).await;
    assert_eq!(added["idle"], false);
    assert_eq!(rig.turns().len(), 1, "nothing goes out during the reply");
    fs::write(rig.base.join("ws/go"), "").unwrap();
    within(5_000, first).await;
    rig.queue_reaches(&two, "completed").await;
    assert_eq!(rig.queued_status(&one), "completed");
    assert_eq!(
        rig.answers()[1..],
        pairs(&[("critic", "quick1 done"), ("architect", "quick2 done")])
    );
    let (_, late) = rig.queue("quick3", json!([])).await;
    assert_eq!(late["idle"], true, "the window sends this one itself");
    rig.close();
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_chat_queue_negative_a_stop_or_a_failure_leaves_the_queue_to_the_user() {
    let rig = Rig::new("parked");
    let first = rig.start("/api/chat/send", "claude_stream_json", "endless");
    rig.running("endless").await;
    let (id, _) = rig.queue("quick1", json!([])).await;
    rig.stop(json!({})).await;
    within(1_000, first).await;
    let failed = rig.start("/api/chat/send", "claude_stream_json", "crash");
    within(20_000, failed).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(rig.queued_status(&id), "queued");
    assert!(!rig.turns().iter().any(|(cmd, _)| cmd == "quick1"));

    let next = rig.start("/api/chat/send", "claude_stream_json", "quick");
    within(5_000, next).await;
    rig.queue_reaches(&id, "completed").await;

    let receipt = rig.state.estop.trigger_estop("queue_guard");
    assert!(rig.state.estop.is_engaged());
    assert_eq!(receipt.epoch, rig.state.estop.current_epoch());
    let (parked, _) = rig.queue("quick2", json!([])).await;
    let (status, _) = rig
        .call(&format!("/api/chat/queue/{parked}/dispatch"), json!({}))
        .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(rig.queued_status(&parked), "queued");
    rig.close();
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_chat_queue_positive_send_now_ends_the_running_reply() {
    let rig = Rig::new("now");
    let first = rig.start("/api/chat/send", "claude_stream_json", "endless");
    let pid = rig.running("endless").await;
    let (wrong, _) = rig.queue("quick1", json!(["nobody"])).await;
    let (right, _) = rig.queue("endless2", json!([])).await;
    let send = |id: &str| {
        let (rig, uri) = (rig.clone(), format!("/api/chat/queue/{id}/dispatch"));
        tokio::spawn(async move { rig.call(&uri, json!({})).await.1 })
    };
    let refused = within(1_000, send(&wrong)).await;
    assert_eq!(refused["error"], "unknown_bot:nobody", "{refused}");
    assert!(!is_process_group_dead_esrch(pid), "the reply goes on");

    let second = send(&right);
    assert_eq!(within(1_500, first).await["discarded"], true);
    assert!(gone(pid).await);
    rig.running("endless2").await;
    rig.stop(json!({})).await;
    assert_eq!(within(1_500, second).await["discarded"], true);
    assert_eq!(
        rig.queued_status(&right),
        "completed",
        "a stopped message was sent and is not offered again"
    );
    rig.close();
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_chat_queue_positive_group_threads_answer_queued_and_steered_messages_together() {
    let rig = Rig::new("together");
    rig.group_mode("sequential").await;
    let first = rig.start("/api/chat/send", "claude_stream_json", "wait");
    rig.running("wait").await;
    let (id, _) = rig.queue("quick1", json!(["critic", "engineer"])).await;
    fs::write(rig.base.join("ws/go"), "").unwrap();
    within(5_000, first).await;
    rig.queue_reaches(&id, "completed").await;
    assert_eq!(
        rig.answers()[1..],
        pairs(&[("critic", "quick1 done"), ("engineer", "quick1 done")])
    );

    let old = rig.start("/api/chat/send", "claude_stream_json", "endless");
    rig.running("endless").await;
    let steered = rig.start("/api/chat/steer", "claude_stream_json", "quick2");
    let round = within(10_000, steered).await;
    let expected_roster = [
        "partner",
        "researcher",
        "architect",
        "designer",
        "engineer",
        "critic",
    ];
    assert_eq!(round["targets"], json!(expected_roster), "{round}");
    within(1_000, old).await;
    let expected_pairs: Vec<(&str, &str)> = expected_roster
        .iter()
        .map(|b| (*b, "quick2 done"))
        .collect();
    assert_eq!(rig.answers()[3..], pairs(&expected_pairs));
    rig.close();
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_chat_queue_positive_drains_after_switching_to_another_thread() {
    let rig = Rig::new("switch-drain");
    let (ws_id, thr_a) = rig.state.active_scope();

    // Create a second thread B without selecting it yet.
    let (st, made) = rig
        .call("/api/threads", json!({"title": "线程 B", "select": false}))
        .await;
    assert_eq!(st, StatusCode::OK, "{made}");
    let thr_b = made["thread"]["thread_id"].as_str().unwrap().to_string();

    // Start turn 1 in Thread A, enqueue two follow-up turns in Thread A.
    let first = rig.start("/api/chat/send", "claude_stream_json", "wait");
    rig.running("wait").await;
    let (q1, _) = rig.queue("quick1", json!(["critic"])).await;
    let (q2, _) = rig.queue("quick2", json!(["architect"])).await;

    // Let turn 1 finish so `send_waiting` begins draining Thread A, then switch UI scope to Thread B.
    fs::write(rig.base.join("ws/go"), "").unwrap();
    within(5_000, first).await;

    // Immediately switch UI active thread to Thread B without discarding Thread A's background queue.
    {
        *rig.state.active_thread_id.lock().unwrap() = thr_b.clone();
    }
    assert_eq!(rig.state.active_scope(), (ws_id.clone(), thr_b));

    // Thread A's queued items must NOT stall when the user switches UI tabs!
    rig.queue_reaches(&q1, "completed").await;
    rig.queue_reaches(&q2, "completed").await;
    let thr_a_answers: Vec<(String, String)> = {
        let store = rig.state.kernel_store.lock().unwrap();
        store
            .list_messages(&ws_id, &thr_a)
            .unwrap()
            .into_iter()
            .filter(|m| m.role == "assistant")
            .map(|m| (m.bot_id, m.content))
            .collect()
    };
    assert_eq!(
        thr_a_answers[1..],
        pairs(&[("critic", "quick1 done"), ("architect", "quick2 done")])
    );
    rig.close();
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_chat_queue_negative_carries_root_task_budget_and_blocks_when_exhausted() {
    use studio_seams::TaskId;
    let rig = Rig::new("queue-budget");
    {
        let mut store = rig.state.kernel_store.lock().unwrap();
        let root_id = TaskId::try_new("root-q-exhausted").unwrap();
        store.set_root_budget(&root_id, 0).unwrap();
    }

    let first = rig.start("/api/chat/send", "claude_stream_json", "wait");
    rig.running("wait").await;
    let (status, added) = rig
        .call(
            "/api/chat/queue",
            json!({
                "text": "CMD:quick1",
                "provider": "claude_stream_json",
                "model_id": "m",
                "target_bot_ids": ["critic"],
                "root_task_id": "root-q-exhausted",
                "estimated_cost_units": 1
            }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{added}");
    let qid = added["item"]["queue_id"].as_str().unwrap().to_string();

    // Direct dispatch must be refused with root_budget_exhausted rather than dropping budget context.
    let (dispatch_status, dispatch_body) = rig
        .call(&format!("/api/chat/queue/{qid}/dispatch"), json!({}))
        .await;
    assert_eq!(
        dispatch_status,
        StatusCode::CONFLICT,
        "exhausted root budget must reject queued dispatch: {dispatch_body}"
    );
    assert_eq!(dispatch_body["error"], "root_budget_exhausted");

    // Even when turn 1 finishes and auto-drain tries to deliver, exhausted budget blocks delivery and leaves item queued (not silently executed!).
    fs::write(rig.base.join("ws/go"), "").unwrap();
    within(5_000, first).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(rig.queued_status(&qid), "queued");
    assert!(!rig.turns().iter().any(|(cmd, _)| cmd == "quick1"));
    rig.close();
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_side_note_positive_the_model_answers_and_the_thread_stays_as_it_was() {
    for vendor in VENDORS {
        let rig = Rig::new("side");
        let told = rig.start("/api/chat/send", vendor, "quick").await.unwrap();
        assert_eq!(told["ok"], true, "{vendor}: {told}");
        let before = rig.answers();
        let body = json!({"question": "CMD:brief", "provider": vendor, "model_id": "m"});
        let (status, note) = rig.call("/api/chat/side-note", body).await;
        assert_eq!(status, StatusCode::OK, "{vendor}: {note}");
        assert_eq!(note["answer"], "brief done", "{vendor}");
        assert_eq!(note["context_messages"], 2);
        assert_eq!(rig.answers(), before);
        assert!(
            !rig.turns().iter().any(|(cmd, _)| cmd == "brief"),
            "{vendor}: it runs in a folder of its own"
        );
        let next = rig.start("/api/chat/send", vendor, "quick2").await.unwrap();
        assert_eq!(next["ok"], true, "{vendor}: {next}");
        rig.nothing_left("side-note").await;
        rig.close();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_ask_once_positive_questions_at_the_same_time_do_not_share_a_program() {
    let rig = Rig::new("side-two");
    let ask = |cmd: &str| {
        let body = json!({"question": format!("CMD:{cmd}"), "provider": "claude_stream_json", "model_id": "m"});
        let rig = rig.clone();
        async move { rig.call("/api/chat/side-note", body).await.1 }
    };
    let (one, two) = tokio::join!(ask("brief1"), ask("brief2"));
    assert_eq!(one["answer"], "brief1 done", "{one}");
    assert_eq!(two["answer"], "brief2 done", "{two}");
    rig.nothing_left("side-note").await;
    rig.close();
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_ask_once_negative_an_abandoned_question_ends_its_program() {
    let rig = Rig::new("side-stop");
    let asking = {
        let rig = rig.clone();
        let body =
            json!({"question": "CMD:endless", "provider": "claude_stream_json", "model_id": "m"});
        tokio::spawn(async move { rig.call("/api/chat/side-note", body).await })
    };
    let pid = loop {
        let map = rig.state.live_adapters.lock().unwrap().clone();
        let mine = map.iter().find(|(k, _)| k.contains("side-note"));
        if let Some(pid) = mine.and_then(|(_, a)| a.active_pgid()) {
            break pid;
        }
        assert!(!asking.is_finished(), "answered too early");
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    let open = || studio_server::quit_readiness::collect(&rig.state).replies;
    assert_eq!(open(), 1, "an installer must not close the app now");
    asking.abort();
    assert!(gone(pid).await, "the program outlived the question");
    rig.nothing_left("side-note").await;
    assert_eq!(open(), 0);
    rig.close();
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_side_note_negative_a_broken_program_is_not_an_answer() {
    let rig = Rig::new("side-bad");
    let ask = |cmd: &str| {
        let body = json!({"question": format!("CMD:{cmd}"), "provider": "claude_stream_json", "model_id": "m"});
        let rig = rig.clone();
        async move { rig.call("/api/chat/side-note", body).await }
    };
    let (status, failed) = ask("crash").await;
    assert_eq!(status, StatusCode::BAD_GATEWAY, "{failed}");
    assert_eq!(failed["error"], "side_note_failed");
    rig.state.estop.trigger_estop("reply_guard");
    assert!(rig.state.estop.is_engaged());
    let (status, refused) = ask("quick").await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(refused["error"], "estop_engaged");
    rig.close();
}

impl Rig {
    async fn nothing_left(&self, tag: &str) {
        for _ in 0..100 {
            let running = self.state.live_adapters.lock().unwrap().clone();
            let busy = running.keys().any(|k| k.contains(tag));
            let folders = fs::read_dir(self.base.join("data/ask"));
            if !busy && folders.map_or(0, Iterator::count) == 0 {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("something of {tag} was left behind");
    }
}

// RATIONALE: invented names and numbers. By the rules "Nova" is the smartest, "Vega" the cheapest that is still good enough, and "Mote" the one worth asking for advice.
const RANKED: [(&str, f64, f64, f64); 3] = [
    ("Nova", 60.0, 5.0, 40.0),
    ("Vega", 55.0, 1.0, 100.0),
    ("Mote", 25.0, 0.1, 200.0),
];

impl Rig {
    fn new_ranked(tag: &str) -> Self {
        let rig = Self::new(tag);
        let models: Vec<_> = RANKED
            .iter()
            .map(|(name, ..)| DiscoveredModelEntry {
                model_id: name.to_lowercase(),
                display_name: name.to_string(),
                supported_efforts: vec![ReasoningEffort::High],
                default_effort: None,
                effort_model_ids: Default::default(),
            })
            .collect();
        let mut vault = rig.state.account_vault.lock().unwrap();
        vault
            .create_account(
                CreateAccountRequest {
                    slot_id: "work".into(),
                    label: "work".into(),
                    vendor: AccountVendor::Codex,
                    use_default_host_home: false,
                    custom_api: None,
                    api_key: None,
                },
                1,
            )
            .unwrap();
        let probe = vault
            .prepare_model_refresh("work", &OfficialCliInventory::discover(), None)
            .unwrap();
        vault.store_models(&probe, &models, 2).unwrap();
        drop(vault);
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
        let entries: Vec<_> = RANKED
            .iter()
            .map(|(name, smart, cost, speed)| {
                json!({"name": format!("{name} (High)"), "slug": format!("{}-high", name.to_lowercase()), "creator": "Example",
                    "intelligence": smart, "cost_per_task": cost, "ttft_seconds": 1.0, "tokens_per_second": speed})
            })
            .collect();
        let snapshot = json!({"fetched_at_ms": now.as_millis() as u64, "index_version": "1", "entries": entries});
        let file = rig.base.join("data/model-ranking.json");
        fs::write(file, snapshot.to_string()).unwrap();
        rig
    }

    async fn choose(&self, cmd: &str, advice: bool) -> Value {
        let body = json!({"text": format!("CMD:{cmd}"), "advice": advice});
        let (status, chosen) = self.call("/api/schedule/choose", body).await;
        assert_eq!(status, StatusCode::OK, "{chosen}");
        chosen
    }

    async fn preset(&self, preset: &str) {
        let (status, now) = self
            .call("/api/schedule/preset", json!({"preset": preset}))
            .await;
        assert_eq!(status, StatusCode::OK, "{now}");
        assert_eq!(now["preset"], preset);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_schedule_advice_positive_a_cheap_model_picks_one_of_the_listed_models() {
    let rig = Rig::new_ranked("advice");
    rig.preset("balanced").await;
    let (_, plan) = rig.call("/api/schedule/pick", json!({})).await;
    assert_eq!(plan["advisor"]["model_id"], "mote", "{plan}");
    for (i, listed) in plan["candidates"].as_array().unwrap().iter().enumerate() {
        let chosen = rig.choose(&format!("advise{}", i + 1), true).await;
        assert_eq!(chosen["by"], "advisor", "{chosen}");
        assert_eq!(chosen["pick"], *listed);
        assert_eq!(chosen["reason"], "fits the task");
    }
    assert!(rig.answers().is_empty(), "nothing is written in the thread");
    rig.nothing_left("schedule-advice").await;
    rig.close();
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_schedule_advice_negative_without_usable_advice_the_rule_decides() {
    let rig = Rig::new_ranked("rule");
    let body = json!({"text": "CMD:advise1", "advice": true});
    let (status, manual) = rig.call("/api/schedule/choose", body.clone()).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(manual["error"], "schedule_not_ready");
    rig.preset("balanced").await;
    for (cmd, advice, why) in [
        ("advise9", true, "advisor_unreadable"),
        ("quick", true, "advisor_unreadable"),
        ("crash", true, "advisor_failed"),
        ("advise1", false, "not_asked"),
    ] {
        let chosen = rig.choose(cmd, advice).await;
        assert_eq!(chosen["by"], "rule", "{cmd}: {chosen}");
        assert_eq!(chosen["fallback"], why, "{cmd}");
        assert_eq!(chosen["pick"]["model_id"], "vega", "{cmd}");
        assert_eq!(chosen["advisor"], Value::Null);
    }
    rig.preset("quality").await;
    let best = rig.choose("advise2", true).await;
    assert_eq!(best["pick"]["model_id"], "nova", "{best}");
    assert_eq!(best["fallback"], "not_asked");
    rig.state.estop.trigger_estop("reply_guard");
    assert!(rig.state.estop.is_engaged());
    let (status, refused) = rig.call("/api/schedule/choose", body).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(refused["error"], "estop_engaged");
    rig.nothing_left("schedule-advice").await;
    rig.close();
}
