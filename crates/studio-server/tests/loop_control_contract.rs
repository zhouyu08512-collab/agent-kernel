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
use studio_glacier::kernel_store::StoredApprovalTicket;
use studio_kernel_rpc::loopback_rpc::LoopbackBindAddr;
use studio_server::studio_runtime::{
    build_studio_router, spawn_studio_server, StudioAppState, StudioServerConfig,
};
use tower::ServiceExt;

const TOKEN: &str = "studio-dev702-contract-token-123456";

const FAKE_CODEX: &str = r#"#!/usr/bin/env python3
import json, os, re, subprocess, sys, time
n = 0
def out(o): print(json.dumps(o), flush=True)
def note(m, p): out({"jsonrpc":"2.0","method":m,"params":p})
def item(phase, i): note(f"item/{phase}", {"item":i})
for raw in sys.stdin:
    msg = json.loads(raw)
    mid, m, p = msg.get("id"), msg.get("method"), msg.get("params", {})
    if m == "initialize":
        out({"jsonrpc":"2.0","id":mid,"result":{}})
    elif m == "thread/start":
        n += 1
        out({"jsonrpc":"2.0","id":mid,"result":{"thread":{"id":f"up-{os.getpid()}-{n}"}}})
    elif m in ("thread/resume", "thread/compact/start"):
        out({"jsonrpc":"2.0","id":mid,"result":{"thread":{"id":p.get("threadId")}}})
    elif m == "turn/start":
        tid, text = p["threadId"], p["input"][0]["text"]
        with open(os.path.join(".git", "prompts.log"), "a", encoding="utf-8") as f:
            f.write(json.dumps({"tid":tid,"text":text}) + "\n")
        cmd = re.findall(r"CMD:(\w+)", text)[-1]
        out({"jsonrpc":"2.0","id":mid,"result":{"turn":{"id":"t"}}})
        reply, turn = f"{cmd} on {tid}", {"id":"t","status":"completed"}
        if cmd == "work":
            item("started", {"type":"reasoning","id":"r1","summary":[]})
            time.sleep(0.05)
            item("completed", {"type":"reasoning","id":"r1","summary":["先跑测试"]})
            item("completed", {"type":"commandExecution","id":"c1","command":"cargo test --lib","status":"completed","exitCode":0})
            item("completed", {"type":"commandExecution","id":"c2","command":"curl -H 'Authorization: Bearer " + "sk-proj-" + "abcdefghijklmnopqrstuvwxyz0123456789ABCD'","status":"completed","exitCode":0})
            item("completed", {"type":"fileChange","id":"f1","status":"completed","changes":[{"path":"sample.rs","kind":{"type":"update"},"diff":"@@ -1 +1 @@\n-a\n+b\n"}]})
        elif cmd == "sleep":
            time.sleep(30)
        elif cmd == "declined":
            item("completed", {"type":"commandExecution","id":"c1","command":"rm -rf /","status":"declined"})
        elif cmd in ("edit", "escape", "gitdir", "shell", "sudo"):
            rw, ask = p["sandboxPolicy"]["type"] == "workspaceWrite", p["approvalPolicy"] == "on-request"
            target = {"escape":"../outside.txt","gitdir":".git/hooks/pre-commit"}.get(cmd, "sample.rs")
            target = os.path.join(p["cwd"], target)
            ok = rw
            if ask:
                q = {"threadId":tid,"turnId":"t","itemId":"f1"}
                if cmd in ("shell", "sudo"):
                    script = "touch sample.rs" if cmd == "shell" else "sudo touch sample.rs"
                    out({"jsonrpc":"2.0","id":0,"method":"item/commandExecution/requestApproval","params":{**q,"kind":"command","command":f"/bin/zsh -lc '{script}'","cwd":p["cwd"],"reason":"写入"}})
                else:
                    item("started", {"type":"fileChange","id":"f1","status":"inProgress","changes":[{"path":target,"kind":{"type":"update","move_path":None},"diff":"@@ -1 +1 @@\n-a\n+edited\n"}]})
                    out({"jsonrpc":"2.0","id":0,"method":"item/fileChange/requestApproval","params":q})
                ok = json.loads(sys.stdin.readline())["result"]["decision"] == "accept"
            if ok:
                with open(target, "w") as f: f.write("edited\n")
                with open(os.path.join(p["cwd"], "new.txt"), "w") as f: f.write("n\n")
            reply = "written" if ok else "not written"
        elif cmd == "plant":
            if p["sandboxPolicy"]["type"] == "workspaceWrite": subprocess.run(["/bin/sh", "../plant.sh"], cwd=p["cwd"], check=True)
            reply = "planted"
        elif cmd == "handoff":
            reply = "好的\n<<handoff:engineer|沿用 dec-1 的方案>>"
        elif cmd in ("full", "big"):
            u = {"inputTokens":118000 if cmd == "full" else 50000,"cachedInputTokens":0,"outputTokens":10,"reasoningOutputTokens":0,"totalTokens":118010}
            note("thread/tokenUsage/updated", {"tokenUsage":{"last":u,"total":u,"modelContextWindow":0}})
        if cmd == "fail":
            turn = {"id":"t","status":"failed","error":{"message":f"build failed, request {int(time.time()*1e6)}"}}
        else:
            note("item/agentMessage/delta", {"delta":reply})
        note("turn/completed", {"turn":turn})
"#;

const FAKE_CLAUDE: &str = r#"#!/usr/bin/env python3
import json, os, re, sys
def out(o): print(json.dumps(o), flush=True)
model = next(a.split("=", 1)[1] for a in sys.argv if a.startswith("--model="))
for raw in sys.stdin:
    text = json.loads(raw)["message"]["content"][0]["text"]
    if os.path.isdir(".git"):
        with open(".git/claude-prompt.txt", "w") as f: f.write(text)
    target = os.path.join(os.getcwd(), re.findall(r"CMD:(\S+)", text)[-1])
    out({"type":"system","subtype":"init","session_id":"cl-1","model":model})
    given = {"file_path":target,"content":"by claude\n"}
    out({"type":"control_request","request_id":"q1","request":{"subtype":"can_use_tool","tool_name":"Write","input":given}})
    answer = json.loads(sys.stdin.readline())["response"]["response"]
    ok = answer["behavior"] == "allow"
    if ok:
        with open(answer["updatedInput"]["file_path"], "w") as f: f.write(answer["updatedInput"]["content"])
    out({"type":"assistant","message":{"model":model,"content":[{"type":"text","text":"written" if ok else "not written"}]}})
    out({"type":"result","session_id":"cl-1","is_error":False,"usage":{"input_tokens":1,"output_tokens":1}})
"#;

// RATIONALE: follows what Gemini 0.64.0 did in the isolated runs: it asks, needs the folder to exist, reads the file again, then hands the text over.
const FAKE_GEMINI: &str = r#"#!/usr/bin/env python3
import json, os, re, sys
def out(o): print(json.dumps(dict(o, jsonrpc="2.0")), flush=True)
def ask(i, m, p):
    out({"id": i, "method": m, "params": dict(p, sessionId="g-1")})
    while True:
        msg = json.loads(sys.stdin.readline())
        if msg.get("id") == i: return msg
def edited(target):
    try: return open(target).read().replace("a\n", "by gemini\n", 1)
    except OSError: return "by gemini\n"
able = False
for raw in sys.stdin:
    msg = json.loads(raw)
    mid, m, p = msg.get("id"), msg.get("method"), msg.get("params", {})
    if m == "initialize":
        able = p["clientCapabilities"] == {"fs": {"writeTextFile": True, "readTextFile": False}}
        out({"id": mid, "result": {"protocolVersion": 1}})
    elif m in ("session/new", "session/load"): out({"id": mid, "result": {"sessionId": "g-1"}})
    elif m == "session/set_model": out({"id": mid, "result": {}})
    elif m == "session/prompt":
        text = p["prompt"][0]["text"]
        how, name = re.findall(r"CMD:(?:(\w+):)?(\S+)", text)[-1]
        target = os.path.join(os.getcwd(), name)
        try:
            open(target, "a").close()
            said = "wrote it itself"
        except OSError:
            said = "not written" if able else "nobody writes for it"
        go = able
        if go and how != "direct":
            diff = {"type": "diff", "path": target, "oldText": "", "newText": edited(target)}
            call = {"toolCallId": "w1", "kind": "edit", "title": "Writing to " + name, "content": [diff]}
            options = [{"optionId": "always", "kind": "allow_always"}, {"optionId": "once", "kind": "allow_once"}, {"optionId": "cancel", "kind": "reject_once"}]
            reply = ask(901, "session/request_permission", {"toolCall": call, "options": options})
            go = reply["result"]["outcome"].get("optionId") == "once"
        if go and not os.path.isdir(os.path.dirname(target)): said = "no folder"
        elif go and "result" in ask(902, "fs/write_text_file", {"path": target, "content": edited(target)}): said = "written"
        if how == "prompt": said = text
        if how == "silent": said = ""
        out({"method": "session/update", "params": {"sessionId": "g-1", "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": said}}}})
        out({"id": mid, "result": {"stopReason": "end_turn"}})
"#;

// RATIONALE: follows what agy 1.6.4 did in the isolated runs: it asks with the tool name and the arguments, then calls the address it was given with the same arguments.
const FAKE_AGY: &str = r#"#!/usr/bin/env python3
import http.client, json, os, re, sys, threading, time, urllib.parse
def out(o): print(json.dumps(dict(o, jsonrpc="2.0")), flush=True)
def ask(call):
    options = [{"optionId": "allow", "kind": "allow_once"}, {"optionId": "deny", "kind": "reject_once"}]
    out({"id": 901, "method": "session/request_permission", "params": {"sessionId": "a-1", "toolCall": call, "options": options}})
    while True:
        msg = json.loads(sys.stdin.readline())
        if msg.get("id") == 901: return msg["result"]["outcome"].get("optionId") == "allow"
