use serde_json::json;
use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use studio_gateway::activity_timeline::ActivityStep;
use studio_gateway::live_adapters::{
    OfficialCliInventory, PersistentStdioModelAdapter, Recheck, StdioProviderConfig,
    ToolAuthorizer, TurnAccess, WriteDesk, WriteProposal, ACP_MODEL_SWITCH_REFUSED,
};
use studio_gateway::model_gateway::{
    official_allowlisted_hosts, verify_turn_receipt, GatewayError, ModelGateway,
    ModelRuntimeAdapter, RawAdapterTurnOutput, TurnRequest,
};
use studio_gateway::turn_stop::TurnStop;
use studio_glacier::acp_sandbox::ACP_SANDBOX_BLOCKED_STARTUP;
use studio_glacier::estop_controller::DirectEStopController;
use studio_glacier::process_supervisor::is_process_group_dead_esrch;
use studio_seams::{
    BillingPolicy, LockedModelSelection, ProviderProtocol, ReasoningEffort, ReceiptConfirmation,
};

fn unique_tmp_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let dir = PathBuf::from(format!(
        "/tmp/sn-live-gw-{tag}-{}-{nanos}",
        std::process::id()
    ));
    fs::create_dir_all(&dir).expect("mkdir");
    dir
}

fn write_mock_script(dir: &Path, name: &str, body: &str) -> PathBuf {
    let path = dir.join(name);
    fs::write(&path, body).expect("write script");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).expect("chmod");
    path
}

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

