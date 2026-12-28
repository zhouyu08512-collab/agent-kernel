use crate::model_gateway::{enforce_billing_policy, ModelRuntimeAdapter, TurnRequest};
use crate::turn_stop::{TurnStop, TURN_STOPPED};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, OpenOptions};
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use studio_glacier::egress_client::{scrub_child_env, EgressReceiptLedger};
use studio_glacier::estop_controller::DirectEStopController;
use studio_glacier::process_supervisor::ProcessGroupHandle;
use studio_seams::{
    ModelCapabilities, ProviderProtocol, ReasoningEffort, TurnTerminalEvent, UsageTotals,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CustomApiDialect {
    OpenAiCompat,
    Anthropic,
    GeminiApi,
}

impl CustomApiDialect {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::OpenAiCompat => "openai_compat",
            Self::Anthropic => "anthropic",
            Self::GeminiApi => "gemini_api",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim() {
            "openai_compat" => Some(Self::OpenAiCompat),
            "anthropic" => Some(Self::Anthropic),
            "gemini_api" => Some(Self::GeminiApi),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustomApiProfileConfig {
    pub slot_id: String,
    pub dialect: CustomApiDialect,
    pub endpoint_url: String,
    pub target_host: String,
    pub model_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SseParsedEvent {
    TextDelta(String),
    Model(String),
    Usage(UsageTotals),
    Error(String),
    Done,
}

struct TempPrivateBodyFile {
    path: PathBuf,
}

impl Drop for TempPrivateBodyFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

pub const DEFAULT_ANTHROPIC_MAX_TOKENS: u32 = 8192;

pub fn is_local_loopback_host(host: &str) -> bool {
    matches!(
        host.trim().to_ascii_lowercase().as_str(),
        "127.0.0.1" | "localhost" | "::1"
    )
}

/// Validates a user-configured Custom API host (blocking malformed hosts and cloud metadata/SSRF targets,
/// including IPv4-mapped IPv6 addresses and bare integer/hex IP encodings).
pub fn validate_custom_api_host(host: &str) -> Result<String, String> {
    let trimmed = host.trim();
    if trimmed.is_empty() {
        return Err("empty_endpoint_or_host".to_string());
    }
    if trimmed.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err("endpoint_control_char_forbidden".to_string());
    }
    if trimmed.contains(['@', '/', '?', '#', '\\', '"', '\'']) {
        return Err("endpoint_host_malformed".to_string());
    }
    let lower = trimmed.to_ascii_lowercase();
    let unbracketed = lower
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(&lower);
    if is_local_loopback_host(unbracketed) {
        return Ok(unbracketed.to_string());
    }
    // Reject bare integer / hex IP notations and BSD inet_aton dotted octal/hex/short-form IP encodings
    // (e.g., 2852039166, 0xa9fea9fe, 0251.0376.0251.0376, 0xa9.0xfe.0xa9.0xfe, 169.254.43518).
    let is_numeric_label = |label: &str| -> bool {
        !label.is_empty()
            && (label.chars().all(|c| c.is_ascii_digit())
                || label.strip_prefix("0x").is_some_and(|hex| {
                    !hex.is_empty() && hex.chars().all(|c| c.is_ascii_hexdigit())
                }))
    };
    if is_numeric_label(unbracketed) {
        return Err("custom_api_host_forbidden_ssrf".to_string());
    }
    if let Ok(ip) = unbracketed.parse::<std::net::IpAddr>() {
        let forbidden = match ip {
            std::net::IpAddr::V4(v4) => v4.is_unspecified() || v4.is_link_local(),
            std::net::IpAddr::V6(v6) => {
                v6.is_unspecified()
                    || (v6.segments()[0] & 0xffc0) == 0xfe80
                    || v6
                        .to_ipv4_mapped()
                        .is_some_and(|v4| v4.is_unspecified() || v4.is_link_local())
                    || v6
                        .to_ipv4()
                        .is_some_and(|v4| v4.is_unspecified() || v4.is_link_local())
            }
        };
        if forbidden {
            return Err("custom_api_host_forbidden_ssrf".to_string());
        }
    } else if unbracketed.contains('.')
        && !unbracketed.contains(':')
        && unbracketed.split('.').all(is_numeric_label)
    {
        return Err("custom_api_host_forbidden_ssrf".to_string());
    }
    if unbracketed == "0.0.0.0"
        || unbracketed == "::"
        || unbracketed.starts_with("169.254.")
        || unbracketed.starts_with("fe80:")
        || unbracketed == "metadata.google.internal"
        || unbracketed == "metadata.goog"
        || unbracketed == "instance-data"
    {
        return Err("custom_api_host_forbidden_ssrf".to_string());
    }
    if unbracketed.starts_with('.') || unbracketed.ends_with('.') || unbracketed.contains("..") {
        return Err("endpoint_host_malformed".to_string());
    }
    if !unbracketed
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | ':'))
    {
        return Err("endpoint_host_malformed".to_string());
    }
    Ok(unbracketed.to_string())
}

pub fn validate_endpoint_matches_host(endpoint_url: &str, target_host: &str) -> Result<(), String> {
    let url = endpoint_url.trim();
    let host_expected = target_host.trim();
    if url.is_empty() || host_expected.is_empty() {
        return Err("empty_endpoint_or_host".to_string());
    }
    if url.chars().any(|c| c.is_control()) || host_expected.chars().any(|c| c.is_control()) {
        return Err("endpoint_control_char_forbidden".to_string());
    }
    let (is_http, rest) = if let Some(r) = url.strip_prefix("https://") {
        (false, r)
    } else if let Some(r) = url.strip_prefix("http://") {
        (true, r)
    } else {
        return Err("endpoint_scheme_forbidden".to_string());
    };
    let authority = rest.split(&['/', '?', '#'][..]).next().unwrap_or("");
    if authority.is_empty() || authority.contains('@') {
        return Err("endpoint_authority_forbidden".to_string());
    }
    let extracted_host = if let Some(bracketed) = authority.strip_prefix('[') {
        let Some(end) = bracketed.find(']') else {
            return Err("endpoint_host_malformed".to_string());
        };
        &bracketed[..end]
    } else {
        authority.split(':').next().unwrap_or("")
    };
    let extracted_lower = extracted_host.to_ascii_lowercase();
    let expected_lower = host_expected.to_ascii_lowercase();
    if is_http && !is_local_loopback_host(&extracted_lower) {
        return Err("insecure_http_endpoint_forbidden".to_string());
    }
    if extracted_lower != expected_lower {
        return Err("endpoint_host_mismatch".to_string());
    }
    Ok(())
}

pub fn write_isolated_api_key(profile_dir: &Path, api_key: &str) -> Result<PathBuf, String> {
    let trimmed = api_key.trim();
    if trimmed.is_empty() {
        return Err("empty_api_key".to_string());
    }
    if trimmed.contains('\r') || trimmed.contains('\n') {
        return Err("api_key_contains_newline".to_string());
    }
    fs::create_dir_all(profile_dir).map_err(|e| format!("mkdir_profile_dir_failed:{e}"))?;
    fs::set_permissions(profile_dir, fs::Permissions::from_mode(0o700))
        .map_err(|e| format!("chmod_profile_dir_failed:{e}"))?;
    let key_path = profile_dir.join("api_key");
    if let Ok(meta) = fs::symlink_metadata(&key_path) {
        if meta.file_type().is_symlink() {
            return Err("api_key_symlink_forbidden".to_string());
        }
    }
    let mut file = OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .mode(0o600)
        .open(&key_path)
        .map_err(|e| format!("open_api_key_failed:{e}"))?;
    file.write_all(trimmed.as_bytes())
        .map_err(|e| format!("write_api_key_failed:{e}"))?;
    file.sync_all()
        .map_err(|e| format!("sync_api_key_failed:{e}"))?;
    fs::set_permissions(&key_path, fs::Permissions::from_mode(0o600))
        .map_err(|e| format!("chmod_api_key_failed:{e}"))?;
    Ok(key_path)
}

pub fn read_isolated_api_key_checked(profile_dir: &Path) -> Result<String, String> {
    let key_path = profile_dir.join("api_key");
    let meta = fs::symlink_metadata(&key_path).map_err(|_| "api_key_missing".to_string())?;
    if meta.file_type().is_symlink() {
        return Err("api_key_symlink_forbidden".to_string());
    }
    if !meta.file_type().is_file() {
        return Err("api_key_not_regular_file".to_string());
    }
    let mode = meta.permissions().mode() & 0o777;
    if mode & 0o077 != 0 {
        return Err("api_key_insecure_permissions".to_string());
    }
    let raw = fs::read_to_string(&key_path).map_err(|e| format!("read_api_key_failed:{e}"))?;
    let trimmed = raw.trim().to_string();
    if trimmed.is_empty() {
        return Err("empty_api_key".to_string());
    }
    if trimmed.contains('\r') || trimmed.contains('\n') {
        return Err("api_key_contains_newline".to_string());
    }
    Ok(trimmed)
}

pub fn read_optional_isolated_api_key_checked(
    profile_dir: &Path,
) -> Result<Option<String>, String> {
    let key_path = profile_dir.join("api_key");
    match fs::symlink_metadata(&key_path) {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        _ => read_isolated_api_key_checked(profile_dir).map(Some),
    }
}

pub fn api_key_file_mode(profile_dir: &Path) -> Option<u32> {
    let key_path = profile_dir.join("api_key");
    let meta = fs::symlink_metadata(key_path).ok()?;
    if meta.file_type().is_symlink() || !meta.file_type().is_file() {
        return None;
    }
    Some(meta.permissions().mode() & 0o777)
}

pub const CUSTOM_API_MODELS_MAX_BYTES: u64 = 4 * 1024 * 1024;
const ANTHROPIC_API_VERSION: &str = "2023-06-01";

pub fn derive_models_endpoint_url(
    dialect: CustomApiDialect,
    endpoint_url: &str,
) -> Result<String, String> {
    let url = endpoint_url.trim();
    if url.is_empty() {
        return Err("empty_endpoint_or_host".to_string());
    }
    if url.chars().any(|c| c.is_control()) {
        return Err("endpoint_control_char_forbidden".to_string());
    }
    let scheme_end = if url.starts_with("https://") {
        8
    } else if url.starts_with("http://") {
        7
    } else {
        return Err("endpoint_scheme_forbidden".to_string());
    };
    let without_query = url.split(&['?', '#'][..]).next().unwrap_or(url);
    let after_scheme = &without_query[scheme_end..];
    let (authority, raw_path) = match after_scheme.find('/') {
        Some(idx) => (&after_scheme[..idx], &after_scheme[idx..]),
        None => (after_scheme, ""),
    };
    if authority.is_empty() || authority.contains('@') {
        return Err("endpoint_authority_forbidden".to_string());
    }
    let origin = &without_query[..scheme_end + authority.len()];
    let path = raw_path.trim_end_matches('/');
    let models_path = match dialect {
        CustomApiDialect::OpenAiCompat => {
            let trimmed = path
                .strip_suffix("/chat/completions")
                .or_else(|| path.strip_suffix("/responses"))
                .or_else(|| path.strip_suffix("/completions"))
                .unwrap_or(path);
            if trimmed.ends_with("/models") {
                trimmed.to_string()
            } else if trimmed.is_empty() {
                "/v1/models".to_string()
            } else {
                format!("{trimmed}/models")
            }
        }
        CustomApiDialect::Anthropic => {
            let trimmed = path.strip_suffix("/messages").unwrap_or(path);
            if trimmed.ends_with("/models") {
                trimmed.to_string()
            } else if trimmed.is_empty() {
                "/v1/models".to_string()
            } else {
                format!("{trimmed}/models")
            }
        }
        CustomApiDialect::GeminiApi => {
            if let Some(pos) = path.find("/models/") {
                path[..pos + "/models".len()].to_string()
            } else if path.ends_with("/models") {
                path.to_string()
            } else if path.is_empty() {
                "/v1beta/models".to_string()
            } else {
                format!("{path}/models")
            }
        }
    };
    Ok(format!("{origin}{models_path}"))
}

pub fn parse_custom_api_models_response(
    dialect: CustomApiDialect,
    body: &str,
) -> Result<Vec<(String, String)>, String> {
    let val: Value =
        serde_json::from_str(body).map_err(|_| "custom_api_models_bad_response".to_string())?;
    let items = match dialect {
        CustomApiDialect::GeminiApi => val
            .get("models")
            .or_else(|| val.get("data"))
            .and_then(Value::as_array),
        CustomApiDialect::OpenAiCompat | CustomApiDialect::Anthropic => val
            .get("data")
            .or_else(|| val.get("models"))
            .and_then(Value::as_array),
    }
    .ok_or_else(|| "custom_api_models_bad_response".to_string())?;

    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for item in items {
        if dialect == CustomApiDialect::GeminiApi {
            if let Some(methods) = item
                .get("supportedGenerationMethods")
                .and_then(Value::as_array)
            {
                if !methods.is_empty()
                    && !methods.iter().any(|m| {
                        m.as_str().is_some_and(|s| {
                            s.eq_ignore_ascii_case("generateContent")
                                || s.eq_ignore_ascii_case("streamGenerateContent")
                        })
                    })
                {
                    continue;
                }
            }
        }
        let raw_id = match dialect {
            CustomApiDialect::GeminiApi => item
                .get("name")
                .or_else(|| item.get("id"))
                .and_then(Value::as_str),
            CustomApiDialect::OpenAiCompat | CustomApiDialect::Anthropic => item
                .get("id")
                .or_else(|| item.get("model"))
                .and_then(Value::as_str),
        }
        .unwrap_or("")
        .trim();
        let model_id = if dialect == CustomApiDialect::GeminiApi {
            raw_id.strip_prefix("models/").unwrap_or(raw_id).trim()
        } else {
            raw_id
        };
        if model_id.is_empty() || !seen.insert(model_id.to_string()) {
            continue;
        }
        let display_name = item
            .get("display_name")
            .or_else(|| item.get("displayName"))
            .or_else(|| {
                if dialect == CustomApiDialect::GeminiApi {
                    None
                } else {
                    item.get("name")
                }
            })
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(model_id)
            .to_string();
        out.push((model_id.to_string(), display_name));
    }
    if out.is_empty() {
        return Err("custom_api_models_bad_response".to_string());
    }
    Ok(out)
}

pub fn discover_custom_api_models(
    profile: &CustomApiProfileConfig,
    profile_dir: &Path,
    allowlisted_hosts: &[String],
    limit: Duration,
    estop: Option<Arc<DirectEStopController>>,
) -> Result<Vec<(String, String)>, String> {
    if estop.as_ref().is_some_and(|e| e.is_engaged()) {
        return Err("estop_engaged".to_string());
    }
    validate_custom_api_host(&profile.target_host)?;
    validate_endpoint_matches_host(&profile.endpoint_url, &profile.target_host)?;
    let models_url = derive_models_endpoint_url(profile.dialect, &profile.endpoint_url)?;
    validate_endpoint_matches_host(&models_url, &profile.target_host)?;

    let effective_hosts = if allowlisted_hosts.is_empty() {
        vec![profile.target_host.trim().to_string()]
    } else {
        allowlisted_hosts.to_vec()
    };
    let mut egress = EgressReceiptLedger::with_allowlist(effective_hosts);
    let raw_env: BTreeMap<String, String> = std::env::vars().collect();
    egress
        .record_before_send(
            "custom_api_models",
            &profile.target_host,
            &models_url,
            &raw_env,
        )
        .map_err(|e| format!("egress_denied:{e:?}"))?;

    let is_local = is_local_loopback_host(&profile.target_host);
    let api_key = if is_local {
        read_optional_isolated_api_key_checked(profile_dir)?
    } else {
        Some(read_isolated_api_key_checked(profile_dir).map_err(|err| {
            if err == "api_key_missing" || err == "empty_api_key" {
                "custom_api_key_missing".to_string()
            } else {
                err
            }
        })?)
    };
    let clean_env = scrub_child_env(&raw_env);
    let max_secs = limit.as_secs().max(1);
    let until = Instant::now() + limit;

    // Security invariant: pass URL and auth headers via curl stdin (-K -) with -q so user curlrc is ignored, no redirects are followed, and no API key ever enters argv or ps.
    let mut cmd = Command::new("/usr/bin/curl");
    if is_local {
        cmd.args(["--noproxy", "*"]);
    }
    cmd.args(["-q", "--silent", "--max-time"])
        .arg(max_secs.to_string())
        .arg("--max-filesize")
        .arg(CUSTOM_API_MODELS_MAX_BYTES.to_string())
        .args(["--write-out", "\n%{http_code}", "-X", "GET", "-K", "-"])
        .env_clear()
        .envs(&clean_env)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());

    let mut proc = ProcessGroupHandle::spawn_command(cmd, estop)
        .map_err(|_| "custom_api_models_http_error".to_string())?;
    let Some(mut stdin) = proc.take_stdin() else {
        let _ = proc.terminate_and_reap(200);
        return Err("custom_api_models_http_error".to_string());
    };
    let Some(stdout) = proc.take_stdout() else {
        let _ = proc.terminate_and_reap(200);
        return Err("custom_api_models_http_error".to_string());
    };

    let escape_curl_cfg = |s: &str| s.replace('\\', "\\\\").replace('"', "\\\"");
    let mut cfg_text = format!(
        "url = \"{}\"\nheader = \"Accept: application/json\"\n",
        escape_curl_cfg(&models_url),
    );
    if let Some(key) = api_key {
        let auth_header = match profile.dialect {
            CustomApiDialect::OpenAiCompat => format!("Authorization: Bearer {key}"),
            CustomApiDialect::Anthropic => format!("x-api-key: {key}"),
            CustomApiDialect::GeminiApi => format!("x-goog-api-key: {key}"),
        };
        cfg_text.push_str(&format!("header = \"{}\"\n", escape_curl_cfg(&auth_header)));
    }
    if profile.dialect == CustomApiDialect::Anthropic {
        cfg_text.push_str(&format!(
            "header = \"anthropic-version: {ANTHROPIC_API_VERSION}\"\n"
        ));
    }
    if stdin.write_all(cfg_text.as_bytes()).is_err() {
        let _ = proc.terminate_and_reap(200);
        return Err("custom_api_models_http_error".to_string());
    }
    drop(stdin);

    // CONCURRENCY: bounded reader thread enforces exact sub-second timeout deadlines even when curl waits on a silent peer.
    let (tx, rx) = mpsc::sync_channel(1);
    let _ = std::thread::Builder::new()
        .name("custom-api-models-reader".to_string())
        .spawn(move || {
            let mut buf = Vec::new();
            let res = stdout
                .take(CUSTOM_API_MODELS_MAX_BYTES + 32)
                .read_to_end(&mut buf)
                .map(|_| buf);
            let _ = tx.send(res);
        });

    let wait_left = until.saturating_duration_since(Instant::now());
    let raw_bytes = match rx.recv_timeout(wait_left) {
        Ok(Ok(bytes)) => bytes,
        Ok(Err(_)) => {
            let _ = proc.terminate_and_reap(200);
            return Err("custom_api_models_http_error".to_string());
        }
        Err(RecvTimeoutError::Timeout) => {
            let _ = proc.terminate_and_reap(200);
            return Err("model_list_timeout".to_string());
        }
        Err(RecvTimeoutError::Disconnected) => {
            let _ = proc.terminate_and_reap(200);
            return Err("custom_api_models_http_error".to_string());
        }
    };
    if raw_bytes.len() as u64 > CUSTOM_API_MODELS_MAX_BYTES + 16 {
        let _ = proc.terminate_and_reap(200);
        return Err("custom_api_models_bad_response".to_string());
    }
    let status = proc
        .wait()
        .map_err(|_| "custom_api_models_http_error".to_string())?;
    let text =
        String::from_utf8(raw_bytes).map_err(|_| "custom_api_models_bad_response".to_string())?;
    let (page, code) = text
        .rsplit_once('\n')
        .ok_or_else(|| "custom_api_models_http_error".to_string())?;
    match code.trim() {
        "200" if status.success() => parse_custom_api_models_response(profile.dialect, page),
        "401" | "403" => Err("custom_api_key_rejected".to_string()),
        "429" => Err("custom_api_rate_limited".to_string()),
        _ if status.code() == Some(28) => Err("model_list_timeout".to_string()),
        _ => Err("custom_api_models_http_error".to_string()),
    }
}