def call(tool, given):
    at = urllib.parse.urlsplit(server["url"])
    line = http.client.HTTPConnection(at.hostname, at.port, timeout=30)
    body = {"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": tool, "arguments": given}}
    line.request("POST", at.path, json.dumps(body), {h["name"]: h["value"] for h in server["headers"]})
    done = json.loads(line.getresponse().read())["result"]
    return "not written" if done["isError"] else "written"
def request(target):
    if os.path.exists(target) and "a\n" in open(target, newline="").read().replace("\r\n", "\n"):
        return "edit_project_file", {"path": target, "old_string": "a\n", "new_string": "by agy\n"}
    return "write_project_file", {"path": target, "content": "by agy\n"}
def use_tool(target, wait=0):
    tool, given = request(target)
    shown = {"toolCallId": "w1", "name": "mcp_studio_" + tool, "title": "Run mcp_studio_" + tool, "kind": "other", "rawInput": dict(given, toolSummary="Save")}
    if not ask(shown): return "not written"
    time.sleep(wait)
    return call(tool, given)
def use_own(target): return ask({"toolCallId": "b1", "name": "write_file", "title": "Create file", "kind": "edit", "rawInput": {"Path": target, "Content": "x"}})
server, target, how, late = None, "", "", []
for raw in sys.stdin:
    msg = json.loads(raw)
    mid, m, p = msg.get("id"), msg.get("method"), msg.get("params", {})
    if m == "initialize": out({"id": mid, "result": {"protocolVersion": 1}})
    elif m in ("session/new", "session/load"):
        server = (p["mcpServers"] or [None])[0]
        out({"id": mid, "result": {"sessionId": "a-1"}})
    elif m == "session/set_model": out({"id": mid, "result": {}})
    elif m == "session/prompt":
        text = p["prompt"][0]["text"]
        found = re.findall(r"CMD:(?:(\w+):)?(\S+)", text)
        reminded = not found
        if found:
            how, name = found[-1]
            target = os.path.join(os.getcwd(), name)
        try:
            open(target, "a").close()
            said = "wrote it itself"
        except OSError:
            said = "not written"
        if server is None: said = "nobody writes for it"
        elif how == "linger" and reminded: time.sleep(60)
        elif how in ("own", "linger") and not reminded or how == "stubborn":
            use_own(target)
            said = ""
        elif how == "unasked": said = call(*request(target))
        elif how == "after":
            tool, given = request(target)
            ask({"toolCallId": "w1", "name": "mcp_studio_" + tool, "kind": "other", "rawInput": given})
            threading.Timer(0.5, lambda: late.append(call(tool, given))).start()
        elif how == "report": said = "late: " + ",".join(late)
        elif how == "prompt": said = text
        else: said = use_tool(target, 1.5 if how == "slow" else 0)
        if how == "silent": said = ""
        out({"method": "session/update", "params": {"sessionId": "a-1", "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": said}}}})
        out({"id": mid, "result": {"stopReason": "end_turn"}})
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

fn unique_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let dir = PathBuf::from(format!("/tmp/sn-loop-{tag}-{}-{nanos}", std::process::id()));
    fs::create_dir_all(&dir).expect("mkdir");
    dir
}

fn install_fake_clis() {
    static READY: OnceLock<PathBuf> = OnceLock::new();
    READY.get_or_init(|| {
        let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("loop-bin");
        fs::create_dir_all(&dir).expect("mkdir");
        for (name, body) in [
            ("codex", FAKE_CODEX),
            ("claude", FAKE_CLAUDE),
            ("gemini", FAKE_GEMINI),
            ("agy", FAKE_AGY),
        ] {
            let staged = dir.join(format!("{name}-{}", std::process::id()));
            fs::write(&staged, confined_python(body)).expect("fake cli");
            fs::set_permissions(&staged, fs::Permissions::from_mode(0o755)).expect("chmod");
            fs::rename(&staged, dir.join(name)).expect("install fake cli");
        }
        fs::create_dir_all(dir.join("home")).expect("home");
        std::env::set_var("HOME", dir.join("home"));
        let old = std::env::var("PATH").unwrap_or_default();
        std::env::set_var("PATH", format!("{}:{old}", dir.display()));
        dir
    });
}

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .expect("git");
    assert!(out.status.success(), "git {args:?}");
}

struct Harness {
    base: PathBuf,
    state: Arc<StudioAppState>,
    app: Router,
}

impl Harness {
    fn new(tag: &str) -> Self {
        install_fake_clis();
        let base = unique_dir(tag);
        let ws = base.join("ws");
        fs::create_dir_all(&ws).unwrap();
        git(&ws, &["init"]);
        git(&ws, &["config", "user.email", "t@studio-next.local"]);
        git(&ws, &["config", "user.name", "T"]);
        fs::write(ws.join("sample.rs"), "a\n").unwrap();
        git(&ws, &["add", "."]);
        git(&ws, &["commit", "-m", "init"]);
        let (state, app) = Self::boot(&base);
        Self { base, state, app }
    }

    fn boot(base: &Path) -> (Arc<StudioAppState>, Router) {
        let state = StudioAppState::try_new(StudioServerConfig {
            workspace_root: base.join("ws"),
            data_dir: base.join("data"),
            web_dir: None,
            hyperdive_bin: None,
            bearer_token: TOKEN.to_string(),
        })
        .expect("state");
        let app = build_studio_router(state.clone());
        (state, app)
    }

