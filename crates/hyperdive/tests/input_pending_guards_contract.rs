use std::sync::{Arc, Mutex};
use std::time::Duration;
use studio_glacier::estop_controller::DirectEStopController;
use studio_hyperdive::input_controller::{
    chunk_utf16_safe, InputBackend, InputController, InputSafetyConfig, PhysicalEvent,
    SafetySignal, HYPERDIVE_SOURCE_TAG, MAX_UNICODE_CHUNK_UTF16,
};
use studio_hyperdive::pending_action::{PendingActionError, PendingActionLedger, PendingState};
use studio_hyperdive::process_identity::{OwnerFence, ProcessIdentity};
use studio_hyperdive::task_guards::{
    analyze_calculator_expression, calculator_display_matches, guard_destructive_new_scene,
    verify_canvas_drawing_outcome, CalcGuardVerdict, CanvasDrawVerdict, CanvasDrawingPrecondition,
    DestructiveActionVerdict, DestructiveSceneState,
};
use studio_seams::{DesktopLogicalPt, DesktopMode, LogicalRect, MotionProfile};

struct RecordingInputBackend {
    owner: Mutex<Option<ProcessIdentity>>,
    pointer: Mutex<DesktopLogicalPt>,
    log: Mutex<Vec<String>>,
    typed_chunks: Mutex<Vec<String>>,
    fail_mouse_up: Mutex<bool>,
    fail_key_down: Mutex<bool>,
    occlude_target: Mutex<bool>,
    occlude_after_moves: Mutex<Option<usize>>,
    drag_move_count: Mutex<usize>,
    secure_keyboard: Mutex<bool>,
    lose_focus_after_text: Mutex<bool>,
}

impl RecordingInputBackend {
    fn new(owner: ProcessIdentity) -> Self {
        Self {
            owner: Mutex::new(Some(owner)),
            pointer: Mutex::new(DesktopLogicalPt { x: 10.0, y: 10.0 }),
            log: Mutex::new(Vec::new()),
            typed_chunks: Mutex::new(Vec::new()),
            fail_mouse_up: Mutex::new(false),
            fail_key_down: Mutex::new(false),
            occlude_target: Mutex::new(false),
            occlude_after_moves: Mutex::new(None),
            drag_move_count: Mutex::new(0),
            secure_keyboard: Mutex::new(false),
            lose_focus_after_text: Mutex::new(false),
        }
    }
}

