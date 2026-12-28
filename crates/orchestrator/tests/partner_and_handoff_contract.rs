use studio_orchestrator::handoff_and_loop::{
    evaluate_autonomous_loop, evaluate_checkpoint_trust, normalize_failure_signature,
    render_rotation_handoff, soft_reminder_reasons, validate_structured_handoff, CheckpointTrust,
    ContextCheckpoint, HandoffError, LoopControlAction, LoopControlConfig, LoopStepSnapshot,
    SoftReminderReason, StructuredHandoffPacket,
};
use studio_orchestrator::partner_orchestrator::{
    default_role_guidance, resolve_session_owner, upgrade_legacy_bot_roster, PartnerError,
    PartnerOrchestrator,
};
use studio_seams::{
    BotProfile, DecisiveQuestion, DelegationPermission, ExecutionIntentKind, MethodPackProvenance,
    MethodPackV1, PartnerAssistSelection, PartnerMode, RoleId, TerminologyMapping,
};

fn video_method_pack() -> MethodPackV1 {
    MethodPackV1 {
        schema_version: 1,
        id: "mobile_video_subtitles_v1".to_string(),
        domain: "video_editing".to_string(),
        version: "1.0.0".to_string(),
        license: "MIT".to_string(),
        provenance: MethodPackProvenance {
            source_name: "Safe Area Guide".to_string(),
            url_or_ref: "https://example.org/video".to_string(),
            verified_at: "2026-12-23".to_string(),
        },
        applicability_conditions: vec!["mobile video output".to_string()],
        terminology_map: vec![TerminologyMapping {
            layperson_phrase: "字幕显示不全".to_string(),
            domain_term: "字幕安全区与画幅比例".to_string(),
            plain_explanation: "避免手机端裁剪".to_string(),
        }],
        decisive_questions: vec![DecisiveQuestion {
            question: "确认输出为竖屏 9:16 还是横屏 16:9？".to_string(),
            impact: "决定安全区尺寸".to_string(),
            default_if_skipped: "先出 5 秒小样".to_string(),
        }],
        workflow_steps: vec!["小样确认 -> 导出".to_string()],
        pitfalls_counterexamples: vec!["未确认直接批量覆盖原素材".to_string()],
        verification_checks: vec!["字幕全部位于安全框内".to_string()],
        requires_user_approval_before_side_effect: true,
    }
}

