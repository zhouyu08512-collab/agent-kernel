use std::collections::BTreeMap;
use studio_gateway::model_gateway::{
    official_allowlisted_hosts, GatewayError, ModelGateway, ModelOverlay, ModelRuntimeAdapter,
    RawAdapterTurnOutput, TurnRequest,
};
use studio_gateway::quota_and_attribution::{
    decide_failure_recovery, AsyncQuotaRegistry, QuotaSignal, QuotaUpdateError, RecoveryDisposition,
};
use studio_gateway::unified_session::{
    ReadonlyTurnInput, SessionControlError, UnifiedSessionProjection,
};
use studio_seams::{
    BillingPolicy, FailureAttribution, LockedModelSelection, ModelCapabilities, ProviderProtocol,
    ReasoningEffort, ReceiptConfirmation, TurnChannel, TurnTerminalEvent, UsageTotals,
};

struct StubAdapter {
    reported_slot: Option<String>,
    reported_model: Option<String>,
    reported_effort: Option<ReasoningEffort>,
}

impl ModelRuntimeAdapter for StubAdapter {
    fn capabilities(&self) -> ModelCapabilities {
        ModelCapabilities {
            protocol: ProviderProtocol::CodexAppServer,
            supports_streaming: true,
            supports_image_input: true,
            supports_interrupt: true,
            supports_resume: true,
            supported_efforts: vec![ReasoningEffort::Low, ReasoningEffort::Medium],
        }
    }

    fn start_turn(&self, req: &TurnRequest) -> Result<RawAdapterTurnOutput, String> {
        Ok(RawAdapterTurnOutput {
            text_chunks: vec!["你好，我在。".to_string()],
            reported_slot: self.reported_slot.clone(),
            reported_init_model: None,
            reported_model: self.reported_model.clone(),
            reported_effort: self.reported_effort,
            upstream_session_id: format!("up-{}", req.session_id),
            terminal_events: vec![TurnTerminalEvent::TurnCompleted],
            streamed_usage: None,
            terminal_usage: None,
        })
    }

    fn interrupt(&self, _turn_id: &str) -> Result<(), String> {
        Ok(())
    }

    fn resume_session(&self, _upstream_session_id: &str) -> Result<(), String> {
        Ok(())
    }
}

fn locked_selection(allow_elastic: bool) -> LockedModelSelection {
    LockedModelSelection {
        account_slot: "slot-a".to_string(),
        provider: ProviderProtocol::CodexAppServer,
        model_id: "gpt-6.3-astra".to_string(),
        effort: ReasoningEffort::Low,
        billing_policy: BillingPolicy::SubscriptionOnly,
        allow_elastic_escalation: allow_elastic,
    }
}

#[test]
fn contract_model_gateway_positive_verifies_receipt_allowlist_and_overlay() {
    let mut gw = ModelGateway::new(official_allowlisted_hosts());
    gw.register_account_pool(
        "slot-a",
        ProviderProtocol::CodexAppServer,
        false,
        StubAdapter {
            reported_slot: Some("slot-a".to_string()),
            reported_model: Some("gpt-6.3-astra".to_string()),
            reported_effort: Some(ReasoningEffort::Low),
        },
    );

    let req = TurnRequest {
        turn_id: "turn-1".to_string(),
        session_id: "sess-1".to_string(),
        prompt: "你好".to_string(),
        selection: locked_selection(false),
        overlay: Some(ModelOverlay {
            model_version_pin: "gpt-6.3-astra".to_string(),
            body: "Be concise.\nVerify evidence.".to_string(),
            ab_tested: true,
        }),
        target_host: "api.openai.com".to_string(),
    };
    let env_vars = BTreeMap::new();
    let out = gw.execute_readonly_turn(&req, &env_vars).unwrap();
    assert_eq!(out.receipt.confirmation, ReceiptConfirmation::Confirmed);
    assert_eq!(out.egress_seq, 1);
    assert_eq!(gw.egress_ledger().verify_chain(), Ok(()));
    assert!(gw.interrupt_turn("slot-a", "turn-1").is_ok());
    assert!(gw
        .resume_session("slot-a", &out.upstream_session_id)
        .is_ok());
}

