use std::collections::BTreeMap;
use studio_seams::{ActionId, ActionIntent, ActionState, IntentTransitionError, LeaseEpoch};

pub fn is_in_flight_crash_state(state: ActionState) -> bool {
    matches!(state, ActionState::Dispatching | ActionState::Dispatched)
}

pub fn validate_begin_dispatching(
    current_state: ActionState,
    intent_epoch: LeaseEpoch,
    current_epoch: LeaseEpoch,
    expires_at_ms: u64,
    now_ms: u64,
    estop_engaged: bool,
) -> Result<(), IntentTransitionError> {
    match current_state {
        ActionState::Prepared => {}
        ActionState::Dispatching
        | ActionState::Dispatched
        | ActionState::Verified
        | ActionState::Unknown
        | ActionState::Unresolved => {
            return Err(IntentTransitionError::AutoReplayForbidden(current_state));
        }
        other => {
            return Err(IntentTransitionError::InvalidTransition {
                from: other,
                to: ActionState::Dispatching,
            });
        }
    }
    if estop_engaged {
        return Err(IntentTransitionError::InvalidTransition {
            from: ActionState::Prepared,
            to: ActionState::Dispatching,
        });
    }
    if intent_epoch != current_epoch {
        return Err(IntentTransitionError::StaleLeaseEpoch {
            expected: current_epoch,
            got: intent_epoch,
        });
    }
    if now_ms > expires_at_ms {
        return Err(IntentTransitionError::IntentExpired {
            now_ms,
            expires_at_ms,
        });
    }
    Ok(())
}

pub fn validate_mark_verified(current_state: ActionState) -> Result<(), IntentTransitionError> {
    match current_state {
        ActionState::Dispatched | ActionState::Unknown => Ok(()),
        other => Err(IntentTransitionError::InvalidTransition {
            from: other,
            to: ActionState::Verified,
        }),
    }
}

