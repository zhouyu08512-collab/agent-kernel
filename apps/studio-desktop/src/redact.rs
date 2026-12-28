use regex::Regex;
use std::sync::OnceLock;

pub const MAX_LINE_CHARS: usize = 4000;
pub const MASK: &str = "[REDACTED]";

struct Rules {
    bearer: Regex,
    kv: Regex,
    json_secret: Regex,
    json_body: Regex,
    prefixed: Regex,
    long_blob: Regex,
}

fn rules() -> &'static Rules {
    static R: OnceLock<Rules> = OnceLock::new();
    R.get_or_init(|| Rules {
        bearer: Regex::new(r"(?i)\b(bearer|basic)\s+[A-Za-z0-9._~+/=-]+").unwrap_or_else(|_| unreachable!()),
        kv: Regex::new(r#"(?i)\b(token|api[_-]?key|apikey|secret|password|passwd|authorization|access[_-]?token|refresh[_-]?token|client[_-]?secret|session[_-]?key|nonce|instance[_-]?nonce)(\s*[=:]\s*)([^\s&"',;]+)"#).unwrap_or_else(|_| unreachable!()),
        json_secret: Regex::new(r#"(?i)"(token|api[_-]?key|apikey|secret|password|authorization|access_token|refresh_token|client_secret|mcp_token|reset_token|instance|nonce)"\s*:\s*"[^"]*""#).unwrap_or_else(|_| unreachable!()),
        json_body: Regex::new(r#"(?i)"(content|prompt|text|message|messages|body|input|output|transcript|delta|reply|query|goal|task)"\s*:\s*"((?:[^"\\]|\\.)*)""#).unwrap_or_else(|_| unreachable!()),
        prefixed: Regex::new(r"\b(sk-[A-Za-z0-9_-]{8,}|sk_[A-Za-z0-9_-]{8,}|ghp_[A-Za-z0-9]{8,}|gho_[A-Za-z0-9]{8,}|github_pat_[A-Za-z0-9_]{8,}|xox[abposr]-[A-Za-z0-9-]{8,}|AKIA[0-9A-Z]{12,}|AIza[0-9A-Za-z_-]{20,}|eyJ[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]*)").unwrap_or_else(|_| unreachable!()),
        long_blob: Regex::new(r"\b[A-Za-z0-9+/_-]{32,}={0,2}").unwrap_or_else(|_| unreachable!()),
    })
}

// Security invariant: every line written to the sidecar log passes through here; known secrets, credential-shaped values and conversation bodies are masked before they ever reach disk.
pub fn redact_line(line: &str, secrets: &[String]) -> String {
    let mut s: String = line.chars().take(MAX_LINE_CHARS).collect();
    let truncated = line.chars().count() > MAX_LINE_CHARS;
    for secret in secrets.iter().filter(|x| x.len() >= 8) {
        s = s.replace(secret.as_str(), MASK);
    }
    let r = rules();
    s = r
        .json_body
        .replace_all(&s, |c: &regex::Captures<'_>| {
            format!("\"{}\":\"[REDACTED len={}]\"", &c[1], c[2].chars().count())
        })
        .into_owned();
    s = r
        .json_secret
        .replace_all(&s, |c: &regex::Captures<'_>| {
            format!("\"{}\":\"{MASK}\"", &c[1])
        })
        .into_owned();
    s = r
        .bearer
        .replace_all(&s, |c: &regex::Captures<'_>| format!("{} {MASK}", &c[1]))
        .into_owned();
    s =
        r.kv.replace_all(&s, |c: &regex::Captures<'_>| {
            format!("{}{}{MASK}", &c[1], &c[2])
        })
        .into_owned();
    s = r.prefixed.replace_all(&s, MASK).into_owned();
    s = r
        .long_blob
        .replace_all(&s, |c: &regex::Captures<'_>| {
            let m = &c[0];
            if is_uuid(m) {
                return m.to_string();
            }
            if m.contains('/')
                && !m.contains("REDACTED")
                && m.split('/').filter(|p| !p.is_empty()).all(|p| p.len() < 32)
            {
                m.to_string()
            } else {
                MASK.to_string()
            }
        })
        .into_owned();
    if truncated {
        s.push_str(" …[truncated]");
    }
    s
}

fn is_uuid(s: &str) -> bool {
    let parts: Vec<&str> = s.split('-').collect();
    parts.len() == 5
        && [8, 4, 4, 4, 12]
            .iter()
            .zip(&parts)
            .all(|(n, p)| p.len() == *n && p.chars().all(|c| c.is_ascii_hexdigit()))
}
