use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PendingState {
    AwaitingChoice,
    Consumed,
    Cancelled,
    Expired,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingActionRecord {
    pub pending_id: String,
    pub project_id: String,
    pub thread_id: String,
    pub summary: String,
    pub allowed_choices: Vec<String>,
    pub expires_at_ms: u64,
    pub state: PendingState,
    pub chosen_option: Option<String>,
    pub dispatch_count: u32,
    #[serde(default)]
    pub binding: Option<PendingBinding>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingBinding {
    pub project_id: String,
    pub thread_id: String,
    pub client_window_id: String,
    pub intent_digest: String,
    pub target: String,
    pub estop_epoch: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PendingActionError {
    NotFound,
    DuplicateId,
    ScopeMismatch,
    AmbiguousResponseNotAllowed,
    InvalidChoice,
    AlreadyConsumed,
    Cancelled,
    Expired,
    WindowMismatch,
    IntentMismatch,
    StaleEstopEpoch,
}

pub const PENDING_TTL_MS: u64 = 60_000;

const AMBIGUOUS_REPLIES: &[&str] = &[
    "嗯", "好的", "好", "继续", "行", "可以", "ok", "yes", "yep", "sure", "continue",
];

#[derive(Debug, Default)]
pub struct PendingActionLedger {
    records: BTreeMap<String, PendingActionRecord>,
}

impl PendingActionLedger {
    pub fn register(
        &mut self,
        pending_id: impl Into<String>,
        project_id: impl Into<String>,
        thread_id: impl Into<String>,
        summary: impl Into<String>,
        allowed_choices: Vec<String>,
        expires_at_ms: u64,
    ) -> Result<(), PendingActionError> {
        let id = pending_id.into();
        if self.records.contains_key(&id) {
            return Err(PendingActionError::DuplicateId);
        }
        if allowed_choices.is_empty() {
            return Err(PendingActionError::InvalidChoice);
        }
        self.records.insert(
            id.clone(),
            PendingActionRecord {
                pending_id: id,
                project_id: project_id.into(),
                thread_id: thread_id.into(),
                summary: summary.into(),
                allowed_choices,
                expires_at_ms,
                state: PendingState::AwaitingChoice,
                chosen_option: None,
                dispatch_count: 0,
                binding: None,
            },
        );
        Ok(())
    }

    pub fn register_bound(
        &mut self,
        pending_id: &str,
        binding: PendingBinding,
        summary: &str,
        allowed_choices: Vec<String>,
        now_ms: u64,
    ) -> Result<u64, PendingActionError> {
        let expires_at_ms = now_ms.saturating_add(PENDING_TTL_MS);
        self.register(
            pending_id,
            binding.project_id.clone(),
            binding.thread_id.clone(),
            summary,
            allowed_choices,
            expires_at_ms,
        )?;
        if let Some(rec) = self.records.get_mut(pending_id) {
            rec.binding = Some(binding);
        }
        Ok(expires_at_ms)
    }

    pub fn confirm_bound(
        &mut self,
        pending_id: &str,
        presented: &PendingBinding,
        explicit_choice: &str,
        now_ms: u64,
    ) -> Result<PendingActionRecord, PendingActionError> {
        let rec = self
            .records
            .get_mut(pending_id)
            .ok_or(PendingActionError::NotFound)?;
        let Some(bound) = rec.binding.take() else {
            return Err(PendingActionError::ScopeMismatch);
        };
        let checked = check_binding(&bound, presented);
        if checked == Err(PendingActionError::StaleEstopEpoch)
            && rec.state == PendingState::AwaitingChoice
        {
            rec.state = PendingState::Cancelled;
        }
        let result = checked.and_then(|()| {
            self.confirm_once(
                pending_id,
                &presented.project_id,
                &presented.thread_id,
                explicit_choice,
                now_ms,
            )
        });
        if let Some(rec) = self.records.get_mut(pending_id) {
            rec.binding = Some(bound.clone());
        }
        result.map(|mut rec| {
            rec.binding = Some(bound);
            rec
        })
    }

    pub fn prune_expired(&mut self, now_ms: u64) {
        self.records.retain(|_, rec| {
            rec.expires_at_ms
                .saturating_add(PENDING_TTL_MS)
                .saturating_add(1)
                > now_ms
        });
    }

    pub fn cancel(
        &mut self,
        pending_id: &str,
        project_id: &str,
        thread_id: &str,
    ) -> Result<(), PendingActionError> {
        let rec = self
            .records
            .get_mut(pending_id)
            .ok_or(PendingActionError::NotFound)?;
        if rec.project_id != project_id || rec.thread_id != thread_id {
            return Err(PendingActionError::ScopeMismatch);
        }
        if rec.state == PendingState::Consumed {
            return Err(PendingActionError::AlreadyConsumed);
        }
        rec.state = PendingState::Cancelled;
        Ok(())
    }

    pub fn confirm_once(
        &mut self,
        pending_id: &str,
        project_id: &str,
        thread_id: &str,
        explicit_choice: &str,
        now_ms: u64,
    ) -> Result<PendingActionRecord, PendingActionError> {
        let rec = self
            .records
            .get_mut(pending_id)
            .ok_or(PendingActionError::NotFound)?;
        if rec.project_id != project_id || rec.thread_id != thread_id || rec.binding.is_some() {
            return Err(PendingActionError::ScopeMismatch);
        }
        match rec.state {
            PendingState::Consumed => return Err(PendingActionError::AlreadyConsumed),
            PendingState::Cancelled => return Err(PendingActionError::Cancelled),
            PendingState::Expired => return Err(PendingActionError::Expired),
            PendingState::AwaitingChoice => {}
        }
        if now_ms > rec.expires_at_ms {
            rec.state = PendingState::Expired;
            return Err(PendingActionError::Expired);
        }

        let trimmed = explicit_choice.trim();
        let lower = trimmed.to_ascii_lowercase();
        if trimmed.is_empty()
            || AMBIGUOUS_REPLIES
                .iter()
                .any(|amb| *amb == trimmed || *amb == lower)
        {
            return Err(PendingActionError::AmbiguousResponseNotAllowed);
        }

        if !rec.allowed_choices.iter().any(|c| c == trimmed) {
            return Err(PendingActionError::InvalidChoice);
        }

        rec.state = PendingState::Consumed;
        rec.chosen_option = Some(trimmed.to_string());
        rec.dispatch_count = rec.dispatch_count.saturating_add(1);
        Ok(rec.clone())
    }

    pub fn get(&self, pending_id: &str) -> Option<&PendingActionRecord> {
        self.records.get(pending_id)
    }
}

fn check_binding(
    bound: &PendingBinding,
    presented: &PendingBinding,
) -> Result<(), PendingActionError> {
    if bound.project_id != presented.project_id || bound.thread_id != presented.thread_id {
        return Err(PendingActionError::ScopeMismatch);
    }
    if bound.client_window_id != presented.client_window_id {
        return Err(PendingActionError::WindowMismatch);
    }
    if bound.intent_digest != presented.intent_digest || bound.target != presented.target {
        return Err(PendingActionError::IntentMismatch);
    }
    if bound.estop_epoch != presented.estop_epoch {
        return Err(PendingActionError::StaleEstopEpoch);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn binding() -> PendingBinding {
        PendingBinding {
            project_id: "p".into(),
            thread_id: "t".into(),
            client_window_id: "w".into(),
            intent_digest: "d".into(),
            target: "com.apple.calculator".into(),
            estop_epoch: 1,
        }
    }

    fn ledger() -> PendingActionLedger {
        let mut ledger = PendingActionLedger::default();
        ledger
            .register_bound("a", binding(), "算 1+1", vec!["确认执行".into()], 1_000)
            .unwrap();
        ledger
    }

    #[test]
    fn contract_pending_action_positive_bound_choice_runs_once_within_sixty_seconds() {
        let mut ledger = ledger();
        let rec = ledger
            .confirm_bound("a", &binding(), "确认执行", 1_000 + PENDING_TTL_MS)
            .unwrap();
        assert_eq!((rec.dispatch_count, rec.binding), (1, Some(binding())));
        assert_eq!(
            ledger.confirm_bound("a", &binding(), "确认执行", 1_001),
            Err(PendingActionError::AlreadyConsumed)
        );
    }

    #[test]
    fn contract_pending_action_negative_any_changed_binding_never_dispatches() {
        type Change = fn(&mut PendingBinding);
        let changes: [(Change, PendingActionError); 6] = [
            (
                |b| b.project_id = "x".into(),
                PendingActionError::ScopeMismatch,
            ),
            (
                |b| b.thread_id = "x".into(),
                PendingActionError::ScopeMismatch,
            ),
            (
                |b| b.client_window_id = "x".into(),
                PendingActionError::WindowMismatch,
            ),
            (
                |b| b.intent_digest = "x".into(),
                PendingActionError::IntentMismatch,
            ),
            (
                |b| b.target = "x.y".into(),
                PendingActionError::IntentMismatch,
            ),
            (|b| b.estop_epoch = 2, PendingActionError::StaleEstopEpoch),
        ];
        for (change, want) in changes {
            let mut ledger = ledger();
            let mut presented = binding();
            change(&mut presented);
            assert_eq!(
                ledger.confirm_bound("a", &presented, "确认执行", 1_001),
                Err(want.clone())
            );
            assert_eq!(ledger.get("a").unwrap().dispatch_count, 0);
            let again = ledger.confirm_bound("a", &binding(), "确认执行", 1_001);
            assert_eq!(again.is_err(), want == PendingActionError::StaleEstopEpoch);
        }
        let mut ledger = ledger();
        for vague in ["嗯", "好的", "继续", "OK", "", "确认"] {
            assert!(ledger.confirm_bound("a", &binding(), vague, 1_001).is_err());
        }
        assert_eq!(
            ledger.confirm_once("a", "p", "t", "确认执行", 1_001),
            Err(PendingActionError::ScopeMismatch)
        );
        assert_eq!(
            ledger.confirm_bound("a", &binding(), "确认执行", 1_001 + PENDING_TTL_MS),
            Err(PendingActionError::Expired)
        );
        ledger.prune_expired(1_002 + 2 * PENDING_TTL_MS);
        assert!(ledger.get("a").is_none());
    }
}
