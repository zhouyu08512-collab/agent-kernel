use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use studio_glacier::estop_controller::DirectEStopController;
use studio_hyperdive::combo::{
    builtin_game_combos, ComboRegistry, ComboSequence, ComboTrackEvent, ComboTrackOp,
};
use studio_hyperdive::hid_scheduler::{
    HidBackend, HidScheduler, RecordedHidEvent, RecordingHidBackend,
};
use studio_hyperdive::input_controller::{InputBackend, InputController, InputSafetyConfig};
use studio_hyperdive::metal_driver::{
    metal_probe, metal_sck_is_running, metal_tile_diff_rgba, metal_track_patch_rgba,
};
use studio_hyperdive::process_identity::{OwnerFence, ProcessIdentity};
use studio_hyperdive::realtime_engine::{
    AdaptiveRateController, BatchStep, ControlCoordCache, ControlledBatchBackend,
    RealtimeBatchExecutor, RecordingBatchBackend, SpeedTier, WindowCacheKey,
};
use studio_hyperdive::servo::VisualServoController;
use studio_seams::{DesktopLogicalPt, DesktopMode, LogicalRect, MotionProfile};

struct MockStudioBackend {
    owner: Mutex<Option<ProcessIdentity>>,
    pointer: Mutex<DesktopLogicalPt>,
    events: Mutex<Vec<String>>,
    estop_on_step: Mutex<Option<(usize, Arc<DirectEStopController>)>>,
}

impl MockStudioBackend {
    fn new(owner: ProcessIdentity) -> Self {
        Self {
            owner: Mutex::new(Some(owner)),
            pointer: Mutex::new(DesktopLogicalPt { x: 100.0, y: 100.0 }),
            events: Mutex::new(Vec::new()),
            estop_on_step: Mutex::new(None),
        }
    }

    fn log(&self, tag: String) {
        let count = {
            let mut g = self.events.lock().unwrap();
            g.push(tag);
            g.len()
        };
        if let Some((trigger_at, estop)) = self.estop_on_step.lock().unwrap().as_ref() {
            if count >= *trigger_at {
                let _ = estop.trigger_estop("mock_mid_action_estop");
            }
        }
    }
}

impl InputBackend for MockStudioBackend {
    fn current_owner(&self) -> Option<ProcessIdentity> {
        self.owner.lock().unwrap().clone()
    }
    fn current_pointer(&self) -> Option<DesktopLogicalPt> {
        Some(*self.pointer.lock().unwrap())
    }
    fn move_pointer(&self, pt: DesktopLogicalPt, _source_tag: i64) -> Result<(), String> {
        *self.pointer.lock().unwrap() = pt;
        self.log(format!("move:{:.1},{:.1}", pt.x, pt.y));
        Ok(())
    }
    fn mouse_down(&self, button: u8, pt: DesktopLogicalPt, _source_tag: i64) -> Result<(), String> {
        *self.pointer.lock().unwrap() = pt;
        self.log(format!("mdown:{button}"));
        Ok(())
    }
    fn mouse_up(&self, button: u8, pt: DesktopLogicalPt, _source_tag: i64) -> Result<(), String> {
        *self.pointer.lock().unwrap() = pt;
        self.log(format!("mup:{button}"));
        Ok(())
    }
    fn mouse_drag(&self, button: u8, pt: DesktopLogicalPt, _source_tag: i64) -> Result<(), String> {
        *self.pointer.lock().unwrap() = pt;
        self.log(format!("mdrag:{button}:{:.1},{:.1}", pt.x, pt.y));
        Ok(())
    }
    fn mouse_delta(
        &self,
        dx: i64,
        dy: i64,
        buttons_mask: i32,
        _flags: u64,
        _source_tag: i64,
    ) -> Result<(), String> {
        self.log(format!("mdelta:{dx},{dy}:{buttons_mask}"));
        Ok(())
    }
    fn key_down(&self, key_code: u16, _source_tag: i64) -> Result<(), String> {
        self.log(format!("kdown:{key_code}"));
        Ok(())
    }
    fn key_up(&self, key_code: u16, _source_tag: i64) -> Result<(), String> {
        self.log(format!("kup:{key_code}"));
        Ok(())
    }
    fn set_modifiers(&self, mask: u64, _source_tag: i64) -> Result<(), String> {
        self.log(format!("mods:{mask}"));
        Ok(())
    }
}

