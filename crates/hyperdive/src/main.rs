#![forbid(unsafe_code)]

use serde_json::json;
use std::env;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;
use studio_glacier::estop_controller::DirectEStopController;
use studio_glacier::kernel_store::KernelStore;
use studio_hyperdive::capture_broker::{CaptureBroker, SafeFrameRequest};
use studio_hyperdive::desktop_brain::{
    run_scoped_visual_loop, LoopIo, VisualLoopConfig, DEFAULT_MAX_DURATION_MS,
    DEFAULT_MAX_WAIT_STREAK,
};
use studio_hyperdive::evidence::{audit, EvidenceLog, LoopRecorder, SharedEvidence};
use studio_hyperdive::input_controller::{InputController, InputSafetyConfig};
use studio_hyperdive::macos_driver::{
    find_app_by_name, probe_capabilities, probe_permissions_functional, running_apps, window_state,
    MacosCaptureBackend, MacosInputBackend,
};
use studio_hyperdive::metal_driver::{metal_probe, metal_tile_diff_rgba, metal_track_patch_rgba};
use studio_hyperdive::process_identity::{process_start_time_us, OwnerFence};
use studio_hyperdive::safety_watch::{MacosEventSource, SafetyWatch};
use studio_hyperdive::target_app::{
    bring_or_launch_to_front, check_saved_before_replacing, wait_for_pid_window, MacosActivator,
};
use studio_hyperdive::task_guards::{calculator_display_agrees, is_web_task_url};
use studio_hyperdive::uds_daemon::{run_uds_daemon, UdsDaemonConfig};
use studio_hyperdive::vision_planner::{
    StdioVisionPlanner, VisionBackendKind, VisionPlannerConfig,
};
use studio_seams::{DesktopMode, LeaseEpoch, TaskId};

const ROOT_BUDGET_CEILING: u64 = 10_000;

fn load_reset_token(path: &Path) -> Result<String, String> {
    let meta = fs::symlink_metadata(path).map_err(|e| format!("stat_token_failed:{e}"))?;
    if meta.file_type().is_symlink() {
        return Err("reset_token_symlink_forbidden".to_string());
    }
    let mode = meta.permissions().mode() & 0o777;
    if mode & 0o077 != 0 {
        return Err(format!("reset_token_permissions_too_broad:{mode:o}"));
    }
    let token = fs::read_to_string(path)
        .map_err(|e| format!("read_token_failed:{e}"))?
        .trim()
        .to_string();
    if token.len() < 16 {
        return Err("reset_token_too_short".to_string());
    }
    Ok(token)
}

