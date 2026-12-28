use crate::account_vault::AccountVendor;
use crate::official_login::SlotCommand;
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::process::{ChildStdin, Stdio};
use std::sync::{mpsc, Arc};
use std::thread;
use std::time::Duration;
use studio_glacier::estop_controller::DirectEStopController;

const QUERY_DEADLINE: Duration = Duration::from_secs(30);
const MAX_ANSWER: u64 = 512 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PoolReading {
    pub pool_id: String,
    pub pool_label: String,
    pub remaining_percent: Option<u8>,
    pub reset_epoch_ms: Option<u64>,
}

// RATIONALE: only vendors with a documented command that answers without a conversation are listed; the others report what is left in their own replies or not at all.
pub fn quota_query_args(vendor: AccountVendor) -> Option<&'static [&'static str]> {
    match vendor {
        AccountVendor::Codex => Some(&["app-server", "--listen", "stdio://"]),
        AccountVendor::Antigravity => Some(&["usage", "--json"]),
        AccountVendor::Claude | AccountVendor::Gemini | AccountVendor::CustomApi => None,
    }
}

pub fn query_official_quota(
    command: &SlotCommand,
    estop: &Arc<DirectEStopController>,
) -> Result<Vec<PoolReading>, &'static str> {
    let asks_codex = command.vendor == AccountVendor::Codex;
    let stdin = if asks_codex {
        Stdio::piped()
    } else {
        Stdio::null()
    };
    let mut process =
        command.spawn(&command.args, [stdin, Stdio::piped(), Stdio::null()], estop)?;
    let stdin = process.take_stdin();
    let stdout = process.take_stdout().ok_or("could_not_start")?;
    let (sender, answer) = mpsc::channel();
    thread::spawn(move || {
        let _ = sender.send(match stdin {
            Some(stdin) => ask_codex(stdin, stdout),
            None => read_agy_usage(stdout),
        });
    });
    let answer = answer.recv_timeout(QUERY_DEADLINE);
    process.terminate_and_reap(500);
    if estop.is_engaged() {
        return Err("estop_engaged");
    }
    answer.unwrap_or(Err("quota_query_timed_out"))
}

fn ask_codex(mut stdin: ChildStdin, stdout: impl Read) -> Result<Vec<PoolReading>, &'static str> {
    let mut lines = BufReader::new(stdout.take(MAX_ANSWER)).lines();
    let mut ask = |message: Value| {
        writeln!(stdin, "{message}")
            .and_then(|()| stdin.flush())
            .map_err(|_| "quota_query_failed")
    };
    let mut answer_to = |id: u64| loop {
        let line = lines
            .next()
            .and_then(Result::ok)
            .ok_or("quota_query_failed")?;
        let Ok(message) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if message.get("id").and_then(Value::as_u64) == Some(id) && message.get("method").is_none()
        {
            return message
                .get("result")
                .cloned()
                .ok_or("quota_query_refused_by_vendor");
        }
    };
    ask(json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": { "clientInfo": { "name": "studio-next", "version": "0.1.0" } }
    }))?;
    answer_to(1)?;
    ask(json!({ "jsonrpc": "2.0", "method": "initialized" }))?;
    ask(json!({ "jsonrpc": "2.0", "id": 2, "method": "account/rateLimits/read" }))?;
    let result = answer_to(2)?;
    if result.get("rateLimits").is_none() {
        return Err("quota_answer_unrecognised");
    }
    reported(read_stream_pools(&result))
}

fn read_agy_usage(stdout: impl Read) -> Result<Vec<PoolReading>, &'static str> {
    let mut text = String::new();
    stdout
        .take(MAX_ANSWER)
        .read_to_string(&mut text)
        .map_err(|_| "quota_query_failed")?;
    if text.trim().is_empty() {
        return Err("quota_query_failed");
    }
    let answer: Value = serde_json::from_str(&text).map_err(|_| "quota_answer_unrecognised")?;
    let groups = answer
        .pointer("/command/data/groups")
        .and_then(Value::as_array)
        .ok_or("quota_answer_unrecognised")?;
    reported(read_agy_groups(groups))
}

