use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::Duration;
use studio_glacier::process_supervisor::{ask_process_group_to_exit, kill_process_group_immediate};

pub const TURN_STOPPED: &str = "turn_stopped_by_user";

const EXIT_GRACE: Duration = Duration::from_millis(300);

#[derive(Debug, Default)]
struct StopState {
    stopped: bool,
    pgid: Option<u32>,
    extra_pgids: Vec<u32>,
    conversation: Option<String>,
    unsaved: bool,
}

#[derive(Debug, Default)]
pub struct TurnStop {
    state: Mutex<StopState>,
    released: Condvar,
}

#[derive(Debug)]
pub struct StopLease(Arc<TurnStop>);

impl Drop for StopLease {
    fn drop(&mut self) {
        self.0.state().pgid = None;
        self.0.released.notify_all();
    }
}

/// Lease binding a secondary child process group (e.g. a StudioTools `run_command` subprocess)
/// to this turn's stop controller so stopping the turn immediately sends `SIGKILL` to its group.
#[derive(Debug)]
pub struct ExtraStopLease {
    stop: Arc<TurnStop>,
    pgid: u32,
}

impl Drop for ExtraStopLease {
    fn drop(&mut self) {
        self.stop.state().extra_pgids.retain(|&p| p != self.pgid);
        self.stop.released.notify_all();
    }
}

// RATIONALE: held by whoever stores the vendor's conversation id, from before the turn starts until the id is stored.
#[derive(Debug)]
pub struct SaveLease(Arc<TurnStop>);

impl Drop for SaveLease {
    fn drop(&mut self) {
        self.0.state().unsaved = false;
        self.0.released.notify_all();
    }
}

impl TurnStop {
    fn state(&self) -> MutexGuard<'_, StopState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn is_stopped(&self) -> bool {
        self.state().stopped
    }

    // OS-INVARIANT: the lease must end before the child is reaped, so a signal can never reach a reused process id.
    pub fn bind(self: &Arc<Self>, pgid: u32) -> Option<StopLease> {
        let mut state = self.state();
        if state.stopped {
            return None;
        }
        state.pgid = Some(pgid);
        Some(StopLease(Arc::clone(self)))
    }

    // OS-INVARIANT: binds a command subprocess group so stop kills it immediately (<50ms) and drops the binding before reap.
    pub fn bind_extra(self: &Arc<Self>, pgid: u32) -> Option<ExtraStopLease> {
        let mut state = self.state();
        if state.stopped {
            return None;
        }
        if pgid != 0 && !state.extra_pgids.contains(&pgid) {
            state.extra_pgids.push(pgid);
        }
        Some(ExtraStopLease {
            stop: Arc::clone(self),
            pgid,
        })
    }

    pub fn stop(self: &Arc<Self>) {
        let mut state = self.state();
        if std::mem::replace(&mut state.stopped, true) {
            return;
        }
        // CONCURRENCY: kill secondary command groups immediately while holding the lock so leases cannot release before signaling.
        for &extra_pgid in &state.extra_pgids {
            kill_process_group_immediate(extra_pgid);
        }
        let Some(pgid) = state.pgid else {
            return;
        };
        // CONCURRENCY: signal while holding the lock, because the lease cannot end until the lock is free.
        ask_process_group_to_exit(pgid);
        drop(state);
        let own = Arc::clone(self);
        let escalation = thread::Builder::new()
            .name("turn-stop-escalation".to_string())
            .spawn(move || {
                if !own.wait_released(EXIT_GRACE) {
                    own.kill_bound();
                }
            });
        if escalation.is_err() {
            self.kill_bound();
        }
    }

    // RATIONALE: a stopped turn has no result to carry the vendor's conversation id, and without it the next message would start a conversation that knows nothing of this one.
    pub fn keep_conversation(&self, id: Option<String>) {
        self.state().conversation = id;
    }

    pub fn conversation(&self) -> Option<String> {
        self.state().conversation.clone()
    }

    fn kill_bound(&self) {
        let state = self.state();
        if let Some(pgid) = state.pgid {
            kill_process_group_immediate(pgid);
        }
    }

    #[must_use]
    pub fn saving(self: &Arc<Self>) -> SaveLease {
        self.state().unsaved = true;
        SaveLease(Arc::clone(self))
    }

    // CONCURRENCY: the program of a stopped turn is gone a moment before its conversation id is stored. A message sent in between would start a conversation that knows nothing of this one, so the next turn waits for both.
    pub fn wait_settled(&self, timeout: Duration) -> bool {
        let busy = |s: &mut StopState| s.pgid.is_some() || s.unsaved;
        let (mut state, _) = self
            .released
            .wait_timeout_while(self.state(), timeout, busy)
            .unwrap_or_else(PoisonError::into_inner);
        !busy(&mut state)
    }

    pub fn wait_released(&self, timeout: Duration) -> bool {
        let (state, _) = self
            .released
            .wait_timeout_while(self.state(), timeout, |s| s.pgid.is_some())
            .unwrap_or_else(PoisonError::into_inner);
        state.pgid.is_none()
    }
}
