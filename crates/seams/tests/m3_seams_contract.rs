use studio_seams::{
    parse_effort_for_context, AudioInputSource, BillingPolicy, ComputeDevice, DecisiveQuestion,
    LockedModelSelection, MethodPackProvenance, MethodPackV1, ProviderProtocol, ReasoningEffort,
    ReasoningEffortError, TerminologyMapping, UserAudioTurn, VoiceSessionBinding,
};

fn valid_method_pack() -> MethodPackV1 {
    MethodPackV1 {
        schema_version: 1,
        id: "mobile_video_subtitles_v1".to_string(),
        domain: "video_editing".to_string(),
        version: "1.0.0".to_string(),
        license: "MIT".to_string(),
        provenance: MethodPackProvenance {
            source_name: "Mobile Safe Area Spec".to_string(),
            url_or_ref: "https://example.org/safe-area".to_string(),
            verified_at: "2026-12-23".to_string(),
        },
        applicability_conditions: vec![
            "target playback is mobile portrait or landscape".to_string()
        ],
        terminology_map: vec![TerminologyMapping {
            layperson_phrase: "字幕显示不全".to_string(),
            domain_term: "字幕安全区与画幅裁剪 (Title Safe Area & Aspect Ratio)".to_string(),
            plain_explanation: "不同手机屏幕比例会裁掉画面边缘，需把字幕放在安全区内".to_string(),
        }],
        decisive_questions: vec![DecisiveQuestion {
            question: "目标发布平台是竖屏 9:16 还是横屏 16:9？".to_string(),
            impact: "决定安全区边距与导出分辨率".to_string(),
            default_if_skipped: "先生成 5 秒竖屏小样供确认".to_string(),
        }],
        workflow_steps: vec!["检测源分辨率 -> 生成 5 秒小样 -> 用户确认后导出".to_string()],
        pitfalls_counterexamples: vec!["未确认比例直接批量覆盖原片导致画面截断".to_string()],
        verification_checks: vec!["检查边界像素确保所有文字落在安全框内".to_string()],
        requires_user_approval_before_side_effect: true,
    }
}

#[test]
fn contract_model_seam_positive_constructs_locked_selection() {
    let sel = LockedModelSelection {
        account_slot: "codex-slot-a".to_string(),
        provider: ProviderProtocol::CodexAppServer,
        model_id: "gpt-6.3-astra".to_string(),
        effort: ReasoningEffort::Low,
        billing_policy: BillingPolicy::SubscriptionOnly,
        allow_elastic_escalation: false,
    };
    assert_eq!(sel.billing_policy, BillingPolicy::SubscriptionOnly);
    assert!(!sel.allow_elastic_escalation);
}

#[test]
fn contract_model_seam_negative_rejects_unknown_protocol_json() {
    let bad = serde_json::from_str::<ProviderProtocol>("\"unofficial_cookie_proxy\"");
    assert!(bad.is_err());
}

#[test]
fn contract_model_seam_positive_supports_six_effort_tiers_interactively() {
    assert_eq!(
        parse_effort_for_context("xhigh", false),
        Ok(ReasoningEffort::XHigh)
    );
    assert_eq!(
        parse_effort_for_context("extra_high", false),
        Ok(ReasoningEffort::XHigh)
    );
    assert_eq!(
        parse_effort_for_context("ultra", false),
        Ok(ReasoningEffort::Ultra)
    );
    assert_eq!(
        serde_json::to_string(&ReasoningEffort::XHigh).unwrap(),
        "\"xhigh\""
    );
    assert_eq!(
        serde_json::from_str::<ReasoningEffort>("\"xhigh\"").unwrap(),
        ReasoningEffort::XHigh
    );
    assert_eq!(
        serde_json::to_string(&ReasoningEffort::Ultra).unwrap(),
        "\"ultra\""
    );
    assert!(ReasoningEffort::Low.rank() < ReasoningEffort::Medium.rank());
    assert!(ReasoningEffort::High.rank() < ReasoningEffort::XHigh.rank());
    assert!(ReasoningEffort::XHigh.rank() < ReasoningEffort::Max.rank());
    assert!(ReasoningEffort::Max.rank() < ReasoningEffort::Ultra.rank());
}

#[test]
fn contract_model_seam_negative_caps_unattended_xhigh_ultra_and_forbids_persistent() {
    assert_eq!(
        parse_effort_for_context("xhigh", true),
        Err(ReasoningEffortError::UnattendedExceedsHighCap)
    );
    assert_eq!(
        parse_effort_for_context("ultra", true),
        Err(ReasoningEffortError::UnattendedExceedsHighCap)
    );
    assert_eq!(
        parse_effort_for_context("persistent", false),
        Err(ReasoningEffortError::PersistentForbidden)
    );
    assert_eq!(
        parse_effort_for_context("persistent", true),
        Err(ReasoningEffortError::UnattendedPersistentForbidden)
    );
}

#[test]
fn contract_voice_seam_positive_roundtrips_audio_turn() {
    let turn = UserAudioTurn {
        binding: VoiceSessionBinding {
            project_id: "proj-1".to_string(),
            thread_id: "thread-1".to_string(),
            request_id: "req-1".to_string(),
            turn_epoch: 1,
        },
        source: AudioInputSource::WavFixture,
        sample_rate_hz: 16_000,
        sample_count: 8_000,
        pcm_sha256: "a".repeat(64),
        transcript: "打开计算器".to_string(),
        is_echo_during_playback: false,
    };
    let json = serde_json::to_string(&turn).unwrap();
    let back: UserAudioTurn = serde_json::from_str(&json).unwrap();
    assert_eq!(back, turn);
    assert_ne!(ComputeDevice::GpuMetal, ComputeDevice::CpuFallback);
}

#[test]
fn contract_voice_seam_negative_rejects_unknown_audio_source() {
    let bad = serde_json::from_str::<AudioInputSource>("\"cloud_whisper_upload\"");
    assert!(bad.is_err());
}

#[test]
fn contract_orchestration_seam_positive_validates_method_pack_v1() {
    assert_eq!(valid_method_pack().validate(), Ok(()));
}

#[test]
fn contract_orchestration_seam_negative_rejects_agpl_or_missing_approval_method_pack() {
    let mut bad_lic = valid_method_pack();
    bad_lic.license = "AGPL-3.0".to_string();
    assert_eq!(bad_lic.validate(), Err("disallowed_method_pack_license"));

    let mut no_approval = valid_method_pack();
    no_approval.requires_user_approval_before_side_effect = false;
    assert_eq!(
        no_approval.validate(),
        Err("method_pack_must_require_user_approval")
    );
}
