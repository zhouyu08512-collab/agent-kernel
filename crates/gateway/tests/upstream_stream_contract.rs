use serde_json::{json, Value};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};
use studio_gateway::activity_timeline::{
    ActivityKind, ActivityStatus, ActivityStep, ActivityTracker,
};
use studio_gateway::live_adapters::{
    PersistentStdioModelAdapter, StdioProviderConfig, TurnAccess, TurnImage, WriteProposal,
    CLAUDE_EXITED_SILENTLY, UPSTREAM_REFUSES_IMAGES, UPSTREAM_SESSION_UNAVAILABLE,
};
use studio_gateway::model_gateway::{
    verify_turn_receipt, GatewayError, RawAdapterTurnOutput, TurnRequest,
};
use studio_seams::{BillingPolicy, LockedModelSelection, ProviderProtocol, ReasoningEffort};

fn unique_tmp_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let dir = PathBuf::from(format!("/tmp/sn-up-{tag}-{}-{nanos}", std::process::id()));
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

fn turn(slot: &str, provider: ProviderProtocol, model: &str, prompt: &str) -> TurnRequest {
    TurnRequest {
        turn_id: format!("t-{prompt}"),
        session_id: "s".to_string(),
        prompt: prompt.to_string(),
        selection: LockedModelSelection {
            account_slot: slot.to_string(),
            provider,
            model_id: model.to_string(),
            effort: ReasoningEffort::Low,
            billing_policy: BillingPolicy::SubscriptionOnly,
            allow_elastic_escalation: false,
        },
        overlay: None,
        target_host: "chatgpt.com".to_string(),
    }
}

const CODEX_MOCK: &str = r#"#!/usr/bin/env python3
import json, sys
n = 0
def out(o): print(json.dumps(o), flush=True)
def note(m, p): out({"jsonrpc":"2.0","method":m,"params":p})
for raw in sys.stdin:
    msg = json.loads(raw)
    mid, m, p = msg.get("id"), msg.get("method"), msg.get("params", {})
    if m == "initialize":
        out({"jsonrpc":"2.0","id":mid,"result":{"ok":True}})
    elif m == "thread/start":
        n += 1
        out({"jsonrpc":"2.0","id":mid,"result":{"thread":{"id":f"up-{n}"}}})
    elif m == "thread/resume":
        out({"jsonrpc":"2.0","id":mid,"result":{"thread":{"id":p["threadId"]}}})
    elif m == "turn/start":
        tid, text = p["threadId"], p["input"][0]["text"]
        out({"jsonrpc":"2.0","id":mid,"result":{"turn":{"id":"turn-1","status":"inProgress"}}})
        base = {"threadId":tid,"turnId":"turn-1"}
        if text == "fail":
            note("error", {**base,"willRetry":True,"error":{"message":"stream disconnected, retrying"}})
            note("error", {**base,"willRetry":False,"error":{"message":"usage limit reached"}})
            note("turn/completed", {**base,"turn":{"id":"turn-1","status":"failed","error":{"message":"usage limit reached"}}})
            continue
        if text == "silent-fail":
            note("turn/completed", {**base,"turn":{"id":"turn-1","status":"failed","error":{"message":"context too large"}}})
            continue
        if text == "retry":
            note("error", {**base,"willRetry":True,"error":{"message":"stream disconnected, retrying"}})
        if text == "two-parts":
            for item, part in (("m1", "先看"), ("m1", "文件。"), ("m2", "teal")):
                note("item/agentMessage/delta", {**base,"itemId":item,"delta":part})
        else:
            note("item/agentMessage/delta", {**base,"itemId":"m1","delta":f"on {tid}"})
        note("turn/completed", {**base,"turn":{"id":"turn-1","status":"completed","error":None}})
"#;

