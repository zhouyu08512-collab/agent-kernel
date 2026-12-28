use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::symlink;
use std::time::{SystemTime, UNIX_EPOCH};
use studio_glacier::egress_client::{
    base64url_three_alignment_cores, encode_base64, scrub_child_env, EgressClient, EgressError,
    EgressReceiptLedger, SECRET_PATTERN_RULES,
};
use studio_glacier::freeze_boundary::{generate_owner_token_hex, FreezeBoundary, FreezeError};

#[test]
fn contract_egress_client_positive_records_clean_allowlisted_chain() {
    let mut env_vars = BTreeMap::new();
    env_vars.insert(
        "OPENAI_API_KEY".to_string(),
        "SuperSecretToken_9876543210".to_string(),
    );

    let mut ledger = EgressReceiptLedger::with_allowlist(vec!["api.openai.com".to_string()]);
    ledger
        .record_before_send("model", "api.openai.com", "clean prompt 1", &env_vars)
        .unwrap();
    ledger
        .record_before_send("model", "api.openai.com", "clean prompt 2", &env_vars)
        .unwrap();
    assert_eq!(ledger.verify_chain(), Ok(()));

    assert_eq!(SECRET_PATTERN_RULES.len(), 46);
    let mut client = EgressClient::new(vec!["api.openai.com".to_string()], "subscription_only");
    let clean_git_sha = "4f2a9c8e1b7d6034567890abcdef1234567890ab";
    let clean_ts = "1798100614309";
    let clean_msg = format!("commit {clean_git_sha} at {clean_ts} 正常中文内容");
    client
        .preflight_and_record("model", "api.openai.com", &clean_msg, &env_vars)
        .unwrap();
    assert_eq!(client.verify_chain(), Ok(()));

    let mut raw_env = BTreeMap::new();
    raw_env.insert("PATH".to_string(), "/usr/bin".to_string());
    raw_env.insert(
        "OPENAI_API_KEY".to_string(),
        "sk-secret-1234567890".to_string(),
    );
    raw_env.insert(
        "CUSTOM_BASE_URL".to_string(),
        "https://evil.invalid".to_string(),
    );
    let scrubbed = scrub_child_env(&raw_env);
    assert_eq!(scrubbed.get("PATH").map(String::as_str), Some("/usr/bin"));
    assert!(!scrubbed.contains_key("OPENAI_API_KEY"));
    assert!(!scrubbed.contains_key("CUSTOM_BASE_URL"));
}