#[test]
fn contract_model_gateway_negative_blocks_silent_downgrade_unlisted_host_paid_api_and_marks_unconfirmed(
) {
    let mut gw = ModelGateway::new(official_allowlisted_hosts());
    gw.register_account_pool(
        "slot-downgrade",
        ProviderProtocol::CodexAppServer,
        false,
        StubAdapter {
            reported_slot: Some("slot-downgrade".to_string()),
            reported_model: Some("gpt-6-mini-fallback".to_string()),
            reported_effort: Some(ReasoningEffort::Low),
        },
    );
    gw.register_account_pool(
        "slot-incomplete",
        ProviderProtocol::CodexAppServer,
        false,
        StubAdapter {
            reported_slot: Some("slot-incomplete".to_string()),
            reported_model: None,
            reported_effort: Some(ReasoningEffort::Low),
        },
    );
    gw.register_account_pool(
        "slot-paid",
        ProviderProtocol::OfficialRestApi,
        true,
        StubAdapter {
            reported_slot: Some("slot-paid".to_string()),
            reported_model: Some("gpt-6.3-astra".to_string()),
            reported_effort: Some(ReasoningEffort::Low),
        },
    );

    let env_vars = BTreeMap::new();

    let mut sel_dg = locked_selection(false);
    sel_dg.account_slot = "slot-downgrade".to_string();
    let req_dg = TurnRequest {
        turn_id: "t-dg".to_string(),
        session_id: "s1".to_string(),
        prompt: "hi".to_string(),
        selection: sel_dg,
        overlay: None,
        target_host: "api.openai.com".to_string(),
    };
    assert!(matches!(
        gw.execute_readonly_turn(&req_dg, &env_vars),
        Err(GatewayError::SilentDowngradeDetected { .. })
    ));

    let mut sel_inc = locked_selection(false);
    sel_inc.account_slot = "slot-incomplete".to_string();
    let req_inc = TurnRequest {
        turn_id: "t-inc".to_string(),
        session_id: "s1".to_string(),
        prompt: "hi".to_string(),
        selection: sel_inc.clone(),
        overlay: None,
        target_host: "api.openai.com".to_string(),
    };
    let out_inc = gw.execute_readonly_turn(&req_inc, &env_vars).unwrap();
    assert_eq!(
        out_inc.receipt.confirmation,
        ReceiptConfirmation::Unconfirmed
    );

    let req_evil = TurnRequest {
        turn_id: "t-evil".to_string(),
        session_id: "s1".to_string(),
        prompt: "hi".to_string(),
        selection: sel_inc,
        overlay: None,
        target_host: "proxy.evil.invalid".to_string(),
    };
    assert!(matches!(
        gw.execute_readonly_turn(&req_evil, &env_vars),
        Err(GatewayError::EgressDenied(_))
    ));

    let mut sel_paid = locked_selection(false);
    sel_paid.account_slot = "slot-paid".to_string();
    sel_paid.provider = ProviderProtocol::OfficialRestApi;
    let req_paid = TurnRequest {
        turn_id: "t-paid".to_string(),
        session_id: "s1".to_string(),
        prompt: "hi".to_string(),
        selection: sel_paid,
        overlay: None,
        target_host: "api.openai.com".to_string(),
    };
    assert_eq!(
        gw.execute_readonly_turn(&req_paid, &env_vars),
        Err(GatewayError::BillingPolicyViolation)
    );
}

