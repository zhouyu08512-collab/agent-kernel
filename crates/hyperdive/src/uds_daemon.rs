use crate::capture_broker::{CaptureBackend, CaptureBroker, SafeFrameRequest};
use crate::combo::{builtin_game_combos, ComboSequence};
use crate::desktop_brain::check_mid_loop_open_app_risk;
use crate::hid_scheduler::HidScheduler;
use crate::input_controller::{InputBackend, InputController};
use crate::macos_driver::event_tap_is_active;
use crate::metal_driver::{metal_probe, metal_sck_is_running, metal_sck_stop};
use crate::process_identity::{is_pid_alive, process_start_time_us, OwnerFence, ProcessIdentity};
use crate::realtime_engine::{BatchStep, ControlledBatchBackend, RealtimeBatchExecutor, SpeedTier};
use crate::safety_watch::{MacosEventSource, SafetyWatch};
use crate::servo::VisualServoController;
use crate::target_app::{bring_to_front, MacosActivator};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::fs;
use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use studio_glacier::egress_client::sha256_hex;
use studio_glacier::kernel_store::KernelStore;
use studio_seams::{
    ActionId, ActionIntent, CapabilityGrant, CapturePxRect, DesktopLogicalPt, DesktopMode,
    LeaseEpoch, MotionProfile, TaskId, VisualAtomicAction,
};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::watch;

#[derive(Debug, Clone)]
pub struct UdsDaemonConfig {
    pub socket_path: PathBuf,
    pub parent_pid: Option<i32>,
    pub idle_capture_timeout: Duration,
    pub reset_token: String,
    pub watchdog_interval: Duration,
}

#[derive(Debug, Serialize, Deserialize)]
struct JsonRpcRequest {
    jsonrpc: Option<String>,
    id: Option<Value>,
    method: String,
    #[serde(default)]
    params: Value,
}

#[derive(Debug, Serialize, Deserialize)]
struct JsonRpcError {
    code: i32,
    message: String,
}

#[derive(Debug, Serialize, Deserialize)]
struct JsonRpcResponse {
    jsonrpc: &'static str,
    id: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<JsonRpcError>,
}

impl JsonRpcResponse {
    fn ok(id: Value, result: Value) -> Self {
        Self {
            jsonrpc: "2.0",
            id,
            result: Some(result),
            error: None,
        }
    }

    fn err(id: Value, code: i32, message: impl Into<String>) -> Self {
        Self {
            jsonrpc: "2.0",
            id,
            result: None,
            error: Some(JsonRpcError {
                code,
                message: message.into(),
            }),
        }
    }
}

struct DaemonState<C, I>
where
    C: CaptureBackend,
    I: InputBackend,
{
    started_at: Instant,
    parent_pid: Option<i32>,
    reset_token: String,
    capture: CaptureBroker<C>,
    input: Arc<InputController<I>>,
    burst_store: Mutex<KernelStore>,
    recovered_burst_intents: Vec<String>,
    burst_seq: AtomicU64,
    shutdown_tx: watch::Sender<bool>,
}

fn daemon_now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn sync_store_epoch(store: &mut KernelStore, target_epoch: u64) -> Result<LeaseEpoch, String> {
    let mut current = store
        .current_epoch()
        .map_err(|e| format!("wal_read_epoch:{e}"))?;
    while current.0 < target_epoch {
        current = store
            .advance_epoch()
            .map_err(|e| format!("wal_advance_epoch:{e}"))?;
    }
    Ok(current)
}