impl InputBackend for RecordingInputBackend {
    fn current_owner(&self) -> Option<ProcessIdentity> {
        self.owner.lock().unwrap().clone()
    }
    fn current_pointer(&self) -> Option<DesktopLogicalPt> {
        Some(*self.pointer.lock().unwrap())
    }
    fn move_pointer(&self, pt: DesktopLogicalPt, source_tag: i64) -> Result<(), String> {
        assert_eq!(source_tag, HYPERDIVE_SOURCE_TAG);
        *self.pointer.lock().unwrap() = pt;
        self.log
            .lock()
            .unwrap()
            .push(format!("move:{:.1},{:.1}", pt.x, pt.y));
        Ok(())
    }
    fn mouse_down(&self, button: u8, pt: DesktopLogicalPt, source_tag: i64) -> Result<(), String> {
        assert_eq!(source_tag, HYPERDIVE_SOURCE_TAG);
        self.log
            .lock()
            .unwrap()
            .push(format!("down:{button}:{:.1},{:.1}", pt.x, pt.y));
        Ok(())
    }
    fn mouse_up(&self, button: u8, pt: DesktopLogicalPt, source_tag: i64) -> Result<(), String> {
        assert_eq!(source_tag, HYPERDIVE_SOURCE_TAG);
        if *self.fail_mouse_up.lock().unwrap() {
            return Err("simulated_release_failure".to_string());
        }
        self.log
            .lock()
            .unwrap()
            .push(format!("up:{button}:{:.1},{:.1}", pt.x, pt.y));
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
        self.log.lock().unwrap().push(format!(
            "down:{button}:c{click_count}:{:.1},{:.1}",
            pt.x, pt.y
        ));
        Ok(())
    }
    fn mouse_up_clicks(
        &self,
        button: u8,
        click_count: u8,
        pt: DesktopLogicalPt,
        source_tag: i64,
    ) -> Result<(), String> {
        assert_eq!(source_tag, HYPERDIVE_SOURCE_TAG);
        self.log.lock().unwrap().push(format!(
            "up:{button}:c{click_count}:{:.1},{:.1}",
            pt.x, pt.y
        ));
        Ok(())
    }
    fn mouse_drag(&self, button: u8, pt: DesktopLogicalPt, source_tag: i64) -> Result<(), String> {
        assert_eq!(source_tag, HYPERDIVE_SOURCE_TAG);
        *self.pointer.lock().unwrap() = pt;
        let mut cnt = self.drag_move_count.lock().unwrap();
        *cnt += 1;
        self.log
            .lock()
            .unwrap()
            .push(format!("drag:{button}:{:.1},{:.1}", pt.x, pt.y));
        Ok(())
    }
    fn key_down(&self, key_code: u16, source_tag: i64) -> Result<(), String> {
        assert_eq!(source_tag, HYPERDIVE_SOURCE_TAG);
        if *self.fail_key_down.lock().unwrap() {
            return Err("simulated_key_down_failure".to_string());
        }
        self.log.lock().unwrap().push(format!("kdown:{key_code}"));
        Ok(())
    }
    fn key_up(&self, key_code: u16, source_tag: i64) -> Result<(), String> {
        assert_eq!(source_tag, HYPERDIVE_SOURCE_TAG);
        self.log.lock().unwrap().push(format!("kup:{key_code}"));
        Ok(())
    }
    fn set_modifiers(&self, mask: u64, source_tag: i64) -> Result<(), String> {
        assert_eq!(source_tag, HYPERDIVE_SOURCE_TAG);
        self.log.lock().unwrap().push(format!("mod:{mask:#x}"));
        Ok(())
    }
    fn type_unicode(&self, utf8_chunk: &str, source_tag: i64) -> Result<(), String> {
        assert_eq!(source_tag, HYPERDIVE_SOURCE_TAG);
        assert!(
            utf8_chunk.encode_utf16().count() <= MAX_UNICODE_CHUNK_UTF16,
            "unicode chunk exceeded 8 UTF-16 code units: {utf8_chunk:?}"
        );
        self.typed_chunks
            .lock()
            .unwrap()
            .push(utf8_chunk.to_string());
        self.log.lock().unwrap().push(format!("type:{utf8_chunk}"));
        Ok(())
    }
    fn scroll(
        &self,
        pt: DesktopLogicalPt,
        dx: i32,
        dy: i32,
        source_tag: i64,
    ) -> Result<(), String> {
        assert_eq!(source_tag, HYPERDIVE_SOURCE_TAG);
        self.log
            .lock()
            .unwrap()
            .push(format!("scroll:{:.1},{:.1}:{dx},{dy}", pt.x, pt.y));
        Ok(())
    }
    fn open_app(&self, query: &str) -> Result<ProcessIdentity, String> {
        self.log.lock().unwrap().push(format!("open_app:{query}"));
        let next = ProcessIdentity {
            pid: 909,
            start_time_us: 777_000,
            window_id: 202,
            bundle_id: "com.apple.Notes".to_string(),
            epoch: 1,
            human_seq: 0,
        };
        *self.owner.lock().unwrap() = Some(next.clone());
        Ok(next)
    }
    fn validate_target(
        &self,
        _owner: &ProcessIdentity,
        _point: DesktopLogicalPt,
    ) -> Result<(), String> {
        if *self.occlude_target.lock().unwrap() {
            return Err("target_obscured_by_overlay".to_string());
        }
        if let Some(limit) = *self.occlude_after_moves.lock().unwrap() {
            if *self.drag_move_count.lock().unwrap() >= limit {
                return Err("mid_drag_occlusion".to_string());
            }
        }
        Ok(())
    }
    fn validate_keyboard(&self, _owner: &ProcessIdentity) -> Result<(), String> {
        if !self.typed_chunks.lock().unwrap().is_empty()
            && std::mem::take(&mut *self.lose_focus_after_text.lock().unwrap())
        {
            return Err("keyboard_focus_unverified:app_not_active".into());
        }
        if *self.secure_keyboard.lock().unwrap() {
            return Err("keyboard_focus_unverified".to_string());
        }
        Ok(())
    }
}

fn calc_owner() -> ProcessIdentity {
    ProcessIdentity {
        pid: 707,
        start_time_us: 555_000,
        window_id: 101,
        bundle_id: "com.apple.calculator".to_string(),
        epoch: 1,
        human_seq: 0,
    }
}

