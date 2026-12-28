use serde_json::Value;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::sync::Arc;
use std::time::{Duration, Instant};
use studio_glacier::estop_controller::DirectEStopController;
use studio_glacier::process_supervisor::ProcessGroupHandle;

const LOAD_TIMEOUT: Duration = Duration::from_secs(20);

#[derive(Debug)]
pub struct WebTaskWindow {
    pub pid: u32,
    pub content_top: f64,
    /// True when the window opened its interactive address bar and expects HyperDive to type the URL.
    pub address_ready: bool,
    _process: ProcessGroupHandle,
}

pub fn shell_beside(hyperdive_bin: &Path) -> Option<PathBuf> {
    hyperdive_bin
        .parent()
        .map(|d| d.join("studio-desktop"))
        .filter(|p| p.is_file())
}

// RATIONALE: the window is dropped, and its process ended, together with the task, so no page keeps running unattended.
pub fn open(
    shell: &Path,
    url: &str,
    estop: &Arc<DirectEStopController>,
    evidence_dir: &Path,
) -> Result<WebTaskWindow, String> {
    let mut cmd = Command::new(shell);
    cmd.args(["--web-task", url])
        .env(
            "STUDIO_TASK_WINDOW_HEARTBEAT",
            evidence_dir.join("stream.json"),
        )
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut process = ProcessGroupHandle::spawn_command(cmd, Some(Arc::clone(estop)))
        .map_err(|_| "web_window_start_failed".to_string())?;
    let stdout = process.take_stdout().ok_or("web_window_start_failed")?;
    let (tx, rx) = mpsc::channel::<Value>();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if let Ok(event) = serde_json::from_str(&line) {
                let _ = tx.send(event);
            }
        }
    });
    let deadline = Instant::now() + LOAD_TIMEOUT;
    let mut opened = None;
    let mut loaded = false;
    let mut address_ready = false;
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let event = rx.recv_timeout(left).map_err(|e| match e {
            mpsc::RecvTimeoutError::Timeout => "web_page_load_timeout".to_string(),
            mpsc::RecvTimeoutError::Disconnected => "web_window_closed".to_string(),
        })?;
        match event["event"].as_str() {
            Some("open") => {
                let pid = event["pid"].as_u64().and_then(|p| u32::try_from(p).ok());
                let top = event["content_top"].as_f64();
                opened = pid.filter(|p| *p == process.pgid()).zip(top);
                if opened.is_none() {
                    return Err("web_window_identity_mismatch".to_string());
                }
            }
            Some("address_ready") => address_ready = true,
            Some("loaded") => loaded = true,
            _ => {}
        }
        if let Some((pid, content_top)) = opened {
            if loaded || address_ready {
                return Ok(WebTaskWindow {
                    pid,
                    content_top,
                    address_ready,
                    _process: process,
                });
            }
        }
    }
}