fn begin_burst_wal_intent<C: CaptureBackend, I: InputBackend>(
    state: &DaemonState<C, I>,
    kind: &str,
    owner: &ProcessIdentity,
    summary: &str,
) -> Result<ActionId, String> {
    if state.input.is_emergency_stopped() {
        return Err("refused:estop_engaged".to_string());
    }
    let seq = state.burst_seq.fetch_add(1, Ordering::SeqCst) + 1;
    let now = daemon_now_ms();
    let (epoch, _) = state.input.epoch_and_human_seq();
    let action_id = ActionId::try_new(format!("hd-{kind}-{now}-{seq}"))
        .map_err(|e| format!("wal_action_id:{e}"))?;
    let task_id =
        TaskId::try_new(format!("hd-task-{kind}-{seq}")).map_err(|e| format!("wal_task_id:{e}"))?;
    let root_task_id =
        TaskId::try_new(format!("hd-root-{kind}")).map_err(|e| format!("wal_root_task_id:{e}"))?;
    let mut store = state
        .burst_store
        .lock()
        .map_err(|_| "burst_wal_poisoned".to_string())?;
    let store_epoch = sync_store_epoch(&mut store, epoch)?;
    let intent = ActionIntent {
        action_id: action_id.clone(),
        task_id,
        intent_revision: seq,
        target: owner.to_target_identity(),
        permission: CapabilityGrant::DriveRealInput,
        lease_epoch: store_epoch,
        payload_sha256: sha256_hex(
            format!("{kind}|{summary}|{}|{seq}", owner.bundle_id).as_bytes(),
        ),
        expires_at_ms: now.saturating_add(30_000),
    };
    store
        .propose_intent(intent, &root_task_id, now)
        .map_err(|e| format!("wal_propose:{e}"))?;
    store
        .authorize_intent(&action_id, now)
        .map_err(|e| format!("wal_authorize:{e}"))?;
    store
        .prepare_intent(&action_id, now)
        .map_err(|e| format!("wal_prepare:{e}"))?;
    store
        .begin_dispatching(&action_id, now, 0, state.input.is_emergency_stopped())
        .map_err(|e| format!("wal_dispatch:{e}"))?;
    Ok(action_id)
}

fn finish_burst_wal_intent<C: CaptureBackend, I: InputBackend>(
    state: &DaemonState<C, I>,
    action_id: &ActionId,
    ok: bool,
    err_reason: Option<&str>,
) {
    let now = daemon_now_ms();
    if let Ok(mut store) = state.burst_store.lock() {
        let _ = store.mark_dispatched(action_id, now);
        if ok {
            let _ = store.mark_verified(action_id, now);
        } else {
            let _ = store.mark_failed(action_id, err_reason.unwrap_or("burst_failed"), now);
        }
    }
}

pub fn prepare_secure_socket(socket_path: &Path) -> Result<UnixListener, String> {
    if socket_path.as_os_str().len() > 100 {
        return Err(format!(
            "refused:socket_path_exceeds_unix_limit:{}",
            socket_path.as_os_str().len()
        ));
    }
    let parent = socket_path
        .parent()
        .ok_or_else(|| "socket_path_has_no_parent".to_string())?;
    if parent.exists() {
        let meta = fs::symlink_metadata(parent)
            .map_err(|e| format!("stat_socket_dir:{}: {e}", parent.display()))?;
        if meta.file_type().is_symlink() {
            return Err(format!(
                "refused:socket_parent_is_symlink:{}",
                parent.display()
            ));
        }
    } else {
        fs::create_dir_all(parent)
            .map_err(|e| format!("create_socket_dir:{}: {e}", parent.display()))?;
    }
    fs::set_permissions(parent, fs::Permissions::from_mode(0o700))
        .map_err(|e| format!("chmod_0700:{}: {e}", parent.display()))?;

    if let Ok(meta) = fs::symlink_metadata(socket_path) {
        if meta.file_type().is_symlink() || !meta.file_type().is_socket() {
            return Err(format!(
                "refused:existing_path_not_socket:{}",
                socket_path.display()
            ));
        }
        fs::remove_file(socket_path)
            .map_err(|e| format!("remove_stale_socket:{}: {e}", socket_path.display()))?;
    }

    let listener = UnixListener::bind(socket_path)
        .map_err(|e| format!("bind_unix_socket:{}: {e}", socket_path.display()))?;
    fs::set_permissions(socket_path, fs::Permissions::from_mode(0o600))
        .map_err(|e| format!("chmod_0600:{}: {e}", socket_path.display()))?;
    Ok(listener)
}

