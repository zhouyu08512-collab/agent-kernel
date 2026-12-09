use std::sync::Arc;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use tokio::sync::{broadcast, RwLock};

use crate::domain::SourcedClaim;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum FactEvent {
    DiscoveryPublished {
        subtask_id: String,
        claim: SourcedClaim,
        timestamp: DateTime<Utc>,
    },
    HypothesisFalsified {
        hypothesis_id: String,
        subtask_id: String,
        evidence_summary: String,
        timestamp: DateTime<Utc>,
    },
    AmbiguityFound {
        subtask_id: String,
        question: String,
        option_a: String,
        option_b: String,
        affected_subtasks: Vec<String>,
        timestamp: DateTime<Utc>,
    },
    ContractUpdated {
        spec_rev: i64,
        contract_summary: String,
        timestamp: DateTime<Utc>,
    },
    RaceWinnerFound {
        race_group: String,
        winner_subtask_id: String,
        candidate_sha: String,
        timestamp: DateTime<Utc>,
    },
    VerificationFeedback {
        subtask_id: String,
        oracle_id: String,
        failure_summary: String,
        timestamp: DateTime<Utc>,
    },
}

/// Real-time event bus driving immediate branch pruning, ambiguity suspension,
/// and cross-agent discovery sharing without waiting for slow workers to finish.
#[derive(Clone)]
pub struct FactBus {
    tx: broadcast::Sender<FactEvent>,
    history: Arc<RwLock<Vec<FactEvent>>>,
}

impl Default for FactBus {
    fn default() -> Self {
        Self::new(256)
    }
}

impl FactBus {
    pub fn new(capacity: usize) -> Self {
        let (tx, _) = broadcast::channel(capacity);
        Self {
            tx,
            history: Arc::new(RwLock::new(Vec::new())),
        }
    }

    pub async fn publish(&self, event: FactEvent) {
        self.history.write().await.push(event.clone());
        let _ = self.tx.send(event);
    }

    pub fn subscribe(&self) -> broadcast::Receiver<FactEvent> {
        self.tx.subscribe()
    }

    pub async fn history(&self) -> Vec<FactEvent> {
        self.history.read().await.clone()
    }
}
