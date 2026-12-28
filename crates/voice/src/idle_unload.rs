use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

pub const MODEL_IDLE_UNLOAD_AFTER: Duration = Duration::from_secs(5 * 60);

#[derive(Clone)]
pub struct VoiceClock(Arc<dyn Fn() -> Instant + Send + Sync>);

impl VoiceClock {
    pub fn from_fn(now: impl Fn() -> Instant + Send + Sync + 'static) -> Self {
        Self(Arc::new(now))
    }

    pub fn now(&self) -> Instant {
        (self.0)()
    }
}

impl Default for VoiceClock {
    fn default() -> Self {
        Self::from_fn(Instant::now)
    }
}

impl fmt::Debug for VoiceClock {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("VoiceClock")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdleOutcome {
    Busy,
    Wait(Duration),
    Unloaded,
}

#[derive(Debug)]
struct Activity {
    in_use: usize,
    last_used: Instant,
}

#[derive(Debug)]
pub struct IdleGate {
    after: Duration,
    clock: VoiceClock,
    activity: Mutex<Activity>,
}

impl IdleGate {
    pub fn new(after: Duration, clock: VoiceClock) -> Self {
        let last_used = clock.now();
        Self {
            after,
            clock,
            activity: Mutex::new(Activity {
                in_use: 0,
                last_used,
            }),
        }
    }

    pub fn begin_use(&self) {
        self.activity().in_use += 1;
    }

    pub fn end_use(&self) {
        let mut activity = self.activity();
        activity.in_use = activity.in_use.saturating_sub(1);
        activity.last_used = self.clock.now();
    }

    pub fn restart_countdown(&self) {
        self.activity().last_used = self.clock.now();
    }

    pub fn unload_if_idle(&self, unload: impl FnOnce()) -> IdleOutcome {
        // CONCURRENCY: unload runs under the activity lock, so a sentence arriving now waits and reloads the model instead of being cancelled by the shutdown.
        let mut activity = self.activity();
        if activity.in_use > 0 {
            return IdleOutcome::Busy;
        }
        let now = self.clock.now();
        let idle_for = now.saturating_duration_since(activity.last_used);
        if idle_for < self.after {
            return IdleOutcome::Wait(self.after - idle_for);
        }
        unload();
        activity.last_used = now;
        IdleOutcome::Unloaded
    }

    pub fn unload_if_unused(&self, unload: impl FnOnce()) -> bool {
        let mut activity = self.activity();
        if activity.in_use > 0 {
            return false;
        }
        unload();
        activity.last_used = self.clock.now();
        true
    }

    fn activity(&self) -> MutexGuard<'_, Activity> {
        self.activity.lock().unwrap_or_else(PoisonError::into_inner)
    }
}
