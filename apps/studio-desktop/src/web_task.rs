use serde_json::json;
use std::env;
use std::os::unix::process::parent_id;
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use studio_seams::task_guards::is_web_task_url;
use tao::dpi::LogicalSize;
use tao::event::{Event, StartCause, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder};
use tao::window::WindowBuilder;
use wry::{NewWindowResponse, PageLoadEvent, PermissionResponse, WebViewBuilder};

const TITLE: &str = "AK 网页任务 · 连按两次 Esc 停止";
const PARENT_CHECK: Duration = Duration::from_millis(250);

// RATIONALE: pages use these two on their own frames; every other scheme could open local files or another app.
pub fn may_navigate(url: &str) -> bool {
    is_web_task_url(url) || url == "about:blank" || url.starts_with("blob:http")
}

fn strip_bare_slash(u: &str) -> Option<&str> {
    let rest = u
        .strip_prefix("https://")
        .or_else(|| u.strip_prefix("http://"))?;
    let trimmed = rest.strip_suffix('/').unwrap_or(rest);
    if !trimmed.contains(['/', '?', '#']) {
        Some(u.strip_suffix('/').unwrap_or(u))
    } else {
        None
    }
}

/// Checks whether a typed or WKWebView-normalized URL matches the explicitly authorized target URL.
/// Preserves full paths, queries, fragments, and localhost/127.0.0.1 while allowing only bare-origin
/// trailing-slash normalization (e.g. `https://example.com` <-> `https://example.com/`).
pub fn urls_match_for_submission(candidate: &str, allowed: &str) -> bool {
    let c = candidate.trim();
    let a = allowed.trim();
    if !is_web_task_url(c) || !is_web_task_url(a) {
        return false;
    }
    if c == a {
        return true;
    }
    match (strip_bare_slash(c), strip_bare_slash(a)) {
        (Some(cn), Some(an)) => cn == an,
        _ => false,
    }
}

fn escape_js_string(raw: &str) -> String {
    serde_json::to_string(raw)
        .unwrap_or_else(|_| "\"\"".to_string())
        .replace('<', "\\u003c")
        .replace('>', "\\u003e")
        .replace('&', "\\u0026")
}

