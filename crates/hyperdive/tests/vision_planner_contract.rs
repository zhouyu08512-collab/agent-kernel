use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};
use studio_glacier::estop_controller::DirectEStopController;
use studio_glacier::kernel_store::KernelStore;
use studio_hyperdive::capture_broker::{
    CaptureBackend, CaptureBroker, RawSafeFrameResult, SafeFrame, SafeFrameRequest,
    SecureMaskReport,
};
use studio_hyperdive::desktop_brain::{
    run_visual_autonomy_loop, LoopIo, VisionPlanner, VisionTurnInput, VisualLoopConfig,
    DEFAULT_MAX_DURATION_MS, DEFAULT_MAX_WAIT_STREAK,
};
use studio_hyperdive::evidence::NoEvidence;
use studio_hyperdive::input_controller::{InputBackend, InputController, InputSafetyConfig};
use studio_hyperdive::process_identity::{OwnerFence, ProcessIdentity};
use studio_hyperdive::vision_planner::{
    parse_visual_decision_json, visual_decision_output_schema, StdioVisionPlanner,
    VisionBackendKind, VisionPlannerConfig,
};
use studio_seams::{
    CapturePxRect, DesktopLogicalPt, DesktopMode, LeaseEpoch, LogicalRect, SecureMaskState, TaskId,
    VisualAtomicAction, VisualTurnDisposition,
};

fn unique_tmp_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let dir = PathBuf::from(format!("/tmp/sn-vp-{tag}-{}-{nanos}", std::process::id()));
    fs::create_dir_all(&dir).expect("mkdir");
    dir
}