pub async fn run_uds_daemon<C, I>(
    cfg: UdsDaemonConfig,
    capture: CaptureBroker<C>,
    input: InputController<I>,
) -> Result<(), String>
where
    C: CaptureBackend + 'static,
    I: InputBackend + 'static,
{
    if cfg.reset_token.trim().len() < 8 {
        return Err("refused:reset_token_too_short".to_string());
    }
    let listener = prepare_secure_socket(&cfg.socket_path)?;
    let (shutdown_tx, mut shutdown_rx) = watch::channel(false);
    let parent_start_time = cfg.parent_pid.and_then(process_start_time_us);

    let (init_epoch, _) = input.epoch_and_human_seq();
    let wal_db_path = cfg.socket_path.with_extension("burst_wal.sqlite3");
    let mut burst_store = KernelStore::open(&wal_db_path, LeaseEpoch(init_epoch), Vec::new())
        .map_err(|e| format!("open_burst_wal_failed:{e}"))?;
    let recovered_burst_intents: Vec<String> = burst_store
        .recover_after_crash(daemon_now_ms())
        .map_err(|e| format!("recover_burst_wal_failed:{e}"))?
        .into_iter()
        .map(|a| a.as_str().to_string())
        .collect();
    let state = Arc::new(DaemonState {
        started_at: Instant::now(),
        parent_pid: cfg.parent_pid,
        reset_token: cfg.reset_token,
        capture,
        input: Arc::new(input),
        burst_store: Mutex::new(burst_store),
        recovered_burst_intents,
        burst_seq: AtomicU64::new(0),
        shutdown_tx: shutdown_tx.clone(),
    });

    let wd_state = Arc::clone(&state);
    let mut wd_shutdown = shutdown_tx.subscribe();
    let idle_timeout = cfg.idle_capture_timeout;
    let wd_interval = cfg.watchdog_interval.max(Duration::from_millis(20));

    let watchdog = tokio::spawn(async move {
        let mut ticker = tokio::time::interval(wd_interval);
        loop {
            tokio::select! {
                _ = ticker.tick() => {
                    let _ = wd_state.capture.reap_if_idle(idle_timeout);
                    if let Some(ppid) = wd_state.parent_pid {
                        let dead = !is_pid_alive(ppid)
                            || match (parent_start_time, process_start_time_us(ppid)) {
                                (Some(expected), Some(actual)) => expected != actual,
                                (Some(_), None) => true,
                                _ => false,
                            };
                        if dead {
                            let _ = wd_state.input.emergency_stop("parent_process_exited");
                            let _ = wd_state.capture.stop_capture();
                            metal_sck_stop();
                            let _ = wd_state.shutdown_tx.send(true);
                            break;
                        }
                    }
                }
                _ = wd_shutdown.changed() => {
                    if *wd_shutdown.borrow() {
                        break;
                    }
                }
            }
        }
    });

    loop {
        tokio::select! {
            accept_res = listener.accept() => {
                match accept_res {
                    Ok((stream, _)) => {
                        let conn_state = Arc::clone(&state);
                        tokio::spawn(async move {
                            handle_connection(stream, conn_state).await;
                        });
                    }
                    Err(_) => break,
                }
            }
            _ = shutdown_rx.changed() => {
                if *shutdown_rx.borrow() {
                    break;
                }
            }
        }
    }

    let _ = state.input.release_all();
    let _ = state.capture.stop_capture();
    metal_sck_stop();
    let _ = fs::remove_file(&cfg.socket_path);
    let _ = watchdog.await;
    Ok(())
}