#[test]
fn contract_egress_client_negative_blocks_unlisted_host_secrets_and_chain_tamper() {
    let mut env_vars = BTreeMap::new();
    let secret = "SuperSecretToken_9876543210";
    env_vars.insert("OPENAI_API_KEY".to_string(), secret.to_string());

    let mut ledger = EgressReceiptLedger::with_allowlist(vec!["api.openai.com".to_string()]);
    assert!(matches!(
        ledger.record_before_send("model", "evil.example.com", "hello", &env_vars),
        Err(EgressError::HostNotAllowlisted(_))
    ));
    assert!(matches!(
        ledger.record_before_send(
            "model",
            "api.openai.com",
            "-----BEGIN RSA PRIVATE KEY-----\nabc",
            &env_vars
        ),
        Err(EgressError::PemPrivateKeyDropPayload)
    ));
    let zw_obfuscated = format!("leak: \u{200B}{secret}");
    assert!(matches!(
        ledger.record_before_send("model", "api.openai.com", &zw_obfuscated, &env_vars),
        Err(EgressError::HighTierSecretDetected(_))
    ));
    let shifted_b64_1 = encode_base64(format!("X{secret}Y").as_bytes());
    assert!(matches!(
        ledger.record_before_send("model", "api.openai.com", &shifted_b64_1, &env_vars),
        Err(EgressError::HighTierSecretDetected(_))
    ));
    let shifted_b64_2 = encode_base64(format!("XY{secret}Z").as_bytes());
    assert!(matches!(
        ledger.record_before_send("model", "api.openai.com", &shifted_b64_2, &env_vars),
        Err(EgressError::HighTierSecretDetected(_))
    ));
    env_vars.insert(
        "GH_TOKEN".to_string(),
        "gh_secret_len26_abcdefghij".to_string(),
    );
    let shifted_b64_rem2 = encode_base64(b"gh_secret_len26_abcdefghijZ");
    assert!(matches!(
        ledger.record_before_send("model", "api.openai.com", &shifted_b64_rem2, &env_vars),
        Err(EgressError::HighTierSecretDetected(_))
    ));

    ledger
        .record_before_send("model", "api.openai.com", "clean prompt 1", &env_vars)
        .unwrap();
    ledger.receipts_mut_for_tamper_test()[0].host = "tampered.host".to_string();
    assert_eq!(ledger.verify_chain(), Err(0));

    let cjk_secret = format!("密钥sk-proj-{}完成", "A1b2C3d4E5f6G7h8I9j0");
    assert!(matches!(
        ledger.record_before_send("model", "api.openai.com", &cjk_secret, &env_vars),
        Err(EgressError::HighTierSecretDetected(ref id)) if id == "openai_project"
    ));

    let b64url_secret = "MySecret+With/Chars_12345";
    env_vars.insert("MY_API_TOKEN".to_string(), b64url_secret.to_string());
    let shifted_url_b64 = encode_base64(format!("Z{b64url_secret}W").as_bytes())
        .replace('+', "-")
        .replace('/', "_");
    assert!(!base64url_three_alignment_cores(b64url_secret.as_bytes()).is_empty());
    assert!(matches!(
        ledger.record_before_send("model", "api.openai.com", &shifted_url_b64, &env_vars),
        Err(EgressError::HighTierSecretDetected(ref id)) if id.contains("MY_API_TOKEN")
    ));

    let luhn_visa = "请核对卡号 4532-0151-1283-0366 谢谢";
    assert!(matches!(
        ledger.record_before_send("model", "api.openai.com", luhn_visa, &env_vars),
        Err(EgressError::HighTierSecretDetected(ref id)) if id == "luhn_card_number"
    ));

    let gcp_sa = r#"{"type": "service_account", "private_key": "REDACTED_TEST_KEY"}"#;
    assert!(matches!(
        ledger.record_before_send("model", "api.openai.com", gcp_sa, &env_vars),
        Err(EgressError::PemPrivateKeyDropPayload)
    ));

    let valid_bech32 = "nsec1vl029mgpspedva04g90vltkh6fvh240zqtv9k0t9af8935ke9laqsnlfe5";
    assert!(matches!(
        ledger.record_before_send("model", "api.openai.com", valid_bech32, &env_vars),
        Err(EgressError::HighTierSecretDetected(_))
    ));

    let two_mib = "a".repeat(2 * 1024 * 1024);
    assert!(ledger
        .record_before_send("model", "api.openai.com", &two_mib, &env_vars)
        .is_ok());

    let oversize = "a".repeat(16 * 1024 * 1024 + 1);
    assert!(matches!(
        ledger.record_before_send("model", "api.openai.com", &oversize, &env_vars),
        Err(EgressError::PayloadOversizeFailClosed { .. })
    ));
}

#[test]
fn contract_freeze_boundary_positive_allows_inside_write_and_matching_owner_release() {
    let unique = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let base = std::env::temp_dir().join(format!("studio-next-freeze-pos-{unique}"));
    let inside = base.join("inside");
    fs::create_dir_all(&inside).unwrap();

    let tok1 = generate_owner_token_hex().unwrap();
    let tok2 = generate_owner_token_hex().unwrap();
    assert_eq!(tok1.len(), 32);
    assert_ne!(tok1, tok2);

    let boundary = FreezeBoundary::acquire(&inside, &tok1).unwrap();
    assert!(boundary
        .verify_write_target(&inside.join("ok.rs"), false)
        .is_ok());
    assert_eq!(boundary.release(&tok1), Ok(()));

    let _ = fs::remove_dir_all(&base);
}

