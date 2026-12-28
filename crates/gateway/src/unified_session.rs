use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, VecDeque};
use studio_seams::{TurnChannel, TurnReceipt};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionMessage {
    pub seq: u64,
    pub project_id: String,
    pub thread_id: String,
    pub request_id: String,
    pub channel: TurnChannel,
    pub speaker: String,
    pub text: String,
    pub receipt: Option<TurnReceipt>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionControlError {
    ProjectMismatch { expected: String, got: String },
    ThreadMismatch { expected: String, got: String },
    StaleTurnEpoch { expected: u64, got: u64 },
    UnknownRequest(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CancelOutcome {
    Stopping,
    Cancelled,
    StopUnknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum SteerOutcome {
    Steered { new_turn_epoch: u64 },
    Refused { reason: String },
    Indeterminate { reason: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadonlyTurnInput {
    pub project_id: String,
    pub thread_id: String,
    pub request_id: String,
    pub turn_epoch: u64,
    pub channel: TurnChannel,
    pub speaker: String,
    pub text: String,
    pub receipt: Option<TurnReceipt>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveProjectionState {
    pub active_project_id: String,
    pub active_thread_id: String,
    pub active_turn_epoch: u64,
    pub active_request_id: Option<String>,
    pub playback_active: bool,
    pub queued_requests: VecDeque<String>,
    pub wal_writes_for_readonly_turns: u64,
}

#[derive(Debug)]
pub struct UnifiedSessionProjection {
    session_id: String,
    state: ActiveProjectionState,
    next_seq: u64,
    messages: Vec<SessionMessage>,
    cancelled_requests: BTreeMap<String, bool>,
}

impl UnifiedSessionProjection {
    pub fn new(
        session_id: impl Into<String>,
        project_id: impl Into<String>,
        thread_id: impl Into<String>,
    ) -> Self {
        Self {
            session_id: session_id.into(),
            state: ActiveProjectionState {
                active_project_id: project_id.into(),
                active_thread_id: thread_id.into(),
                active_turn_epoch: 1,
                active_request_id: None,
                playback_active: false,
                queued_requests: VecDeque::new(),
                wal_writes_for_readonly_turns: 0,
            },
            next_seq: 1,
            messages: Vec::new(),
            cancelled_requests: BTreeMap::new(),
        }
    }

    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    pub fn state(&self) -> &ActiveProjectionState {
        &self.state
    }

    pub fn messages(&self) -> &[SessionMessage] {
        &self.messages
    }

    pub fn is_busy(&self) -> bool {
        self.state.active_request_id.is_some()
    }

    pub fn hydrate_from_persisted(
        &mut self,
        project_id: impl Into<String>,
        thread_id: impl Into<String>,
        msgs: Vec<SessionMessage>,
        queued_ids: Vec<String>,
    ) {
        self.state.active_project_id = project_id.into();
        self.state.active_thread_id = thread_id.into();
        self.state.active_turn_epoch = self.state.active_turn_epoch.saturating_add(1);
        self.state.active_request_id = None;
        self.state.playback_active = false;
        self.state.queued_requests = queued_ids.into_iter().collect();
        let max_seq = msgs.iter().map(|m| m.seq).max().unwrap_or(0);
        self.next_seq = max_seq.saturating_add(1);
        self.messages = msgs;
    }

    pub fn begin_active_turn(
        &mut self,
        project_id: &str,
        thread_id: &str,
        request_id: &str,
        expected_epoch: Option<u64>,
        channel: TurnChannel,
    ) -> Result<u64, SessionControlError> {
        let epoch_to_check = expected_epoch.unwrap_or(self.state.active_turn_epoch);
        self.validate_binding(project_id, thread_id, epoch_to_check)?;
        if self.cancelled_requests.contains_key(request_id) {
            return Err(SessionControlError::StaleTurnEpoch {
                expected: self.state.active_turn_epoch,
                got: epoch_to_check,
            });
        }
        self.state.active_request_id = Some(request_id.to_string());
        if channel == TurnChannel::VoiceCall {
            self.state.playback_active = true;
        }
        Ok(self.state.active_turn_epoch)
    }

    pub fn complete_active_turn(
        &mut self,
        project_id: &str,
        thread_id: &str,
        request_id: &str,
        bound_epoch: u64,
        msg: SessionMessage,
    ) -> Result<SessionMessage, SessionControlError> {
        self.validate_binding(project_id, thread_id, bound_epoch)?;
        if self.cancelled_requests.contains_key(request_id)
            || self.state.active_request_id.as_deref() != Some(request_id)
        {
            return Err(SessionControlError::StaleTurnEpoch {
                expected: self.state.active_turn_epoch,
                got: bound_epoch,
            });
        }
        self.state.active_request_id = None;
        self.state.playback_active = false;
        self.next_seq = self.next_seq.max(msg.seq.saturating_add(1));
        self.messages.push(msg.clone());
        Ok(msg)
    }

    pub fn cancel_active_or_queued(
        &mut self,
        project_id: &str,
        thread_id: &str,
        request_id: Option<&str>,
        clean_interrupt: Option<bool>,
    ) -> CancelOutcome {
        if project_id != self.state.active_project_id || thread_id != self.state.active_thread_id {
            return CancelOutcome::StopUnknown;
        }
        if let Some(active_id) = self.state.active_request_id.clone() {
            if request_id.is_none() || request_id == Some(active_id.as_str()) {
                self.cancelled_requests.insert(active_id, true);
                self.state.playback_active = false;
                self.state.active_request_id = None;
                self.state.active_turn_epoch = self.state.active_turn_epoch.saturating_add(1);
                return if clean_interrupt == Some(false) {
                    CancelOutcome::StopUnknown
                } else {
                    CancelOutcome::Cancelled
                };
            }
        }
        if let Some(rid) = request_id {
            let prev = self.state.queued_requests.len();
            self.state.queued_requests.retain(|id| id != rid);
            if self.state.queued_requests.len() < prev {
                self.cancelled_requests.insert(rid.to_string(), true);
                return CancelOutcome::Cancelled;
            }
        }
        CancelOutcome::StopUnknown
    }

    pub fn steer_turn(
        &mut self,
        project_id: &str,
        thread_id: &str,
        new_request_id: &str,
        estop_engaged: bool,
    ) -> SteerOutcome {
        if estop_engaged {
            return SteerOutcome::Refused {
                reason: "estop_engaged".to_string(),
            };
        }
        if project_id != self.state.active_project_id || thread_id != self.state.active_thread_id {
            return SteerOutcome::Refused {
                reason: "scope_mismatch".to_string(),
            };
        }
        let Some(active_id) = self.state.active_request_id.clone() else {
            return SteerOutcome::Indeterminate {
                reason: "no_active_turn_to_steer".to_string(),
            };
        };
        match self.steer_active_request(&active_id, new_request_id) {
            Ok(new_turn_epoch) => SteerOutcome::Steered { new_turn_epoch },
            Err(err) => SteerOutcome::Indeterminate {
                reason: format!("{err:?}"),
            },
        }
    }

    pub fn switch_scope(
        &mut self,
        project_id: impl Into<String>,
        thread_id: impl Into<String>,
    ) -> u64 {
        self.state.active_project_id = project_id.into();
        self.state.active_thread_id = thread_id.into();
        self.state.active_turn_epoch = self.state.active_turn_epoch.saturating_add(1);
        self.state.playback_active = false;
        self.state.active_request_id = None;
        self.state.active_turn_epoch
    }

    pub fn submit_readonly_turn(
        &mut self,
        input: ReadonlyTurnInput,
    ) -> Result<SessionMessage, SessionControlError> {
        self.validate_binding(&input.project_id, &input.thread_id, input.turn_epoch)?;
        if self.cancelled_requests.contains_key(&input.request_id) {
            return Err(SessionControlError::StaleTurnEpoch {
                expected: self.state.active_turn_epoch,
                got: input.turn_epoch,
            });
        }
        self.state.active_request_id = Some(input.request_id.clone());
        if input.channel == TurnChannel::VoiceCall {
            self.state.playback_active = true;
        }
        let msg = SessionMessage {
            seq: self.next_seq,
            project_id: input.project_id,
            thread_id: input.thread_id,
            request_id: input.request_id,
            channel: input.channel,
            speaker: input.speaker,
            text: input.text,
            receipt: input.receipt,
        };
        self.next_seq += 1;
        self.messages.push(msg.clone());
        Ok(msg)
    }

    pub fn stop_request(&mut self, request_id: &str) -> Result<(), SessionControlError> {
        self.cancelled_requests.insert(request_id.to_string(), true);
        if self.state.active_request_id.as_deref() == Some(request_id) {
            self.state.playback_active = false;
            self.state.active_request_id = None;
            self.state.active_turn_epoch = self.state.active_turn_epoch.saturating_add(1);
            return Ok(());
        }
        let prev_len = self.state.queued_requests.len();
        self.state.queued_requests.retain(|id| id != request_id);
        if self.state.queued_requests.len() < prev_len {
            return Ok(());
        }
        Err(SessionControlError::UnknownRequest(request_id.to_string()))
    }

    pub fn queue_request(&mut self, request_id: impl Into<String>) {
        self.state.queued_requests.push_back(request_id.into());
    }

    pub fn steer_active_request(
        &mut self,
        target_request_id: &str,
        new_request_id: impl Into<String>,
    ) -> Result<u64, SessionControlError> {
        if self.state.active_request_id.as_deref() != Some(target_request_id) {
            return Err(SessionControlError::UnknownRequest(
                target_request_id.to_string(),
            ));
        }
        self.cancelled_requests
            .insert(target_request_id.to_string(), true);
        self.state.playback_active = false;
        self.state.active_turn_epoch = self.state.active_turn_epoch.saturating_add(1);
        self.state.active_request_id = Some(new_request_id.into());
        Ok(self.state.active_turn_epoch)
    }

    fn validate_binding(
        &self,
        project_id: &str,
        thread_id: &str,
        turn_epoch: u64,
    ) -> Result<(), SessionControlError> {
        if project_id != self.state.active_project_id {
            return Err(SessionControlError::ProjectMismatch {
                expected: self.state.active_project_id.clone(),
                got: project_id.to_string(),
            });
        }
        if thread_id != self.state.active_thread_id {
            return Err(SessionControlError::ThreadMismatch {
                expected: self.state.active_thread_id.clone(),
                got: thread_id.to_string(),
            });
        }
        if turn_epoch != self.state.active_turn_epoch {
            return Err(SessionControlError::StaleTurnEpoch {
                expected: self.state.active_turn_epoch,
                got: turn_epoch,
            });
        }
        Ok(())
    }
}