pub fn parse_sse_data_events(dialect: CustomApiDialect, raw_line: &str) -> Vec<SseParsedEvent> {
    let mut events = Vec::new();
    let trimmed = raw_line.trim();
    let Some(data) = trimmed.strip_prefix("data:").map(str::trim) else {
        return events;
    };
    if data.is_empty() {
        return events;
    }
    if data == "[DONE]" {
        events.push(SseParsedEvent::Done);
        return events;
    }
    let Ok(val) = serde_json::from_str::<Value>(data) else {
        return events;
    };
    if let Some(err_msg) = val
        .pointer("/error/message")
        .or_else(|| val.pointer("/error"))
        .and_then(Value::as_str)
    {
        events.push(SseParsedEvent::Error(err_msg.to_string()));
        return events;
    }
    match dialect {
        CustomApiDialect::OpenAiCompat => {
            if let Some(model) = val.get("model").and_then(Value::as_str) {
                events.push(SseParsedEvent::Model(model.to_string()));
            }
            if let Some(delta) = val
                .pointer("/choices/0/delta/content")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                events.push(SseParsedEvent::TextDelta(delta.to_string()));
            }
            if let Some(u) = val.get("usage").and_then(Value::as_object) {
                events.push(SseParsedEvent::Usage(UsageTotals {
                    input_tokens: u.get("prompt_tokens").and_then(Value::as_u64).unwrap_or(0),
                    output_tokens: u
                        .get("completion_tokens")
                        .and_then(Value::as_u64)
                        .unwrap_or(0),
                    cache_read_tokens: u
                        .get("prompt_tokens_details")
                        .and_then(|d| d.get("cached_tokens"))
                        .and_then(Value::as_u64)
                        .unwrap_or(0),
                    reasoning_tokens: u
                        .get("completion_tokens_details")
                        .and_then(|d| d.get("reasoning_tokens"))
                        .and_then(Value::as_u64)
                        .unwrap_or(0),
                }));
            }
        }
        CustomApiDialect::Anthropic => {
            let kind = val.get("type").and_then(Value::as_str).unwrap_or("");
            match kind {
                "message_start" => {
                    if let Some(m) = val.pointer("/message/model").and_then(Value::as_str) {
                        events.push(SseParsedEvent::Model(m.to_string()));
                    }
                }
                "content_block_delta" => {
                    if let Some(t) = val
                        .pointer("/delta/text")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                    {
                        events.push(SseParsedEvent::TextDelta(t.to_string()));
                    }
                }
                "message_delta" => {
                    if let Some(u) = val.get("usage").and_then(Value::as_object) {
                        events.push(SseParsedEvent::Usage(UsageTotals {
                            input_tokens: u
                                .get("input_tokens")
                                .and_then(Value::as_u64)
                                .unwrap_or(0),
                            output_tokens: u
                                .get("output_tokens")
                                .and_then(Value::as_u64)
                                .unwrap_or(0),
                            cache_read_tokens: u
                                .get("cache_read_input_tokens")
                                .and_then(Value::as_u64)
                                .unwrap_or(0),
                            reasoning_tokens: 0,
                        }));
                    }
                }
                "message_stop" => events.push(SseParsedEvent::Done),
                _ => {}
            }
        }
        CustomApiDialect::GeminiApi => {
            if let Some(model) = val.get("modelVersion").and_then(Value::as_str) {
                events.push(SseParsedEvent::Model(model.to_string()));
            }
            if let Some(text) = val
                .pointer("/candidates/0/content/parts/0/text")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                events.push(SseParsedEvent::TextDelta(text.to_string()));
            }
            if let Some(u) = val.get("usageMetadata").and_then(Value::as_object) {
                events.push(SseParsedEvent::Usage(UsageTotals {
                    input_tokens: u
                        .get("promptTokenCount")
                        .and_then(Value::as_u64)
                        .unwrap_or(0),
                    output_tokens: u
                        .get("candidatesTokenCount")
                        .and_then(Value::as_u64)
                        .unwrap_or(0),
                    cache_read_tokens: u
                        .get("cachedContentTokenCount")
                        .and_then(Value::as_u64)
                        .unwrap_or(0),
                    reasoning_tokens: u
                        .get("thoughtsTokenCount")
                        .and_then(Value::as_u64)
                        .unwrap_or(0),
                }));
            }
        }
    }
    events
}