#[test]
fn contract_model_gateway_negative_dev601_c01_pollution_c05_usage_conservation_and_b03_frames() {
    use studio_gateway::model_gateway::verify_turn_receipt;

    let sel = locked_selection(false);

    let polluted = RawAdapterTurnOutput {
        text_chunks: vec!["看起来完成了".to_string()],
        reported_slot: Some("slot-a".to_string()),
        reported_init_model: Some("gpt-6.3-astra".to_string()),
        reported_model: Some("gpt-6.3-astra".to_string()),
        reported_effort: Some(ReasoningEffort::Low),
        upstream_session_id: "u1".to_string(),
        terminal_events: vec![
            TurnTerminalEvent::TurnRejected("rate_guard_rejected".to_string()),
            TurnTerminalEvent::TurnCompleted,
        ],
        streamed_usage: Some(UsageTotals {
            input_tokens: 55,
            output_tokens: 44,
            cache_read_tokens: 10,
            reasoning_tokens: 5,
        }),
        terminal_usage: Some(UsageTotals {
            input_tokens: 55,
            output_tokens: 44,
            cache_read_tokens: 10,
            reasoning_tokens: 5,
        }),
    };
    assert!(matches!(
        verify_turn_receipt("t-c01", &sel, &polluted),
        Err(GatewayError::TerminalPollutionRejected { known_usage: Some(u), .. })
            if u.input_tokens == 55 && u.output_tokens == 44
    ));

    let bad_usage = RawAdapterTurnOutput {
        terminal_events: vec![TurnTerminalEvent::TurnCompleted],
        streamed_usage: Some(UsageTotals {
            input_tokens: 55,
            output_tokens: 44,
            cache_read_tokens: 0,
            reasoning_tokens: 0,
        }),
        terminal_usage: Some(UsageTotals {
            input_tokens: 5,
            output_tokens: 4,
            cache_read_tokens: 0,
            reasoning_tokens: 0,
        }),
        ..polluted.clone()
    };
    assert!(matches!(
        verify_turn_receipt("t-c05", &sel, &bad_usage),
        Err(GatewayError::UsageConservationViolation { known_usage: Some(u), .. })
            if u.input_tokens == 55 && u.output_tokens == 44
    ));

    let bad_cache = RawAdapterTurnOutput {
        terminal_events: vec![TurnTerminalEvent::TurnCompleted],
        streamed_usage: None,
        terminal_usage: Some(UsageTotals {
            input_tokens: 10,
            output_tokens: 5,
            cache_read_tokens: 12,
            reasoning_tokens: 0,
        }),
        ..polluted.clone()
    };
    assert!(matches!(
        verify_turn_receipt("t-cache", &sel, &bad_cache),
        Err(GatewayError::UsageConservationViolation { .. })
    ));

    let empty_model = RawAdapterTurnOutput {
        reported_model: Some("   ".to_string()),
        reported_init_model: None,
        terminal_events: vec![TurnTerminalEvent::TurnCompleted],
        streamed_usage: None,
        terminal_usage: None,
        ..polluted.clone()
    };
    assert_eq!(
        verify_turn_receipt("t-empty", &sel, &empty_model),
        Err(GatewayError::EmptyReportedModel)
    );

    let conflict_frames = RawAdapterTurnOutput {
        reported_init_model: Some("gpt-6.3-astra".to_string()),
        reported_model: Some("gpt-6-mini".to_string()),
        terminal_events: vec![TurnTerminalEvent::TurnCompleted],
        streamed_usage: None,
        terminal_usage: None,
        ..polluted
    };
    assert!(matches!(
        verify_turn_receipt("t-conflict", &sel, &conflict_frames),
        Err(GatewayError::ConflictingFrameModels { .. })
    ));

    let over_30 = ModelOverlay {
        model_version_pin: "gpt-6.3-astra".to_string(),
        body: (0..31)
            .map(|i| format!("rule {i}"))
            .collect::<Vec<_>>()
            .join("\n"),
        ab_tested: true,
    };
    assert_eq!(over_30.validate(), Err("overlay_exceeds_30_lines"));
    let untested = ModelOverlay {
        model_version_pin: "gpt-6.3-astra".to_string(),
        body: "rule 1".to_string(),
        ab_tested: false,
    };
    assert_eq!(untested.validate(), Err("overlay_requires_ab_validation"));
}

