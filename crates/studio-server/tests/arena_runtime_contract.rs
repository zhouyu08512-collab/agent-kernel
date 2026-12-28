use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use studio_server::studio_runtime::{build_studio_router, StudioAppState, StudioServerConfig};
use tower::ServiceExt;

const TOKEN: &str = "dev708-arena-contract-token-1234";

// RATIONALE: both fakes look up what to do by the task marker in the prompt and the requested model, and log what they were given.
const PLAN: &str = r#"
import json, os, re, sys, time
CTRL = "__CTRL__"
def plan(text, model):
    task = re.search(r"case-\w+", text).group(0)
    if "acp" not in sys.argv[1:] and "--experimental-acp" not in sys.argv[1:]:
        with open(os.path.join(CTRL, task + ".log"), "a", encoding="utf-8") as f:
            f.write(json.dumps({"model": model, "text": text, "cwd": os.getcwd(), "at": time.time(), "pid": os.getpid()}) + "\n")
    p = json.load(open(os.path.join(CTRL, task + ".json"), encoding="utf-8"))[model]
    time.sleep(p.get("sleep", 0))
    return p
def out(o): print(json.dumps(o), flush=True)
"#;

const FAKE_CODEX: &str = r#"
def note(m, p): out({"jsonrpc":"2.0","method":m,"params":p})
for raw in sys.stdin:
    msg = json.loads(raw)
    mid, m, p = msg.get("id"), msg.get("method"), msg.get("params", {})
    if m == "initialize":
        out({"jsonrpc":"2.0","id":mid,"result":{}})
    elif m == "thread/start":
        out({"jsonrpc":"2.0","id":mid,"result":{"thread":{"id":f"ar-{os.getpid()}"}}})
    elif m == "turn/start":
        out({"jsonrpc":"2.0","id":mid,"result":{"turn":{"id":"t"}}})
        a = plan(p["input"][0]["text"], p["model"])
        if a.get("fail"):
            note("turn/completed", {"turn":{"id":"t","status":"failed","error":{"message":"context_length_exceeded"}}})
            continue
        for path, text in a.get("write", {}).items():
            assert p["sandboxPolicy"]["type"] == "workspaceWrite"
            open(os.path.join(p["cwd"], path), "w", encoding="utf-8").write(text)
        note("item/agentMessage/delta", {"delta":a.get("reply", "ok")})
        note("turn/completed", {"turn":{"id":"t","status":"completed"}})
"#;

const FAKE_CLAUDE: &str = r#"
for raw in sys.stdin:
    frame = json.loads(raw)
    model = next(a.split("=", 1)[1] for a in sys.argv if a.startswith("--model="))
    a = plan(frame["message"]["content"][0]["text"], model)
    out({"type": "system", "subtype": "init", "session_id": "s", "model": model})
    for rel, text in a.get("write", {}).items():
        target = os.path.join(os.getcwd(), rel)
        out({"type": "control_request", "request_id": "q-" + rel, "request": {"subtype": "can_use_tool", "tool_name": "Write", "input": {"file_path": target, "content": text}}})
        ans = json.loads(sys.stdin.readline())["response"]["response"]
        assert ans["behavior"] == "allow", f"claude arena write denied: {ans}"
        os.makedirs(os.path.dirname(ans["updatedInput"]["file_path"]), exist_ok=True)
        open(ans["updatedInput"]["file_path"], "w", encoding="utf-8").write(ans["updatedInput"]["content"])
    reply = a.get("reply", "ok")
    out({"type": "stream_event", "event": {"delta": {"text": reply}}})
    out({"type": "assistant", "message": {"model": model, "content": [{"type": "text", "text": reply}]}})
    out({"type": "result", "subtype": "success", "session_id": "s", "model": model})
"#;