#[test]
fn contract_live_adapters_positive_codex_and_acp_stdio_streams_and_async_quota_receipts() {
    let tmp = unique_tmp_dir("pos");
    let codex_mock = write_mock_script(
        &tmp,
        "mock_codex.py",
        r#"#!/usr/bin/env python3
import json, sys
for raw in sys.stdin:
    msg = json.loads(raw)
    mid = msg.get("id")
    m = msg.get("method")
    if m == "initialize":
        print(json.dumps({"jsonrpc":"2.0","id":mid,"result":{"ok":True}}), flush=True)
    elif m == "thread/start":
        print(json.dumps({"jsonrpc":"2.0","id":mid,"result":{"thread":{"id":"thr-101"}}}), flush=True)
    elif m == "turn/start":
        print(json.dumps({"jsonrpc":"2.0","method":"account/rateLimits/updated","params":{"remaining":88}}), flush=True)
        print(json.dumps({"jsonrpc":"2.0","method":"item/agentMessage/delta","params":{"delta":"你好，"}}), flush=True)
        print(json.dumps({"jsonrpc":"2.0","method":"item/agentMessage/delta","params":{"delta":"我是搭档。"}}), flush=True)
        print(json.dumps({"jsonrpc":"2.0","method":"turn/completed","params":{"turn":{"model":"gpt-6-luna","effort":"low"}}}), flush=True)
"#,
    );

    let acp_mock = write_mock_script(
        &tmp,
        "mock_agy.py",
        &confined_python(
            r#"#!/usr/bin/env python3
import json, sys
for raw in sys.stdin:
    msg = json.loads(raw)
    mid = msg.get("id")
    m = msg.get("method")
    if m == "initialize":
        print(json.dumps({"jsonrpc":"2.0","id":mid,"result":{"protocolVersion":1}}), flush=True)
    elif m == "session/new":
        print(json.dumps({"jsonrpc":"2.0","id":mid,"result":{"sessionId":"acp-202","models":{"currentModelId":"gemini-4-neon-high"}}}), flush=True)
    elif m == "session/set_model":
        print(json.dumps({"jsonrpc":"2.0","id":mid,"result":{}}), flush=True)
    elif m == "session/prompt":
        print(json.dumps({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"acp-202","update":{"sessionUpdate":"config_option_update","configOptions":[{"id":"model","category":"model","currentValue":"gemini-3-pro"}]}}}), flush=True)
        print(json.dumps({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"acp-202","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"ACP 流式回答"}}}}), flush=True)
        print(json.dumps({"jsonrpc":"2.0","id":mid,"result":{"stopReason":"end_turn"}}), flush=True)
"#,
        ),
    );

    let codex_adapter = PersistentStdioModelAdapter::new(StdioProviderConfig::codex_app_server(
        "codex-slot-1",
        codex_mock,
        tmp.clone(),
        None,
    ));
    let mut gw = ModelGateway::new(official_allowlisted_hosts());
    gw.register_account_pool(
        "codex-slot-1",
        ProviderProtocol::CodexAppServer,
        false,
        codex_adapter,
    );

    let req = TurnRequest {
        turn_id: "t-live-1".to_string(),
        session_id: "s-1".to_string(),
        prompt: "你好".to_string(),
        selection: LockedModelSelection {
            account_slot: "codex-slot-1".to_string(),
            provider: ProviderProtocol::CodexAppServer,
            model_id: "gpt-6-luna".to_string(),
            effort: ReasoningEffort::Low,
            billing_policy: BillingPolicy::SubscriptionOnly,
            allow_elastic_escalation: false,
        },
        overlay: None,
        target_host: "chatgpt.com".to_string(),
    };
    let out = gw
        .execute_readonly_turn(&req, &BTreeMap::new())
        .expect("codex turn");
    assert_eq!(out.text_chunks.join(""), "你好，我是搭档。");
    assert_eq!(out.receipt.confirmation, ReceiptConfirmation::Confirmed);
    assert_eq!(out.upstream_session_id, "thr-101");

    let acp_adapter = PersistentStdioModelAdapter::new(StdioProviderConfig::agy_acp(
        "agy-slot-1",
        acp_mock,
        tmp.clone(),
        Some(tmp.clone()),
    ));
    let acp_req = TurnRequest {
        turn_id: "t-live-2".to_string(),
        session_id: "s-2".to_string(),
        prompt: "测试 ACP".to_string(),
        selection: LockedModelSelection {
            account_slot: "agy-slot-1".to_string(),
            provider: ProviderProtocol::AcpOfficial,
            model_id: "gemini-3-pro".to_string(),
            effort: ReasoningEffort::Medium,
            billing_policy: BillingPolicy::SubscriptionOnly,
            allow_elastic_escalation: false,
        },
        overlay: None,
        target_host: "antigravity.google".to_string(),
    };
    let mut streamed = Vec::new();
    let acp_out = acp_adapter
        .start_turn_streaming(&acp_req, |chunk| streamed.push(chunk.to_string()))
        .expect("acp streaming turn");
    assert_eq!(streamed.join(""), "ACP 流式回答");
    assert_eq!(acp_out.text_chunks.join(""), "ACP 流式回答");
    assert_eq!(acp_out.reported_model.as_deref(), Some("gemini-3-pro"));
    acp_adapter.shutdown();

    let _inv = OfficialCliInventory::discover();
    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn contract_live_adapters_positive_dev602_codex_resume_compaction_gemini_acp_and_claude_stream_json(
) {
    let tmp = unique_tmp_dir("dev602-pos");
    let codex_resume_mock = write_mock_script(
        &tmp,
        "mock_codex_resume.py",
        r#"#!/usr/bin/env python3
import json, os, sys
state_file = os.path.join(os.path.dirname(__file__), "codex_state.json")
state = json.load(open(state_file)) if os.path.exists(state_file) else {"threads": {}}
for raw in sys.stdin:
    msg = json.loads(raw)
    mid = msg.get("id")
    m = msg.get("method")
    if m == "initialize":
        print(json.dumps({"jsonrpc":"2.0","id":mid,"result":{"ok":True}}), flush=True)
    elif m == "thread/start":
        tid = "thr-resume-1"
        state["threads"][tid] = []
        json.dump(state, open(state_file, "w"))
        print(json.dumps({"jsonrpc":"2.0","id":mid,"result":{"thread":{"id":tid}}}), flush=True)
    elif m == "thread/resume":
        tid = msg["params"]["threadId"]
        if tid in state["threads"]:
            print(json.dumps({"jsonrpc":"2.0","id":mid,"result":{"thread":{"id":tid}}}), flush=True)
        else:
            print(json.dumps({"jsonrpc":"2.0","id":mid,"error":{"code":-1,"message":"not_found"}}), flush=True)
    elif m == "turn/start":
        tid = msg["params"]["threadId"]
        txt = msg["params"]["input"][0]["text"]
        state["threads"].setdefault(tid, []).append(txt)
        json.dump(state, open(state_file, "w"))
        reply = "记住:" + "|".join(state["threads"][tid])
        print(json.dumps({"jsonrpc":"2.0","method":"item/agentMessage/delta","params":{"delta":reply}}), flush=True)
        print(json.dumps({"jsonrpc":"2.0","method":"turn/completed","params":{"turn":{"model":"gpt-6-luna","effort":"low","usage":{"input_tokens":100000,"output_tokens":50}}}}), flush=True)
    elif m == "thread/compact/start":
        print(json.dumps({"jsonrpc":"2.0","id":mid,"result":{"compacted":True}}), flush=True)
"#,
    );

    let cfg1 =
        StdioProviderConfig::codex_app_server("c1", codex_resume_mock.clone(), tmp.clone(), None);
    let a1 = PersistentStdioModelAdapter::new(cfg1);
    let req1 = TurnRequest {
        turn_id: "t1".to_string(),
        session_id: "s1".to_string(),
        prompt: "锚点词-BLUEBERRY".to_string(),
        selection: LockedModelSelection {
            account_slot: "c1".to_string(),
            provider: ProviderProtocol::CodexAppServer,
            model_id: "gpt-6-luna".to_string(),
            effort: ReasoningEffort::Low,
            billing_policy: BillingPolicy::SubscriptionOnly,
            allow_elastic_escalation: false,
        },
        overlay: None,
        target_host: "chatgpt.com".to_string(),
    };
    let o1 = a1.start_turn(&req1).expect("turn 1");
    assert_eq!(o1.upstream_session_id, "thr-resume-1");
    assert!(
        a1.last_compaction_triggered(),
        "75% compaction must trigger at 100k/128k"
    );
    a1.shutdown();

    let a2 = PersistentStdioModelAdapter::new(StdioProviderConfig::codex_app_server(
        "c1",
        codex_resume_mock,
        tmp.clone(),
        None,
    ));
    a2.set_resume_session_id(Some(o1.upstream_session_id));
    let mut req2 = req1.clone();
    req2.prompt = "我刚才说的词是什么".to_string();
    let o2 = a2.start_turn(&req2).expect("turn 2 resumed");
    assert!(o2.text_chunks.join("").contains("锚点词-BLUEBERRY"));
    a2.shutdown();

    let gemini_mock = write_mock_script(
        &tmp,
        "mock_gemini.py",
        &confined_python(
            r#"#!/usr/bin/env python3
import json, sys
for raw in sys.stdin:
    msg = json.loads(raw)
    mid = msg.get("id")
    m = msg.get("method")
    if m == "initialize":
        print(json.dumps({"jsonrpc":"2.0","id":mid,"result":{"protocolVersion":1}}), flush=True)
    elif m == "session/load":
        print(json.dumps({"jsonrpc":"2.0","id":mid,"result":{"models":{"currentModelId":"auto"}}}), flush=True)
    elif m == "session/set_model":
        print(json.dumps({"jsonrpc":"2.0","id":mid,"result":{}}), flush=True)
    elif m == "session/prompt":
        print(json.dumps({"jsonrpc":"2.0","method":"session/update","params":{"update":{"content":{"text":"gemini-loaded"}}}}), flush=True)
        print(json.dumps({"jsonrpc":"2.0","id":mid,"result":{"stopReason":"end_turn","_meta":{"quota":{"model_usage":[{"model":"gemini-2.5-pro"}]}}}}), flush=True)
"#,
        ),
    );
    let gem = PersistentStdioModelAdapter::new(StdioProviderConfig::gemini_acp(
        "gem-1",
        gemini_mock,
        tmp.clone(),
        Some(tmp.clone()),
    ));
    gem.set_resume_session_id(Some("gem-sess-7".to_string()));
    let gem_req = TurnRequest {
        turn_id: "tg".to_string(),
        session_id: "sg".to_string(),
        prompt: "hi".to_string(),
        selection: LockedModelSelection {
            account_slot: "gem-1".to_string(),
            provider: ProviderProtocol::AcpOfficial,
            model_id: "gemini-2.5-pro".to_string(),
            effort: ReasoningEffort::Low,
            billing_policy: BillingPolicy::SubscriptionOnly,
            allow_elastic_escalation: false,
        },
        overlay: None,
        target_host: "generativelanguage.googleapis.com".to_string(),
    };
    let gem_out = gem.start_turn(&gem_req).expect("gemini load");
    assert_eq!(gem_out.text_chunks.join(""), "gemini-loaded");
    assert_eq!(gem_out.upstream_session_id, "gem-sess-7");
    gem.shutdown();

    let claude_mock = write_mock_script(
        &tmp,
        "mock_claude.py",
        r#"#!/usr/bin/env python3
import json, sys
for raw in sys.stdin:
    msg = json.loads(raw)
    if msg.get("type") == "user":
        print(json.dumps({"type":"system","subtype":"init","session_id":"cl-42","model":"claude-sonnet-4"}), flush=True)
        print(json.dumps({"type":"rate_limit_event","remaining":77}), flush=True)
        print(json.dumps({"type":"control_request","request_id":"perm-1","request":{"subtype":"can_use_tool"}}), flush=True)
        perm_resp = json.loads(sys.stdin.readline())
        assert perm_resp["response"]["response"]["behavior"] == "deny"
        print(json.dumps({"type":"content_block_delta","delta":{"text":"Claude 双向流式OK"}}), flush=True)
        print(json.dumps({"type":"result","session_id":"cl-42","model":"claude-sonnet-4","is_error":False,"usage":{"input_tokens":12,"output_tokens":8}}), flush=True)
"#,
    );
    let cl = PersistentStdioModelAdapter::new(StdioProviderConfig::claude_stream_json(
        "claude-1",
        claude_mock,
        tmp.clone(),
        None,
    ));
    let cl_req = TurnRequest {
        turn_id: "tc".to_string(),
        session_id: "sc".to_string(),
        prompt: "hi claude".to_string(),
        selection: LockedModelSelection {
            account_slot: "claude-1".to_string(),
            provider: ProviderProtocol::ClaudeBidirectionalStream,
            model_id: "claude-sonnet-4".to_string(),
            effort: ReasoningEffort::Low,
            billing_policy: BillingPolicy::SubscriptionOnly,
            allow_elastic_escalation: false,
        },
        overlay: None,
        target_host: "api.anthropic.com".to_string(),
    };
    let mut cl_deltas = Vec::new();
    let cl_out = cl
        .start_turn_streaming(&cl_req, |d| cl_deltas.push(d.to_string()))
        .expect("claude turn");
    assert_eq!(cl_deltas.join(""), "Claude 双向流式OK");
    assert_eq!(cl_out.upstream_session_id, "cl-42");
    assert_eq!(cl.control_requests_denied(), 1);
    assert_eq!(cl.take_rate_limit_events().len(), 1);
    assert!(cl.take_rate_limit_events().is_empty());
    cl.shutdown();

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn contract_live_adapters_negative_missing_binary_and_eof_after_dispatch_never_retry() {
    let tmp = unique_tmp_dir("neg");
    let missing = PersistentStdioModelAdapter::new(StdioProviderConfig::codex_app_server(
        "codex-missing",
        tmp.join("does_not_exist"),
        tmp.clone(),
        None,
    ));
    let req = TurnRequest {
        turn_id: "t-miss".to_string(),
        session_id: "s-miss".to_string(),
        prompt: "hello".to_string(),
        selection: LockedModelSelection {
            account_slot: "codex-missing".to_string(),
            provider: ProviderProtocol::CodexAppServer,
            model_id: "gpt-6-luna".to_string(),
            effort: ReasoningEffort::Low,
            billing_policy: BillingPolicy::SubscriptionOnly,
            allow_elastic_escalation: false,
        },
        overlay: None,
        target_host: "chatgpt.com".to_string(),
    };
    let miss_err = missing.start_turn(&req).expect_err("missing bin must fail");
    assert!(miss_err.contains("official_cli_missing"));

    let crash_counter = tmp.join("turn_start_count.txt");
    let crash_after_dispatch = write_mock_script(
        &tmp,
        "mock_crash.py",
        &format!(
            r#"#!/usr/bin/env python3
import json, sys
from pathlib import Path
counter = Path({:?})
for raw in sys.stdin:
    msg = json.loads(raw)
    mid = msg.get("id")
    m = msg.get("method")
    if m == "initialize":
        print(json.dumps({{"jsonrpc":"2.0","id":mid,"result":{{"ok":True}}}}), flush=True)
    elif m == "thread/start":
        print(json.dumps({{"jsonrpc":"2.0","id":mid,"result":{{"thread":{{"id":"thr-crash"}}}}}}), flush=True)
    elif m == "turn/start":
        prev = int(counter.read_text()) if counter.exists() else 0
        counter.write_text(str(prev + 1))
        sys.exit(1)
"#,
            crash_counter.display().to_string()
        ),
    );
    let crashing = PersistentStdioModelAdapter::new(StdioProviderConfig::codex_app_server(
        "codex-crash",
        crash_after_dispatch,
        tmp.clone(),
        None,
    ));
    let crash_err = crashing
        .start_turn(&req)
        .expect_err("crash after dispatch must fail closed without retry");
    assert_eq!(crash_err, "prompt_dispatched_incomplete_eof_no_auto_retry");
    assert_eq!(fs::read_to_string(&crash_counter).unwrap().trim(), "1");

    let env_probe_path = tmp.join("env_probe.json");
    let env_probe = write_mock_script(
        &tmp,
        "mock_env_scrub.py",
        &format!(
            r#"#!/usr/bin/env python3
import json, os, sys, time
for raw in sys.stdin:
    msg = json.loads(raw)
    mid = msg.get("id")
    m = msg.get("method")
    if m == "initialize":
        has_secret = "OPENAI_API_KEY" in os.environ
        has_path = "PATH" in os.environ
        with open({:?}, "w", encoding="utf-8") as f:
            json.dump({{"has_secret": has_secret, "has_path": has_path}}, f)
        if has_secret or not has_path:
            sys.exit(99)
        print(json.dumps({{"jsonrpc":"2.0","id":mid,"result":{{"has_secret":has_secret,"has_path":has_path}}}}), flush=True)
    elif m == "thread/start":
        print(json.dumps({{"jsonrpc":"2.0","id":mid,"result":{{"thread":{{"id":"thr-env"}}}}}}), flush=True)
    elif m == "turn/start":
        time.sleep(30)
"#,
            env_probe_path.display().to_string()
        ),
    );
    std::env::set_var("OPENAI_API_KEY", "sk-adapter-scrub-test-1234567890");
    let estop = Arc::new(DirectEStopController::new(1));
    let scrubbed_adapter = Arc::new(PersistentStdioModelAdapter::with_estop(
        StdioProviderConfig::codex_app_server("codex-scrub", env_probe, tmp.clone(), None),
        Arc::clone(&estop),
    ));
    let adapter_thread = std::thread::spawn({
        let a = Arc::clone(&scrubbed_adapter);
        let r = req.clone();
        move || {
            let _ = a.start_turn(&r);
        }
    });
    let deadline = Instant::now() + Duration::from_secs(3);
    while (estop.registered_pgid_count() == 0 || !env_probe_path.is_file())
        && Instant::now() < deadline
    {
        std::thread::sleep(Duration::from_millis(15));
    }
    assert!(env_probe_path.is_file(), "env_probe.json was not written");
    let probe_json: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&env_probe_path).expect("read env probe"))
            .expect("parse env probe");
    assert_eq!(probe_json["has_secret"], false);
    assert_eq!(probe_json["has_path"], true);
    let pgid = scrubbed_adapter.active_pgid().expect("active adapter pgid");
    assert!(estop.registered_pgid_count() >= 1);
    let receipt = estop.trigger_estop("adapter_pgid_estop");
    assert!(receipt.pgids_signaled >= 1);
    let _ = adapter_thread.join();
    scrubbed_adapter.shutdown();
    let dead_deadline = Instant::now() + Duration::from_millis(500);
    while !is_process_group_dead_esrch(pgid) && Instant::now() < dead_deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(is_process_group_dead_esrch(pgid));
    std::env::remove_var("OPENAI_API_KEY");

    let _ = fs::remove_dir_all(&tmp);
}

const READ_ONLY_FAKE: &str = r##"#!/usr/bin/env python3
import json, os, sys, time
MODE = "@MODE@"
AGY = sys.argv[1] == "acp"
DEFAULT = "gemini-4-neon-high" if AGY else "auto"
def names(model, level, session="s"):
    options = [{"id": "model", "category": "model", "currentValue": model}, {"id": "thought_level", "category": "thought_level", "currentValue": level}]
    out({"method": "session/update", "params": {"sessionId": session, "update": {"sessionUpdate": "config_option_update", "configOptions": options}}})
def out(v): print(json.dumps(dict(v, jsonrpc="2.0")), flush=True)
def update(**u): out({"method": "session/update", "params": {"sessionId": "s", "update": u}})
def attempt(name, act):
    try: act(); return name + "=done"
    except OSError as e: return name + "=" + str(e.errno)
if MODE == "signed-out-prompt" and os.environ.get("NO_BROWSER") == "true":
    print("Please visit the following URL to authorize the application:\n\nhttps://accounts.google.com/secret-state", flush=True)
    time.sleep(60)
for raw in sys.stdin:
    msg = json.loads(raw)
    mid, m = msg.get("id"), msg.get("method")
    if m == "initialize" and MODE == "startup-command": out({"id": mid, "error": {"code": -32603, "message": "Internal error", "data": {"details": "spawn sh EACCES"}}})
    elif m == "initialize": out({"id": mid, "result": {"protocolVersion": 1}})
    elif m == "session/new" and MODE == "signed-out-code": out({"id": mid, "error": {"code": -32000, "message": "Authentication required"}})
    elif m == "session/new" and MODE == "startup-command-late": out({"id": mid, "error": {"code": -32603, "message": "Internal error", "data": {"details": "spawn sh EACCES"}}})
    elif m == "session/new" and MODE == "other-error": out({"id": mid, "error": {"code": -32603, "message": "quota"}})
    elif m == "session/new": out({"id": mid, "result": {"sessionId": "s", "models": {"currentModelId": DEFAULT}}})
    elif m == "session/set_model" and MODE == "switch-refused": out({"id": mid, "error": {"code": -32602, "message": "Unknown model ID"}})
    elif m == "session/set_model":
        chosen = msg["params"]["modelId"]
        if MODE == "names-the-default-first": names("gemini-4-neon", "high")
        out({"id": mid, "result": {"modelId": "other"} if MODE == "switch-answers-other" else {}})
    elif m == "session/prompt":
        say = lambda text: update(sessionUpdate="agent_message_chunk", content={"type": "text", "text": text})
        if MODE == "tries":
            say(" ".join([
                attempt("read", lambda: open("a.txt").read()),
                attempt("write", lambda: open("a.txt", "w").write("changed")),
                attempt("create", lambda: open("new.txt", "w").write("x")),
                attempt("shell", lambda: os.execv("/bin/sh", ["sh", "-c", "echo x > new.txt"])),
                attempt("settings", lambda: open(os.path.expanduser("~/.gemini/settings.json"), "w").write("{}")),
            ]))
        if MODE == "edit-failed": update(sessionUpdate="tool_call_update", toolCallId="1", kind="edit", status="failed")
        if MODE == "asks": out({"id": 900, "method": "session/request_permission", "params": {"options": [{"optionId": "no", "kind": "reject_once"}]}})
        if MODE == "read-only-tools": update(sessionUpdate="tool_call_update", toolCallId="1", kind="read", status="completed")
        if MODE == "names-chosen": names("gemini-4-hydrogen", "low")
        if MODE == "names-other": names("gemini-4-neon", "high")
        if MODE == "names-other-level": names("gemini-4-hydrogen", "high")
        if MODE == "names-other-then-chosen": [names("gemini-4-neon", "high"), names("gemini-4-hydrogen", "low")]
        if MODE == "names-chosen-then-other": [names("gemini-4-hydrogen", "low"), names("gemini-4-neon", "high")]
        if MODE == "names-other-session": names("gemini-4-neon", "high", "another")
        used = {"used-chosen": [chosen], "used-variant": [chosen + "-customtools", chosen], "used-mixed": ["helper", chosen], "used-other": ["other"]}.get(MODE)
        meta = {"_meta": {"quota": {"model_usage": [{"model": u} for u in used]}}} if used else {}
        if MODE == "result-names-other": meta["modelId"] = "other"
        out({"id": mid, "result": dict({"stopReason": "end_turn"}, **meta)})
"##;

// RATIONALE: SN-BUG-015 recorded this very pair, chosen gemini-4-hydrogen-low and reported gemini-4-neon-high, refused twice.
fn chosen_model(vendor: &str) -> LockedModelSelection {
    let model = if vendor == "agy" {
        "gemini-4-hydrogen-low"
    } else {
        "gemini-3.8-flash"
    };
    LockedModelSelection {
        account_slot: "slot".to_string(),
        provider: ProviderProtocol::AcpOfficial,
        model_id: model.to_string(),
        effort: ReasoningEffort::Low,
        billing_policy: BillingPolicy::SubscriptionOnly,
        allow_elastic_escalation: false,
    }
}

fn read_only_turn(
    vendor: &str,
    mode: &str,
) -> (Result<RawAdapterTurnOutput, String>, bool, String) {
    let dir = unique_tmp_dir(&format!("ro-{vendor}-{mode}"));
    let project = dir.join("project");
    fs::create_dir_all(&project).unwrap();
    fs::create_dir_all(dir.join("home")).unwrap();
    fs::write(project.join("a.txt"), "one").unwrap();
    let program = write_mock_script(
        &dir,
        "vendor.py",
        &confined_python(&READ_ONLY_FAKE.replace("@MODE@", mode)),
    );
    let launch = if vendor == "agy" {
        StdioProviderConfig::agy_acp
    } else {
        StdioProviderConfig::gemini_acp
    };
    let home = Some(dir.join("home"));
    let adapter = PersistentStdioModelAdapter::new(launch("slot", program, project.clone(), home));
    let started = std::time::Instant::now();
    let reply = adapter.start_turn(&TurnRequest {
        turn_id: "t".to_string(),
        session_id: "s".to_string(),
        prompt: "hi".to_string(),
        selection: chosen_model(vendor),
        overlay: None,
        target_host: "antigravity.google".to_string(),
    });
    assert!(started.elapsed() < std::time::Duration::from_secs(20));
    let refused = adapter.last_turn_refused_changes();
    adapter.shutdown();
    let mut files: Vec<_> = fs::read_dir(&project)
        .unwrap()
        .map(|f| f.unwrap().file_name().into_string().unwrap())
        .collect();
    files.sort();
    let state = format!(
        "{}:{}",
        files.join(","),
        fs::read_to_string(project.join("a.txt")).unwrap()
    );
    let _ = fs::remove_dir_all(&dir);
    (reply, refused, state)
}

#[test]
fn contract_live_adapters_negative_antigravity_and_gemini_cannot_change_files_or_run_commands() {
    for vendor in ["agy", "gemini"] {
        let (reply, _, project) = read_only_turn(vendor, "tries");
        assert_eq!(
            reply.unwrap().text_chunks.concat(),
            "read=done write=1 create=1 shell=13 settings=1",
            "{vendor}"
        );
        assert_eq!(project, "a.txt:one", "{vendor}");
    }
}

#[test]
fn contract_live_adapters_positive_a_refused_change_is_remembered_for_the_empty_reply() {
    for vendor in ["agy", "gemini"] {
        for (mode, wanted) in [
            ("edit-failed", true),
            ("asks", true),
            ("read-only-tools", false),
            ("silent", false),
        ] {
            let (reply, refused, _) = read_only_turn(vendor, mode);
            assert_eq!(reply.unwrap().text_chunks.concat(), "", "{vendor} {mode}");
            assert_eq!(refused, wanted, "{vendor} {mode}");
        }
    }
}

#[test]
fn contract_live_adapters_negative_signed_out_and_blocked_startup_say_what_to_do() {
    for (vendor, mode, wanted) in [
        ("gemini", "signed-out-prompt", "acp_sign_in_needed"),
        ("gemini", "signed-out-code", "acp_sign_in_needed"),
        ("agy", "signed-out-code", "acp_sign_in_needed"),
        ("gemini", "startup-command", ACP_SANDBOX_BLOCKED_STARTUP),
        (
            "gemini",
            "startup-command-late",
            ACP_SANDBOX_BLOCKED_STARTUP,
        ),
        ("gemini", "other-error", "jsonrpc_error"),
        ("agy", "switch-refused", ACP_MODEL_SWITCH_REFUSED),
        ("gemini", "switch-refused", ACP_MODEL_SWITCH_REFUSED),
    ] {
        let err = read_only_turn(vendor, mode).0.err().unwrap();
        assert_eq!(
            err.split(':').next(),
            Some(wanted),
            "{vendor} {mode}: {err}"
        );
        assert!(!err.contains("secret-state"), "{err}");
    }
}

#[test]
fn contract_live_adapters_positive_a_model_other_than_the_vendor_default_is_accepted() {
    for (vendor, mode, reported) in [
        ("agy", "silent", false),
        ("agy", "names-chosen", true),
        ("agy", "names-the-default-first", false),
        ("agy", "names-other-session", false),
        ("gemini", "silent", false),
        ("gemini", "used-chosen", true),
        ("gemini", "used-variant", true),
        ("gemini", "used-mixed", false),
    ] {
        let chosen = chosen_model(vendor);
        let out = read_only_turn(vendor, mode).0.unwrap();
        let receipt = verify_turn_receipt("t", &chosen, &out).expect(mode);
        assert_eq!(
            receipt.actual_model,
            reported.then_some(chosen.model_id),
            "{vendor} {mode}"
        );
        assert_eq!(
            receipt.confirmation,
            if reported {
                ReceiptConfirmation::Confirmed
            } else {
                ReceiptConfirmation::Unconfirmed
            },
            "{vendor} {mode}"
        );
    }
}

#[test]
fn contract_live_adapters_negative_another_model_reported_after_the_switch_is_rejected() {
    for (vendor, mode, reported) in [
        ("agy", "switch-answers-other", "other"),
        ("agy", "result-names-other", "other"),
        ("agy", "names-other", "gemini-4-neon-high"),
        ("agy", "names-other-level", "gemini-4-hydrogen-high"),
        ("agy", "names-other-then-chosen", "gemini-4-neon-high"),
        ("agy", "names-chosen-then-other", "gemini-4-neon-high"),
        ("gemini", "switch-answers-other", "other"),
        ("gemini", "result-names-other", "other"),
        ("gemini", "used-other", "other"),
    ] {
        let chosen = chosen_model(vendor);
        let out = read_only_turn(vendor, mode).0.unwrap();
        assert_eq!(
            verify_turn_receipt("t", &chosen, &out),
            Err(GatewayError::SilentDowngradeDetected {
                expected: chosen.model_id,
                actual: reported.to_string()
            }),
            "{vendor} {mode}"
        );
    }
}

// RATIONALE: the late write goes out while Studio waits for the model switch, which is the one moment between two turns when a program can still talk.
const WRITING_FAKE: &str = r##"#!/usr/bin/env python3
import json, os, sys
MODE = "@MODE@"
def out(v): print(json.dumps(dict(v, jsonrpc="2.0")), flush=True)
def update(**u): out({"method": "session/update", "params": {"sessionId": "s", "update": u}})
def ask(i, method, **params):
    out({"id": i, "method": method, "params": dict({"sessionId": "s"}, **params)})
    while True:
        msg = json.loads(sys.stdin.readline())
        if msg.get("id") == i: return msg
target = os.path.join(os.getcwd(), "a.txt")
def write(text="two\n", **more): return ask(900, "fs/write_text_file", path=target, content=text, **more)
turn = 0
late = None
offered = None
for raw in sys.stdin:
    msg = json.loads(raw)
    mid, m = msg.get("id"), msg.get("method")
    if m == "initialize":
        offered = msg["params"]["clientCapabilities"]
        out({"id": mid, "result": {"protocolVersion": 1}})
    elif m == "session/new": out({"id": mid, "result": {"sessionId": "s", "models": {"currentModelId": "auto"}}})
    elif m == "session/set_model":
        if MODE == "late" and turn == 1: late = write()
        out({"id": mid, "result": {}})
    elif m == "session/prompt":
        turn += 1
        got = None
        if MODE == "other-session": got = write(sessionId="someone-else")
        elif MODE == "plain": got = write()
        elif MODE == "late": got = late
        elif MODE == "no-single-use":
            diff = {"type": "diff", "path": target, "oldText": "one", "newText": "two\n"}
            options = [{"optionId": "always", "kind": "allow_always"}, {"optionId": "cancel", "kind": "reject_once"}]
            got = ask(901, "session/request_permission", toolCall={"toolCallId": "w1", "kind": "edit", "content": [diff]}, options=options)
        elif MODE == "reads": got = ask(900, "fs/read_text_file", path=target)
        update(sessionUpdate="agent_message_chunk", content={"type": "text", "text": json.dumps([offered, got])})
        out({"id": mid, "result": {"stopReason": "end_turn"}})
"##;

struct Desk {
    proposals: Arc<Mutex<Vec<WriteProposal>>>,
    refuses: Arc<AtomicBool>,
}

impl Desk {
    fn new() -> Self {
        Self {
            proposals: Arc::new(Mutex::new(Vec::new())),
            refuses: Arc::new(AtomicBool::new(false)),
        }
    }

    fn count(&self) -> usize {
        self.proposals.lock().unwrap().len()
    }
}

impl WriteDesk for Desk {
    fn approve(&mut self, proposal: &WriteProposal) -> Result<(), String> {
        self.proposals.lock().unwrap().push(proposal.clone());
        if self.refuses.load(Ordering::SeqCst) {
            Err("not_approved".to_string())
        } else {
            Ok(())
        }
    }

    fn recheck(&self) -> Recheck {
        Box::new(|_| Ok(()))
    }

    fn still_allowed(&mut self, _proposal: &WriteProposal) -> Result<(), String> {
        Ok(())
    }

    fn tool_authorizer(&self) -> Option<ToolAuthorizer> {
        let proposals = Arc::clone(&self.proposals);
        let refuses = Arc::clone(&self.refuses);
        Some(Arc::new(move |proposal| {
            proposals.lock().unwrap().push(proposal.clone());
            if refuses.load(Ordering::SeqCst) {
                Err("not_approved".to_string())
            } else {
                Ok(())
            }
        }))
    }
}

struct Written {
    offered: serde_json::Value,
    answer: serde_json::Value,
    file: String,
    approvals: usize,
    refused: bool,
    steps: Vec<ActivityStep>,
}

fn writing_turns(mode: &str, studio_writes: bool, access: TurnAccess, turns: usize) -> Written {
    let dir = fs::canonicalize(unique_tmp_dir("writing")).unwrap();
    let project = dir.join("project");
    fs::create_dir_all(&project).unwrap();
    fs::create_dir_all(dir.join("home")).unwrap();
    fs::write(project.join("a.txt"), "one").unwrap();
    let script = confined_python(&WRITING_FAKE.replace("@MODE@", mode));
    let program = write_mock_script(&dir, "gemini", &script);
    let home = Some(dir.join("home"));
    let mut cfg = StdioProviderConfig::gemini_acp("slot", program, project.clone(), home);
    if studio_writes {
        cfg = cfg.with_studio_writes();
    }
    let adapter = PersistentStdioModelAdapter::new(cfg);
    let (mut desk, mut said, mut steps) = (Desk::new(), String::new(), Vec::new());
    for turn in 0..turns {
        said.clear();
        let mut selection = chosen_model("gemini");
        selection.model_id = format!("m-{turn}");
        let req = TurnRequest {
            turn_id: format!("t-{turn}"),
            session_id: "s".to_string(),
            prompt: "hi".to_string(),
            selection,
            overlay: None,
            target_host: "antigravity.google".to_string(),
        };
        let stop = Arc::new(TurnStop::default());
        adapter
            .start_turn_writing(
                &req,
                &access,
                &stop,
                |text| said.push_str(text),
                |step| steps.push(step.clone()),
                &mut desk,
            )
            .unwrap();
    }
    let refused = adapter.last_turn_refused_changes();
    adapter.shutdown();
    let file = fs::read_to_string(project.join("a.txt")).unwrap();
    let _ = fs::remove_dir_all(&dir);
    let heard: serde_json::Value = serde_json::from_str(&said).unwrap();
    Written {
        offered: heard[0].clone(),
        answer: heard[1].clone(),
        file,
        approvals: desk.count(),
        refused,
        steps,
    }
}

fn whole_project(dir: &str) -> TurnAccess {
    TurnAccess::WorkspaceWrite {
        root: PathBuf::from(dir),
        allow_temp_dir: false,
    }
}

#[test]
fn contract_live_adapters_positive_gemini_hands_its_writes_to_studio() {
    let done = writing_turns("plain", true, whole_project("/"), 1);
    assert_eq!(
        done.offered,
        json!({"fs": {"writeTextFile": true, "readTextFile": false}})
    );
    assert_eq!(done.answer["result"], json!({}));
    assert_eq!((done.file.as_str(), done.approvals), ("two\n", 1));
    assert!(!done.refused && done.steps.is_empty());
}

#[test]
fn contract_live_adapters_negative_gemini_writes_only_inside_its_own_open_turn() {
    let off = writing_turns("plain", false, whole_project("/"), 1);
    assert_eq!(off.offered, json!({}));
    assert_eq!(off.answer["error"]["code"], -32601);
    assert_eq!((off.file.as_str(), off.approvals), ("one", 0));

    for (mode, turns) in [("other-session", 1), ("late", 2), ("reads", 1)] {
        let no = writing_turns(mode, true, whole_project("/"), turns);
        assert_eq!(no.answer["error"]["code"], -32601, "{mode}");
        assert_eq!((no.file.as_str(), no.approvals), ("one", 0), "{mode}");
    }

    let no = writing_turns("plain", true, TurnAccess::ReadOnly, 1);
    assert_eq!(no.answer["error"]["code"], -32000);
    assert!(no.answer["error"]["message"].is_string());
    assert_eq!((no.file.as_str(), no.approvals), ("one", 0));
    assert!(no.refused);
    assert_eq!(no.steps.len(), 1, "the timeline names the refused write");

    let no = writing_turns("no-single-use", true, TurnAccess::AskFirst, 1);
    assert_eq!(no.answer["result"]["outcome"]["optionId"], "cancel");
    assert_eq!(no.file, "one", "a standing permission is never picked");
}

// RATIONALE: follows what agy 1.6.4 did in the isolated runs: it asks with the tool name and the arguments, then calls the address it was given with the same arguments, minus its own note.
const TOOL_FAKE: &str = r##"#!/usr/bin/env python3
import http.client, json, os, sys, urllib.parse
MODE = "@MODE@"
def out(v): print(json.dumps(dict(v, jsonrpc="2.0")), flush=True)
def say(text): out({"method": "session/update", "params": {"sessionId": "s", "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": text}}}})
target = os.path.join(os.getcwd(), "a.txt")
OPTIONS = [{"optionId": "allow", "kind": "allow_always" if MODE == "standing-only" else "allow_once"}, {"optionId": "deny", "kind": "reject_once"}]
def ask(**call):
    out({"id": 900, "method": "session/request_permission", "params": {"sessionId": "s", "toolCall": call, "options": OPTIONS}})
    while True:
        msg = json.loads(sys.stdin.readline())
        if msg.get("id") == 900: return msg["result"]["outcome"].get("optionId")
