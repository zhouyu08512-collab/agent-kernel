use std::collections::HashMap;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub const MIN_INTERVAL: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NotifyKind {
    TaskDone,
    NeedsApproval,
    ServerDown,
}

impl NotifyKind {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "task_done" => Some(Self::TaskDone),
            "needs_approval" => Some(Self::NeedsApproval),
            "server_down" => Some(Self::ServerDown),
            _ => None,
        }
    }

    // Security invariant: notification text is fixed per kind, so no conversation text, path or secret can leave through the notification centre.
    pub fn text(self) -> (&'static str, &'static str) {
        match self {
            Self::TaskDone => ("AK Studio", "一个长任务完成了"),
            Self::NeedsApproval => ("AK Studio", "有一步需要你审批"),
            Self::ServerDown => ("AK Studio", "后台服务停止了，请回到窗口查看"),
        }
    }
}

pub trait NotifySink: Send + Sync {
    fn deliver(&self, title: &str, body: &str) -> Result<(), String>;
}

// RATIONALE: the default sink is the system `osascript` notification, which needs no runtime permission request; STUDIO_DESKTOP_NOTIFIER swaps in a recorder so tests never post a real notification.
#[derive(Debug, Clone)]
pub struct CommandSink {
    pub program: Option<PathBuf>,
}

impl CommandSink {
    pub fn from_env() -> Self {
        Self {
            program: std::env::var_os("STUDIO_DESKTOP_NOTIFIER").map(PathBuf::from),
        }
    }
}

impl NotifySink for CommandSink {
    fn deliver(&self, title: &str, body: &str) -> Result<(), String> {
        let status = match &self.program {
            Some(p) => Command::new(p)
                .args([title, body])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status(),
            None => Command::new("/usr/bin/osascript")
                .args([
                    "-e",
                    &format!("display notification \"{body}\" with title \"{title}\""),
                ])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status(),
        };
        match status {
            Ok(s) if s.success() => Ok(()),
            _ => Err("notify_failed".into()),
        }
    }
}

pub struct Notifier<S: NotifySink> {
    sink: S,
    last: Mutex<HashMap<NotifyKind, Instant>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotifyOutcome {
    Sent,
    WindowFocused,
    RateLimited,
    Failed,
}

impl<S: NotifySink> Notifier<S> {
    pub fn new(sink: S) -> Self {
        Self {
            sink,
            last: Mutex::new(HashMap::new()),
        }
    }

    // RATIONALE: a notification only makes sense when the user is elsewhere, and at most one per kind every 10 s, so a burst of completions never floods the screen.
    pub fn notify(&self, kind: NotifyKind, window_focused: bool, now: Instant) -> NotifyOutcome {
        if window_focused {
            return NotifyOutcome::WindowFocused;
        }
        let Ok(mut last) = self.last.lock() else {
            return NotifyOutcome::Failed;
        };
        if last
            .get(&kind)
            .is_some_and(|t| now.saturating_duration_since(*t) < MIN_INTERVAL)
        {
            return NotifyOutcome::RateLimited;
        }
        let (title, body) = kind.text();
        match self.sink.deliver(title, body) {
            Ok(()) => {
                last.insert(kind, now);
                NotifyOutcome::Sent
            }
            Err(_) => NotifyOutcome::Failed,
        }
    }
}

impl<S: NotifySink> std::fmt::Debug for Notifier<S> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Notifier")
    }
}
