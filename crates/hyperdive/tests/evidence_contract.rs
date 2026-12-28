use std::collections::VecDeque;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use studio_glacier::estop_controller::DirectEStopController;
use studio_glacier::kernel_store::KernelStore;
use studio_hyperdive::capture_broker::{
    CaptureBackend, CaptureBroker, RawSafeFrameResult, SafeFrameRequest, SecureMaskReport,
};
use studio_hyperdive::desktop_brain::{
    run_scoped_visual_loop, AppSwitch, LoopIo, VisionPlanner, VisionTurnInput, VisualLoopConfig,
    VisualLoopOutcome, DEFAULT_MAX_DURATION_MS, DEFAULT_MAX_WAIT_STREAK,
};
use studio_hyperdive::evidence::{audit, EvidenceLog, LoopRecorder, NoEvidence, SharedEvidence};
use studio_hyperdive::input_controller::{InputBackend, InputController, InputSafetyConfig};
use studio_hyperdive::process_identity::{OwnerFence, ProcessIdentity};
use studio_seams::{
    ActionId, ActionState, CapturePxRect, DesktopLogicalPt, DesktopMode, LeaseEpoch, LogicalRect,
    SecureMaskState, TaskId, VisualAtomicAction, VisualDecision, VisualTurnDisposition,
};