#[test]
fn contract_model_gateway_positive_and_negative_smart_alias_normalization_and_claude_acp_confirmation(
) {
    use studio_gateway::model_gateway::{models_equivalent, verify_turn_receipt};

    // Positive: dated snapshots, Ollama :latest tags, Gemini customtools, and Claude short tier aliases match.
    for (expected, actual) in [
        ("gpt-4o", "gpt-4o-2024-08-06"),
        ("claude-sonnet-4-5", "claude-sonnet-4-5-20250929"),
        ("claude-sonnet-4-5", "claude-sonnet-4-5@20250929"),
        ("sonnet", "claude-sonnet-4-5-20250929"),
        ("llama3", "llama3:latest"),
        ("llama3:latest", "llama3"),
        ("gemini-2.5-pro", "gemini-2.5-pro-customtools"),
        ("gemini-2.5-pro", "models/gemini-2.5-pro"),
    ] {
        assert!(
            models_equivalent(expected, actual),
            "expected {expected} ~= {actual}"
        );
    }

    // Negative: genuine cross-family / cross-tier downgrades remain strictly rejected.
    for (expected, actual) in [
        ("gpt-4o", "gpt-4o-mini"),
        ("claude-opus-4-5", "claude-sonnet-4-5"),
        ("claude-sonnet-4-5", "claude-haiku-4-5"),
        ("gemini-2.5-pro", "gemini-2.5-flash"),
        ("gemini-4-hydrogen-low", "gemini-4-hydrogen-high"),
        ("llama3:70b", "llama3:8b"),
        ("claude-opus-5", "claude-opus-5-2025100"),
    ] {
        assert!(
            !models_equivalent(expected, actual),
            "expected {expected} != {actual}"
        );
    }

    // Claude and ACP confirm as Confirmed when reported_slot + reported_model match even with reported_effort = None.
    for (protocol, model_req, model_rep) in [
        (
            ProviderProtocol::ClaudeBidirectionalStream,
            "claude-sonnet-4-5",
            "claude-sonnet-4-5-20250929",
        ),
        (
            ProviderProtocol::AcpOfficial,
            "gemini-2.5-pro",
            "gemini-2.5-pro-customtools",
        ),
    ] {
        let sel = LockedModelSelection {
            account_slot: "slot-1".to_string(),
            provider: protocol,
            model_id: model_req.to_string(),
            effort: ReasoningEffort::Medium,
            billing_policy: BillingPolicy::SubscriptionOnly,
            allow_elastic_escalation: false,
        };
        let raw = RawAdapterTurnOutput {
            text_chunks: vec!["ok".to_string()],
            reported_slot: Some("slot-1".to_string()),
            reported_init_model: Some(model_req.to_string()),
            reported_model: Some(model_rep.to_string()),
            reported_effort: None,
            upstream_session_id: "s-1".to_string(),
            terminal_events: vec![TurnTerminalEvent::TurnCompleted],
            streamed_usage: None,
            terminal_usage: None,
        };
        let rcpt = verify_turn_receipt("t-alias", &sel, &raw).expect("alias confirmed");
        assert_eq!(rcpt.confirmation, ReceiptConfirmation::Confirmed);

        // If a cross-family downgrade happens, it is STILL rejected!
        let downgraded = RawAdapterTurnOutput {
            reported_init_model: None,
            reported_model: Some("claude-haiku-4-5".to_string()),
            ..raw
        };
        assert!(matches!(
            verify_turn_receipt("t-dg", &sel, &downgraded),
            Err(GatewayError::SilentDowngradeDetected { .. })
        ));
    }
}

#[test]
fn contract_quota_and_attribution_positive_caches_async_quota_and_attributes_failures() {
    let mut reg = AsyncQuotaRegistry::default();
    reg.bind_account_identity("slot-a", "hash-account-a");
    reg.ingest_async_signal(QuotaSignal {
        account_slot: "slot-a".to_string(),
        provider_identity_hash: "hash-account-a".to_string(),
        remaining_percent: Some(82),
        reset_epoch_ms: Some(2_000_000),
        observed_at_ms: 1_000,
    })
    .unwrap();
    assert_eq!(
        reg.cached_snapshot("slot-a").unwrap().remaining_percent,
        Some(82)
    );

    assert_eq!(
        decide_failure_recovery(
            FailureAttribution::MissingDependency,
            &locked_selection(true),
            100,
            None,
            "anthropic"
        ),
        RecoveryDisposition::SurfaceEnvironmentFixWithoutEscalation
    );
    assert_eq!(
        decide_failure_recovery(
            FailureAttribution::ReasoningOrApproachError,
            &locked_selection(true),
            100,
            Some("openai"),
            "anthropic"
        ),
        RecoveryDisposition::EscalateEffortOrModelWithFreshSession
    );
}

#[test]
fn contract_quota_and_attribution_negative_rejects_cross_account_quota_and_respects_locked_model_and_vendor_filter(
) {
    let mut reg = AsyncQuotaRegistry::default();
    reg.bind_account_identity("slot-a", "hash-account-a");
    let cross = reg.ingest_async_signal(QuotaSignal {
        account_slot: "slot-a".to_string(),
        provider_identity_hash: "hash-account-b".to_string(),
        remaining_percent: Some(5),
        reset_epoch_ms: None,
        observed_at_ms: 1_000,
    });
    assert!(matches!(
        cross,
        Err(QuotaUpdateError::CrossAccountIdentityMismatch { .. })
    ));

    assert_eq!(
        decide_failure_recovery(
            FailureAttribution::ReasoningOrApproachError,
            &locked_selection(false),
            100,
            None,
            "anthropic"
        ),
        RecoveryDisposition::HoldLockedSelectionAndNotifyUser
    );
    assert_eq!(
        decide_failure_recovery(
            FailureAttribution::RepeatedSameFailure,
            &locked_selection(true),
            100,
            Some("openai"),
            "openai"
        ),
        RecoveryDisposition::HoldLockedSelectionAndNotifyUser
    );
}