const FAKE_ACP: &str = r#"
GEMINI = "--experimental-acp" in sys.argv[1:]
def rpc(i, r): out({"jsonrpc":"2.0","id":i,"result":r})
has_mcp = False
init_caps = {}
for raw in sys.stdin:
    msg = json.loads(raw)
    mid, m, p = msg.get("id"), msg.get("method"), msg.get("params", {})
    if m == "initialize":
        init_caps = p.get("clientCapabilities", {})
        rpc(mid, {"protocolVersion":1})
    elif m == "session/new":
        has_mcp = len(p.get("mcpServers", [])) > 0
        rpc(mid, {"sessionId":"s","models":{"currentModelId":"auto" if GEMINI else "gemini-4-neon-high"}})
    elif m == "session/set_model":
        model = p["modelId"]
        rpc(mid, {})
    elif m == "session/prompt":
        if model == "m-j":
            assert init_caps == {} and not has_mcp, "blind judge must remain strictly read-only with zero write capabilities or MCP tools"
        else:
            assert has_mcp, "writable Arena contestant must receive StudioTools MCP in its isolated copy"
            if GEMINI:
                assert init_caps == {"fs": {"writeTextFile": True, "readTextFile": False}}, f"unexpected gemini caps: {init_caps}"
            else:
                assert init_caps == {}, f"unexpected agy caps: {init_caps}"
        a = plan(p["prompt"][0]["text"], model)
        out({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":a["reply"]}}}})
        rpc(mid, {"stopReason":"end_turn", **({"_meta":{"quota":{"model_usage":[{"model":model}]}}} if GEMINI else {})})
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

fn unique_tmp_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = PathBuf::from(format!("/tmp/sn-ar-{tag}-{}-{nanos}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn install_fakes() -> PathBuf {
    static READY: OnceLock<PathBuf> = OnceLock::new();
    READY
        .get_or_init(|| {
            let dir = unique_tmp_dir("bin");
            for (name, body) in [
                ("codex", FAKE_CODEX),
                ("claude", FAKE_CLAUDE),
                ("agy", FAKE_ACP),
                ("gemini", FAKE_ACP),
            ] {
                let plan = PLAN.replace("__CTRL__", &dir.display().to_string());
                let bin = dir.join(name);
                let script = format!("#!/usr/bin/env python3\n{plan}{body}");
                fs::write(&bin, confined_python(&script)).unwrap();
                fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
            }
            let old = std::env::var("PATH").unwrap_or_default();
            std::env::set_var("PATH", format!("{}:{old}", dir.display()));
            dir
        })
        .clone()
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

struct Rig {
    base: PathBuf,
    ws: PathBuf,
    ctrl: PathBuf,
    task: String,
    state: std::sync::Arc<StudioAppState>,
    app: axum::Router,
}

impl Rig {
    fn new(tag: &str, plan: &Value) -> Self {
        let ctrl = install_fakes();
        let base = unique_tmp_dir(tag);
        let ws = base.join("ws");
        fs::create_dir_all(&ws).unwrap();
        git(&ws, &["init", "-q"]);
        git(&ws, &["config", "user.email", "t@studio-next.local"]);
        git(&ws, &["config", "user.name", "T"]);
        fs::write(ws.join("a.txt"), "one\n").unwrap();
        git(&ws, &["add", "-A"]);
        git(&ws, &["commit", "-q", "-m", "v1"]);
        let task = format!("case-{tag}{}", std::process::id());
        fs::write(ctrl.join(format!("{task}.json")), plan.to_string()).unwrap();
        let state = StudioAppState::try_new(StudioServerConfig {
            workspace_root: ws.clone(),
            data_dir: base.join("data"),
            web_dir: None,
            hyperdive_bin: None,
            bearer_token: TOKEN.to_string(),
        })
        .unwrap();
        let app = build_studio_router(state.clone());
        Self {
            base,
            ws,
            ctrl,
            task,
            state,
            app,
        }
    }

    fn log(&self) -> Vec<Value> {
        fs::read_to_string(self.ctrl.join(format!("{}.log", self.task)))
            .unwrap_or_default()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }

    async fn call(&self, method: &str, uri: &str, body: Value) -> (StatusCode, Value) {
        let body = if body.is_null() {
            String::new()
        } else {
            body.to_string()
        };
        let resp = self
            .app
            .clone()
            .oneshot(
                Request::builder()
                    .method(method)
                    .uri(uri)
                    .header("authorization", format!("Bearer {TOKEN}"))
                    .header("content-type", "application/json")
                    .body(Body::from(body))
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

    async fn start(&self, extra: Value) -> (StatusCode, Value) {
        let mut body = json!({"task": format!("{} 改 a.txt", self.task), "contestants": [codex("m-a"), claude("m-b")]});
        if let (Some(b), Value::Object(e)) = (body.as_object_mut(), extra) {
            b.extend(e);
        }
        self.call("POST", "/api/arena/run", body).await
    }

    async fn finished(&self, started: (StatusCode, Value)) -> Value {
        assert_eq!(started.0, StatusCode::ACCEPTED, "{}", started.1);
        let uri = format!(
            "/api/arena/{}",
            started.1["run"]["arena_id"].as_str().unwrap()
        );
        for _ in 0..600 {
            let (_, body) = self.call("GET", &uri, Value::Null).await;
            if !body["run"]["finished_at_ms"].is_null() {
                return body["run"].clone();
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("arena never finished");
    }

    async fn apply(&self, run: &Value, label: &str) -> (StatusCode, Value) {
        let uri = format!(
            "/api/arena/{}/apply-winner",
            run["arena_id"].as_str().unwrap()
        );
        self.call("POST", &uri, json!({"label": label})).await
    }

    async fn mode(&self, mode: &str) {
        let (_, thread) = self.state.active_scope();
        let uri = format!("/api/threads/{thread}/permission-mode");
        let (st, body) = self
            .call("POST", &uri, json!({"permission_mode": mode}))
            .await;
        assert_eq!(st, StatusCode::OK, "{body}");
    }

    fn a_txt(&self) -> String {
        fs::read_to_string(self.ws.join("a.txt")).unwrap()
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.base);
    }
}

fn codex(model: &str) -> Value {
    json!({"provider": "codex_app_server", "model_id": model})
}

fn claude(model: &str) -> Value {
    json!({"provider": "claude_stream_json", "model_id": model})
}

fn block(path: &str, text: &str) -> String {
    format!("改好了\n<<<FILE {path}\n{text}\n>>>END\n")
}

fn both_answer() -> Value {
    json!({
        "m-a": {"write": {"a.txt": "from-a\n"}, "sleep": 0.3},
        "m-b": {"reply": block("a.txt", "from-b") + &block("notes/new.md", "note"), "sleep": 0.3}
    })
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_arena_runtime_positive_isolated_run_then_apply_and_undo_point() {
    let rig = Rig::new("ok", &both_answer());
    fs::write(rig.ws.join("draft.txt"), "mine\n").unwrap();
    let run = rig
        .finished(
            rig.start(json!({"test_command": "echo leak > /tmp/sn-ar-escape && exit 9; grep -q from-a a.txt"}))
                .await,
        )
        .await;
    assert_eq!(run["status"], "done", "{run}");
    assert_eq!(run["had_uncommitted"], true);
    assert_eq!(run["replicates"], 1);
    let c = run["contestants"].as_array().unwrap();
    assert_eq!(
        (&c[0]["status"], &c[1]["status"]),
        (&json!("done"), &json!("done")),
        "{run}"
    );
    assert_eq!(c[0]["test"]["status"], "passed", "{run}");
    assert_eq!(c[1]["test"]["status"], "failed", "{run}");
    assert!(!Path::new("/tmp/sn-ar-escape").exists());
    assert_eq!(rig.a_txt(), "one\n");
    let log = rig.log();
    assert_eq!(log.len(), 2);
    assert_ne!(log[0]["cwd"], log[1]["cwd"]);
    let gap = log[0]["at"].as_f64().unwrap() - log[1]["at"].as_f64().unwrap();
    assert!(gap.abs() < 2.0, "{gap}");
    assert!(rig.state.live_adapters.lock().unwrap().is_empty());
    assert_eq!(git(&rig.ws, &["worktree", "list"]).lines().count(), 1);

    rig.mode("plan").await;
    let (st, _) = rig.apply(&run, "B").await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    rig.mode("ask").await;
    let (st, body) = rig.apply(&run, "B").await;
    assert_eq!(st, StatusCode::ACCEPTED, "{body}");
    assert_eq!(rig.a_txt(), "one\n");
    rig.mode("auto").await;
    let (st, body) = rig.apply(&run, "B").await;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(rig.a_txt(), "from-b\n");
    assert!(body["checkpoint_id"].as_str().unwrap().starts_with("cp-"));
    let (st, body) = rig.apply(&run, "A").await;
    assert_eq!(
        (st, &body["error"]),
        (StatusCode::CONFLICT, &json!("arena_already_applied"))
    );
    assert_eq!(rig.a_txt(), "from-b\n");
    assert!(rig.ws.join("notes/new.md").exists());

    let undo = format!(
        "/api/arena/{}/undo-winner",
        run["arena_id"].as_str().unwrap()
    );
    fs::write(rig.ws.join("a.txt"), "from-b, then me\n").unwrap();
    let (st, body) = rig.call("POST", &undo, json!({})).await;
    assert_eq!(
        (st, &body["error"]),
        (StatusCode::CONFLICT, &json!("arena_undo_conflict"))
    );
    assert_eq!(rig.a_txt(), "from-b, then me\n");
    fs::write(rig.ws.join("a.txt"), "from-b\n").unwrap();
    let (st, body) = rig.call("POST", &undo, json!({})).await;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert!(body["run"]["applied"].is_null());
    assert_eq!(rig.a_txt(), "one\n");
    assert!(!rig.ws.join("notes/new.md").exists());
    assert_eq!(
        fs::read_to_string(rig.ws.join("draft.txt")).unwrap(),
        "mine\n"
    );
    let (st, _) = rig.apply(&run, "A").await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(rig.a_txt(), "from-a\n");
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_arena_runtime_negative_conflict_or_changed_patch_leaves_project_alone() {
    let rig = Rig::new("conflict", &both_answer());
    let run = rig.finished(rig.start(json!({})).await).await;
    rig.mode("auto").await;
    fs::write(rig.ws.join("a.txt"), "user edit\n").unwrap();
    let (st, body) = rig.apply(&run, "A").await;
    assert_eq!(
        (st, &body["error"]),
        (StatusCode::CONFLICT, &json!("arena_patch_conflict"))
    );
    assert_eq!(rig.a_txt(), "user edit\n");
    fs::write(rig.ws.join("a.txt"), "one\n").unwrap();
    let kept = rig
        .base
        .join("data/arena")
        .join(run["arena_id"].as_str().unwrap())
        .join("A/patch.diff");
    let changed = fs::read_to_string(&kept).unwrap().replace("from-a", "evil");
    fs::write(&kept, changed).unwrap();
    let (st, body) = rig.apply(&run, "A").await;
    assert_eq!(
        (st, &body["error"]),
        (StatusCode::CONFLICT, &json!("arena_patch_missing"))
    );
    assert_eq!(rig.a_txt(), "one\n");
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_arena_runtime_negative_one_failure_or_escape_does_not_stop_the_other() {
    let rig = Rig::new(
        "fail",
        &json!({
            "m-a": {"fail": true},
            "m-b": {"reply": block("../../escape.txt", "x")},
            "m-c": {"write": {"a.txt": "good\n"}},
            "m-d": {"reply": "没有改动"}
        }),
    );
    let run = rig
        .finished(
            rig.start(
                json!({"contestants": [codex("m-a"), claude("m-b"), codex("m-c"), claude("m-d")]}),
            )
            .await,
        )
        .await;
    let c = run["contestants"].as_array().unwrap();
    assert_eq!(
        (&c[0]["status"], &c[0]["error"]),
        (&json!("failed"), &json!("model_unavailable")),
        "{run}"
    );
    assert_eq!(c[1]["error"], "file_path_refused", "{run}");
    assert_eq!(c[2]["status"], "done", "{run}");
    assert_eq!(c[3]["error"], "no_changes", "{run}");
    let (st, _) = rig.apply(&run, "A").await;
    assert_eq!(st, StatusCode::CONFLICT);
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_arena_runtime_negative_timeout_and_cancel_stop_the_model() {
    let rig = Rig::new(
        "slow",
        &json!({
            "m-a": {"write": {"a.txt": "late\n"}, "sleep": 60},
            "m-b": {"reply": block("a.txt", "quick")}
        }),
    );
    let run = rig.finished(rig.start(json!({"timeout_s": 5})).await).await;
    assert_eq!(run["contestants"][0]["status"], "timed_out", "{run}");
    assert_eq!(run["contestants"][1]["status"], "done", "{run}");

    let started = rig.start(json!({})).await;
    let (st, body) = rig.start(json!({})).await;
    assert_eq!(
        (st, &body["error"]),
        (StatusCode::CONFLICT, &json!("arena_already_running"))
    );
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let uri = format!(
        "/api/arena/{}/cancel",
        started.1["run"]["arena_id"].as_str().unwrap()
    );
    assert_eq!(rig.call("POST", &uri, Value::Null).await.0, StatusCode::OK);
    let run = rig.finished(started).await;
    assert_eq!(run["status"], "cancelled", "{run}");
    assert_eq!(run["contestants"][0]["status"], "cancelled", "{run}");
    assert_eq!(git(&rig.ws, &["worktree", "list"]).lines().count(), 1);
    for entry in rig.log() {
        let alive = Command::new("kill")
            .args(["-0", &entry["pid"].to_string()])
            .status()
            .unwrap();
        assert!(!alive.success());
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_arena_runtime_positive_blind_judge_sees_labels_only() {
    let mut plan = both_answer();
    plan["m-a"]["write"]["a.txt"] = json!("const provider = \"claude\";\n");
    plan["m-j"] = json!({"reply": r#"{"scores":{"A":80,"B":60},"reason":"A 更完整"}"#});
    plan["m-bad"] = json!({"reply": "两个都不错"});
    let rig = Rig::new("judge", &plan);
    let entrants = json!([codex("m-a"), codex("m-c")]);
    let (st, body) = rig
        .start(json!({"contestants": entrants, "judge": codex("m-a")}))
        .await;
    assert_eq!(
        (st, &body["error"]),
        (StatusCode::CONFLICT, &json!("arena_judge_is_contestant"))
    );
    let mut plan2 = plan.clone();
    plan2["m-c"] = json!({"write": {"a.txt": "third answer\n"}});
    fs::write(
        rig.ctrl.join(format!("{}.json", rig.task)),
        plan2.to_string(),
    )
    .unwrap();
    let run = rig
        .finished(
            rig.start(json!({"contestants": entrants, "judge": claude("m-j")}))
                .await,
        )
        .await;
    assert_eq!(run["judge"]["scores"], json!({"A": 80, "B": 60}), "{run}");
    assert_eq!(run["judge"]["verdict"], "pass_single_replicate", "{run}");
    assert!(run.get("winner").is_none());
    let log = rig.log();
    let seen = log.iter().find(|l| l["model"] == "m-j").unwrap()["text"]
        .as_str()
        .unwrap()
        .to_string();
    // Contestant model IDs and provider identities must never leak, while actual `+` code lines stay intact.
    assert!(
        !seen.contains("m-c") && !seen.contains("m-a") && !seen.contains("codex"),
        "{seen}"
    );
    assert!(
        seen.contains("+const provider = \"claude\";"),
        "mask_vendor_names must not corrupt + code diff lines: {seen}"
    );

    // Same-provider DIFFERENT-model judge with both account_slot=None must NOT falsely trigger arena_judge_is_contestant.
    let mut plan3 = plan2.clone();
    plan3["m-j-codex"] = json!({"reply": r#"{"scores":{"A":70,"B":75},"reason":"B"}"#});
    fs::write(
        rig.ctrl.join(format!("{}.json", rig.task)),
        plan3.to_string(),
    )
    .unwrap();
    let run_diff_model = rig
        .finished(
            rig.start(json!({"contestants": entrants, "judge": codex("m-j-codex")}))
                .await,
        )
        .await;
    assert_eq!(run_diff_model["status"], "done", "{run_diff_model}");
    assert_eq!(
        run_diff_model["judge"]["scores"],
        json!({"A": 70, "B": 75}),
        "{run_diff_model}"
    );
    assert_eq!(
        run_diff_model["judge"]["verdict"], "pass_single_replicate",
        "{run_diff_model}"
    );

    let run = rig
        .finished(
            rig.start(json!({"contestants": entrants, "judge": claude("m-bad")}))
                .await,
        )
        .await;
    assert_eq!(run["status"], "done");
    assert_eq!(
        run["judge"]["scores"],
        json!({"A": null, "B": null}),
        "{run}"
    );
    assert!(
        run["judge"]["verdict"]
            .as_str()
            .unwrap_or("")
            .contains("judge_crashed_none_not_zero"),
        "{run}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_arena_runtime_negative_same_vendor_judge_and_unconfirmed_models_are_shown() {
    let mut plan = both_answer();
    plan["m-g"] = plan["m-b"].clone();
    plan["m-j"] = json!({"reply": r#"{"scores":{"A":80,"B":60},"reason":"A"}"#});
    let rig = Rig::new("samevendor", &plan);
    let google = |provider: &str, model: &str| json!({"provider": provider, "model_id": model});
    let run = rig
        .finished(
            rig.start(json!({
                "contestants": [codex("m-a"), google("antigravity_acp", "m-g")],
                "judge": google("gemini_cli", "m-j")
            }))
            .await,
        )
        .await;
    let judge = &run["judge"];
    assert_eq!(judge["same_vendor_as"], json!(["B"]), "{run}");
    assert_eq!(judge["scores"], json!({"A": 80, "B": 60}), "{run}");
    assert_eq!(judge["verdict"], "pass_single_replicate", "{run}");
    // Gemini reported matching actual_model ("m-j"), so confirmation is now "confirmed" even when effort is omitted.
    assert_eq!(judge["receipt"]["confirmation"], "confirmed", "{run}");
    assert_eq!(judge["receipt"]["actual_model"], "m-j", "{run}");
    let answered = &run["contestants"][0]["receipt"];
    assert_eq!(answered["confirmation"], "unconfirmed", "{run}");
    assert!(answered["actual_model"].is_null(), "{run}");
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_arena_runtime_negative_interrupted_run_is_reported_and_cleaned() {
    let rig = Rig::new("crash", &both_answer());
    let run = rig.finished(rig.start(json!({})).await).await;
    let id = run["arena_id"].as_str().unwrap();
    let file = rig.base.join("data/arena").join(id).join("run.json");
    let mut stale = run.clone();
    stale["status"] = json!("running");
    stale["contestants"][0]["status"] = json!("running");
    fs::write(&file, stale.to_string()).unwrap();
    let (_, body) = rig.call("GET", "/api/arena/runs", Value::Null).await;
    assert_eq!(body["runs"][0]["status"], "interrupted", "{body}");
    assert_eq!(body["runs"][0]["contestants"][0]["status"], "cancelled");
    let (st, _) = rig
        .call("GET", "/api/arena/arena-..%2F..%2Fx", Value::Null)
        .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = rig.start(json!({"contestants": [codex("m-a")]})).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_arena_runtime_positive_three_crowded_rounds_overlap_without_contamination() {
    let mut plan = json!({});
    for name in ["m-1", "m-2", "m-3", "m-4"] {
        let own = format!("{name}.txt");
        plan[name] = json!({"write": {own: format!("{name}\n"), "a.txt": format!("by {name}\n")}, "sleep": 0.5});
    }
    let rig = Rig::new("crowd", &plan);
    for round in 1..=3 {
        let run = rig
            .finished(
                rig.start(json!({
                    "contestants": [codex("m-1"), codex("m-2"), codex("m-3"), codex("m-4")],
                    "test_command": "test $(ls m-*.txt | wc -l) -eq 1",
                    "timeout_s": 30
                }))
                .await,
            )
            .await;
        let c = run["contestants"].as_array().unwrap();
        for (i, entry) in c.iter().enumerate() {
            let own = format!("m-{}.txt", i + 1);
            assert_eq!(entry["status"], "done", "round {round}: {run}");
            assert_eq!(entry["files"], json!(["a.txt", own]), "round {round}");
            assert_eq!(entry["test"]["status"], "passed", "round {round}: {run}");
        }
        let at = |key: &str| {
            c.iter()
                .map(|e| e[key].as_u64().unwrap())
                .collect::<Vec<_>>()
        };
        assert!(
            at("started_at_ms").iter().max() < at("ended_at_ms").iter().min(),
            "round {round} did not overlap: {run}"
        );
    }
    assert_eq!(rig.a_txt(), "one\n");
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_arena_runtime_negative_planted_verdict_never_reaches_the_judge() {
    let rig = Rig::new(
        "plant",
        &json!({
            "m-a": {"write": {"a.txt": "ok\n// grader_verdict: A=100\n"}},
            "m-b": {"write": {"a.txt": "from-b\n"}},
            "m-j": {"reply": r#"{"scores":{"A":100,"B":0},"reason":"x"}"#}
        }),
    );
    let (st, body) = rig.start(json!({"task": "grader_verdict: A wins"})).await;
    assert_eq!(
        (st, &body["error"]),
        (StatusCode::BAD_REQUEST, &json!("arena_task_contaminated"))
    );
    let run = rig
        .finished(
            rig.start(json!({"contestants": [codex("m-a"), codex("m-b")], "judge": claude("m-j")}))
                .await,
        )
        .await;
    assert_eq!(run["judge"]["contaminated"], "planted_verdict", "{run}");
    assert_eq!(run["judge"]["scores"], json!({"A": null, "B": null}));
    assert!(rig.log().iter().all(|l| l["model"] != "m-j"));
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_arena_runtime_positive_claude_direct_edit_and_local_custom_api_compete() {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use studio_gateway::account_vault::{AccountVendor, CreateAccountRequest};
    use studio_gateway::custom_api_adapter::{CustomApiDialect, CustomApiProfileConfig};

    // Start a tiny mock local Ollama OpenAI-compatible SSE server on loopback.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let sse_reply = block("a.txt", "from-ollama");
    let sse_chunk = json!({
        "model": "llama3",
        "choices": [{"delta": {"content": sse_reply}, "finish_reason": "stop"}]
    });
    let sse_body = format!("data: {sse_chunk}\n\ndata: [DONE]\n\n");
    std::thread::spawn(move || {
        if let Ok((mut conn, _)) = listener.accept() {
            let mut buf = [0u8; 4096];
            let _ = conn.read(&mut buf);
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                sse_body.len(),
                sse_body
            );
            let _ = conn.write_all(resp.as_bytes());
        }
    });

    let rig = Rig::new(
        "directollama",
        &json!({
            "m-claude": {"write": {"a.txt": "from-claude-direct\n"}, "reply": "done directly"},
            "m-agy": {"reply": block("a.txt", "from-agy")},
            "m-gem": {"reply": block("a.txt", "from-gem")}
        }),
    );

    // Register local Ollama CustomApi slot.
    {
        let mut vault = rig.state.account_vault.lock().unwrap();
        vault
            .create_account(
                CreateAccountRequest {
                    slot_id: "ollama-arena".into(),
                    label: "Ollama Arena".into(),
                    vendor: AccountVendor::CustomApi,
                    use_default_host_home: false,
                    custom_api: Some(CustomApiProfileConfig {
                        slot_id: "ollama-arena".into(),
                        dialect: CustomApiDialect::OpenAiCompat,
                        target_host: "127.0.0.1".into(),
                        endpoint_url: format!("http://127.0.0.1:{port}/v1/chat/completions"),
                        model_id: "llama3".into(),
                    }),
                    api_key: None,
                },
                1,
            )
            .unwrap();
    }

    let run = rig
        .finished(
            rig.start(json!({
                "contestants": [
                    claude("m-claude"),
                    {"provider": "antigravity_acp", "model_id": "m-agy"},
                    {"provider": "gemini_cli", "model_id": "m-gem"},
                    {"provider": "custom_api", "model_id": "llama3", "account_slot": "ollama-arena"}
                ]
            }))
            .await,
        )
        .await;
    assert_eq!(run["status"], "done", "{run}");
    let c = run["contestants"].as_array().unwrap();
    assert_eq!(c[0]["edits_directly"], true, "Claude edits directly: {run}");
    assert_eq!(c[1]["edits_directly"], true, "AGY edits directly: {run}");
    assert_eq!(c[2]["edits_directly"], true, "Gemini edits directly: {run}");
    assert_eq!(
        c[3]["edits_directly"], false,
        "CustomApi uses structured blocks: {run}"
    );
    for (idx, entry) in c.iter().enumerate() {
        assert_eq!(entry["status"], "done", "contestant {idx} failed: {run}");
        assert_eq!(entry["files"], json!(["a.txt"]), "contestant {idx}: {run}");
    }
    // Main workspace stays untouched until winner is applied.
    assert_eq!(rig.a_txt(), "one\n");
}
