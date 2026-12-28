use icu_normalizer::ComposingNormalizerBorrowed;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const MAX_EGRESS_SCAN_BYTES: usize = 16 * 1024 * 1024;
const CREDENTIAL_NAME_MARKERS: &[&str] = &[
    "KEY", "TOKEN", "SECRET", "PASSWORD", "PASSWD", "APIKEY", "_PWD", "AUTH", "COOKIE", "SESSION",
];
const SCRUB_ENV_EXACT_BLOCKLIST: &[&str] = &["AWS_SESSION_TOKEN", "GITHUB_TOKEN", "GH_TOKEN"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SecretCharset {
    AsciiToken,
    UpperAlnum,
    Base64Url,
    Bech32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SecretPatternRule {
    pub id: &'static str,
    pub prefix: &'static str,
    pub min_tail_len: usize,
    pub charset: SecretCharset,
}

pub const SECRET_PATTERN_RULES: &[SecretPatternRule] = &[
    SecretPatternRule {
        id: "openai_project",
        prefix: "sk-proj-",
        min_tail_len: 16,
        charset: SecretCharset::Base64Url,
    },
    SecretPatternRule {
        id: "openai_svcacct",
        prefix: "sk-svcacct-",
        min_tail_len: 16,
        charset: SecretCharset::Base64Url,
    },
    SecretPatternRule {
        id: "openai_admin",
        prefix: "sk-admin-",
        min_tail_len: 16,
        charset: SecretCharset::Base64Url,
    },
    SecretPatternRule {
        id: "anthropic_api03",
        prefix: "sk-ant-api03-",
        min_tail_len: 16,
        charset: SecretCharset::Base64Url,
    },
    SecretPatternRule {
        id: "anthropic_oat01",
        prefix: "sk-ant-oat01-",
        min_tail_len: 16,
        charset: SecretCharset::Base64Url,
    },
    SecretPatternRule {
        id: "anthropic_ort01",
        prefix: "sk-ant-ort01-",
        min_tail_len: 16,
        charset: SecretCharset::Base64Url,
    },
    SecretPatternRule {
        id: "anthropic_generic",
        prefix: "sk-ant-",
        min_tail_len: 12,
        charset: SecretCharset::Base64Url,
    },
    SecretPatternRule {
        id: "aws_access_akia",
        prefix: "AKIA",
        min_tail_len: 16,
        charset: SecretCharset::UpperAlnum,
    },
    SecretPatternRule {
        id: "aws_access_asia",
        prefix: "ASIA",
        min_tail_len: 16,
        charset: SecretCharset::UpperAlnum,
    },
    SecretPatternRule {
        id: "aws_access_abia",
        prefix: "ABIA",
        min_tail_len: 16,
        charset: SecretCharset::UpperAlnum,
    },
    SecretPatternRule {
        id: "aws_access_acca",
        prefix: "ACCA",
        min_tail_len: 16,
        charset: SecretCharset::UpperAlnum,
    },
    SecretPatternRule {
        id: "github_pat_classic",
        prefix: "ghp_",
        min_tail_len: 20,
        charset: SecretCharset::AsciiToken,
    },
    SecretPatternRule {
        id: "github_oauth",
        prefix: "gho_",
        min_tail_len: 20,
        charset: SecretCharset::AsciiToken,
    },
    SecretPatternRule {
        id: "github_user",
        prefix: "ghu_",
        min_tail_len: 20,
        charset: SecretCharset::AsciiToken,
    },
    SecretPatternRule {
        id: "github_server",
        prefix: "ghs_",
        min_tail_len: 20,
        charset: SecretCharset::AsciiToken,
    },
    SecretPatternRule {
        id: "github_refresh",
        prefix: "ghr_",
        min_tail_len: 20,
        charset: SecretCharset::AsciiToken,
    },
    SecretPatternRule {
        id: "github_fine_grained",
        prefix: "github_pat_",
        min_tail_len: 20,
        charset: SecretCharset::Base64Url,
    },
    SecretPatternRule {
        id: "google_api_key",
        prefix: "AIza",
        min_tail_len: 20,
        charset: SecretCharset::Base64Url,
    },
    SecretPatternRule {
        id: "google_oauth_secret",
        prefix: "GOCSPX-",
        min_tail_len: 16,
        charset: SecretCharset::Base64Url,
    },
    SecretPatternRule {
        id: "google_oauth_access",
        prefix: "ya29.",
        min_tail_len: 20,
        charset: SecretCharset::Base64Url,
    },
    SecretPatternRule {
        id: "stripe_secret_live",
        prefix: "sk_live_",
        min_tail_len: 16,
        charset: SecretCharset::AsciiToken,
    },
    SecretPatternRule {
        id: "stripe_restricted_live",
        prefix: "rk_live_",
        min_tail_len: 16,
        charset: SecretCharset::AsciiToken,
    },
    SecretPatternRule {
        id: "stripe_webhook",
        prefix: "whsec_",
        min_tail_len: 16,
        charset: SecretCharset::Base64Url,
    },
    SecretPatternRule {
        id: "slack_bot",
        prefix: "xoxb-",
        min_tail_len: 16,
        charset: SecretCharset::Base64Url,
    },
    SecretPatternRule {
        id: "slack_user",
        prefix: "xoxp-",
        min_tail_len: 16,
        charset: SecretCharset::Base64Url,
    },
    SecretPatternRule {
        id: "slack_app",
        prefix: "xapp-",
        min_tail_len: 16,
        charset: SecretCharset::Base64Url,
    },
    SecretPatternRule {
        id: "slack_workspace",
        prefix: "xoxa-",
        min_tail_len: 16,
        charset: SecretCharset::Base64Url,
    },
    SecretPatternRule {
        id: "slack_refresh",
        prefix: "xoxr-",
        min_tail_len: 16,
        charset: SecretCharset::Base64Url,
    },
    SecretPatternRule {
        id: "huggingface_token",
        prefix: "hf_",
        min_tail_len: 20,
        charset: SecretCharset::AsciiToken,
    },
    SecretPatternRule {
        id: "npm_token",
        prefix: "npm_",
        min_tail_len: 20,
        charset: SecretCharset::AsciiToken,
    },
    SecretPatternRule {
        id: "pypi_token",
        prefix: "pypi-",
        min_tail_len: 20,
        charset: SecretCharset::Base64Url,
    },
    SecretPatternRule {
        id: "gitlab_pat",
        prefix: "glpat-",
        min_tail_len: 16,
        charset: SecretCharset::Base64Url,
    },
    SecretPatternRule {
        id: "gitlab_runner",
        prefix: "glrt-",
        min_tail_len: 16,
        charset: SecretCharset::Base64Url,
    },
    SecretPatternRule {
        id: "sendgrid_key",
        prefix: "SG.",
        min_tail_len: 20,
        charset: SecretCharset::Base64Url,
    },
    SecretPatternRule {
        id: "databricks_pat",
        prefix: "dapi",
        min_tail_len: 24,
        charset: SecretCharset::AsciiToken,
    },
    SecretPatternRule {
        id: "digitalocean_pat",
        prefix: "dop_v1_",
        min_tail_len: 20,
        charset: SecretCharset::AsciiToken,
    },
    SecretPatternRule {
        id: "digitalocean_oauth",
        prefix: "doo_v1_",
        min_tail_len: 20,
        charset: SecretCharset::AsciiToken,
    },
    SecretPatternRule {
        id: "linear_api",
        prefix: "lin_api_",
        min_tail_len: 20,
        charset: SecretCharset::AsciiToken,
    },
    SecretPatternRule {
        id: "perplexity_api",
        prefix: "pplx-",
        min_tail_len: 20,
        charset: SecretCharset::AsciiToken,
    },
    SecretPatternRule {
        id: "groq_api",
        prefix: "gsk_",
        min_tail_len: 20,
        charset: SecretCharset::AsciiToken,
    },
    SecretPatternRule {
        id: "xai_api",
        prefix: "xai-",
        min_tail_len: 20,
        charset: SecretCharset::Base64Url,
    },
    SecretPatternRule {
        id: "supabase_pat",
        prefix: "sbp_",
        min_tail_len: 20,
        charset: SecretCharset::AsciiToken,
    },
    SecretPatternRule {
        id: "vault_service",
        prefix: "hvs.",
        min_tail_len: 16,
        charset: SecretCharset::Base64Url,
    },
    SecretPatternRule {
        id: "vault_batch",
        prefix: "hvb.",
        min_tail_len: 16,
        charset: SecretCharset::Base64Url,
    },
    SecretPatternRule {
        id: "age_secret_key",
        prefix: "AGE-SECRET-KEY-1",
        min_tail_len: 32,
        charset: SecretCharset::Bech32,
    },
    SecretPatternRule {
        id: "nostr_nsec",
        prefix: "nsec1",
        min_tail_len: 32,
        charset: SecretCharset::Bech32,
    },
];

fn is_credential_env_name(upper: &str) -> bool {
    if upper.contains("PUBLIC") {
        return false;
    }
    CREDENTIAL_NAME_MARKERS.iter().any(|m| upper.contains(m))
        || upper.split('_').any(|seg| seg == "PAT")
}

pub fn scrub_child_env(raw_env: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    let mut clean = BTreeMap::new();
    for (k, v) in raw_env {
        let upper = k.to_ascii_uppercase();
        if SCRUB_ENV_EXACT_BLOCKLIST.iter().any(|b| *b == upper) {
            continue;
        }
        if is_credential_env_name(&upper) || upper.ends_with("_BASE_URL") {
            continue;
        }
        clean.insert(k.clone(), v.clone());
    }
    clean
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EgressError {
    PayloadOversizeFailClosed { bytes: usize, max_bytes: usize },
    PemPrivateKeyDropPayload,
    HighTierSecretDetected(String),
    HostNotAllowlisted(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EgressReceipt {
    pub seq: u64,
    pub sink: String,
    pub host: String,
    pub payload_bytes: usize,
    pub payload_sha256: String,
    pub prev_receipt_sha256: String,
    pub receipt_sha256: String,
}

#[derive(Debug, Default)]
pub struct EgressReceiptLedger {
    allowlisted_hosts: Vec<String>,
    receipts: Vec<EgressReceipt>,
}

impl EgressReceiptLedger {
    pub fn with_allowlist(hosts: Vec<String>) -> Self {
        Self {
            allowlisted_hosts: hosts,
            receipts: Vec::new(),
        }
    }

    pub fn allowlisted_hosts(&self) -> &[String] {
        &self.allowlisted_hosts
    }

    pub fn receipts(&self) -> &[EgressReceipt] {
        &self.receipts
    }

    pub fn receipts_mut_for_tamper_test(&mut self) -> &mut [EgressReceipt] {
        &mut self.receipts
    }

    pub fn record_before_send(
        &mut self,
        sink: &str,
        host: &str,
        payload: &str,
        env_vars: &BTreeMap<String, String>,
    ) -> Result<EgressReceipt, EgressError> {
        validate_egress_target_and_payload(&self.allowlisted_hosts, host, payload, env_vars)?;

        let prev = self
            .receipts
            .last()
            .map(|r| r.receipt_sha256.clone())
            .unwrap_or_default();
        let seq = (self.receipts.len() as u64) + 1;
        let payload_sha256 = sha256_hex(payload.as_bytes());
        let canonical = format!(
            "{seq}|{sink}|{host}|{}|{payload_sha256}|{prev}",
            payload.len()
        );
        let receipt_sha256 = sha256_hex(canonical.as_bytes());
        let receipt = EgressReceipt {
            seq,
            sink: sink.to_string(),
            host: host.to_string(),
            payload_bytes: payload.len(),
            payload_sha256,
            prev_receipt_sha256: prev,
            receipt_sha256,
        };
        self.receipts.push(receipt.clone());
        Ok(receipt)
    }

    pub fn verify_chain(&self) -> Result<(), usize> {
        let mut expected_prev = String::new();
        for (idx, r) in self.receipts.iter().enumerate() {
            if r.seq != (idx as u64) + 1 || r.prev_receipt_sha256 != expected_prev {
                return Err(idx);
            }
            let canonical = format!(
                "{}|{}|{}|{}|{}|{}",
                r.seq, r.sink, r.host, r.payload_bytes, r.payload_sha256, r.prev_receipt_sha256
            );
            if sha256_hex(canonical.as_bytes()) != r.receipt_sha256 {
                return Err(idx);
            }
            expected_prev = r.receipt_sha256.clone();
        }
        Ok(())
    }
}

#[derive(Debug)]
pub struct EgressClient {
    ledger: EgressReceiptLedger,
    policy_mode: String,
}

impl EgressClient {
    pub fn new(allowlisted_hosts: Vec<String>, policy_mode: impl Into<String>) -> Self {
        Self {
            ledger: EgressReceiptLedger::with_allowlist(allowlisted_hosts),
            policy_mode: policy_mode.into(),
        }
    }

    pub fn policy_mode(&self) -> &str {
        &self.policy_mode
    }

    pub fn ledger(&self) -> &EgressReceiptLedger {
        &self.ledger
    }

    pub fn preflight_and_record(
        &mut self,
        sink: &str,
        host: &str,
        payload: &str,
        env_vars: &BTreeMap<String, String>,
    ) -> Result<EgressReceipt, EgressError> {
        self.ledger
            .record_before_send(sink, host, payload, env_vars)
    }

    pub fn verify_chain(&self) -> Result<(), usize> {
        self.ledger.verify_chain()
    }
}

// Security invariant: takes only a port, so the desktop shell can reach its own server but this path can never leave the machine.
pub fn connect_loopback(port: u16) -> std::io::Result<impl std::io::Read + std::io::Write> {
    use std::net::{Ipv4Addr, SocketAddr, TcpStream};
    use std::time::Duration;
    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let stream = TcpStream::connect_timeout(&addr, Duration::from_secs(3))?;
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    stream.set_write_timeout(Some(Duration::from_secs(5)))?;
    Ok(stream)
}

pub fn validate_egress_target_and_payload(
    allowlisted_hosts: &[String],
    host: &str,
    payload: &str,
    env_vars: &BTreeMap<String, String>,
) -> Result<(), EgressError> {
    if !allowlisted_hosts.iter().any(|h| h == host) {
        return Err(EgressError::HostNotAllowlisted(host.to_string()));
    }
    scan_payload_for_secrets(payload, env_vars)
}

// Security invariant: the scan reads the text the way a model would. Letters in another style (bold, circled, full width) become plain ones, and characters nobody can see are dropped. Look-alikes from other alphabets, such as a Cyrillic "a", stay different.
pub fn normalize_for_secret_scan(input: &str) -> String {
    let visible: String = input.chars().filter(|c| !is_invisible(*c)).collect();
    ComposingNormalizerBorrowed::new_nfkc()
        .normalize(&visible)
        .chars()
        .filter(|c| !is_invisible(*c))
        .map(|c| match c {
            '\u{2010}'..='\u{2015}' | '\u{2212}' => '-',
            other => other,
        })
        .collect()
}

fn is_invisible(ch: char) -> bool {
    matches!(
        ch,
        '\u{00AD}'
            | '\u{034F}'
            | '\u{061C}'
            | '\u{115F}'
            | '\u{1160}'
            | '\u{17B4}'
            | '\u{17B5}'
            | '\u{180B}'..='\u{180F}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'..='\u{206F}'
            | '\u{3164}'
            | '\u{FE00}'..='\u{FE0F}'
            | '\u{FEFF}'
            | '\u{FFA0}'
            | '\u{E0000}'..='\u{E0FFF}'
    )
}

fn is_ascii_ident_char(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || ch == '_'
}

fn charset_accepts(charset: SecretCharset, ch: char) -> bool {
    match charset {
        SecretCharset::AsciiToken => ch.is_ascii_alphanumeric(),
        SecretCharset::UpperAlnum => ch.is_ascii_uppercase() || ch.is_ascii_digit(),
        SecretCharset::Base64Url => {
            ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' || ch == '.'
        }
        SecretCharset::Bech32 => {
            const BECH32_SET: &str = "qpzry9x8gf2tvdw0s3jn54khce6mua7l";
            let lc = ch.to_ascii_lowercase();
            BECH32_SET.contains(lc)
        }
    }
}

fn match_secret_rule(normalized: &str, rule: &SecretPatternRule) -> bool {
    let mut search_from = 0usize;
    while let Some(rel) = normalized[search_from..].find(rule.prefix) {
        let start = search_from + rel;
        let prev_char = normalized[..start].chars().next_back();
        let boundary_ok = prev_char.is_none_or(|c| !is_ascii_ident_char(c));
        if boundary_ok {
            let tail = &normalized[start + rule.prefix.len()..];
            let valid_len = tail
                .chars()
                .take_while(|&c| charset_accepts(rule.charset, c))
                .count();
            if valid_len >= rule.min_tail_len {
                return true;
            }
        }
        search_from = start + rule.prefix.len();
    }
    false
}

fn is_gcp_service_account_json(normalized: &str) -> bool {
    let has_type = normalized.contains("\"type\"") && normalized.contains("service_account");
    let has_private_key = normalized.contains("\"private_key\"");
    has_type && has_private_key
}

pub fn scan_payload_for_secrets(
    payload: &str,
    env_vars: &BTreeMap<String, String>,
) -> Result<(), EgressError> {
    if payload.len() > MAX_EGRESS_SCAN_BYTES {
        return Err(EgressError::PayloadOversizeFailClosed {
            bytes: payload.len(),
            max_bytes: MAX_EGRESS_SCAN_BYTES,
        });
    }
    let normalized = normalize_for_secret_scan(payload);
    if (normalized.contains("-----BEGIN ") && normalized.contains("PRIVATE KEY-----"))
        || is_gcp_service_account_json(&normalized)
    {
        return Err(EgressError::PemPrivateKeyDropPayload);
    }
    for rule in SECRET_PATTERN_RULES {
        if match_secret_rule(&normalized, rule) {
            return Err(EgressError::HighTierSecretDetected(rule.id.to_string()));
        }
    }
    if contains_bech32_secret(&normalized) {
        return Err(EgressError::HighTierSecretDetected(
            "bech32_secret".to_string(),
        ));
    }
    if contains_luhn_card_number(&normalized) {
        return Err(EgressError::HighTierSecretDetected(
            "luhn_card_number".to_string(),
        ));
    }
    for (name, val) in env_vars {
        let upper = name.to_ascii_uppercase();
        if !is_credential_env_name(&upper) || val.len() < 12 {
            continue;
        }
        let plain = normalize_for_secret_scan(val);
        // RATIONALE: a value that shrinks to a few letters, or to nothing, would match almost any text.
        if payload.contains(val.as_str()) || (plain.len() >= 12 && normalized.contains(&plain)) {
            return Err(EgressError::HighTierSecretDetected(format!(
                "env.exact:{name}"
            )));
        }
        for core in base64_three_alignment_cores(val.as_bytes()) {
            if core.len() >= 10 && normalized.contains(core.as_str()) {
                return Err(EgressError::HighTierSecretDetected(format!(
                    "env.b64_aligned:{name}"
                )));
            }
        }
        for core in base64url_three_alignment_cores(val.as_bytes()) {
            if core.len() >= 10 && normalized.contains(core.as_str()) {
                return Err(EgressError::HighTierSecretDetected(format!(
                    "env.b64url_aligned:{name}"
                )));
            }
        }
    }
    Ok(())
}

fn is_valid_card_iin_and_len(digits: &[u8]) -> bool {
    let len = digits.len();
    if !(13..=19).contains(&len) {
        return false;
    }
    if digits.iter().all(|&d| d == digits[0]) {
        return false;
    }
    let first = digits[0];
    let p2 = (digits[0] as u16) * 10 + (digits[1] as u16);
    let p4 = p2 * 100 + (digits[2] as u16) * 10 + (digits[3] as u16);
    let is_visa = first == 4 && matches!(len, 13 | 16 | 19);
    let is_mastercard = len == 16 && ((51..=55).contains(&p2) || (2221..=2720).contains(&p4));
    let is_amex = len == 15 && matches!(p2, 34 | 37);
    let is_discover = len == 16 && (p4 == 6011 || p2 == 65);
    let is_unionpay = p2 == 62 && (16..=19).contains(&len);
    is_visa || is_mastercard || is_amex || is_discover || is_unionpay
}

fn luhn_check(digits: &[u8]) -> bool {
    let mut sum = 0u32;
    let mut double = false;
    for &d in digits.iter().rev() {
        let mut val = u32::from(d);
        if double {
            val *= 2;
            if val > 9 {
                val -= 9;
            }
        }
        sum += val;
        double = !double;
    }
    sum.is_multiple_of(10)
}

pub fn contains_luhn_card_number(input: &str) -> bool {
    let chars: Vec<char> = input.chars().collect();
    let mut i = 0usize;
    while i < chars.len() {
        if !chars[i].is_ascii_digit() {
            i += 1;
            continue;
        }
        let prev_ok = i == 0 || !is_ascii_ident_char(chars[i - 1]);
        if !prev_ok {
            while i < chars.len() && chars[i].is_ascii_digit() {
                i += 1;
            }
            continue;
        }
        let mut digits = Vec::with_capacity(20);
        let mut j = i;
        while j < chars.len() {
            let c = chars[j];
            if c.is_ascii_digit() {
                digits.push(c as u8 - b'0');
                j += 1;
            } else if (c == ' ' || c == '-')
                && j + 1 < chars.len()
                && chars[j + 1].is_ascii_digit()
                && digits.len() < 19
            {
                j += 1;
            } else {
                break;
            }
        }
        let next_ok = j >= chars.len() || !is_ascii_ident_char(chars[j]);
        if next_ok && is_valid_card_iin_and_len(&digits) && luhn_check(&digits) {
            return true;
        }
        i = j.max(i + 1);
    }
    false
}

fn bech32_polymod(values: &[u8]) -> u32 {
    const GEN: [u32; 5] = [
        0x3b6a_57b2,
        0x2650_8e6d,
        0x1ea1_19fa,
        0x3d42_33dd,
        0x2a14_62b3,
    ];
    let mut chk: u32 = 1;
    for &v in values {
        let top = chk >> 25;
        chk = ((chk & 0x01ff_ffff) << 5) ^ u32::from(v);
        for (i, &g) in GEN.iter().enumerate() {
            if ((top >> i) & 1) != 0 {
                chk ^= g;
            }
        }
    }
    chk
}

fn bech32_hrp_expand(hrp: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(hrp.len() * 2 + 1);
    for b in hrp.bytes() {
        out.push(b >> 5);
    }
    out.push(0);
    for b in hrp.bytes() {
        out.push(b & 31);
    }
    out
}

fn verify_bech32_checksum(hrp: &str, data_str: &str) -> bool {
    const CHARSET: &[u8] = b"qpzry9x8gf2tvdw0s3jn54khce6mua7l";
    const BECH32_CONST: u32 = 1;
    const BECH32M_CONST: u32 = 0x2bc8_30a3;
    if data_str.len() < 6 {
        return false;
    }
    let mut values = bech32_hrp_expand(hrp);
    for b in data_str.bytes() {
        let Some(idx) = CHARSET.iter().position(|&c| c == b) else {
            return false;
        };
        values.push(idx as u8);
    }
    let pm = bech32_polymod(&values);
    pm == BECH32_CONST || pm == BECH32M_CONST
}

pub fn contains_bech32_secret(input: &str) -> bool {
    const CHARSET: &str = "qpzry9x8gf2tvdw0s3jn54khce6mua7l";
    let lower = input.to_ascii_lowercase();
    for (hrp, allow_len_fallback) in [
        ("nsec", true),
        ("age-secret-key-", true),
        ("xprv", false),
        ("tprv", false),
        ("lnbc", false),
    ] {
        let needle = format!("{hrp}1");
        let mut search_from = 0usize;
        while let Some(rel) = lower[search_from..].find(&needle) {
            let start = search_from + rel;
            let prev_ok = lower[..start]
                .chars()
                .next_back()
                .is_none_or(|c| !is_ascii_ident_char(c));
            if prev_ok {
                let tail = &lower[start + needle.len()..];
                let data_str: String = tail.chars().take_while(|c| CHARSET.contains(*c)).collect();
                if verify_bech32_checksum(hrp, &data_str) {
                    return true;
                }
                if allow_len_fallback && data_str.len() >= 32 {
                    return true;
                }
            }
            search_from = start + needle.len();
        }
    }
    false
}

pub fn base64_three_alignment_cores(secret: &[u8]) -> Vec<String> {
    let mut cores = Vec::new();
    for offset in 0..3 {
        let mut padded = vec![0u8; offset];
        padded.extend_from_slice(secret);
        let encoded = encode_base64(&padded);
        let skip_prefix = match offset {
            0 => 0,
            1 => 2,
            _ => 3,
        };
        let end_trim = match padded.len() % 3 {
            0 => encoded.len(),
            1 => encoded.len().saturating_sub(3),
            _ => encoded.len().saturating_sub(2),
        };
        if end_trim > skip_prefix {
            cores.push(encoded[skip_prefix..end_trim].to_string());
        }
    }
    cores
}

pub fn base64url_three_alignment_cores(secret: &[u8]) -> Vec<String> {
    base64_three_alignment_cores(secret)
        .into_iter()
        .map(|s| s.replace('+', "-").replace('/', "_"))
        .collect()
}

pub fn encode_base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((n >> 6) & 63) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(n & 63) as usize] as char
        } else {
            '='
        });
    }
    out
}