async fn handle_connection<C, I>(stream: UnixStream, state: Arc<DaemonState<C, I>>)
where
    C: CaptureBackend + 'static,
    I: InputBackend + 'static,
{
    let (reader, mut writer) = stream.into_split();
    let mut lines = BufReader::new(reader).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        if line.trim().is_empty() {
            continue;
        }
        let resp = match serde_json::from_str::<JsonRpcRequest>(&line) {
            Ok(req) => {
                // CONCURRENCY: offload blocking capture/HID/combo/servo RPCs off Tokio workers so
                // concurrent `emergency_stop` and `status` RPCs never block behind an active burst.
                let is_fast_control = matches!(
                    req.method.as_str(),
                    "status"
                        | "emergency_stop"
                        | "reset_stop"
                        | "release_all"
                        | "shutdown"
                        | "combo_list"
                );
                if is_fast_control {
                    dispatch_rpc(req, &state)
                } else {
                    let st = Arc::clone(&state);
                    tokio::task::spawn_blocking(move || dispatch_rpc(req, &st))
                        .await
                        .unwrap_or_else(|e| {
                            JsonRpcResponse::err(Value::Null, -32603, format!("rpc_task_join:{e}"))
                        })
                }
            }
            Err(e) => JsonRpcResponse::err(Value::Null, -32700, format!("parse_error:{e}")),
        };
        let Ok(mut encoded) = serde_json::to_vec(&resp) else {
            break;
        };
        encoded.push(b'\n');
        if writer.write_all(&encoded).await.is_err() {
            break;
        }
        let _ = writer.flush().await;
    }
}