pub fn parse_sse_data_line(dialect: CustomApiDialect, raw_line: &str) -> Option<SseParsedEvent> {
    parse_sse_data_events(dialect, raw_line).into_iter().next()
}

#[derive(Debug, Clone)]
pub struct CustomApiSseAdapter {
    profile: CustomApiProfileConfig,
    profile_dir: PathBuf,
    allowlisted_hosts: Vec<String>,
    allow_configured_host: bool,
    max_tokens: Option<u32>,
    estop: Option<Arc<DirectEStopController>>,
}

impl CustomApiSseAdapter {
    pub fn new(
        profile: CustomApiProfileConfig,
        profile_dir: PathBuf,
        allowlisted_hosts: Vec<String>,
        estop: Option<Arc<DirectEStopController>>,
    ) -> Self {
        Self {
            profile,
            profile_dir,
            allowlisted_hosts,
            allow_configured_host: false,
            max_tokens: None,
            estop,
        }
    }

    /// Creates an adapter for a user-configured `AccountVault` custom API profile,
    /// allowing its validated `profile.target_host` while preserving `BillingPolicy` and secret scanning.
    pub fn new_configured(
        profile: CustomApiProfileConfig,
        profile_dir: PathBuf,
        estop: Option<Arc<DirectEStopController>>,
    ) -> Self {
        Self {
            profile,
            profile_dir,
            allowlisted_hosts: Vec::new(),
            allow_configured_host: true,
            max_tokens: None,
            estop,
        }
    }