fn reported(pools: Vec<PoolReading>) -> Result<Vec<PoolReading>, &'static str> {
    if pools.is_empty() {
        return Err("quota_not_reported");
    }
    Ok(pools)
}

// RATIONALE: each model group shares a five-hour and a weekly limit; the tighter one decides whether the next message goes through, so that is the one shown and enforced.
fn read_agy_groups(groups: &[Value]) -> Vec<PoolReading> {
    let mut pools: Vec<PoolReading> = Vec::new();
    let buckets = groups
        .iter()
        .filter_map(|group| group.get("buckets").and_then(Value::as_array))
        .flatten();
    for bucket in buckets {
        let (Some(id), Some(left)) = (
            bucket.get("id").and_then(Value::as_str),
            bucket.get("remaining_fraction").and_then(Value::as_f64),
        ) else {
            continue;
        };
        let (pool_id, name) = match id {
            "gemini-5h" | "gemini-weekly" => ("gemini_models".to_string(), "Gemini Models"),
            "3p-5h" | "3p-weekly" => ("claude_gpt".to_string(), "Claude & GPT"),
            other if is_plain_id(other) => (format!("{EXTRA_POOL}{other}"), other),
            _ => continue,
        };
        let window = match bucket.get("window").and_then(Value::as_str) {
            Some("5h") => " · 5h",
            Some("weekly") => " · Weekly",
            _ => "",
        };
        let reading = PoolReading {
            pool_id,
            pool_label: format!("{name}{window}"),
            remaining_percent: percent_left(left * 100.0),
            reset_epoch_ms: bucket
                .get("reset_time")
                .and_then(Value::as_str)
                .and_then(epoch_ms_from_rfc3339),
        };
        match pools.iter_mut().find(|p| p.pool_id == reading.pool_id) {
            Some(known) if known.remaining_percent <= reading.remaining_percent => {}
            Some(known) => *known = reading,
            None => pools.push(reading),
        }
    }
    pools
}

const EXTRA_POOL: &str = "extra:";

pub fn is_extra_pool(pool_id: &str) -> bool {
    pool_id.starts_with(EXTRA_POOL)
}