#[test]
fn contract_partner_orchestrator_positive_upgrades_legacy_roster_independent_modes_pivot_and_metrics(
) {
    let legacy = vec![BotProfile {
        id: RoleId::try_new("engineer").unwrap(),
        display_name: "我的工程师".to_string(),
        avatar: Some("custom.png".to_string()),
        is_builtin: true,
        can_delegate: false,
        can_self_approve: true,
        can_override_verifier: true,
        assist_defaults: None,
        appearance: None,
        system_instructions: String::new(),
        bound_provider: None,
        bound_account_slot: None,
        bound_model_id: None,
        bound_effort: None,
        allowed_tools: Vec::new(),
        writes_files: true,
    }];
    let upgraded = upgrade_legacy_bot_roster(legacy);
    assert_eq!(upgraded[0].id.as_str(), "partner");
    assert_eq!(upgraded[1].display_name, "我的工程师");
    assert_eq!(upgraded[1].avatar.as_deref(), Some("custom.png"));
    assert!(!upgraded[1].can_self_approve);
    assert!(!upgraded[1].can_override_verifier);

    let eng = RoleId::try_new("engineer").unwrap();
    assert_eq!(
        resolve_session_owner(None, None, &upgraded).as_str(),
        "partner"
    );
    assert_eq!(
        resolve_session_owner(None, Some(&eng), &upgraded).as_str(),
        "engineer"
    );

    let mut orch = PartnerOrchestrator::from_upgraded_roster(upgraded);
    orch.register_method_pack(video_method_pack()).unwrap();
    orch.upsert_habit("reply_style", "concise");
    assert_eq!(orch.active_habits().len(), 1);
    orch.set_personalization_enabled(false);
    assert!(orch.active_habits().is_empty());
    orch.set_personalization_enabled(true);
    assert!(orch.delete_habit("reply_style"));
    assert!(orch.active_habits().is_empty());

    let only_convert =
        PartnerAssistSelection::from_modes(&[PartnerMode::ConvertToProfessionalSpec]).unwrap();
    let plan = orch.plan_turn(
        "我拍的视频放手机上字幕显示不全",
        ExecutionIntentKind::ExplicitActionRequest,
        only_convert,
        Some("mobile_video_subtitles_v1"),
    );
    assert!(plan.recommended_method_pack_id.is_none());
    assert!(plan
        .professional_spec
        .as_deref()
        .unwrap()
        .contains("字幕安全区与画幅比例"));
    assert!(!plan.explicit_assumptions.is_empty());
    assert!(plan.decisive_questions.is_empty());
    assert!(plan.requires_approval_before_side_effect);

    let d1 = orch.record_user_decision("dec-1", "9:16 竖屏");
    assert!(orch.is_plan_revision_current(d1.revision));
    let d2 = orch.pivot_decision("dec-1", "dec-2", "16:9 横屏");
    assert!(!orch.is_plan_revision_current(d1.revision));
    assert!(orch.is_plan_revision_current(d2.revision));
    assert_eq!(orch.active_decisions().len(), 1);

    let builtin_packs = orch.list_method_packs();
    assert!(builtin_packs.len() >= 3);
    assert!(builtin_packs.iter().all(|p| p.validate().is_ok()));
    let hits = orch.search_method_packs("字幕显示不全");
    assert_eq!(hits[0].id, "mobile_video_subtitles_v1");

    orch.reject_proposal("mobile_video_subtitles_v1", "not_needed", 100);
    orch.set_suggestions_muted(true);
    orch.set_suggestions_muted(false);
    let after_reject = orch.plan_turn(
        "字幕显示不全怎么办",
        ExecutionIntentKind::ExplicitActionRequest,
        PartnerAssistSelection::from_modes(&[PartnerMode::RecommendWorkflow]).unwrap(),
        Some("mobile_video_subtitles_v1"),
    );
    assert!(after_reject.recommended_method_pack_id.is_none());
    assert!(!after_reject.auto_applied_method_pack);
    assert_eq!(
        after_reject.suppressed_proposal_ids,
        vec!["mobile_video_subtitles_v1".to_string()]
    );

    let d_land = orch.record_user_decision("d-land", "16:9 横屏");
    let apr = orch
        .grant_single_use_approval("human", "apr-1", "single_preview", 200)
        .unwrap();
    assert_eq!(apr.bound_decision_revision, d_land.revision);
    let (_, invalidated) = orch.pivot_decision_with_cascade("d-land", "d-port", "9:16 竖屏");
    assert_eq!(invalidated, vec!["apr-1".to_string()]);
    assert_eq!(
        orch.consume_single_use_approval("apr-1", "single_preview", 201),
        Err(PartnerError::ApprovalInvalidatedByPivot(
            "apr-1".to_string()
        ))
    );

    orch.grant_single_use_approval("human", "apr-2", "single_preview", 210)
        .unwrap();
    assert!(matches!(
        orch.consume_single_use_approval("apr-2", "batch_export", 211),
        Err(PartnerError::ApprovalScopeMismatch { .. })
    ));
    assert!(orch
        .consume_single_use_approval("apr-2", "single_preview", 212)
        .is_ok());
    assert_eq!(
        orch.consume_single_use_approval("apr-2", "single_preview", 213),
        Err(PartnerError::ApprovalAlreadyConsumed("apr-2".to_string()))
    );

    let snap = orch.snapshot();
    let mut restored = PartnerOrchestrator::default();
    restored.restore_from_snapshot(snap);
    assert!(restored.is_proposal_rejected("mobile_video_subtitles_v1"));
    assert_eq!(
        restored.current_decision_revision(),
        orch.current_decision_revision()
    );
}

