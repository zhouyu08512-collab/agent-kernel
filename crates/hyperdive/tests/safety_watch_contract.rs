use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use studio_glacier::estop_controller::DirectEStopController;
use studio_hyperdive::input_controller::{
    InputBackend, InputController, InputSafetyConfig, PhysicalEvent, HYPERDIVE_SOURCE_TAG,
};
use studio_hyperdive::process_identity::{OwnerFence, ProcessIdentity};
use studio_hyperdive::safety_watch::{PhysicalEventSource, SafetyWatch};
use studio_seams::{DesktopLogicalPt, DesktopMode, MotionProfile};

fn owner() -> ProcessIdentity {
    ProcessIdentity {
        pid: 9,
        start_time_us: 1,
        window_id: 3,
        bundle_id: "com.apple.calculator".into(),
        epoch: 1,
        human_seq: 0,
    }
}

#[derive(Default)]
struct Quiet {
    clicks: Mutex<u32>,
}

impl InputBackend for Quiet {
    fn private_window_idle(&self, pid: i32) -> bool {
        pid == 9
    }
    fn current_owner(&self) -> Option<ProcessIdentity> {
        Some(owner())
    }
    fn current_pointer(&self) -> Option<DesktopLogicalPt> {
        Some(DesktopLogicalPt { x: 100.0, y: 100.0 })
    }
    fn move_pointer(&self, _pt: DesktopLogicalPt, _tag: i64) -> Result<(), String> {
        Ok(())
    }
    fn mouse_down(&self, _b: u8, _pt: DesktopLogicalPt, _tag: i64) -> Result<(), String> {
        *self.clicks.lock().unwrap() += 1;
        Ok(())
    }
    fn mouse_up(&self, _b: u8, _pt: DesktopLogicalPt, _tag: i64) -> Result<(), String> {
        Ok(())
    }
    fn key_down(&self, _k: u16, _tag: i64) -> Result<(), String> {
        Ok(())
    }
    fn key_up(&self, _k: u16, _tag: i64) -> Result<(), String> {
        Ok(())
    }
    fn set_modifiers(&self, _m: u64, _tag: i64) -> Result<(), String> {
        Ok(())
    }
}

#[derive(Clone, Default)]
struct Feed {
    refuse: bool,
    active: Arc<AtomicBool>,
    orphaned: Arc<AtomicBool>,
    events: Arc<Mutex<Vec<(PhysicalEvent, u64)>>>,
}

impl PhysicalEventSource for Feed {
    fn start(&self) -> Result<(), String> {
        if self.refuse {
            return Err("missing_input_monitoring_access".into());
        }
        self.active.store(true, Ordering::SeqCst);
        Ok(())
    }
    fn stop(&self) {
        self.active.store(false, Ordering::SeqCst);
    }
    fn lost(&self) -> Option<&'static str> {
        if self.orphaned.load(Ordering::SeqCst) {
            return Some("parent_process_exited");
        }
        (!self.active.load(Ordering::SeqCst)).then_some("input_watch_lost")
    }
    fn drain(&self) -> Vec<(PhysicalEvent, u64)> {
        std::mem::take(&mut *self.events.lock().unwrap())
    }
}

type Input = Arc<InputController<Quiet>>;

fn rig() -> Input {
    Arc::new(InputController::new(
        Quiet::default(),
        InputSafetyConfig::default(),
        Arc::new(DirectEStopController::new(1)),
    ))
}

fn click(input: &Input) -> Result<(), String> {
    let (epoch, human_seq) = (1, 0);
    let fence = OwnerFence::new(ProcessIdentity {
        epoch,
        human_seq,
        ..owner()
    })?;
    input
        .click_with_profile(
            &fence,
            0,
            DesktopLogicalPt { x: 100.0, y: 100.0 },
            DesktopMode::DriveMouseOnly,
            MotionProfile::SmoothGlide,
        )
        .map(|_| ())
}