fn sample_owner() -> ProcessIdentity {
    ProcessIdentity {
        pid: 4242,
        start_time_us: 99_000,
        bundle_id: "com.example.game".to_string(),
        window_id: 77,
        epoch: 1,
        human_seq: 0,
    }
}

#[test]
fn contract_metal_gpu_tile_diff_patch_track_and_negative_bounds() {
    assert!(!metal_sck_is_running(), "SCStream must stay off when idle");

    let probe = metal_probe();
    #[cfg(target_os = "macos")]
    {
        assert!(probe.ok, "Metal device + shaders must be ready: {probe:?}");
        assert!(probe.tile_diff_ready && probe.block_match_ready);
        assert!(!probe.sck_running);

        let w = 64u32;
        let h = 64u32;
        let mut prev = vec![0u8; (w * h * 4) as usize];
        let mut curr = vec![0u8; (w * h * 4) as usize];

        let same = metal_tile_diff_rgba(&prev, &curr, w, h, 0.05);
        assert!(same.ok, "{same:?}");
        assert_eq!(same.dirty_tile_count, 0);
        assert!(same.dirty_rect.is_none());

        for y in 20..28 {
            for x in 20..28 {
                let i = ((y * w + x) * 4) as usize;
                prev[i..i + 4].copy_from_slice(&[255, 255, 255, 255]);
                let j = (((y - 3) * w + (x + 4)) * 4) as usize;
                curr[j..j + 4].copy_from_slice(&[255, 255, 255, 255]);
            }
        }
        let diff = metal_tile_diff_rgba(&prev, &curr, w, h, 0.05);
        assert!(diff.ok, "{diff:?}");
        assert!(diff.dirty_tile_count >= 1);
        assert!(diff.dirty_rect.is_some());

        let track = metal_track_patch_rgba(&prev, &curr, w, h, 24, 24, 8);
        assert!(track.ok, "{track:?}");
        assert_eq!((track.dx, track.dy), (4, -3), "{track:?}");
        assert!(track.confidence > 0.5, "{track:?}");
    }

    // Negative bounds tests (must fail closed without crashing on all platforms).
    let bad_diff = metal_tile_diff_rgba(&[], &[], 64, 64, 0.05);
    assert!(!bad_diff.ok);
    let bad_track =
        metal_track_patch_rgba(&[0u8; 64 * 64 * 4], &[0u8; 64 * 64 * 4], 64, 64, 99, 10, 8);
    assert!(!bad_track.ok);
    let bad_rad =
        metal_track_patch_rgba(&[0u8; 64 * 64 * 4], &[0u8; 64 * 64 * 4], 64, 64, 32, 32, 0);
    assert!(!bad_rad.ok);
}

#[test]
fn contract_visual_servo_zero_overshoot_and_fenced_estop_drag() {
    let mut servo = VisualServoController::default();
    let sim = servo.simulate_to_target((10.0, 20.0), (260.0, 140.0), 40);
    assert!(sim.settled, "{sim:?}");
    assert_eq!(sim.max_overshoot_px, 0.0, "must never overshoot: {sim:?}");
    assert!((sim.final_pos.0 - 260.0).abs() <= 1.0);
    assert!((sim.final_pos.1 - 140.0).abs() <= 1.0);

    // Fenced drag settles cleanly with 0 leaked tickets.
    let owner = sample_owner();
    let fence = OwnerFence::new(owner.clone()).unwrap();
    let estop = Arc::new(DirectEStopController::new(1));
    let backend = MockStudioBackend::new(owner.clone());
    let ctrl = InputController::new(backend, InputSafetyConfig::default(), Arc::clone(&estop));
    let report = servo
        .run_servo_drag(
            &ctrl,
            &fence,
            DesktopLogicalPt { x: 100.0, y: 100.0 },
            DesktopLogicalPt { x: 220.0, y: 180.0 },
            DesktopMode::DriveMixed,
            40,
            Duration::ZERO,
            false,
        )
        .unwrap();
    assert!(report.ok && report.settled, "{report:?}");
    assert_eq!(ctrl.active_ticket_count(), 0);

    // Mid-drag E-Stop aborts immediately and still releases mouse cleanly (0 leaked tickets).
    let estop2 = Arc::new(DirectEStopController::new(1));
    let backend2 = MockStudioBackend::new(owner);
    *backend2.estop_on_step.lock().unwrap() = Some((3, Arc::clone(&estop2)));
    let ctrl2 = InputController::new(backend2, InputSafetyConfig::default(), Arc::clone(&estop2));
    let aborted = servo
        .run_servo_drag(
            &ctrl2,
            &fence,
            DesktopLogicalPt { x: 100.0, y: 100.0 },
            DesktopLogicalPt { x: 300.0, y: 300.0 },
            DesktopMode::DriveMixed,
            40,
            Duration::ZERO,
            false,
        )
        .unwrap();
    assert!(!aborted.ok && !aborted.settled, "{aborted:?}");
    assert_eq!(ctrl2.active_ticket_count(), 0);
}