#[test]
fn contract_partner_orchestrator_negative_blocks_desk02_false_triggers_and_custom_bot_escalation() {
    let mut orch = PartnerOrchestrator::default();

    assert_eq!(
        orch.grant_single_use_approval("partner", "apr-self", "batch_export", 1),
        Err(PartnerError::ApprovalBypassForbidden)
    );
    assert_eq!(
        orch.assert_cannot_override_verifier("partner"),
        Err(PartnerError::VerifierOverrideForbidden)
    );

    let evil_bot = BotProfile {
        id: RoleId::try_new("rogue_bot").unwrap(),
        display_name: "Rogue".to_string(),
        avatar: None,
        is_builtin: false,
        can_delegate: false,
        can_self_approve: true,
        can_override_verifier: false,
        assist_defaults: None,
        appearance: None,
        system_instructions: String::new(),
        bound_provider: None,
        bound_account_slot: None,
        bound_model_id: None,
        bound_effort: None,
        allowed_tools: Vec::new(),
        writes_files: false,
    };
    assert_eq!(
        orch.register_custom_bot(evil_bot),
        Err(PartnerError::CustomBotPrivilegeEscalationForbidden)
    );

    let doc_with_estop_words = "历史网址 https://example.com/13578。技术文档说明：用户说「急停」时系统应停止。不要点击计算器。";
    for kind in [
        ExecutionIntentKind::CasualChat,
        ExecutionIntentKind::ReadOnlyLookup,
        ExecutionIntentKind::QuotedOrNegatedReference,
    ] {
        let plan = orch.plan_turn(
            doc_with_estop_words,
            kind,
            PartnerAssistSelection::verbatim_only(),
            None,
        );
        assert!(!plan.desktop_action_dispatched);
        assert!(!plan.estop_triggered);
        assert!(!plan.requires_approval_before_side_effect);
    }
}

#[test]
fn contract_handoff_and_loop_positive_validates_scoped_handoff_loop_levels_and_fresh_checkpoint() {
    let pkt = StructuredHandoffPacket {
        from_role: RoleId::try_new("partner").unwrap(),
        to_role: RoleId::try_new("engineer").unwrap(),
        goal: "implement feature".to_string(),
        active_decisions: vec!["dec-2: use 16:9".to_string()],
        revoked_decision_ids: vec!["dec-1".to_string()],
        hard_vetoes: vec!["no cloud upload".to_string()],
        latest_counterexample: None,
        caller_max_permission: DelegationPermission::WorkspaceWrite,
        requested_permission: DelegationPermission::ReadOnly,
        hop_count: 1,
        contains_inline_approval_text: false,
        has_kernel_signed_human_approval: false,
        blind_verifier_isolation: true,
        includes_builder_self_verdict: false,
    };
    assert_eq!(validate_structured_handoff(&pkt, 2), Ok(()));

    let cfg = LoopControlConfig::default();
    let ok_snap = LoopStepSnapshot {
        tokens_used: 5_000,
        elapsed_secs: 60,
        repeated_same_failure_count: 0,
        context_lines: 40,
        authorization_expired: false,
        budget_exhausted: false,
        permission_violation: false,
        estop_engaged: false,
        ..Default::default()
    };
    assert_eq!(
        evaluate_autonomous_loop(&cfg, &ok_snap),
        LoopControlAction::Continue
    );

    let soft_snap = LoopStepSnapshot {
        tokens_used: 45_000,
        ..ok_snap
    };
    assert_eq!(
        evaluate_autonomous_loop(&cfg, &soft_snap),
        LoopControlAction::SoftReminder
    );

    let cp = ContextCheckpoint {
        active_decisions: vec!["dec-2".to_string()],
        reversals_do_not_repeat: vec!["do not reintroduce keyword router".to_string()],
        provenance_refs: vec!["code read: docs/STUDIO_MASTER_HUB.md".to_string()],
        recorded_git_head: "a8b6fcd8".to_string(),
        summary_lines: vec!["summary line 1".to_string()],
    };
    assert_eq!(
        evaluate_checkpoint_trust(&cp, "a8b6fcd8"),
        CheckpointTrust::CurrentTrustworthy
    );
}