fn moved(x: f64, source_tag: i64) -> PhysicalEvent {
    PhysicalEvent::PointerMoved {
        pt: DesktopLogicalPt { x, y: 100.0 },
        source_tag,
    }
}

#[test]
fn contract_safety_watch_positive_own_moves_and_jitter_do_not_stop_the_task() {
    let input = rig();
    let feed = Feed::default();
    let watch =
        SafetyWatch::start(Arc::clone(&input), feed.clone(), |_| panic!("stopped")).unwrap();
    assert_eq!(input.arm_takeover_baseline().unwrap(), (1, 0));
    feed.events.lock().unwrap().extend([
        (moved(900.0, HYPERDIVE_SOURCE_TAG), 1),
        (moved(103.0, 0), 2),
    ]);
    while !feed.events.lock().unwrap().is_empty() {
        std::thread::sleep(Duration::from_millis(1));
    }
    std::thread::sleep(Duration::from_millis(20));
    click(&input).unwrap();
    drop(watch);
    assert!(!feed.active.load(Ordering::SeqCst));
    assert_eq!(*input.backend().clicks.lock().unwrap(), 1);
}

#[test]
fn contract_safety_watch_negative_double_escape_or_lost_watch_blocks_every_later_click() {
    type Trigger = fn(&Feed);
    let cases: [(&str, Trigger); 3] = [
        ("double_escape_emergency_stop", |f| {
            let esc = PhysicalEvent::EscapeKeyDown { source_tag: 0 };
            f.events.lock().unwrap().extend([(esc, 10), (esc, 200)]);
        }),
        ("input_watch_lost", |f| {
            f.active.store(false, Ordering::SeqCst);
        }),
        ("parent_process_exited", |f| {
            f.orphaned.store(true, Ordering::SeqCst);
        }),
    ];
    for (want, trigger) in cases {
        let input = rig();
        let feed = Feed::default();
        let (tx, rx) = channel();
        let _watch = SafetyWatch::start(Arc::clone(&input), feed.clone(), move |why| {
            tx.send(why.to_string()).unwrap();
        })
        .unwrap();
        input.arm_takeover_baseline().unwrap();
        let started = Instant::now();
        trigger(&feed);
        let why = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(why.starts_with(want), "{why}");
        assert!(started.elapsed() < Duration::from_millis(200));
        assert!(click(&input).is_err());
        assert_eq!(*input.backend().clicks.lock().unwrap(), 0);
    }

    let refused = Feed {
        refuse: true,
        ..Feed::default()
    };
    assert_eq!(
        SafetyWatch::start(rig(), refused, |_| {}).unwrap_err(),
        "missing_input_monitoring_access"
    );
}

