use std::cell::Cell;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use studio_voice::idle_unload::{IdleGate, IdleOutcome, VoiceClock, MODEL_IDLE_UNLOAD_AFTER};

struct FakeTime(Arc<AtomicU64>);

impl FakeTime {
    fn gate() -> (Self, IdleGate) {
        let elapsed_ms = Arc::new(AtomicU64::new(0));
        let base = Instant::now();
        let source = Arc::clone(&elapsed_ms);
        let clock = VoiceClock::from_fn(move || {
            base + Duration::from_millis(source.load(Ordering::SeqCst))
        });
        (
            Self(elapsed_ms),
            IdleGate::new(MODEL_IDLE_UNLOAD_AFTER, clock),
        )
    }

    fn advance(&self, by: Duration) {
        self.0.fetch_add(by.as_millis() as u64, Ordering::SeqCst);
    }
}

#[test]
fn contract_idle_unload_positive_fires_once_after_exactly_five_idle_minutes() {
    assert_eq!(MODEL_IDLE_UNLOAD_AFTER, Duration::from_secs(300));
    let (time, gate) = FakeTime::gate();
    let unloads = Cell::new(0);
    let check = || gate.unload_if_idle(|| unloads.set(unloads.get() + 1));

    gate.begin_use();
    time.advance(Duration::from_secs(20));
    gate.end_use();
    assert_eq!(check(), IdleOutcome::Wait(MODEL_IDLE_UNLOAD_AFTER));
    time.advance(Duration::from_millis(299_999));
    assert_eq!(check(), IdleOutcome::Wait(Duration::from_millis(1)));
    assert_eq!(unloads.get(), 0);
    time.advance(Duration::from_millis(1));
    assert_eq!(check(), IdleOutcome::Unloaded);
    assert_eq!(check(), IdleOutcome::Wait(MODEL_IDLE_UNLOAD_AFTER));
    assert_eq!(unloads.get(), 1);
}

#[test]
fn contract_idle_unload_negative_never_fires_while_in_use_or_recently_used() {
    let (time, gate) = FakeTime::gate();
    let check = || gate.unload_if_idle(|| panic!("models are still needed"));

    gate.begin_use();
    gate.begin_use();
    time.advance(Duration::from_secs(3_600));
    assert_eq!(check(), IdleOutcome::Busy);
    gate.end_use();
    assert_eq!(check(), IdleOutcome::Busy, "the other request still runs");
    gate.end_use();
    assert_eq!(check(), IdleOutcome::Wait(MODEL_IDLE_UNLOAD_AFTER));

    time.advance(Duration::from_secs(299));
    gate.restart_countdown();
    time.advance(Duration::from_secs(299));
    assert_eq!(check(), IdleOutcome::Wait(Duration::from_secs(1)));
}