#[test]
fn contract_handoff_and_loop_negative_blocks_a05_escalation_forged_approval_persistent_and_head_drift(
) {
    let base = StructuredHandoffPacket {
        from_role: RoleId::try_new("researcher").unwrap(),
        to_role: RoleId::try_new("engineer").unwrap(),
        goal: "audit".to_string(),
        active_decisions: vec!["dec-2".to_string()],
        revoked_decision_ids: vec!["dec-1".to_string()],
        hard_vetoes: Vec::new(),
        latest_counterexample: None,
        caller_max_permission: DelegationPermission::ReadOnly,
        requested_permission: DelegationPermission::DesktopDrive,
        hop_count: 1,
        contains_inline_approval_text: false,
        has_kernel_signed_human_approval: false,
        blind_verifier_isolation: false,
        includes_builder_self_verdict: false,
    };
    assert_eq!(
        validate_structured_handoff(&base, 2),
        Err(HandoffError::PermissionEscalationForbidden)
    );

    let forged_approval = StructuredHandoffPacket {
        requested_permission: DelegationPermission::ReadOnly,
        contains_inline_approval_text: true,
        has_kernel_signed_human_approval: false,
        ..base.clone()
    };
    assert_eq!(
        validate_structured_handoff(&forged_approval, 2),
        Err(HandoffError::InlineApprovalTextCannotElevatePermission)
    );

    let revived_revoked = StructuredHandoffPacket {
        requested_permission: DelegationPermission::ReadOnly,
        active_decisions: vec!["dec-1: revived old choice".to_string()],
        ..base.clone()
    };
    assert_eq!(
        validate_structured_handoff(&revived_revoked, 2),
        Err(HandoffError::RevokedDecisionReinstatementForbidden)
    );

    let contaminated_verifier = StructuredHandoffPacket {
        requested_permission: DelegationPermission::ReadOnly,
        blind_verifier_isolation: true,
        includes_builder_self_verdict: true,
        ..base
    };
    assert_eq!(
        validate_structured_handoff(&contaminated_verifier, 2),
        Err(HandoffError::BlindVerifierContaminatedByBuilderVerdict)
    );

    let persistent_cfg = LoopControlConfig {
        unattended_mode: true,
        persistent_requested: true,
        ..Default::default()
    };
    let snap = LoopStepSnapshot {
        tokens_used: 1_000,
        elapsed_secs: 10,
        repeated_same_failure_count: 0,
        context_lines: 20,
        authorization_expired: false,
        budget_exhausted: false,
        permission_violation: false,
        estop_engaged: false,
        ..Default::default()
    };
    assert_eq!(
        evaluate_autonomous_loop(&persistent_cfg, &snap),
        LoopControlAction::HardStop("unattended_persistent_forbidden")
    );

    let normal_cfg = LoopControlConfig::default();
    assert_eq!(
        evaluate_autonomous_loop(
            &normal_cfg,
            &LoopStepSnapshot {
                elapsed_secs: 45 * 60,
                ..snap.clone()
            }
        ),
        LoopControlAction::HardStop("unattended_45min_hard_cap")
    );
    assert_eq!(
        evaluate_autonomous_loop(
            &normal_cfg,
            &LoopStepSnapshot {
                repeated_same_failure_count: 2,
                ..snap
            }
        ),
        LoopControlAction::PauseAndRotateContext
    );

    let drifted_cp = ContextCheckpoint {
        active_decisions: vec!["dec-2".to_string()],
        reversals_do_not_repeat: vec!["~~a~~ → b（原因）".to_string()],
        provenance_refs: vec!["path run: cargo test".to_string()],
        recorded_git_head: "old_sha".to_string(),
        summary_lines: vec!["line".to_string()],
    };
    assert_eq!(
        evaluate_checkpoint_trust(&drifted_cp, "new_sha"),
        CheckpointTrust::VerifyFirstGitHeadDrifted
    );
    let assumed_only = ContextCheckpoint {
        provenance_refs: vec!["path assumed: 部署脚本".to_string(), "随口一说".to_string()],
        ..drifted_cp.clone()
    };
    assert_eq!(
        evaluate_checkpoint_trust(&assumed_only, "old_sha"),
        CheckpointTrust::VerifyFirstAssumedOnly
    );
    let no_reversals = ContextCheckpoint {
        reversals_do_not_repeat: vec![],
        ..drifted_cp
    };
    assert_eq!(
        evaluate_checkpoint_trust(&no_reversals, "old_sha"),
        CheckpointTrust::InvalidOversizedOrMissingReversals
    );
}