#[test]
fn contract_input_controller_positive_smooth_glide_mouse_only_and_karabiner_noise_ignored() {
    let estop = Arc::new(DirectEStopController::new(1));
    let backend = RecordingInputBackend::new(calc_owner());
    let cfg = InputSafetyConfig {
        glide_steps: 4,
        glide_step_delay: Duration::ZERO,
        ..Default::default()
    };
    let ctrl = InputController::new(backend, cfg, estop);
    let fence = OwnerFence::new(calc_owner()).unwrap();

    assert_eq!(
        ctrl.observe_physical_event(
            PhysicalEvent::FlagsChanged {
                prev_flags: 0x100,
                next_flags: 0x100,
                source_tag: 0,
            },
            1000
        ),
        SafetySignal::IgnoredUnchangedFlags
    );

    let ticket = ctrl
        .click_with_profile(
            &fence,
            0,
            DesktopLogicalPt { x: 210.0, y: 110.0 },
            DesktopMode::DriveMouseOnly,
            MotionProfile::SmoothGlide,
        )
        .unwrap();
    assert_eq!(ticket, 1);
    assert_eq!(ctrl.active_ticket_count(), 0);
    let log = ctrl.backend().log.lock().unwrap();
    let moves = log.iter().filter(|l| l.starts_with("move:")).count();
    assert_eq!(moves, 4);
    assert!(log.iter().any(|l| l == "down:0:210.0,110.0"));
    assert!(log.iter().any(|l| l == "up:0:210.0,110.0"));
}

#[test]
fn contract_input_controller_negative_blocks_focus_shift_occlusion_direct_click_keyboard_and_takeover(
) {
    let estop = Arc::new(DirectEStopController::new(1));
    let backend = RecordingInputBackend::new(calc_owner());
    let cfg = InputSafetyConfig {
        glide_steps: 3,
        glide_step_delay: Duration::ZERO,
        ..Default::default()
    };
    let ctrl = InputController::new(backend, cfg, Arc::clone(&estop));
    let fence = OwnerFence::new(calc_owner()).unwrap();

    assert!(ctrl
        .click_with_profile(
            &fence,
            0,
            DesktopLogicalPt { x: 100.0, y: 100.0 },
            DesktopMode::DriveMouseOnly,
            MotionProfile::HighSpeedDirect
        )
        .is_err());
    assert!(ctrl
        .stroke_key(&fence, "return", DesktopMode::DriveMouseOnly)
        .is_err());
    assert!(ctrl
        .click_with_profile(
            &fence,
            0,
            DesktopLogicalPt { x: 100.0, y: 100.0 },
            DesktopMode::Observe,
            MotionProfile::SmoothGlide
        )
        .is_err());

    *ctrl.backend().occlude_target.lock().unwrap() = true;
    assert!(ctrl
        .begin_drag(
            &fence,
            0,
            DesktopLogicalPt { x: 100.0, y: 100.0 },
            DesktopMode::DriveMouseOnly
        )
        .is_err());
    *ctrl.backend().occlude_target.lock().unwrap() = false;

    let origin = DesktopLogicalPt { x: 50.0, y: 60.0 };
    ctrl.begin_drag(&fence, 0, origin, DesktopMode::DriveMouseOnly)
        .unwrap();
    ctrl.move_drag(&fence, DesktopLogicalPt { x: 300.0, y: 400.0 })
        .unwrap();
    *ctrl.backend().fail_mouse_up.lock().unwrap() = true;
    let first_release = ctrl.emergency_stop("drag_release_failure_test");
    assert_eq!(first_release.uncertain, 1);
    assert!(ctrl
        .reset_stop("valid-token-1234", "valid-token-1234")
        .is_err());

    *ctrl.backend().fail_mouse_up.lock().unwrap() = false;
    let retry_release = ctrl.release_all();
    assert_eq!(retry_release.verified_up, 1);
    assert_eq!(retry_release.uncertain, 0);
    assert_eq!(*ctrl.backend().pointer.lock().unwrap(), origin);

    let next_epoch = ctrl
        .reset_stop("valid-token-1234", "valid-token-1234")
        .unwrap();
    let mut updated_owner = calc_owner();
    updated_owner.epoch = next_epoch;
    let fence2 = OwnerFence::new(updated_owner).unwrap();
    *ctrl.backend().owner.lock().unwrap() = Some(ProcessIdentity {
        pid: 888,
        start_time_us: 999_000,
        window_id: 202,
        bundle_id: "com.studio.app".to_string(),
        epoch: next_epoch,
        human_seq: 0,
    });
    assert!(ctrl
        .click_with_profile(
            &fence2,
            0,
            DesktopLogicalPt { x: 80.0, y: 80.0 },
            DesktopMode::DriveMouseOnly,
            MotionProfile::SmoothGlide
        )
        .unwrap_err()
        .contains("owner_pid_changed"));

    assert_eq!(
        ctrl.observe_physical_event(PhysicalEvent::EscapeKeyDown { source_tag: 0 }, 1000),
        SafetySignal::Normal
    );
    assert!(matches!(
        ctrl.observe_physical_event(PhysicalEvent::EscapeKeyDown { source_tag: 0 }, 1300),
        SafetySignal::EmergencyStopped { .. }
    ));
    assert!(estop.is_engaged());
}