#[test]
fn contract_quota_and_attribution_positive_dev604_single_flight_sandwich_3level_hierarchy_strict_wait_and_req054(
) {
    use studio_gateway::account_vault::{AccountSlotView, AccountVendor};
    use studio_gateway::quota_and_attribution::{
        compute_stable_identity_fingerprint, evaluate_failure_attribution, QuotaPoolSignal,
        QuotaSignalSource, RefreshGateDecision, SlotDispatchDecision, FAILED_QUOTA_BACKOFF_MS,
        HEALTHY_QUOTA_TTL_MS,
    };

    let mut reg = AsyncQuotaRegistry::default();
    let fp_codex = compute_stable_identity_fingerprint("codex", "codex-work", "/tmp/codex-work");
    let fp_codex_same =
        compute_stable_identity_fingerprint("codex", "codex-work", "/tmp/codex-work");
    assert_eq!(fp_codex, fp_codex_same);
    reg.bind_account_identity_with_vendor("codex-work", "codex", fp_codex.clone());

    assert_eq!(
        reg.try_begin_single_flight_refresh("codex-work", 1_000, false),
        RefreshGateDecision::AcquireSingleFlight
    );
    assert_eq!(
        reg.try_begin_single_flight_refresh("codex-work", 1_050, false),
        RefreshGateDecision::CoalescedInFlight
    );
    reg.finish_single_flight_refresh("codex-work", Ok(()), 2_000);
    assert!(matches!(
        reg.try_begin_single_flight_refresh("codex-work", 2_000 + HEALTHY_QUOTA_TTL_MS - 1, false),
        RefreshGateDecision::WithinHealthyTtl { .. }
    ));
    assert_eq!(
        reg.try_begin_single_flight_refresh("codex-work", 2_000 + HEALTHY_QUOTA_TTL_MS + 1, false),
        RefreshGateDecision::AcquireSingleFlight
    );
    reg.finish_single_flight_refresh("codex-work", Err("quota_query_failed"), 300_000);
    assert!(matches!(
        reg.try_begin_single_flight_refresh(
            "codex-work",
            300_000 + FAILED_QUOTA_BACKOFF_MS - 1,
            false
        ),
        RefreshGateDecision::InFailureBackoff { .. }
    ));
    assert_eq!(
        reg.try_begin_single_flight_refresh(
            "codex-work",
            300_000 + FAILED_QUOTA_BACKOFF_MS + 1,
            false
        ),
        RefreshGateDecision::AcquireSingleFlight
    );

    reg.ingest_pool_signal(QuotaPoolSignal {
        account_slot: "codex-work".to_string(),
        vendor: "codex".to_string(),
        pool_id: "window_5h".to_string(),
        pool_label: "5h Window".to_string(),
        source: QuotaSignalSource::StreamPush,
        before_identity_hash: fp_codex.clone(),
        after_identity_hash: fp_codex.clone(),
        remaining_percent: Some(65),
        reset_epoch_ms: Some(9_000_000),
        observed_at_ms: 4_000,
        estimated_tokens_used: 0,
    })
    .unwrap();
    reg.ingest_pool_signal(QuotaPoolSignal {
        account_slot: "codex-work".to_string(),
        vendor: "codex".to_string(),
        pool_id: "window_5h".to_string(),
        pool_label: "5h Window".to_string(),
        source: QuotaSignalSource::LocalConservativeEstimate,
        before_identity_hash: fp_codex.clone(),
        after_identity_hash: fp_codex,
        remaining_percent: Some(12),
        reset_epoch_ms: None,
        observed_at_ms: 5_000,
        estimated_tokens_used: 420,
    })
    .unwrap();
    assert_eq!(
        reg.cached_snapshot("codex-work").unwrap().remaining_percent,
        Some(65)
    );
    assert_eq!(
        reg.evaluate_slot_dispatch("codex-work", None, 5_000),
        SlotDispatchDecision::AllowDispatch
    );

    let views = vec![
        AccountSlotView {
            slot_id: "codex-work".to_string(),
            label: "Codex Work".to_string(),
            vendor: AccountVendor::Codex,
            provider_key: "codex_app_server".to_string(),
            protocol: ProviderProtocol::CodexAppServer,
            profile_dir: "/tmp/codex-work".to_string(),
            use_default_host_home: false,
            custom_api: None,
            has_api_key: false,
            key_file_mode: None,
            isolation_env_keys: vec!["CODEX_HOME".to_string()],
            codex_config_file_store_verified: true,
            isolated_keychain_ready: false,
            login_modes: Vec::new(),
            can_check_login: false,
            can_query_quota: false,
            discovered_models: Vec::new(),
            last_models_refreshed_ms: None,
            created_at_ms: 1,
        },
        AccountSlotView {
            slot_id: "agy-main".to_string(),
            label: "AGY Main".to_string(),
            vendor: AccountVendor::Antigravity,
            provider_key: "antigravity_acp".to_string(),
            protocol: ProviderProtocol::AcpOfficial,
            profile_dir: "/tmp/agy-main".to_string(),
            use_default_host_home: false,
            custom_api: None,
            has_api_key: false,
            key_file_mode: None,
            isolation_env_keys: vec!["AGY_PROFILE".to_string()],
            codex_config_file_store_verified: false,
            isolated_keychain_ready: false,
            login_modes: Vec::new(),
            can_check_login: false,
            can_query_quota: false,
            discovered_models: Vec::new(),
            last_models_refreshed_ms: None,
            created_at_ms: 2,
        },
    ];
    let tree = reg.build_hierarchy(&views, 5_000);
    assert_eq!(tree.sync_chat_blocking_ms, 0);
    assert_eq!(tree.vendors.len(), 2);
    let agy = tree
        .vendors
        .iter()
        .find(|v| v.vendor == "antigravity")
        .unwrap();
    let agy_pools: Vec<&str> = agy.accounts[0]
        .pools
        .iter()
        .map(|p| p.pool_label.as_str())
        .collect();
    assert!(agy_pools.contains(&"Gemini Models"));
    assert!(agy_pools.contains(&"Claude & GPT"));
    let codex = tree.vendors.iter().find(|v| v.vendor == "codex").unwrap();
    let codex_pools: Vec<&str> = codex.accounts[0]
        .pools
        .iter()
        .map(|p| p.pool_label.as_str())
        .collect();
    assert!(codex_pools.contains(&"5h Window"));
    assert!(codex_pools.contains(&"Weekly Window"));

    let net_dec = evaluate_failure_attribution(
        FailureAttribution::NetworkOrRateLimit,
        &locked_selection(true),
        100,
        None,
        "openai",
    );
    assert!(!net_dec.consumes_handoff_budget);
    assert!(!net_dec.escalated);
    let dep_dec = evaluate_failure_attribution(
        FailureAttribution::MissingDependency,
        &locked_selection(true),
        100,
        None,
        "openai",
    );
    assert!(!dep_dec.consumes_handoff_budget);
    assert!(!dep_dec.escalated);
    let locked_dec = evaluate_failure_attribution(
        FailureAttribution::ReasoningOrApproachError,
        &locked_selection(false),
        100,
        None,
        "openai",
    );
    assert_eq!(
        locked_dec.disposition,
        RecoveryDisposition::HoldLockedSelectionAndNotifyUser
    );
    assert!(!locked_dec.escalated);
}

