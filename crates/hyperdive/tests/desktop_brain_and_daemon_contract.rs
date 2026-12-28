use serde_json::{json, Value};
use std::collections::VecDeque;
use std::fs;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use studio_glacier::estop_controller::DirectEStopController;
use studio_glacier::kernel_store::KernelStore;
use studio_hyperdive::capture_broker::{
    CaptureBackend, CaptureBroker, OcrReport, RawSafeFrameResult, SafeFrameRequest,
    SecureMaskReport,
};
use studio_hyperdive::desktop_brain::{
    run_visual_autonomy_loop, LoopIo, VisionPlanner, VisionTurnInput, VisualLoopConfig,
    DEFAULT_MAX_DURATION_MS, DEFAULT_MAX_WAIT_STREAK,
};
use studio_hyperdive::evidence::{LoopRecorder, NoEvidence};
use studio_hyperdive::input_controller::{
    InputBackend, InputController, InputSafetyConfig, PhysicalEvent, HYPERDIVE_SOURCE_TAG,
};
use studio_hyperdive::process_identity::{OwnerFence, ProcessIdentity};
use studio_hyperdive::uds_daemon::{prepare_secure_socket, run_uds_daemon, UdsDaemonConfig};
use studio_seams::{
    ActionId, ActionState, CapturePxRect, DesktopLogicalPt, DesktopMode, LeaseEpoch, LogicalRect,
    SecureMaskState, TaskId, VisualAtomicAction, VisualDecision, VisualTurnDisposition,
};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;

fn unique_tmp_path(tag: &str) -> std::path::PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    std::env::temp_dir().join(format!("studio-next-hd-{tag}-{nanos}"))
}

fn game_owner() -> ProcessIdentity {
    ProcessIdentity {
        pid: 4040,
        start_time_us: 888_000,
        window_id: 303,
        bundle_id: "com.studio.taskwindow".to_string(),
        epoch: 1,
        human_seq: 0,
    }
}

struct LoopCaptureBackend {
    owner: Arc<Mutex<Option<ProcessIdentity>>>,
    frame_seq: AtomicUsize,
    static_frame: AtomicBool,
    active: AtomicBool,
}

impl CaptureBackend for LoopCaptureBackend {
    fn front_window(&self) -> Option<ProcessIdentity> {
        self.owner.lock().unwrap().clone()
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
        self.active.store(true, Ordering::SeqCst);
        Ok(())
    }
    fn stop_capture(&self) -> Result<(), String> {
        self.active.store(false, Ordering::SeqCst);
        Ok(())
    }
    fn is_capture_active(&self) -> bool {
        self.active.load(Ordering::SeqCst)
    }
    fn capture_safe_frame(
        &self,
        req: &SafeFrameRequest,
        _mask_rects: &[LogicalRect],
    ) -> RawSafeFrameResult {
        let n = if self.static_frame.load(Ordering::SeqCst) {
            1
        } else {
            self.frame_seq.fetch_add(1, Ordering::SeqCst)
        };
        RawSafeFrameResult {
            ok: true,
            window_id: None,
            masked_before_encode: true,
            frame_ts: n as f64,
            image_width: 900,
            image_height: 600,
            backing_scale: 2.0,
            window_bounds: Some(LogicalRect {
                x: 10.0,
                y: 20.0,
                width: 450.0,
                height: 300.0,
            }),
            jpeg_base64: if req.include_image {
                Some(format!("ZnJhbWVf{n}"))
            } else {
                None
            },
            ocr: if req.include_ocr {
                Some(OcrReport::default())
            } else {
                None
            },
            error: None,
        }
    }
    fn crop_roi_png_masked(
        &self,
        _rect: CapturePxRect,
        _mask_rects: &[LogicalRect],
    ) -> Result<Vec<u8>, String> {
        Ok(self.frame_seq.load(Ordering::SeqCst).to_le_bytes().to_vec())
    }
}

struct LoopInputBackend {
    owner: Arc<Mutex<Option<ProcessIdentity>>>,
    clicks: Mutex<Vec<DesktopLogicalPt>>,
    ops: Mutex<Vec<String>>,
    fail_on_click: Option<usize>,
}

impl LoopInputBackend {
    fn new(owner: Arc<Mutex<Option<ProcessIdentity>>>, fail_on_click: Option<usize>) -> Self {
        Self {
            owner,
            clicks: Mutex::new(Vec::new()),
            ops: Mutex::new(Vec::new()),
            fail_on_click,
        }
    }
}