#[test]
fn contract_pending_action_positive_consumes_explicit_choice_once_in_exact_project_thread() {
    let mut ledger = PendingActionLedger::default();
    ledger
        .register(
            "pend-1",
            "proj-A",
            "thread-A",
            "Calculator 2*04",
            vec!["按整数".to_string(), "按小数".to_string()],
            10_000,
        )
        .unwrap();

    let rec = ledger
        .confirm_once("pend-1", "proj-A", "thread-A", "按整数", 5_000)
        .unwrap();
    assert_eq!(rec.state, PendingState::Consumed);
    assert_eq!(rec.chosen_option.as_deref(), Some("按整数"));
    assert_eq!(rec.dispatch_count, 1);
}

#[test]
fn contract_pending_action_negative_rejects_ambiguous_cross_thread_cross_project_expired_and_replay(
) {
    let mut ledger = PendingActionLedger::default();
    ledger
        .register(
            "pend-1",
            "proj-A",
            "thread-A",
            "Calculator 2*04",
            vec!["按整数".to_string(), "按小数".to_string()],
            10_000,
        )
        .unwrap();

    for amb in ["嗯", "好的", "继续", "ok", "yes"] {
        assert_eq!(
            ledger.confirm_once("pend-1", "proj-A", "thread-A", amb, 2_000),
            Err(PendingActionError::AmbiguousResponseNotAllowed)
        );
    }
    assert_eq!(
        ledger.confirm_once("pend-1", "proj-A", "thread-B", "按整数", 2_000),
        Err(PendingActionError::ScopeMismatch)
    );
    assert_eq!(
        ledger.confirm_once("pend-1", "proj-B", "thread-A", "按整数", 2_000),
        Err(PendingActionError::ScopeMismatch)
    );
    assert_eq!(
        ledger.get("pend-1").unwrap().state,
        PendingState::AwaitingChoice
    );

    ledger.cancel("pend-1", "proj-A", "thread-A").unwrap();
    assert_eq!(
        ledger.confirm_once("pend-1", "proj-A", "thread-A", "按整数", 3_000),
        Err(PendingActionError::Cancelled)
    );

    ledger
        .register(
            "pend-exp",
            "proj-A",
            "thread-A",
            "Expired calc",
            vec!["按整数".to_string()],
            4_000,
        )
        .unwrap();
    assert_eq!(
        ledger.confirm_once("pend-exp", "proj-A", "thread-A", "按整数", 5_000),
        Err(PendingActionError::Expired)
    );

    ledger
        .register(
            "pend-recreated",
            "proj-A",
            "thread-A",
            "Recreated calc",
            vec!["按整数".to_string()],
            20_000,
        )
        .unwrap();
    assert!(ledger
        .confirm_once("pend-recreated", "proj-A", "thread-A", "按整数", 6_000)
        .is_ok());
    assert_eq!(
        ledger.confirm_once("pend-recreated", "proj-A", "thread-A", "按整数", 6_100),
        Err(PendingActionError::AlreadyConsumed)
    );
}

