use serde_json::{json, Value};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::Arc;
use studio_gateway::account_vault::{AccountVault, AccountVendor, CreateAccountRequest};
use studio_gateway::live_adapters::OfficialCliInventory;
use studio_gateway::official_quota::{query_official_quota, read_stream_pools, PoolReading};
use studio_gateway::quota_and_attribution::{
    AsyncQuotaRegistry, QuotaSignalSource, SlotAvailability, SlotDispatchDecision,
    USED_UP_RECHECK_MS,
};
use studio_glacier::estop_controller::DirectEStopController;

fn ask(tag: &str, vendor: AccountVendor, program: &str) -> Result<Vec<PoolReading>, &'static str> {
    let dir = PathBuf::from(format!(
        "/tmp/sn-official-quota-{tag}-{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let bin = dir.join("vendor");
    fs::write(&bin, program).unwrap();
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
    let mut inventory = OfficialCliInventory::discover();
    inventory.codex.binary_path = Some(bin.clone());
    inventory.agy_acp.binary_path = Some(bin);
    let mut vault = AccountVault::open(&dir).unwrap();
    vault
        .create_account(
            CreateAccountRequest {
                slot_id: "one".to_string(),
                label: String::new(),
                vendor,
                use_default_host_home: vendor == AccountVendor::Antigravity,
                custom_api: None,
                api_key: None,
            },
            1,
        )
        .unwrap();
    let command = vault.prepare_quota_query("one", &inventory).unwrap();
    let answer = query_official_quota(&command, &Arc::new(DirectEStopController::new(0)));
    assert_eq!(vault.external_cli_invocations(), 1);
    fs::remove_dir_all(&dir).unwrap();
    answer
}

fn fake_codex(answer: &Value) -> String {
    format!(
        r#"#!/usr/bin/env python3
import json, sys
print("starting up", flush=True)
seen = []
for raw in sys.stdin:
    msg = json.loads(raw)
    seen.append(msg["method"])
    if msg["method"] == "initialize":
        print(json.dumps({{"id": msg["id"], "result": {{"userAgent": "x"}}}}), flush=True)
    elif msg["method"] == "account/rateLimits/read":
        assert seen == ["initialize", "initialized", "account/rateLimits/read"]
        print(json.dumps({{"method": "account/updated", "params": {{}}}}), flush=True)
        print(json.dumps({{"id": msg["id"], **json.loads({:?})}}), flush=True)
"#,
        answer.to_string()
    )
}

fn pools(readings: &[PoolReading]) -> Vec<(&str, Option<u8>, Option<u64>)> {
    readings
        .iter()
        .map(|r| (r.pool_id.as_str(), r.remaining_percent, r.reset_epoch_ms))
        .collect()
}

fn codex_limits() -> Value {
    json!({"rateLimits": {
        "limitId": "codex",
        "primary": {"usedPercent": 41, "windowDurationMins": 300, "resetsAt": 1_800_000_000},
        "secondary": {"usedPercent": 100, "windowDurationMins": 10080, "resetsAt": 1_800_500_000},
        "credits": {"hasCredits": false, "unlimited": false, "balance": "0"}
    }})
}

#[test]
fn contract_official_quota_positive_codex_answers_both_windows() {
    let got = ask(
        "codex",
        AccountVendor::Codex,
        &fake_codex(&json!({ "result": codex_limits() })),
    )
    .unwrap();
    assert_eq!(
        pools(&got),
        [
            ("window_5h", Some(59), Some(1_800_000_000_000)),
            ("window_weekly", Some(0), Some(1_800_500_000_000))
        ]
    );
}

#[test]
fn contract_official_quota_negative_refusal_and_odd_answers_are_never_numbers() {
    let codex = |tag: &str, answer: Value| ask(tag, AccountVendor::Codex, &fake_codex(&answer));
    assert_eq!(
        codex(
            "refused",
            json!({"error": {"code": -32600, "message": "authentication required"}})
        ),
        Err("quota_query_refused_by_vendor")
    );
    assert_eq!(
        codex("odd", json!({"result": {"limits": 3}})),
        Err("quota_answer_unrecognised")
    );
    assert_eq!(
        codex(
            "empty",
            json!({"result": {"rateLimits": {"primary": null, "secondary": null}}})
        ),
        Err("quota_not_reported")
    );
    assert_eq!(
        ask("codex-dies", AccountVendor::Codex, "#!/bin/sh\nexit 1\n"),
        Err("quota_query_failed")
    );

    let agy = |tag: &str, text: &str| {
        ask(
            tag,
            AccountVendor::Antigravity,
            &format!("#!/bin/sh\ncat <<'EOF'\n{text}\nEOF\n"),
        )
    };
    assert_eq!(
        agy("agy-text", "Gemini Models 81%"),
        Err("quota_answer_unrecognised")
    );
    assert_eq!(
        agy(
            "agy-shape",
            r#"{"groups":[{"buckets":[{"id":"gemini-5h","remaining_fraction":1}]}]}"#
        ),
        Err("quota_answer_unrecognised")
    );
    assert_eq!(
        agy("agy-none", r#"{"command":{"data":{"groups":[]}}}"#),
        Err("quota_not_reported")
    );
    assert_eq!(
        ask(
            "agy-quiet",
            AccountVendor::Antigravity,
            "#!/bin/sh\nexit 1\n"
        ),
        Err("quota_query_failed")
    );
}

#[test]
fn contract_official_quota_positive_agy_shows_the_tighter_window_of_each_group() {
    let answer = json!({"status": "SUCCESS", "num_turns": 0, "command": {"name": "usage", "data": {"groups": [
        {"name": "Gemini Models", "buckets": [
            {"id": "gemini-weekly", "window": "weekly", "remaining_fraction": 0.718, "reset_time": "2026-12-20T14:38:34Z"},
            {"id": "gemini-5h", "window": "5h", "remaining_fraction": 1, "reset_time": "1970-01-01T00:00:00Z"},
            {"id": "gemini-argon-wtu-weekly", "window": "weekly", "remaining_fraction": 0, "reset_time": "2026-12-20T14:38:34Z"}
        ]},
        {"name": "Claude and GPT models", "buckets": [
            {"id": "3p-weekly", "window": "weekly", "remaining_fraction": 1},
            {"id": "3p-5h", "window": "5h", "remaining_fraction": 0.004},
            {"id": "$(bad id)", "window": "5h", "remaining_fraction": 0},
            {"id": "no-number", "window": "5h", "remaining_fraction": null}
        ]}
    ]}}});
    let got = ask(
        "agy",
        AccountVendor::Antigravity,
        &format!(
            "#!/bin/sh\n[ \"$*\" = 'usage --json' ] || exit 9\ncat <<'EOF'\n{answer:#}\nEOF\n"
        ),
    )
    .unwrap();
    assert_eq!(
        pools(&got),
        [
            ("gemini_models", Some(72), Some(1_797_777_514_000)),
            (
                "extra:gemini-argon-wtu-weekly",
                Some(0),
                Some(1_797_777_514_000)
            ),
            ("claude_gpt", Some(1), None)
        ]
    );
    assert_eq!(got[0].pool_label, "Gemini Models · Weekly");
    assert_eq!(got[2].pool_label, "Claude & GPT · 5h");
}

#[test]
fn contract_official_quota_positive_replies_carry_limits_in_the_vendor_format() {
    assert_eq!(read_stream_pools(&codex_limits()).len(), 2);
    let claude = |info: Value| {
        read_stream_pools(&json!({"type": "rate_limit_event", "rate_limit_info": info}))
    };
    let warned = claude(
        json!({"status": "allowed_warning", "rateLimitType": "seven_day", "utilization": 0.83, "resetsAt": 1_800_000_000}),
    );
    assert_eq!(
        pools(&warned),
        [("window_weekly", Some(17), Some(1_800_000_000_000))]
    );
    let plain = claude(
        json!({"status": "allowed", "rateLimitType": "five_hour", "resetsAt": 1_800_000_000}),
    );
    assert_eq!(
        pools(&plain),
        [("window_5h", None, Some(1_800_000_000_000))]
    );
    for nothing in [
        json!({"status": "allowed", "rateLimitType": "overage", "utilization": 1}),
        json!({"status": "allowed"}),
    ] {
        assert!(claude(nothing).is_empty());
    }
    for message in [
        json!({"remaining": 88}),
        json!({"rateLimits": {"limitId": "codex_other", "primary": {"usedPercent": 100, "windowDurationMins": 300}}}),
        json!({"rateLimits": null}),
    ] {
        assert!(read_stream_pools(&message).is_empty(), "{message}");
    }
}

fn reading(pool: &str, left: Option<u8>, reset: Option<u64>) -> PoolReading {
    PoolReading {
        pool_id: pool.to_string(),
        pool_label: pool.to_string(),
        remaining_percent: left,
        reset_epoch_ms: reset,
    }
}

fn blocked(quota: &AsyncQuotaRegistry, slot: &str, model: Option<&str>, now: u64) -> bool {
    quota.evaluate_slot_dispatch(slot, model, now) != SlotDispatchDecision::AllowDispatch
}

#[test]
fn contract_official_quota_negative_a_used_up_group_stops_only_its_own_models() {
    let mut quota = AsyncQuotaRegistry::default();
    let source = QuotaSignalSource::OfficialCliRefresh;
    quota.ingest_readings(
        "agy",
        "antigravity",
        source,
        vec![
            reading("gemini_models", Some(60), None),
            reading("claude_gpt", Some(0), Some(9_000)),
            reading("extra:gemini-argon-wtu-weekly", Some(0), Some(9_000)),
        ],
        1_000,
    );
    assert!(blocked(&quota, "agy", Some("Claude-Opus-5-5"), 2_000));
    assert!(blocked(&quota, "agy", Some("gpt-oss-120b"), 2_000));
    assert!(!blocked(&quota, "agy", Some("claude-opus-5-5"), 9_001));
    assert!(!blocked(&quota, "agy", Some("gemini-4-neon"), 2_000));
    assert!(!blocked(&quota, "agy", None, 2_000));
    quota.ingest_readings(
        "agy",
        "antigravity",
        source,
        vec![reading("gemini_models", Some(0), Some(8_000))],
        2_000,
    );
    assert!(blocked(&quota, "agy", None, 3_000));

    quota.ingest_readings(
        "cc",
        "claude",
        QuotaSignalSource::StreamPush,
        vec![reading("seven_day_opus", Some(0), Some(9_000))],
        1_000,
    );
    assert!(blocked(&quota, "cc", Some("claude-opus-5-5"), 2_000));
    assert!(!blocked(&quota, "cc", Some("claude-sonnet-5-5"), 2_000));
    assert!(!blocked(&quota, "cc", None, 2_000));

    quota.ingest_readings(
        "cx",
        "codex",
        source,
        read_stream_pools(&codex_limits()),
        1_000,
    );
    assert!(blocked(&quota, "cx", Some("gpt-6-luna"), 1_800_000_000_000));
}

#[test]
fn contract_official_quota_negative_an_old_percentage_does_not_survive_its_window() {
    let mut quota = AsyncQuotaRegistry::default();
    let mut push = |left, reset, now| {
        quota.ingest_readings(
            "cc",
            "claude",
            QuotaSignalSource::StreamPush,
            vec![reading("window_5h", left, reset)],
            now,
        );
        blocked(&quota, "cc", Some("claude-opus-5-5"), now)
    };
    assert!(push(Some(0), Some(10_000), 1_000));
    assert!(push(None, Some(10_000), 2_000));
    assert!(!push(None, Some(20_000), 11_000));
    assert!(!push(None, Some(20_000), 12_000));

    let mut quota = AsyncQuotaRegistry::default();
    quota.ingest_readings(
        "cx",
        "codex",
        QuotaSignalSource::OfficialCliRefresh,
        vec![reading("window_5h", Some(3), Some(10_000))],
        1_000,
    );
    let shown = |now| {
        let tree = quota.build_hierarchy(&[], now);
        let pools = &tree.vendors[0].accounts[0].pools;
        pools[0].remaining_percent
    };
    assert_eq!(shown(9_999), Some(3));
    assert_eq!(shown(10_000), None);
}

#[test]
fn contract_official_quota_positive_a_failed_refresh_keeps_its_reason_and_a_deleted_account_is_gone(
) {
    let mut quota = AsyncQuotaRegistry::default();
    quota.bind_account_identity_with_vendor("cx", "codex", "id");
    quota.finish_single_flight_refresh("cx", Err("quota_query_refused_by_vendor"), 1_000);
    let node = |quota: &AsyncQuotaRegistry| {
        quota
            .build_hierarchy(&[], 2_000)
            .vendors
            .into_iter()
            .flat_map(|v| v.accounts)
            .next()
    };
    let failed = node(&quota).unwrap();
    assert_eq!(
        failed.last_refresh_error.as_deref(),
        Some("quota_query_refused_by_vendor")
    );
    quota.finish_single_flight_refresh("cx", Ok(()), 1_500);
    let healthy = node(&quota).unwrap();
    assert_eq!(healthy.last_refresh_error, None);
    assert_eq!(healthy.availability, SlotAvailability::Healthy);
    quota.ingest_readings(
        "cx",
        "codex",
        QuotaSignalSource::OfficialCliRefresh,
        vec![reading("window_5h", Some(0), None)],
        1_600,
    );
    quota.forget_account("cx");
    assert_eq!(node(&quota), None);
    assert!(!blocked(&quota, "cx", None, 2_000));
}

#[test]
fn contract_official_quota_positive_used_up_without_a_reset_time_is_asked_again_later() {
    let mut quota = AsyncQuotaRegistry::default();
    let say_used_up = |quota: &mut AsyncQuotaRegistry, reset, now| {
        quota.ingest_readings(
            "cl",
            "claude",
            QuotaSignalSource::OfficialCliRefresh,
            vec![reading("window_5h", Some(0), reset)],
            now,
        );
    };
    let shown = |quota: &AsyncQuotaRegistry, now| {
        let node = quota.build_hierarchy(&[], now).vendors[0].accounts[0].clone();
        let pool = node.pools.iter().find(|p| p.pool_id == "window_5h");
        let pool = pool.unwrap();
        (pool.remaining_percent, pool.exhausted, node.availability)
    };
    let opus = Some("claude-opus");
    say_used_up(&mut quota, None, 1_000);
    let again = 1_000 + USED_UP_RECHECK_MS;
    assert!(blocked(&quota, "cl", opus, again - 1));
    assert_eq!(
        shown(&quota, again - 1),
        (Some(0), true, SlotAvailability::StrictWaitExhausted)
    );
    assert!(!blocked(&quota, "cl", opus, again));
    assert_eq!(
        shown(&quota, again),
        (None, false, SlotAvailability::Healthy)
    );

    say_used_up(&mut quota, None, again);
    assert!(blocked(&quota, "cl", opus, again + USED_UP_RECHECK_MS - 1));

    let reset = again + 10 * USED_UP_RECHECK_MS;
    say_used_up(&mut quota, Some(reset), again + 1);
    assert!(blocked(&quota, "cl", opus, reset - 1));
    assert!(!blocked(&quota, "cl", opus, reset));
}
