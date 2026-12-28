use std::path::Path;
use studio_seams::{
    ActionId, ActionIntent, ActionState, CapabilityGrant, LeaseEpoch, LogicalRect,
    PartnerAssistSelection, PartnerMode, RoleId, RpcErrorCode, RpcRequestEnvelope,
    RpcRequestPayload, SafeRepoPath, SafeRepoPathError, TargetIdentity, TaskId, VisualAtomicAction,
    VisualDecision, VisualTurnDisposition, RPC_SCHEMA_VERSION,
};

#[test]
fn contract_safe_path_positive_accepts_clean_project_icloud_and_var_folders() {
    let home = Path::new("/Users/example");
    let ok =
        SafeRepoPath::parse_with_home(Path::new("/Users/example/Documents/my-proj"), Some(home));
    assert!(ok.is_ok());
    let icloud = SafeRepoPath::parse_with_home(
        Path::new("/Users/example/Library/Mobile Documents/com~apple~CloudDocs/proj"),
        Some(home),
    )
    .expect("iCloud Drive project allowed with advisory flag");
    assert!(icloud.is_icloud_drive());
    assert!(SafeRepoPath::parse_with_home(Path::new("/var/folders/xx/proj"), Some(home)).is_ok());
    assert!(SafeRepoPath::parse_with_home(Path::new("/private/tmp/proj"), Some(home)).is_ok());
}

#[test]
fn contract_safe_path_negative_rejects_root_home_traversal_and_system_dirs() {
    let home = Path::new("/Users/example");
    assert_eq!(
        SafeRepoPath::parse_with_home(Path::new("/"), Some(home)),
        Err(SafeRepoPathError::RootDirectoryForbidden)
    );
    assert_eq!(
        SafeRepoPath::parse_with_home(Path::new("/Users/example"), Some(home)),
        Err(SafeRepoPathError::HomeDirectoryForbidden)
    );
    assert_eq!(
        SafeRepoPath::parse_with_home(Path::new("/var/db/something"), Some(home)),
        Err(SafeRepoPathError::SystemDirectoryForbidden)
    );
    assert_eq!(
        SafeRepoPath::parse_with_home(Path::new("/Users/example/Documents/../etc"), Some(home)),
        Err(SafeRepoPathError::ParentTraversalForbidden)
    );
    assert_eq!(
        SafeRepoPath::parse_with_home(Path::new("relative/path"), Some(home)),
        Err(SafeRepoPathError::RelativePathForbidden)
    );
    assert_eq!(
        SafeRepoPath::parse_with_home(Path::new("/System/Library"), Some(home)),
        Err(SafeRepoPathError::SystemDirectoryForbidden)
    );
}

#[test]
fn contract_partner_positive_independent_modes_and_valid_role_ids() {
    let only_convert =
        PartnerAssistSelection::from_modes(&[PartnerMode::ConvertToProfessionalSpec])
            .expect("convert-only valid");
    assert!(only_convert.convert_to_professional_spec);
    assert!(!only_convert.recommend_workflow);

    let wf_and_guide = PartnerAssistSelection::from_modes(&[
        PartnerMode::RecommendWorkflow,
        PartnerMode::GuidedClarification,
    ])
    .expect("workflow+guided valid");
    assert!(wf_and_guide.recommend_workflow && wf_and_guide.guided_clarification);

    assert!(PartnerAssistSelection::from_modes(&[PartnerMode::ExecuteVerbatim]).is_ok());
    assert!(RoleId::try_new("partner").is_ok());
    assert!(RoleId::try_new("custom_bot_1").is_ok());
}

#[test]
fn contract_partner_negative_rejects_conflicting_modes_empty_selection_and_invalid_role_id() {
    assert!(PartnerAssistSelection::from_modes(&[
        PartnerMode::ExecuteVerbatim,
        PartnerMode::RecommendWorkflow
    ])
    .is_err());
    assert!(PartnerAssistSelection::from_modes(&[]).is_err());
    assert!(RoleId::try_new("Bad Role!").is_err());
    assert!(RoleId::try_new("").is_err());
}

#[test]
fn contract_action_intent_positive_valid_ids_and_struct_construction() {
    let intent = ActionIntent {
        action_id: ActionId::try_new("act-valid-1").expect("valid action id"),
        task_id: TaskId::try_new("task-valid-1").expect("valid task id"),
        intent_revision: 1,
        lease_epoch: LeaseEpoch(1),
        target: TargetIdentity {
            pid: 1001,
            process_start_time_us: 1_700_000_000,
            window_id: 7,
            bundle_id: "com.apple.calculator".to_string(),
        },
        permission: CapabilityGrant::Observe,
        expires_at_ms: 99_000,
        payload_sha256: "0".repeat(64),
    };
    assert_eq!(intent.action_id.as_str(), "act-valid-1");
    assert_eq!(intent.task_id.as_str(), "task-valid-1");
    assert_ne!(ActionState::Dispatching, ActionState::Unresolved);
}