pub fn validate_mark_failed(current_state: ActionState) -> Result<(), IntentTransitionError> {
    match current_state {
        ActionState::Dispatching | ActionState::Dispatched | ActionState::Unknown => Ok(()),
        other => Err(IntentTransitionError::InvalidTransition {
            from: other,
            to: ActionState::Failed,
        }),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IntentRecord {
    pub intent: ActionIntent,
    pub state: ActionState,
    pub note: Option<String>,
}

#[derive(Debug)]
pub struct ActionIntentWal {
    current_epoch: LeaseEpoch,
    estop_engaged: bool,
    records: BTreeMap<String, IntentRecord>,
}

impl ActionIntentWal {
    pub fn new(initial_epoch: LeaseEpoch) -> Self {
        Self {
            current_epoch: initial_epoch,
            estop_engaged: false,
            records: BTreeMap::new(),
        }
    }

    pub fn current_epoch(&self) -> LeaseEpoch {
        self.current_epoch
    }

    pub fn advance_epoch(&mut self) -> LeaseEpoch {
        self.current_epoch = LeaseEpoch(self.current_epoch.0.saturating_add(1));
        self.current_epoch
    }

    pub fn engage_estop(&mut self) {
        self.estop_engaged = true;
    }

    pub fn record(&self, id: &ActionId) -> Option<&IntentRecord> {
        self.records.get(id.as_str())
    }

    pub fn set_current_epoch(&mut self, epoch: LeaseEpoch) {
        self.current_epoch = epoch;
    }

    pub fn upsert_persisted_record(&mut self, record: IntentRecord) {
        self.records
            .insert(record.intent.action_id.as_str().to_string(), record);
    }

    pub fn unresolved_records(&self) -> Vec<IntentRecord> {
        self.records
            .values()
            .filter(|r| matches!(r.state, ActionState::Unknown | ActionState::Unresolved))
            .cloned()
            .collect()
    }

    pub fn propose(&mut self, intent: ActionIntent) -> Result<(), IntentTransitionError> {
        let key = intent.action_id.as_str().to_string();
        if let Some(existing) = self.records.get(&key) {
            if existing.intent.payload_sha256 != intent.payload_sha256 {
                return Err(IntentTransitionError::ConflictingPayloadDigest);
            }
            return Err(IntentTransitionError::AutoReplayForbidden(existing.state));
        }
        self.records.insert(
            key,
            IntentRecord {
                intent,
                state: ActionState::Proposed,
                note: None,
            },
        );
        Ok(())
    }

    pub fn authorize(&mut self, id: &ActionId) -> Result<(), IntentTransitionError> {
        self.transition(id, ActionState::Proposed, ActionState::Authorized, None)
    }

    pub fn prepare(&mut self, id: &ActionId) -> Result<(), IntentTransitionError> {
        self.transition(id, ActionState::Authorized, ActionState::Prepared, None)
    }

    pub fn begin_dispatching(
        &mut self,
        id: &ActionId,
        now_ms: u64,
    ) -> Result<(), IntentTransitionError> {
        let rec = self
            .records
            .get_mut(id.as_str())
            .ok_or(IntentTransitionError::UnknownActionId)?;

        if let Err(err) = validate_begin_dispatching(
            rec.state,
            rec.intent.lease_epoch,
            self.current_epoch,
            rec.intent.expires_at_ms,
            now_ms,
            self.estop_engaged,
        ) {
            match err {
                IntentTransitionError::StaleLeaseEpoch { .. } => {
                    rec.state = ActionState::Failed;
                    rec.note = Some("aborted_before_dispatch_stale_lease".to_string());
                }
                IntentTransitionError::IntentExpired { .. } => {
                    rec.state = ActionState::Failed;
                    rec.note = Some("aborted_before_dispatch_expired".to_string());
                }
                IntentTransitionError::InvalidTransition {
                    from: ActionState::Prepared,
                    to: ActionState::Dispatching,
                } if self.estop_engaged => {
                    rec.state = ActionState::Failed;
                    rec.note = Some("aborted_before_dispatch_estop".to_string());
                }
                _ => {}
            }
            return Err(err);
        }

        // CRASH-RECOVERY: state is persisted to Dispatching BEFORE physical side-effect execution.
        rec.state = ActionState::Dispatching;
        Ok(())
    }

    pub fn mark_dispatched(&mut self, id: &ActionId) -> Result<(), IntentTransitionError> {
        self.transition(id, ActionState::Dispatching, ActionState::Dispatched, None)
    }

    pub fn mark_verified(&mut self, id: &ActionId) -> Result<(), IntentTransitionError> {
        let rec = self
            .records
            .get_mut(id.as_str())
            .ok_or(IntentTransitionError::UnknownActionId)?;
        validate_mark_verified(rec.state)?;
        rec.state = ActionState::Verified;
        Ok(())
    }

    pub fn mark_failed(
        &mut self,
        id: &ActionId,
        reason: impl Into<String>,
    ) -> Result<(), IntentTransitionError> {
        let rec = self
            .records
            .get_mut(id.as_str())
            .ok_or(IntentTransitionError::UnknownActionId)?;
        validate_mark_failed(rec.state)?;
        rec.state = ActionState::Failed;
        rec.note = Some(reason.into());
        Ok(())
    }

    pub fn mark_unresolved_for_human(
        &mut self,
        id: &ActionId,
        reason: impl Into<String>,
    ) -> Result<(), IntentTransitionError> {
        self.transition(
            id,
            ActionState::Unknown,
            ActionState::Unresolved,
            Some(reason.into()),
        )
    }

    pub fn recover_after_crash(&mut self) -> Vec<ActionId> {
        let mut recovered = Vec::new();
        for rec in self.records.values_mut() {
            if is_in_flight_crash_state(rec.state) {
                rec.state = ActionState::Unknown;
                rec.note = Some("recovered_in_flight_zero_auto_replay".to_string());
                recovered.push(rec.intent.action_id.clone());
            }
        }
        recovered
    }

    fn transition(
        &mut self,
        id: &ActionId,
        expected_from: ActionState,
        to: ActionState,
        note: Option<String>,
    ) -> Result<(), IntentTransitionError> {
        let rec = self
            .records
            .get_mut(id.as_str())
            .ok_or(IntentTransitionError::UnknownActionId)?;
        if rec.state != expected_from {
            return Err(IntentTransitionError::InvalidTransition {
                from: rec.state,
                to,
            });
        }
        rec.state = to;
        if note.is_some() {
            rec.note = note;
        }
        Ok(())
    }
}