pub fn decode_base64(input: &str) -> Option<Vec<u8>> {
    let raw = input.as_bytes();
    let body = input.trim_end_matches('=').as_bytes();
    if !raw.len().is_multiple_of(4) || raw.len() - body.len() > 2 {
        return None;
    }
    let mut out = Vec::with_capacity(body.len() * 3 / 4);
    for chunk in body.chunks(4) {
        let mut n = 0u32;
        for c in chunk {
            let v = match c {
                b'A'..=b'Z' => c - b'A',
                b'a'..=b'z' => c - b'a' + 26,
                b'0'..=b'9' => c - b'0' + 52,
                b'+' => 62,
                b'/' => 63,
                _ => return None,
            };
            n = (n << 6) | u32::from(v);
        }
        n <<= 6 * (4 - chunk.len());
        out.extend_from_slice(&n.to_be_bytes()[1..chunk.len()]);
    }
    Some(out)
}

pub fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let bit_len = (data.len() as u64) * 8;
    let mut msg = data.to_vec();
    msg.push(0x80);
    while (msg.len() % 64) != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in msg.as_chunks::<64>().0 {
        let mut w = [0u32; 64];
        for (slot, c4) in w.iter_mut().take(16).zip(chunk.as_chunks::<4>().0) {
            *slot = u32::from_be_bytes(*c4);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for (k, word) in K.iter().copied().zip(w.iter().copied()) {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(k)
                .wrapping_add(word);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }
    let mut hex = String::with_capacity(64);
    for word in h {
        hex.push_str(&format!("{word:08x}"));
    }
    hex
}