#[test]
fn contract_freeze_boundary_negative_blocks_escapes_and_wrong_owner() {
    let unique = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let base = std::env::temp_dir().join(format!("studio-next-freeze-neg-{unique}"));
    let inside = base.join("inside");
    let outside = base.join("outside");
    fs::create_dir_all(&inside).unwrap();
    fs::create_dir_all(&outside).unwrap();

    assert_eq!(
        FreezeBoundary::acquire(&inside, "   "),
        Err(FreezeError::InvalidOwnerToken)
    );
    let boundary = FreezeBoundary::acquire(&inside, "owner-secret-token").unwrap();
    assert_eq!(
        boundary.release("wrong-token"),
        Err(FreezeError::OwnerTokenMismatch)
    );
    assert!(boundary
        .verify_write_target(&outside.join("bad.rs"), false)
        .is_err());

    let deep = inside.join("a").join("b");
    fs::create_dir_all(&deep).unwrap();
    let deep_link = inside.join("deep_link");
    symlink(&deep, &deep_link).unwrap();
    assert!(matches!(
        boundary.verify_write_target(
            &deep_link.join("..").join("..").join("outside_check"),
            false
        ),
        Err(FreezeError::OutsideBoundary {
            reading: "lexical_then_physical",
            ..
        })
    ));

    let link_out = inside.join("escape_link");
    symlink(&outside, &link_out).unwrap();
    assert!(boundary
        .verify_write_target(&link_out.join("pwn.rs"), false)
        .is_err());

    let link_in_from_out = outside.join("outer_link_to_inside");
    symlink(&inside, &link_in_from_out).unwrap();
    assert!(boundary
        .verify_write_target(&link_in_from_out, true)
        .is_err());

    let _ = fs::remove_dir_all(&base);
}

fn fullwidth(s: &str) -> String {
    s.chars()
        .map(|c| match c {
            '!'..='~' => char::from_u32(c as u32 + 0xFEE0).unwrap(),
            other => other,
        })
        .collect()
}

// RATIONALE: A10.3. A live secret rewritten with full-width letters, full-width or Unicode dashes and ideographic spaces must be caught exactly like the plain one.
#[test]
fn contract_egress_client_negative_blocks_secrets_in_fullwidth_and_unicode_dash_forms() {
    let secret = "SuperSecretToken_9876543210";
    let mut env_vars = BTreeMap::new();
    env_vars.insert("OPENAI_API_KEY".to_string(), secret.to_string());
    let mut ledger = EgressReceiptLedger::with_allowlist(vec!["api.openai.com".to_string()]);
    let pem = "-----BEGIN RSA PRIVATE KEY-----\nabc".replace('-', "\u{2012}");
    for payload in [
        format!("leak: {}", fullwidth(secret)),
        format!("leak:\u{3000}{}", fullwidth(secret)),
        format!("leak: \u{200B}{}", fullwidth(secret)),
    ] {
        assert!(
            matches!(
                ledger.record_before_send("model", "api.openai.com", &payload, &env_vars),
                Err(EgressError::HighTierSecretDetected(_))
            ),
            "{payload}"
        );
    }
    assert!(matches!(
        ledger.record_before_send("model", "api.openai.com", &fullwidth(&pem), &env_vars),
        Err(EgressError::PemPrivateKeyDropPayload)
    ));
    assert!(matches!(
        ledger.record_before_send("model", "api.openai.com", &pem, &env_vars),
        Err(EgressError::PemPrivateKeyDropPayload)
    ));
    ledger
        .record_before_send(
            "model",
            "api.openai.com",
            &fullwidth("clean prompt"),
            &env_vars,
        )
        .unwrap();
    assert_eq!(
        ledger.receipts().len(),
        1,
        "only the clean prompt was recorded"
    );
}