impl InputBackend for LoopInputBackend {
    fn current_owner(&self) -> Option<ProcessIdentity> {
        self.owner.lock().unwrap().clone()
    }
    fn current_pointer(&self) -> Option<DesktopLogicalPt> {
        Some(DesktopLogicalPt { x: 100.0, y: 100.0 })
    }
    fn move_pointer(&self, _pt: DesktopLogicalPt, source_tag: i64) -> Result<(), String> {
        assert_eq!(source_tag, HYPERDIVE_SOURCE_TAG);
        Ok(())
    }
    fn mouse_down(&self, button: u8, pt: DesktopLogicalPt, source_tag: i64) -> Result<(), String> {
        assert_eq!(source_tag, HYPERDIVE_SOURCE_TAG);
        let mut clicks = self.clicks.lock().unwrap();
        if self.fail_on_click == Some(clicks.len()) {
            return Err("simulated_crash_during_dispatch".to_string());
        }
        clicks.push(pt);
        self.ops
            .lock()
            .unwrap()
            .push(format!("mouse_down:{button}"));
        Ok(())
    }
    fn mouse_up(&self, _button: u8, _pt: DesktopLogicalPt, source_tag: i64) -> Result<(), String> {
        assert_eq!(source_tag, HYPERDIVE_SOURCE_TAG);
        Ok(())
    }
    fn mouse_down_clicks(
        &self,
        button: u8,
        click_count: u8,
        pt: DesktopLogicalPt,
        source_tag: i64,
    ) -> Result<(), String> {
        assert_eq!(source_tag, HYPERDIVE_SOURCE_TAG);
        self.clicks.lock().unwrap().push(pt);
        self.ops
            .lock()
            .unwrap()
            .push(format!("mouse_clicks:{button}:{click_count}"));
        Ok(())
    }
    fn mouse_drag(&self, button: u8, _pt: DesktopLogicalPt, source_tag: i64) -> Result<(), String> {
        assert_eq!(source_tag, HYPERDIVE_SOURCE_TAG);
        self.ops
            .lock()
            .unwrap()
            .push(format!("mouse_drag:{button}"));
        Ok(())
    }
    fn key_down(&self, key_code: u16, source_tag: i64) -> Result<(), String> {
        assert_eq!(source_tag, HYPERDIVE_SOURCE_TAG);
        self.ops
            .lock()
            .unwrap()
            .push(format!("key_down:{key_code}"));
        Ok(())
    }
    fn key_up(&self, _key_code: u16, source_tag: i64) -> Result<(), String> {
        assert_eq!(source_tag, HYPERDIVE_SOURCE_TAG);
        Ok(())
    }
    fn set_modifiers(&self, mask: u64, source_tag: i64) -> Result<(), String> {
        assert_eq!(source_tag, HYPERDIVE_SOURCE_TAG);
        self.ops.lock().unwrap().push(format!("mod:{mask:#x}"));
        Ok(())
    }
    fn type_unicode(&self, utf8_chunk: &str, source_tag: i64) -> Result<(), String> {
        assert_eq!(source_tag, HYPERDIVE_SOURCE_TAG);
        self.ops
            .lock()
            .unwrap()
            .push(format!("type_unicode:{utf8_chunk}"));
        Ok(())
    }
    fn scroll(
        &self,
        _pt: DesktopLogicalPt,
        dx: i32,
        dy: i32,
        source_tag: i64,
    ) -> Result<(), String> {
        assert_eq!(source_tag, HYPERDIVE_SOURCE_TAG);
        self.ops.lock().unwrap().push(format!("scroll:{dx},{dy}"));
        Ok(())
    }
    fn open_app(&self, query: &str) -> Result<ProcessIdentity, String> {
        self.ops.lock().unwrap().push(format!("open_app:{query}"));
        let next = ProcessIdentity {
            pid: 5050,
            start_time_us: 999_000,
            window_id: 404,
            bundle_id: "com.apple.Notes".to_string(),
            epoch: 1,
            human_seq: 0,
        };
        *self.owner.lock().unwrap() = Some(next.clone());
        Ok(next)
    }
}

struct ScriptedPlanner {
    decisions: VecDeque<VisualDecision>,
}

impl VisionPlanner for ScriptedPlanner {
    fn decide(&mut self, _input: &VisionTurnInput<'_>) -> Result<VisualDecision, String> {
        self.decisions
            .pop_front()
            .ok_or_else(|| "no_more_scripted_decisions".to_string())
    }
}

#[test]
fn contract_desktop_brain_positive_executes_multi_round_clicks_through_sqlite_wal() {
    run_two_clicks(false);
}

#[test]
fn contract_desktop_brain_repeated_manual_override_discards_stale_plan_and_reobserves() {
    run_two_clicks(true);
}