    pub fn with_configured_host_allowed(mut self, allow: bool) -> Self {
        self.allow_configured_host = allow;
        self
    }

    pub fn with_max_tokens(mut self, max_tokens: u32) -> Self {
        self.max_tokens = Some(max_tokens.max(1));
        self
    }

    pub fn build_request_body(&self, req: &TurnRequest) -> Value {
        match self.profile.dialect {
            CustomApiDialect::OpenAiCompat => json!({
                "model": req.selection.model_id,
                "stream": true,
                "stream_options": { "include_usage": true },
                "messages": [{ "role": "user", "content": req.prompt }]
            }),
            CustomApiDialect::Anthropic => json!({
                "model": req.selection.model_id,
                "stream": true,
                "max_tokens": self.max_tokens.unwrap_or(DEFAULT_ANTHROPIC_MAX_TOKENS),
                "messages": [{ "role": "user", "content": req.prompt }]
            }),
            CustomApiDialect::GeminiApi => json!({
                "contents": [{ "role": "user", "parts": [{ "text": req.prompt }] }]
            }),
        }
    }

    fn build_auth_header(&self, api_key: &str) -> String {
        match self.profile.dialect {
            CustomApiDialect::OpenAiCompat => format!("Authorization: Bearer {api_key}"),
            CustomApiDialect::Anthropic => format!("x-api-key: {api_key}"),
            CustomApiDialect::GeminiApi => format!("x-goog-api-key: {api_key}"),
        }
    }

