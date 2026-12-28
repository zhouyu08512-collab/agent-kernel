use crate::freeze_boundary::generate_owner_token_hex;
use crate::process_supervisor::kill_process_group_immediate;
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub const RESET_CODE_TTL: Duration = Duration::from_secs(60);
const MAX_PENDING_RESETS: usize = 8;
const ENGAGED_BIT: u64 = 1;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EStopReceipt {
    pub epoch: u64,
    pub latency_us: u64,
    pub hooks_invoked: usize,
    pub pgids_signaled: usize,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EStopDenied {
    EstopEngaged { current_epoch: u64 },
    StaleEpoch { expected: u64, got: u64 },
    HumanConfirmationRequired,
    ResetCodeExpired,
    NotEngaged,
    RandomUnavailable,
}

impl EStopDenied {
    #[must_use]
    pub fn reset_error_code(&self) -> &'static str {
        match self {
            Self::EstopEngaged { .. } => "estop_engaged",
            Self::StaleEpoch { .. } => "estop_reset_superseded",
            Self::HumanConfirmationRequired => "estop_reset_code_invalid",
            Self::ResetCodeExpired => "estop_reset_code_expired",
            Self::NotEngaged => "estop_not_engaged",
            Self::RandomUnavailable => "estop_reset_code_unavailable",
        }
    }
}

impl fmt::Display for EStopDenied {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for EStopDenied {}

type ReleaseHook = Box<dyn Fn() + Send + Sync>;

struct PendingReset {
    code: String,
    epoch: u64,
    issued: Instant,
}

pub struct DirectEStopController {
    // CONCURRENCY: epoch << 1 | engaged share one word, so a reset can never clear a stop that landed while it was in flight.
    latch: AtomicU64,
    pending_resets: Mutex<Vec<PendingReset>>,
    release_hooks: Mutex<Vec<ReleaseHook>>,
    active_pgids: Mutex<Vec<u32>>,
}

impl fmt::Debug for DirectEStopController {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DirectEStopController")
            .field("engaged", &self.is_engaged())
            .field("epoch", &self.current_epoch())
            .finish_non_exhaustive()
    }
}

impl DirectEStopController {
    pub fn new(initial_epoch: u64) -> Self {
        Self {
            latch: AtomicU64::new(initial_epoch.max(1) << 1),
            pending_resets: Mutex::new(Vec::new()),
            release_hooks: Mutex::new(Vec::new()),
            active_pgids: Mutex::new(Vec::new()),
        }
    }

    pub fn is_engaged(&self) -> bool {
        self.latch.load(Ordering::SeqCst) & ENGAGED_BIT != 0
    }

    pub fn current_epoch(&self) -> u64 {
        self.latch.load(Ordering::SeqCst) >> 1
    }

    pub fn register_release_hook(&self, hook: impl Fn() + Send + Sync + 'static) {
        if let Ok(mut guard) = self.release_hooks.lock() {
            guard.push(Box::new(hook));
        }
    }

    pub fn register_process_group(&self, pgid: u32) {
        if let Ok(mut guard) = self.active_pgids.lock() {
            if !guard.contains(&pgid) {
                guard.push(pgid);
            }
        }
    }

    pub fn unregister_process_group(&self, pgid: u32) {
        if let Ok(mut guard) = self.active_pgids.lock() {
            guard.retain(|&p| p != pgid);
        }
    }

    pub fn registered_pgid_count(&self) -> usize {
        self.active_pgids.lock().map(|g| g.len()).unwrap_or(0)
    }

    pub fn assert_dispatch_allowed(&self, expected_epoch: u64) -> Result<(), EStopDenied> {
        let latch = self.latch.load(Ordering::SeqCst);
        let epoch = latch >> 1;
        if latch & ENGAGED_BIT != 0 {
            return Err(EStopDenied::EstopEngaged {
                current_epoch: epoch,
            });
        }
        if expected_epoch != epoch {
            return Err(EStopDenied::StaleEpoch {
                expected: epoch,
                got: expected_epoch,
            });
        }
        Ok(())
    }