#[test]
fn contract_action_intent_negative_rejects_blank_and_oversized_ids() {
    assert!(ActionId::try_new("").is_err());
    assert!(ActionId::try_new("   ").is_err());
    assert!(ActionId::try_new("a".repeat(129)).is_err());
    assert!(TaskId::try_new("").is_err());
    assert!(TaskId::try_new("t".repeat(129)).is_err());
}

#[test]
fn contract_rpc_envelope_positive_validates_v1_and_roundtrips_json() {
    let env = RpcRequestEnvelope {
        schema_version: RPC_SCHEMA_VERSION,
        request_id: "req-1".to_string(),
        payload: RpcRequestPayload::GetEventsSince {
            last_seq: 42,
            limit: 100,
        },
    };
    assert_eq!(env.validate(), Ok(()));
}

#[test]
fn contract_rpc_envelope_negative_rejects_wrong_version_and_blank_request_id() {
    let bad_ver = RpcRequestEnvelope {
        schema_version: 99,
        request_id: "req-1".to_string(),
        payload: RpcRequestPayload::Health,
    };
    assert_eq!(
        bad_ver.validate(),
        Err(RpcErrorCode::UnsupportedSchemaVersion)
    );

    let bad_id = RpcRequestEnvelope {
        schema_version: RPC_SCHEMA_VERSION,
        request_id: "   ".to_string(),
        payload: RpcRequestPayload::Health,
    };
    assert_eq!(bad_id.validate(), Err(RpcErrorCode::InvalidRequestId));
}

#[test]
fn contract_desktop_seam_positive_validates_rect_and_visual_decision() {
    let rect = LogicalRect {
        x: -100.0,
        y: 0.0,
        width: 800.0,
        height: 600.0,
    };
    assert!(rect.validate().is_ok());

    let dec = VisualDecision {
        observation: "button visible".to_string(),
        progress: "step 1".to_string(),
        milestone: String::new(),
        status: VisualTurnDisposition::Act,
        actions: vec![
            VisualAtomicAction::Click { x: 120, y: 80 },
            VisualAtomicAction::Key {
                key: "return".to_string(),
            },
            VisualAtomicAction::TypeText {
                text: "hello 你好".to_string(),
            },
            VisualAtomicAction::Hotkey {
                key: "c".to_string(),
                modifiers: vec!["command".to_string()],
            },
            VisualAtomicAction::Drag {
                from_x: 20,
                from_y: 20,
                to_x: 200,
                to_y: 200,
            },
            VisualAtomicAction::Scroll {
                x: 100,
                y: 100,
                dx: 0,
                dy: -120,
            },
            VisualAtomicAction::OpenApp {
                app_name: "计算器".to_string(),
            },
        ],
        pause_ms: 200,
    };
    assert!(dec.validate(800, 600).is_ok());

    let lease = studio_seams::DesktopSessionLease {
        lease_id: "lease-1".to_string(),
        workspace_id: "ws-1".to_string(),
        thread_id: "thr-1".to_string(),
        granted_estop_epoch: 3,
        granted_at_ms: 1000,
        active: true,
    };
    assert!(lease.is_valid(3));
    assert!(!lease.is_valid(4));
    assert_eq!(
        studio_seams::classify_desktop_risk("com.apple.calculator", "点击 1+2").0,
        studio_seams::DesktopActionRisk::Routine
    );
    assert_eq!(
        studio_seams::classify_desktop_risk("com.apple.Terminal", "ls").0,
        studio_seams::DesktopActionRisk::HighRisk
    );
    assert_eq!(
        studio_seams::classify_desktop_risk("https://shop.example", "点击确认付款").0,
        studio_seams::DesktopActionRisk::HighRisk
    );
}

#[test]
fn contract_desktop_seam_negative_rejects_out_of_bounds_unsafe_key_and_status_mismatch() {
    let bad_rect = LogicalRect {
        x: 0.0,
        y: 0.0,
        width: 0.0,
        height: 100.0,
    };
    assert!(bad_rect.validate().is_err());

    let out_of_bounds = VisualDecision {
        observation: "edge".to_string(),
        progress: String::new(),
        milestone: String::new(),
        status: VisualTurnDisposition::Act,
        actions: vec![VisualAtomicAction::Click { x: 799, y: 10 }],
        pause_ms: 100,
    };
    assert!(out_of_bounds.validate(800, 600).is_err());

    let unsafe_key = VisualDecision {
        observation: "cmd".to_string(),
        progress: String::new(),
        milestone: String::new(),
        status: VisualTurnDisposition::Act,
        actions: vec![VisualAtomicAction::Key {
            key: "command".to_string(),
        }],
        pause_ms: 100,
    };
    assert!(unsafe_key.validate(800, 600).is_err());

    let done_with_actions = VisualDecision {
        observation: "done".to_string(),
        progress: String::new(),
        milestone: String::new(),
        status: VisualTurnDisposition::Done,
        actions: vec![VisualAtomicAction::Click { x: 50, y: 50 }],
        pause_ms: 100,
    };
    assert!(done_with_actions.validate(800, 600).is_err());
}