#[test]
fn contract_task_guards_positive_precedence_grouping_clean_scene_and_real_canvas() {
    assert!(calculator_display_matches("13,578", "13578"));
    assert!(calculator_display_matches("195,763", "195763"));

    match analyze_calculator_expression("2+3×4") {
        CalcGuardVerdict::Ready {
            expected_value_scaled,
            ..
        } => assert_eq!(expected_value_scaled, "14"),
        other => panic!("unexpected verdict: {other:?}"),
    }

    match analyze_calculator_expression("78635320×0.37803254÷35786530") {
        CalcGuardVerdict::Ready {
            expected_value_scaled,
            ..
        } => assert!(expected_value_scaled.starts_with("0.830667565")),
        other => panic!("unexpected verdict: {other:?}"),
    }

    assert_eq!(
        guard_destructive_new_scene(&DestructiveSceneState {
            modal_or_splash_blocking: false,
            unsaved_changes_present: false,
            scene_marker_before: "scene-marked-001".to_string(),
            scene_marker_after: Some("scene-fresh-general".to_string()),
        }),
        DestructiveActionVerdict::AllowProceed
    );

    assert_eq!(
        verify_canvas_drawing_outcome(&CanvasDrawingPrecondition {
            has_active_drawing_canvas: true,
            canvas_bounds: Some(LogicalRect {
                x: 40.0,
                y: 80.0,
                width: 600.0,
                height: 400.0,
            }),
            drag_points_inside_canvas: 24,
            independent_shape_verified: true,
        }),
        CanvasDrawVerdict::VerifiedDrawing
    );
}

#[test]
fn contract_task_guards_negative_pauses_leading_zero_divzero_unsaved_blender_and_no_canvas() {
    assert!(matches!(
        analyze_calculator_expression("78635320×037803254÷35786530"),
        CalcGuardVerdict::PauseAmbiguousLeadingZero { .. }
    ));
    assert_eq!(
        analyze_calculator_expression("10÷0"),
        CalcGuardVerdict::RefuseDivisionByZero
    );

    assert_eq!(
        guard_destructive_new_scene(&DestructiveSceneState {
            modal_or_splash_blocking: true,
            unsaved_changes_present: false,
            scene_marker_before: "s1".to_string(),
            scene_marker_after: None,
        }),
        DestructiveActionVerdict::PauseFirstRunOrModal
    );
    assert_eq!(
        guard_destructive_new_scene(&DestructiveSceneState {
            modal_or_splash_blocking: false,
            unsaved_changes_present: true,
            scene_marker_before: "s1".to_string(),
            scene_marker_after: None,
        }),
        DestructiveActionVerdict::PauseUnsavedWorkRequiresHumanConfirmation
    );
    assert_eq!(
        guard_destructive_new_scene(&DestructiveSceneState {
            modal_or_splash_blocking: false,
            unsaved_changes_present: false,
            scene_marker_before: "same-cube".to_string(),
            scene_marker_after: Some("same-cube".to_string()),
        }),
        DestructiveActionVerdict::NotVerifiedSceneUnchanged
    );

    assert_eq!(
        verify_canvas_drawing_outcome(&CanvasDrawingPrecondition {
            has_active_drawing_canvas: false,
            canvas_bounds: None,
            drag_points_inside_canvas: 0,
            independent_shape_verified: false,
        }),
        CanvasDrawVerdict::RefuseNoDrawingCanvas
    );
    assert_eq!(
        verify_canvas_drawing_outcome(&CanvasDrawingPrecondition {
            has_active_drawing_canvas: true,
            canvas_bounds: Some(LogicalRect {
                x: 0.0,
                y: 0.0,
                width: 400.0,
                height: 300.0,
            }),
            drag_points_inside_canvas: 10,
            independent_shape_verified: false,
        }),
        CanvasDrawVerdict::RefuseIndependentShapeNotVerified
    );
}