#[tokio::main]
async fn main() -> ExitCode {
    let args: Vec<String> = env::args().collect();
    match args.get(1).map(String::as_str) {
        Some("doctor") => {
            let pid = std::process::id() as i32;
            let report = json!({
                "engine": "studio-hyperdive",
                "version": env!("CARGO_PKG_VERSION"),
                "pid": pid,
                "start_time_us": process_start_time_us(pid),
                "voice_code_included": false,
                "capture_started": false,
                "native_driver_attached": true,
                "capabilities": probe_capabilities(),
                "metal": metal_probe(),
            });
            println!(
                "{}",
                serde_json::to_string_pretty(&report).unwrap_or_default()
            );
            ExitCode::SUCCESS
        }
        Some("metal-probe") => {
            let probe = metal_probe();
            let w = 64u32;
            let h = 64u32;
            let mut prev = vec![0u8; (w * h * 4) as usize];
            let mut curr = vec![0u8; (w * h * 4) as usize];
            // Place a high-contrast 8x8 white patch at (24, 24) in prev and shifted by (+4, -3) in curr.
            for y in 20..28 {
                for x in 20..28 {
                    let i = ((y * w + x) * 4) as usize;
                    prev[i..i + 4].copy_from_slice(&[255, 255, 255, 255]);
                    let cx = x + 4;
                    let cy = y - 3;
                    let j = ((cy * w + cx) * 4) as usize;
                    curr[j..j + 4].copy_from_slice(&[255, 255, 255, 255]);
                }
            }
            let diff = metal_tile_diff_rgba(&prev, &curr, w, h, 0.05);
            let track = metal_track_patch_rgba(&prev, &curr, w, h, 24, 24, 8);
            let report = json!({
                "ok": probe.ok && diff.ok && track.ok && diff.dirty_tile_count > 0 && track.dx == 4 && track.dy == -3,
                "probe": probe,
                "synthetic_tile_diff": diff,
                "synthetic_patch_track": track,
            });
            println!(
                "{}",
                serde_json::to_string_pretty(&report).unwrap_or_default()
            );
            if report["ok"] == json!(true) {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            }
        }
        Some("serve") => {
            let mut socket: Option<PathBuf> = None;
            let mut token_file: Option<PathBuf> = None;
            let mut parent_pid: Option<i32> = None;
            let mut idle_secs: u64 = 30;

            let mut i = 2;
            while i < args.len() {
                match args[i].as_str() {
                    "--socket" => {
                        socket = args.get(i + 1).map(PathBuf::from);
                        i += 2;
                    }
                    "--reset-token-file" => {
                        token_file = args.get(i + 1).map(PathBuf::from);
                        i += 2;
                    }
                    "--parent-pid" => {
                        parent_pid = args.get(i + 1).and_then(|v| v.parse::<i32>().ok());
                        i += 2;
                    }
                    "--idle-capture-secs" => {
                        idle_secs = args
                            .get(i + 1)
                            .and_then(|v| v.parse::<u64>().ok())
                            .unwrap_or(30)
                            .max(1);
                        i += 2;
                    }
                    _ => {
                        eprintln!("unknown_flag:{}", args[i]);
                        return ExitCode::from(2);
                    }
                }
            }

            let Some(socket_path) = socket else {
                eprintln!("missing_required_flag:--socket");
                return ExitCode::from(2);
            };
            let Some(tok_path) = token_file else {
                eprintln!("missing_required_flag:--reset-token-file");
                return ExitCode::from(2);
            };
            let reset_token = match load_reset_token(&tok_path) {
                Ok(t) => t,
                Err(err) => {
                    eprintln!("token_rejected:{err}");
                    return ExitCode::from(2);
                }
            };

            let estop = Arc::new(DirectEStopController::new(1));
            let cfg = UdsDaemonConfig {
                socket_path,
                parent_pid,
                idle_capture_timeout: Duration::from_secs(idle_secs),
                reset_token,
                watchdog_interval: Duration::from_millis(25),
            };
            let broker = CaptureBroker::new(MacosCaptureBackend::default());
            let input =
                InputController::new(MacosInputBackend, InputSafetyConfig::default(), estop);
            match run_uds_daemon(cfg, broker, input).await {
                Ok(()) => ExitCode::SUCCESS,
                Err(err) => {
                    eprintln!("daemon_error:{err}");
                    ExitCode::from(1)
                }
            }
        }
        Some("visual-task") => run_visual_task_cli(&args[2..]),
        Some("audit-evidence") => run_audit_cli(args.get(2)),
        Some("permissions-probe") => {
            println!("{}", probe_permissions_functional());
            ExitCode::SUCCESS
        }
        Some("apps") => {
            println!("{}", json!({ "ok": true, "apps": running_apps() }));
            ExitCode::SUCCESS
        }
        Some("find-app") => {
            let query = args.get(2).map(String::as_str).unwrap_or("");
            match find_app_by_name(query) {
                Ok(app) => {
                    println!("{}", json!({ "ok": true, "app": app }));
                    ExitCode::SUCCESS
                }
                Err(err) => {
                    println!("{}", json!({ "ok": false, "error": err }));
                    ExitCode::from(1)
                }
            }
        }
        Some("release-all") => {
            let estop = Arc::new(DirectEStopController::new(1));
            let input =
                InputController::new(MacosInputBackend, InputSafetyConfig::default(), estop);
            input.clear_orphan_hid_state();
            println!("{}", json!({ "ok": true, "released": true }));
            ExitCode::SUCCESS
        }
        _ => {
            println!("studio-hyperdive [doctor | apps | find-app <query> | release-all | permissions-probe | serve --socket <path> --reset-token-file <0600_path> [--parent-pid <pid>] | audit-evidence <dir> | visual-task --goal <text> --backend <codex|acp|claude|gemini> --cli <path> --model <id> --evidence-dir <dir> [--max-rounds <0|N>] [--max-duration-ms <0|ms>] --target <bundle_or_name> [--no-launch] [--expect-display <digits>] [--require-saved] | --target-pid <pid> [--content-top <points>] [--navigate-url <url>]]");
            ExitCode::SUCCESS
        }
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

fn run_audit_cli(dir: Option<&String>) -> ExitCode {
    let Some(dir) = dir else {
        eprintln!("missing_evidence_dir");
        return ExitCode::from(2);
    };
    match audit(Path::new(dir)) {
        Ok(report) => {
            println!("{}", json!(report));
            ExitCode::from(u8::from(!report.ok))
        }
        Err(err) => {
            eprintln!("{err}");
            ExitCode::from(2)
        }
    }
}

fn run_visual_task_cli(args: &[String]) -> ExitCode {
    let mut goal = String::new();
    let mut backend_str = String::from("codex");
    let mut cli_path: Option<PathBuf> = None;
    let mut model_id = String::from("gpt-5.3-codex");
    let mut effort = String::from("low");
    let mut evidence_dir: Option<PathBuf> = None;
    let mut max_rounds: u32 = 0;
    let mut max_duration_ms: u64 = DEFAULT_MAX_DURATION_MS;
    let mut mode_str = String::from("drive_mouse_only");
    let mut dry_run = false;
    let mut target: Option<String> = None;
    let mut target_pid: Option<i32> = None;
    let mut desktop = false;
    let mut content_top = 0.0f64;
    let mut expect_display: Option<String> = None;
    let mut require_saved = false;
    let mut allow_launch = true;
    let mut navigate_url: Option<String> = None;
    let mut prior_from_stdin = false;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--goal" if i + 1 < args.len() => {
                goal = args[i + 1].clone();
                i += 2;
            }
            "--backend" if i + 1 < args.len() => {
                backend_str = args[i + 1].clone();
                i += 2;
            }
            "--cli" if i + 1 < args.len() => {
                cli_path = Some(PathBuf::from(&args[i + 1]));
                i += 2;
            }
            "--model" if i + 1 < args.len() => {
                model_id = args[i + 1].clone();
                i += 2;
            }
            "--effort" if i + 1 < args.len() => {
                effort = args[i + 1].clone();
                i += 2;
            }
            "--evidence-dir" if i + 1 < args.len() => {
                evidence_dir = Some(PathBuf::from(&args[i + 1]));
                i += 2;
            }
            "--max-rounds" if i + 1 < args.len() => {
                max_rounds = args[i + 1].parse::<u32>().unwrap_or(0).min(10_000);
                i += 2;
            }
            "--max-duration-ms" if i + 1 < args.len() => {
                max_duration_ms = match args[i + 1].parse::<u64>() {
                    Ok(0) => 0,
                    Ok(ms) => ms.clamp(1_000, 4 * 60 * 60 * 1_000),
                    Err(_) => {
                        eprintln!("invalid_max_duration_ms");
                        return ExitCode::from(2);
                    }
                };
                i += 2;
            }
            "--mode" if i + 1 < args.len() => {
                mode_str = args[i + 1].clone();
                i += 2;
            }
            "--desktop" => {
                desktop = true;
                i += 1;
            }
            "--target" if i + 1 < args.len() => {
                target = Some(args[i + 1].clone());
                i += 2;
            }
            "--target-pid" if i + 1 < args.len() => {
                target_pid = args[i + 1].parse().ok().filter(|p| *p > 0);
                i += 2;
            }
            "--content-top" if i + 1 < args.len() => {
                content_top = args[i + 1].parse().unwrap_or(f64::NAN);
                i += 2;
            }
            "--navigate-url" if i + 1 < args.len() => {
                navigate_url = Some(args[i + 1].clone());
                i += 2;
            }
            "--expect-display" if i + 1 < args.len() => {
                expect_display = Some(args[i + 1].clone());
                i += 2;
            }
            "--require-saved" => {
                require_saved = true;
                i += 1;
            }
            "--no-launch" => {
                allow_launch = false;
                i += 1;
            }
            "--previous-turn-stdin" => {
                prior_from_stdin = true;
                i += 1;
            }
            "--dry-run" => {
                dry_run = true;
                i += 1;
            }
            other => {
                eprintln!("unknown_visual_task_flag:{other}");
                return ExitCode::from(2);
            }
        }
    }

    if goal.trim().is_empty() || goal.len() > 1200 {
        eprintln!("invalid_goal");
        return ExitCode::from(2);
    }
    let prior = if prior_from_stdin {
        use std::io::Read;
        let mut bytes = Vec::new();
        if std::io::stdin().take(2049).read_to_end(&mut bytes).is_err() || bytes.len() > 2048 {
            eprintln!("invalid_previous_turn");
            return ExitCode::from(2);
        }
        let Ok(data) =
            serde_json::from_slice::<studio_hyperdive::vision_planner::PreviousTurn>(&bytes)
        else {
            eprintln!("invalid_previous_turn");
            return ExitCode::from(2);
        };
        Some(data)
    } else {
        None
    };
    let Some(executable) = cli_path else {
        eprintln!("missing_required_flag:--cli");
        return ExitCode::from(2);
    };
    let Some(ev_dir) = evidence_dir else {
        eprintln!("missing_required_flag:--evidence-dir");
        return ExitCode::from(2);
    };
    let backend = match backend_str.as_str() {
        "codex" | "codex_app_server" => VisionBackendKind::CodexAppServer,
        "acp" | "antigravity_acp" => VisionBackendKind::AntigravityAcp,
        "claude" => VisionBackendKind::ClaudeStream,
        "gemini" => VisionBackendKind::GeminiAcp,
        other => {
            eprintln!("unsupported_vision_backend:{other}");
            return ExitCode::from(2);
        }
    };
    let mode = match mode_str.as_str() {
        "drive_mouse_only" => DesktopMode::DriveMouseOnly,
        "drive_mixed" => DesktopMode::DriveMixed,
        other => {
            eprintln!("refused_non_drive_mode:{other}");
            return ExitCode::from(2);
        }
    };

    if dry_run {
        println!(
            "{}",
            json!({
                "ok": true,
                "dry_run": true,
                "backend": backend,
                "cli_exists": executable.is_file(),
                "model_id": model_id,
                "effort": effort,
                "mode": mode,
                "max_rounds": max_rounds,
                "max_duration_ms": max_duration_ms,
                "budget_ceiling": ROOT_BUDGET_CEILING,
                "wal_wired": true,
                "product_verdict": "UNVERIFIED"
            })
        );
        return ExitCode::SUCCESS;
    }

    if desktop
        && (target_pid.is_some() || navigate_url.is_some() || content_top != 0.0 || !allow_launch)
    {
        eprintln!("desktop_scope_conflict");
        return ExitCode::from(2);
    }
    if !desktop && target.is_none() == target_pid.is_none() {
        eprintln!("exactly_one_required:--target,--target-pid");
        return ExitCode::from(2);
    }

    if let Some(pid) = target_pid {
        if target.is_some()
            || require_saved
            || expect_display.is_some()
            || !content_top.is_finite()
            || content_top <= 0.0
        {
            eprintln!("private_window_invalid_scope");
            return ExitCode::from(2);
        }
        if let Err(err) = studio_hyperdive::macos_driver::bind_private_web(pid) {
            eprintln!("{err}");
            return ExitCode::from(1);
        }
    }
    let _lease = match studio_hyperdive::input_controller::foreground_lease() {
        Ok(guard) => guard,
        Err(reason) => {
            eprintln!("{reason}");
            return ExitCode::FAILURE;
        }
    };
    let scratch_cwd = ev_dir.join("empty");
    if let Err(err) = fs::create_dir_all(&scratch_cwd) {
        eprintln!("create_evidence_dir_failed:{err}");
        return ExitCode::from(1);
    }
    let _ = fs::set_permissions(&ev_dir, fs::Permissions::from_mode(0o700));

    let evidence = match EvidenceLog::create(&ev_dir) {
        Ok(log) => SharedEvidence::new(log),
        Err(err) => {
            eprintln!("{err}");
            return ExitCode::from(1);
        }
    };
    let mut recorder = evidence.clone();

    let broker = CaptureBroker::new(MacosCaptureBackend::default());
    let estop = Arc::new(DirectEStopController::new(1));
    let input = Arc::new(
        InputController::new(MacosInputBackend, InputSafetyConfig::default(), estop)
            .with_desktop_return(desktop && target_pid.is_none()),
    );
    // Include initialization, target activation and navigation failures in the same audit trail.
    let abort_setup = |reason: &str| {
        let _ = evidence.close(reason, input.release_all().uncertain, now_ms());
        eprintln!("{reason}");
        ExitCode::FAILURE
    };
    let (stop_record, stop_input) = (evidence.clone(), Arc::clone(&input));
    let watch = SafetyWatch::start(
        Arc::clone(&input),
        MacosEventSource::bound_to_parent(),
        move |reason| {
            let left = stop_input.release_all().uncertain;
            let _ = stop_record.close(reason, left, now_ms());
            eprintln!("{}", json!({ "ok": false, "error": reason }));
            std::process::exit(1);
        },
    );
    let _watch = match watch {
        Ok(w) => w,
        Err(err) => {
            return abort_setup(&err);
        }
    };

    let wait = Duration::from_secs(5);
    let planner_effort = effort.clone();
    // Rebuilding a private visual thread often exceeds the lifetime of its first frame.
    let max_rounds_per_thread =
        if target_pid.is_some() && backend == VisionBackendKind::CodexAppServer {
            48
        } else {
            16
        };
    let connect_planner = || {
        StdioVisionPlanner::connect_scoped(
            VisionPlannerConfig {
                backend,
                executable: executable.clone(),
                model_id: model_id.clone(),
                effort: effort.clone(),
                scratch_cwd: scratch_cwd.clone(),
                response_timeout_ms: 50_000,
                max_rounds_per_thread,
            },
            desktop && target_pid.is_none(),
        )
        .map(|mut planner| {
            planner.set_previous_turn(prior.clone());
            planner
        })
    };
    let mut early = None;
    let raised = match target_pid {
        None if desktop => {
            let mut p = match connect_planner() {
                Ok(p) => p,
                Err(e) => return abort_setup(&e),
            };
            let previous_window = prior.as_ref().and_then(|p| p.front_window.as_ref());
            let resume = match studio_hyperdive::desktop_entry::resume_creation(
                &goal,
                target.as_deref(),
                previous_window,
            ) {
                Ok(r) => r,
                Err(e) => return abort_setup(&e),
            };
            let name = match target.as_deref() {
                _ if resume => match previous_window
                    .and_then(|w| w.same_front(broker.front_window().as_ref()).ok())
                {
                    Some(name) => name,
                    None => return abort_setup("desktop_resume_target_changed"),
                },
                Some(x) => x.to_owned(),
                None => match p.first_application(&goal) {
                    Ok(name) => name,
                    Err(err) => return abort_setup(&err),
                },
            };
            early = Some(p);
            let Some(mut front) = broker.front_window() else {
                return abort_setup("desktop_target_not_front");
            };
            if resume && previous_window.is_some_and(|w| w.same_front(Some(&front)).is_err()) {
                return abort_setup("desktop_resume_target_changed");
            }
            let from_studio = front.bundle_id == "com.agentkernel.studio.next.desktop";
            if from_studio {
                std::thread::sleep(Duration::from_millis(400));
            }
            let (epoch, seq) = match input.arm_takeover_baseline() {
                Ok(x) => x,
                Err(err) => return abort_setup(&err),
            };
            front.epoch = epoch;
            front.human_seq = seq;
            let first = match OwnerFence::new(front) {
                Ok(f) => f,
                Err(err) => return abort_setup(&err),
            };
            let (owner, path) = if from_studio {
                match input.switch_desktop_app(&first, &name, mode, &goal) {
                    Ok(x) => x,
                    Err(err) => return abort_setup(&err),
                }
            } else {
                let app = match find_app_by_name(&name) {
                    Ok(a) => a,
                    Err(err) => return abort_setup(&err),
                };
                if !find_app_by_name(&app.bundle_id)
                    .is_ok_and(|a| a.path == app.path && a.running_pid == app.running_pid)
                {
                    return abort_setup("desktop_app_identity_unknown");
                }
                let Some(current) = broker.front_window() else {
                    return abort_setup("desktop_target_not_front");
                };
                if input.is_emergency_stopped() || input.needs_reobserve(&first) {
                    return abort_setup("app_switch_interrupted");
                }
                if let Err(err) = studio_hyperdive::macos_driver::verify_foreground_entry(
                    &first,
                    &current,
                    input.epoch_and_human_seq(),
                    &name,
                    &goal,
                    &app,
                ) {
                    return abort_setup(&err);
                }
                (first.expected, "foreground_reuse")
            };
            let intent = studio_hyperdive::desktop_entry::only_open(&goal, &owner.bundle_id)
                .then_some(goal.trim());
            let entry = json!({
                "input":path, "pid":owner.pid, "start_time_us":owner.start_time_us,
                "window_id":owner.window_id, "application":owner.bundle_id,
                "open_only":intent,
                "requires_creation_review":studio_hyperdive::desktop_entry::bound_creation(&goal)
            });
            if let Err(err) = recorder.event("desktop_entry", entry, now_ms()) {
                return abort_setup(&err);
            }
            Ok(owner)
        }
        Some(pid) => wait_for_pid_window(pid, || broker.front_window(), wait),
        None => bring_or_launch_to_front(
            target.as_deref().unwrap_or_default(),
            None,
            allow_launch,
            &MacosActivator,
            || broker.front_window(),
            wait,
        ),
    };
    let mut owner = match raised {
        Ok(o) => o,
        Err(err) => {
            return abort_setup(&err);
        }
    };
    let owner_pid = owner.pid;
    // RATIONALE: the hand that just clicked confirm may still be moving the mouse; takeover is measured from where it comes to rest.
    std::thread::sleep(Duration::from_millis(600));
    match input.arm_takeover_baseline() {
        Ok((epoch, human_seq)) => {
            if desktop && (epoch, human_seq) != (owner.epoch, owner.human_seq) {
                return abort_setup("app_switch_interrupted");
            }
            owner.epoch = epoch;
            owner.human_seq = human_seq;
        }
        Err(err) => {
            return abort_setup(&err);
        }
    }
    let mut fence = match OwnerFence::new(owner) {
        Ok(f) => f,
        Err(err) => {
            return abort_setup(&format!("owner_fence_failed:{err}"));
        }
    };

    if desktop {
        let Some(current) = broker.front_window() else {
            return abort_setup("desktop_target_not_front");
        };
        let (epoch, seq) = input.epoch_and_human_seq();
        if input.is_emergency_stopped()
            || input.needs_reobserve(&fence)
            || current.bundle_id != fence.expected.bundle_id
            || fence.verify(&current, epoch, seq).is_err()
        {
            return abort_setup("app_switch_interrupted");
        }
    }
    let mut stream =
        match studio_hyperdive::metal_driver::SckSessionGuard::start(12, &fence.expected) {
            Ok(guard) => guard,
            Err(err) => {
                return abort_setup(&err);
            }
        };
    let stamp = ev_dir.join("stream.json");
    let stream_binding = Arc::new(std::sync::Mutex::new(fence.expected.clone()));
    let live_binding = Arc::clone(&stream_binding);
    let stream_window = fence.expected.window_id;
    let _ = recorder.event(
        "stream_started",
        json!({"window_id":stream_window,"pid":owner_pid,
        "mode":if target_pid.is_some() {"pure_vision"} else if desktop {"desktop"} else {"assisted_native"}}),
        now_ms(),
    );
    let stream_input = Arc::clone(&input);
    let _observer = std::thread::spawn(move || {
        let temp = stamp.with_extension("writing");
        let mut last = 0;
        let mut changed = now_ms();
        loop {
            let Ok(locked) = live_binding.lock() else {
                break;
            };
            let stream_owner = locked.clone();
            let owner_pid = stream_owner.pid;
            let stream_window = stream_owner.window_id;
            let sequence = studio_hyperdive::metal_driver::stream_sequence();
            if sequence == 0 {
                let _ = stream_input.emergency_stop("window_stream_stopped");
                let _ = fs::remove_file(&stamp);
                break;
            }
            if sequence != last {
                last = sequence;
                changed = now_ms();
            }
            let yielding = stream_input.yielding_to_user();
            let restore = yielding && stream_input.private_return_allowed(&stream_owner);
            let body = json!({"restore_focus":restore,"yielding":yielding,"pid":owner_pid,"window_id":stream_window,"frame":sequence,"last_frame_ms":changed,"at_ms":now_ms()});
            if fs::write(&temp, body.to_string()).is_ok() {
                let _ = fs::rename(&temp, &stamp);
            }
            drop(locked);
            std::thread::sleep(Duration::from_millis(if yielding { 180 } else { 500 }));
        }
    });
    if let Some(ref nav_url) = navigate_url {
        if !is_web_task_url(nav_url) {
            return abort_setup("invalid_navigate_url");
        }
        if let Err(err) = input.navigate_by_keyboard(
            &mut fence,
            nav_url,
            studio_hyperdive::desktop_brain::task_time_left(max_duration_ms, 0),
        ) {
            return abort_setup(&err);
        }
        let _ = recorder.event(
            "keyboard_navigation",
            json!({ "typed_url": nav_url, "key": "return" }),
            now_ms(),
        );
        std::thread::sleep(Duration::from_millis(900));
    }

    let mut store = match KernelStore::open(&ev_dir.join("wal.sqlite"), LeaseEpoch(1), Vec::new()) {
        Ok(s) => s,
        Err(err) => {
            return abort_setup(&format!("open_wal_failed:{err}"));
        }
    };
    let task_id = TaskId::try_new(format!("vtask-{}", std::process::id())).expect("task_id");
    // RATIONALE: high runaway-protection ceiling ensures 170+ round tasks never die silently at max_rounds * 8.
    if let Err(err) = store.set_root_budget(&task_id, ROOT_BUDGET_CEILING) {
        return abort_setup(&format!("register_budget_failed:{err}"));
    }

    let mut planner = match early.map(Ok).unwrap_or_else(connect_planner) {
        Ok(p) => p,
        Err(err) => return abort_setup(&format!("connect_vision_planner_failed:{err}")),
    };
    if let Ok(raw) = std::env::var("STUDIO_HD_TIMING") {
        planner.restore_experience(&raw);
    }
    if !planner.confirmed_model().is_empty() {
        if let Err(error) = recorder.event(
            "planner_connected",
            json!({"requested_model":model_id,"model":planner.confirmed_model(),"effort":planner_effort,"experience":planner.experience(),"duration_ms":max_duration_ms,"thread_limit":max_rounds_per_thread}),
            now_ms(),
        ) {
            return abort_setup(&error);
        }
    }
    let cfg = VisualLoopConfig {
        task_id: task_id.clone(),
        root_task_id: task_id,
        goal,
        mode,
        max_rounds,
        max_duration_ms,
        max_stalled_rounds: 4,
        max_wait_streak: DEFAULT_MAX_WAIT_STREAK,
        settle_ms: 120,
        max_turn_age_ms: 5_000,
        intent_ttl_ms: 15_000,
        cost_units_per_action: 1,
        content_top,
    };

    let scene_before = if require_saved {
        match check_saved_before_replacing(owner_pid) {
            Ok(state) => state.title,
            Err(err) => {
                eprintln!("{err}");
                return ExitCode::from(1);
            }
        }
    } else {
        None
    };

    let mut switch = |current: &OwnerFence, name: &str| {
        if !desktop || require_saved || expect_display.is_some() {
            return Err("application_switch_out_of_scope".to_string());
        }
        let (owner, via) = input.switch_desktop_app(current, name, mode, &cfg.goal)?;
        let mut bound = stream_binding.lock().map_err(|_| "stream_owner_lock")?;
        let _ = fs::remove_file(ev_dir.join("stream.json"));
        stream.rebind(12, &owner)?;
        let next = OwnerFence::new(owner.clone())?;
        if input.is_emergency_stopped()
            || input.needs_reobserve(&next)
            || input.focus_pending(&next)?
        {
            return Err("interrupted_during_stream_change".to_string());
        }
        *bound = owner.clone();
        Ok((owner, via))
    };
    let res = run_scoped_visual_loop(
        &cfg,
        &fence,
        &broker,
        &input,
        &mut store,
        (&mut planner, Some(&mut switch)),
        LoopIo {
            recorder: &mut recorder,
            now_ms,
        },
    );
    let release = input.release_all();
    let display_check = match (&res, expect_display) {
        (Ok(_), Some(expected)) => Some(check_display(&broker, &fence, &expected)),
        _ => None,
    };
    let scene_check = scene_before.filter(|_| res.is_ok()).map(|before| {
        let after = window_state(owner_pid).ok().and_then(|s| s.title);
        json!({ "before": before, "after": after, "changed": after.as_ref() != Some(&before) })
    });
    let _ = broker.stop_capture();
    let reason = match &res {
        Ok(outcome) => outcome.stop_reason.as_str(),
        Err(err) => err.as_str(),
    };
    let scans = broker.backend().scan_diagnostics();
    if !scans.is_empty() {
        let _ = recorder.event("privacy_scan_summary", json!({"scans":scans}), now_ms());
    }
    let evidence_error = evidence.close(reason, release.uncertain, now_ms()).err();

    match res {
        Ok(outcome) => {
            println!(
                "{}",
                json!({
                    "ok": true,
                    "requested_model":model_id,
                    "confirmed_model": planner.confirmed_model(),
                    "privacy_scans":scans,"max_verified_mask_nodes": broker.backend().largest_verified_scan(),
                    "outcome": outcome,
                    "experience": planner.experience(),
                    "display_check": display_check,
                    "scene_check": scene_check,
                    "evidence_error": evidence_error,
                    "release": release
                })
            );
            ExitCode::SUCCESS
        }
        Err(err) => {
            // Preserve validated runtime selection on failure. Keep the nonzero status
            // and the original stderr contract, including before-handshake failures.
            if !planner.confirmed_model().is_empty() {
                println!(
                    "{}",
                    json!({"ok":false,"requested_model":model_id,"confirmed_model":planner.confirmed_model(),
                           "privacy_scans":scans,"max_verified_mask_nodes":broker.backend().largest_verified_scan(),
                           "experience":planner.experience()})
                );
            }
            eprintln!(
                "{}",
                json!({
                    "ok": false,
                    "error": err,
                    "release": release
                })
            );
            ExitCode::from(1)
        }
    }
}

fn check_display(
    broker: &CaptureBroker<MacosCaptureBackend>,
    fence: &OwnerFence,
    expected: &str,
) -> serde_json::Value {
    let request = SafeFrameRequest {
        include_ocr: true,
        fast_ocr: false,
        ..SafeFrameRequest::default()
    };
    match broker.observe_owned(false, &request, fence) {
        Ok(frame) => {
            let lines: Vec<String> = frame
                .ocr
                .map(|o| o.lines.into_iter().map(|l| l.text).collect())
                .unwrap_or_default();
            let matched = lines.iter().any(|l| calculator_display_agrees(l, expected));
            json!({ "expected": expected, "matched": matched, "read": lines })
        }
        Err(err) => json!({ "expected": expected, "matched": null, "error": err }),
    }
}