fn is_plain_id(id: &str) -> bool {
    (1..=64).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

// RATIONALE: a used-up limit stops only the models it covers. Limits this build does not know are shown but never stop a message, because the vendor refuses it anyway when they matter.
pub fn pool_covers_model(pool_id: &str, model_id: &str) -> bool {
    let model = model_id.to_ascii_lowercase();
    match pool_id {
        "gemini_models" => model.contains("gemini"),
        "claude_gpt" => !model.contains("gemini"),
        "seven_day_opus" => model.contains("opus"),
        "seven_day_sonnet" => model.contains("sonnet"),
        other => !is_extra_pool(other),
    }
}

pub fn read_stream_pools(message: &Value) -> Vec<PoolReading> {
    if let Some(limits) = message.get("rateLimits") {
        return read_codex_windows(limits);
    }
    message
        .get("rate_limit_info")
        .and_then(read_claude_window)
        .into_iter()
        .collect()
}

fn read_codex_windows(limits: &Value) -> Vec<PoolReading> {
    let main_limit = limits
        .get("limitId")
        .and_then(Value::as_str)
        .is_none_or(|id| id == "codex");
    if !main_limit {
        return Vec::new();
    }
    ["primary", "secondary"]
        .iter()
        .filter_map(|slot| {
            let window = limits.get(slot)?;
            let used = window.get("usedPercent")?.as_f64()?;
            let (pool_id, pool_label) =
                match window.get("windowDurationMins").and_then(Value::as_u64) {
                    Some(300) => ("window_5h".to_string(), "5h Window".to_string()),
                    Some(10_080) => ("window_weekly".to_string(), "Weekly Window".to_string()),
                    Some(mins) => (format!("window_{mins}m"), format!("{mins} min Window")),
                    None => (format!("window_{slot}"), format!("{slot} window")),
                };
            Some(PoolReading {
                pool_id,
                pool_label,
                remaining_percent: percent_left(100.0 - used),
                reset_epoch_ms: window
                    .get("resetsAt")
                    .and_then(Value::as_u64)
                    .and_then(epoch_ms),
            })
        })
        .collect()
}

fn read_claude_window(info: &Value) -> Option<PoolReading> {
    let (pool_id, pool_label) = match info.get("rateLimitType")?.as_str()? {
        "five_hour" => ("window_5h", "5h Window"),
        "seven_day" => ("window_weekly", "Weekly Window"),
        "seven_day_opus" => ("seven_day_opus", "Opus Weekly"),
        "seven_day_sonnet" => ("seven_day_sonnet", "Sonnet Weekly"),
        _ => return None,
    };
    Some(PoolReading {
        pool_id: pool_id.to_string(),
        pool_label: pool_label.to_string(),
        remaining_percent: info
            .get("utilization")
            .and_then(Value::as_f64)
            .and_then(|used| percent_left((1.0 - used) * 100.0)),
        reset_epoch_ms: info
            .get("resetsAt")
            .and_then(Value::as_u64)
            .and_then(epoch_ms),
    })
}

// RATIONALE: rounded up, so zero is only ever shown, and only ever stops a message, when nothing is left.
fn percent_left(percent: f64) -> Option<u8> {
    percent
        .is_finite()
        .then(|| (percent - 1e-6).ceil().clamp(0.0, 100.0) as u8)
}

fn epoch_ms(raw: u64) -> Option<u64> {
    match raw {
        0 => None,
        seconds if seconds < 100_000_000_000 => Some(seconds * 1000),
        millis => Some(millis),
    }
}

fn epoch_ms_from_rfc3339(text: &str) -> Option<u64> {
    let (date, time) = text.strip_suffix('Z')?.split_once('T')?;
    let mut date = date.splitn(3, '-').map(str::parse::<i64>);
    let (year, month, day) = (date.next()?.ok()?, date.next()?.ok()?, date.next()?.ok()?);
    let whole = time.split('.').next()?;
    let mut time = whole.splitn(3, ':').map(str::parse::<i64>);
    let (hour, minute, second) = (time.next()?.ok()?, time.next()?.ok()?, time.next()?.ok()?);
    let in_range = (1..=12).contains(&month)
        && (1..=31).contains(&day)
        && (0..24).contains(&hour)
        && (0..60).contains(&minute)
        && (0..=60).contains(&second);
    if !in_range || !(1970..10_000).contains(&year) {
        return None;
    }
    let shifted = if month > 2 { year } else { year - 1 };
    let month_from_march = (month + 9) % 12;
    let day_of_year = (153 * month_from_march + 2) / 5 + day - 1;
    let days = 365 * shifted + shifted / 4 - shifted / 100 + shifted / 400 + day_of_year - 719_468;
    let seconds = days * 86_400 + hour * 3600 + minute * 60 + second;
    u64::try_from(seconds).ok().and_then(epoch_ms)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contract_official_quota_positive_times_match_the_calendar() {
        for (text, seconds) in [
            ("2026-12-20T14:38:34Z", 1_797_777_514),
            ("2026-10-16T23:59:02.000Z", 1_792_195_142),
            ("2000-02-29T00:00:00Z", 951_782_400),
            ("2027-03-01T00:00:00Z", 1_803_859_200),
        ] {
            assert_eq!(epoch_ms_from_rfc3339(text), Some(seconds * 1000), "{text}");
        }
    }

    #[test]
    fn contract_official_quota_negative_missing_reset_and_rounding_never_claim_used_up() {
        for text in ["1970-01-01T00:00:00Z", "", "soon", "2026-13-01T00:00:00Z"] {
            assert_eq!(epoch_ms_from_rfc3339(text), None, "{text}");
        }
        assert_eq!(percent_left(0.0), Some(0));
        assert_eq!(percent_left(-3.0), Some(0));
        assert_eq!(percent_left(0.02), Some(1));
        assert_eq!(percent_left(28.000_000_000_000_004), Some(28));
        assert_eq!(percent_left(f64::NAN), None);
    }
}
