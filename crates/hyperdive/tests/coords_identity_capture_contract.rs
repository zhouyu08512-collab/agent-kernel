use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::Duration;
use studio_hyperdive::capture_broker::{
    CaptureBackend, CaptureBroker, OcrReport, RawSafeFrameResult, SafeFrameRequest,
    SecureMaskReport,
};
use studio_hyperdive::coords::CoordSpaceTransform;
use studio_hyperdive::process_identity::{
    is_pid_alive, process_start_time_us, verify_same_window, OwnerFence, ProcessIdentity,
};
use studio_seams::{CapturePxRect, DesktopLogicalPt, LogicalRect, ModelImgPx, SecureMaskState};

struct MockCaptureBackend {
    front_calls: AtomicUsize,
    front_sequence: Mutex<Vec<Option<ProcessIdentity>>>,
    mask_state: SecureMaskState,
    masked_before_encode: bool,
    start_calls: AtomicUsize,
    active: AtomicBool,
}

impl CaptureBackend for MockCaptureBackend {
    fn front_window(&self) -> Option<ProcessIdentity> {
        let idx = self.front_calls.fetch_add(1, Ordering::SeqCst);
        let seq = self.front_sequence.lock().unwrap();
        if seq.is_empty() {
            return None;
        }
        seq[idx.min(seq.len() - 1)].clone()
    }

    fn secure_field_mask(&self, target: &ProcessIdentity) -> SecureMaskReport {
        SecureMaskReport {
            ok: self.mask_state != SecureMaskState::Unverifiable,
            state: self.mask_state,
            owner: Some(target.clone()),
            rects: if self.mask_state == SecureMaskState::Masked {
                vec![LogicalRect {
                    x: 10.0,
                    y: 20.0,
                    width: 120.0,
                    height: 30.0,
                }]
            } else {
                Vec::new()
            },
            reason: None,
        }
    }