fn write_exec_script(dir: &Path, name: &str, body: &str) -> PathBuf {
    let p = dir.join(name);
    fs::write(&p, body).expect("write");
    fs::set_permissions(&p, fs::Permissions::from_mode(0o755)).expect("chmod");
    p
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

struct MockCalcCapture {
    owner: ProcessIdentity,
    clicks: Arc<AtomicUsize>,
}

impl CaptureBackend for MockCalcCapture {
    fn front_window(&self) -> Option<ProcessIdentity> {
        Some(self.owner.clone())
    }
    fn secure_field_mask(&self, target: &ProcessIdentity) -> SecureMaskReport {
        SecureMaskReport {
            ok: true,
            state: SecureMaskState::VerifiedClear,
            owner: Some(target.clone()),
            rects: Vec::new(),
            reason: None,
        }
    }
    fn ensure_capture_started(&self, _target_fps: u32) -> Result<(), String> {
        Ok(())
    }
    fn stop_capture(&self) -> Result<(), String> {
        Ok(())
    }
    fn is_capture_active(&self) -> bool {
        true
    }
    fn capture_safe_frame(
        &self,
        _req: &SafeFrameRequest,
        _mask_rects: &[LogicalRect],
    ) -> RawSafeFrameResult {
        RawSafeFrameResult {
            ok: true,
            window_id: None,
            masked_before_encode: true,
            frame_ts: 1.0,
            image_width: 400,
            image_height: 600,
            backing_scale: 2.0,
            window_bounds: Some(LogicalRect {
                x: 100.0,
                y: 100.0,
                width: 200.0,
                height: 300.0,
            }),
            jpeg_base64: Some(format!("frame{}", self.clicks.load(Ordering::SeqCst))),
            ocr: None,
            error: None,
        }
    }
    fn crop_roi_png_masked(
        &self,
        _rect: CapturePxRect,
        _mask_rects: &[LogicalRect],
    ) -> Result<Vec<u8>, String> {
        Ok(self.clicks.load(Ordering::SeqCst).to_le_bytes().to_vec())
    }
}

struct MockCalcInput {
    owner: ProcessIdentity,
    clicks: Arc<AtomicUsize>,
}

impl InputBackend for MockCalcInput {
    fn current_owner(&self) -> Option<ProcessIdentity> {
        Some(self.owner.clone())
    }
    fn current_pointer(&self) -> Option<DesktopLogicalPt> {
        Some(DesktopLogicalPt { x: 10.0, y: 10.0 })
    }
    fn move_pointer(&self, _pt: DesktopLogicalPt, _source_tag: i64) -> Result<(), String> {
        Ok(())
    }
    fn mouse_down(
        &self,
        _button: u8,
        _pt: DesktopLogicalPt,
        _source_tag: i64,
    ) -> Result<(), String> {
        self.clicks.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
    fn mouse_up(&self, _button: u8, _pt: DesktopLogicalPt, _source_tag: i64) -> Result<(), String> {
        Ok(())
    }
    fn key_down(&self, _key_code: u16, _source_tag: i64) -> Result<(), String> {
        Ok(())
    }
    fn key_up(&self, _key_code: u16, _source_tag: i64) -> Result<(), String> {
        Ok(())
    }
    fn set_modifiers(&self, _mask: u64, _source_tag: i64) -> Result<(), String> {
        Ok(())
    }
}

#[test]
fn contract_vision_planner_positive_codex_and_acp_drive_wal_calculator_loop() {
    let tmp = unique_tmp_dir("pos");
    let scratch = tmp.join("empty");
    fs::create_dir_all(&scratch).expect("scratch");

    let mock_codex = write_exec_script(
        &tmp,
        "mock_codex_vision.py",
        r#"#!/usr/bin/env python3
import json, sys
turn_n = 0
for raw in sys.stdin:
    msg = json.loads(raw)
    mid = msg.get("id")
    m = msg.get("method")
    if m == "initialize":
        print(json.dumps({"jsonrpc":"2.0","id":mid,"result":{"ok":True}}), flush=True)
    elif m == "model/list":
        print(json.dumps({"jsonrpc":"2.0","id":mid,"result":{"data":[{"model":"gpt-6-luna","inputModalities":["text","image"],"supportedReasoningEfforts":[{"reasoningEffort":"low"}]}]}}), flush=True)
    elif m == "thread/start":
        print(json.dumps({"jsonrpc":"2.0","id":mid,"result":{"model":"gpt-6-luna","reasoningEffort":"low","modelProvider":"openai","thread":{"id":"vthr-1"}}}), flush=True)
    elif m == "turn/start":
        turn_n += 1
        tid = f"vturn-{turn_n}"
        print(json.dumps({"jsonrpc":"2.0","id":mid,"result":{"turn":{"id":tid}}}), flush=True)
        if turn_n == 1:
            decision = {
                "observation": "计算器已可见，准备点击 1、3、5、7、8",
                "progress": "点击 13578",
                "milestone": "clicked_13578",
                "status": "act",
                "actions": [
                    {"kind":"click","x":80,"y":420,"key":""},
                    {"kind":"click","x":240,"y":420,"key":""},
                    {"kind":"click","x":160,"y":360,"key":""},
                    {"kind":"click","x":80,"y":300,"key":""},
                    {"kind":"click","x":160,"y":300,"key":""}
                ],
                "pause_ms": 200
            }
        else:
            decision = {
                "observation": "计算器屏幕清晰显示 13578",
                "progress": "已完成",
                "milestone": "verified_13578",
                "status": "done",
                "actions": [],
                "pause_ms": 0
            }
        print(json.dumps({"jsonrpc":"2.0","method":"item/completed","params":{"threadId":"vthr-1","turnId":tid,"item":{"type":"agentMessage","text":json.dumps(decision, ensure_ascii=False)}}}), flush=True)
        print(json.dumps({"jsonrpc":"2.0","method":"turn/completed","params":{"threadId":"vthr-1","turn":{"id":tid,"status":"completed","error":None}}}), flush=True)
"#,
    );

    let mut planner = StdioVisionPlanner::connect(VisionPlannerConfig {
        backend: VisionBackendKind::CodexAppServer,
        executable: mock_codex,
        model_id: "gpt-6-luna".to_string(),
        effort: "low".to_string(),
        scratch_cwd: scratch.clone(),
        response_timeout_ms: 5_000,
        max_rounds_per_thread: 16,
    })
    .expect("connect codex vision planner");
    assert_eq!(planner.confirmed_model(), "gpt-6-luna");

    let owner = ProcessIdentity {
        pid: 4242,
        start_time_us: 9_999_000,
        window_id: 77,
        bundle_id: "com.apple.calculator".to_string(),
        epoch: 1,
        human_seq: 0,
    };
    let fence = OwnerFence::new(owner.clone()).expect("fence");
    let clicks = Arc::new(AtomicUsize::new(0));
    let broker = CaptureBroker::new(MockCalcCapture {
        owner: owner.clone(),
        clicks: Arc::clone(&clicks),
    });
    let estop = Arc::new(DirectEStopController::new(1));
    let input = InputController::new(
        MockCalcInput { owner, clicks },
        InputSafetyConfig::default(),
        estop,
    );
    let mut store =
        KernelStore::open(&tmp.join("wal.sqlite"), LeaseEpoch(1), Vec::new()).expect("wal");
    store
        .set_root_budget(&TaskId::try_new("calc-13578").unwrap(), 50)
        .expect("budget");

    let cfg = VisualLoopConfig {
        task_id: TaskId::try_new("calc-13578").unwrap(),
        root_task_id: TaskId::try_new("calc-13578").unwrap(),
        goal: "在计算器里用鼠标依次点击 1、3、5、7、8".to_string(),
        mode: DesktopMode::DriveMouseOnly,
        max_rounds: 6,
        max_duration_ms: DEFAULT_MAX_DURATION_MS,
        max_stalled_rounds: 4,
        max_wait_streak: DEFAULT_MAX_WAIT_STREAK,
        settle_ms: 0,
        max_turn_age_ms: 24_000,
        intent_ttl_ms: 10_000,
        cost_units_per_action: 1,
        content_top: 0.0,
    };

    let mut clk = 1_000u64;
    let outcome = run_visual_autonomy_loop(
        &cfg,
        &fence,
        &broker,
        &input,
        &mut store,
        &mut planner,
        LoopIo {
            recorder: &mut NoEvidence,
            now_ms: || {
                clk += 10;
                clk
            },
        },
    )
    .expect("complete visual calculator loop");

    assert!(outcome.completed);
    assert_eq!(outcome.rounds_observed, 2);
    assert_eq!(outcome.actions_dispatched, 5);
    assert_eq!(outcome.actions_verified, 5);

    let parsed = parse_visual_decision_json(
        "```json\n{\"observation\":\"ok\",\"progress\":\"p\",\"milestone\":\"\",\"status\":\"act\",\"actions\":[{\"kind\":\"click\",\"x\":50,\"y\":60,\"key\":\"\"}],\"pause_ms\":100}\n```",
    )
    .expect("parse fenced json");
    assert_eq!(parsed.status, VisualTurnDisposition::Act);
    assert_eq!(
        parsed.actions,
        vec![VisualAtomicAction::Click { x: 50, y: 60 }]
    );

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn contract_vision_planner_negative_blocks_model_downgrade_tool_calls_and_malformed_actions() {
    let tmp = unique_tmp_dir("neg");
    let scratch = tmp.join("empty");
    fs::create_dir_all(&scratch).expect("scratch");

    let downgrade_codex = write_exec_script(
        &tmp,
        "mock_downgrade.py",
        r#"#!/usr/bin/env python3
import json, sys
for raw in sys.stdin:
    msg = json.loads(raw)
    mid = msg.get("id")
    m = msg.get("method")
    if m == "initialize":
        print(json.dumps({"jsonrpc":"2.0","id":mid,"result":{"ok":True}}), flush=True)
    elif m == "model/list":
        print(json.dumps({"jsonrpc":"2.0","id":mid,"result":{"data":[{"model":"gpt-6-luna","inputModalities":["text","image"],"supportedReasoningEfforts":[{"reasoningEffort":"low"}]}]}}), flush=True)
    elif m == "thread/start":
        print(json.dumps({"jsonrpc":"2.0","id":mid,"result":{"model":"gpt-mini-silently-downgraded","reasoningEffort":"low","modelProvider":"openai","thread":{"id":"vthr-bad"}}}), flush=True)
"#,
    );

    let downgrade_err = StdioVisionPlanner::connect(VisionPlannerConfig {
        backend: VisionBackendKind::CodexAppServer,
        executable: downgrade_codex,
        model_id: "gpt-6-luna".to_string(),
        effort: "low".to_string(),
        scratch_cwd: scratch.clone(),
        response_timeout_ms: 5_000,
        max_rounds_per_thread: 16,
    })
    .expect_err("silent model downgrade must be blocked");
    assert!(downgrade_err.contains("vision_unconfirmed_selection"));

    let tool_attempt_codex = write_exec_script(
        &tmp,
        "mock_tool_call.py",
        r#"#!/usr/bin/env python3
import json, sys
for raw in sys.stdin:
    msg = json.loads(raw)
    mid = msg.get("id")
    m = msg.get("method")
    if m == "initialize":
        print(json.dumps({"jsonrpc":"2.0","id":mid,"result":{"ok":True}}), flush=True)
    elif m == "model/list":
        print(json.dumps({"jsonrpc":"2.0","id":mid,"result":{"data":[{"model":"gpt-6-luna","inputModalities":["text","image"],"supportedReasoningEfforts":[{"reasoningEffort":"low"}]}]}}), flush=True)
    elif m == "thread/start":
        print(json.dumps({"jsonrpc":"2.0","id":999,"method":"item/mcpToolCall/request","params":{}}), flush=True)
"#,
    );
    let tool_err = StdioVisionPlanner::connect(VisionPlannerConfig {
        backend: VisionBackendKind::CodexAppServer,
        executable: tool_attempt_codex,
        model_id: "gpt-6-luna".to_string(),
        effort: "low".to_string(),
        scratch_cwd: scratch,
        response_timeout_ms: 5_000,
        max_rounds_per_thread: 16,
    })
    .expect_err("tool invocation during visual loop must be rejected");
    assert!(tool_err.contains("vision_refused"));

    assert!(parse_visual_decision_json(
        r#"{"observation":"x","progress":"","milestone":"","status":"act","actions":[{"kind":"click","x":10,"y":10,"key":"return"}],"pause_ms":0}"#
    )
    .is_err());
    assert!(parse_visual_decision_json(
        r#"{"observation":"x","progress":"","milestone":"","status":"act","actions":[{"kind":"key","x":5,"y":0,"key":"return"}],"pause_ms":0}"#
    )
    .is_err());
    assert!(parse_visual_decision_json(
        r#"{"observation":"x","progress":"","milestone":"","status":"act","actions":[{"kind":"type_text","text":""}],"pause_ms":0}"#
    )
    .is_err());
    assert!(parse_visual_decision_json(
        r#"{"observation":"x","progress":"","milestone":"","status":"act","actions":[{"kind":"scroll","x":50,"y":50,"dx":0,"dy":0}],"pause_ms":0}"#
    )
    .is_err());

    // Schema and parser cover all 9 VisualAtomicAction variants cleanly.
    let schema = visual_decision_output_schema();
    let kinds = schema["properties"]["actions"]["items"]["properties"]["kind"]["enum"]
        .as_array()
        .unwrap();
    assert_eq!(kinds.len(), 9);
    let parsed_all = parse_visual_decision_json(
        r#"{
            "observation": "all actions",
            "progress": "p",
            "milestone": "",
            "status": "act",
            "actions": [
                {"kind":"click","x":10,"y":20},
                {"kind":"right_click","x":30,"y":40},
                {"kind":"double_click","x":50,"y":60},
                {"kind":"key","key":"return"},
                {"kind":"type_text","text":"你好世界"},
                {"kind":"hotkey","key":"s","modifiers":["command"]},
                {"kind":"drag","from_x":10,"from_y":20,"to_x":100,"to_y":120},
                {"kind":"scroll","x":80,"y":90,"dx":0,"dy":-120}
            ],
            "pause_ms": 100
        }"#,
    )
    .expect("parse 8-action batch");
    assert_eq!(parsed_all.actions.len(), 8);
    assert!(parsed_all.validate(400, 300).is_ok());
    let parsed_open = parse_visual_decision_json(
        r#"{"observation":"open","progress":"","milestone":"","status":"act","actions":[{"kind":"open_app","app_name":"计算器"}],"pause_ms":100}"#,
    )
    .expect("parse open_app");
    assert_eq!(
        parsed_open.actions,
        vec![VisualAtomicAction::OpenApp {
            app_name: "计算器".into()
        }]
    );
    assert!(parsed_open.validate(400, 300).is_ok());

    let _ = fs::remove_dir_all(&tmp);
}

const DECISION: &str = r#"{"observation":"看到","progress":"p","milestone":"","status":"wait","actions":[],"pause_ms":0}"#;

fn frame() -> SafeFrame {
    let owner = ProcessIdentity {
        pid: 1,
        start_time_us: 1,
        window_id: 1,
        bundle_id: "app".into(),
        epoch: 1,
        human_seq: 0,
    };
    let req = SafeFrameRequest {
        include_image: true,
        ..Default::default()
    };
    CaptureBroker::new(MockCalcCapture {
        owner,
        clicks: Arc::default(),
    })
    .observe(false, &req)
    .unwrap()
}

fn test_home() -> PathBuf {
    let home = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("vision-home");
    fs::create_dir_all(&home).unwrap();
    home
}

fn ask(
    tmp: &Path,
    backend: VisionBackendKind,
    model: &str,
    script: &str,
    turns: u32,
) -> Result<String, String> {
    std::env::set_var("HOME", test_home());
    let scratch = tmp.join("empty");
    fs::create_dir_all(&scratch).unwrap();
    let mut planner = StdioVisionPlanner::connect(VisionPlannerConfig {
        backend,
        executable: write_exec_script(tmp, "mock.py", &confined_python(script)),
        model_id: model.to_string(),
        effort: "low".to_string(),
        scratch_cwd: scratch,
        response_timeout_ms: 5_000,
        max_rounds_per_thread: 2,
    })?;
    let frame = frame();
    for round in 1..=turns {
        let decision = planner.decide(&VisionTurnInput {
            goal: "g",
            progress: "",
            round,
            frame: &frame,
        })?;
        assert_eq!(decision.status, VisualTurnDisposition::Wait);
    }
    Ok(planner.confirmed_model().to_string())
}

fn claude_mock(init: &str, content: &str) -> String {
    format!(
        r#"#!/usr/bin/env python3
import json, os, sys
open(os.path.join(os.getcwd(), "..", "starts"), "a").write(json.dumps(sys.argv[1:]) + "\n")
D = json.loads('''{DECISION}''')
first = True
for raw in sys.stdin:
    msg = json.loads(raw)
    kinds = [c["type"] for c in msg["message"]["content"]]
    assert kinds == ["text", "image"]
    if first:
        print(json.dumps({{"type":"system","subtype":"init",**{init}}}), flush=True)
    first = False
    print(json.dumps({{"type":"assistant","message":{{"model":"claude-opus-5-6","content":{content}}}}}), flush=True)
    print(json.dumps({{"type":"result","subtype":"success","is_error":False,"result":"","structured_output":D}}), flush=True)
"#
    )
}

const CLAUDE_INIT: &str =
    r#"{"model":"claude-opus-5-6","tools":["StructuredOutput"],"mcp_servers":[]}"#;
const CLAUDE_ANSWER: &str = r#"[{"type":"thinking","thinking":"x"},{"type":"tool_use","name":"StructuredOutput","input":{}}]"#;

#[test]
fn contract_vision_planner_positive_claude_answers_without_tools_and_restarts_when_full() {
    let tmp = unique_tmp_dir("claude-pos");
    let script = claude_mock(CLAUDE_INIT, CLAUDE_ANSWER);
    for model in ["claude-opus-5-6", "opus"] {
        let used = ask(&tmp, VisionBackendKind::ClaudeStream, model, &script, 3);
        assert_eq!(used.as_deref(), Ok("claude-opus-5-6"));
    }
    let starts = fs::read_to_string(tmp.join("starts")).unwrap();
    assert_eq!(starts.lines().count(), 4);
    let args: Vec<String> = serde_json::from_str(starts.lines().next().unwrap()).unwrap();
    let after = |flag: &str| args[args.iter().position(|a| a == flag).unwrap() + 1].clone();
    assert_eq!(after("--tools"), "");
    assert_eq!(after("--setting-sources"), "");
    assert_eq!(after("--mcp-config"), r#"{"mcpServers":{}}"#);
    for flag in ["--strict-mcp-config", "--no-session-persistence"] {
        assert!(args.iter().any(|a| a == flag), "{flag}");
    }
    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn contract_vision_planner_negative_claude_with_tools_or_another_model_is_refused() {
    let cases = [
        (
            r#"{"model":"claude-haiku-4-5","tools":["StructuredOutput"],"mcp_servers":[]}"#,
            CLAUDE_ANSWER,
            "vision_model_mismatch_blocked",
        ),
        (
            r#"{"model":"claude-opus-5-6","tools":["Bash"],"mcp_servers":[]}"#,
            CLAUDE_ANSWER,
            "vision_refused_tools_present",
        ),
        (
            r#"{"model":"claude-opus-5-6","tools":[],"mcp_servers":[{"name":"x"}]}"#,
            CLAUDE_ANSWER,
            "vision_refused_tools_present",
        ),
        (
            CLAUDE_INIT,
            r#"[{"type":"tool_use","name":"Bash","input":{}}]"#,
            "vision_refused_tool_event",
        ),
    ];
    for (init, content, want) in cases {
        let tmp = unique_tmp_dir("claude-neg");
        let script = claude_mock(init, content);
        let err = ask(&tmp, VisionBackendKind::ClaudeStream, "opus", &script, 1).unwrap_err();
        assert!(err.contains(want), "{want}: {err}");
        let _ = fs::remove_dir_all(&tmp);
    }
}

fn gemini_mock(update: &str, used: &str) -> String {
    format!(
        r#"#!/usr/bin/env python3
import json, os, sys
run = os.path.join(os.environ["HOME"], ".gemini", "tmp", os.path.basename(os.path.dirname(os.getcwd())))
os.makedirs(run, exist_ok=True)
open(os.path.join(run, "logs.json"), "a").write(json.dumps([sys.argv[1:], os.environ.get("GEMINI_SYSTEM_MD")]) + "\n")
def out(v):
    print(json.dumps(v), flush=True)
def say(update):
    out({{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"s","update":update}}}})
for raw in sys.stdin:
    msg = json.loads(raw)
    m, i = msg["method"], msg["id"]
    if m == "session/new":
        out({{"jsonrpc":"2.0","id":i,"result":{{"sessionId":"s","models":{{"currentModelId":"auto","availableModels":[{{"modelId":"auto"}},{{"modelId":"gemini-3.8-flash"}}]}}}}}})
        say({{"sessionUpdate":"available_commands_update","availableCommands":[]}})
    elif m == "session/prompt":
        say({{"sessionUpdate":"agent_thought_chunk","content":{{"type":"text","text":"thinking {{"}}}})
        say({update})
        say({{"sessionUpdate":"agent_message_chunk","content":{{"type":"text","text":'''{DECISION}'''}}}})
        out({{"jsonrpc":"2.0","id":i,"result":{{"stopReason":"end_turn","_meta":{{"quota":{{"model_usage":{used}}}}}}}}})
    else:
        out({{"jsonrpc":"2.0","id":i,"result":{{}}}})
"#
    )
}

const GEMINI_QUIET: &str = r#"{"sessionUpdate":"usage_update"}"#;
const GEMINI_USED: &str = r#"[{"model":"gemini-3.8-flash"}]"#;

#[test]
fn contract_vision_planner_positive_gemini_answers_with_every_tool_denied() {
    let tmp = unique_tmp_dir("gemini-pos");
    let script = gemini_mock(GEMINI_QUIET, GEMINI_USED);
    let used = ask(
        &tmp,
        VisionBackendKind::GeminiAcp,
        "gemini-3.8-flash",
        &script,
        3,
    );
    assert_eq!(used.as_deref(), Ok("gemini-3.8-flash"));
    let run = test_home()
        .join(".gemini/tmp")
        .join(tmp.file_name().unwrap());
    let starts = fs::read_to_string(run.join("logs.json")).unwrap();
    assert_eq!(starts.lines().count(), 1);
    let (args, policy): (Vec<String>, PathBuf) = serde_json::from_str(starts.trim()).unwrap();
    let rules = args[args.iter().position(|a| a == "--admin-policy").unwrap() + 1].clone();
    let rules = fs::read_to_string(rules).unwrap();
    assert!(rules.contains("toolName = \"*\"") && rules.contains("decision = \"deny\""));
    assert!(fs::read_to_string(policy).unwrap().contains("禁止任何工具"));
    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn contract_vision_planner_negative_gemini_tool_event_or_unconfirmed_model_is_refused() {
    let tool = r#"{"sessionUpdate":"tool_call","toolCallId":"1","title":"run"}"#;
    let cases = [
        ("gemini-3.8-flash", tool, GEMINI_USED, "vision_refused_tool"),
        (
            "gemini-3.8-flash",
            GEMINI_QUIET,
            "[]",
            "vision_model_mismatch",
        ),
        (
            "gemini-3.8-flash",
            GEMINI_QUIET,
            r#"[{"model":"gemini-3.8-flash"},{"model":"gemini-3.5-flash-lite"}]"#,
            "vision_model_mismatch",
        ),
        ("auto", GEMINI_QUIET, GEMINI_USED, "vision_model_mismatch"),
        (
            "gemini-9",
            GEMINI_QUIET,
            GEMINI_USED,
            "vision_model_or_image_capability_unavailable",
        ),
    ];
    for (model, update, used, want) in cases {
        let tmp = unique_tmp_dir("gemini-neg");
        let script = gemini_mock(update, used);
        let err = ask(&tmp, VisionBackendKind::GeminiAcp, model, &script, 1).unwrap_err();
        assert!(err.contains(want), "{want}: {err}");
        let _ = fs::remove_dir_all(&tmp);
    }
}

fn agy_mock(opened_on: &str, notice: &str) -> String {
    format!(
        r#"#!/usr/bin/env python3
import json, sys
def out(v):
    print(json.dumps(v), flush=True)
def say(update):
    out({{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"s","update":update}}}})
notice = {notice}
for raw in sys.stdin:
    msg = json.loads(raw)
    m, i = msg["method"], msg["id"]
    if m == "session/new":
        out({{"jsonrpc":"2.0","id":i,"result":{{"sessionId":"s","models":{{"currentModelId":"{opened_on}"}}}}}})
    elif m == "session/prompt":
        if notice:
            model, level = notice.pop(0)
            say({{"sessionUpdate":"config_option_update","configOptions":[{{"id":"model","category":"model","currentValue":model}},{{"id":"thought_level","category":"thought_level","currentValue":level}}]}})
        say({{"sessionUpdate":"agent_message_chunk","content":{{"type":"text","text":'''{DECISION}'''}}}})
        out({{"jsonrpc":"2.0","id":i,"result":{{"stopReason":"end_turn"}}}})
    else:
        out({{"jsonrpc":"2.0","id":i,"result":{{}}}})
"#
    )
}

#[test]
fn contract_vision_planner_positive_antigravity_model_is_confirmed_by_its_own_notice() {
    for (opened_on, notice) in [
        ("gemini-4-neon-high", r#"[["gemini-4-hydrogen", "low"]]"#),
        ("gemini-4-hydrogen-low", "[]"),
    ] {
        let tmp = unique_tmp_dir("agy-pos");
        let script = agy_mock(opened_on, notice);
        let model = "gemini-4-hydrogen-low";
        let used = ask(&tmp, VisionBackendKind::AntigravityAcp, model, &script, 2);
        assert_eq!(used.as_deref(), Ok(model), "{opened_on}");
        let _ = fs::remove_dir_all(&tmp);
    }
}

#[test]
fn contract_vision_planner_negative_antigravity_unconfirmed_or_changed_model_never_decides() {
    let default = "gemini-4-neon-high";
    let chosen = "gemini-4-hydrogen-low";
    for (opened_on, notice, turns, want) in [
        (default, "[]", 1, "vision_unconfirmed_selection"),
        (
            default,
            r#"[["gemini-4-neon", "high"]]"#,
            1,
            "vision_model_mismatch_blocked",
        ),
        (
            chosen,
            r#"[["gemini-4-neon", "high"]]"#,
            1,
            "vision_model_mismatch_blocked",
        ),
        (
            default,
            r#"[["gemini-4-hydrogen", "low"], ["gemini-4-neon", "high"]]"#,
            2,
            "vision_model_mismatch_blocked",
        ),
    ] {
        let tmp = unique_tmp_dir("agy-neg");
        let script = agy_mock(opened_on, notice);
        let err = ask(
            &tmp,
            VisionBackendKind::AntigravityAcp,
            chosen,
            &script,
            turns,
        )
        .unwrap_err();
        assert!(err.contains(want), "{want}: {err}");
        let _ = fs::remove_dir_all(&tmp);
    }
}

#[test]
fn contract_vision_planner_negative_sandboxed_vendor_cannot_write_and_says_when_signed_out() {
    for backend in [
        VisionBackendKind::AntigravityAcp,
        VisionBackendKind::GeminiAcp,
    ] {
        let tmp = unique_tmp_dir("confined");
        let script = "#!/usr/bin/env python3\nimport os, sys\nfor act in (lambda: open('../escaped', 'w'), lambda: os.execv('/bin/sh', ['sh', '-c', 'echo > ../escaped'])):\n    try: act()\n    except OSError: pass\nprint('Please visit the following URL to authorize the application:', flush=True)\nsys.stdin.read()\n";
        let err = ask(&tmp, backend, "m", script, 1).unwrap_err();
        assert_eq!(err, "acp_sign_in_needed");
        assert!(!tmp.join("escaped").exists());

        let script = "#!/usr/bin/env python3\nimport sys\nsys.stdin.readline()\nprint('{\"id\":1,\"error\":{\"code\":-32603,\"data\":{\"details\":\"spawn sh EACCES\"}}}', flush=True)\nsys.stdin.read()\n";
        let err = ask(&tmp, backend, "m", script, 1).unwrap_err();
        assert!(err.starts_with("acp_sandbox_blocked_startup:"), "{err}");

        let err = ask(&tmp, backend, "m", "#!/bin/sh\necho ran > ../escaped\n", 1).unwrap_err();
        assert!(err.contains("acp_sandbox_unsupported_launcher"), "{err}");
        assert!(!tmp.join("escaped").exists());
        let _ = fs::remove_dir_all(&tmp);
    }
}

#[test]
fn contract_codex_compact_actions_preserve_scope_and_required_coordinates() {
    use studio_hyperdive::vision_planner::codex_action_schema;
    for private in [true, false] {
        let schema = codex_action_schema(private);
        let variants = schema["properties"]["actions"]["items"]["anyOf"]
            .as_array()
            .unwrap();
        let mut kinds = vec![];
        for v in variants {
            assert_eq!(v["additionalProperties"], false);
            let fields = v["properties"].as_object().unwrap();
            assert_eq!(v["required"].as_array().unwrap().len(), fields.len());
            for k in fields.keys() {
                assert!(v["required"]
                    .as_array()
                    .unwrap()
                    .contains(&serde_json::json!(k)));
            }
            for tag in v["properties"]["kind"]["enum"].as_array().unwrap() {
                kinds.push(tag.as_str().unwrap());
                if tag == "click" {
                    assert_eq!(v["required"], serde_json::json!(["kind", "x", "y"]));
                }
                if tag == "hotkey" && private {
                    assert!(!fields["modifiers"]["items"]["enum"]
                        .as_array()
                        .unwrap()
                        .contains(&serde_json::json!("command")));
                }
            }
        }
        kinds.sort_unstable();
        kinds.dedup();
        assert_eq!(kinds.len(), if private { 8 } else { 9 });
        assert_eq!(kinds.contains(&"open_app"), !private);
    }
}
