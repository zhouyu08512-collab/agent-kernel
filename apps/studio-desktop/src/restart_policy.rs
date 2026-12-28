use std::time::{Duration, Instant};

pub const WINDOW: Duration = Duration::from_secs(300);
pub const DELAYS: [Duration; 3] = [
    Duration::from_secs(1),
    Duration::from_secs(3),
    Duration::from_secs(8),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    RestartAfter(Duration),
    GiveUp,
}

#[derive(Debug, Clone, Default)]
pub struct RestartPolicy {
    restarts: Vec<Instant>,
}

impl RestartPolicy {
    // RATIONALE: at most three automatic restarts inside any 300 s window, backing off 1 s / 3 s / 8 s; a fourth crash in the window hands control to the human.
    pub fn on_crash(&mut self, now: Instant) -> Decision {
        self.restarts
            .retain(|t| now.saturating_duration_since(*t) < WINDOW);
        match DELAYS.get(self.restarts.len()) {
            Some(d) => {
                self.restarts.push(now);
                Decision::RestartAfter(*d)
            }
            None => Decision::GiveUp,
        }
    }

    // RATIONALE: a manual retry is a fresh human decision, so the automatic budget starts over.
    pub fn reset(&mut self) {
        self.restarts.clear();
    }

    pub fn used(&self) -> usize {
        self.restarts.len()
    }
}