    fn ensure_capture_started(&self, _target_fps: u32) -> Result<(), String> {
        self.start_calls.fetch_add(1, Ordering::SeqCst);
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
        RawSafeFrameResult {
            ok: true,
            window_id: None,
            masked_before_encode: self.masked_before_encode,
            frame_ts: 1.0,
            image_width: 800,
            image_height: 600,
            backing_scale: 2.0,
            window_bounds: Some(LogicalRect {
                x: 0.0,
                y: 0.0,
                width: 400.0,
                height: 300.0,
            }),
            jpeg_base64: if req.include_image {
                Some("ZmFrZV9qcGVn".to_string())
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
        Ok(vec![137, 80, 78, 71])
    }
}

fn owner(pid: i32, start_time_us: u64, window_id: u32) -> ProcessIdentity {
    ProcessIdentity {
        pid,
        start_time_us,
        window_id,
        bundle_id: "com.apple.calculator".to_string(),
        epoch: 1,
        human_seq: 0,
    }
}

#[test]
fn contract_coords_positive_roundtrips_1x_2x_and_negative_origin_secondary_display() {
    let cases = [
        (
            LogicalRect {
                x: 0.0,
                y: 0.0,
                width: 1920.0,
                height: 1080.0,
            },
            1.0,
            None,
            1280.0,
            720.0,
            DesktopLogicalPt { x: 960.0, y: 540.0 },
        ),
        (
            LogicalRect {
                x: 0.0,
                y: 0.0,
                width: 1440.0,
                height: 900.0,
            },
            2.0,
            Some(LogicalRect {
                x: 100.0,
                y: 120.0,
                width: 600.0,
                height: 400.0,
            }),
            600.0,
            400.0,
            DesktopLogicalPt { x: 400.0, y: 320.0 },
        ),
        (
            LogicalRect {
                x: -1728.0,
                y: -300.0,
                width: 1728.0,
                height: 1117.0,
            },
            2.0,
            None,
            1280.0,
            827.0,
            DesktopLogicalPt {
                x: -864.0,
                y: 258.5,
            },
        ),
    ];

    for (display, scale, crop, mw, mh, pt) in cases {
        let tf = CoordSpaceTransform::new(display, scale, crop, mw, mh).unwrap();
        let model = tf.logical_to_model(pt).unwrap();
        let back = tf.model_to_logical(model).unwrap();
        assert!((back.x - pt.x).abs() < 1e-4 && (back.y - pt.y).abs() < 1e-4);

        let origin = DesktopLogicalPt {
            x: display.x + 25.0,
            y: display.y + 40.0,
        };
        let local = tf.logical_to_window_local(pt, origin).unwrap();
        let abs = tf.window_local_to_logical(local, origin).unwrap();
        assert!((abs.x - pt.x).abs() < 1e-4 && (abs.y - pt.y).abs() < 1e-4);
    }
}

#[test]
fn contract_coords_negative_rejects_out_of_bounds_invalid_scale_and_bad_roi() {
    let display = LogicalRect {
        x: -1000.0,
        y: 0.0,
        width: 1000.0,
        height: 800.0,
    };
    assert!(CoordSpaceTransform::new(display, 0.0, None, 1000.0, 800.0).is_err());
    let tf = CoordSpaceTransform::new(display, 2.0, None, 1000.0, 800.0).unwrap();
    assert!(tf
        .logical_to_capture(DesktopLogicalPt { x: 10.0, y: 100.0 })
        .is_err());
    assert!(tf
        .model_to_logical(ModelImgPx {
            x: 1001.0,
            y: 100.0
        })
        .is_err());
    assert!(tf
        .logical_rect_to_capture_px(LogicalRect {
            x: -1200.0,
            y: 0.0,
            width: 300.0,
            height: 200.0,
        })
        .is_err());
}

#[test]
fn contract_process_identity_positive_reads_live_process_start_time_and_passes_fence() {
    let pid = std::process::id() as i32;
    let start_us = process_start_time_us(pid).expect("macos live process start_time_us");
    assert!(start_us > 1_000_000);
    assert!(is_pid_alive(pid));

    let id = owner(pid, start_us, 88);
    let fence = OwnerFence::new(id.clone()).unwrap();
    assert!(fence.verify(&id, 1, 0).is_ok());
    assert!(verify_same_window(&id, &id).is_ok());
}

#[test]
fn contract_process_identity_negative_catches_pid_reuse_window_swap_epoch_and_human_seq() {
    assert_eq!(process_start_time_us(0), None);
    assert_eq!(process_start_time_us(-5), None);

    let expected = owner(1234, 9_000_000, 42);
    let fence = OwnerFence::new(expected.clone()).unwrap();

    let reused_pid = owner(1234, 9_000_001, 42);
    assert!(fence
        .verify(&reused_pid, 1, 0)
        .unwrap_err()
        .contains("owner_pid_reused"));

    let swapped_window = owner(1234, 9_000_000, 99);
    assert!(fence
        .verify(&swapped_window, 1, 0)
        .unwrap_err()
        .contains("owner_window_changed"));

    assert!(fence
        .verify(&expected, 2, 0)
        .unwrap_err()
        .contains("owner_epoch_changed"));
    assert!(fence
        .verify(&expected, 1, 1)
        .unwrap_err()
        .contains("human_takeover_detected"));
}

#[test]
fn contract_capture_broker_positive_masked_frame_roi_and_idle_reaper() {
    let backend = MockCaptureBackend {
        front_calls: AtomicUsize::new(0),
        front_sequence: Mutex::new(vec![Some(owner(500, 10_000, 77))]),
        mask_state: SecureMaskState::Masked,
        masked_before_encode: true,
        start_calls: AtomicUsize::new(0),
        active: AtomicBool::new(false),
    };
    let broker = CaptureBroker::new(backend);

    let no_visual = broker.observe(false, &SafeFrameRequest::default()).unwrap();
    assert!(!no_visual.capture_attempted);
    assert_eq!(broker.backend().start_calls.load(Ordering::SeqCst), 0);

    let frame = broker
        .observe(
            false,
            &SafeFrameRequest {
                include_image: true,
                include_ocr: true,
                ..Default::default()
            },
        )
        .unwrap();
    assert!(frame.capture_attempted);
    assert_eq!(frame.mask_state, SecureMaskState::Masked);
    assert_eq!(frame.masked_count, 1);
    assert!(frame.jpeg_base64.is_some());
    assert!(broker.is_capture_active());

    let roi = broker
        .crop_roi(
            false,
            CapturePxRect {
                x: 0,
                y: 0,
                width: 100,
                height: 100,
            },
            4,
        )
        .unwrap();
    assert_eq!(roi.masked_count, 1);
    assert!(broker.reap_if_idle(Duration::ZERO));
    assert!(!broker.is_capture_active());
}

#[test]
fn contract_capture_broker_negative_blocks_unverifiable_mask_unmasked_encode_and_window_shift() {
    let unv_backend = MockCaptureBackend {
        front_calls: AtomicUsize::new(0),
        front_sequence: Mutex::new(vec![Some(owner(500, 10_000, 77))]),
        mask_state: SecureMaskState::Unverifiable,
        masked_before_encode: true,
        start_calls: AtomicUsize::new(0),
        active: AtomicBool::new(false),
    };
    let unv_broker = CaptureBroker::new(unv_backend);
    let err = unv_broker
        .observe(
            false,
            &SafeFrameRequest {
                include_image: true,
                include_ocr: true,
                ..Default::default()
            },
        )
        .unwrap_err();
    assert!(err.contains("secure_mask_unverifiable"));
    assert_eq!(unv_broker.backend().start_calls.load(Ordering::SeqCst), 0);

    let unmasked_backend = MockCaptureBackend {
        front_calls: AtomicUsize::new(0),
        front_sequence: Mutex::new(vec![Some(owner(500, 10_000, 77))]),
        mask_state: SecureMaskState::Masked,
        masked_before_encode: false,
        start_calls: AtomicUsize::new(0),
        active: AtomicBool::new(false),
    };
    let unmasked_broker = CaptureBroker::new(unmasked_backend);
    let err2 = unmasked_broker
        .observe(
            false,
            &SafeFrameRequest {
                include_image: true,
                ..Default::default()
            },
        )
        .unwrap_err();
    assert!(err2.contains("mask_not_applied_before_encode"));

    let shifted_backend = MockCaptureBackend {
        front_calls: AtomicUsize::new(0),
        front_sequence: Mutex::new(vec![
            Some(owner(500, 10_000, 77)),
            Some(owner(999, 20_000, 88)),
        ]),
        mask_state: SecureMaskState::VerifiedClear,
        masked_before_encode: true,
        start_calls: AtomicUsize::new(0),
        active: AtomicBool::new(false),
    };
    let shifted_broker = CaptureBroker::new(shifted_backend);
    let err3 = shifted_broker
        .observe(
            false,
            &SafeFrameRequest {
                include_image: true,
                ..Default::default()
            },
        )
        .unwrap_err();
    assert!(err3.contains("frame_discarded:owner_pid_changed"));
}

// RATIONALE: H07. The idle stop is decided by the timeout the daemon passes in (30 seconds from studio-server), so the test drives that argument instead of waiting 30 real seconds. A request for neither image nor text must never start capture or keep an idle capture alive.
#[test]
fn contract_capture_broker_positive_nothing_requested_never_starts_and_idle_stops_after_timeout() {
    const IDLE: Duration = Duration::from_secs(30);
    let backend = MockCaptureBackend {
        front_calls: AtomicUsize::new(0),
        front_sequence: Mutex::new(vec![Some(owner(501, 10_001, 78))]),
        mask_state: SecureMaskState::Masked,
        masked_before_encode: true,
        start_calls: AtomicUsize::new(0),
        active: AtomicBool::new(false),
    };
    let broker = CaptureBroker::new(backend);
    let nothing = SafeFrameRequest::default();
    assert!(!nothing.include_image && !nothing.include_ocr);
    for _ in 0..3 {
        let f = broker.observe(false, &nothing).unwrap();
        assert!(!f.capture_attempted && f.jpeg_base64.is_none() && f.ocr.is_none());
    }
    assert_eq!(broker.backend().start_calls.load(Ordering::SeqCst), 0);
    assert_eq!(broker.backend().front_calls.load(Ordering::SeqCst), 0);
    assert!(!broker.is_capture_active());
    assert!(
        !broker.reap_if_idle(Duration::ZERO),
        "nothing running, nothing to stop"
    );

    let image = SafeFrameRequest {
        include_image: true,
        ..Default::default()
    };
    broker.observe(false, &image).unwrap();
    assert!(broker.is_capture_active());
    assert!(
        !broker.reap_if_idle(IDLE),
        "just used: 30 s have not passed"
    );
    assert!(broker.is_capture_active());

    std::thread::sleep(Duration::from_millis(5));
    broker.observe(false, &nothing).unwrap();
    assert!(
        broker.reap_if_idle(Duration::from_millis(5)),
        "an empty request must not count as use"
    );
    assert!(!broker.is_capture_active());
    assert_eq!(broker.backend().start_calls.load(Ordering::SeqCst), 1);
}