#[test]
fn contract_input_controller_positive_full_primitives_unicode_chunking_hotkey_drag_scroll_open_app()
{
    let estop = Arc::new(DirectEStopController::new(1));
    let backend = RecordingInputBackend::new(calc_owner());
    let cfg = InputSafetyConfig {
        glide_steps: 3,
        glide_step_delay: Duration::ZERO,
        ..Default::default()
    };
    let ctrl = InputController::new(backend, cfg, estop);
    let fence = OwnerFence::new(calc_owner()).unwrap();

    // Right click & double click
    ctrl.right_click(
        &fence,
        DesktopLogicalPt { x: 120.0, y: 80.0 },
        DesktopMode::DriveMixed,
        MotionProfile::SmoothGlide,
    )
    .unwrap();
    ctrl.double_click(
        &fence,
        DesktopLogicalPt { x: 140.0, y: 90.0 },
        DesktopMode::DriveMixed,
        MotionProfile::SmoothGlide,
    )
    .unwrap();

    // Unicode chunking (ASCII + CJK + 4-byte emoji surrogate pairs, all <= 8 UTF-16 code units)
    let sample = "https://example.com/你好世界🚀🎉✨测试1234567890";
    let chunks = chunk_utf16_safe(sample, MAX_UNICODE_CHUNK_UTF16);
    assert!(chunks.len() > 3);
    assert!(chunks.iter().all(|c| c.encode_utf16().count() <= 8));
    assert_eq!(chunks.concat(), sample);
    ctrl.type_text(&fence, sample, DesktopMode::DriveMixed)
        .unwrap();
    assert_eq!(ctrl.backend().typed_chunks.lock().unwrap().concat(), sample);

    // Hotkey releases modifiers in exact reverse order (Cmd + Shift -> Shift off -> Cmd off -> 0)
    ctrl.backend().log.lock().unwrap().clear();
    ctrl.hotkey(
        &fence,
        "c",
        &["command".to_string(), "shift".to_string()],
        DesktopMode::DriveMixed,
    )
    .unwrap();
    assert_eq!(ctrl.active_ticket_count(), 0);
    let hk_log = ctrl.backend().log.lock().unwrap().clone();
    assert_eq!(
        hk_log,
        vec![
            "mod:0x100000",
            "mod:0x120000",
            "kdown:8",
            "kup:8",
            "mod:0x100000",
            "mod:0x0",
        ]
    );

    // Full drag completes cleanly with mouse_up
    ctrl.backend().log.lock().unwrap().clear();
    ctrl.drag(
        &fence,
        DesktopLogicalPt { x: 50.0, y: 50.0 },
        DesktopLogicalPt { x: 200.0, y: 150.0 },
        DesktopMode::DriveMixed,
        MotionProfile::SmoothGlide,
    )
    .unwrap();
    assert_eq!(ctrl.active_ticket_count(), 0);
    let drag_log = ctrl.backend().log.lock().unwrap().clone();
    assert!(drag_log.iter().any(|l| l.starts_with("down:0:")));
    assert!(drag_log.iter().any(|l| l.starts_with("drag:0:")));
    assert_eq!(
        drag_log.last().map(String::as_str),
        Some("up:0:200.0,150.0")
    );

    // Scroll + synthetic scroll never triggers physical takeover
    ctrl.scroll(
        &fence,
        DesktopLogicalPt { x: 180.0, y: 120.0 },
        0,
        -120,
        DesktopMode::DriveMixed,
        MotionProfile::SmoothGlide,
    )
    .unwrap();
    assert_eq!(
        ctrl.observe_physical_event(
            PhysicalEvent::Scroll {
                source_tag: HYPERDIVE_SOURCE_TAG
            },
            2_000
        ),
        SafetySignal::IgnoredSynthetic
    );
    assert!(!ctrl.is_emergency_stopped());

    // OpenApp returns verified ProcessIdentity bound to current epoch & human_seq
    let opened = ctrl
        .open_app(&fence, "备忘录", DesktopMode::DriveMixed)
        .unwrap();
    assert_eq!(opened.bundle_id, "com.apple.Notes");
    assert_eq!((opened.epoch, opened.human_seq), (1, 0));
}