#[test]
fn contract_combo_registry_zero_drift_120hz_scheduler_and_studio_fence() {
    let reg = ComboRegistry::load_or_default(std::path::PathBuf::from(
        "/tmp/sn-nonexistent-combos-test.json",
    ));
    assert!(reg.list().len() >= 6);
    assert!(reg.get("fps_sprint_ads_sweep_burst").is_some());
    assert!(
        reg.get("冲刺开镜扫射").is_none(),
        "keyword/voice aliases must never auto-trigger combos"
    );

    // Zero-drift integral sum.
    let ticks = HidScheduler::plan_delta_ticks(333.0, -77.0, 29, Some("ease_out"));
    assert_eq!(ticks.len(), 29);
    assert_eq!(ticks.iter().map(|t| t.0).sum::<i64>(), 333);
    assert_eq!(ticks.iter().map(|t| t.1).sum::<i64>(), -77);

    // Multi-track combo with recording backend + E-Stop abort releases every held key/button.
    let rec = Arc::new(RecordingHidBackend::new());
    struct ArcHid(Arc<RecordingHidBackend>);
    impl HidBackend for ArcHid {
        fn key_down(&self, k: &str, f: u64) -> Result<(), String> {
            self.0.key_down(k, f)
        }
        fn key_up(&self, k: &str, f: u64) -> Result<(), String> {
            self.0.key_up(k, f)
        }
        fn mouse_down(&self, b: &str, f: u64) -> Result<(), String> {
            self.0.mouse_down(b, f)
        }
        fn mouse_up(&self, b: &str, f: u64) -> Result<(), String> {
            self.0.mouse_up(b, f)
        }
        fn mouse_delta(&self, dx: i64, dy: i64, m: i32, f: u64) -> Result<(), String> {
            self.0.mouse_delta(dx, dy, m, f)
        }
    }
    let sched = HidScheduler::with_backend(Box::new(ArcHid(Arc::clone(&rec))));
    let combo = ComboSequence {
        name: "test_overlap".into(),
        target_app_filter: None,
        tick_hz: 120,
        max_total_ms: 400,
        events: vec![
            ComboTrackEvent {
                at_ms: 0,
                action: ComboTrackOp::KeyDown { key: "w".into() },
            },
            ComboTrackEvent {
                at_ms: 0,
                action: ComboTrackOp::MouseDown {
                    button: Some("right".into()),
                },
            },
            ComboTrackEvent {
                at_ms: 10,
                action: ComboTrackOp::MouseDelta {
                    dx: 80.0,
                    dy: -16.0,
                    duration_ms: 25,
                    easing: Some("smooth".into()),
                },
            },
        ],
    };
    let report = sched.run_combo(&combo, &|| false);
    assert!(report.ok && !report.aborted, "{report:?}");
    assert!(report.held_after.keys.is_empty());
    assert!(report.held_after.mouse_buttons.is_empty());
    let snap = rec.snapshot();
    let dx_sum: i64 = snap
        .iter()
        .filter_map(|e| match e {
            RecordedHidEvent::MouseDelta { dx, .. } => Some(*dx),
            _ => None,
        })
        .sum();
    assert_eq!(dx_sum, 80);

    // StudioHidBackend refuses Observe mode and enforces OwnerFence.
    let owner = sample_owner();
    let fence = OwnerFence::new(owner.clone()).unwrap();
    let estop = Arc::new(DirectEStopController::new(1));
    let ctrl = InputController::new(
        MockStudioBackend::new(owner),
        InputSafetyConfig::default(),
        estop,
    );
    let observe_sched = HidScheduler::for_studio(&ctrl, &fence, DesktopMode::Observe);
    let denied = observe_sched.run_combo(&builtin_game_combos()[2], &|| false);
    assert!(!denied.ok && denied.aborted, "{denied:?}");
    assert_eq!(ctrl.active_ticket_count(), 0);

    // DriveMouseOnly must refuse keyboard HID injection (`hid_key_down`).
    let mouse_only_sched = HidScheduler::for_studio(&ctrl, &fence, DesktopMode::DriveMouseOnly);
    let denied_kb = mouse_only_sched.run_combo(&combo, &|| false);
    assert!(!denied_kb.ok && denied_kb.aborted, "{denied_kb:?}");
    assert_eq!(ctrl.active_ticket_count(), 0);

    let drive_sched = HidScheduler::for_studio(&ctrl, &fence, DesktopMode::DriveMixed);
    let ok = drive_sched.run_combo(&combo, &|| false);
    assert!(ok.ok && !ok.aborted, "{ok:?}");
    assert_eq!(ctrl.active_ticket_count(), 0);
}