fn run_two_clicks(manual: bool) {
    struct Interruptible<'a> {
        input: &'a InputController<LoopInputBackend>,
        pending: bool,
        inner: ScriptedPlanner,
    }
    impl VisionPlanner for Interruptible<'_> {
        fn decide(&mut self, turn: &VisionTurnInput<'_>) -> Result<VisualDecision, String> {
            if std::mem::take(&mut self.pending) {
                for i in 0..6 {
                    self.input.observe_physical_event(
                        PhysicalEvent::PointerMoved {
                            pt: DesktopLogicalPt {
                                x: 108.4 + i as f64,
                                y: 100.,
                            },
                            source_tag: 0,
                        },
                        100 + 600 * i,
                    );
                }
                return Ok(VisualDecision {
                    status: VisualTurnDisposition::Act,
                    observation: "stale".into(),
                    progress: "old".into(),
                    milestone: String::new(),
                    actions: vec![VisualAtomicAction::Click { x: 760, y: 510 }],
                    pause_ms: 0,
                });
            }
            self.inner.decide(turn)
        }
    }
    let db_path = unique_tmp_path("brain-pos.db");
    let mut store = KernelStore::open(&db_path, LeaseEpoch(1), vec![]).unwrap();
    let estop = Arc::new(DirectEStopController::new(1));
    let owner = game_owner();
    let fence = OwnerFence::new(owner.clone()).unwrap();

    let shared_owner = Arc::new(Mutex::new(Some(owner)));
    let broker = CaptureBroker::new(LoopCaptureBackend {
        owner: Arc::clone(&shared_owner),
        frame_seq: AtomicUsize::new(1),
        static_frame: AtomicBool::new(false),
        active: AtomicBool::new(false),
    });
    let input = InputController::new(
        LoopInputBackend::new(shared_owner, None),
        InputSafetyConfig {
            glide_steps: 2,
            glide_step_delay: Duration::ZERO,
            ..Default::default()
        },
        estop,
    );

    input.arm_takeover_baseline().unwrap();
    let planner = ScriptedPlanner {
        decisions: VecDeque::from([
            VisualDecision {
                observation: "calc keypad visible".to_string(),
                progress: "entering 13578".to_string(),
                milestone: String::new(),
                status: VisualTurnDisposition::Act,
                actions: vec![
                    VisualAtomicAction::Click { x: 100, y: 200 },
                    VisualAtomicAction::Click { x: 200, y: 200 },
                ],
                pause_ms: 100,
            },
            VisualDecision {
                observation: "display confirms expected result".to_string(),
                progress: "done".to_string(),
                milestone: "verified_result".to_string(),
                status: VisualTurnDisposition::Done,
                actions: Vec::new(),
                pause_ms: 0,
            },
        ]),
    };

    let mut planner = Interruptible {
        input: &input,
        pending: manual,
        inner: planner,
    };
    let cfg = VisualLoopConfig {
        task_id: TaskId::try_new("task-hd-1").unwrap(),
        root_task_id: TaskId::try_new("root-hd-1").unwrap(),
        goal: "click keypad buttons and verify display".to_string(),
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

    let mut clock = 1_000u64;
    let out = run_visual_autonomy_loop(
        &cfg,
        &fence,
        &broker,
        &input,
        &mut store,
        &mut planner,
        LoopIo {
            recorder: &mut NoEvidence,
            now_ms: || {
                clock += 10;
                clock
            },
        },
    )
    .unwrap();

    assert!(out.completed);
    assert_eq!(out.rounds_observed, if manual { 3 } else { 2 });
    assert!(!input.is_emergency_stopped());
    assert!(!input.yielding_to_user());
    assert_eq!(out.actions_dispatched, 2);
    assert_eq!(out.actions_verified, 2);
    assert_eq!(out.action_ids.len(), 2);
    for aid in &out.action_ids {
        let rec = store
            .get_intent(&ActionId::try_new(aid).unwrap())
            .unwrap()
            .unwrap();
        assert_eq!(rec.state, ActionState::Verified);
    }

    let clicks = input.backend().clicks.lock().unwrap();
    assert_eq!(clicks[0], DesktopLogicalPt { x: 60.0, y: 120.0 });
    assert_eq!(clicks[1], DesktopLogicalPt { x: 110.0, y: 120.0 });

    let _ = fs::remove_file(&db_path);
    let _ = fs::remove_file(format!("{}-wal", db_path.display()));
    let _ = fs::remove_file(format!("{}-shm", db_path.display()));
}

#[test]
fn contract_desktop_brain_negative_leaves_dispatching_in_wal_on_crash_and_blocks_done_without_work()
{
    let db_path = unique_tmp_path("brain-neg.db");
    let mut store = KernelStore::open(&db_path, LeaseEpoch(1), vec![]).unwrap();
    let estop = Arc::new(DirectEStopController::new(1));
    let owner = game_owner();
    let fence = OwnerFence::new(owner.clone()).unwrap();

    let shared_owner = Arc::new(Mutex::new(Some(owner)));
    let broker = CaptureBroker::new(LoopCaptureBackend {
        owner: Arc::clone(&shared_owner),
        frame_seq: AtomicUsize::new(1),
        static_frame: AtomicBool::new(false),
        active: AtomicBool::new(false),
    });
    let input = InputController::new(
        LoopInputBackend::new(shared_owner, Some(0)),
        InputSafetyConfig {
            glide_steps: 1,
            glide_step_delay: Duration::ZERO,
            ..Default::default()
        },
        estop,
    );

    let cfg = VisualLoopConfig {
        task_id: TaskId::try_new("task-hd-crash").unwrap(),
        root_task_id: TaskId::try_new("root-hd-crash").unwrap(),
        goal: "click target".to_string(),
        mode: DesktopMode::DriveMouseOnly,
        max_rounds: 4,
        max_duration_ms: DEFAULT_MAX_DURATION_MS,
        max_stalled_rounds: 4,
        max_wait_streak: DEFAULT_MAX_WAIT_STREAK,
        settle_ms: 0,
        max_turn_age_ms: 24_000,
        intent_ttl_ms: 10_000,
        cost_units_per_action: 1,
        content_top: 0.0,
    };

    let mut fake_done = ScriptedPlanner {
        decisions: VecDeque::from([VisualDecision {
            observation: "claiming done without acting".to_string(),
            progress: String::new(),
            milestone: String::new(),
            status: VisualTurnDisposition::Done,
            actions: Vec::new(),
            pause_ms: 0,
        }]),
    };
    let err_done = run_visual_autonomy_loop(
        &cfg,
        &fence,
        &broker,
        &input,
        &mut store,
        &mut fake_done,
        LoopIo {
            recorder: &mut NoEvidence,
            now_ms: || 1_000,
        },
    )
    .unwrap_err();
    assert!(err_done.contains("no_verified_operation_evidence"));

    let mut crash_planner = ScriptedPlanner {
        decisions: VecDeque::from([VisualDecision {
            observation: "click once".to_string(),
            progress: String::new(),
            milestone: String::new(),
            status: VisualTurnDisposition::Act,
            actions: vec![VisualAtomicAction::Click { x: 100, y: 100 }],
            pause_ms: 100,
        }]),
    };
    let err_crash = run_visual_autonomy_loop(
        &cfg,
        &fence,
        &broker,
        &input,
        &mut store,
        &mut crash_planner,
        LoopIo {
            recorder: &mut NoEvidence,
            now_ms: || 2_000,
        },
    )
    .unwrap_err();
    assert!(err_crash.contains("simulated_crash_during_dispatch"));

    let recovered = store.recover_after_crash(3_000).unwrap();
    assert_eq!(recovered.len(), 1);
    assert_eq!(
        store.get_intent(&recovered[0]).unwrap().unwrap().state,
        ActionState::Unknown
    );

    let _ = fs::remove_file(&db_path);
    let _ = fs::remove_file(format!("{}-wal", db_path.display()));
    let _ = fs::remove_file(format!("{}-shm", db_path.display()));
}