/// Minimal blank interactive address-bar page shown before navigation.
/// Only navigates when real keyboard Enter (`event.isTrusted`) submits a URL matching `allowed_url`.
/// Once navigated, this page is replaced completely; zero script or IPC channel exists on the target site.
pub fn build_address_bar_html(allowed_url: &str) -> String {
    let allowed_js = escape_js_string(allowed_url);
    let placeholder = allowed_url
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;");
    format!(
        r#"<!doctype html>
<html lang="zh-CN">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'unsafe-inline'; script-src 'unsafe-inline'">
<title>AK 网页任务</title>
<style>
:root{{color-scheme:light dark;font-family:-apple-system,BlinkMacSystemFont,system-ui,sans-serif}}
body{{margin:0;padding:24px;display:flex;flex-direction:column;gap:12px}}
.bar{{display:flex;gap:8px;align-items:center}}
#ak-url{{flex:1;padding:10px 12px;font-size:15px;border-radius:8px;border:1px solid color-mix(in srgb,currentColor 28%,transparent)}}
#ak-status{{font-size:13px;opacity:.75}}
</style>
</head>
<body>
<div class="bar">
  <input id="ak-url" type="text" autofocus autocomplete="off" autocorrect="off" autocapitalize="off" spellcheck="false" aria-label="目标网址" placeholder="{placeholder}">
</div>
<div id="ak-status">等待输入授权网址后按 Enter 访问</div>
<script>
(function(){{
  const ALLOWED = {allowed_js};
  const input = document.getElementById('ak-url');
  const status = document.getElementById('ak-status');
  function normBare(u){{
    const m = u.match(/^(https?:\/\/[^/?#]+)\/?$/);
    return m ? m[1] : u;
  }}
  function matchesAllowed(raw){{
    const t = raw.trim();
    return t === ALLOWED || normBare(t) === normBare(ALLOWED);
  }}
  function focusInput(){{
    if (input && !input.readOnly) {{ input.focus(); }}
  }}
  window.addEventListener('load', focusInput);
  window.addEventListener('focus', focusInput);
  focusInput();
  input.addEventListener('keydown', function(e){{
    if (e.key === 'Enter' && e.isTrusted) {{
      e.preventDefault();
      if (matchesAllowed(input.value)) {{
        input.readOnly = true;
        status.textContent = '正在载入…';
        window.location.assign(ALLOWED);
      }} else {{
        status.textContent = '网址与授权目标不一致，已拒绝';
      }}
    }}
  }});
}})();
</script>
</body>
</html>"#
    )
}

pub fn content_top(outer_height: f64, inner_height: f64) -> f64 {
    let top = outer_height - inner_height;
    if top.is_finite() {
        top.clamp(0.0, 200.0)
    } else {
        0.0
    }
}

fn report(line: &serde_json::Value) {
    use std::io::Write;
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{line}").and_then(|()| out.flush());
}

#[derive(Debug, Clone, Copy)]
enum ShellEvent {
    ParentGone,
    Restore(u64),
}

fn wall_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

// The isolated window can only show itself, never another application. The page
// has no access to this file or to the event queue.
fn return_signal(raw: &[u8], pid: u32, now: u64) -> Option<u64> {
    if raw.len() > 1024 {
        return None;
    }
    let message: serde_json::Value = serde_json::from_slice(raw).ok()?;
    let at = message["at_ms"].as_u64()?;
    (message["pid"] == pid
        && message["yielding"] == true
        && message["restore_focus"] == true
        && message["frame"].as_u64()? > 0
        && message["window_id"].as_u64()? > 0
        && now.checked_sub(at)? <= 400)
        .then_some(at)
}

// Security invariant: the target page runs in a throwaway session with no injected script,
// no message channel, no downloads, no pop-ups and no device permissions; Studio only sees pixels.
pub fn run(url: &str) -> ExitCode {
    if !is_web_task_url(url) {
        eprintln!("web_task_url_refused");
        return ExitCode::from(2);
    }
    let hidden = env::var_os("STUDIO_WEB_TASK_HIDDEN").is_some();
    #[allow(unused_mut)]
    let mut event_loop = EventLoopBuilder::<ShellEvent>::with_user_event().build();
    #[cfg(target_os = "macos")]
    if hidden {
        use tao::platform::macos::{ActivationPolicy, EventLoopExtMacOS};
        event_loop.set_activation_policy(ActivationPolicy::Prohibited);
    }
    let window = match WindowBuilder::new()
        .with_title(TITLE)
        .with_inner_size(LogicalSize::new(1100.0, 760.0))
        .with_visible(!hidden)
        .build(&event_loop)
    {
        Ok(w) => w,
        Err(_) => {
            eprintln!("web_task_window_failed");
            return ExitCode::from(1);
        }
    };

    let allowed_nav = url.to_string();
    let allowed_load = url.to_string();
    let submitted = Arc::new(AtomicBool::new(false));
    let submitted_nav = Arc::clone(&submitted);
    let submitted_load = Arc::clone(&submitted);
    let address_ready_sent = Arc::new(AtomicBool::new(false));

    let webview = WebViewBuilder::new()
        .with_incognito(true)
        .with_navigation_handler(move |next| {
            if !submitted_nav.load(Ordering::SeqCst) {
                if next == "about:blank" {
                    return true;
                }
                if urls_match_for_submission(&next, &allowed_nav) {
                    submitted_nav.store(true, Ordering::SeqCst);
                    report(&json!({ "event": "navigating", "url": next }));
                    return true;
                }
                return false;
            }
            may_navigate(&next)
        })
        .with_new_window_req_handler(|_, _| NewWindowResponse::Deny)
        .with_download_started_handler(|_, _| false)
        .with_permission_handler(|_| PermissionResponse::Deny)
        .with_on_page_load_handler(move |event, loaded_url| match event {
            PageLoadEvent::Started => {
                if submitted_load.load(Ordering::SeqCst) && is_web_task_url(&loaded_url) {
                    report(&json!({ "event": "navigating", "url": loaded_url }));
                }
            }
            PageLoadEvent::Finished => {
                if !submitted_load.load(Ordering::SeqCst) {
                    if !address_ready_sent.swap(true, Ordering::SeqCst) {
                        report(&json!({ "event": "address_ready", "url": allowed_load }));
                    }
                } else if is_web_task_url(&loaded_url) {
                    report(&json!({ "event": "loaded", "url": loaded_url }));
                }
            }
        })
        .with_html(build_address_bar_html(url))
        .build(&window);
    let Ok(webview) = webview else {
        eprintln!("web_task_view_failed");
        return ExitCode::from(1);
    };
    let scale = window.scale_factor();
    let top = content_top(
        window.outer_size().to_logical::<f64>(scale).height,
        window.inner_size().to_logical::<f64>(scale).height,
    );
    report(&json!({ "event": "open", "pid": std::process::id(), "content_top": top }));

    let parent = parent_id();
    let proxy = event_loop.create_proxy();
    let heartbeat = env::var_os("STUDIO_TASK_WINDOW_HEARTBEAT").map(std::path::PathBuf::from);
    std::thread::spawn(move || {
        let mut sent = false;
        while parent_id() == parent {
            if let Some(path) = heartbeat.as_ref().filter(|_| !hidden) {
                if let Ok(data) = std::fs::read(path) {
                    let request = return_signal(&data, std::process::id(), wall_ms());
                    if let Some(at) = request.filter(|_| !sent) {
                        let _ = proxy.send_event(ShellEvent::Restore(at));
                    }
                    sent = request.is_some();
                }
            }
            std::thread::sleep(PARENT_CHECK);
        }
        let _ = proxy.send_event(ShellEvent::ParentGone);
    });
    event_loop.run(move |event, _, control_flow| {
        // Present once on launch, then only on a fresh, idle, same-process request.
        if !hidden && matches!(event, Event::NewEvents(StartCause::Init)) {
            window.set_focus();
            let _ = webview.focus();
        }
        *control_flow = match event {
            Event::UserEvent(ShellEvent::Restore(at)) => {
                if !hidden
                    && parent_id() == parent
                    && wall_ms().checked_sub(at).is_some_and(|age| age <= 400)
                {
                    window.set_focus();
                    let _ = webview.focus();
                }
                ControlFlow::Wait
            }
            Event::UserEvent(ShellEvent::ParentGone)
            | Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            } => ControlFlow::Exit,
            _ => ControlFlow::Wait,
        };
    })
}

#[cfg(test)]
mod focus_tests {
    use super::*;
    #[test]
    fn only_fresh_same_window_idle_signal_may_restore() {
        let msg = json!({"pid":8,"window_id":12,"frame":3,"at_ms":800,"yielding":true,"restore_focus":true});
        let check =
            |m: &serde_json::Value, pid, at| return_signal(m.to_string().as_bytes(), pid, at);
        assert_eq!(check(&msg, 8, 900), Some(800));
        assert_eq!(check(&msg, 7, 900), None);
        assert_eq!(check(&msg, 8, 1201), None);
        assert_eq!(check(&msg, 8, 799), None);
        for key in [
            "yielding",
            "restore_focus",
            "frame",
            "window_id",
            "at_ms",
            "pid",
        ] {
            let mut invalid = msg.clone();
            invalid[key] = json!(0);
            assert_eq!(check(&invalid, 8, 930), None);
        }
    }
}