#[test]
fn contract_quota_and_attribution_negative_dev604_rejects_sandwich_drift_stale_ts_and_blocks_exhausted_strict_wait(
) {
    use studio_gateway::quota_and_attribution::{
        compute_stable_identity_fingerprint, QuotaPoolSignal, QuotaSignalSource,
        SlotDispatchDecision,
    };

    let mut reg = AsyncQuotaRegistry::default();
    let fp = compute_stable_identity_fingerprint("codex", "slot-z", "/tmp/slot-z");
    reg.bind_account_identity_with_vendor("slot-z", "codex", fp.clone());

    let drift = reg.ingest_pool_signal(QuotaPoolSignal {
        account_slot: "slot-z".to_string(),
        vendor: "codex".to_string(),
        pool_id: "window_5h".to_string(),
        pool_label: "5h Window".to_string(),
        source: QuotaSignalSource::OfficialCliRefresh,
        before_identity_hash: fp.clone(),
        after_identity_hash: "drifted-other-account".to_string(),
        remaining_percent: Some(50),
        reset_epoch_ms: None,
        observed_at_ms: 10_000,
        estimated_tokens_used: 0,
    });
    assert!(matches!(
        drift,
        Err(QuotaUpdateError::SandwichIdentityDrift { .. })
    ));

    let cross = reg.ingest_pool_signal(QuotaPoolSignal {
        account_slot: "slot-z".to_string(),
        vendor: "codex".to_string(),
        pool_id: "window_5h".to_string(),
        pool_label: "5h Window".to_string(),
        source: QuotaSignalSource::OfficialCliRefresh,
        before_identity_hash: "other-slot-hash".to_string(),
        after_identity_hash: "other-slot-hash".to_string(),
        remaining_percent: Some(50),
        reset_epoch_ms: None,
        observed_at_ms: 10_000,
        estimated_tokens_used: 0,
    });
    assert!(matches!(
        cross,
        Err(QuotaUpdateError::CrossAccountIdentityMismatch { .. })
    ));

    reg.ingest_pool_signal(QuotaPoolSignal {
        account_slot: "slot-z".to_string(),
        vendor: "codex".to_string(),
        pool_id: "window_5h".to_string(),
        pool_label: "5h Window".to_string(),
        source: QuotaSignalSource::StreamPush,
        before_identity_hash: fp.clone(),
        after_identity_hash: fp.clone(),
        remaining_percent: Some(0),
        reset_epoch_ms: Some(999_999),
        observed_at_ms: 20_000,
        estimated_tokens_used: 0,
    })
    .unwrap();
    let stale = reg.ingest_pool_signal(QuotaPoolSignal {
        account_slot: "slot-z".to_string(),
        vendor: "codex".to_string(),
        pool_id: "window_5h".to_string(),
        pool_label: "5h Window".to_string(),
        source: QuotaSignalSource::StreamPush,
        before_identity_hash: fp.clone(),
        after_identity_hash: fp,
        remaining_percent: Some(90),
        reset_epoch_ms: None,
        observed_at_ms: 15_000,
        estimated_tokens_used: 0,
    });
    assert_eq!(stale, Err(QuotaUpdateError::StaleTimestamp));
    assert!(matches!(
        reg.evaluate_slot_dispatch("slot-z", Some("gpt-6-luna"), 25_000),
        SlotDispatchDecision::StrictWait { .. }
    ));
}

