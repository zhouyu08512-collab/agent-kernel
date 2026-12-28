use std::collections::BTreeMap;
use studio_glacier::egress_client::{
    encode_base64, normalize_for_secret_scan, scan_payload_for_secrets, EgressError,
};

const KEY: &str = "SuperSecretToken_9876543210";

fn env(value: &str) -> BTreeMap<String, String> {
    BTreeMap::from([("OPENAI_API_KEY".to_string(), value.to_string())])
}

fn shifted(text: &str, upper: u32, lower: u32, digit: u32) -> String {
    let at = |base: u32, c: char, first: char| {
        char::from_u32(base + (c as u32 - first as u32)).unwrap_or(c)
    };
    text.chars()
        .map(|c| match c {
            'A'..='Z' => at(upper, c, 'A'),
            'a'..='z' => at(lower, c, 'a'),
            '0'..='9' => at(digit, c, '0'),
            other => other,
        })
        .collect()
}

fn circled(text: &str) -> String {
    text.chars()
        .map(|c| match c {
            'A'..='Z' => char::from_u32(0x24B6 + (c as u32 - 'A' as u32)).unwrap(),
            'a'..='z' => char::from_u32(0x24D0 + (c as u32 - 'a' as u32)).unwrap(),
            '0' => '\u{24EA}',
            '1'..='9' => char::from_u32(0x2460 + (c as u32 - '1' as u32)).unwrap(),
            other => other,
        })
        .collect()
}

fn between(text: &str, hidden: char) -> String {
    text.chars().flat_map(|c| [c, hidden]).collect()
}

#[test]
fn contract_egress_client_negative_a_key_in_another_letter_style_is_still_found() {
    let bold = shifted(KEY, 0x1D400, 0x1D41A, 0x1D7CE);
    let mono = shifted(KEY, 0x1D670, 0x1D68A, 0x1D7F6);
    let bold_base64 = shifted(&encode_base64(KEY.as_bytes()), 0x1D400, 0x1D41A, 0x1D7CE);
    let mut disguised = vec![KEY.to_string(), bold, mono, circled(KEY), bold_base64];
    for hidden in [
        '\u{200B}',
        '\u{200E}',
        '\u{202E}',
        '\u{2063}',
        '\u{2069}',
        '\u{FE0F}',
        '\u{034F}',
        '\u{E0041}',
        '\u{3164}',
    ] {
        disguised.push(between(KEY, hidden));
    }
    for text in disguised {
        let found = scan_payload_for_secrets(&format!("请看 {text} 这一行"), &env(KEY));
        assert!(
            matches!(found, Err(EgressError::HighTierSecretDetected(_))),
            "{text}"
        );
    }

    let github = format!("ghp_{}", "a1B2".repeat(9));
    let styled = shifted(&github, 0x1D400, 0x1D41A, 0x1D7CE);
    assert!(scan_payload_for_secrets(&styled, &BTreeMap::new()).is_err());
    let pem = "\u{2212}----BEGIN\u{00A0}RSA PRIVATE KEY\u{2011}----";
    assert_eq!(
        scan_payload_for_secrets(pem, &BTreeMap::new()),
        Err(EgressError::PemPrivateKeyDropPayload)
    );
    // RATIONALE: a key that itself holds such characters has to match both as it is and in its plain form.
    for key in ["密码ＡＢＣ①②③-tail", "ﬁne-long-passphrase"] {
        assert!(scan_payload_for_secrets(&format!("x {key} y"), &env(key)).is_err());
        let plain = normalize_for_secret_scan(key);
        assert!(scan_payload_for_secrets(&plain, &env(key)).is_err());
    }
}

#[test]
fn contract_egress_client_positive_ordinary_text_in_many_scripts_passes() {
    let text = "第①步：把 x² 换成 𝑥₂，℃ 与 ½ 照写。‘引号’—破折号 “全角（括号）” é ñ ü 한국어 العربية‏ 👩‍💻 ✅\u{FE0F}";
    assert_eq!(scan_payload_for_secrets(text, &env(KEY)), Ok(()));
    for short in ["\u{200B}\u{200B}\u{200B}\u{200B}", "ＡＢＣＤ"] {
        assert_eq!(scan_payload_for_secrets("ABCD", &env(short)), Ok(()));
        assert!(scan_payload_for_secrets(&format!("x{short}"), &env(short)).is_err());
    }
    assert_eq!(
        normalize_for_secret_scan("正常中文 plain-ascii_1"),
        "正常中文 plain-ascii_1"
    );
}