    pub fn trigger_estop(&self, reason: impl Into<String>) -> EStopReceipt {
        // CONCURRENCY: out-of-band atomic latch and direct signal fanout never touch SQLite locks.
        let started = Instant::now();
        let mut seen = self.latch.load(Ordering::SeqCst);
        let new_epoch = loop {
            let next = (seen >> 1) + 1;
            match self.latch.compare_exchange_weak(
                seen,
                next << 1 | ENGAGED_BIT,
                Ordering::SeqCst,
                Ordering::SeqCst,
            ) {
                Ok(_) => break next,
                Err(now) => seen = now,
            }
        };

        let pgids: Vec<u32> = match self.active_pgids.lock() {
            Ok(mut guard) => std::mem::take(&mut *guard),
            Err(poisoned) => std::mem::take(&mut *poisoned.into_inner()),
        };
        for &pgid in &pgids {
            kill_process_group_immediate(pgid);
        }

        let hooks_invoked = match self.release_hooks.lock() {
            Ok(guard) => {
                for hook in guard.iter() {
                    hook();
                }
                guard.len()
            }
            Err(poisoned) => {
                let guard = poisoned.into_inner();
                for hook in guard.iter() {
                    hook();
                }
                guard.len()
            }
        };

        EStopReceipt {
            epoch: new_epoch,
            latency_us: started.elapsed().as_micros() as u64,
            hooks_invoked,
            pgids_signaled: pgids.len(),
            reason: reason.into(),
        }
    }

    pub fn issue_reset_code(&self) -> Result<String, EStopDenied> {
        let latch = self.latch.load(Ordering::SeqCst);
        if latch & ENGAGED_BIT == 0 {
            return Err(EStopDenied::NotEngaged);
        }
        let code = generate_owner_token_hex().map_err(|_| EStopDenied::RandomUnavailable)?;
        let mut pending = self.pending_resets();
        if pending.len() >= MAX_PENDING_RESETS {
            pending.remove(0);
        }
        pending.push(PendingReset {
            code: code.clone(),
            epoch: latch >> 1,
            issued: Instant::now(),
        });
        Ok(code)
    }

    pub fn human_reset(&self, code: &str) -> Result<u64, EStopDenied> {
        self.human_reset_at(code, Instant::now())
    }

    // Security invariant: a code releases only the stop it was issued for, once, and only for a minute.
    pub fn human_reset_at(&self, code: &str, now: Instant) -> Result<u64, EStopDenied> {
        let ticket = {
            let mut pending = self.pending_resets();
            let at = pending
                .iter()
                .position(|p| p.code == code)
                .ok_or(EStopDenied::HumanConfirmationRequired)?;
            pending.remove(at)
        };
        if now.saturating_duration_since(ticket.issued) > RESET_CODE_TTL {
            return Err(EStopDenied::ResetCodeExpired);
        }
        let next = self.release_epoch(ticket.epoch)?;
        self.pending_resets().clear();
        Ok(next)
    }

    pub fn release_epoch(&self, epoch: u64) -> Result<u64, EStopDenied> {
        let next = epoch + 1;
        match self.latch.compare_exchange(
            epoch << 1 | ENGAGED_BIT,
            next << 1,
            Ordering::SeqCst,
            Ordering::SeqCst,
        ) {
            Ok(_) => Ok(next),
            Err(now) if now & ENGAGED_BIT == 0 => Err(EStopDenied::NotEngaged),
            Err(now) => Err(EStopDenied::StaleEpoch {
                expected: now >> 1,
                got: epoch,
            }),
        }
    }

    fn pending_resets(&self) -> std::sync::MutexGuard<'_, Vec<PendingReset>> {
        self.pending_resets
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}