fn dispatch_rpc<C, I>(req: JsonRpcRequest, state: &Arc<DaemonState<C, I>>) -> JsonRpcResponse
where
    C: CaptureBackend + 'static,
    I: InputBackend + 'static,
{
    let id = req.id.unwrap_or(Value::Null);
    if let Some(ref ver) = req.jsonrpc {
        if ver != "2.0" {
            return JsonRpcResponse::err(id, -32600, "jsonrpc_must_be_2.0");
        }
    }
    let _lease = if matches!(
        req.method.as_str(),
        "execute_atomic" | "combo_run" | "realtime_batch_run" | "servo_drag"
    ) {
        match crate::input_controller::foreground_lease() {
            Ok(lease) => Some(lease),
            Err(reason) => return JsonRpcResponse::err(id, -32001, reason),
        }
    } else {
        None
    };
    match req.method.as_str() {
        "status" => JsonRpcResponse::ok(
            id,
            json!({
                "engine": "studio-hyperdive",
                "version": env!("CARGO_PKG_VERSION"),
                "pid": std::process::id(),
                "parent_pid": state.parent_pid,
                "emergency_stopped": state.input.is_emergency_stopped(),
                "stop_reason": state.input.stop_reason(),
                "capture_active": state.capture.is_capture_active() || metal_sck_is_running(),
                "metal_sck_running": metal_sck_is_running(),
                "event_tap_active": event_tap_is_active(),
                "ax_in_use": event_tap_is_active(),
                "held_tickets": state.input.active_ticket_count(),
                "recovered_burst_intents": state.recovered_burst_intents,
                "native_driver_attached": state.input.is_driver_attached(),
                "voice_code_included": false,
                "uptime_ms": state.started_at.elapsed().as_millis() as u64,
            }),
        ),
        "front_window" => match state.capture.front_window() {
            Some(win) => JsonRpcResponse::ok(id, serde_json::to_value(win).unwrap_or(Value::Null)),
            None => JsonRpcResponse::err(id, -32004, "front_window_unavailable"),
        },
        "execute_atomic" => {
            #[derive(Deserialize)]
            struct AtomicStepParams {
                owner: ProcessIdentity,
                mode: DesktopMode,
                #[serde(default = "default_motion_profile")]
                profile: MotionProfile,
                action: VisualAtomicAction,
                #[serde(default)]
                activate: bool,
            }
            fn default_motion_profile() -> MotionProfile {
                MotionProfile::SmoothGlide
            }
            let parsed: AtomicStepParams = match serde_json::from_value(req.params) {
                Ok(p) => p,
                Err(e) => {
                    return JsonRpcResponse::err(id, -32602, format!("invalid_atomic_params:{e}"))
                }
            };
            if matches!(
                parsed.mode,
                DesktopMode::Observe | DesktopMode::AssistPublicAx
            ) {
                return JsonRpcResponse::err(
                    id,
                    -32005,
                    "refused:execute_atomic_requires_drive_mode",
                );
            }
            let mut owner = parsed.owner;
            let mut _watch = None;
            if parsed.activate {
                if state.input.is_emergency_stopped() {
                    return JsonRpcResponse::err(id, -32006, "refused:emergency_stop_active");
                }
                if let Err(e) = bring_to_front(
                    &owner.bundle_id,
                    Some(owner.window_id),
                    &MacosActivator,
                    || state.capture.front_window(),
                    Duration::from_secs(2),
                ) {
                    return JsonRpcResponse::err(id, -32006, e);
                }
                match SafetyWatch::start(
                    Arc::clone(&state.input),
                    MacosEventSource::default(),
                    |_| {},
                ) {
                    Ok(w) => _watch = Some(w),
                    Err(e) => return JsonRpcResponse::err(id, -32006, e),
                }
                std::thread::sleep(Duration::from_millis(300));
                match state.input.arm_takeover_baseline() {
                    Ok((epoch, human_seq)) => {
                        owner.epoch = epoch;
                        owner.human_seq = human_seq;
                    }
                    Err(e) => return JsonRpcResponse::err(id, -32006, e),
                }
            }
            if owner.epoch == 0 {
                let (cur_epoch, cur_seq) = state.input.epoch_and_human_seq();
                owner.epoch = cur_epoch;
                owner.human_seq = cur_seq;
            }
            let fence = match OwnerFence::new(owner) {
                Ok(f) => f,
                Err(e) => return JsonRpcResponse::err(id, -32602, e),
            };
            let mut opened_owner: Option<ProcessIdentity> = None;
            let res = match parsed.action {
                VisualAtomicAction::Click { x, y } => state
                    .input
                    .click_with_profile(
                        &fence,
                        0,
                        DesktopLogicalPt {
                            x: f64::from(x),
                            y: f64::from(y),
                        },
                        parsed.mode,
                        parsed.profile,
                    )
                    .map(|_| ()),
                VisualAtomicAction::RightClick { x, y } => state
                    .input
                    .right_click(
                        &fence,
                        DesktopLogicalPt {
                            x: f64::from(x),
                            y: f64::from(y),
                        },
                        parsed.mode,
                        parsed.profile,
                    )
                    .map(|_| ()),
                VisualAtomicAction::DoubleClick { x, y } => state
                    .input
                    .double_click(
                        &fence,
                        DesktopLogicalPt {
                            x: f64::from(x),
                            y: f64::from(y),
                        },
                        parsed.mode,
                        parsed.profile,
                    )
                    .map(|_| ()),
                VisualAtomicAction::Key { key } => {
                    state.input.stroke_key(&fence, &key, parsed.mode)
                }
                VisualAtomicAction::TypeText { text } => {
                    state.input.type_text(&fence, &text, parsed.mode)
                }
                VisualAtomicAction::Hotkey { key, modifiers } => {
                    state.input.hotkey(&fence, &key, &modifiers, parsed.mode)
                }
                VisualAtomicAction::Drag {
                    from_x,
                    from_y,
                    to_x,
                    to_y,
                } => state
                    .input
                    .drag(
                        &fence,
                        DesktopLogicalPt {
                            x: f64::from(from_x),
                            y: f64::from(from_y),
                        },
                        DesktopLogicalPt {
                            x: f64::from(to_x),
                            y: f64::from(to_y),
                        },
                        parsed.mode,
                        parsed.profile,
                    )
                    .map(|_| ()),
                VisualAtomicAction::Scroll { x, y, dx, dy } => state.input.scroll(
                    &fence,
                    DesktopLogicalPt {
                        x: f64::from(x),
                        y: f64::from(y),
                    },
                    dx,
                    dy,
                    parsed.mode,
                    parsed.profile,
                ),
                VisualAtomicAction::OpenApp { app_name } => {
                    check_mid_loop_open_app_risk(&app_name, &fence.expected.bundle_id).and_then(
                        |()| {
                            state
                                .input
                                .open_app(&fence, &app_name, parsed.mode)
                                .map(|next| {
                                    opened_owner = Some(next);
                                })
                        },
                    )
                }
            };
            match res {
                Ok(()) => JsonRpcResponse::ok(
                    id,
                    json!({
                        "executed": true,
                        "mode": parsed.mode,
                        "held_tickets": state.input.active_ticket_count(),
                        "opened_owner": opened_owner,
                    }),
                ),
                Err(e) => JsonRpcResponse::err(id, -32006, e),
            }
        }
        "observe" => {
            let obs_req: SafeFrameRequest = if req.params.is_null() {
                SafeFrameRequest::default()
            } else {
                match serde_json::from_value(req.params) {
                    Ok(r) => r,
                    Err(e) => {
                        return JsonRpcResponse::err(id, -32602, format!("invalid_params:{e}"))
                    }
                }
            };
            match state
                .capture
                .observe(state.input.is_emergency_stopped(), &obs_req)
            {
                Ok(frame) => {
                    JsonRpcResponse::ok(id, serde_json::to_value(frame).unwrap_or(Value::Null))
                }
                Err(e) => JsonRpcResponse::err(id, -32001, e),
            }
        }
        "crop_roi" => {
            let rect: CapturePxRect = match serde_json::from_value(
                req.params
                    .get("rect")
                    .cloned()
                    .unwrap_or_else(|| req.params.clone()),
            ) {
                Ok(r) => r,
                Err(e) => return JsonRpcResponse::err(id, -32602, format!("invalid_roi_rect:{e}")),
            };
            let target_fps = req
                .params
                .get("target_fps")
                .and_then(Value::as_u64)
                .unwrap_or(4) as u32;
            match state
                .capture
                .crop_roi(state.input.is_emergency_stopped(), rect, target_fps)
            {
                Ok(roi) => {
                    JsonRpcResponse::ok(id, serde_json::to_value(roi).unwrap_or(Value::Null))
                }
                Err(e) => JsonRpcResponse::err(id, -32002, e),
            }
        }
        "metal_probe" => JsonRpcResponse::ok(
            id,
            serde_json::to_value(metal_probe()).unwrap_or(Value::Null),
        ),
        "combo_list" => JsonRpcResponse::ok(id, json!({ "combos": builtin_game_combos() })),
        "combo_run" => {
            #[derive(Deserialize)]
            struct ComboRunParams {
                owner: ProcessIdentity,
                mode: DesktopMode,
                #[serde(default)]
                combo_name: Option<String>,
                #[serde(default)]
                combo: Option<ComboSequence>,
            }
            let parsed: ComboRunParams = match serde_json::from_value(req.params) {
                Ok(p) => p,
                Err(e) => {
                    return JsonRpcResponse::err(id, -32602, format!("invalid_combo_params:{e}"))
                }
            };
            if matches!(
                parsed.mode,
                DesktopMode::Observe | DesktopMode::AssistPublicAx
            ) {
                return JsonRpcResponse::err(id, -32005, "refused:combo_requires_drive_mode");
            }
            let seq = match (parsed.combo, parsed.combo_name.as_deref()) {
                (Some(c), _) => c,
                (None, Some(name)) => {
                    let needle = name.trim().to_ascii_lowercase();
                    match builtin_game_combos()
                        .into_iter()
                        .find(|c| c.name.to_ascii_lowercase() == needle)
                    {
                        Some(found) => found,
                        None => return JsonRpcResponse::err(id, -32004, "combo_not_found"),
                    }
                }
                (None, None) => {
                    return JsonRpcResponse::err(id, -32602, "missing_combo_or_combo_name")
                }
            };
            let mut owner = parsed.owner;
            if owner.epoch == 0 {
                let (cur_epoch, cur_seq) = state.input.epoch_and_human_seq();
                owner.epoch = cur_epoch;
                owner.human_seq = cur_seq;
            }
            let fence = match OwnerFence::new(owner) {
                Ok(f) => f,
                Err(e) => return JsonRpcResponse::err(id, -32602, e),
            };
            let action_id = match begin_burst_wal_intent(
                state,
                "combo",
                &fence.expected,
                &format!("combo:{}", seq.name),
            ) {
                Ok(aid) => aid,
                Err(e) => return JsonRpcResponse::err(id, -32006, e),
            };
            let sched = HidScheduler::for_studio(state.input.as_ref(), &fence, parsed.mode);
            let report = sched.run_combo(&seq, &|| state.input.is_emergency_stopped());
            metal_sck_stop();
            finish_burst_wal_intent(state, &action_id, report.ok, report.abort_reason.as_deref());
            let mut out = serde_json::to_value(report).unwrap_or(Value::Null);
            if let Some(obj) = out.as_object_mut() {
                obj.insert("action_id".to_string(), json!(action_id.as_str()));
            }
            JsonRpcResponse::ok(id, out)
        }
        "realtime_batch_run" => {
            #[derive(Deserialize)]
            struct BatchRunParams {
                owner: ProcessIdentity,
                mode: DesktopMode,
                #[serde(default)]
                tier: SpeedTier,
                #[serde(default)]
                budget_ms: Option<u64>,
                steps: Vec<BatchStep>,
            }
            let parsed: BatchRunParams = match serde_json::from_value(req.params) {
                Ok(p) => p,
                Err(e) => {
                    return JsonRpcResponse::err(id, -32602, format!("invalid_batch_params:{e}"))
                }
            };
            if matches!(
                parsed.mode,
                DesktopMode::Observe | DesktopMode::AssistPublicAx
            ) {
                return JsonRpcResponse::err(id, -32005, "refused:batch_requires_drive_mode");
            }
            let mut owner = parsed.owner;
            if owner.epoch == 0 {
                let (cur_epoch, cur_seq) = state.input.epoch_and_human_seq();
                owner.epoch = cur_epoch;
                owner.human_seq = cur_seq;
            }
            let fence = match OwnerFence::new(owner) {
                Ok(f) => f,
                Err(e) => return JsonRpcResponse::err(id, -32602, e),
            };
            let profile = if parsed.mode == DesktopMode::HighSpeedBench {
                MotionProfile::HighSpeedDirect
            } else {
                MotionProfile::SmoothGlide
            };
            let action_id = match begin_burst_wal_intent(
                state,
                "batch",
                &fence.expected,
                &format!("batch:{}steps:{:?}", parsed.steps.len(), parsed.tier),
            ) {
                Ok(aid) => aid,
                Err(e) => return JsonRpcResponse::err(id, -32006, e),
            };
            let backend =
                ControlledBatchBackend::new(state.input.as_ref(), &fence, parsed.mode, profile);
            let budget = parsed.budget_ms.map(Duration::from_millis);
            let report = RealtimeBatchExecutor::execute_with_budget(
                &parsed.steps,
                parsed.tier,
                &backend,
                None,
                budget,
                |_, _, _| {},
            );
            let ok = !report.cancelled && report.blocked_reason.is_none();
            finish_burst_wal_intent(state, &action_id, ok, report.blocked_reason.as_deref());
            let mut out = serde_json::to_value(report).unwrap_or(Value::Null);
            if let Some(obj) = out.as_object_mut() {
                obj.insert("action_id".to_string(), json!(action_id.as_str()));
            }
            JsonRpcResponse::ok(id, out)
        }
        "servo_drag" => {
            #[derive(Deserialize)]
            struct ServoDragParams {
                owner: ProcessIdentity,
                mode: DesktopMode,
                from_x: f64,
                from_y: f64,
                to_x: f64,
                to_y: f64,
                #[serde(default = "default_servo_frames")]
                max_frames: usize,
                #[serde(default)]
                enable_metal_sck: bool,
            }
            fn default_servo_frames() -> usize {
                60
            }
            let parsed: ServoDragParams = match serde_json::from_value(req.params) {
                Ok(p) => p,
                Err(e) => {
                    return JsonRpcResponse::err(id, -32602, format!("invalid_servo_params:{e}"))
                }
            };
            if matches!(
                parsed.mode,
                DesktopMode::Observe | DesktopMode::AssistPublicAx
            ) {
                return JsonRpcResponse::err(id, -32005, "refused:servo_requires_drive_mode");
            }
            let mut owner = parsed.owner;
            if owner.epoch == 0 {
                let (cur_epoch, cur_seq) = state.input.epoch_and_human_seq();
                owner.epoch = cur_epoch;
                owner.human_seq = cur_seq;
            }
            let fence = match OwnerFence::new(owner) {
                Ok(f) => f,
                Err(e) => return JsonRpcResponse::err(id, -32602, e),
            };
            let action_id = match begin_burst_wal_intent(
                state,
                "servo",
                &fence.expected,
                &format!(
                    "servo_drag:({:.0},{:.0})->({:.0},{:.0})",
                    parsed.from_x, parsed.from_y, parsed.to_x, parsed.to_y
                ),
            ) {
                Ok(aid) => aid,
                Err(e) => return JsonRpcResponse::err(id, -32006, e),
            };
            let mut ctrl = VisualServoController::default();
            let res = ctrl.run_servo_drag(
                state.input.as_ref(),
                &fence,
                DesktopLogicalPt {
                    x: parsed.from_x,
                    y: parsed.from_y,
                },
                DesktopLogicalPt {
                    x: parsed.to_x,
                    y: parsed.to_y,
                },
                parsed.mode,
                parsed.max_frames,
                Duration::from_millis(16),
                parsed.enable_metal_sck,
            );
            metal_sck_stop();
            match res {
                Ok(report) => {
                    finish_burst_wal_intent(
                        state,
                        &action_id,
                        report.ok,
                        report.aborted_reason.as_deref(),
                    );
                    let mut out = serde_json::to_value(report).unwrap_or(Value::Null);
                    if let Some(obj) = out.as_object_mut() {
                        obj.insert("action_id".to_string(), json!(action_id.as_str()));
                    }
                    JsonRpcResponse::ok(id, out)
                }
                Err(e) => {
                    finish_burst_wal_intent(state, &action_id, false, Some(&e));
                    JsonRpcResponse::err(id, -32006, e)
                }
            }
        }
        "emergency_stop" => {
            let reason = req
                .params
                .get("reason")
                .and_then(Value::as_str)
                .unwrap_or("rpc_emergency_stop");
            let report = state.input.emergency_stop(reason);
            state.input.clear_orphan_hid_state();
            let _ = state.capture.stop_capture();
            metal_sck_stop();
            // Best-effort WAL epoch bump AFTER lock-free physical stop so E-Stop never blocks on SQLite.
            if let Ok(mut store) = state.burst_store.try_lock() {
                let (cur_epoch, _) = state.input.epoch_and_human_seq();
                let _ = sync_store_epoch(&mut store, cur_epoch);
            }
            JsonRpcResponse::ok(
                id,
                json!({
                    "emergency_stopped": true,
                    "release": report,
                }),
            )
        }
        "reset_stop" => {
            let token = req
                .params
                .get("user_token")
                .and_then(Value::as_str)
                .unwrap_or("");
            match state.input.reset_stop(token, &state.reset_token) {
                Ok(epoch) => {
                    JsonRpcResponse::ok(id, json!({ "emergency_stopped": false, "epoch": epoch }))
                }
                Err(e) => JsonRpcResponse::err(id, -32003, e),
            }
        }
        "release_all" => {
            let report = state.input.release_all();
            state.input.clear_orphan_hid_state();
            JsonRpcResponse::ok(id, serde_json::to_value(report).unwrap_or(Value::Null))
        }
        "shutdown" => {
            let report = state.input.release_all();
            let _ = state.capture.stop_capture();
            metal_sck_stop();
            let _ = state.shutdown_tx.send(true);
            JsonRpcResponse::ok(
                id,
                json!({
                    "shutting_down": true,
                    "release": report,
                }),
            )
        }
        other => JsonRpcResponse::err(id, -32601, format!("method_not_found:{other}")),
    }
}
