use crate::browser_visual::{base64_decode, decode_png, RgbaImage};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::path::Path;
use studio_glacier::estop_controller::DirectEStopController;
use studio_glacier::process_supervisor::{run_supervised, SupervisedRunSpec, SupervisedStatus};

const TIMEOUT_MS: u64 = 15_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeShot {
    pub status: &'static str,
    pub png_base64: Option<String>,
}

impl NativeShot {
    pub fn without_image(status: &'static str) -> Self {
        Self {
            status,
            png_base64: None,
        }
    }

    pub fn failure(&self) -> Option<&'static str> {
        match self.status {
            "blank" => Some("native_blank"),
            "load_failed" => Some("native_load_failed"),
            "page_crashed" => Some("native_page_crashed"),
            _ => None,
        }
    }
}

#[derive(Debug, Deserialize)]
struct Answer {
    status: String,
    png: Option<String>,
}

// RATIONALE: a page elsewhere would be fetched a second time without the visitor's session, so only pages served by this Mac are opened again.
pub fn is_local_page(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("http://") else {
        return false;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let (host, port) = match authority.rsplit_once(':') {
        Some((host, port)) if !port.ends_with(']') => (host, Some(port)),
        _ => (authority, None),
    };
    port.is_none_or(|p| p.parse::<u16>().is_ok())
        && ["127.0.0.1", "localhost", "[::1]"].contains(&host)
}

fn is_blank(image: &RgbaImage) -> bool {
    let (pixels, _) = image.pixels.as_chunks::<4>();
    pixels.windows(2).all(|pair| pair[0] == pair[1])
}

fn read_answer(line: Option<&String>) -> NativeShot {
    let answer = line.and_then(|l| serde_json::from_str::<Answer>(l).ok());
    let Some(answer) = answer else {
        return NativeShot::without_image("snapshot_failed");
    };
    match (answer.status.as_str(), answer.png) {
        ("ok", Some(png)) => match base64_decode(&png).and_then(|raw| decode_png(&raw)) {
            Ok(image) => NativeShot {
                status: if is_blank(&image) { "blank" } else { "ok" },
                png_base64: Some(png),
            },
            Err(_) => NativeShot::without_image("snapshot_failed"),
        },
        ("load_failed", _) => NativeShot::without_image("load_failed"),
        ("page_crashed", _) => NativeShot::without_image("page_crashed"),
        ("left_page", _) => NativeShot::without_image("left_page"),
        ("timeout", _) => NativeShot::without_image("timeout"),
        ("refused", _) => NativeShot::without_image("not_local"),
        _ => NativeShot::without_image("snapshot_failed"),
    }
}

pub fn capture(
    helper: Option<&Path>,
    url: &str,
    control_port: Option<u16>,
    estop: &DirectEStopController,
) -> NativeShot {
    let Some(helper) = helper else {
        return NativeShot::without_image("not_available");
    };
    if !is_local_page(url) {
        return NativeShot::without_image("not_local");
    }
    // Security invariant: the helper runs page code, so it gets only what macOS needs to start a program and none of Studio's own environment.
    let env: BTreeMap<String, String> = ["HOME", "USER", "TMPDIR", "LANG"]
        .into_iter()
        .filter_map(|key| Some((key.to_string(), std::env::var(key).ok()?)))
        .chain([("PATH".to_string(), "/usr/bin:/bin".to_string())])
        .collect();
    let done = run_supervised(
        &SupervisedRunSpec {
            program: helper.display().to_string(),
            args: vec![
                url.to_string(),
                control_port.unwrap_or_default().to_string(),
            ],
            cwd: None,
            env,
            require_terminal_marker: false,
            overall_timeout_ms: TIMEOUT_MS,
            post_eof_timeout_ms: 2_000,
            kill_grace_ms: 200,
        },
        None,
        Some(estop),
    );
    match done.status {
        SupervisedStatus::Completed => read_answer(done.stdout_lines.first()),
        SupervisedStatus::Cancelled => NativeShot::without_image("stopped"),
        SupervisedStatus::FailedTimeout => NativeShot::without_image("timeout"),
        _ => NativeShot::without_image("snapshot_failed"),
    }
}