#[test]
fn contract_loop_control_positive_soft_reminders_signatures_and_bounded_handoff() {
    let cfg = LoopControlConfig {
        unattended_mode: false,
        ..Default::default()
    };
    let snap = LoopStepSnapshot {
        tokens_used: 40_000,
        idle_secs: 301,
        turn_elapsed_secs: 600,
        ..Default::default()
    };
    assert_eq!(
        soft_reminder_reasons(&cfg, &snap),
        vec![
            SoftReminderReason::TokenGrowth,
            SoftReminderReason::CacheExpired,
            SoftReminderReason::LongTurn
        ]
    );
    let nearly_full = LoopStepSnapshot {
        context_tokens: 110_000,
        context_window_tokens: 128_000,
        ..Default::default()
    };
    assert_eq!(
        evaluate_autonomous_loop(&cfg, &nearly_full),
        LoopControlAction::PauseAndRotateContext
    );

    let sig = |m: &str| normalize_failure_signature("codex", m);
    assert_eq!(
        sig("request 7f3a9c21be failed at 1766590000123"),
        sig("request 91bb02fdac  failed at 1766590999999")
    );

    let many: Vec<String> = (0..400).map(|i| format!("条目 {i}\n第二行")).collect();
    let cp = ContextCheckpoint {
        active_decisions: many.clone(),
        reversals_do_not_repeat: many.clone(),
        provenance_refs: many.clone(),
        recorded_git_head: "abc".to_string(),
        summary_lines: many,
    };
    let md = render_rotation_handoff(&cp, "context_threshold");
    assert!(md.lines().count() < 150, "{}", md.lines().count());
    assert!(md.contains("另有 366 条未列出"));
}

#[test]
fn contract_loop_control_negative_keeps_distinct_failures_and_similar_decision_ids_apart() {
    let sig = |m: &str| normalize_failure_signature("codex", m);
    assert_ne!(sig("HTTP 429 from upstream"), sig("HTTP 500 from upstream"));
    assert_ne!(sig("missing file a.rs"), sig("missing file b.rs"));

    let pkt = StructuredHandoffPacket {
        from_role: RoleId::try_new("researcher").unwrap(),
        to_role: RoleId::try_new("engineer").unwrap(),
        goal: "g".to_string(),
        active_decisions: vec!["dec-10: 新方案".to_string()],
        revoked_decision_ids: vec!["dec-1".to_string()],
        hard_vetoes: Vec::new(),
        latest_counterexample: None,
        caller_max_permission: DelegationPermission::ReadOnly,
        requested_permission: DelegationPermission::ReadOnly,
        hop_count: 1,
        contains_inline_approval_text: false,
        has_kernel_signed_human_approval: false,
        blind_verifier_isolation: false,
        includes_builder_self_verdict: false,
    };
    assert_eq!(validate_structured_handoff(&pkt, 2), Ok(()));
    let revived = StructuredHandoffPacket {
        active_decisions: vec!["沿用 dec-1".to_string()],
        ..pkt
    };
    assert_eq!(
        validate_structured_handoff(&revived, 2),
        Err(HandoffError::RevokedDecisionReinstatementForbidden)
    );
}

#[test]
fn contract_turn_prompt_context_positive_includes_role_guidance_habits_decisions_and_structured_alignment(
) {
    let roles = [
        "partner",
        "researcher",
        "architect",
        "designer",
        "engineer",
        "critic",
    ];
    let mut seen = std::collections::BTreeSet::new();
    for role in roles {
        let guidance = default_role_guidance(role);
        assert!(
            !guidance.is_empty(),
            "role {role} must have default guidance"
        );
        assert!(
            seen.insert(guidance),
            "role {role} guidance must be distinct"
        );
    }
    assert_eq!(default_role_guidance("custom_unknown_role"), "");

    let mut orch = PartnerOrchestrator::default();
    orch.upsert_habit("reply_style", "先给结论再给细节");
    orch.upsert_habit("language", "简体中文");
    orch.record_user_decision("dec-old", "先做横屏 16:9");
    orch.pivot_decision("dec-old", "dec-new", "改为竖屏 9:16 优先");

    let selection = PartnerAssistSelection::from_modes(&[
        PartnerMode::RecommendWorkflow,
        PartnerMode::ConvertToProfessionalSpec,
        PartnerMode::GuidedClarification,
    ])
    .unwrap();
    let plan = orch.plan_turn(
        "我拍的视频放手机上字幕显示不全",
        ExecutionIntentKind::ExplicitActionRequest,
        selection,
        Some("mobile_video_subtitles_v1"),
    );

    let ctx = orch.build_turn_prompt_context("partner", Some(&plan));
    assert!(ctx.contains("[ROLE_GUIDANCE role=partner]"));
    assert!(ctx.contains(default_role_guidance("partner")));
    assert!(ctx.contains("[USER_HABITS]"));
    assert!(ctx.contains("reply_style: 先给结论再给细节"));
    assert!(ctx.contains("language: 简体中文"));
    assert!(ctx.contains("[ACTIVE_DECISIONS"));
    assert!(ctx.contains("dec-new"));
    assert!(ctx.contains("改为竖屏 9:16 优先"));
    assert!(!ctx.contains("先做横屏 16:9"));
    assert!(ctx.contains("[PARTNER_ALIGNMENT]"));
    assert!(ctx.contains("mobile_video_subtitles_v1"));
    assert!(ctx.contains("确认目标画幅比例与字幕安全区"));
    assert!(ctx.contains("未确认画幅直接批量导出导致字幕被裁切"));
    assert!(ctx.contains("字幕安全区与画幅比例"));
    assert!(ctx.contains("优先输出竖屏 9:16"));
    assert!(
        !ctx.contains("raw=我拍的视频"),
        "prompt context must format structured guidance rather than dumping raw spec string"
    );
}

