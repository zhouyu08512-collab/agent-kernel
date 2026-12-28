use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::time::{Duration, Instant};
use studio_gateway::turn_stop::TurnStop;

const END_DEADLINE: Duration = Duration::from_millis(900);

#[derive(Debug)]
struct ChatTurn {
    discarded: Arc<AtomicBool>,
    stop: Weak<TurnStop>,
}

#[derive(Debug, Default)]
pub(crate) struct ChatTurns(Mutex<Vec<ChatTurn>>);

impl ChatTurns {
    pub(crate) fn begin(&self, discarded: &Arc<AtomicBool>) -> Arc<TurnStop> {
        let stop = Arc::default();
        let mut turns = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        turns.retain(|t| t.stop.strong_count() > 0);
        turns.push(ChatTurn {
            discarded: Arc::clone(discarded),
            stop: Arc::downgrade(&stop),
        });
        stop
    }

    // RATIONALE: read-only count for the quit check: a reply is in progress while its stop handle is still held and it was not discarded.
    pub(crate) fn live_count(&self) -> usize {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .filter(|t| t.stop.strong_count() > 0 && !t.discarded.load(Ordering::SeqCst))
            .count()
    }

    // RATIONALE: every discarded turn is ended, not just the newest, because one that did not end in time may still hold its program.
    pub(crate) fn stop_discarded(&self) -> Vec<Arc<TurnStop>> {
        let stops: Vec<Arc<TurnStop>> = self
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .filter(|t| t.discarded.load(Ordering::SeqCst))
            .filter_map(|t| t.stop.upgrade())
            .collect();
        for stop in &stops {
            stop.stop();
        }
        stops
    }
}

pub(crate) async fn all_ended(stops: Vec<Arc<TurnStop>>) -> bool {
    tokio::task::spawn_blocking(move || {
        let deadline = Instant::now() + END_DEADLINE;
        stops
            .iter()
            .all(|s| s.wait_settled(deadline.saturating_duration_since(Instant::now())))
    })
    .await
    .unwrap_or(false)
}