#[test]
fn contract_upstream_session_positive_each_studio_thread_keeps_its_own_context() {
    let tmp = unique_tmp_dir("scope");
    let mock = write_mock_script(&tmp, "codex.py", CODEX_MOCK);
    let a = PersistentStdioModelAdapter::new(StdioProviderConfig::codex_app_server(
        "c1",
        mock,
        tmp.clone(),
        None,
    ));
    let codex = ProviderProtocol::CodexAppServer;
    a.set_resume_session_id(None);
    let first = a.start_turn_streaming(&turn("c1", codex, "m", "a"), |_| {});
    let sid_a = first.expect("thread A").upstream_session_id;

    a.set_resume_session_id(None);
    let other = a.start_turn_streaming(&turn("c1", codex, "m", "b"), |_| {});
    let sid_b = other.expect("thread B").upstream_session_id;
    assert_ne!(sid_a, sid_b, "a new Studio thread must not inherit context");

    a.set_resume_session_id(Some(sid_a.clone()));
    let back = a.start_turn_streaming(&turn("c1", codex, "m", "a2"), |_| {});
    assert_eq!(back.expect("back to A").upstream_session_id, sid_a);
    a.shutdown();
    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn contract_upstream_stream_positive_separate_codex_messages_stay_separate() {
    let tmp = unique_tmp_dir("parts");
    let mock = write_mock_script(&tmp, "codex.py", CODEX_MOCK);
    let a = PersistentStdioModelAdapter::new(StdioProviderConfig::codex_app_server(
        "c1",
        mock,
        tmp.clone(),
        None,
    ));
    let req = turn("c1", ProviderProtocol::CodexAppServer, "m", "two-parts");
    let mut streamed = String::new();
    let raw = a
        .start_turn_streaming(&req, |d| streamed.push_str(d))
        .expect("transport ok");
    assert_eq!(streamed, "先看文件。\n\nteal");
    assert_eq!(raw.text_chunks.concat(), streamed);
    a.shutdown();
    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn contract_upstream_stream_negative_failed_codex_turn_keeps_its_reason_and_never_passes() {
    let tmp = unique_tmp_dir("fail");
    let mock = write_mock_script(&tmp, "codex.py", CODEX_MOCK);
    let a = PersistentStdioModelAdapter::new(StdioProviderConfig::codex_app_server(
        "c1",
        mock,
        tmp.clone(),
        None,
    ));
    let codex = ProviderProtocol::CodexAppServer;
    for (prompt, expected) in [
        ("silent-fail", "context too large"),
        ("fail", "usage limit reached"),
    ] {
        let req = turn("c1", codex, "m", prompt);
        let raw = a.start_turn_streaming(&req, |_| {}).expect("transport ok");
        match verify_turn_receipt("t", &req.selection, &raw) {
            Err(GatewayError::TerminalPollutionRejected { reason, .. }) => {
                assert_eq!(reason, expected);
            }
            other => panic!("failed turn accepted as success: {other:?}"),
        }
    }
    let retry_req = turn("c1", codex, "m", "retry");
    let raw = a
        .start_turn_streaming(&retry_req, |_| {})
        .expect("transport ok");
    verify_turn_receipt("t", &retry_req.selection, &raw).expect("a retried error is not terminal");
    a.shutdown();
    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn contract_upstream_stream_negative_acp_thoughts_never_leak_into_the_answer() {
    let tmp = unique_tmp_dir("acp");
    let acp = write_mock_script(
        &tmp,
        "acp.py",
        &confined_python(
            r#"#!/usr/bin/env python3
import json, sys
def out(o): print(json.dumps(o), flush=True)
def upd(u): out({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s1","update":u}})
for raw in sys.stdin:
    msg = json.loads(raw)
    mid, m = msg.get("id"), msg.get("method")
    if m == "initialize":
        out({"jsonrpc":"2.0","id":mid,"result":{"protocolVersion":1}})
    elif m == "session/new":
        out({"jsonrpc":"2.0","id":mid,"result":{"sessionId":"s1","models":{"currentModelId":"gemini-4-neon-high"}}})
    elif m == "session/set_model":
        out({"jsonrpc":"2.0","id":mid,"result":{}})
    elif m == "session/prompt":
        upd({"sessionUpdate":"agent_thought_chunk","content":{"type":"text","text":"PRIVATE THOUGHT"}})
        upd({"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"answer"}})
        out({"jsonrpc":"2.0","id":mid,"result":{"stopReason":"end_turn"}})
"#,
        ),
    );
    let g = PersistentStdioModelAdapter::new(StdioProviderConfig::agy_acp(
        "g1",
        acp,
        tmp.clone(),
        Some(tmp.clone()),
    ));
    let mut streamed = String::new();
    let raw = g
        .start_turn_streaming(&turn("g1", ProviderProtocol::AcpOfficial, "m", "hi"), |d| {
            streamed.push_str(d)
        })
        .expect("acp turn");
    assert_eq!(streamed, "answer");
    assert_eq!(raw.text_chunks.join(""), "answer");
    g.shutdown();
    let _ = fs::remove_dir_all(&tmp);
}

fn replay(protocol: ProviderProtocol, frames: &[(u64, Value)]) -> Vec<ActivityStep> {
    let mut tracker = ActivityTracker::new(protocol);
    for (at, frame) in frames {
        tracker.observe(frame, *at);
    }
    let end = frames.last().map_or(0, |(at, _)| *at);
    tracker.finish(end, true);
    tracker.steps().to_vec()
}

#[test]
fn contract_activity_timeline_positive_parses_official_codex_acp_and_claude_events() {
    let item = |method: &str, item: Value| json!({"method": method, "params": {"item": item}});
    let codex = replay(
        ProviderProtocol::CodexAppServer,
        &[
            (
                1_000,
                item(
                    "item/started",
                    json!({"type":"reasoning","id":"r1","summary":[]}),
                ),
            ),
            (
                4_500,
                item(
                    "item/completed",
                    json!({"type":"reasoning","id":"r1","summary":["先看测试"]}),
                ),
            ),
            (
                5_000,
                item(
                    "item/started",
                    json!({"type":"commandExecution","id":"c1","command":"cargo test","status":"inProgress","commandActions":[{"type":"unknown","command":"cargo test"}]}),
                ),
            ),
            (
                9_000,
                item(
                    "item/completed",
                    json!({"type":"commandExecution","id":"c1","command":"cargo test","status":"completed","exitCode":101,"commandActions":[]}),
                ),
            ),
            (
                9_100,
                item(
                    "item/completed",
                    json!({"type":"commandExecution","id":"c2","command":"cat a.rs","status":"completed","exitCode":0,"commandActions":[{"type":"read","path":"src/a.rs"}]}),
                ),
            ),
            (
                9_200,
                item(
                    "item/completed",
                    json!({"type":"fileChange","id":"f1","status":"completed","changes":[
                        {"path":"src/a.rs","kind":{"type":"update"},"diff":"--- a\n+++ b\n@@ -1 +1,2 @@\n-old\n+new\n+more\n"},
                        {"path":"src/b.rs","kind":{"type":"add"},"diff":"one\ntwo\nthree\n"}
                    ]}),
                ),
            ),
        ],
    );
    assert_eq!(codex.len(), 4);
    assert_eq!(codex[0].kind, ActivityKind::Thinking);
    assert_eq!(codex[0].duration_ms, Some(3_500));
    assert_eq!(codex[0].detail.as_deref(), Some("先看测试"));
    assert_eq!(codex[1].status, ActivityStatus::Failed);
    assert_eq!(codex[1].duration_ms, Some(4_000));
    assert_eq!(codex[2].kind, ActivityKind::Read);
    assert_eq!(codex[2].duration_ms, None, "no start event, so no duration");
    let counts: Vec<(u64, u64)> = codex[3]
        .files
        .iter()
        .map(|f| (f.added, f.removed))
        .collect();
    assert_eq!(counts, vec![(2, 1), (3, 0)]);

    let upd = |u: Value| json!({"method":"session/update","params":{"update":u}});
    let acp = replay(
        ProviderProtocol::AcpOfficial,
        &[
            (
                0,
                upd(json!({"sessionUpdate":"agent_thought_chunk","content":{"text":"想"}})),
            ),
            (
                900,
                upd(json!({"sessionUpdate":"agent_thought_chunk","content":{"text":"好了"}})),
            ),
            (
                2_000,
                upd(
                    json!({"sessionUpdate":"tool_call","toolCallId":"t1","title":"改 x.md","kind":"edit","status":"pending"}),
                ),
            ),
            (
                2_600,
                upd(
                    json!({"sessionUpdate":"tool_call_update","toolCallId":"t1","status":"completed","content":[{"type":"diff","path":"x.md","oldText":"a\nb\nc","newText":"a\nB\nc\nd"}]}),
                ),
            ),
        ],
    );
    assert_eq!(acp[0].detail.as_deref(), Some("想好了"));
    assert_eq!(acp[0].duration_ms, Some(2_000));
    assert_eq!(acp[1].kind, ActivityKind::FileChange);
    assert_eq!(acp[1].duration_ms, Some(600));
    assert_eq!((acp[1].files[0].added, acp[1].files[0].removed), (3, 2));

    let claude = replay(
        ProviderProtocol::ClaudeBidirectionalStream,
        &[
            (
                0,
                json!({"type":"assistant","message":{"content":[
                {"type":"thinking","thinking":"计划"},
                {"type":"tool_use","id":"u1","name":"Bash","input":{"command":"ls"}}]}}),
            ),
            (
                700,
                json!({"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"u1","is_error":true}]}}),
            ),
        ],
    );
    assert_eq!(claude[0].duration_ms, None);
    assert_eq!(claude[1].title, "ls");
    assert_eq!(claude[1].status, ActivityStatus::Failed);
    assert_eq!(claude[1].duration_ms, Some(700));
}

#[test]
fn contract_activity_timeline_negative_bounds_steps_and_never_reports_unfinished_work_as_done() {
    let mut tracker = ActivityTracker::new(ProviderProtocol::CodexAppServer);
    for i in 0..260 {
        let frame = json!({"method":"item/started","params":{"item":{
            "type":"commandExecution","id":format!("c{i}"),"command":"x".repeat(5_000),"status":"inProgress"}}});
        tracker.observe(&frame, i);
    }
    tracker.finish(300, false);
    assert_eq!(tracker.steps().len(), 200);
    assert_eq!(tracker.dropped_steps(), 60);
    assert!(tracker
        .steps()
        .iter()
        .all(|s| s.status == ActivityStatus::Interrupted && s.title.chars().count() <= 401));

    let tmp = unique_tmp_dir("perm");
    let acp = write_mock_script(
        &tmp,
        "acp.py",
        &confined_python(
            r#"#!/usr/bin/env python3
import json, sys
def out(o): print(json.dumps(o), flush=True)
for raw in sys.stdin:
    msg = json.loads(raw)
    mid, m = msg.get("id"), msg.get("method")
    if m == "initialize":
        out({"jsonrpc":"2.0","id":mid,"result":{"protocolVersion":1}})
    elif m == "session/new":
        out({"jsonrpc":"2.0","id":mid,"result":{"sessionId":"s1","models":{"currentModelId":"gemini-4-neon-high"}}})
    elif m == "session/set_model":
        out({"jsonrpc":"2.0","id":mid,"result":{}})
    elif m == "session/prompt":
        out({"jsonrpc":"2.0","id":"p1","method":"session/request_permission","params":{"sessionId":"s1",
            "toolCall":{"toolCallId":"t1","title":"rm -rf build"},
            "options":[{"optionId":"yes","kind":"allow_once"},{"optionId":"no","kind":"reject_once"}]}})
        ans = json.loads(sys.stdin.readline())
        text = ans["result"]["outcome"]["optionId"]
        out({"jsonrpc":"2.0","method":"session/update","params":{"update":{"sessionUpdate":"agent_message_chunk","content":{"text":text}}}})
        out({"jsonrpc":"2.0","id":mid,"result":{"stopReason":"end_turn"}})
"#,
        ),
    );
    let g = PersistentStdioModelAdapter::new(StdioProviderConfig::agy_acp(
        "g1",
        acp,
        tmp.clone(),
        Some(tmp.clone()),
    ));
    let mut seen: Vec<ActivityStep> = Vec::new();
    let raw = g
        .start_turn_observed(
            &turn("g1", ProviderProtocol::AcpOfficial, "m", "hi"),
            |_| {},
            |s| seen.push(s.clone()),
        )
        .expect("a permission request must not hang the turn");
    assert_eq!(raw.text_chunks.join(""), "no");
    assert_eq!(g.control_requests_denied(), 1);
    assert_eq!(seen[0].status, ActivityStatus::Declined);
    g.shutdown();
    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn contract_upstream_session_negative_claude_restarts_per_session_and_reports_lost_session() {
    let tmp = unique_tmp_dir("claude");
    let mock = write_mock_script(
        &tmp,
        "claude.py",
        r#"#!/usr/bin/env python3
import json, os, sys
sid = sys.argv[sys.argv.index("--resume") + 1] if "--resume" in sys.argv else f"new-{os.getpid()}"
if sid == "gone":
    sys.exit(1)
if sid in ("gone-loudly", "busy"):
    why = "No conversation found with session ID: " + sid if sid == "gone-loudly" else "Overloaded"
    print(json.dumps({"type":"result","subtype":"error_during_execution","is_error":True,"num_turns":0,"session_id":sid,"errors":[why]}), flush=True)
    sys.exit(1)
for raw in sys.stdin:
    print(json.dumps({"type":"system","subtype":"init","session_id":sid,"model":"m"}), flush=True)
    print(json.dumps({"type":"assistant","message":{"model":"m","content":[{"type":"text","text":sid}],
        "usage":{"input_tokens":10,"cache_read_input_tokens":90000,"output_tokens":5}}}), flush=True)
    print(json.dumps({"type":"result","session_id":sid,"model":"m","is_error":False,
        "usage":{"input_tokens":20,"cache_read_input_tokens":180000,"output_tokens":9}}), flush=True)
"#,
    );
    let c = PersistentStdioModelAdapter::new(StdioProviderConfig::claude_stream_json(
        "cl",
        mock,
        tmp.clone(),
        None,
    ));
    let req = turn("cl", ProviderProtocol::ClaudeBidirectionalStream, "m", "hi");
    let run = |sid: Option<&str>| {
        c.set_resume_session_id(sid.map(str::to_string));
        c.start_turn_streaming(&req, |_| {})
            .map(|o| o.upstream_session_id)
    };
    let first = run(None).expect("first");
    let second = run(None).expect("second");
    assert_ne!(first, second);
    assert_eq!(run(Some(&first)).expect("resumed"), first);
    for lost in ["gone", "gone-loudly"] {
        assert_eq!(
            run(Some(lost)),
            Err(UPSTREAM_SESSION_UNAVAILABLE.to_string()),
            "{lost}"
        );
    }
    assert_ne!(
        run(Some("busy")),
        Err(UPSTREAM_SESSION_UNAVAILABLE.to_string()),
        "another failure must not cost the thread its conversation"
    );
    run(Some(&first)).expect("usable again");
    let usage = c.last_context_usage().expect("context usage");
    assert_eq!(
        usage.context_tokens, 90_015,
        "last call, not the turn total"
    );
    c.shutdown();
    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn contract_upstream_session_negative_dead_child_is_replaced_and_keeps_the_thread() {
    let tmp = unique_tmp_dir("dead");
    let script = CODEX_MOCK
        .replacen(
            "import json, sys\n",
            "import json, os, sys\nif os.path.exists('die-once'):\n    os.remove('die-once'); sys.exit(3)\n",
            1,
        )
        .replacen(
            "\"status\":\"completed\",\"error\":None}})\n",
            "\"status\":\"completed\",\"error\":None}})\n        if text == \"bye\": sys.exit(0)\n",
            1,
        );
    let mock = write_mock_script(&tmp, "codex.py", &script);
    fs::write(tmp.join("die-once"), "").unwrap();
    let a = PersistentStdioModelAdapter::new(StdioProviderConfig::codex_app_server(
        "c1",
        mock,
        tmp.clone(),
        None,
    ));
    let codex = ProviderProtocol::CodexAppServer;
    a.start_turn_streaming(&turn("c1", codex, "m", "a"), |_| {})
        .expect_err("the first process dies during its handshake");
    a.set_resume_session_id(None);
    let sid = a
        .start_turn_streaming(&turn("c1", codex, "m", "bye"), |_| {})
        .expect("a dead process must not block the channel")
        .upstream_session_id;

    std::thread::sleep(std::time::Duration::from_millis(400));
    a.set_resume_session_id(Some(sid.clone()));
    let back = a
        .start_turn_streaming(&turn("c1", codex, "m", "b"), |_| {})
        .expect("a process that exited while idle is replaced");
    assert_eq!(back.upstream_session_id, sid, "the conversation is resumed");
    a.shutdown();
    let _ = fs::remove_dir_all(&tmp);
}

const ACCESS_MOCK: &str = r#"#!/usr/bin/env python3
import json, sys
def out(o): print(json.dumps(o), flush=True)
def note(m, p): out({"jsonrpc":"2.0","method":m,"params":p})
def ask(i, kind, p):
    out({"jsonrpc":"2.0","id":i,"method":f"item/{kind}/requestApproval","params":p})
    return json.loads(sys.stdin.readline())["result"]["decision"]
for raw in sys.stdin:
    msg = json.loads(raw)
    mid, m, p = msg.get("id"), msg.get("method"), msg.get("params", {})
    if m == "initialize":
        out({"jsonrpc":"2.0","id":mid,"result":{}})
    elif m == "thread/start":
        out({"jsonrpc":"2.0","id":mid,"result":{"thread":{"id":"up"}}})
    elif m == "turn/start":
        out({"jsonrpc":"2.0","id":mid,"result":{"turn":{"id":"t"}}})
        seen = {"policy": p["sandboxPolicy"], "approval": p["approvalPolicy"], "cwd": p["cwd"], "answers": []}
        if p["input"][0]["text"] == "ask":
            q = {"threadId":"up","turnId":"t","itemId":"f1"}
            change = {"path":"a.txt","kind":{"type":"update","move_path":None},"diff":"@@ -1 +1 @@\\n-a\\n+b\\n"}
            cmd = {**q,"kind":"command","command":"touch a","cwd":"/w"}
            seen["answers"].append(ask(0, "fileChange", q))
            note("item/started", {"item":{"type":"fileChange","id":"f1","changes":[change]}})
            seen["answers"] += [
                ask(1, "fileChange", q),
                ask(2, "fileChange", {**q,"grantRoot":"/"}),
                ask(3, "fileChange", {**q,"threadId":"other"}),
                ask(4, "commandExecution", cmd),
                ask(5, "commandExecution", {**cmd,"networkApprovalContext":{"host":"x"}}),
            ]
        note("item/agentMessage/delta", {"delta":json.dumps(seen)})
        note("turn/completed", {"turn":{"id":"t","status":"completed"}})
"#;

fn access_turn(
    a: &PersistentStdioModelAdapter,
    prompt: &str,
    access: &TurnAccess,
    asked: &mut Vec<WriteProposal>,
) -> serde_json::Value {
    let req = turn("c1", ProviderProtocol::CodexAppServer, "m", prompt);
    let raw = a
        .start_turn_with_access(
            &req,
            access,
            |_| {},
            |_| {},
            |p| {
                asked.push(p.clone());
                true
            },
        )
        .expect("turn");
    serde_json::from_str(&raw.text_chunks.concat()).unwrap()
}

#[test]
fn contract_turn_access_positive_each_turn_states_its_own_sandbox() {
    let tmp = unique_tmp_dir("access");
    let mock = write_mock_script(&tmp, "codex.py", ACCESS_MOCK);
    let cfg = StdioProviderConfig::codex_app_server("c1", mock, tmp.clone(), None);
    let a = PersistentStdioModelAdapter::new(cfg);
    let mut asked = Vec::new();
    let auto = TurnAccess::WorkspaceWrite {
        root: tmp.join("only"),
        allow_temp_dir: false,
    };
    let wide = access_turn(&a, "go", &auto, &mut asked);
    assert_eq!(wide["policy"]["type"], "workspaceWrite");
    assert_eq!(wide["policy"]["networkAccess"], false);
    assert_eq!(wide["policy"]["excludeSlashTmp"], true);
    assert_eq!(wide["policy"]["excludeTmpdirEnvVar"], true);
    assert_eq!(wide["approval"], "never");
    assert_eq!(wide["cwd"], tmp.join("only").display().to_string());

    let ask = access_turn(&a, "ask", &TurnAccess::AskFirst, &mut asked);
    assert_eq!(ask["policy"]["type"], "readOnly");
    assert_eq!(ask["approval"], "on-request");
    assert_eq!(
        ask["answers"],
        serde_json::json!(["decline", "accept", "decline", "decline", "accept", "decline"])
    );
    assert_eq!(asked.len(), 2, "only complete, in-scope requests are shown");

    let back = access_turn(&a, "go", &TurnAccess::ReadOnly, &mut asked);
    assert_eq!(back["policy"]["type"], "readOnly");
    assert_eq!(back["approval"], "never");
    assert_eq!(back["cwd"], tmp.display().to_string());
    a.shutdown();
    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn contract_turn_access_negative_read_only_and_auto_turns_never_grant_requests() {
    let tmp = unique_tmp_dir("access-no");
    let mock = write_mock_script(&tmp, "codex.py", ACCESS_MOCK);
    let cfg = StdioProviderConfig::codex_app_server("c1", mock, tmp.clone(), None);
    let a = PersistentStdioModelAdapter::new(cfg);
    let mut asked = Vec::new();
    let auto = TurnAccess::WorkspaceWrite {
        root: tmp.clone(),
        allow_temp_dir: true,
    };
    for access in [TurnAccess::ReadOnly, auto] {
        let seen = access_turn(&a, "ask", &access, &mut asked);
        assert_eq!(seen["answers"], serde_json::json!(vec!["decline"; 6]));
    }
    assert!(asked.is_empty());
    a.shutdown();
    let _ = fs::remove_dir_all(&tmp);
}

const CLAUDE_WRITE_MOCK: &str = r#"#!/usr/bin/env python3
import json, sys
def out(o): print(json.dumps(o), flush=True)
args = sys.argv[1:]
with open("argv.log", "a") as f: f.write(json.dumps(args) + "\n")
opt = lambda name: next((a.split("=", 1)[1] for a in args if a.startswith(name + "=")), None)
model = opt("--model")
sid = args[args.index("--resume") + 1] if "--resume" in args else "s-new"
def ask(tool, given, **more):
    out({"type":"control_request","request_id":"r","request":{"subtype":"can_use_tool","tool_name":tool,"input":given,**more}})
    return json.loads(sys.stdin.readline())["response"]["response"]
def say(text, streamed):
    if streamed:
        for part in (text[:2], text[2:]):
            out({"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"text_delta","text":part}}})
    out({"type":"assistant","message":{"model":model + "-20260101","content":[{"type":"text","text":text}]}})
for raw in sys.stdin:
    steps = json.loads(json.loads(raw)["message"]["content"][0]["text"])
    out({"type":"system","subtype":"init","session_id":sid,"model":model})
    say("先看一下", True)
    out({"type":"assistant","message":{"model":model,"content":[{"type":"tool_use","id":"t","name":"Edit","input":{}}]}})
    answers = [ask(*s[:2], **(s[2] if len(s) > 2 else {})) for s in steps]
    say("改完了", len(steps) % 2 == 0)
    out({"type":"assistant","message":{"model":"<synthetic>","content":[]}})
    with open("answers.json", "w") as f: json.dump(answers, f)
    out({"type":"result","session_id":sid,"is_error":False,"usage":{"input_tokens":1,"output_tokens":1}})
"#;

fn claude_turn(
    a: &PersistentStdioModelAdapter,
    pick: (&str, ReasoningEffort),
    steps: &serde_json::Value,
    access: &TurnAccess,
    approve: impl FnMut(&WriteProposal) -> bool,
) -> RawAdapterTurnOutput {
    let mut req = turn(
        "cl",
        ProviderProtocol::ClaudeBidirectionalStream,
        pick.0,
        &steps.to_string(),
    );
    req.selection.effort = pick.1;
    a.start_turn_with_access(&req, access, |_| {}, |_| {}, approve)
        .expect("claude turn")
}

#[test]
fn contract_claude_writes_positive_asks_per_turn_and_keeps_the_choice_and_reply() {
    let tmp = unique_tmp_dir("claude-write");
    let mock = write_mock_script(&tmp, "claude.py", CLAUDE_WRITE_MOCK);
    fs::write(tmp.join("a.txt"), "one\n").unwrap();
    let cfg = StdioProviderConfig::claude_stream_json("cl", mock, tmp.clone(), None);
    let a = PersistentStdioModelAdapter::new(cfg);
    let answers = || -> serde_json::Value {
        serde_json::from_slice(&fs::read(tmp.join("answers.json")).unwrap()).unwrap()
    };
    let edit = serde_json::json!({"file_path": tmp.join("a.txt"), "old_string": "one", "new_string": "two"});
    let steps = serde_json::json!([["Edit", edit]]);
    let low = ("claude-opus-5-5", ReasoningEffort::Low);
    let mut shown = Vec::new();
    let raw = claude_turn(&a, low, &steps, &TurnAccess::AskFirst, |p| {
        shown.push(p.clone());
        true
    });
    assert_eq!(raw.text_chunks.concat(), "先看一下\n\n改完了");
    assert_eq!(raw.reported_init_model.as_deref(), Some("claude-opus-5-5"));
    assert_eq!(raw.reported_model.as_deref(), Some("claude-opus-5-5"));
    assert_eq!(
        answers(),
        serde_json::json!([{"behavior": "allow", "updatedInput": edit}])
    );
    let WriteProposal::Files { changes } = &shown[0] else {
        panic!("not a file change");
    };
    assert!(changes[0].diff.contains("-one\n+two"), "{changes:?}");

    let auto = TurnAccess::WorkspaceWrite {
        root: tmp.clone(),
        allow_temp_dir: true,
    };
    let two = serde_json::json!([["Edit", edit], ["Edit", edit, {"decision_reason_type": "safetyCheck"}]]);
    let raw = claude_turn(&a, low, &two, &auto, |_| true);
    assert_eq!(raw.text_chunks.concat(), "先看一下\n\n改完了");
    assert_eq!(answers()[0]["behavior"], "allow");
    assert_eq!(answers()[1]["behavior"], "deny");

    claude_turn(
        &a,
        ("claude-sonnet-5-5", ReasoningEffort::High),
        &steps,
        &auto,
        |_| true,
    );
    let log = fs::read_to_string(tmp.join("argv.log")).unwrap();
    let runs: Vec<&str> = log.lines().collect();
    assert_eq!(runs.len(), 2, "one process per choice: {runs:?}");
    assert!(runs[0].contains("--restricted") && runs[0].contains("--model=claude-opus-5-5"));
    assert!(runs[0].contains("--effort=low") && !runs[0].contains("--resume"));
    assert!(runs[1].contains("--model=claude-sonnet-5-5") && runs[1].contains("--effort=high"));
    assert!(runs[1].contains(r#""--resume", "s-new""#), "{}", runs[1]);
    a.shutdown();
    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn contract_claude_writes_negative_read_only_refused_and_stale_changes_are_denied() {
    let tmp = unique_tmp_dir("claude-deny");
    let mock = write_mock_script(&tmp, "claude.py", CLAUDE_WRITE_MOCK);
    let file = tmp.join("a.txt");
    fs::write(&file, "one\n").unwrap();
    let cfg = StdioProviderConfig::claude_stream_json("cl", mock, tmp.clone(), None);
    let a = PersistentStdioModelAdapter::new(cfg);
    let pick = ("claude-opus-5-5", ReasoningEffort::Low);
    let whole = serde_json::json!([["Write", {"file_path": file, "content": "two\n"}]]);
    let shell = serde_json::json!([["Bash", {"command": "touch a.txt"}]]);
    let denied = || {
        let raw = fs::read(tmp.join("answers.json")).unwrap();
        let v: serde_json::Value = serde_json::from_slice(&raw).unwrap();
        assert_eq!(v[0]["behavior"], "deny", "{v}");
        v[0]["message"].as_str().unwrap().to_string()
    };
    let mut asked = 0;
    claude_turn(&a, pick, &whole, &TurnAccess::ReadOnly, |_| {
        asked += 1;
        true
    });
    assert!(denied().contains("只读"));
    claude_turn(&a, pick, &shell, &TurnAccess::AskFirst, |_| {
        asked += 1;
        true
    });
    denied();
    assert_eq!(asked, 0, "nothing the user could not judge is shown");
    claude_turn(&a, pick, &whole, &TurnAccess::AskFirst, |_| false);
    assert!(denied().contains("没有获得批准"));
    claude_turn(&a, pick, &whole, &TurnAccess::AskFirst, |_| {
        fs::write(&file, "the user typed here\n").unwrap();
        true
    });
    assert!(denied().contains("已作废"));
    assert_eq!(a.control_requests_denied(), 4);
    a.shutdown();

    let old = write_mock_script(
        &tmp,
        "old.py",
        "#!/usr/bin/env python3\nimport sys\nsys.exit(1)\n",
    );
    let cfg = StdioProviderConfig::claude_stream_json("cl", old, tmp.clone(), None);
    let a = PersistentStdioModelAdapter::new(cfg);
    let req = turn("cl", ProviderProtocol::ClaudeBidirectionalStream, "m", "hi");
    let err = a.start_turn_streaming(&req, |_| {}).unwrap_err();
    assert_eq!(err, CLAUDE_EXITED_SILENTLY);
    let _ = fs::remove_dir_all(&tmp);
}

const ACP_IMAGE_MOCK: &str = r#"#!/usr/bin/env python3
import json, sys
def out(o): print(json.dumps(o), flush=True)
for raw in sys.stdin:
    msg = json.loads(raw)
    mid, m = msg.get("id"), msg.get("method")
    if m == "initialize":
        out({"jsonrpc":"2.0","id":mid,"result":{"protocolVersion":1,"agentCapabilities":{"promptCapabilities":{"image":CAN_SEE}}}})
    elif m == "session/new":
        out({"jsonrpc":"2.0","id":mid,"result":{"sessionId":"s1","models":{"currentModelId":"gemini-4-neon-high"}}})
    elif m == "session/set_model":
        out({"jsonrpc":"2.0","id":mid,"result":{}})
    elif m == "session/prompt":
        kinds = ",".join(b["type"] for b in msg["params"]["prompt"])
        out({"jsonrpc":"2.0","method":"session/update","params":{"update":{"sessionUpdate":"agent_message_chunk","content":{"text":kinds}}}})
        out({"jsonrpc":"2.0","id":mid,"result":{"stopReason":"end_turn"}})
"#;

#[test]
fn contract_live_adapters_negative_acp_agent_without_image_support_is_refused_clearly() {
    let tmp = unique_tmp_dir("acpimg");
    let pic = tmp.join("a.png");
    fs::write(&pic, b"png").expect("image");
    let run = |can_see: &str, prompt: &str, with_image: bool| {
        let mock = write_mock_script(
            &tmp,
            &format!("acp-{can_see}.py"),
            &confined_python(&ACP_IMAGE_MOCK.replace("CAN_SEE", can_see)),
        );
        let g = PersistentStdioModelAdapter::new(StdioProviderConfig::agy_acp(
            "g1",
            mock,
            tmp.clone(),
            Some(tmp.clone()),
        ));
        let req = turn("g1", ProviderProtocol::AcpOfficial, "m", prompt);
        if with_image {
            g.set_turn_images(
                &req.turn_id,
                vec![TurnImage {
                    mime: "image/png".to_string(),
                    path: pic.clone(),
                    sha256: String::new(),
                }],
            );
        }
        let got = g
            .start_turn_streaming(&req, |_| {})
            .map(|raw| raw.text_chunks.join(""));
        g.shutdown();
        got
    };
    assert_eq!(run("True", "see", true), Ok("text,image".to_string()));
    assert_eq!(
        run("False", "blind", true),
        Err(UPSTREAM_REFUSES_IMAGES.to_string())
    );
    assert_eq!(run("False", "plain", false), Ok("text".to_string()));
    let _ = fs::remove_dir_all(&tmp);
}