#[test]
fn contract_safety_watch_negative_single_escape_invalidates_old_plan_without_stopping() {
    let input = rig();
    let feed = Feed::default();
    let _watch = SafetyWatch::start(Arc::clone(&input), feed.clone(), |_| {}).unwrap();
    input.arm_takeover_baseline().unwrap();
    feed.events
        .lock()
        .unwrap()
        .push((PhysicalEvent::EscapeKeyDown { source_tag: 0 }, 1));
    while input.epoch_and_human_seq().1 == 0 {
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(click(&input).unwrap_err().contains("human_takeover"));
    assert!(!input.is_emergency_stopped());
    assert!(input.yielding_to_user());
}

#[cfg(target_os = "macos")]
#[test]
fn contract_safety_watch_negative_real_parent_exit_is_reported() {
    use studio_hyperdive::safety_watch::MacosEventSource;
    const PROBE: &str = "STUDIO_ORPHAN_PROBE_FILE";
    if let Ok(out) = std::env::var(PROBE) {
        let source = MacosEventSource::bound_to_parent();
        let before = source.lost();
        std::fs::write(format!("{out}.ready"), format!("{before:?}")).unwrap();
        let until = Instant::now() + Duration::from_secs(8);
        while Instant::now() < until && source.lost() != Some("parent_process_exited") {
            std::thread::sleep(Duration::from_millis(20));
        }
        std::fs::write(format!("{out}.done"), format!("{:?}", source.lost())).unwrap();
        return;
    }
    let out = std::env::temp_dir().join(format!("studio-orphan-{}", std::process::id()));
    let (ready, done) = (out.with_extension("ready"), out.with_extension("done"));
    let mut parent = std::process::Command::new("/bin/sh")
        .args(["-c", "\"$0\" --exact contract_safety_watch_negative_real_parent_exit_is_reported >/dev/null 2>&1 & wait"])
        .arg(std::env::current_exe().unwrap())
        .env(PROBE, &out)
        .spawn()
        .unwrap();
    let wait_for = |path: &std::path::Path| {
        let until = Instant::now() + Duration::from_secs(10);
        while Instant::now() < until {
            match std::fs::read_to_string(path) {
                Ok(text) if !text.is_empty() => return text,
                _ => std::thread::sleep(Duration::from_millis(20)),
            }
        }
        String::from("timeout")
    };
    let before = wait_for(&ready);
    let running = parent.try_wait().unwrap().is_none();
    parent.kill().unwrap();
    parent.wait().unwrap();
    let after = wait_for(&done);
    let _ = std::fs::remove_file(&ready);
    let _ = std::fs::remove_file(&done);
    assert!(running && before != "timeout" && !before.contains("parent_process_exited"));
    assert_eq!(after, "Some(\"parent_process_exited\")");
}

#[test]
fn contract_safety_watch_repeated_mouse_input_invalidates_old_actions_then_resumes_original_only() {
    let input = rig();
    let feed = Feed::default();
    let _watch = SafetyWatch::start(Arc::clone(&input), feed.clone(), |_| {
        panic!("unwanted emergency stop")
    })
    .unwrap();
    input.arm_takeover_baseline().unwrap();
    let mut fence = OwnerFence::new(owner()).unwrap();
    let mut wrong = fence.clone();
    wrong.expected.window_id += 1;
    for i in 0..8 {
        feed.events.lock().unwrap().extend([
            (moved(108.4 + i as f64, 0), 5 + 550 * i),
            (PhysicalEvent::UserInput { source_tag: 0 }, 10 + 550 * i),
            (PhysicalEvent::Scroll { source_tag: 0 }, 20 + 550 * i),
        ]);
    }
    let began = Instant::now();
    while input.epoch_and_human_seq().1 < 24 && began.elapsed() < Duration::from_secs(1) {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(input.epoch_and_human_seq(), (1, 24));
    assert!(!input.is_emergency_stopped());
    assert!(input.yielding_to_user());
    assert!(click(&input).is_err());
    assert_eq!(*input.backend().clicks.lock().unwrap(), 0);
    assert!(!input.private_return_allowed(&fence.expected));
    assert!(!input.resume_same_window(&mut fence).unwrap());
    std::thread::sleep(Duration::from_millis(1230));
    assert!(input.private_return_allowed(&fence.expected));
    assert!(!input.resume_same_window(&mut wrong).unwrap());
    assert!(input.yielding_to_user());
    assert!(input.resume_same_window(&mut fence).unwrap());
    assert!(!input.private_return_allowed(&fence.expected));
    assert!(!input.yielding_to_user());
    assert!(click(&input).is_err());
    input
        .click_with_profile(
            &fence,
            0,
            DesktopLogicalPt { x: 100., y: 100. },
            DesktopMode::DriveMouseOnly,
            MotionProfile::SmoothGlide,
        )
        .unwrap();
    assert_eq!(*input.backend().clicks.lock().unwrap(), 1);
    input.observe_physical_event(moved(300.0, 0), 6000);
    input.observe_physical_event(PhysicalEvent::EscapeKeyDown { source_tag: 0 }, 6001);
    input.observe_physical_event(PhysicalEvent::EscapeKeyDown { source_tag: 0 }, 6201);
    assert!(input.is_emergency_stopped());
    assert!(input.resume_same_window(&mut fence).is_err());
    assert!(!input.private_return_allowed(&fence.expected));
}