async fn send_rpc(sock: &std::path::Path, req: Value) -> Value {
    let stream = UnixStream::connect(sock).await.unwrap();
    let (reader, mut writer) = stream.into_split();
    let mut bytes = serde_json::to_vec(&req).unwrap();
    bytes.push(b'\n');
    writer.write_all(&bytes).await.unwrap();
    writer.flush().await.unwrap();
    let mut lines = BufReader::new(reader).lines();
    let line = lines.next_line().await.unwrap().unwrap();
    serde_json::from_str(&line).unwrap()
}

#[tokio::test]
async fn contract_uds_daemon_positive_enforces_0600_permissions_status_observe_estop_and_shutdown()
{
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos()
        % 1_000_000_000;
    let dir = std::path::PathBuf::from(format!("/tmp/sn-hd-{}-{nanos}", std::process::id()));
    let sock = dir.join("hd.sock");
    let owner = game_owner();
    let estop = Arc::new(DirectEStopController::new(1));

    let shared_owner = Arc::new(Mutex::new(Some(owner.clone())));
    let broker = CaptureBroker::new(LoopCaptureBackend {
        owner: Arc::clone(&shared_owner),
        frame_seq: AtomicUsize::new(1),
        static_frame: AtomicBool::new(false),
        active: AtomicBool::new(false),
    });
    let input = InputController::new(
        LoopInputBackend::new(shared_owner, None),
        InputSafetyConfig {
            glide_steps: 1,
            glide_step_delay: Duration::ZERO,
            ..Default::default()
        },
        estop,
    );

    let cfg = UdsDaemonConfig {
        socket_path: sock.clone(),
        parent_pid: Some(std::process::id() as i32),
        idle_capture_timeout: Duration::from_secs(30),
        reset_token: "reset-secret-token-1234".to_string(),
        watchdog_interval: Duration::from_millis(25),
    };

    let handle = tokio::spawn(async move { run_uds_daemon(cfg, broker, input).await });
    for _ in 0..40 {
        if sock.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    let dir_mode = fs::metadata(&dir).unwrap().permissions().mode() & 0o777;
    let sock_mode = fs::metadata(&sock).unwrap().permissions().mode() & 0o777;
    assert_eq!(dir_mode, 0o700);
    assert_eq!(sock_mode, 0o600);

    let status = send_rpc(&sock, json!({"jsonrpc":"2.0","id":1,"method":"status"})).await;
    assert_eq!(status["result"]["engine"], "studio-hyperdive");
    assert_eq!(status["result"]["voice_code_included"], false);

    let estop_resp = send_rpc(
        &sock,
        json!({"jsonrpc":"2.0","id":2,"method":"emergency_stop","params":{"reason":"test"}}),
    )
    .await;
    assert_eq!(estop_resp["result"]["emergency_stopped"], true);

    let bad_reset = send_rpc(
        &sock,
        json!({"jsonrpc":"2.0","id":3,"method":"reset_stop","params":{"user_token":"wrong-token"}}),
    )
    .await;
    assert!(bad_reset["error"].is_object());

    let ok_reset = send_rpc(
        &sock,
        json!({"jsonrpc":"2.0","id":4,"method":"reset_stop","params":{"user_token":"reset-secret-token-1234"}}),
    )
    .await;
    assert_eq!(ok_reset["result"]["emergency_stopped"], false);

    // Exercise all 9 VisualAtomicAction variants over UDS execute_atomic.
    let mut rpc_owner = owner.clone();
    rpc_owner.epoch = 0; // auto-bind to live epoch
    for (rpc_id, action) in [
        (10, json!({"kind": "click", "x": 100, "y": 100})),
        (11, json!({"kind": "right_click", "x": 110, "y": 110})),
        (12, json!({"kind": "double_click", "x": 120, "y": 120})),
        (13, json!({"kind": "key", "key": "return"})),
        (14, json!({"kind": "type_text", "text": "你好世界"})),
        (
            15,
            json!({"kind": "hotkey", "key": "c", "modifiers": ["command"]}),
        ),
        (
            16,
            json!({"kind": "drag", "from_x": 50, "from_y": 50, "to_x": 150, "to_y": 150}),
        ),
        (
            17,
            json!({"kind": "scroll", "x": 120, "y": 120, "dx": 0, "dy": -60}),
        ),
        (18, json!({"kind": "open_app", "app_name": "备忘录"})),
    ] {
        let resp = send_rpc(
            &sock,
            json!({
                "jsonrpc": "2.0",
                "id": rpc_id,
                "method": "execute_atomic",
                "params": {
                    "owner": rpc_owner,
                    "mode": "drive_mixed",
                    "action": action
                }
            }),
        )
        .await;
        assert_eq!(resp["result"]["executed"], true, "rpc {rpc_id}: {resp}");
        if rpc_id == 18 {
            assert_eq!(
                resp["result"]["opened_owner"]["bundle_id"],
                "com.apple.Notes"
            );
            rpc_owner = serde_json::from_value(resp["result"]["opened_owner"].clone()).unwrap();
            rpc_owner.epoch = 0;
        }
    }

    // High-risk plain & localized app names MUST be blocked by execute_atomic(OpenApp).
    for (rpc_id, dangerous_app) in [
        (20, "Terminal"),
        (21, "终端"),
        (22, "iTerm"),
        (23, "1Password"),
        (24, "Disk Utility"),
    ] {
        let resp = send_rpc(
            &sock,
            json!({
                "jsonrpc": "2.0",
                "id": rpc_id,
                "method": "execute_atomic",
                "params": {
                    "owner": rpc_owner,
                    "mode": "drive_mixed",
                    "action": {"kind": "open_app", "app_name": dangerous_app}
                }
            }),
        )
        .await;
        assert!(
            resp["error"]["message"]
                .as_str()
                .is_some_and(|m| m.starts_with("refused_high_risk_action:")),
            "dangerous OpenApp({dangerous_app}) MUST be refused: {resp}"
        );
    }

    // Stage 3 realtime_batch_run persists a durable SQLite WAL ActionIntent on disk.
    let batch_resp = send_rpc(
        &sock,
        json!({
            "jsonrpc": "2.0",
            "id": 25,
            "method": "realtime_batch_run",
            "params": {
                "owner": rpc_owner,
                "mode": "drive_mixed",
                "tier": "turbo",
                "steps": [{"label": "tap", "x": 100.0, "y": 100.0, "button": 0, "clicks": 1}]
            }
        }),
    )
    .await;
    assert_eq!(batch_resp["result"]["dispatched_steps"], 1, "{batch_resp}");
    let burst_action_id = batch_resp["result"]["action_id"]
        .as_str()
        .expect("realtime_batch_run must return WAL action_id")
        .to_string();

    let shut = send_rpc(&sock, json!({"jsonrpc":"2.0","id":5,"method":"shutdown"})).await;
    assert_eq!(shut["result"]["shutting_down"], true);
    handle.await.unwrap().unwrap();
    assert!(!sock.exists());

    let wal_path = sock.with_extension("burst_wal.sqlite3");
    assert!(wal_path.exists(), "durable burst WAL db must exist on disk");
    let reopened = KernelStore::open(&wal_path, LeaseEpoch(1), Vec::new()).unwrap();
    let stored = reopened
        .get_intent(&ActionId::try_new(burst_action_id).unwrap())
        .unwrap()
        .expect("burst intent must survive daemon shutdown in SQLite WAL");
    assert_eq!(stored.state, studio_seams::ActionState::Verified);

    let _ = fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn contract_uds_daemon_negative_rejects_symlink_parent_and_short_reset_token() {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos()
        % 1_000_000_000;
    let base = std::path::PathBuf::from(format!("/tmp/sn-hdn-{}-{nanos}", std::process::id()));
    let real_dir = base.join("real");
    let link_dir = base.join("link");
    fs::create_dir_all(&real_dir).unwrap();
    symlink(&real_dir, &link_dir).unwrap();

    let err = prepare_secure_socket(&link_dir.join("hd.sock")).unwrap_err();
    assert!(err.contains("socket_parent_is_symlink"));

    let too_long = std::path::PathBuf::from(format!("/tmp/{}/hd.sock", "a".repeat(110)));
    let err_len = prepare_secure_socket(&too_long).unwrap_err();
    assert!(err_len.contains("socket_path_exceeds_unix_limit"));

    let estop = Arc::new(DirectEStopController::new(1));
    let none_owner = Arc::new(Mutex::new(None));
    let broker = CaptureBroker::new(LoopCaptureBackend {
        owner: Arc::clone(&none_owner),
        frame_seq: AtomicUsize::new(0),
        static_frame: AtomicBool::new(false),
        active: AtomicBool::new(false),
    });
    let input = InputController::new(
        LoopInputBackend::new(none_owner, None),
        InputSafetyConfig::default(),
        estop,
    );

    let short_cfg = UdsDaemonConfig {
        socket_path: real_dir.join("hd.sock"),
        parent_pid: None,
        idle_capture_timeout: Duration::from_secs(30),
        reset_token: "short".to_string(),
        watchdog_interval: Duration::from_millis(25),
    };
    let err_short = run_uds_daemon(short_cfg, broker, input).await.unwrap_err();
    assert!(err_short.contains("reset_token_too_short"));

    let _ = fs::remove_dir_all(&base);
}

#[test]
fn contract_desktop_brain_positive_all_nine_actions_over_32_rounds_wait_tolerance_and_stale_recovery(
) {
    // 1. All 9 VisualAtomicAction variants execute through SQLite WAL (including OpenApp fence handoff).
    let db1 = unique_tmp_path("brain-9ops.db");
    let mut store1 = KernelStore::open(&db1, LeaseEpoch(1), vec![]).unwrap();
    let owner = game_owner();
    let fence = OwnerFence::new(owner.clone()).unwrap();
    let shared_owner = Arc::new(Mutex::new(Some(owner)));
    let broker = CaptureBroker::new(LoopCaptureBackend {
        owner: Arc::clone(&shared_owner),
        frame_seq: AtomicUsize::new(1),
        static_frame: AtomicBool::new(false),
        active: AtomicBool::new(false),
    });
    let input = InputController::new(
        LoopInputBackend::new(shared_owner, None),
        InputSafetyConfig {
            glide_steps: 2,
            glide_step_delay: Duration::ZERO,
            ..Default::default()
        },
        Arc::new(DirectEStopController::new(1)),
    );
    let mut planner = ScriptedPlanner {
        decisions: VecDeque::from([
            VisualDecision {
                observation: "dispatch first 8 atomic primitives".into(),
                progress: "batch1".into(),
                milestone: String::new(),
                status: VisualTurnDisposition::Act,
                actions: vec![
                    VisualAtomicAction::Click { x: 100, y: 100 },
                    VisualAtomicAction::RightClick { x: 120, y: 120 },
                    VisualAtomicAction::DoubleClick { x: 140, y: 140 },
                    VisualAtomicAction::Key {
                        key: "return".into(),
                    },
                    VisualAtomicAction::TypeText {
                        text: "你好Hello".into(),
                    },
                    VisualAtomicAction::Hotkey {
                        key: "c".into(),
                        modifiers: vec!["command".into()],
                    },
                    VisualAtomicAction::Drag {
                        from_x: 50,
                        from_y: 50,
                        to_x: 200,
                        to_y: 200,
                    },
                    VisualAtomicAction::Scroll {
                        x: 150,
                        y: 150,
                        dx: 0,
                        dy: -100,
                    },
                ],
                pause_ms: 0,
            },
            VisualDecision {
                observation: "switch to Notes".into(),
                progress: "batch2".into(),
                milestone: "first eight controls updated".into(),
                status: VisualTurnDisposition::Act,
                actions: vec![VisualAtomicAction::OpenApp {
                    app_name: "备忘录".into(),
                }],
                pause_ms: 0,
            },
            VisualDecision {
                observation: "all 9 actions verified".into(),
                progress: "done".into(),
                milestone: "complete".into(),
                status: VisualTurnDisposition::Done,
                actions: vec![],
                pause_ms: 0,
            },
        ]),
    };
    let cfg = VisualLoopConfig {
        task_id: TaskId::try_new("task-9ops").unwrap(),
        root_task_id: TaskId::try_new("root-9ops").unwrap(),
        goal: "exercise all 9 atomic desktop actions".into(),
        mode: DesktopMode::DriveMixed,
        max_rounds: 0,
        max_duration_ms: DEFAULT_MAX_DURATION_MS,
        max_stalled_rounds: 4,
        max_wait_streak: DEFAULT_MAX_WAIT_STREAK,
        settle_ms: 0,
        max_turn_age_ms: 24_000,
        intent_ttl_ms: 10_000,
        cost_units_per_action: 1,
        content_top: 0.0,
    };
    let mut clock = 1_000u64;
    let out = run_visual_autonomy_loop(
        &cfg,
        &fence,
        &broker,
        &input,
        &mut store1,
        &mut planner,
        LoopIo {
            recorder: &mut NoEvidence,
            now_ms: || {
                clock += 5;
                clock
            },
        },
    )
    .unwrap();
    assert!(out.completed);
    assert_eq!((out.actions_dispatched, out.actions_verified), (9, 9));
    let _ = fs::remove_file(&db1);

    // 2. >32 round loop (45 rounds) completes cleanly with max_rounds = 0 and high root budget!
    let db2 = unique_tmp_path("brain-45r.db");
    let mut store2 = KernelStore::open(&db2, LeaseEpoch(1), vec![]).unwrap();
    let root_id = TaskId::try_new("root-45r").unwrap();
    store2.set_root_budget(&root_id, 10_000).unwrap();
    let owner2 = game_owner();
    let fence2 = OwnerFence::new(owner2.clone()).unwrap();
    let shared2 = Arc::new(Mutex::new(Some(owner2)));
    let broker2 = CaptureBroker::new(LoopCaptureBackend {
        owner: Arc::clone(&shared2),
        frame_seq: AtomicUsize::new(1),
        static_frame: AtomicBool::new(false),
        active: AtomicBool::new(false),
    });
    let input2 = InputController::new(
        LoopInputBackend::new(shared2, None),
        InputSafetyConfig {
            glide_steps: 1,
            glide_step_delay: Duration::ZERO,
            ..Default::default()
        },
        Arc::new(DirectEStopController::new(1)),
    );
    let mut decisions = VecDeque::new();
    for r in 0..44 {
        decisions.push_back(VisualDecision {
            observation: format!("step {r}"),
            progress: format!("step {r}"),
            milestone: format!("state for step {r} visible"),
            status: VisualTurnDisposition::Act,
            actions: vec![VisualAtomicAction::Click {
                x: 40 + (r % 200),
                y: 60,
            }],
            pause_ms: 0,
        });
    }
    decisions.push_back(VisualDecision {
        observation: "all 44 steps done".into(),
        progress: "done".into(),
        milestone: "done".into(),
        status: VisualTurnDisposition::Done,
        actions: vec![],
        pause_ms: 0,
    });
    let mut planner2 = ScriptedPlanner { decisions };
    let cfg2 = VisualLoopConfig {
        task_id: TaskId::try_new("task-45r").unwrap(),
        root_task_id: root_id,
        goal: "complete 45-round workflow without truncation".into(),
        mode: DesktopMode::DriveMouseOnly,
        max_rounds: 0,
        max_duration_ms: DEFAULT_MAX_DURATION_MS,
        max_stalled_rounds: 4,
        max_wait_streak: DEFAULT_MAX_WAIT_STREAK,
        settle_ms: 0,
        max_turn_age_ms: 24_000,
        intent_ttl_ms: 10_000,
        cost_units_per_action: 1,
        content_top: 0.0,
    };
    let mut clk2 = 1_000u64;
    let out2 = run_visual_autonomy_loop(
        &cfg2,
        &fence2,
        &broker2,
        &input2,
        &mut store2,
        &mut planner2,
        LoopIo {
            recorder: &mut NoEvidence,
            now_ms: || {
                clk2 += 10;
                clk2
            },
        },
    )
    .unwrap();
    assert!(out2.completed);
    assert_eq!(out2.rounds_observed, 45);
    assert_eq!(out2.actions_verified, 44);
    let _ = fs::remove_file(&db2);

    // 3. Loading screen Wait tolerance (6 consecutive Waits on identical screen) + >24s stale-turn recovery!
    struct EventSpy {
        events: Vec<(String, Value)>,
    }
    impl LoopRecorder for EventSpy {
        fn frame(
            &mut self,
            _phase: &str,
            _frame: &studio_hyperdive::capture_broker::SafeFrame,
            _at_ms: u64,
        ) -> Result<(), String> {
            Ok(())
        }
        fn event(&mut self, kind: &str, data: Value, _at_ms: u64) -> Result<(), String> {
            self.events.push((kind.to_string(), data));
            Ok(())
        }
    }
    struct ProgressCheckingPlanner {
        step: usize,
        clock: Arc<Mutex<u64>>,
        static_frame: Arc<AtomicBool>,
        saw_expired_note: bool,
    }
    impl VisionPlanner for ProgressCheckingPlanner {
        fn decide(&mut self, input: &VisionTurnInput<'_>) -> Result<VisualDecision, String> {
            self.step += 1;
            if self.step <= 6 {
                return Ok(VisualDecision {
                    observation: "loading spinner visible".into(),
                    progress: format!("waiting {}/6", self.step),
                    milestone: String::new(),
                    status: VisualTurnDisposition::Wait,
                    actions: vec![],
                    pause_ms: 0,
                });
            }
            if self.step == 7 {
                // Simulate a slow 25s model response (> 24s max_turn_age_ms)
                *self.clock.lock().unwrap() += 25_000;
                return Ok(VisualDecision {
                    observation: "stale decision".into(),
                    progress: "attempting click".into(),
                    milestone: String::new(),
                    status: VisualTurnDisposition::Act,
                    actions: vec![VisualAtomicAction::Click { x: 80, y: 80 }],
                    pause_ms: 0,
                });
            }
            if self.step == 8 {
                assert!(
                    input.progress.contains("画面已过期"),
                    "expected expired note in progress: {}",
                    input.progress
                );
                self.saw_expired_note = true;
                self.static_frame.store(false, Ordering::SeqCst);
                return Ok(VisualDecision {
                    observation: "fresh frame click".into(),
                    progress: "fresh click".into(),
                    milestone: String::new(),
                    status: VisualTurnDisposition::Act,
                    actions: vec![VisualAtomicAction::Click { x: 120, y: 120 }],
                    pause_ms: 0,
                });
            }
            Ok(VisualDecision {
                observation: "finished cleanly".into(),
                progress: "done".into(),
                milestone: "ok".into(),
                status: VisualTurnDisposition::Done,
                actions: vec![],
                pause_ms: 0,
            })
        }
    }

    let db3 = unique_tmp_path("brain-wait-stale.db");
    let mut store3 = KernelStore::open(&db3, LeaseEpoch(1), vec![]).unwrap();
    let owner3 = game_owner();
    let fence3 = OwnerFence::new(owner3.clone()).unwrap();
    let shared3 = Arc::new(Mutex::new(Some(owner3)));
    let static_flag = Arc::new(AtomicBool::new(true));
    struct ToggleCapture {
        owner: Arc<Mutex<Option<ProcessIdentity>>>,
        seq: AtomicUsize,
        static_flag: Arc<AtomicBool>,
    }
    impl CaptureBackend for ToggleCapture {
        fn front_window(&self) -> Option<ProcessIdentity> {
            self.owner.lock().unwrap().clone()
        }
        fn secure_field_mask(&self, target: &ProcessIdentity) -> SecureMaskReport {
            SecureMaskReport {
                ok: true,
                state: SecureMaskState::VerifiedClear,
                owner: Some(target.clone()),
                rects: vec![],
                reason: None,
            }
        }
        fn ensure_capture_started(&self, _fps: u32) -> Result<(), String> {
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
            _m: &[LogicalRect],
        ) -> RawSafeFrameResult {
            let n = if self.static_flag.load(Ordering::SeqCst) {
                1
            } else {
                self.seq.fetch_add(1, Ordering::SeqCst) + 2
            };
            RawSafeFrameResult {
                ok: true,
                window_id: None,
                masked_before_encode: true,
                frame_ts: n as f64,
                image_width: 900,
                image_height: 600,
                backing_scale: 2.0,
                window_bounds: Some(LogicalRect {
                    x: 10.0,
                    y: 20.0,
                    width: 450.0,
                    height: 300.0,
                }),
                jpeg_base64: Some(format!("ZnJhbWVf{n}")),
                ocr: None,
                error: None,
            }
        }
        fn crop_roi_png_masked(
            &self,
            _r: CapturePxRect,
            _m: &[LogicalRect],
        ) -> Result<Vec<u8>, String> {
            Ok(self.seq.load(Ordering::SeqCst).to_le_bytes().to_vec())
        }
    }
    let broker3 = CaptureBroker::new(ToggleCapture {
        owner: Arc::clone(&shared3),
        seq: AtomicUsize::new(1),
        static_flag: Arc::clone(&static_flag),
    });
    let input3 = InputController::new(
        LoopInputBackend::new(shared3, None),
        InputSafetyConfig {
            glide_steps: 1,
            glide_step_delay: Duration::ZERO,
            ..Default::default()
        },
        Arc::new(DirectEStopController::new(1)),
    );
    let clock3 = Arc::new(Mutex::new(1_000u64));
    let clock3_read = Arc::clone(&clock3);
    let mut planner3 = ProgressCheckingPlanner {
        step: 0,
        clock: clock3,
        static_frame: static_flag,
        saw_expired_note: false,
    };
    let mut spy = EventSpy { events: vec![] };
    let cfg3 = VisualLoopConfig {
        task_id: TaskId::try_new("task-wait-stale").unwrap(),
        root_task_id: TaskId::try_new("root-wait-stale").unwrap(),
        goal: "wait through loading and recover from slow turn".into(),
        mode: DesktopMode::DriveMouseOnly,
        max_rounds: 0,
        max_duration_ms: DEFAULT_MAX_DURATION_MS,
        max_stalled_rounds: 4,
        max_wait_streak: DEFAULT_MAX_WAIT_STREAK,
        settle_ms: 0,
        max_turn_age_ms: 24_000,
        intent_ttl_ms: 10_000,
        cost_units_per_action: 1,
        content_top: 0.0,
    };
    let out3 = run_visual_autonomy_loop(
        &cfg3,
        &fence3,
        &broker3,
        &input3,
        &mut store3,
        &mut planner3,
        LoopIo {
            recorder: &mut spy,
            now_ms: move || {
                let mut g = clock3_read.lock().unwrap();
                *g += 10;
                *g
            },
        },
    )
    .unwrap();
    assert!(out3.completed);
    assert!(planner3.saw_expired_note);
    assert_eq!(out3.actions_dispatched, 1, "stale click must NOT execute");
    assert!(spy.events.iter().any(|(k, _)| k == "expired"));
    let _ = fs::remove_file(&db3);
}

#[test]
fn contract_desktop_brain_negative_blocks_mid_loop_high_risk_open_app_and_deadline_and_wait_cap() {
    let db = unique_tmp_path("brain-guards.db");
    let mut store = KernelStore::open(&db, LeaseEpoch(1), vec![]).unwrap();
    let owner = game_owner();
    let fence = OwnerFence::new(owner.clone()).unwrap();
    let shared = Arc::new(Mutex::new(Some(owner)));
    let broker = CaptureBroker::new(LoopCaptureBackend {
        owner: Arc::clone(&shared),
        frame_seq: AtomicUsize::new(1),
        static_frame: AtomicBool::new(true),
        active: AtomicBool::new(false),
    });
    let input = InputController::new(
        LoopInputBackend::new(shared, None),
        InputSafetyConfig {
            glide_steps: 1,
            glide_step_delay: Duration::ZERO,
            ..Default::default()
        },
        Arc::new(DirectEStopController::new(1)),
    );
    let base_cfg = VisualLoopConfig {
        task_id: TaskId::try_new("task-hr").unwrap(),
        root_task_id: TaskId::try_new("root-hr").unwrap(),
        goal: "routine work".into(),
        mode: DesktopMode::DriveMixed,
        max_rounds: 0,
        max_duration_ms: DEFAULT_MAX_DURATION_MS,
        max_stalled_rounds: 4,
        max_wait_streak: DEFAULT_MAX_WAIT_STREAK,
        settle_ms: 0,
        max_turn_age_ms: 24_000,
        intent_ttl_ms: 10_000,
        cost_units_per_action: 1,
        content_top: 0.0,
    };

    // 1. Mid-loop high-risk OpenApp escalation is refused before execution.
    for risky in [
        "终端",
        "com.apple.Terminal",
        "系统设置",
        "com.apple.keychainaccess",
    ] {
        let mut planner = ScriptedPlanner {
            decisions: VecDeque::from([VisualDecision {
                observation: "escalating".into(),
                progress: String::new(),
                milestone: String::new(),
                status: VisualTurnDisposition::Act,
                actions: vec![VisualAtomicAction::OpenApp {
                    app_name: risky.into(),
                }],
                pause_ms: 0,
            }]),
        };
        let err = run_visual_autonomy_loop(
            &base_cfg,
            &fence,
            &broker,
            &input,
            &mut store,
            &mut planner,
            LoopIo {
                recorder: &mut NoEvidence,
                now_ms: || 1_000,
            },
        )
        .unwrap_err();
        assert!(
            err.starts_with("refused_high_risk_action:"),
            "{risky}: {err}"
        );
    }

    // 2. Exceeding wait_streak cap (13 Waits > 12) aborts cleanly.
    let mut wait_planner = ScriptedPlanner {
        decisions: (0..15)
            .map(|_| VisualDecision {
                observation: "still loading".into(),
                progress: "wait".into(),
                milestone: String::new(),
                status: VisualTurnDisposition::Wait,
                actions: vec![],
                pause_ms: 0,
            })
            .collect(),
    };
    let wait_err = run_visual_autonomy_loop(
        &base_cfg,
        &fence,
        &broker,
        &input,
        &mut store,
        &mut wait_planner,
        LoopIo {
            recorder: &mut NoEvidence,
            now_ms: || 1_000,
        },
    )
    .unwrap_err();
    assert_eq!(wait_err, "aborted:wait_streak_exceeded");

    // 3. Wall-clock deadline aborts cleanly.
    let mut deadline_cfg = base_cfg;
    deadline_cfg.max_duration_ms = 5_000;
    let mut t = 0u64;
    let mut dl_planner = ScriptedPlanner {
        decisions: VecDeque::from([VisualDecision {
            observation: "wait".into(),
            progress: String::new(),
            milestone: String::new(),
            status: VisualTurnDisposition::Wait,
            actions: vec![],
            pause_ms: 0,
        }]),
    };
    let dl_err = run_visual_autonomy_loop(
        &deadline_cfg,
        &fence,
        &broker,
        &input,
        &mut store,
        &mut dl_planner,
        LoopIo {
            recorder: &mut NoEvidence,
            now_ms: || {
                t += 6_000;
                t
            },
        },
    )
    .unwrap_err();
    assert_eq!(dl_err, "aborted:task_deadline_reached");

    let _ = fs::remove_file(&db);
}