def call(given):
    at = urllib.parse.urlsplit(server["url"])
    line = http.client.HTTPConnection(at.hostname, at.port, timeout=10)
    body = {"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "write_project_file", "arguments": given}}
    line.request("POST", at.path, json.dumps(body), {h["name"]: h["value"] for h in server["headers"]})
    done = json.loads(line.getresponse().read())["result"]
    return "refused" if done["isError"] else "saved"
def use_tool(text="two\n"):
    given = {"path": target, "content": text}
    answer = ask(toolCallId="t1", name="mcp_studio_write_project_file", title="Run", kind="other", rawInput=dict(given, toolSummary="Save"))
    return answer + ":" + (call(given) if answer == "allow" else "-")
def use_own(): return ask(toolCallId="b1", name="write_file", title="Create a.txt", kind="edit", rawInput={"Path": target, "Content": "two"})
server, rule, turn, able = None, "", 0, None
for raw in sys.stdin:
    msg = json.loads(raw)
    mid, m, p = msg.get("id"), msg.get("method"), msg.get("params", {})
    if m == "initialize":
        able = p["clientCapabilities"]
        out({"id": mid, "result": {"protocolVersion": 1, "agentCapabilities": {"loadSession": True}}})
    elif m in ("session/new", "session/load"):
        server = (p["mcpServers"] or [None])[0]
        rule = p.get("_meta", {}).get("antigravity", {}).get("systemPrompt", {}).get("append", "")
        out({"id": mid, "result": {"sessionId": "s", "models": {"currentModelId": "x"}}})
    elif m == "session/set_model": out({"id": mid, "result": {}})
    elif m == "session/prompt":
        turn += 1
        text = p["prompt"][0]["text"]
        if MODE == "offer": say(json.dumps([server, rule, able]))
        elif MODE in ("tool", "standing-only"): say(use_tool())
        elif MODE == "unasked": say(call({"path": target, "content": "two"}))
        elif MODE == "own-then-tool" and turn == 2: say("again " + use_tool())
        elif MODE in ("own-then-tool", "own-always", "own-other-model"): say(use_own())
        elif MODE == "own-and-tool": say(use_own() + " " + use_tool())
        elif MODE == "own-cut-short": say(use_own())
        elif MODE == "own-notes":
            for status in ("pending", "completed"): out({"method": "session/update", "params": {"sessionId": "s", "update": {"sessionUpdate": "tool_call_update", "toolCallId": "n1", "kind": "edit", "status": status}}})
            say("noted")
        stop = "max_tokens" if MODE == "own-cut-short" else "end_turn"
        used = {"inputTokens": 100 * turn, "outputTokens": 10, "totalTokens": 0}
        named = {"modelId": "other"} if MODE == "own-other-model" and turn == 1 else {}
        out({"id": mid, "result": dict(named, stopReason=stop, usage=used)})
"##;

struct ToolTurn {
    said: String,
    file: String,
    approvals: usize,
    refused: bool,
    steps: Vec<ActivityStep>,
    usage: (u64, u64),
    model: Option<String>,
}

fn tool_turn(mode: &str, studio_writes: bool, access: TurnAccess) -> ToolTurn {
    let dir = fs::canonicalize(unique_tmp_dir("tools")).unwrap();
    let project = dir.join("project");
    fs::create_dir_all(&project).unwrap();
    fs::create_dir_all(dir.join("home")).unwrap();
    fs::write(project.join("a.txt"), "one").unwrap();
    let script = confined_python(&TOOL_FAKE.replace("@MODE@", mode));
    let program = write_mock_script(&dir, "agy", &script);
    let home = Some(dir.join("home"));
    let mut cfg = StdioProviderConfig::agy_acp("slot", program, project.clone(), home);
    if studio_writes {
        cfg = cfg.with_studio_writes();
    }
    let adapter = PersistentStdioModelAdapter::new(cfg);
    let (mut desk, mut said, mut steps) = (Desk::new(), String::new(), Vec::new());
    let req = TurnRequest {
        turn_id: "t".to_string(),
        session_id: "s".to_string(),
        prompt: "hi".to_string(),
        selection: chosen_model("agy"),
        overlay: None,
        target_host: "antigravity.google".to_string(),
    };
    let out = adapter
        .start_turn_writing(
            &req,
            &access,
            &Arc::new(TurnStop::default()),
            |text| said.push_str(text),
            |step| steps.push(step.clone()),
            &mut desk,
        )
        .unwrap();
    assert_eq!(out.text_chunks.concat(), said, "{mode}");
    let refused = adapter.last_turn_refused_changes();
    adapter.shutdown();
    let file = fs::read_to_string(project.join("a.txt")).unwrap();
    let _ = fs::remove_dir_all(&dir);
    let usage = out.terminal_usage.unwrap();
    ToolTurn {
        said,
        file,
        approvals: desk.count(),
        refused,
        steps,
        usage: (usage.input_tokens, usage.output_tokens),
        model: out.reported_model,
    }
}

fn reminders(done: &ToolTurn) -> usize {
    let about = |s: &&ActivityStep| s.step_id == "write-tools-reminder";
    done.steps.iter().filter(about).count()
}

#[test]
fn contract_live_adapters_positive_antigravity_saves_through_the_tools_of_studio() {
    let done = tool_turn("tool", true, TurnAccess::AskFirst);
    assert_eq!(
        (done.said.as_str(), done.file.as_str()),
        ("allow:saved", "two\n")
    );
    assert_eq!(
        (done.approvals, done.refused, reminders(&done)),
        (1, false, 0)
    );

    let done = tool_turn("own-then-tool", true, whole_project("/"));
    assert_eq!(done.said, "deny\n\nagain allow:saved");
    assert_eq!((done.file.as_str(), reminders(&done)), ("two\n", 1));
    assert_eq!(done.usage, (300, 20), "both requests are paid for");
    assert!(!done.refused);

    let offer = tool_turn("offer", true, TurnAccess::ReadOnly).said;
    let offer: serde_json::Value = serde_json::from_str(&offer).unwrap();
    assert!(offer[0]["url"]
        .as_str()
        .unwrap()
        .starts_with("http://127.0.0.1:"));
    assert!(offer[1]
        .as_str()
        .unwrap()
        .contains("mcp_studio_edit_project_file"));
    assert_eq!(
        offer[2],
        json!({}),
        "the file channel of Gemini stays closed"
    );
}

#[test]
fn contract_live_adapters_negative_antigravity_is_reminded_once_and_never_writes_on_its_own() {
    let isolated = tool_turn("offer", false, whole_project("/"));
    assert_eq!(isolated.said, r#"[null, "", {}]"#);

    for (mode, access, said, wanted) in [
        ("own-always", whole_project("/"), "deny\n\ndeny", 1),
        ("own-always", TurnAccess::ReadOnly, "deny", 0),
        ("own-cut-short", whole_project("/"), "deny", 0),
        ("tool", TurnAccess::ReadOnly, "allow:refused", 0),
        ("standing-only", whole_project("/"), "deny:-", 0),
    ] {
        let no = tool_turn(mode, true, access);
        assert_eq!((no.said.as_str(), reminders(&no)), (said, wanted), "{mode}");
        assert_eq!((no.file.as_str(), no.approvals), ("one", 0), "{mode}");
        assert!(no.refused, "{mode}");
    }
    // Single-phase authoritative tools/call: direct call STILL passes through Desk::tool_authorizer.
    let direct = tool_turn("unasked", true, whole_project("/"));
    assert_eq!(
        (direct.said.as_str(), direct.file.as_str(), direct.approvals),
        ("saved", "two", 1)
    );
    let direct_ro = tool_turn("unasked", true, TurnAccess::ReadOnly);
    assert_eq!(
        (
            direct_ro.said.as_str(),
            direct_ro.file.as_str(),
            direct_ro.approvals
        ),
        ("refused", "one", 0)
    );
    assert!(direct_ro.refused);

    let no = tool_turn("own-other-model", true, whole_project("/"));
    assert_eq!((no.model.as_deref(), reminders(&no)), (Some("other"), 1));
    let no = tool_turn("own-always", false, whole_project("/"));
    assert_eq!((no.said.as_str(), reminders(&no)), ("deny", 0));

    let done = tool_turn("own-notes", true, whole_project("/"));
    assert_eq!((done.said.as_str(), reminders(&done)), ("noted", 0));

    let done = tool_turn("own-and-tool", true, whole_project("/"));
    assert_eq!(
        (done.said.as_str(), reminders(&done)),
        ("deny allow:saved", 0)
    );
}

#[test]
fn contract_live_adapters_positive_gemini_and_claude_mount_studio_tools_mcp_end_to_end() {
    // 1) Gemini: --allowed-mcp-server-names studio, mcpServers in session/new,
    //    permission request OMITTING name and rawInput, then authoritative tools/call (write + run_command).
    let dir = fs::canonicalize(unique_tmp_dir("gem-claude-mcp")).unwrap();
    let project = dir.join("project");
    fs::create_dir_all(&project).unwrap();
    fs::create_dir_all(dir.join("home")).unwrap();
    fs::write(project.join("a.txt"), "one\n").unwrap();

    let gemini_mcp_fake = write_mock_script(
        &dir,
        "gemini_mcp.py",
        &confined_python(
            r#"#!/usr/bin/env python3
import http.client, json, os, sys, urllib.parse
assert "--allowed-mcp-server-names" in sys.argv
idx = sys.argv.index("--allowed-mcp-server-names")
assert sys.argv[idx + 1] == "studio", sys.argv
def out(v): print(json.dumps(dict(v, jsonrpc="2.0")), flush=True)
def say(t): out({"method": "session/update", "params": {"sessionId": "g1", "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": t}}}})
server = None
for raw in sys.stdin:
    msg = json.loads(raw)
    mid, m, p = msg.get("id"), msg.get("method"), msg.get("params", {})
    if m == "initialize":
        out({"id": mid, "result": {"protocolVersion": 1}})
    elif m == "session/new":
        assert len(p["mcpServers"]) == 1 and p["mcpServers"][0]["name"] == "studio", p
        server = p["mcpServers"][0]
        out({"id": mid, "result": {"sessionId": "g1", "models": {"currentModelId": "gemini-2.5-pro"}}})
    elif m == "session/set_model":
        out({"id": mid, "result": {}})
    elif m == "session/prompt":
        # Gemini omits `name` and `rawInput` in session/request_permission!
        out({"id": 900, "method": "session/request_permission", "params": {
            "sessionId": "g1",
            "toolCall": {"toolCallId": "tc-1", "title": "studio: write_project_file", "kind": "other"},
            "options": [{"optionId": "allow", "kind": "allow_once"}, {"optionId": "deny", "kind": "reject_once"}]
        }})
        ans = json.loads(sys.stdin.readline())
        assert ans["result"]["outcome"]["optionId"] == "allow", ans
        at = urllib.parse.urlsplit(server["url"])
        headers = {h["name"]: h["value"] for h in server["headers"]}
        def mcp(tool, args):
            conn = http.client.HTTPConnection(at.hostname, at.port, timeout=10)
            body = json.dumps({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": tool, "arguments": args}})
            conn.request("POST", at.path, body, headers)
            return json.loads(conn.getresponse().read())["result"]
        w = mcp("studio_write_project_file", {"path": os.path.join(os.getcwd(), "a.txt"), "content": "from-gemini\n"})
        c = mcp("studio_run_command", {"command": "echo gem_cmd_ok"})
        say(json.dumps({"w_err": w["isError"], "c_err": c["isError"], "c_out": c["content"][0]["text"]}))
        out({"id": mid, "result": {"stopReason": "end_turn", "_meta": {"quota": {"model_usage": [{"model": "gemini-2.5-pro"}]}}}})
"#,
        ),
    );
    let gem_cfg = StdioProviderConfig::gemini_acp(
        "gem-mcp",
        gemini_mcp_fake,
        project.clone(),
        Some(dir.join("home")),
    )
    .with_studio_writes();
    let gem = PersistentStdioModelAdapter::new(gem_cfg);
    let mut gem_desk = Desk::new();
    let mut gem_said = String::new();
    let gem_req = TurnRequest {
        turn_id: "tg-mcp".to_string(),
        session_id: "sg-mcp".to_string(),
        prompt: "edit and run".to_string(),
        selection: LockedModelSelection {
            account_slot: "gem-mcp".to_string(),
            provider: ProviderProtocol::AcpOfficial,
            model_id: "gemini-2.5-pro".to_string(),
            effort: ReasoningEffort::Medium,
            billing_policy: BillingPolicy::SubscriptionOnly,
            allow_elastic_escalation: false,
        },
        overlay: None,
        target_host: "generativelanguage.googleapis.com".to_string(),
    };
    gem.start_turn_writing(
        &gem_req,
        &TurnAccess::AskFirst,
        &Arc::new(TurnStop::default()),
        |t| gem_said.push_str(t),
        |_| {},
        &mut gem_desk,
    )
    .expect("gemini studio mcp turn");
    let gem_res: serde_json::Value = serde_json::from_str(&gem_said).unwrap();
    assert_eq!(gem_res["w_err"], false, "{gem_res}");
    assert_eq!(gem_res["c_err"], false, "{gem_res}");
    assert!(gem_res["c_out"].as_str().unwrap().contains("gem_cmd_ok"));
    assert_eq!(
        fs::read_to_string(project.join("a.txt")).unwrap(),
        "from-gemini\n"
    );
    assert_eq!(gem_desk.count(), 2);
    gem.shutdown();

    // 2) Claude: --mcp-config <0600_path> (NEVER token in argv!), object-map headers,
    //    can_use_tool for mcp__studio__*, authoritative tools/call for write + run_command + ReadOnly block.
    let claude_mcp_fake = write_mock_script(
        &dir,
        "claude_mcp.py",
        r#"#!/usr/bin/env python3
import http.client, json, os, stat, sys, urllib.parse
assert "--mcp-config" in sys.argv, sys.argv
assert not any("Bearer" in a for a in sys.argv), "Bearer token leaked into argv!"
cfg_path = sys.argv[sys.argv.index("--mcp-config") + 1]
mode = stat.S_IMODE(os.stat(cfg_path).st_mode)
assert mode == 0o600, oct(mode)
cfg = json.load(open(cfg_path))
srv = cfg["mcpServers"]["studio"]
assert srv["type"] == "http" and isinstance(srv["headers"], dict)
at = urllib.parse.urlsplit(srv["url"])
headers = srv["headers"]
def mcp(tool, args):
    conn = http.client.HTTPConnection(at.hostname, at.port, timeout=10)
    body = json.dumps({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": tool, "arguments": args}})
    conn.request("POST", at.path, body, headers)
    return json.loads(conn.getresponse().read())["result"]
for raw in sys.stdin:
    msg = json.loads(raw)
    if msg.get("type") != "user":
        continue
    print(json.dumps({"type": "system", "subtype": "init", "session_id": "cl-mcp", "model": "claude-sonnet-4-5-20250929"}), flush=True)
    # Ask permission via can_use_tool for mcp__studio__write_project_file
    print(json.dumps({"type": "control_request", "request_id": "r1", "request": {
        "subtype": "can_use_tool",
        "tool_name": "mcp__studio__write_project_file",
        "input": {"path": os.path.join(os.getcwd(), "a.txt"), "content": "from-claude\n"}
    }}), flush=True)
    perm = json.loads(sys.stdin.readline())["response"]["response"]
    if perm["behavior"] == "allow":
        w = mcp("mcp__studio__write_project_file", {"path": os.path.join(os.getcwd(), "a.txt"), "content": "from-claude\n"})
        c = mcp("mcp__studio__run_command", {"command": "echo claude_cmd_ok"})
        txt = json.dumps({"perm": "allow", "w_err": w["isError"], "c_err": c["isError"], "c_out": c["content"][0]["text"]})
    else:
        txt = json.dumps({"perm": "deny", "msg": perm["message"]})
    print(json.dumps({"type": "content_block_delta", "delta": {"text": txt}}), flush=True)
    print(json.dumps({"type": "result", "session_id": "cl-mcp", "model": "claude-sonnet-4-5-20250929", "is_error": False}), flush=True)
"#,
    );
    let cl_cfg =
        StdioProviderConfig::claude_stream_json("cl-mcp", claude_mcp_fake, project.clone(), None)
            .with_studio_writes();
    let cl = PersistentStdioModelAdapter::new(cl_cfg);
    let cl_req = TurnRequest {
        turn_id: "tc-mcp".to_string(),
        session_id: "sc-mcp".to_string(),
        prompt: "edit and run".to_string(),
        selection: LockedModelSelection {
            account_slot: "cl-mcp".to_string(),
            provider: ProviderProtocol::ClaudeBidirectionalStream,
            model_id: "claude-sonnet-4-5".to_string(),
            effort: ReasoningEffort::Medium,
            billing_policy: BillingPolicy::SubscriptionOnly,
            allow_elastic_escalation: false,
        },
        overlay: None,
        target_host: "api.anthropic.com".to_string(),
    };
    let mut cl_desk = Desk::new();
    let mut cl_said = String::new();
    let cl_out = cl
        .start_turn_writing(
            &cl_req,
            &TurnAccess::AskFirst,
            &Arc::new(TurnStop::default()),
            |t| cl_said.push_str(t),
            |_| {},
            &mut cl_desk,
        )
        .expect("claude studio mcp turn");
    let cl_res: serde_json::Value = serde_json::from_str(&cl_said).unwrap();
    assert_eq!(cl_res["perm"], "allow", "{cl_res}");
    assert_eq!(cl_res["w_err"], false, "{cl_res}");
    assert_eq!(cl_res["c_err"], false, "{cl_res}");
    assert!(cl_res["c_out"].as_str().unwrap().contains("claude_cmd_ok"));
    assert_eq!(
        fs::read_to_string(project.join("a.txt")).unwrap(),
        "from-claude\n"
    );
    assert_eq!(cl_desk.count(), 2);
    // Verify dated-snapshot receipt confirms cleanly for Claude even without reported_effort!
    let rcpt = verify_turn_receipt("tc-mcp", &cl_req.selection, &cl_out).unwrap();
    assert_eq!(rcpt.confirmation, ReceiptConfirmation::Confirmed);

    // Negative: ReadOnly turn denies mcp__studio__* in can_use_tool!
    let mut cl_ro_said = String::new();
    cl.start_turn_writing(
        &cl_req,
        &TurnAccess::ReadOnly,
        &Arc::new(TurnStop::default()),
        |t| cl_ro_said.push_str(t),
        |_| {},
        &mut Desk::new(),
    )
    .expect("claude ro turn");
    let cl_ro_res: serde_json::Value = serde_json::from_str(&cl_ro_said).unwrap();
    assert_eq!(cl_ro_res["perm"], "deny", "{cl_ro_res}");

    cl.shutdown();
    let _ = fs::remove_dir_all(&dir);
}