#[test]
fn contract_input_controller_negative_hotkey_and_drag_always_release_on_failure_and_secure_field_refuses_typing(
) {
    let estop = Arc::new(DirectEStopController::new(1));
    let backend = RecordingInputBackend::new(calc_owner());
    let cfg = InputSafetyConfig {
        glide_steps: 4,
        glide_step_delay: Duration::ZERO,
        ..Default::default()
    };
    let ctrl = InputController::new(backend, cfg, estop);
    let fence = OwnerFence::new(calc_owner()).unwrap();

    // Secure text field refuses type_text completely
    *ctrl.backend().secure_keyboard.lock().unwrap() = true;
    assert_eq!(
        ctrl.type_text(&fence, "secret", DesktopMode::DriveMixed)
            .unwrap_err(),
        "keyboard_focus_unverified"
    );
    assert!(ctrl.backend().typed_chunks.lock().unwrap().is_empty());
    *ctrl.backend().secure_keyboard.lock().unwrap() = false;

    // Hotkey failure during key_down STILL releases all held modifiers in reverse order!
    *ctrl.backend().fail_key_down.lock().unwrap() = true;
    ctrl.backend().log.lock().unwrap().clear();
    let err = ctrl
        .hotkey(
            &fence,
            "v",
            &["command".to_string(), "option".to_string()],
            DesktopMode::DriveMixed,
        )
        .unwrap_err();
    assert!(err.contains("simulated_key_down_failure"));
    let hk_log = ctrl.backend().log.lock().unwrap().clone();
    assert_eq!(hk_log.last().map(String::as_str), Some("mod:0x0"));
    *ctrl.backend().fail_key_down.lock().unwrap() = false;
    let cleanup = ctrl.release_all();
    assert_eq!(cleanup.uncertain, 0);
    assert_eq!(ctrl.active_ticket_count(), 0);

    // Mid-drag occlusion STILL fires RAII mouse_up so mouse button can NEVER stick!
    *ctrl.backend().occlude_after_moves.lock().unwrap() = Some(1);
    ctrl.backend().log.lock().unwrap().clear();
    let drag_err = ctrl
        .drag(
            &fence,
            DesktopLogicalPt { x: 40.0, y: 40.0 },
            DesktopLogicalPt { x: 240.0, y: 240.0 },
            DesktopMode::DriveMixed,
            MotionProfile::SmoothGlide,
        )
        .unwrap_err();
    assert_eq!(drag_err, "mid_drag_occlusion");
    assert_eq!(ctrl.active_ticket_count(), 0);
    let drag_log = ctrl.backend().log.lock().unwrap().clone();
    assert!(
        drag_log.last().is_some_and(|l| l.starts_with("up:0:")),
        "RAII DragReleaseGuard must release mouse button on mid-drag failure: {drag_log:?}"
    );
}

#[test]
fn contract_input_controller_negative_user_input_yields_without_storing_keys() {
    let ctrl = InputController::new(
        RecordingInputBackend::new(calc_owner()),
        InputSafetyConfig::default(),
        Arc::new(DirectEStopController::new(1)),
    );
    ctrl.arm_takeover_baseline().unwrap();
    assert_eq!(
        ctrl.observe_physical_event(
            PhysicalEvent::UserInput {
                source_tag: HYPERDIVE_SOURCE_TAG
            },
            1
        ),
        SafetySignal::IgnoredSynthetic
    );
    assert_eq!(
        ctrl.observe_physical_event(PhysicalEvent::UserInput { source_tag: 0 }, 2),
        SafetySignal::Normal
    );
    assert!(ctrl.yielding_to_user());
    assert!(!ctrl.is_emergency_stopped());
    assert_eq!(ctrl.epoch_and_human_seq(), (1, 1));
}

#[test]
fn contract_navigation_focus_returns_without_duplicate_or_unverified_keys() {
    let ctrl = InputController::new(
        RecordingInputBackend::new(calc_owner()),
        InputSafetyConfig::default(),
        Arc::new(DirectEStopController::new(1)),
    );
    let mut fence = OwnerFence::new(calc_owner()).unwrap();
    *ctrl.backend().lose_focus_after_text.lock().unwrap() = true;
    let url = "https://example.org/";
    ctrl.navigate_by_keyboard(&mut fence, url, Duration::from_secs(3))
        .unwrap();
    assert_eq!(ctrl.backend().typed_chunks.lock().unwrap().concat(), url);
    assert!(!ctrl.yielding_to_user());
    assert!(!*ctrl.backend().lose_focus_after_text.lock().unwrap());
    let chunks = ctrl.backend().typed_chunks.lock().unwrap().clone();
    assert_eq!(chunks, ["https://", "example.", "org/"]);
    assert!(ctrl
        .navigate_by_keyboard(&mut fence, url, Duration::from_millis(50))
        .unwrap_err()
        .contains("task_deadline_reached"));
    assert_eq!(ctrl.backend().typed_chunks.lock().unwrap().concat(), url);
    *ctrl.backend().secure_keyboard.lock().unwrap() = true;
    assert!(ctrl
        .navigate_by_keyboard(&mut fence, url, Duration::from_secs(3))
        .unwrap_err()
        .contains("keyboard_focus_unverified"));
    assert_eq!(ctrl.backend().typed_chunks.lock().unwrap().concat(), url);
}