    pub fn start_turn_stoppable(
        &self,
        req: &TurnRequest,
        stop: &Arc<TurnStop>,
        on_delta: &mut dyn FnMut(&str),
    ) -> Result<crate::model_gateway::RawAdapterTurnOutput, String> {
        let is_local = is_local_loopback_host(&self.profile.target_host);
        if !is_local {
            enforce_billing_policy(
                req.selection.billing_policy,
                ProviderProtocol::OfficialRestApi,
                true,
            )
            .map_err(|_| "billing_policy_violation".to_string())?;
        }
        validate_custom_api_host(&self.profile.target_host)?;
        validate_endpoint_matches_host(&self.profile.endpoint_url, &self.profile.target_host)?;

        let mut effective_hosts = self.allowlisted_hosts.clone();
        if self.allow_configured_host
            && !effective_hosts
                .iter()
                .any(|h| h == self.profile.target_host.trim())
        {
            effective_hosts.push(self.profile.target_host.trim().to_string());
        }
        let mut egress = EgressReceiptLedger::with_allowlist(effective_hosts);
        let env_vars: BTreeMap<String, String> = std::env::vars().collect();
        egress
            .record_before_send(
                "custom_api_sse",
                &self.profile.target_host,
                &req.prompt,
                &env_vars,
            )
            .map_err(|e| format!("egress_denied:{e:?}"))?;

        let api_key = if is_local {
            read_optional_isolated_api_key_checked(&self.profile_dir)?
        } else {
            Some(read_isolated_api_key_checked(&self.profile_dir)?)
        };
        let body_bytes = serde_json::to_vec(&self.build_request_body(req))
            .map_err(|e| format!("serialize_custom_api_body:{e}"))?;
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let temp_body = TempPrivateBodyFile {
            path: self
                .profile_dir
                .join(format!("req-{}-{nanos}.json", std::process::id())),
        };
        {
            let mut f = OpenOptions::new()
                .create_new(true)
                .write(true)
                .mode(0o600)
                .open(&temp_body.path)
                .map_err(|e| format!("create_temp_body_failed:{e}"))?;
            f.write_all(&body_bytes)
                .map_err(|e| format!("write_temp_body_failed:{e}"))?;
            f.flush()
                .map_err(|e| format!("flush_temp_body_failed:{e}"))?;
        }

        // Security invariant: pass URL, auth header, and body file path via curl stdin (-K -) so no API key ever enters argv or ps.
        let mut cmd = Command::new("/usr/bin/curl");
        if is_local {
            cmd.args(["--noproxy", "*"]);
        }
        cmd.args([
            "-q",
            "--no-buffer",
            "--silent",
            "--show-error",
            "--fail-with-body",
            "-X",
            "POST",
            "-K",
            "-",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

        let mut proc = ProcessGroupHandle::spawn_command(cmd, self.estop.clone())
            .map_err(|e| format!("spawn_curl_failed:{e}"))?;
        let Some(lease) = stop.bind(proc.pgid()) else {
            return Err(TURN_STOPPED.to_string());
        };
        let Some(mut stdin) = proc.take_stdin() else {
            return Err("missing_curl_stdin".to_string());
        };
        let Some(stdout) = proc.take_stdout() else {
            return Err("missing_curl_stdout".to_string());
        };

        let escape_curl_cfg = |s: &str| s.replace('\\', "\\\\").replace('"', "\\\"");
        let mut cfg_text = format!(
            "url = \"{}\"\nheader = \"Content-Type: application/json\"\ndata-binary = \"@{}\"\n",
            escape_curl_cfg(&self.profile.endpoint_url),
            escape_curl_cfg(&temp_body.path.display().to_string()),
        );
        if let Some(ref key) = api_key {
            cfg_text.push_str(&format!(
                "header = \"{}\"\n",
                escape_curl_cfg(&self.build_auth_header(key)),
            ));
        }
        if self.profile.dialect == CustomApiDialect::Anthropic {
            cfg_text.push_str(&format!(
                "header = \"anthropic-version: {ANTHROPIC_API_VERSION}\"\n"
            ));
        }
        stdin
            .write_all(cfg_text.as_bytes())
            .map_err(|e| format!("write_curl_config_failed:{e}"))?;
        drop(stdin);

        let mut reader = BufReader::new(stdout);
        let mut line = String::new();
        let mut text_chunks = Vec::new();
        let mut reported_model: Option<String> = None;
        let mut terminal_events = Vec::new();
        let mut terminal_usage: Option<UsageTotals> = None;
        let mut saw_done = false;
        while reader.read_line(&mut line).unwrap_or(0) > 0 {
            for ev in parse_sse_data_events(self.profile.dialect, &line) {
                match ev {
                    SseParsedEvent::TextDelta(t) => {
                        on_delta(&t);
                        text_chunks.push(t);
                    }
                    SseParsedEvent::Model(m) => {
                        if reported_model.is_none() {
                            reported_model = Some(m);
                        }
                    }
                    SseParsedEvent::Usage(u) => {
                        terminal_usage = Some(u);
                    }
                    SseParsedEvent::Error(e) => {
                        terminal_events.push(TurnTerminalEvent::ProtocolError(e));
                    }
                    SseParsedEvent::Done => {
                        saw_done = true;
                    }
                }
            }
            line.clear();
        }
        drop(lease);
        let _ = proc.terminate_and_reap(200);
        if !saw_done && stop.is_stopped() {
            return Err(TURN_STOPPED.to_string());
        }
        if saw_done || !text_chunks.is_empty() {
            terminal_events.push(TurnTerminalEvent::TurnCompleted);
        }
        Ok(crate::model_gateway::RawAdapterTurnOutput {
            text_chunks,
            reported_slot: Some(self.profile.slot_id.clone()),
            reported_init_model: reported_model.clone(),
            reported_model,
            reported_effort: None,
            upstream_session_id: req.session_id.clone(),
            terminal_events,
            streamed_usage: None,
            terminal_usage,
        })
    }
}

impl ModelRuntimeAdapter for CustomApiSseAdapter {
    fn capabilities(&self) -> ModelCapabilities {
        ModelCapabilities {
            protocol: ProviderProtocol::OfficialRestApi,
            supports_streaming: true,
            supports_image_input: true,
            supports_interrupt: true,
            supports_resume: false,
            supported_efforts: vec![
                ReasoningEffort::Low,
                ReasoningEffort::Medium,
                ReasoningEffort::High,
                ReasoningEffort::Max,
            ],
        }
    }

    fn start_turn(
        &self,
        req: &TurnRequest,
    ) -> Result<crate::model_gateway::RawAdapterTurnOutput, String> {
        self.start_turn_streaming(req, &mut |_| {})
    }

    fn start_turn_streaming(
        &self,
        req: &TurnRequest,
        on_delta: &mut dyn FnMut(&str),
    ) -> Result<crate::model_gateway::RawAdapterTurnOutput, String> {
        self.start_turn_stoppable(req, &Arc::default(), on_delta)
    }

    fn interrupt(&self, _turn_id: &str) -> Result<(), String> {
        Ok(())
    }

    fn resume_session(&self, _upstream_session_id: &str) -> Result<(), String> {
        Ok(())
    }
}
