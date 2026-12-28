use studio_glacier::action_intent_wal::ActionIntentWal;
use studio_seams::{
    ActionId, ActionIntent, ActionState, CapabilityGrant, IntentTransitionError, LeaseEpoch,
    TargetIdentity, TaskId,
};

fn sample_intent(id: &str, epoch: u64, expires_at_ms: u64) -> ActionIntent {
    ActionIntent {
        action_id: ActionId::try_new(id).unwrap(),
        task_id: TaskId::try_new("task-1").unwrap(),
        intent_revision: 1,
        lease_epoch: LeaseEpoch(epoch),
        target: TargetIdentity {
            pid: 4242,
            process_start_time_us: 1_700_000_000,
            window_id: 99,
            bundle_id: "com.apple.calculator".to_string(),
        },
        permission: CapabilityGrant::DriveRealInput,
        expires_at_ms,
        payload_sha256: "a".repeat(64),
    }
}

#[test]
fn contract_action_intent_wal_positive_happy_path_reaches_verified() {
    let mut wal = ActionIntentWal::new(LeaseEpoch(1));
    let intent = sample_intent("act-001", 1, 10_000);
    let id = intent.action_id.clone();

    wal.propose(intent).unwrap();
    wal.authorize(&id).unwrap();
    wal.prepare(&id).unwrap();
    wal.begin_dispatching(&id, 5_000).unwrap();
    wal.mark_dispatched(&id).unwrap();
    wal.mark_verified(&id).unwrap();
    assert_eq!(wal.record(&id).unwrap().state, ActionState::Verified);
}

#[test]
fn contract_action_intent_wal_negative_blocks_replay_and_recovers_crash_to_unknown() {
    let mut wal = ActionIntentWal::new(LeaseEpoch(1));
    let verified = sample_intent("act-verified", 1, 10_000);
    let vid = verified.action_id.clone();
    wal.propose(verified).unwrap();
    wal.authorize(&vid).unwrap();
    wal.prepare(&vid).unwrap();
    wal.begin_dispatching(&vid, 5_000).unwrap();
    wal.mark_dispatched(&vid).unwrap();
    wal.mark_verified(&vid).unwrap();
    assert_eq!(
        wal.begin_dispatching(&vid, 5_100),
        Err(IntentTransitionError::AutoReplayForbidden(
            ActionState::Verified
        ))
    );

    let intent = sample_intent("act-crash", 1, 10_000);
    let id = intent.action_id.clone();
    wal.propose(intent).unwrap();
    wal.authorize(&id).unwrap();
    wal.prepare(&id).unwrap();
    wal.begin_dispatching(&id, 5_000).unwrap();

    let recovered = wal.recover_after_crash();
    assert_eq!(recovered, vec![id.clone()]);
    assert_eq!(wal.record(&id).unwrap().state, ActionState::Unknown);
    assert_eq!(
        wal.begin_dispatching(&id, 5_100),
        Err(IntentTransitionError::AutoReplayForbidden(
            ActionState::Unknown
        ))
    );

    wal.mark_unresolved_for_human(&id, "target_app_closed_after_crash")
        .unwrap();
    assert_eq!(wal.record(&id).unwrap().state, ActionState::Unresolved);
    assert_eq!(
        wal.begin_dispatching(&id, 5_200),
        Err(IntentTransitionError::AutoReplayForbidden(
            ActionState::Unresolved
        ))
    );
}

#[test]
fn contract_action_intent_wal_negative_rejects_stale_lease_expired_intent_and_estop() {
    let mut wal = ActionIntentWal::new(LeaseEpoch(1));
    let stale = sample_intent("act-stale", 1, 10_000);
    let stale_id = stale.action_id.clone();
    wal.propose(stale).unwrap();
    wal.authorize(&stale_id).unwrap();
    wal.prepare(&stale_id).unwrap();
    wal.advance_epoch();
    assert_eq!(
        wal.begin_dispatching(&stale_id, 5_000),
        Err(IntentTransitionError::StaleLeaseEpoch {
            expected: LeaseEpoch(2),
            got: LeaseEpoch(1)
        })
    );
    assert_eq!(wal.record(&stale_id).unwrap().state, ActionState::Failed);

    let expired = sample_intent("act-exp", 2, 1_000);
    let exp_id = expired.action_id.clone();
    wal.propose(expired).unwrap();
    wal.authorize(&exp_id).unwrap();
    wal.prepare(&exp_id).unwrap();
    assert_eq!(
        wal.begin_dispatching(&exp_id, 2_000),
        Err(IntentTransitionError::IntentExpired {
            now_ms: 2_000,
            expires_at_ms: 1_000
        })
    );

    let stopped = sample_intent("act-estop", 2, 10_000);
    let stop_id = stopped.action_id.clone();
    wal.propose(stopped).unwrap();
    wal.authorize(&stop_id).unwrap();
    wal.prepare(&stop_id).unwrap();
    wal.engage_estop();
    assert!(wal.begin_dispatching(&stop_id, 5_000).is_err());
    assert_eq!(wal.record(&stop_id).unwrap().state, ActionState::Failed);
}