#[test]
fn contract_realtime_engine_rate_control_cache_invalidation_and_controlled_batch() {
    let mut rate = AdaptiveRateController::new(SpeedTier::Extreme);
    assert_eq!(rate.current_tier(), SpeedTier::Extreme);
    rate.record_tick(false, true, Duration::ZERO);
    assert_eq!(rate.current_tier(), SpeedTier::Turbo);
    assert_eq!(rate.step_downs, 1);
    for _ in 0..24 {
        rate.record_tick(true, false, Duration::from_millis(1));
    }
    assert_eq!(rate.current_tier(), SpeedTier::Extreme);
    assert_eq!(rate.step_ups, 1);

    let mut cache = ControlCoordCache::new();
    let k1 = WindowCacheKey {
        app_name: "Calc".into(),
        pid: 10,
        window_id: 1,
        layout_rev: 1,
        bounds: LogicalRect {
            x: 0.0,
            y: 0.0,
            width: 300.0,
            height: 400.0,
        },
    };
    cache.insert(&k1, "btn_1", 40.0, 50.0);
    assert_eq!(cache.get(&k1, "btn_1"), Some((40.0, 50.0)));
    let mut k2 = k1.clone();
    k2.bounds.x = 20.0;
    assert_eq!(cache.get(&k2, "btn_1"), None);
    assert_eq!(cache.invalidations, 1);

    // ControlledBatchBackend executes through InputController + OwnerFence and stops on cancel.
    let owner = sample_owner();
    let fence = OwnerFence::new(owner.clone()).unwrap();
    let estop = Arc::new(DirectEStopController::new(1));
    let ctrl = InputController::new(
        MockStudioBackend::new(owner),
        InputSafetyConfig {
            glide_steps: 1,
            glide_step_delay: Duration::ZERO,
            ..InputSafetyConfig::default()
        },
        estop,
    );
    let backend = ControlledBatchBackend::new(
        &ctrl,
        &fence,
        DesktopMode::HighSpeedBench,
        MotionProfile::HighSpeedDirect,
    );
    let steps = vec![
        BatchStep {
            label: "slot_1".into(),
            x: 110.0,
            y: 110.0,
            button: 0,
            clicks: 1,
        },
        BatchStep {
            label: "slot_2".into(),
            x: 120.0,
            y: 120.0,
            button: 0,
            clicks: 1,
        },
    ];
    let report = RealtimeBatchExecutor::execute_batch(
        &steps,
        SpeedTier::Extreme,
        &backend,
        None,
        |_, _, _| {},
    );
    assert_eq!(report.dispatched_steps, 2, "{report:?}");
    assert_eq!(report.held_after, 0);
    assert!(report.blocked_reason.is_none());

    // Cancel flag halts batch immediately.
    let rec = RecordingBatchBackend::new();
    let cancel = Arc::new(AtomicBool::new(true));
    let cancelled = RealtimeBatchExecutor::execute_batch(
        &steps,
        SpeedTier::Turbo,
        &rec,
        Some(&cancel),
        |_, _, _| {},
    );
    assert!(cancelled.cancelled);
    assert_eq!(cancelled.dispatched_steps, 0);
}

#[test]
fn contract_uds_open_app_high_risk_blocks_localized_and_plain_names() {
    use studio_hyperdive::desktop_brain::check_mid_loop_open_app_risk;

    for dangerous in [
        "Terminal",
        "终端",
        "iTerm",
        "Warp",
        "System Settings",
        "系统设置",
        "Keychain Access",
        "钥匙串访问",
        "Disk Utility",
        "磁盘工具",
        "1Password",
        "Bitwarden",
    ] {
        let res = check_mid_loop_open_app_risk(dangerous, "com.apple.calculator");
        assert!(
            res.is_err(),
            "high-risk app name {dangerous:?} MUST be refused"
        );
    }
    assert!(check_mid_loop_open_app_risk("Calculator", "com.apple.calculator").is_ok());
}