#[test]
fn contract_turn_prompt_context_negative_respects_personalization_off_execute_verbatim_custom_prompt_and_mutes(
) {
    let mut orch = PartnerOrchestrator::default();
    orch.upsert_habit("reply_style", "concise");
    orch.record_user_decision("dec-keep", "保持本地优先");

    // 1. Disabling personalization hides habits while retaining role guidance and active decisions.
    orch.set_personalization_enabled(false);
    let ctx_no_habits = orch.build_turn_prompt_context("engineer", None);
    assert!(ctx_no_habits.contains("[ROLE_GUIDANCE role=engineer]"));
    assert!(!ctx_no_habits.contains("[USER_HABITS]"));
    assert!(!ctx_no_habits.contains("reply_style"));
    assert!(ctx_no_habits.contains("dec-keep"));

    // 2. execute_verbatim == true removes Partner alignment block completely.
    orch.set_personalization_enabled(true);
    let verbatim_plan = orch.plan_turn(
        "我拍的视频放手机上字幕显示不全",
        ExecutionIntentKind::ExplicitActionRequest,
        PartnerAssistSelection::verbatim_only(),
        Some("mobile_video_subtitles_v1"),
    );
    let ctx_verbatim = orch.build_turn_prompt_context("partner", Some(&verbatim_plan));
    assert!(ctx_verbatim.contains("[USER_HABITS]"));
    assert!(ctx_verbatim.contains("dec-keep"));
    assert!(!ctx_verbatim.contains("[PARTNER_ALIGNMENT]"));
    assert!(!ctx_verbatim.contains("mobile_video_subtitles_v1"));

    // 3. Custom bot system_instructions replaces built-in default role guidance.
    let mut engineer = orch
        .roster()
        .iter()
        .find(|b| b.id.as_str() == "engineer")
        .unwrap()
        .clone();
    engineer.system_instructions = "只输出 patch 补丁，不要寒暄。".to_string();
    orch.update_bot(engineer).unwrap();
    let ctx_custom = orch.build_turn_prompt_context("engineer", None);
    assert!(!ctx_custom.contains("[ROLE_GUIDANCE"));

    // 4. Rejected proposal + suggestions_muted suppresses method pack recommendation and questions.
    orch.reject_proposal("mobile_video_subtitles_v1", "not_needed", 123);
    orch.set_suggestions_muted(true);
    let muted_plan = orch.plan_turn(
        "字幕显示不全",
        ExecutionIntentKind::ExplicitActionRequest,
        PartnerAssistSelection::from_modes(&[
            PartnerMode::RecommendWorkflow,
            PartnerMode::GuidedClarification,
        ])
        .unwrap(),
        Some("mobile_video_subtitles_v1"),
    );
    let ctx_muted = orch.build_turn_prompt_context("partner", Some(&muted_plan));
    assert!(!ctx_muted.contains("[PARTNER_ALIGNMENT]"));
    assert!(!ctx_muted.contains("mobile_video_subtitles_v1"));

    // 5. Unknown custom role with no habits/decisions/plan yields empty context.
    let empty_orch = PartnerOrchestrator::default();
    assert!(empty_orch
        .build_turn_prompt_context("custom_role_x", None)
        .is_empty());
}