#[test]
fn contract_unified_session_positive_shares_text_voice_bar_without_readonly_wal_blocking() {
    let mut sess = UnifiedSessionProjection::new("sess-shared", "proj-A", "thread-1");
    sess.submit_readonly_turn(ReadonlyTurnInput {
        project_id: "proj-A".to_string(),
        thread_id: "thread-1".to_string(),
        request_id: "req-1".to_string(),
        turn_epoch: 1,
        channel: TurnChannel::TextChat,
        speaker: "user".to_string(),
        text: "你好".to_string(),
        receipt: None,
    })
    .unwrap();
    sess.submit_readonly_turn(ReadonlyTurnInput {
        project_id: "proj-A".to_string(),
        thread_id: "thread-1".to_string(),
        request_id: "req-2".to_string(),
        turn_epoch: 1,
        channel: TurnChannel::VoiceCall,
        speaker: "partner".to_string(),
        text: "你好，我在。".to_string(),
        receipt: None,
    })
    .unwrap();
    assert_eq!(sess.messages().len(), 2);
    assert_eq!(sess.state().wal_writes_for_readonly_turns, 0);
    assert!(sess.state().playback_active);

    sess.queue_request("req-queued");
    let next_epoch = sess.steer_active_request("req-2", "req-steer").unwrap();
    assert_eq!(next_epoch, 2);
    assert!(!sess.state().playback_active);
}

#[test]
fn contract_unified_session_negative_blocks_cross_project_stale_transcript_after_switch_and_stop() {
    let mut sess = UnifiedSessionProjection::new("sess-shared", "proj-A", "thread-1");
    sess.submit_readonly_turn(ReadonlyTurnInput {
        project_id: "proj-A".to_string(),
        thread_id: "thread-1".to_string(),
        request_id: "req-a1".to_string(),
        turn_epoch: 1,
        channel: TurnChannel::VoiceCall,
        speaker: "partner".to_string(),
        text: "正在播报 A".to_string(),
        receipt: None,
    })
    .unwrap();
    assert!(sess.state().playback_active);

    let new_epoch = sess.switch_scope("proj-B", "thread-9");
    assert_eq!(new_epoch, 2);
    assert!(!sess.state().playback_active);

    assert!(matches!(
        sess.submit_readonly_turn(ReadonlyTurnInput {
            project_id: "proj-A".to_string(),
            thread_id: "thread-1".to_string(),
            request_id: "req-a-late".to_string(),
            turn_epoch: 1,
            channel: TurnChannel::VoiceCall,
            speaker: "user".to_string(),
            text: "延迟到达的旧转写".to_string(),
            receipt: None,
        }),
        Err(SessionControlError::ProjectMismatch { .. })
    ));

    sess.submit_readonly_turn(ReadonlyTurnInput {
        project_id: "proj-B".to_string(),
        thread_id: "thread-9".to_string(),
        request_id: "req-b1".to_string(),
        turn_epoch: 2,
        channel: TurnChannel::VoiceCall,
        speaker: "partner".to_string(),
        text: "播报 B".to_string(),
        receipt: None,
    })
    .unwrap();
    sess.stop_request("req-b1").unwrap();
    assert!(!sess.state().playback_active);
    assert!(matches!(
        sess.submit_readonly_turn(ReadonlyTurnInput {
            project_id: "proj-B".to_string(),
            thread_id: "thread-9".to_string(),
            request_id: "req-b1".to_string(),
            turn_epoch: 2,
            channel: TurnChannel::VoiceCall,
            speaker: "partner".to_string(),
            text: "停止后继续播报".to_string(),
            receipt: None,
        }),
        Err(SessionControlError::StaleTurnEpoch { .. })
    ));
}