fn tmp(tag: &str) -> PathBuf {
    static N: AtomicU32 = AtomicU32::new(0);
    let n = N.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!("sn-ev-{tag}-{}-{n}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[derive(Default)]
struct TestPlacement {
    dx: f64,
    held: Option<DesktopLogicalPt>,
    downs: Vec<DesktopLogicalPt>,
    ups: usize,
    drags: usize,
}
#[derive(Default)]
struct World {
    turn_age: Option<u64>,
    placement: Option<Mutex<TestPlacement>>,
    abort_drag: bool,
    window: AtomicU32,
    picture: AtomicUsize,
    mask_calls: AtomicUsize,
    mask_errors: Mutex<VecDeque<(usize, &'static str)>>,
    captures: AtomicUsize,
    clicks: AtomicUsize,
    keys: AtomicUsize,
    wheels: Mutex<Vec<(i32, i32)>>,
    dead_buttons: bool,
    static_target: bool,
    blocked_checks: AtomicUsize,
    native_blocks: AtomicUsize,
}

impl World {
    fn new(dead_buttons: bool) -> Arc<Self> {
        Arc::new(Self {
            window: AtomicU32::new(7),
            dead_buttons,
            ..Self::default()
        })
    }
    fn owner(&self) -> ProcessIdentity {
        let window_id = self.window.load(Ordering::SeqCst);
        ProcessIdentity {
            pid: window_id as i32 * 100,
            start_time_us: 5,
            window_id,
            bundle_id: format!("app.{window_id}"),
            epoch: 1,
            human_seq: 0,
        }
    }
    fn react(&self) {
        if !self.dead_buttons {
            self.picture.fetch_add(1, Ordering::SeqCst);
        }
    }
}

struct Eyes(Arc<World>);

impl CaptureBackend for Eyes {
    fn front_window(&self) -> Option<ProcessIdentity> {
        Some(self.0.owner())
    }
    fn secure_field_mask(&self, target: &ProcessIdentity) -> SecureMaskReport {
        let n = self.0.mask_calls.fetch_add(1, Ordering::SeqCst) + 1;
        let mut errors = self.0.mask_errors.lock().unwrap();
        if let Some((_, reason)) = errors.pop_front_if(|(at, _)| *at == n) {
            return SecureMaskReport {
                ok: false,
                state: SecureMaskState::Unverifiable,
                owner: Some(target.clone()),
                rects: Vec::new(),
                reason: Some(reason.into()),
            };
        }
        SecureMaskReport {
            ok: true,
            state: SecureMaskState::VerifiedClear,
            owner: Some(target.clone()),
            rects: Vec::new(),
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
        _masks: &[LogicalRect],
    ) -> RawSafeFrameResult {
        let n = self.0.captures.fetch_add(1, Ordering::SeqCst);
        RawSafeFrameResult {
            ok: true,
            window_id: Some(self.0.window.load(Ordering::SeqCst)),
            masked_before_encode: true,
            frame_ts: n as f64 + 1.0,
            image_width: 400,
            image_height: 300,
            backing_scale: 1.0,
            window_bounds: Some(LogicalRect {
                x: self
                    .0
                    .placement
                    .as_ref()
                    .map_or(0., |s| s.lock().unwrap().dx),
                y: 0.0,
                width: 400.0,
                height: 300.0,
            }),
            jpeg_base64: Some(format!("{:04}", self.0.picture.load(Ordering::SeqCst))),
            ocr: None,
            error: None,
        }
    }
    fn crop_roi_png_masked(
        &self,
        _r: CapturePxRect,
        _m: &[LogicalRect],
    ) -> Result<Vec<u8>, String> {
        let local = if self.0.static_target {
            0
        } else {
            self.0.picture.load(Ordering::SeqCst)
        };
        Ok(local.to_le_bytes().to_vec())
    }
}

struct Hands(Arc<World>);

impl InputBackend for Hands {
    fn private_window_idle(&self, _pid: i32) -> bool {
        self.0.placement.is_some()
    }
    fn private_layout(
        &self,
        _: &ProcessIdentity,
    ) -> Option<studio_hyperdive::window_avoidance::WindowLayout> {
        let dx = self.0.placement.as_ref()?.lock().unwrap().dx;
        Some(studio_hyperdive::window_avoidance::WindowLayout {
            window: LogicalRect {
                x: dx,
                y: 0.,
                width: 400.,
                height: 328.,
            },
            work: LogicalRect {
                x: 0.,
                y: 0.,
                width: 820.,
                height: 328.,
            },
            blockers: vec![LogicalRect {
                x: 20.,
                y: 48.,
                width: 84.,
                height: 70.,
            }],
        })
    }
    fn validate_target(&self, _: &ProcessIdentity, point: DesktopLogicalPt) -> Result<(), String> {
        if self
            .0
            .native_blocks
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
            .is_ok()
        {
            return Err("target_outside_window_or_obscured".into());
        }
        if self.0.placement.is_some()
            && (20.0..104.0).contains(&point.x)
            && (48.0..118.0).contains(&point.y)
        {
            return Err("private_target_obscured".into());
        }
        if self
            .0
            .blocked_checks
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
            .is_ok()
        {
            return Err("private_target_obscured".into());
        }
        Ok(())
    }
    fn current_owner(&self) -> Option<ProcessIdentity> {
        Some(self.0.owner())
    }
    fn current_pointer(&self) -> Option<DesktopLogicalPt> {
        Some(DesktopLogicalPt { x: 1.0, y: 1.0 })
    }
    fn move_pointer(&self, _pt: DesktopLogicalPt, _tag: i64) -> Result<(), String> {
        Ok(())
    }
    fn mouse_down(&self, _b: u8, _pt: DesktopLogicalPt, _tag: i64) -> Result<(), String> {
        if let Some(place) = &self.0.placement {
            let mut s = place.lock().unwrap();
            assert!(s.held.replace(_pt).is_none());
            s.downs.push(_pt);
        }
        self.0.clicks.fetch_add(1, Ordering::SeqCst);
        self.0.react();
        Ok(())
    }
    fn mouse_drag(&self, _b: u8, pt: DesktopLogicalPt, _tag: i64) -> Result<(), String> {
        if let Some(place) = &self.0.placement {
            let mut s = place.lock().unwrap();
            let grab = s.held.unwrap();
            assert!(grab.x > 100. && grab.y < 28.);
            s.drags += 1;
            if self.0.abort_drag {
                return Err("interrupted_move".into());
            }
            s.dx = pt.x - grab.x;
        }
        Ok(())
    }
    fn mouse_up(&self, _b: u8, _pt: DesktopLogicalPt, _tag: i64) -> Result<(), String> {
        if let Some(place) = &self.0.placement {
            let mut s = place.lock().unwrap();
            s.held = None;
            s.ups += 1;
        }
        Ok(())
    }
    fn scroll(&self, _: DesktopLogicalPt, dx: i32, dy: i32, _tag: i64) -> Result<(), String> {
        self.0.wheels.lock().unwrap().push((dx, dy));
        self.0.picture.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
    fn key_down(&self, _k: u16, _tag: i64) -> Result<(), String> {
        self.0.keys.fetch_add(1, Ordering::SeqCst);
        self.0.react();
        Ok(())
    }
    fn key_up(&self, _k: u16, _tag: i64) -> Result<(), String> {
        Ok(())
    }
    fn set_modifiers(&self, _m: u64, _tag: i64) -> Result<(), String> {
        Ok(())
    }
}

type Step = Box<dyn FnMut() -> VisualDecision + Send>;

struct Script {
    steps: VecDeque<Step>,
    asked: usize,
    accept_review: bool,
}

impl VisionPlanner for Script {
    fn review_goal(
        &mut self,
        _: &str,
        a: &studio_hyperdive::capture_broker::SafeFrame,
        b: &studio_hyperdive::capture_broker::SafeFrame,
    ) -> Result<Option<String>, String> {
        assert!(a.frame_ts < b.frame_ts);
        assert_ne!(a.jpeg_base64, b.jpeg_base64);
        Ok(self
            .accept_review
            .then(|| "new row and increased count".to_string()))
    }
    fn decide(&mut self, _input: &VisionTurnInput<'_>) -> Result<VisualDecision, String> {
        self.asked += 1;
        let mut step = self.steps.pop_front().ok_or("script_over")?;
        Ok(step())
    }
}

fn say(status: VisualTurnDisposition, actions: Vec<VisualAtomicAction>, pause_ms: u64) -> Step {
    Box::new(move || VisualDecision {
        observation: "<script>alert(1)</script> 看到按钮".into(),
        progress: "进行中".into(),
        milestone: "control state visible".into(),
        status,
        actions: actions.clone(),
        pause_ms,
    })
}

fn click(n: usize) -> Vec<VisualAtomicAction> {
    vec![VisualAtomicAction::Click { x: 50, y: 60 }; n]
}

struct Run {
    result: Result<VisualLoopOutcome, String>,
    asked: usize,
    store: KernelStore,
}

fn drive(
    dir: &Path,
    world: &Arc<World>,
    estop: &Arc<DirectEStopController>,
    steps: Vec<Step>,
    recorder: &mut dyn LoopRecorder,
    now_ms: impl FnMut() -> u64,
) -> Run {
    drive_case(dir, world, estop, steps, recorder, now_ms, None)
}

fn drive_case(
    dir: &Path,
    world: &Arc<World>,
    estop: &Arc<DirectEStopController>,
    steps: Vec<Step>,
    recorder: &mut dyn LoopRecorder,
    now_ms: impl FnMut() -> u64,
    desktop: Option<(&str, bool)>,
) -> Run {
    let mut store = KernelStore::open(&dir.join("wal.sqlite"), LeaseEpoch(1), vec![]).unwrap();
    let input = InputController::new(
        Hands(Arc::clone(world)),
        InputSafetyConfig {
            glide_steps: 1,
            glide_step_delay: Duration::ZERO,
            ..Default::default()
        },
        Arc::clone(estop),
    );
    let mut planner = Script {
        steps: steps.into(),
        asked: 0,
        accept_review: desktop.is_some_and(|(_, accept)| accept),
    };
    let task = TaskId::try_new("t").unwrap();
    let mut switch = |_: &OwnerFence, _: &str| -> Result<(ProcessIdentity, &'static str), String> {
        panic!("forbidden switch")
    };
    let session: Option<&mut AppSwitch<'_>> = if desktop.is_some() {
        Some(&mut switch)
    } else {
        None
    };
    let result = run_scoped_visual_loop(
        &VisualLoopConfig {
            task_id: task.clone(),
            root_task_id: task,
            goal: desktop.map_or("通过三关", |(goal, _)| goal).into(),
            mode: DesktopMode::DriveMixed,
            max_rounds: 12,
            max_duration_ms: DEFAULT_MAX_DURATION_MS,
            max_stalled_rounds: 4,
            max_wait_streak: DEFAULT_MAX_WAIT_STREAK,
            settle_ms: 0,
            max_turn_age_ms: world.turn_age.unwrap_or(24_000),
            intent_ttl_ms: 10_000,
            cost_units_per_action: 1,
            content_top: if world.placement.is_some() { 28. } else { 0. },
        },
        &OwnerFence::new(world.owner()).unwrap(),
        &CaptureBroker::new(Eyes(Arc::clone(world))),
        &input,
        &mut store,
        (&mut planner, session),
        LoopIo { recorder, now_ms },
    );
    Run {
        result,
        asked: planner.asked,
        store,
    }
}

fn ticking() -> impl FnMut() -> u64 {
    let mut t = 1_000;
    move || {
        t += 10;
        t
    }
}

fn estop() -> Arc<DirectEStopController> {
    Arc::new(DirectEStopController::new(1))
}

#[test]
fn contract_evidence_positive_a_finished_run_can_be_checked_offline() {
    let dir = tmp("ok");
    let world = World::new(false);
    let log = SharedEvidence::new(EvidenceLog::create(&dir.join("ev")).unwrap());
    let mut recorder = log.clone();
    let key = vec![VisualAtomicAction::Key {
        key: "right".into(),
    }];
    let run = drive(
        &dir,
        &world,
        &estop(),
        vec![
            say(VisualTurnDisposition::Act, click(2), 0),
            say(VisualTurnDisposition::Act, key, 0),
            say(VisualTurnDisposition::Done, vec![], 0),
        ],
        &mut recorder,
        ticking(),
    );
    let out = run.result.unwrap();
    assert_eq!((out.actions_dispatched, out.actions_verified), (3, 3));
    log.close(&out.stop_reason, 0, 9_000).unwrap();
    log.close("second_close_is_ignored", 5, 9_001).unwrap();
    assert!(recorder
        .event("late", serde_json::json!({}), 9_002)
        .is_err());

    let report = audit(&dir.join("ev")).unwrap();
    assert!(report.ok, "{:?}", report.problems);
    assert_eq!((report.dispatched_steps, report.verified_steps), (3, 3));
    assert_eq!(report.frames, 6);
    let page = fs::read_to_string(dir.join("ev/timeline.html")).unwrap();
    assert!(page.contains("&lt;script&gt;alert(1)") && !page.contains("<script"));
    assert!(EvidenceLog::create(&dir.join("ev")).is_err());
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn contract_evidence_negative_every_kind_of_tampering_is_reported() {
    type Tamper = (&'static str, fn(&Path));
    let cases: [Tamper; 7] = [
        ("frame_2_missing_or_changed", |d| {
            fs::write(d.join("frames/00002.jpg"), b"other").unwrap();
        }),
        ("frame_1_missing_or_changed", |d| {
            fs::remove_file(d.join("frames/00001.jpg")).unwrap();
        }),
        ("frame_files_differ", |d| {
            fs::write(d.join("frames/00099.jpg"), b"extra").unwrap();
        }),
        ("chain_broken", |d| {
            let p = d.join("events.jsonl");
            let text = fs::read_to_string(&p).unwrap();
            fs::write(
                p,
                text.replace("\"screen_changed\":false", "\"screen_changed\":true"),
            )
            .unwrap();
        }),
        ("run_not_finished", |d| {
            let p = d.join("events.jsonl");
            let text = fs::read_to_string(&p).unwrap();
            let kept: Vec<&str> = text.lines().collect();
            fs::write(p, kept[..kept.len() - 1].join("\n")).unwrap();
        }),
        ("chain_file_differs", |d| {
            fs::remove_file(d.join("chain.json")).unwrap();
        }),
        ("unconfirmed_releases", |_| {}),
    ];
    for (want, tamper) in cases {
        let dir = tmp("bad");
        let ev = dir.join("ev");
        let log = SharedEvidence::new(EvidenceLog::create(&ev).unwrap());
        let _ = drive(
            &dir,
            &World::new(true),
            &estop(),
            vec![say(VisualTurnDisposition::Act, click(1), 0)],
            &mut log.clone(),
            ticking(),
        );
        log.close(
            "script_over",
            usize::from(want == "unconfirmed_releases"),
            9_000,
        )
        .unwrap();
        tamper(&ev);
        let report = audit(&ev).unwrap();
        assert!(
            !report.ok && report.problems.iter().any(|p| p.contains(want)),
            "{want}: {:?}",
            report.problems
        );
        fs::remove_dir_all(&dir).unwrap();
    }
}

#[test]
fn contract_desktop_brain_negative_switching_apps_never_shows_the_other_app_to_the_model() {
    let dir = tmp("focus");
    let world = World::new(false);
    let other = Arc::clone(&world);
    let run = drive(
        &dir,
        &world,
        &estop(),
        vec![
            Box::new(move || {
                other.window.store(8, Ordering::SeqCst);
                say(VisualTurnDisposition::Wait, vec![], 0)()
            }),
            say(VisualTurnDisposition::Act, click(1), 0),
        ],
        &mut NoEvidence,
        ticking(),
    );
    assert!(run.result.unwrap_err().starts_with("aborted:focus_lost"));
    assert_eq!(run.asked, 1);
    assert_eq!(world.captures.load(Ordering::SeqCst), 1);
    assert_eq!(world.clicks.load(Ordering::SeqCst), 0);
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn contract_desktop_brain_negative_a_click_without_effect_is_never_verified() {
    let dir = tmp("dead");
    let world = World::new(true);
    let run = drive(
        &dir,
        &world,
        &estop(),
        vec![
            say(VisualTurnDisposition::Act, click(1), 0),
            say(VisualTurnDisposition::Done, vec![], 0),
        ],
        &mut NoEvidence,
        ticking(),
    );
    assert!(run.result.unwrap_err().contains("no_verified_operation"));
    let id = ActionId::try_new("t:r1:a0").unwrap();
    let state = run.store.get_intent(&id).unwrap().unwrap().state;
    assert_eq!(state, ActionState::Dispatched);
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn contract_desktop_brain_negative_repeated_identical_action_stalls_and_stale_turn_skips_execution()
{
    let dir = tmp("stall");
    let world = World::new(true);
    let repeats = (0..9)
        .map(|_| say(VisualTurnDisposition::Act, click(1), 0))
        .collect();
    let run = drive(&dir, &world, &estop(), repeats, &mut NoEvidence, ticking());
    assert_eq!(
        run.result.unwrap_err(),
        "aborted:no_progress_screen_unchanged"
    );
    assert_eq!(run.asked, 5);
    drop(run.store);
    fs::remove_dir_all(&dir).unwrap();

    // A slow turn (>24s) skips executing stale clicks, logs expired, and cleanly re-observes on the next round.
    let dir = tmp("late");
    let world = World::new(false);
    let clock = Arc::new(Mutex::new(1_000u64));
    let slow = Arc::clone(&clock);
    let run = drive(
        &dir,
        &world,
        &estop(),
        vec![
            Box::new(move || {
                *slow.lock().unwrap() += 24_001;
                say(VisualTurnDisposition::Act, click(3), 0)()
            }),
            say(VisualTurnDisposition::Act, click(1), 0),
            say(VisualTurnDisposition::Done, vec![], 0),
        ],
        &mut NoEvidence,
        move || *clock.lock().unwrap(),
    );
    let out = run.result.unwrap();
    assert!(out.completed);
    assert_eq!(world.clicks.load(Ordering::SeqCst), 1);
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn contract_desktop_brain_positive_waits_as_asked_and_a_stop_ends_the_wait() {
    let dir = tmp("pause");
    let started = Instant::now();
    let run = drive(
        &dir,
        &World::new(false),
        &estop(),
        vec![
            say(VisualTurnDisposition::Act, click(1), 300),
            say(VisualTurnDisposition::Done, vec![], 0),
        ],
        &mut NoEvidence,
        ticking(),
    );
    assert!(run.result.is_ok() && started.elapsed() >= Duration::from_millis(300));
    drop(run.store);
    fs::remove_dir_all(&dir).unwrap();

    let dir = tmp("stop");
    let stop = estop();
    let button = Arc::clone(&stop);
    let started = Instant::now();
    let run = drive(
        &dir,
        &World::new(false),
        &stop,
        vec![Box::new(move || {
            let button = Arc::clone(&button);
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(150));
                let _ = button.trigger_estop("user".to_string());
            });
            say(VisualTurnDisposition::Wait, vec![], 5_000)()
        })],
        &mut NoEvidence,
        ticking(),
    );
    assert!(run.result.unwrap_err().contains("emergency_stop"));
    assert!(started.elapsed() < Duration::from_millis(1_500));
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn contract_evidence_negative_unrelated_animation_cannot_verify_a_click() {
    let dir = tmp("animation");
    let world = Arc::new(World {
        window: AtomicU32::new(7),
        static_target: true,
        ..World::default()
    });
    let run = drive(
        &dir,
        &world,
        &estop(),
        vec![
            say(VisualTurnDisposition::Act, click(1), 0),
            say(VisualTurnDisposition::Done, vec![], 0),
        ],
        &mut NoEvidence,
        ticking(),
    );
    assert!(
        world.picture.load(Ordering::SeqCst) > 0,
        "the scene must actually change"
    );
    assert!(run.result.unwrap_err().contains("no_verified_operation"));
    assert_eq!(world.clicks.load(Ordering::SeqCst), 1);
    let id = ActionId::try_new("t:r1:a0").unwrap();
    assert_eq!(
        run.store.get_intent(&id).unwrap().unwrap().state,
        ActionState::Dispatched
    );
    drop(run.store);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn contract_k366_roundtrip_motion_fields_preserves_all_digits() {
    let dir = tmp("wire");
    let mut log = SharedEvidence::new(EvidenceLog::create(&dir).unwrap());
    for (i, (confidence, gpu_ms)) in [
        (0.1819983390195451_f64, 0.9919404983520507_f64),
        (0.9988272121922913, 1.1249780654907229),
        (0.35754607148113626, 0.9239912033081055),
    ]
    .into_iter()
    .enumerate()
    {
        log.event(
            "local_motion",
            serde_json::json!({"confidence":confidence,"gpu_ms":gpu_ms}),
            i as u64 + 1,
        )
        .unwrap();
    }
    log.close("no_task", 0, 100).unwrap();
    let report = audit(&dir).unwrap();
    assert!(report.ok, "{:?}", report.problems);
    let p = dir.join("events.jsonl");
    let text = fs::read_to_string(&p).unwrap();
    let changed = text.replacen("0.1819983390195451", "0.1819983390195461", 1);
    assert_ne!(changed, text);
    fs::write(p, changed).unwrap();
    assert!(!audit(&dir).unwrap().ok);
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn contract_k366_occlusion_yields_and_discards_rest_of_batch() {
    let dir = tmp("covered");
    let world = World::new(false);
    world.blocked_checks.store(3, Ordering::SeqCst);
    let log = SharedEvidence::new(EvidenceLog::create(&dir.join("ev")).unwrap());
    let run = drive(
        &dir,
        &world,
        &estop(),
        vec![
            say(VisualTurnDisposition::Act, click(2), 0),
            say(VisualTurnDisposition::Act, click(1), 0),
            say(VisualTurnDisposition::Done, vec![], 0),
        ],
        &mut log.clone(),
        ticking(),
    );
    let out = run.result.unwrap();
    assert_eq!(
        (
            world.clicks.load(Ordering::SeqCst),
            run.asked,
            out.actions_dispatched
        ),
        (1, 3, 1)
    );
    log.close(&out.stop_reason, 0, 9000).unwrap();
    let raw = fs::read_to_string(dir.join("ev/events.jsonl")).unwrap();
    assert!(raw.contains("private_target_obscured"));
    assert!(raw.find("user_return").unwrap() < raw.find("dispatched").unwrap());
    assert!(audit(&dir.join("ev")).unwrap().ok);
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn contract_k366_late_unrelated_milestone_cannot_validate_earlier_click() {
    let dir = tmp("late-effect");
    let mut steps = vec![say(VisualTurnDisposition::Act, click(1), 0)];
    for _ in 0..8 {
        let mut waiting = say(VisualTurnDisposition::Wait, vec![], 0);
        steps.push(Box::new(move || {
            let mut d = waiting();
            d.milestone.clear();
            d
        }));
    }
    steps.push(say(VisualTurnDisposition::Done, vec![], 0));
    let run = drive(
        &dir,
        &World::new(false),
        &estop(),
        steps,
        &mut NoEvidence,
        ticking(),
    );
    assert_eq!(
        run.result.unwrap_err(),
        "refused_done:no_verified_operation_evidence"
    );
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn contract_window_avoidance_reobserves_or_releases_on_drag_error() {
    for abort in [true, false] {
        let dir = tmp("title-drag");
        let world = Arc::new(World {
            placement: Some(Mutex::default()),
            abort_drag: abort,
            window: AtomicU32::new(7),
            ..Default::default()
        });
        let log = SharedEvidence::new(EvidenceLog::create(&dir.join("ev")).unwrap());
        let run = drive(
            &dir,
            &world,
            &estop(),
            vec![
                say(VisualTurnDisposition::Act, click(2), 0),
                say(VisualTurnDisposition::Act, click(1), 0),
                say(VisualTurnDisposition::Done, vec![], 0),
            ],
            &mut log.clone(),
            ticking(),
        );
        let s = world.placement.as_ref().unwrap().lock().unwrap();
        assert!(s.held.is_none());
        assert_eq!(s.ups, s.downs.len());
        assert!(s.drags > 0);
        if abort {
            assert!(run.result.unwrap_err().contains("interrupted_move"));
            assert_eq!(s.downs.len(), 1);
        } else {
            let out = run.result.unwrap();
            assert_eq!(
                (out.actions_dispatched, run.asked, s.downs.len()),
                (1, 3, 2)
            );
            assert_eq!(s.downs[1].x, s.dx + 50.);
            log.close(&out.stop_reason, 0, 9000).unwrap();
            let raw = fs::read_to_string(dir.join("ev/events.jsonl")).unwrap();
            let after = raw.split_once("window_drag_result").unwrap().1;
            assert!(after.contains("\"verified\":true"));
            assert!(after.find("user_return").unwrap() < after.find("dispatched").unwrap());
            assert!(after.find("observe").unwrap() < after.find("dispatched").unwrap());
            assert!(audit(&dir.join("ev")).unwrap().ok);
        }
        fs::remove_dir_all(&dir).unwrap();
    }
}

#[test]
fn contract_default_duration_is_unbounded_but_explicit_limit_is_honored() {
    use studio_hyperdive::desktop_brain::task_time_left;
    assert_eq!(DEFAULT_MAX_DURATION_MS, 0);
    assert_eq!(task_time_left(0, 2_700_001), Duration::MAX);
    assert_eq!(task_time_left(0, 24 * 3600 * 1000), Duration::MAX);
    assert_eq!(task_time_left(1000, 999), Duration::from_millis(1));
    assert!(task_time_left(1000, 1000).is_zero());
}

#[test]
fn contract_k379_late_read_only_result_needs_a_new_identical_frame_and_real_effect() {
    for (label, changed, dead, partial, delay, allowed) in [
        ("stable", false, false, false, 5_037, true),
        ("moved", true, false, false, 5_037, false),
        ("dead", false, true, false, 5_037, false),
        ("partial", false, false, true, 5_037, false),
        ("old", false, false, false, 15_001, false),
    ] {
        let dir = tmp(label);
        let world = Arc::new(World {
            window: AtomicU32::new(7),
            turn_age: Some(5_000),
            dead_buttons: dead,
            ..World::default()
        });
        let during = world.clone();
        let log = SharedEvidence::new(EvidenceLog::create(&dir.join("ev")).unwrap());
        let time = Arc::new(Mutex::new(1_000u64));
        let late = time.clone();
        let run = drive(
            &dir,
            &world,
            &estop(),
            vec![
                say(VisualTurnDisposition::Act, click(1), 0),
                Box::new(move || {
                    *late.lock().unwrap() += delay;
                    if changed {
                        during.react();
                    }
                    let mut d = say(VisualTurnDisposition::Done, vec![], 0)();
                    if partial {
                        d.milestone = "step|intermediate".into();
                    }
                    d
                }),
            ],
            &mut log.clone(),
            move || *time.lock().unwrap(),
        );
        assert_eq!(world.clicks.load(Ordering::SeqCst), 1);
        assert_eq!(run.result.is_ok(), allowed, "{label} {:?}", run.result);
        if allowed {
            let out = run.result.unwrap();
            assert_eq!((out.actions_dispatched, out.actions_verified), (1, 1));
            log.close(&out.stop_reason, 0, 21_000).unwrap();
            let raw = fs::read_to_string(dir.join("ev/events.jsonl")).unwrap();
            assert!(raw.contains("completion_check"));
            let report = audit(&dir.join("ev")).unwrap();
            assert!(report.ok, "{:?}", report.problems);
            assert_eq!(report.frames, 4);
        } else {
            let error = run.result.unwrap_err();
            assert!(error.starts_with("refused_done:"), "{label} {error}");
            log.close(&error, 0, 21_000).unwrap();
            assert!(audit(&dir.join("ev")).unwrap().ok);
        }
        drop(run.store);
        fs::remove_dir_all(&dir).unwrap();
    }
}

#[test]
fn contract_k380_obstructed_pointer_discards_the_batch_and_requires_a_new_decision() {
    use VisualAtomicAction::{Click, Key};
    use VisualTurnDisposition::{Act, Done};
    for (label, blocks, alternative) in [
        ("fresh", 1, true),
        ("false_done", 1, false),
        ("persistent", 10, true),
    ] {
        let dir = tmp(label);
        let world = World::new(false);
        world.native_blocks.store(blocks, Ordering::SeqCst);
        let log = SharedEvidence::new(EvidenceLog::create(&dir.join("ev")).unwrap());
        let mut steps = vec![say(
            Act,
            vec![
                Click { x: 50, y: 60 },
                Key {
                    key: "return".into(),
                },
            ],
            0,
        )];
        if alternative {
            for x in 110..110 + blocks.min(5) {
                steps.push(say(
                    Act,
                    vec![Click {
                        x: x as i32,
                        y: 180,
                    }],
                    0,
                ));
            }
        }
        steps.push(say(Done, vec![], 0));
        let run = drive(&dir, &world, &estop(), steps, &mut log.clone(), ticking());
        assert_eq!(
            run.result.is_ok(),
            label == "fresh",
            "{label}: {:?}",
            run.result
        );
        assert_eq!(world.keys.load(Ordering::SeqCst), 0);
        assert_eq!(
            world.clicks.load(Ordering::SeqCst),
            usize::from(label == "fresh")
        );
        assert_eq!(
            run.store
                .get_intent(&ActionId::try_new("t:r1:a0").unwrap())
                .unwrap()
                .unwrap()
                .state,
            ActionState::Failed
        );
        if label == "fresh" {
            let result = run.result.unwrap();
            assert_eq!(
                (
                    run.asked,
                    result.actions_dispatched,
                    result.actions_verified
                ),
                (3, 1, 1)
            );
            log.close(&result.stop_reason, 0, 9000).unwrap();
            let report = audit(&dir.join("ev")).unwrap();
            assert!(report.ok, "{:?}", report.problems);
        } else {
            let err = run.result.unwrap_err();
            assert!(
                err.contains(if alternative {
                    "target_outside_window_or_obscured"
                } else {
                    "no_verified_operation"
                }),
                "{err}"
            );
        }
        drop(run.store);
        fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn contract_k382_mask_retry_observes_fresh_pixels_without_replaying_a_batch() {
    // A click probes the whole frame, the target, the effect, and the target again.
    for (phase, failure, calls, frames) in [
        ("observe", 1, 2, 3),
        ("before_input", 2, 3, 4),
        ("check", 3, 2, 3),
        ("check_region", 4, 2, 4),
        ("changing_tree", 1, 2, 3),
    ] {
        let dir = tmp(phase);
        let world = World::new(false);
        world.mask_errors.lock().unwrap().extend([
            (
                failure,
                if phase == "changing_tree" {
                    "ax_tree_changed"
                } else {
                    "ax_timeout"
                },
            ),
            (failure + 1, "ax_timeout"),
        ]);
        let log = SharedEvidence::new(EvidenceLog::create(&dir.join("ev")).unwrap());
        let mut steps = vec![say(
            VisualTurnDisposition::Act,
            click(if failure >= 3 { 2 } else { 1 }),
            0,
        )];
        if failure == 2 {
            steps.push(say(VisualTurnDisposition::Act, click(1), 0));
        }
        steps.push(say(VisualTurnDisposition::Done, vec![], 0));
        let run = drive(&dir, &world, &estop(), steps, &mut log.clone(), ticking());
        let out = run.result.unwrap();
        assert_eq!(run.asked, calls);
        assert_eq!((out.actions_dispatched, out.actions_verified), (1, 1));
        assert_eq!(world.clicks.load(Ordering::SeqCst), 1);
        assert_eq!(world.captures.load(Ordering::SeqCst), frames);
        log.close(&out.stop_reason, 0, 9_000).unwrap();
        let events = fs::read_to_string(dir.join("ev/events.jsonl")).unwrap();
        assert_eq!(events.matches("\"kind\":\"privacy_wait\"").count(), 2);
        assert_eq!(events.matches("\"kind\":\"privacy_resumed\"").count(), 1);
        let report = audit(&dir.join("ev")).unwrap();
        assert!(report.ok, "{:?}", report.problems);
        drop(run.store);
        fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn contract_k382_refusal_or_stop_during_mask_retry_cannot_release_pixels_or_input() {
    for reason in [
        "missing_ax",
        "ax_truncated",
        "ax_scan_failed",
        "secure_field_rect_missing",
        "stop",
    ] {
        let dir = tmp(reason);
        let world = World::new(false);
        let stop = estop();
        world
            .mask_errors
            .lock()
            .unwrap()
            .extend([(1, "ax_timeout"), (2, reason)]);
        if reason == "stop" {
            let button = stop.clone();
            let state = world.clone();
            std::thread::spawn(move || {
                let start = Instant::now();
                while state.mask_calls.load(Ordering::SeqCst) == 0 && start.elapsed().as_secs() < 2
                {
                    std::thread::sleep(Duration::from_millis(5));
                }
                let _ = button.trigger_estop("user");
            });
        }
        let run = drive(
            &dir,
            &world,
            &stop,
            vec![say(VisualTurnDisposition::Act, click(1), 0)],
            &mut NoEvidence,
            ticking(),
        );
        let error = run.result.unwrap_err();
        if reason == "stop" {
            assert!(error.contains("emergency_stop"));
            assert_eq!(world.mask_calls.load(Ordering::SeqCst), 1);
        } else {
            assert_eq!(error, format!("refused:secure_mask_unverifiable:{reason}"));
        }
        assert_eq!(
            (
                run.asked,
                world.captures.load(Ordering::SeqCst),
                world.clicks.load(Ordering::SeqCst)
            ),
            (0, 0, 0)
        );
        drop(run.store);
        fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn contract_k382_timeout_invalidates_old_done_and_requires_a_new_observation() {
    let dir = tmp("retry_done");
    let world = Arc::new(World {
        window: AtomicU32::new(7),
        turn_age: Some(5_000),
        ..World::default()
    });
    world
        .mask_errors
        .lock()
        .unwrap()
        .push_back((6, "ax_timeout"));
    let log = SharedEvidence::new(EvidenceLog::create(&dir.join("ev")).unwrap());
    let time = Arc::new(Mutex::new(1_000u64));
    let late = time.clone();
    let run = drive(
        &dir,
        &world,
        &estop(),
        vec![
            say(VisualTurnDisposition::Act, click(1), 0),
            Box::new(move || {
                *late.lock().unwrap() += 5_050;
                say(VisualTurnDisposition::Done, vec![], 0)()
            }),
            say(VisualTurnDisposition::Done, vec![], 0),
        ],
        &mut log.clone(),
        move || *time.lock().unwrap(),
    );
    let out = run.result.unwrap();
    assert_eq!(
        (run.asked, out.actions_dispatched, out.actions_verified),
        (3, 1, 1)
    );
    log.close(&out.stop_reason, 0, 9_000).unwrap();
    let raw = fs::read_to_string(dir.join("ev/events.jsonl")).unwrap();
    assert!(raw.contains("\"phase\":\"completion_check\""));
    assert_eq!(raw.matches("\"phase\":\"observe\"").count(), 4);
    let report = audit(&dir.join("ev")).unwrap();
    assert!(report.ok, "{:?}", report.problems);
    drop(run.store);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn contract_k385_repeated_target_replans_then_scroll_observes_before_click() {
    use VisualTurnDisposition::*;
    let dir = tmp("replan");
    let world = World::new(true);
    let log = SharedEvidence::new(EvidenceLog::create(&dir.join("ev")).unwrap());
    let mut steps: Vec<Step> = [49, 54, 51]
        .into_iter()
        .map(|x| say(Act, vec![VisualAtomicAction::Click { x, y: 60 }], 0))
        .collect();
    steps.push(say(
        Act,
        vec![
            VisualAtomicAction::Scroll {
                x: 91,
                y: 111,
                dx: 0,
                dy: -420,
            },
            VisualAtomicAction::Click { x: 150, y: 150 },
        ],
        0,
    ));
    steps.push(say(Done, vec![], 0));
    let run = drive(&dir, &world, &estop(), steps, &mut log.clone(), ticking());
    let out = run.result.unwrap();
    assert_eq!(*world.wheels.lock().unwrap(), [(0, -420)]);
    assert_eq!(world.clicks.load(Ordering::SeqCst), 2);
    assert_eq!(
        (out.actions_dispatched, out.actions_verified, run.asked),
        (3, 1, 5)
    );
    log.close(&out.stop_reason, 0, 9000).unwrap();
    let raw = fs::read_to_string(dir.join("ev/events.jsonl")).unwrap();
    assert!(raw.contains("navigation_replan"));
    let report = audit(&dir.join("ev")).unwrap();
    assert!(report.ok, "{:?}", report.problems);
    drop(run.store);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn contract_k385_repeating_with_drift_or_different_batch_length_is_bounded() {
    use VisualTurnDisposition::*;
    let dir = tmp("drift");
    let world = World::new(true);
    let steps = (0..10)
        .map(|i| {
            say(
                Act,
                vec![VisualAtomicAction::Click { x: 48 + i, y: 60 }; 1 + (i % 2) as usize],
                0,
            )
        })
        .collect();
    let run = drive(&dir, &world, &estop(), steps, &mut NoEvidence, ticking());
    assert_eq!(
        run.result.unwrap_err(),
        "aborted:no_progress_screen_unchanged"
    );
    assert_eq!(world.clicks.load(Ordering::SeqCst), 2);
    drop(run.store);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn contract_k385_only_the_same_fresh_result_can_finish_after_a_stage() {
    use VisualTurnDisposition::*;
    for (changed, delay, accepted) in [
        (false, 0, true),
        (true, 0, false),
        (false, 5050, true),
        (false, 16000, false),
    ] {
        let dir = tmp("stage");
        let world = Arc::new(World {
            window: AtomicU32::new(7),
            turn_age: Some(5000),
            ..Default::default()
        });
        let log = SharedEvidence::new(EvidenceLog::create(&dir.join("ev")).unwrap());
        let time = Arc::new(Mutex::new(1000u64));
        let later = time.clone();
        let other = world.clone();
        let run = drive(
            &dir,
            &world,
            &estop(),
            vec![
                say(Act, click(1), 0),
                Box::new(move || {
                    if changed {
                        other.react();
                    }
                    let mut d = say(Wait, vec![], 0)();
                    d.milestone = "step|观察到新结果".into();
                    d
                }),
                Box::new(move || {
                    *later.lock().unwrap() += delay;
                    say(Done, vec![], 0)()
                }),
            ],
            &mut log.clone(),
            move || *time.lock().unwrap(),
        );
        if accepted {
            let out = run.result.unwrap();
            assert_eq!((out.actions_dispatched, out.actions_verified), (1, 1));
            log.close(&out.stop_reason, 0, 30000).unwrap();
            let report = audit(&dir.join("ev")).unwrap();
            assert!(report.ok, "{:?}", report.problems);
        } else {
            assert!(run.result.unwrap_err().contains("no_verified_operation"));
        }
        drop(run.store);
        fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn contract_k385_scroll_extremes_are_refused_before_input() {
    for value in [i32::MIN, -2001, 2001, i32::MAX, 0] {
        let bad = say(
            VisualTurnDisposition::Act,
            vec![VisualAtomicAction::Scroll {
                x: 100,
                y: 100,
                dx: 0,
                dy: value,
            }],
            0,
        )();
        assert_eq!(
            bad.validate(400, 300),
            Err("invalid_scroll_in_visual_decision")
        );
    }
}

fn record_entry(recorder: &mut dyn LoopRecorder, window_id: u32, opening: bool) {
    recorder.event("desktop_entry",serde_json::json!({"pid":700,"start_time_us":5,"window_id":window_id,
 "application":"app.7","input":"dock_click","open_only":opening.then_some("打开 app.7"),"requires_creation_review":!opening}),900).unwrap();
    recorder
        .event(
            "stream_started",
            serde_json::json!({"pid":700,"window_id":7,"mode":"desktop"}),
            901,
        )
        .unwrap();
}

#[test]
fn k387_open_checks_original_window_and_distinguishes_in_app_input() {
    for window in [7, 8] {
        let dir = tmp("entry");
        let log = SharedEvidence::new(EvidenceLog::create(&dir.join("ev")).unwrap());
        let mut rec = log.clone();
        record_entry(&mut rec, window, true);
        let run = drive_case(
            &dir,
            &World::new(false),
            &estop(),
            vec![],
            &mut rec,
            ticking(),
            Some(("打开 app.7", false)),
        );
        assert_eq!(run.asked, 0);
        let out = run.result.unwrap();
        assert_eq!(out.stop_reason, "foreground_verified");
        assert_eq!(out.actions_dispatched, 0);
        log.close(&out.stop_reason, 0, 9000).unwrap();
        let audit = audit(&dir.join("ev")).unwrap();
        assert_eq!(audit.ok, window == 7, "{:?}", audit.problems);
        assert_eq!(audit.foreground_verified, window == 7);
        assert_eq!(audit.observed_window.is_some(), window == 7);
        fs::remove_dir_all(&dir).unwrap();
    }
}

#[test]
fn k387_new_document_replans_and_requires_before_after_review() {
    use VisualTurnDisposition::{Act, Done, Wait};
    for (accept, delay) in [(true, false), (false, false), (false, true)] {
        let dir = tmp("create");
        let log = SharedEvidence::new(EvidenceLog::create(&dir.join("ev")).unwrap());
        let mut rec = log.clone();
        record_entry(&mut rec, 7, false);
        let mut steps = vec![say(Done, vec![], 0), say(Act, click(1), 0)];
        if delay {
            steps.push(say(Wait, vec![], 1));
        }
        steps.push(say(Done, vec![], 0));
        let run = drive_case(
            &dir,
            &World::new(false),
            &estop(),
            steps,
            &mut rec,
            ticking(),
            Some(("那就在这里新建一个文件", accept)),
        );
        assert_eq!(run.asked, if delay { 4 } else { 3 }, "{:?}", run.result);
        if accept {
            let result = run.result.unwrap();
            assert_eq!(
                result.reviewed_result.as_deref(),
                Some("new row and increased count")
            );
            assert_eq!((result.actions_dispatched, result.actions_verified), (1, 1));
            log.close(&result.stop_reason, 0, 9000).unwrap();
            let report = audit(&dir.join("ev")).unwrap();
            assert!(report.ok, "{:?}", report.problems);
        } else {
            assert_eq!(
                run.result.unwrap_err(),
                "refused_done:creation_not_verified"
            );
        }
        fs::remove_dir_all(&dir).unwrap();
    }
}

#[test]
fn k387_no_input_or_unrelated_switch_cannot_create() {
    use VisualTurnDisposition::{Act, Done};
    let cases = vec![
        (
            vec![say(Done, vec![], 0), say(Done, vec![], 0)],
            "refused_done:no_verified_operation_evidence",
        ),
        (
            vec![say(
                Act,
                vec![VisualAtomicAction::OpenApp {
                    app_name: "TextEdit".into(),
                }],
                0,
            )],
            "desktop_resume_target_changed",
        ),
        (
            vec![say(
                Act,
                vec![VisualAtomicAction::Hotkey {
                    key: "tab".into(),
                    modifiers: vec!["command".into()],
                }],
                0,
            )],
            "desktop_resume_target_changed",
        ),
    ];
    for (steps, error) in cases {
        let dir = tmp("wrong-target");
        let world = World::new(false);
        let run = drive_case(
            &dir,
            &world,
            &estop(),
            steps,
            &mut NoEvidence,
            ticking(),
            Some(("新建文件。", true)),
        );
        assert_eq!(run.result.unwrap_err(), error);
        assert_eq!(world.keys.load(Ordering::SeqCst), 0);
        assert_eq!(world.picture.load(Ordering::SeqCst), 0);
        fs::remove_dir_all(&dir).unwrap();
    }
}
