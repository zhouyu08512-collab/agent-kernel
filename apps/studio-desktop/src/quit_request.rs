use crate::http_frame;
use serde_json::Value;
use std::sync::mpsc;
use std::time::Duration;

pub const READINESS_TIMEOUT: Duration = Duration::from_secs(4);
pub const ANSWER_TIMEOUT: Duration = Duration::from_secs(120);
pub const WAIT_CAP: Duration = Duration::from_secs(600);

// RATIONALE: what ⌘Q would end right now, as reported by the server. A failed, slow or malformed answer is "unknown", which counts as busy: the app never quits on a guess.
pub fn busy_from_response(
    resp: Option<Result<http_frame::HttpResponse, &'static str>>,
) -> Vec<String> {
    let unknown = || vec!["unknown".to_string()];
    let Some(Ok(r)) = resp else {
        return unknown();
    };
    if r.status != 200 {
        return unknown();
    }
    let Ok(v) = serde_json::from_slice::<Value>(&r.body) else {
        return unknown();
    };
    if v["ok"] != true {
        return unknown();
    }
    let Some(items) = v["busy"].as_array() else {
        return unknown();
    };
    items
        .iter()
        .map(|i| i["kind"].as_str().unwrap_or("unknown").to_string())
        .collect()
}

pub fn fetch_busy(url: &str, token: &str, timeout: Duration) -> Vec<String> {
    let (tx, rx) = mpsc::channel();
    let (url, token) = (url.to_string(), token.to_string());
    let _ = std::thread::Builder::new()
        .name("quit-readiness".into())
        .spawn(move || {
            let _ = tx.send(http_frame::request(
                &url,
                "GET",
                "/api/shell/quit-readiness",
                &token,
                None,
            ));
        });
    busy_from_response(rx.recv_timeout(timeout).ok())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    Accept,
    Decline(String),
}

// RATIONALE: without a window nobody can be asked, so a busy headless shell always declines.
pub fn headless_decision(busy: &[String]) -> Decision {
    if busy.is_empty() {
        Decision::Accept
    } else {
        Decision::Decline(format!("busy:{}", busy.join(",")))
    }
}

pub fn installing_message() -> &'static str {
    "AK Studio Next 正在安装更新，安装完成后再打开。/ AK Studio Next is being updated; open it again when the installer has finished."
}