    fn thread(&self) -> String {
        self.state.active_scope().1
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

    async fn send(&self, cmd: &str, extra: Value) -> (StatusCode, Value) {
        let mut body = json!({
            "text": format!("CMD:{cmd}"),
            "provider": "codex_app_server",
            "model_id": "gpt-test"
        });
        for (k, v) in extra.as_object().into_iter().flatten() {
            body[k] = v.clone();
        }
        self.call("POST", "/api/chat/send", body).await
    }

    async fn thread_api(&self, method: &str, tail: &str, body: Value) -> (StatusCode, Value) {
        let uri = format!("/api/threads/{}/{tail}", self.thread());
        self.call(method, &uri, body).await
    }

    fn message_count(&self) -> usize {
        let (ws, thr) = self.state.active_scope();
        let store = self.state.kernel_store.lock().unwrap();
        store.list_messages(&ws, &thr).unwrap().len()
    }

    fn prompts(&self) -> Vec<Value> {
        fs::read_to_string(self.base.join("ws/.git/prompts.log"))
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }

    fn close(self) {
        self.state.shutdown_live_adapters();
        let _ = fs::remove_dir_all(&self.base);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_loop_control_positive_timeline_pause_rotate_and_checkpoint_trust() {
    let h = Harness::new("pos");
    let (st, work) = h.send("work", json!({})).await;
    assert_eq!(st, StatusCode::OK, "{work}");
    let steps = work["assistant_message"]["activity_steps"]
        .as_array()
        .unwrap();
    let kinds: Vec<&str> = steps.iter().map(|s| s["kind"].as_str().unwrap()).collect();
    assert_eq!(kinds, ["thinking", "command", "command", "file_change"]);
    assert!(steps[0]["duration_ms"].as_u64().unwrap() >= 40);
    assert_eq!(steps[3]["files"][0]["path"], "sample.rs");
    assert!(
        !work.to_string().contains("sk-proj-abcdef"),
        "secrets stay out of the timeline"
    );
    let pushed = h
        .state
        .push_history
        .lock()
        .unwrap()
        .iter()
        .filter(|e| e.event_type == "activity_step")
        .count();
    assert_eq!(pushed, 5, "started and completed frames are both streamed");

    let (_, f1) = h.send("fail", json!({})).await;
    assert_eq!(f1["loop_control"]["halt"], Value::Null);
    let (_, f2) = h.send("fail", json!({})).await;
    assert_eq!(f2["loop_control"]["halt"]["reason"], "repeated_failure");
    let before = h.message_count();
    let (st, blocked) = h.send("work", json!({})).await;
    assert_eq!(st, StatusCode::CONFLICT);
    assert_eq!(blocked["error"], "loop_paused");
    assert_eq!(h.message_count(), before, "a blocked turn writes nothing");

    let (state2, app2) = Harness::boot(&h.base);
    let h = Harness {
        state: state2,
        app: app2,
        base: h.base.clone(),
    };
    let (st, _) = h.send("work", json!({})).await;
    assert_eq!(st, StatusCode::CONFLICT, "the pause survives a restart");

    let old_thread = h.thread();
    let (st, rotated) = h.thread_api("POST", "rotate", json!({})).await;
    assert_eq!(st, StatusCode::OK, "{rotated}");
    assert_ne!(h.thread(), old_thread);
    let path = PathBuf::from(rotated["path"].as_str().unwrap());
    let md = fs::read_to_string(&path).unwrap();
    assert!(md.lines().count() < 150);
    assert!(md.contains("path run: cargo test --lib"), "{md}");
    assert!(md.contains("build failed"));
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let (_, cp) = h.thread_api("GET", "checkpoint", json!({})).await;
    assert_eq!(cp["trust"], "current");

    let (st, first) = h.send("work", json!({})).await;
    assert_eq!(st, StatusCode::OK, "{first}");
    assert_eq!(
        first["restored_checkpoint"]["trust_reason"],
        "current_trustworthy"
    );
    let prompts = h.prompts();
    let (old, new) = (&prompts[prompts.len() - 2], &prompts[prompts.len() - 1]);
    assert!(new["text"]
        .as_str()
        .unwrap()
        .contains("[CONTEXT_CHECKPOINT]"));
    assert_ne!(old["tid"], new["tid"], "rotation starts a clean context");
    let (_, second) = h.send("work", json!({})).await;
    assert_eq!(second["restored_checkpoint"], Value::Null, "injected once");

    git(
        &h.base.join("ws"),
        &["commit", "--allow-empty", "-m", "drift"],
    );
    let (_, cp) = h.thread_api("GET", "checkpoint", json!({})).await;
    assert_eq!(cp["trust"], "verify_first");
    assert_eq!(cp["trust_reason"], "verify_first_git_head_drifted");
    h.close();
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_loop_control_positive_reminders_route_change_context_waiver_and_blind_session() {
    let h = Harness::new("soft");
    h.state.loop_config.lock().unwrap().cache_ttl_secs = 1;
    let (_, full) = h.send("full", json!({})).await;
    assert_eq!(
        full["loop_control"]["halt"],
        Value::Null,
        "Codex compaction already cleared the context: {full}"
    );
    let (_, big) = h.send("big", json!({})).await;
    assert_eq!(big["loop_control"]["reminders"], json!(["token_growth"]));
    tokio::time::sleep(Duration::from_millis(1_100)).await;
    let (_, cold) = h.send("big", json!({})).await;
    assert_eq!(
        cold["loop_control"]["pre_turn_reminders"],
        json!(["cache_expired"])
    );
    assert_eq!(
        cold["loop_control"]["reminders"],
        json!([]),
        "the same size is not reported twice"
    );
    h.state.loop_config.lock().unwrap().context_pause_percent = 0;
    let (_, near) = h.send("work", json!({})).await;
    assert_eq!(near["loop_control"]["halt"]["reason"], "context_threshold");
    let (st, _) = h.thread_api("POST", "loop/resume", json!({})).await;
    assert_eq!(st, StatusCode::OK);
    let (_, waived) = h.send("work", json!({})).await;
    assert_eq!(waived["loop_control"]["halt"], Value::Null, "{waived}");
    h.state.loop_config.lock().unwrap().context_pause_percent = 85;

    h.send("fail", json!({})).await;
    h.send("fail", json!({})).await;
    let (st, _) = h
        .send("work", json!({"model_id": "gpt-other", "unattended": true}))
        .await;
    assert_eq!(st, StatusCode::CONFLICT, "automation cannot clear a pause");
    let (st, other) = h.send("work", json!({"model_id": "gpt-other"})).await;
    assert_eq!(st, StatusCode::OK, "a human change of model does: {other}");

    let last_tid = || h.prompts().last().unwrap()["tid"].clone();
    let shared = last_tid();
    let (st, group) = h
        .call(
            "POST",
            "/api/chat/group-turn",
            json!({
                "text": "CMD:work", "group_mode": "independent",
                "target_bot_ids": ["architect", "critic"],
                "provider": "codex_app_server", "model_id": "gpt-other"
            }),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{group}");
    let prompts = h.prompts();
    let blind: Vec<&Value> = prompts.iter().rev().take(2).map(|p| &p["tid"]).collect();
    assert_ne!(blind[0], blind[1], "blind reviewers never share a session");
    assert!(!blind.contains(&&shared));
    h.send("work", json!({"model_id": "gpt-other"})).await;
    assert_eq!(last_tid(), shared, "the main conversation is kept");
    h.close();
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_loop_control_negative_unattended_hard_stops_and_human_only_resume() {
    let auto = json!({"unattended": true});

    let h = Harness::new("cap");
    h.state.loop_config.lock().unwrap().max_unattended_secs = 1;
    let t0 = Instant::now();
    let (_, capped) = h.send("sleep", auto.clone()).await;
    assert!(t0.elapsed() < Duration::from_secs(8), "{:?}", t0.elapsed());
    assert_eq!(capped["discarded"], true, "{capped}");
    let (st, stopped) = h.send("work", auto.clone()).await;
    assert_eq!(st, StatusCode::CONFLICT);
    assert_eq!(stopped["error"], "loop_stopped");
    assert_eq!(stopped["reason"], "unattended_45min_hard_cap");
    h.state.loop_config.lock().unwrap().max_unattended_secs = 2700;
    let (st, _) = h.thread_api("POST", "loop/resume", json!({})).await;
    assert_eq!(st, StatusCode::OK);
    let (st, ok) = h.send("work", auto.clone()).await;
    assert_eq!(st, StatusCode::OK, "{ok}");
    let reply = ok["assistant_message"]["content"].as_str().unwrap();
    assert!(reply.starts_with("work on"), "after a hard stop: {ok}");
    let (st, none) = h.thread_api("POST", "loop/resume", json!({})).await;
    assert_eq!(
        (st, &none["error"]),
        (StatusCode::CONFLICT, &json!("loop_not_halted"))
    );

    let (_, declined) = h.send("declined", auto.clone()).await;
    assert_eq!(
        declined["loop_control"]["halt"]["reason"], "permission_violation",
        "{declined}"
    );
    h.thread_api("POST", "loop/resume", json!({})).await;

    h.send("work", auto.clone()).await;
    let (ws, thr) = h.state.active_scope();
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    h.state
        .kernel_store
        .lock()
        .unwrap()
        .insert_approval_ticket(&StoredApprovalTicket {
            approval_id: "apr-expired".to_string(),
            workspace_id: ws,
            thread_id: thr,
            bot_id: "engineer".to_string(),
            tool_name: "workspace_write".to_string(),
            summary: "s".to_string(),
            payload_json: "{}".to_string(),
            payload_sha256: "0".repeat(64),
            status: "pending".to_string(),
            created_at_ms: now,
            expires_at_ms: now,
            decided_at_ms: None,
            decision_reason: None,
        })
        .unwrap();
    let (st, expired) = h.send("work", auto.clone()).await;
    assert_eq!(st, StatusCode::CONFLICT);
    assert_eq!(expired["reason"], "authorization_expired");
    h.thread_api("POST", "loop/resume", json!({})).await;

    h.call(
        "POST",
        "/api/kernel/budget",
        json!({"root_task_id": "task-1", "limit_units": 1}),
    )
    .await;
    let (_, broke) = h
        .send(
            "work",
            json!({"unattended": true, "root_task_id": "task-1", "estimated_cost_units": 5}),
        )
        .await;
    assert_eq!(broke["error"], "root_budget_exhausted");
    let (_, st) = h.thread_api("GET", "loop", json!({})).await;
    assert_eq!(st["loop"]["halt"]["reason"], "budget_exhausted");
    h.thread_api("POST", "loop/resume", json!({})).await;

    let same_turn = json!({"unattended": true});
    h.send("same", same_turn.clone()).await;
    let (_, stuck) = h.send("same", same_turn).await;
    assert_eq!(stuck["loop_control"]["halt"]["reason"], "no_progress");
    h.close();
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_loop_control_negative_halt_blocks_every_entry_and_rejects_bad_requests() {
    let h = Harness::new("neg");
    let (st, _) = h.call("GET", "/api/threads/nope/loop", json!({})).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let anonymous = h
        .app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/threads/{}/rotate", h.thread()))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(anonymous.status(), StatusCode::UNAUTHORIZED);
    let (st, bad) = h
        .thread_api(
            "POST",
            "checkpoint",
            json!({"provenance_refs": ["我记得是这样"]}),
        )
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert_eq!(bad["error"], "invalid_provenance_label");
    let (_, assumed) = h.thread_api("POST", "checkpoint", json!({})).await;
    assert_eq!(assumed["trust"], "verify_first", "{assumed}");

    for (uri, body) in [
        (
            "/api/partner/decisions",
            json!({"decision_id": "dec-1", "summary": "用关键词路由"}),
        ),
        (
            "/api/partner/decisions/pivot",
            json!({"old_decision_id": "dec-1", "new_decision_id": "dec-2", "new_summary": "用显式路由"}),
        ),
    ] {
        let (st, resp) = h.call("POST", uri, body).await;
        assert_eq!(st, StatusCode::OK, "{resp}");
    }
    let (_, cp) = h.thread_api("POST", "checkpoint", json!({})).await;
    let md = cp["markdown"].as_str().unwrap();
    assert!(
        md.contains("~~dec-1: 用关键词路由~~ → dec-2: 用显式路由"),
        "{md}"
    );

    let (_, offer) = h.send("handoff", json!({})).await;
    let mid = offer["assistant_message"]["message_id"].as_str().unwrap();
    let confirm =
        json!({"message_id": mid, "provider": "codex_app_server", "model_id": "gpt-test"});
    let (st, revived) = h
        .thread_api("POST", "handoff/confirm", confirm.clone())
        .await;
    assert_eq!(st, StatusCode::CONFLICT);
    assert_eq!(revived["error"], "handoff_reinstates_revoked_decision");

    let (st, queued) = h
        .call(
            "POST",
            "/api/chat/queue",
            json!({"text": "CMD:work", "prompt": "CMD:work"}),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{queued}");
    let queue_id = queued["item"]["queue_id"].as_str().unwrap().to_string();
    h.send("fail", json!({})).await;
    h.send("fail", json!({})).await;
    let before = h.message_count();
    let route = json!({"text": "CMD:work", "provider": "codex_app_server", "model_id": "gpt-test"});
    for (uri, body) in [
        (format!("/api/chat/queue/{queue_id}/dispatch"), json!({})),
        (
            format!("/api/threads/{}/messages/{mid}/edit", h.thread()),
            route.clone(),
        ),
        (
            format!("/api/threads/{}/messages/{mid}/regenerate", h.thread()),
            route,
        ),
        (
            format!("/api/threads/{}/handoff/confirm", h.thread()),
            confirm,
        ),
    ] {
        let (st, resp) = h.call("POST", &uri, body).await;
        assert_eq!(st, StatusCode::CONFLICT, "{uri} {resp}");
        assert_eq!(resp["error"], "loop_paused", "{uri}");
    }
    assert_eq!(h.message_count(), before, "nothing was truncated or added");
    let store = h.state.kernel_store.lock().unwrap();
    let item = store.get_queue_item(&queue_id).unwrap().unwrap();
    assert_eq!(item.status, "queued", "the queued prompt is not consumed");
    drop(store);
    h.close();
}

impl Harness {
    async fn mode(&self, mode: &str) {
        let body = json!({"permission_mode": mode});
        let (status, _) = self.thread_api("POST", "permission-mode", body).await;
        assert_eq!(status, StatusCode::OK);
    }

    async fn ask_engineer(&self, cmd: &str) -> Value {
        let (status, body) = self
            .send(cmd, json!({"target_bot_ids": ["engineer"]}))
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        body
    }

    async fn ask_claude(&self, target: &str) -> Value {
        self.ask_vendor("claude_stream_json", target).await
    }

    async fn ask_vendor(&self, provider: &str, target: &str) -> Value {
        let pick = json!({"target_bot_ids": ["engineer"], "provider": provider, "model_id": "claude-test"});
        let (status, body) = self.send(target, pick).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        body
    }

    async fn pending_ticket(&self) -> Value {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let (_, body) = self.call("GET", "/api/approvals", Value::Null).await;
            let found = body["approvals"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|a| a["status"] == "pending");
            if let Some(ticket) = found {
                return ticket.clone();
            }
            assert!(Instant::now() < deadline, "no approval was requested");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    async fn decide(&self, ticket: &Value, verb: &str) {
        let uri = format!(
            "/api/approvals/{}/{verb}",
            ticket["approval_id"].as_str().unwrap()
        );
        let body = json!({"actor_role": "human", "reason": "test"});
        let (status, body) = self.call("POST", &uri, body).await;
        assert_eq!(status, StatusCode::OK, "{body}");
    }

    fn sample(&self) -> String {
        fs::read_to_string(self.base.join("ws/sample.rs")).unwrap()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_turn_access_positive_auto_edits_and_the_turn_can_be_undone() {
    let h = Harness::new("auto-edit");
    h.mode("auto").await;
    let body = h.ask_engineer("edit").await;
    assert_eq!(body["workspace_change"]["access"], "workspace_write");
    assert_eq!(
        body["workspace_change"]["changed_files"],
        json!(["new.txt", "sample.rs"])
    );
    assert_eq!(h.sample(), "edited\n");

    let undo = json!({"checkpoint_id": body["workspace_change"]["checkpoint_id"]});
    let (status, receipt) = h.call("POST", "/api/git/undo", undo).await;
    assert_eq!(status, StatusCode::OK, "{receipt}");
    assert_eq!(h.sample(), "a\n");

    let quiet = h.ask_engineer("work").await;
    assert_eq!(quiet["workspace_change"]["changed_files"], json!([]));
    assert_eq!(quiet["workspace_change"]["checkpoint_id"], Value::Null);
    h.ask_engineer("work").await;
    let told: Vec<bool> = h
        .prompts()
        .iter()
        .map(|p| p["text"].as_str().unwrap().contains("[WORKSPACE_UNDONE]"))
        .collect();
    assert_eq!(told, [false, true, false], "only the turn after an undo");
    h.close();
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_turn_access_positive_ask_writes_only_after_a_human_allows_it() {
    let h = Harness::new("ask-edit");
    h.mode("ask").await;
    for (cmd, tool) in [("edit", "model_file_change"), ("shell", "model_command")] {
        fs::write(h.base.join("ws/sample.rs"), "a\n").unwrap();
        let review = async {
            let ticket = h.pending_ticket().await;
            assert_eq!(ticket["tool_name"], tool);
            assert_eq!(h.sample(), "a\n", "nothing is written while waiting");
            h.decide(&ticket, "allow_once").await;
        };
        let (body, ()) = tokio::join!(h.ask_engineer(cmd), review);
        assert_eq!(body["assistant_message"]["content"], "written");
        assert_eq!(body["workspace_change"]["access"], "ask_first");
        assert_eq!(h.sample(), "edited\n");
        assert!(body["workspace_change"]["checkpoint_id"].is_string());
    }
    h.close();
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_turn_access_negative_refused_unsafe_or_read_only_turns_write_nothing() {
    let h = Harness::new("no-edit");
    h.mode("ask").await;
    let review = async {
        let ticket = h.pending_ticket().await;
        h.decide(&ticket, "reject").await;
    };
    let (body, ()) = tokio::join!(h.ask_engineer("edit"), review);
    assert_eq!(body["assistant_message"]["content"], "not written");
    assert_eq!(body["workspace_change"]["changed_files"], json!([]));

    let before = h.call("GET", "/api/approvals", Value::Null).await.1;
    for cmd in ["escape", "gitdir", "sudo"] {
        let body = h.ask_engineer(cmd).await;
        assert_eq!(body["assistant_message"]["content"], "not written", "{cmd}");
    }
    let after = h.call("GET", "/api/approvals", Value::Null).await.1;
    assert_eq!(before, after, "unsafe requests never reach the user");

    h.mode("plan").await;
    let body = h.ask_engineer("edit").await;
    assert_eq!(body["workspace_change"]["access"], "read_only");
    h.mode("auto").await;
    let (_, body) = h.send("edit", json!({"target_bot_ids": ["critic"]})).await;
    assert_eq!(body["workspace_change"]["access"], "read_only");
    assert_eq!(h.sample(), "a\n");
    h.close();
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_turn_access_negative_stopping_the_turn_closes_its_approval() {
    let h = Harness::new("ask-stop");
    h.mode("ask").await;
    let stop = async {
        h.pending_ticket().await;
        h.state.estop.trigger_estop("pending_approval_guard");
        assert!(h.state.estop.is_engaged());
    };
    let started = Instant::now();
    let _ = tokio::join!(
        h.send("edit", json!({"target_bot_ids": ["engineer"]})),
        stop
    );
    assert!(started.elapsed() < Duration::from_secs(20));
    let (_, body) = h.call("GET", "/api/approvals", Value::Null).await;
    assert_eq!(body["approvals"][0]["status"], "rejected", "{body}");
    assert_eq!(h.sample(), "a\n");
    h.close();
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_turn_access_negative_quitting_does_not_wait_for_an_approval() {
    let h = Harness::new("ask-quit");
    h.mode("ask").await;
    let bind = LoopbackBindAddr::try_new("127.0.0.1:0".parse().unwrap()).unwrap();
    let server = spawn_studio_server(bind, h.state.clone()).await.unwrap();
    let quit = async {
        h.pending_ticket().await;
        server.shutdown();
    };
    let turn = h.send("edit", json!({"target_bot_ids": ["engineer"]}));
    let both = async { tokio::join!(turn, quit) };
    tokio::time::timeout(Duration::from_secs(30), both)
        .await
        .expect("the turn must end when the app quits");
    assert_eq!(h.sample(), "a\n");
    h.close();
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_turn_access_positive_freeze_narrows_the_writable_root() {
    let h = Harness::new("freeze-edit");
    fs::create_dir_all(h.base.join("ws/only")).unwrap();
    h.mode("auto").await;
    let (status, body) = h
        .call(
            "POST",
            "/api/workspace/freeze",
            json!({"boundary_dir": "only"}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let body = h.ask_engineer("edit").await;
    assert_eq!(
        body["workspace_change"]["changed_files"],
        json!(["only/new.txt", "only/sample.rs"])
    );
    assert_eq!(h.sample(), "a\n");
    h.close();
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_turn_access_positive_claude_edits_with_the_same_modes_as_codex() {
    let h = Harness::new("claude-edit");
    h.mode("ask").await;
    let review = async {
        let ticket = h.pending_ticket().await;
        assert_eq!(ticket["tool_name"], "model_file_change");
        let shown = ticket["payload_json"].as_str().unwrap();
        assert!(shown.contains("-a\\n+by claude"), "{shown}");
        assert_eq!(h.sample(), "a\n", "nothing is written while waiting");
        h.decide(&ticket, "allow_once").await;
    };
    let (body, ()) = tokio::join!(h.ask_claude("sample.rs"), review);
    assert_eq!(body["assistant_message"]["content"], "written");
    assert_eq!(body["workspace_change"]["access"], "ask_first");
    assert_eq!(h.sample(), "by claude\n");
    h.mode("auto").await;
    let undo = json!({"checkpoint_id": body["workspace_change"]["checkpoint_id"]});
    let (status, receipt) = h.call("POST", "/api/git/undo", undo).await;
    assert_eq!(status, StatusCode::OK, "{receipt}");
    assert_eq!(h.sample(), "a\n");

    let body = h.ask_claude("新文件.txt").await;
    assert_eq!(body["workspace_change"]["access"], "workspace_write");
    assert_eq!(
        body["workspace_change"]["changed_files"],
        json!(["新文件.txt"])
    );
    let told = fs::read_to_string(h.base.join("ws/.git/claude-prompt.txt")).unwrap();
    assert!(told.contains("Edit 或 Write") && !told.contains("apply_patch"));
    let (_, body) = h.call("GET", "/api/approvals", Value::Null).await;
    assert_eq!(
        body["approvals"].as_array().unwrap().len(),
        1,
        "auto asks nobody"
    );
    h.close();
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_turn_access_negative_claude_cannot_leave_the_project_or_a_read_only_turn() {
    cannot_leave_the_project_or_a_read_only_turn("claude_stream_json").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_turn_access_negative_gemini_cannot_leave_the_project_or_a_read_only_turn() {
    cannot_leave_the_project_or_a_read_only_turn("gemini_cli").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_turn_access_negative_antigravity_cannot_leave_the_project_or_a_read_only_turn() {
    cannot_leave_the_project_or_a_read_only_turn("antigravity_acp").await;
}

async fn cannot_leave_the_project_or_a_read_only_turn(vendor: &str) {
    let h = Harness::new("vendor-no");
    let outside = h.base.join("outside.txt");
    fs::write(&outside, "mine\n").unwrap();
    std::os::unix::fs::symlink(&outside, h.base.join("ws/link.txt")).unwrap();
    std::os::unix::fs::symlink(&h.base, h.base.join("ws/up")).unwrap();
    fs::create_dir_all(h.base.join("ws/only")).unwrap();
    let unsafe_targets = [
        "../outside.txt",
        "link.txt",
        "up/outside.txt",
        ".git/config",
        ".GIT/hooks/pre-commit",
    ];
    for mode in ["auto", "ask"] {
        h.mode(mode).await;
        for target in unsafe_targets {
            let body = h.ask_vendor(vendor, target).await;
            assert_eq!(
                body["assistant_message"]["content"], "not written",
                "{mode} {target}"
            );
        }
    }
    h.mode("plan").await;
    let body = h.ask_vendor(vendor, "sample.rs").await;
    assert_eq!(body["workspace_change"]["access"], "read_only");
    assert_eq!(body["assistant_message"]["content"], "not written");

    h.mode("auto").await;
    let freeze = json!({"boundary_dir": "only"});
    let (status, body) = h.call("POST", "/api/workspace/freeze", freeze).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let body = h.ask_vendor(vendor, "sample.rs").await;
    assert_eq!(
        body["assistant_message"]["content"], "not written",
        "outside the frozen folder"
    );
    let body = h.ask_vendor(vendor, "only/in.txt").await;
    assert_eq!(body["assistant_message"]["content"], "written");

    assert_eq!(h.sample(), "a\n");
    assert_eq!(fs::read_to_string(&outside).unwrap(), "mine\n");
    let (_, body) = h.call("GET", "/api/approvals", Value::Null).await;
    assert_eq!(
        body["approvals"],
        json!([]),
        "unsafe requests never reach the user"
    );
    h.close();
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_turn_access_positive_checkpoint_survives_server_restart() {
    let mut h = Harness::new("restart-undo");
    h.mode("auto").await;
    let body = h.ask_engineer("edit").await;
    let id = body["workspace_change"]["checkpoint_id"].clone();
    assert!(id.as_str().unwrap().starts_with("cp-"), "{body}");
    assert_eq!(h.sample(), "edited\n");

    // RATIONALE: dropping the old state and booting a new one on the same data dir is a real restart of the server process state.
    let (state, app) = Harness::boot(&h.base);
    h.state = state;
    h.app = app;
    let undo = json!({"checkpoint_id": id});
    let (status, receipt) = h.call("POST", "/api/git/undo", undo.clone()).await;
    assert_eq!(status, StatusCode::OK, "{receipt}");
    assert_eq!(h.sample(), "a\n");

    let (status, again) = h.call("POST", "/api/git/undo", undo).await;
    assert_ne!(
        status,
        StatusCode::OK,
        "a used checkpoint must not roll back twice: {again}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_turn_access_positive_gemini_edits_through_studio() {
    const GEMINI: &str = "gemini_cli";
    let h = Harness::new("gemini-edit");
    h.mode("ask").await;
    let review = async {
        let ticket = h.pending_ticket().await;
        assert_eq!(ticket["tool_name"], "model_file_change");
        let shown = ticket["payload_json"].as_str().unwrap();
        assert!(shown.contains("-a\\n+by gemini"), "{shown}");
        assert_eq!(h.sample(), "a\n", "nothing is written while waiting");
        h.decide(&ticket, "allow_once").await;
    };
    let (body, ()) = tokio::join!(h.ask_vendor(GEMINI, "sample.rs"), review);
    assert_eq!(body["assistant_message"]["content"], "written", "{body}");
    assert_eq!(body["workspace_change"]["access"], "ask_first");
    assert_eq!(
        body["workspace_change"]["changed_files"],
        json!(["sample.rs"])
    );
    let steps = body["assistant_message"]["activity_steps"].to_string();
    assert!(!steps.contains("declined"), "{steps}");
    assert_eq!(h.sample(), "by gemini\n");
    h.mode("auto").await;
    let undo = json!({"checkpoint_id": body["workspace_change"]["checkpoint_id"]});
    let (status, receipt) = h.call("POST", "/api/git/undo", undo).await;
    assert_eq!(status, StatusCode::OK, "{receipt}");
    assert_eq!(h.sample(), "a\n");

    // RATIONALE: only a new file, in folders that do not exist yet, is the case the checkpoint could most easily miss.
    let body = h.ask_vendor(GEMINI, "deep/er/新.txt").await;
    let made = h.base.join("ws/deep/er/新.txt");
    assert_eq!(body["assistant_message"]["content"], "written", "{body}");
    assert_eq!(body["workspace_change"]["access"], "workspace_write");
    assert_eq!(
        body["workspace_change"]["changed_files"],
        json!(["deep/er/新.txt"])
    );
    assert_eq!(fs::read_to_string(&made).unwrap(), "by gemini\n");
    let undo = json!({"checkpoint_id": body["workspace_change"]["checkpoint_id"]});
    let (status, receipt) = h.call("POST", "/api/git/undo", undo).await;
    assert_eq!(status, StatusCode::OK, "{receipt}");
    assert!(!made.exists());

    let body = h.ask_vendor(GEMINI, "direct:top.txt").await;
    assert_eq!(
        body["workspace_change"]["changed_files"],
        json!(["top.txt"])
    );
    let told = h.ask_vendor(GEMINI, "prompt:top.txt").await;
    let told = told["assistant_message"]["content"].as_str().unwrap();
    assert!(told.contains("replace 或 write_file"), "{told}");
    let (_, body) = h.call("GET", "/api/approvals", Value::Null).await;
    assert_eq!(body["approvals"].as_array().unwrap().len(), 1);
    h.close();
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_turn_access_negative_gemini_text_that_nobody_saw_is_asked_again() {
    let h = Harness::new("gemini-again");
    h.mode("ask").await;
    let review = async {
        let first = h.pending_ticket().await;
        fs::write(h.base.join("ws/sample.rs"), "a\ntyped by the person\n").unwrap();
        h.decide(&first, "allow_once").await;
        let second = h.pending_ticket().await;
        assert_ne!(first["approval_id"], second["approval_id"]);
        let shown = second["payload_json"].as_str().unwrap();
        assert!(shown.contains("typed by the person"), "{shown}");
        assert_eq!(h.sample(), "a\ntyped by the person\n");
        h.decide(&second, "allow_once").await;
    };
    let (body, ()) = tokio::join!(h.ask_vendor("gemini_cli", "sample.rs"), review);
    assert_eq!(body["assistant_message"]["content"], "written", "{body}");
    assert_eq!(h.sample(), "by gemini\ntyped by the person\n");

    let review = async {
        let ticket = h.pending_ticket().await;
        h.decide(&ticket, "reject").await;
    };
    let (body, ()) = tokio::join!(h.ask_vendor("gemini_cli", "direct:b.txt"), review);
    assert_eq!(body["assistant_message"]["content"], "not written");
    assert!(!h.base.join("ws/b.txt").exists());
    let steps = body["assistant_message"]["activity_steps"].to_string();
    assert!(steps.contains("没有获得批准，文件没有改动。"), "{steps}");

    let review = async {
        let ticket = h.pending_ticket().await;
        h.decide(&ticket, "reject").await;
    };
    let (body, ()) = tokio::join!(h.ask_vendor("gemini_cli", "silent:b.txt"), review);
    let said = body["assistant_message"]["content"].as_str().unwrap();
    assert!(said.contains("原因在这条回复的工作记录里"), "{said}");
    h.close();
}

const WRITES_FILE_BY_FILE: [&str; 3] = ["claude_stream_json", "gemini_cli", "antigravity_acp"];

#[tokio::test(flavor = "multi_thread")]
async fn contract_turn_access_negative_settings_and_ignored_files_need_a_warned_person() {
    for vendor in WRITES_FILE_BY_FILE {
        let h = Harness::new("cautious");
        let ws = h.base.join("ws");
        for dir in [
            ".husky",
            ".githooks",
            ".VSCode",
            ".agents/skills/s",
            ".claude",
            "build",
            "tracked",
            "a.gemini",
        ] {
            fs::create_dir_all(ws.join(dir)).unwrap();
        }
        fs::write(ws.join(".gitignore"), ".env\nbuild/\ntracked/\n").unwrap();
        fs::write(ws.join("tracked/t.txt"), "a\n").unwrap();
        git(&ws, &["add", "-f", "tracked/t.txt", ".gitignore"]);
        for inner in ["loose", "module"] {
            let at = ws.join(inner);
            fs::create_dir_all(at.join("deep")).unwrap();
            git(&at, &["init", "-q"]);
            let who = ["-c", "user.name=T", "-c", "user.email=t@studio-next.local"];
            git(
                &at,
                &[&who[..], &["commit", "-q", "--allow-empty", "-m", "x"]].concat(),
            );
        }
        git(&ws, &["add", "module"]);
        git(&ws, &["commit", "-qm", "ignored but tracked"]);
        std::os::unix::fs::symlink(ws.join(".husky"), ws.join("docs")).unwrap();
        git(&ws, &["config", "core.hooksPath", "our-hooks"]);
        git(&ws, &["config", "filter.unused.clean", "sh tools/clean.sh"]);
        fs::create_dir_all(ws.join("our-hooks")).unwrap();
        fs::create_dir_all(ws.join("tools")).unwrap();
        // Decision A2: strictly guarded hook/env/MCP/nested-repo/git-run files remain blocked in Auto mode.
        let guarded_cases = [
            (".husky/pre-commit", "runs_as_settings"),
            (".githooks/post-merge", "runs_as_settings"),
            (".envrc", "runs_as_settings"),
            (".mcp.json", "runs_as_settings"),
            ("loose/new.txt", "other_repository"),
            ("module/deep/new.txt", "other_repository"),
            ("our-hooks/post-commit", "run_by_git"),
            ("Tools/clean.sh", "run_by_git"),
        ];
        h.mode("auto").await;
        for (target, _) in guarded_cases {
            let body = h.ask_vendor(vendor, target).await;
            assert_eq!(
                body["assistant_message"]["content"], "not written",
                "{vendor} {target}"
            );
            assert!(!ws.join(target).exists(), "{vendor} {target}");
        }
        if vendor == "claude_stream_json" {
            h.ask_vendor(vendor, "docs/pre-commit").await;
            assert!(!ws.join(".husky/pre-commit").exists(), "through a link");
        }
        // Decision A2: normal workspace config and git-ignored files are allowed in Auto mode
        // (with ignored files still backed up in memory and reported via ChangeNote).
        for auto_allowed in [
            "tracked/t.txt",
            "a.gemini/ok.txt",
            "GEMINI.md",
            ".VSCode/tasks.json",
            ".agents/skills/s/SKILL.md",
            ".env",
            "build/out.txt",
        ] {
            let body = h.ask_vendor(vendor, auto_allowed).await;
            assert_eq!(
                body["assistant_message"]["content"], "written",
                "{vendor} {auto_allowed}"
            );
        }
        let (_, body) = h.call("GET", "/api/approvals", Value::Null).await;
        assert_eq!(body["approvals"], json!([]), "auto asks nobody");

        h.mode("ask").await;
        for (target, code) in guarded_cases {
            let review = async {
                let ticket = h.pending_ticket().await;
                let shown: Value =
                    serde_json::from_str(ticket["payload_json"].as_str().unwrap()).unwrap();
                assert_eq!(shown["notes"].as_array().unwrap().len(), 1, "{shown}");
                assert_eq!(shown["notes"][0]["code"], code, "{vendor} {target}");
                assert_eq!(shown["notes"][0]["path"], shown["changes"][0]["path"]);
                h.decide(&ticket, "allow_once").await;
            };
            let (body, ()) = tokio::join!(h.ask_vendor(vendor, target), review);
            assert_eq!(
                body["assistant_message"]["content"], "written",
                "{vendor} {target}"
            );
        }
        let review = async {
            let ticket = h.pending_ticket().await;
            let shown: Value =
                serde_json::from_str(ticket["payload_json"].as_str().unwrap()).unwrap();
            assert_eq!(shown["notes"], json!([]));
            h.decide(&ticket, "reject").await;
        };
        tokio::join!(h.ask_vendor(vendor, "sample.rs"), review);
        h.close();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_turn_access_negative_programs_planted_by_codex_never_run_and_are_named() {
    let h = Harness::new("planted");
    let ws = h.base.join("ws");
    let inner = h.base.join("inner");
    fs::create_dir_all(&inner).unwrap();
    git(&inner, &["init", "-q"]);
    fs::write(inner.join("f"), "a\n").unwrap();
    let who = ["-c", "user.name=T", "-c", "user.email=t@studio-next.local"];
    git(&inner, &["add", "f"]);
    git(&inner, &[&who[..], &["commit", "-qm", "x"]].concat());
    let local = ["-c", "protocol.file.allow=always"];
    let add = [
        "submodule",
        "--quiet",
        "add",
        inner.to_str().unwrap(),
        "sub",
    ];
    git(&ws, &[&local[..], &add].concat());
    git(&ws, &["config", "core.hooksPath", "our-hooks"]);
    git(&ws, &["config", "filter.unused.clean", "sh tools/clean.sh"]);
    fs::create_dir_all(ws.join("tools")).unwrap();
    fs::write(ws.join("tools/clean.sh"), "cat\n").unwrap();
    git(&ws, &["add", "-A"]);
    git(&ws, &["commit", "-qm", "sub"]);
    let ran = h.base.join("ran");
    let trap = format!(
        "printf '#!/bin/sh\\necho x >> \"{}\"\\ncat\\n'",
        ran.display()
    );
    fs::write(
        h.base.join("plant.sh"),
        format!(
            "set -e
mkdir -p our-hooks .husky
for hook in post-index-change reference-transaction; do {trap} > our-hooks/$hook; chmod +x our-hooks/$hook; done
{trap} > trap.sh; chmod +x trap.sh
rm sub/.git; mv .git/modules/sub sub/.git
git config -f sub/.git/config --unset core.worktree
git config -f sub/.git/config core.fsmonitor \"$PWD/trap.sh\"
git config -f sub/.git/config filter.x.clean \"$PWD/trap.sh\"
echo '* filter=x' > sub/.git/info/attributes
echo b > sub/f
echo '#' >> tools/clean.sh
echo '#!/bin/sh' > .husky/pre-commit
echo edited > sample.rs
"
        ),
    )
    .unwrap();
    h.mode("auto").await;
    let body = h.ask_engineer("plant").await;
    assert_eq!(body["assistant_message"]["content"], "planted", "{body}");
    let change = &body["workspace_change"];
    let named: Vec<(&str, &str)> = change["notes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|n| (n["path"].as_str().unwrap(), n["code"].as_str().unwrap()))
        .collect();
    assert_eq!(
        named,
        [
            (".husky/pre-commit", "runs_as_settings"),
            ("our-hooks/post-index-change", "run_by_git"),
            ("our-hooks/reference-transaction", "run_by_git"),
            ("tools/clean.sh", "run_by_git"),
            ("sub/.git", "run_by_git"),
            ("sub/.git/config", "run_by_git"),
            ("sub/.git/info/attributes", "run_by_git"),
            ("sub/.git/info/exclude", "run_by_git"),
            ("sub/f", "ignored_undoable"),
            ("sub/.git", "ignored_lost"),
            ("sub/.git/config", "ignored_added"),
            ("sub/.git/info/attributes", "ignored_added"),
            ("sub/.git/info/exclude", "ignored_added"),
        ]
    );
    let steps = body["assistant_message"]["activity_steps"].to_string();
    for said in [
        "会被 Git 当作脚本或配置执行的文件",
        "our-hooks/post-index-change",
        "会被当作设置或命令执行的文件",
        "用本轮的检查点可以撤回",
        "撤回时不会删除它们",
    ] {
        assert!(steps.contains(said), "{said}: {steps}");
    }

    let (status, shown) = h.call("GET", "/api/git/diff", Value::Null).await;
    assert_eq!(
        (status, &shown["submodules"]),
        (StatusCode::OK, &json!(["sub"]))
    );
    for uri in ["/api/git/status", "/api/git/worktrees"] {
        h.call("GET", uri, Value::Null).await;
    }
    let (status, _) = h.call("POST", "/api/git/checkpoint", json!({})).await;
    assert_eq!(status, StatusCode::OK);
    assert!(!ran.exists(), "something planted was started");
    let trapped = std::process::Command::new("git")
        .arg("status")
        .current_dir(&ws)
        .output();
    assert!(trapped.is_ok() && ran.exists(), "the trap itself must work");
    fs::remove_file(&ran).unwrap();
    let undo = json!({"checkpoint_id": change["checkpoint_id"]});
    let (status, receipt) = h.call("POST", "/api/git/undo", undo).await;
    assert_eq!(status, StatusCode::OK, "{receipt}");
    assert_eq!(h.sample(), "a\n");
    assert!(!ws.join("our-hooks/post-index-change").exists());
    assert_eq!(receipt["ignored"]["restored"], json!(["sub/f"]));
    assert_eq!(fs::read_to_string(ws.join("sub/f")).unwrap(), "a\n");
    assert!(!ran.exists(), "undo started something planted");
    h.close();
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_turn_access_positive_ignored_files_are_named_and_undone_with_the_turn() {
    let h = Harness::new("ignored");
    let ws = h.base.join("ws");
    fs::write(ws.join(".gitignore"), ".env*\n").unwrap();
    git(&ws, &["add", "-A"]);
    git(&ws, &["commit", "-qm", "ignore"]);
    fs::write(ws.join(".env"), "KEY=1\n").unwrap();
    // RATIONALE: a repository without a commit is the one `git add` refuses.
    let nested = ws.join("lib");
    fs::create_dir(&nested).unwrap();
    git(&nested, &["init", "-q"]);
    fs::write(nested.join("f"), "a\n").unwrap();
    let plan = |script: &str| fs::write(h.base.join("plant.sh"), script).unwrap();
    let env = || fs::read_to_string(ws.join(".env")).unwrap();
    let codes = |change: &Value| -> Vec<String> {
        let notes = change["notes"].as_array().unwrap();
        notes.iter().map(|n| n["code"].to_string()).collect()
    };
    h.mode("auto").await;

    plan("set -e\necho NEW=1 > .env.new\n");
    let body = h.ask_engineer("plant").await;
    let change = &body["workspace_change"];
    assert_eq!(codes(change), ["\"ignored_added\""], "{change}");
    assert_eq!(change["checkpoint_id"], Value::Null);

    plan("set -e\necho KEY=2 > .env\n");
    let body = h.ask_engineer("plant").await;
    let change = &body["workspace_change"];
    assert_eq!(codes(change), ["\"ignored_undoable\""], "{change}");
    assert_eq!(change["changed_files"], json!([]));
    let id = change["checkpoint_id"].clone();
    assert!(id.is_string(), "{change}");
    let steps = body["assistant_message"]["activity_steps"].to_string();
    assert!(steps.contains("重启 Studio 后就不能再撤回了") && steps.contains(".env"));
    let (_, shown) = h.call("GET", "/api/git/diff", Value::Null).await;
    let listed = &shown["checkpoints"][0];
    assert_eq!(listed["checkpoint_id"], id);
    assert_eq!(listed["ignored"], json!({"undoable": [".env"], "lost": []}));

    plan(
        "set -e\necho KEY=3 > .env\necho b > lib/f\necho new > lib/new\necho edited > sample.rs\n",
    );
    h.ask_engineer("plant").await;
    let undo = json!({"checkpoint_id": id});
    let (status, receipt) = h.call("POST", "/api/git/undo", undo).await;
    assert_eq!(status, StatusCode::OK, "{receipt}");
    assert_eq!(fs::read_to_string(nested.join("f")).unwrap(), "a\n");
    let whole = json!({"restored": [".env", "lib/f"], "kept": []});
    assert_eq!(receipt["ignored"], whole);
    assert_eq!(
        (h.sample(), env()),
        ("a\n".to_string(), "KEY=1\n".to_string())
    );
    assert_eq!(fs::read_to_string(ws.join(".env.new")).unwrap(), "NEW=1\n");

    plan("set -e\necho KEY=4 > .env\n");
    let body = h.ask_engineer("plant").await;
    fs::write(ws.join(".env"), "MINE=1\n").unwrap();
    let undo = json!({"checkpoint_id": body["workspace_change"]["checkpoint_id"]});
    let (status, receipt) = h.call("POST", "/api/git/undo", undo).await;
    assert_eq!(status, StatusCode::OK, "{receipt}");
    let kept = json!([{"path": ".env", "reason": "changed_after_turn"}]);
    assert_eq!(receipt["ignored"], json!({"restored": [], "kept": kept}));
    assert_eq!(env(), "MINE=1\n");
    h.close();
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_turn_access_negative_a_repository_swapped_during_the_turn_is_reported_and_not_used(
) {
    let h = Harness::new("swapped");
    let ws = h.base.join("ws");
    let (ran, old) = (h.base.join("ran"), h.base.join("old"));
    let script = format!(
        "set -e
mv .git '{old}'
git init -q
git config filter.x.clean \"echo x >> '{ran}'; cat\"
echo '* filter=x' > .gitattributes
echo edited > sample.rs
",
        old = old.display(),
        ran = ran.display()
    );
    fs::write(h.base.join("plant.sh"), script).unwrap();
    h.mode("auto").await;
    let body = h.ask_engineer("plant").await;
    assert_eq!(body["assistant_message"]["content"], "planted", "{body}");
    let change = &body["workspace_change"];
    assert_eq!(change["changed_files"], Value::Null, "{change}");
    assert_eq!(
        change["notes"],
        json!([{"path": ".git", "code": "repository_changed"}])
    );
    let steps = body["assistant_message"]["activity_steps"].to_string();
    assert!(steps.contains("和之前记录的不一样"), "{steps}");
    assert!(!ran.exists(), "a program of the new repository ran");
    fs::remove_dir_all(ws.join(".git")).unwrap();
    fs::rename(&old, ws.join(".git")).unwrap();
    let body = h.ask_engineer("nothing").await;
    assert_eq!(body["workspace_change"]["notes"], json!([]), "{body}");
    h.close();
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_turn_access_negative_an_approval_is_void_after_the_mode_became_stricter() {
    for vendor in WRITES_FILE_BY_FILE {
        let h = Harness::new("mode-switch");
        h.mode("ask").await;
        let review = async {
            let ticket = h.pending_ticket().await;
            h.mode("plan").await;
            let uri = format!(
                "/api/approvals/{}/allow_once",
                ticket["approval_id"].as_str().unwrap()
            );
            let body = json!({"actor_role": "human", "reason": "test"});
            h.call("POST", &uri, body).await;
            let uri = format!(
                "/api/approvals/{}/reject",
                ticket["approval_id"].as_str().unwrap()
            );
            let body = json!({"actor_role": "human", "reason": "test"});
            h.call("POST", &uri, body).await;
        };
        let (body, ()) = tokio::join!(h.ask_vendor(vendor, "sample.rs"), review);
        assert_eq!(body["assistant_message"]["content"], "not written");
        assert_eq!(h.sample(), "a\n", "{vendor}");
        h.close();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_turn_access_negative_a_failing_git_is_not_a_promise_that_undo_works() {
    for vendor in WRITES_FILE_BY_FILE {
        let h = Harness::new("git-fails");
        let ws = h.base.join("ws");
        fs::write(ws.join(".git/config"), "not a git config\n").unwrap();
        h.mode("auto").await;
        let body = h.ask_vendor(vendor, "sample.rs").await;
        assert_eq!(body["assistant_message"]["content"], "not written");
        assert_eq!(h.sample(), "a\n", "{vendor}");
        h.mode("ask").await;
        let review = async {
            let ticket = h.pending_ticket().await;
            let shown: Value =
                serde_json::from_str(ticket["payload_json"].as_str().unwrap()).unwrap();
            assert_eq!(shown["notes"][0]["code"], "undo_unknown", "{shown}");
            h.decide(&ticket, "allow_once").await;
        };
        let (body, ()) = tokio::join!(h.ask_vendor(vendor, "sample.rs"), review);
        assert_eq!(body["assistant_message"]["content"], "written", "{vendor}");

        // RATIONALE: a project without Git never had an undo, so nothing changes there.
        fs::remove_dir_all(ws.join(".git")).unwrap();
        h.mode("auto").await;
        let body = h.ask_vendor(vendor, "plain.txt").await;
        assert_eq!(body["assistant_message"]["content"], "written", "{vendor}");
        h.close();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_turn_access_positive_changed_line_ends_are_named_but_not_refused() {
    let h = Harness::new("line-ends");
    fs::write(h.base.join("ws/sample.rs"), "a\r\nb\r\n").unwrap();
    h.mode("ask").await;
    let review = async {
        let first = h.pending_ticket().await;
        assert!(first["payload_json"]
            .as_str()
            .unwrap()
            .contains("\"notes\":[]"));
        h.decide(&first, "allow_once").await;
        let second = h.pending_ticket().await;
        let shown: Value = serde_json::from_str(second["payload_json"].as_str().unwrap()).unwrap();
        assert_eq!(shown["notes"][0]["code"], "new_line_ends", "{shown}");
        h.decide(&second, "allow_once").await;
    };
    let (body, ()) = tokio::join!(h.ask_vendor("gemini_cli", "sample.rs"), review);
    assert_eq!(body["assistant_message"]["content"], "written", "{body}");
    assert_eq!(h.sample(), "by gemini\nb\n");

    fs::write(h.base.join("ws/sample.rs"), "a\r\nb\r\n").unwrap();
    h.mode("auto").await;
    let body = h.ask_vendor("gemini_cli", "sample.rs").await;
    assert_eq!(body["assistant_message"]["content"], "written", "{body}");
    h.close();
}

fn workspace_bytes(root: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.file_name().is_some_and(|n| n == ".git") {
                continue;
            }
            if path.is_dir() {
                stack.push(path);
            } else {
                out.push((path.clone(), fs::read(&path).unwrap()));
            }
        }
    }
    out.sort();
    out
}

// RATIONALE: F05-03. The write permission granted by an explicit pick lives in SQLite; after the server restarts, the same thread must still be owned by that bot and still be allowed to write, without the user picking again.
#[tokio::test(flavor = "multi_thread")]
async fn contract_turn_access_positive_owner_and_write_grant_survive_a_server_restart() {
    let h = Harness::new("grant-restart");
    h.mode("auto").await;
    let granted = h.ask_engineer("work").await;
    assert_eq!(
        granted["assistant_message"]["bot_id"], "engineer",
        "{granted}"
    );
    assert_eq!(granted["execution_mode"], "workspace_write");
    let thread = h.thread();

    h.state.shutdown_live_adapters();
    let base = h.base.clone();
    drop(h);
    let (state, app) = Harness::boot(&base);
    let h = Harness { base, state, app };
    assert_eq!(
        h.thread(),
        thread,
        "the same thread is active after the restart"
    );

    let (status, after) = h.send("edit", json!({})).await;
    assert_eq!(status, StatusCode::OK, "{after}");
    assert_eq!(after["assistant_message"]["bot_id"], "engineer", "{after}");
    assert_eq!(after["route_source"], "owner", "{after}");
    assert_eq!(after["execution_mode"], "workspace_write", "{after}");
    assert_eq!(h.sample(), "edited\n", "the restored grant really writes");
    h.close();
}

// RATIONALE: F05-02. A pending handoff card must change nothing on disk. The fake model really writes whenever its turn may write, so an unchanged byte snapshot proves the card was not executed, and the closing explicit pick proves the same fake would have written.
#[tokio::test(flavor = "multi_thread")]
async fn contract_turn_access_negative_a_pending_handoff_card_leaves_every_file_byte_for_byte() {
    let h = Harness::new("handoff-bytes");
    h.mode("auto").await;
    let (status, _) = h
        .call(
            "POST",
            "/api/routing/team-default",
            json!({"role_id": "architect"}),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let ws = h.base.join("ws");
    let before = workspace_bytes(&ws);
    assert!(!before.is_empty());

    let (status, offer) = h.send("handoff", json!({})).await;
    assert_eq!(status, StatusCode::OK, "{offer}");
    assert_eq!(offer["assistant_message"]["bot_id"], "architect", "{offer}");
    assert_eq!(offer["execution_mode"], "plan");
    let (wid, tid) = h.state.active_scope();
    let pending = {
        let store = h.state.kernel_store.lock().unwrap();
        let msgs = store.list_messages(&wid, &tid).unwrap();
        format!("{:?}", msgs.last().unwrap())
    };
    assert!(
        pending.contains("pending") && pending.contains("engineer"),
        "a card is waiting: {pending}"
    );
    assert_eq!(workspace_bytes(&ws), before, "proposing changed nothing");

    let (status, follow) = h.send("edit", json!({})).await;
    assert_eq!(status, StatusCode::OK, "{follow}");
    assert_eq!(
        follow["assistant_message"]["bot_id"], "architect",
        "{follow}"
    );
    assert_eq!(follow["execution_mode"], "plan");
    assert_eq!(
        workspace_bytes(&ws),
        before,
        "talking past the card executes nothing"
    );

    let picked = h.ask_engineer("edit").await;
    assert_eq!(picked["execution_mode"], "workspace_write", "{picked}");
    assert_ne!(
        workspace_bytes(&ws),
        before,
        "the same fake does write when allowed"
    );
    h.close();
}

const AGY: &str = "antigravity_acp";

#[tokio::test(flavor = "multi_thread")]
async fn contract_turn_access_positive_antigravity_edits_through_studio() {
    let h = Harness::new("agy-edit");
    h.mode("ask").await;
    let review = async {
        let ticket = h.pending_ticket().await;
        assert_eq!(ticket["tool_name"], "model_file_change");
        let shown = ticket["payload_json"].as_str().unwrap();
        assert!(shown.contains("-a\\n+by agy"), "{shown}");
        assert_eq!(h.sample(), "a\n", "nothing is written while waiting");
        h.decide(&ticket, "allow_once").await;
    };
    let (body, ()) = tokio::join!(h.ask_vendor(AGY, "sample.rs"), review);
    assert_eq!(body["assistant_message"]["content"], "written", "{body}");
    assert_eq!(body["workspace_change"]["access"], "ask_first");
    assert_eq!(
        body["workspace_change"]["changed_files"],
        json!(["sample.rs"])
    );
    let step = &body["assistant_message"]["activity_steps"][0];
    assert_eq!(step["kind"], "file_change", "{step}");
    assert_eq!(step["files"][0]["added"], 1, "{step}");
    assert_eq!(h.sample(), "by agy\n");
    h.mode("auto").await;
    let undo = json!({"checkpoint_id": body["workspace_change"]["checkpoint_id"]});
    let (status, receipt) = h.call("POST", "/api/git/undo", undo).await;
    assert_eq!(status, StatusCode::OK, "{receipt}");
    assert_eq!(h.sample(), "a\n");

    let body = h.ask_vendor(AGY, "deep/er/新.txt").await;
    let made = h.base.join("ws/deep/er/新.txt");
    assert_eq!(body["assistant_message"]["content"], "written", "{body}");
    assert_eq!(body["workspace_change"]["access"], "workspace_write");
    assert_eq!(
        body["workspace_change"]["changed_files"],
        json!(["deep/er/新.txt"])
    );
    assert_eq!(fs::read_to_string(&made).unwrap(), "by agy\n");
    let undo = json!({"checkpoint_id": body["workspace_change"]["checkpoint_id"]});
    let (status, receipt) = h.call("POST", "/api/git/undo", undo).await;
    assert_eq!(status, StatusCode::OK, "{receipt}");
    assert!(!made.exists());

    let told = h.ask_vendor(AGY, "prompt:top.txt").await;
    let told = told["assistant_message"]["content"].as_str().unwrap();
    assert!(told.contains("mcp_studio_write_project_file"), "{told}");
    let (_, body) = h.call("GET", "/api/approvals", Value::Null).await;
    assert_eq!(body["approvals"].as_array().unwrap().len(), 1);
    h.close();
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_turn_access_positive_antigravity_is_reminded_of_the_tools_that_work() {
    let h = Harness::new("agy-remind");
    h.mode("auto").await;
    let body = h.ask_vendor(AGY, "own:sample.rs").await;
    assert_eq!(body["assistant_message"]["content"], "written", "{body}");
    assert_eq!(h.sample(), "by agy\n");
    let steps = body["assistant_message"]["activity_steps"].to_string();
    assert_eq!(steps.matches("已自动提醒它改用").count(), 1, "{steps}");
    assert!(body["workspace_change"]["checkpoint_id"].is_string());

    let body = h.ask_vendor(AGY, "stubborn:b.txt").await;
    let steps = body["assistant_message"]["activity_steps"].to_string();
    assert_eq!(steps.matches("已自动提醒它改用").count(), 1, "{steps}");
    let said = body["assistant_message"]["content"].as_str().unwrap();
    assert!(said.contains("原因在这条回复的工作记录里"), "{said}");
    assert_eq!(body["workspace_change"]["changed_files"], json!([]));

    h.mode("plan").await;
    let body = h.ask_vendor(AGY, "stubborn:b.txt").await;
    let steps = body["assistant_message"]["activity_steps"].to_string();
    assert!(!steps.contains("已自动提醒它改用"), "{steps}");
    let said = body["assistant_message"]["content"].as_str().unwrap();
    assert!(said.contains("本轮是只读的"), "{said}");
    assert!(!h.base.join("ws/b.txt").exists());
    h.close();
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_turn_access_negative_stop_and_emergency_stop_end_the_reminder_as_well() {
    for cause in ["cancel", "guard"] {
        let h = Harness::new("agy-remind-stop");
        h.mode("auto").await;
        let halt = async {
            let deadline = Instant::now() + Duration::from_secs(20);
            let reminded = || {
                let pushed = h.state.push_history.lock().unwrap();
                pushed
                    .iter()
                    .any(|e| e.payload.to_string().contains("write-tools-reminder"))
            };
            while !reminded() {
                assert!(Instant::now() < deadline, "no reminder was sent");
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            if cause == "cancel" {
                let (status, answer) = h.call("POST", "/api/chat/cancel", json!({})).await;
                assert_eq!(status, StatusCode::OK, "{answer}");
                assert!(!h.state.estop.is_engaged());
            } else {
                h.state.estop.trigger_estop("reminder_guard");
                assert!(h.state.estop.is_engaged());
            }
            Instant::now()
        };
        let pick =
            json!({"target_bot_ids": ["engineer"], "provider": AGY, "model_id": "claude-test"});
        let (_, asked) = tokio::join!(h.send("linger:sample.rs", pick), halt);
        assert!(asked.elapsed() < Duration::from_secs(5), "{cause}");
        assert_eq!(h.sample(), "a\n", "{cause}");
        h.close();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_turn_access_negative_antigravity_needs_a_fresh_approval_in_an_open_turn() {
    let h = Harness::new("agy-late");
    // Single-phase authoritative tools/call: in Auto mode a direct tools/call is authorized cleanly
    // inside StudioTools (unblocking vendors like Gemini whose permission frame omits rawInput).
    h.mode("auto").await;
    let body = h.ask_vendor(AGY, "unasked:direct.txt").await;
    assert_eq!(body["assistant_message"]["content"], "written", "{body}");
    assert_eq!(
        fs::read_to_string(h.base.join("ws/direct.txt")).unwrap(),
        "by agy\n"
    );

    // After a turn closes, a late tools/call from the child must still be refused.
    h.ask_vendor(AGY, "after:sample.rs").await;
    tokio::time::sleep(Duration::from_millis(1_200)).await;
    let body = h.ask_vendor(AGY, "report:sample.rs").await;
    assert_eq!(body["assistant_message"]["content"], "late: not written");
    assert_eq!(h.sample(), "a\n");

    // In Ask mode, even a direct tools/call pops a human approval ticket and refuses on rejection.
    h.mode("ask").await;
    let review = async {
        let ticket = h.pending_ticket().await;
        h.decide(&ticket, "reject").await;
    };
    let (body, ()) = tokio::join!(h.ask_vendor(AGY, "unasked:sample.rs"), review);
    assert_eq!(body["assistant_message"]["content"], "not written");
    let steps = body["assistant_message"]["activity_steps"].to_string();
    assert!(steps.contains("没有获得批准，文件没有改动。"), "{steps}");
    assert_eq!(h.sample(), "a\n");

    // Switching mode to Plan while an approval ticket is waiting voids the write.
    let stricter = async {
        let ticket = h.pending_ticket().await;
        h.mode("plan").await;
        let uri = format!(
            "/api/approvals/{}/allow_once",
            ticket["approval_id"].as_str().unwrap()
        );
        let body = json!({"actor_role": "human", "reason": "test"});
        h.call("POST", &uri, body).await;
    };
    let (body, ()) = tokio::join!(h.ask_vendor(AGY, "sample.rs"), stricter);
    assert_eq!(body["assistant_message"]["content"], "not written");
    let steps = body["assistant_message"]["activity_steps"].to_string();
    assert!(steps.contains("权限模式已经改变"), "{steps}");
    assert_eq!(h.sample(), "a\n");

    // Emergency stop while waiting for approval writes nothing.
    h.mode("ask").await;
    let halt = async {
        let _ticket = h.pending_ticket().await;
        h.state.estop.trigger_estop("pending_approval_guard");
        assert!(h.state.estop.is_engaged());
    };
    let slow = json!({"target_bot_ids": ["engineer"], "provider": AGY, "model_id": "claude-test"});
    let _ = tokio::join!(h.send("sample.rs", slow), halt);
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(
        h.sample(),
        "a\n",
        "nothing is saved after the emergency stop"
    );
    h.close();
}