#[test]
fn contract_unified_session_positive_dev503_hydrate_begin_complete_cancel_and_steer() {
    use studio_gateway::unified_session::{CancelOutcome, SessionMessage, SteerOutcome};

    let mut sess = UnifiedSessionProjection::new("studio", "ws-1", "thr-1");
    sess.hydrate_from_persisted(
        "ws-1",
        "thr-1",
        vec![SessionMessage {
            seq: 10,
            project_id: "ws-1".to_string(),
            thread_id: "thr-1".to_string(),
            request_id: "m-10".to_string(),
            channel: TurnChannel::TextChat,
            speaker: "partner".to_string(),
            text: "persisted".to_string(),
            receipt: None,
        }],
        vec!["q-1".to_string()],
    );
    assert_eq!(sess.messages().len(), 1);
    assert!(!sess.is_busy());

    let ep = sess
        .begin_active_turn("ws-1", "thr-1", "req-live", None, TurnChannel::TextChat)
        .unwrap();
    assert!(sess.is_busy());
    sess.complete_active_turn(
        "ws-1",
        "thr-1",
        "req-live",
        ep,
        SessionMessage {
            seq: 11,
            project_id: "ws-1".to_string(),
            thread_id: "thr-1".to_string(),
            request_id: "req-live".to_string(),
            channel: TurnChannel::TextChat,
            speaker: "partner".to_string(),
            text: "done".to_string(),
            receipt: None,
        },
    )
    .unwrap();
    assert!(!sess.is_busy());
    assert_eq!(sess.messages().len(), 2);

    let ep2 = sess
        .begin_active_turn("ws-1", "thr-1", "req-2", None, TurnChannel::TextChat)
        .unwrap();
    assert_eq!(
        sess.cancel_active_or_queued("ws-1", "thr-1", Some("req-2"), Some(true)),
        CancelOutcome::Cancelled
    );
    assert!(!sess.is_busy());
    assert!(sess
        .complete_active_turn(
            "ws-1",
            "thr-1",
            "req-2",
            ep2,
            SessionMessage {
                seq: 12,
                project_id: "ws-1".to_string(),
                thread_id: "thr-1".to_string(),
                request_id: "req-2".to_string(),
                channel: TurnChannel::TextChat,
                speaker: "partner".to_string(),
                text: "late".to_string(),
                receipt: None,
            },
        )
        .is_err());

    sess.begin_active_turn("ws-1", "thr-1", "req-3", None, TurnChannel::TextChat)
        .unwrap();
    let steered = sess.steer_turn("ws-1", "thr-1", "req-4", false);
    assert!(matches!(steered, SteerOutcome::Steered { .. }));
    assert_eq!(
        sess.cancel_active_or_queued("ws-1", "thr-1", Some("q-1"), Some(true)),
        CancelOutcome::Cancelled
    );
}

#[test]
fn contract_unified_session_negative_dev503_stop_unknown_and_steer_refused_or_indeterminate() {
    use studio_gateway::unified_session::{CancelOutcome, SteerOutcome};

    let mut sess = UnifiedSessionProjection::new("studio", "ws-1", "thr-1");
    assert_eq!(
        sess.cancel_active_or_queued("ws-1", "thr-1", None, None),
        CancelOutcome::StopUnknown
    );
    assert!(matches!(
        sess.steer_turn("ws-1", "thr-1", "req-x", false),
        SteerOutcome::Indeterminate { .. }
    ));
    assert!(matches!(
        sess.steer_turn("ws-1", "thr-1", "req-x", true),
        SteerOutcome::Refused { ref reason } if reason == "estop_engaged"
    ));
    assert!(matches!(
        sess.steer_turn("ws-other", "thr-1", "req-x", false),
        SteerOutcome::Refused { ref reason } if reason == "scope_mismatch"
    ));
}
