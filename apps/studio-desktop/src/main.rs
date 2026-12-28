#![forbid(unsafe_code)]

use muda::accelerator::{Accelerator, Code, Modifiers};
use muda::{Menu, MenuEvent, MenuItem, PredefinedMenuItem, Submenu};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::env;
use std::fs;
use std::io::BufRead;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use studio_desktop::app_env;
use studio_desktop::bridge::{self, IpcMessage};
use studio_desktop::folder_pick::{self, FolderPicker, PickResult};
use studio_desktop::instance_lock::{self, Acquire, QuitEvent, QuitSession};
use studio_desktop::notifier::{CommandSink, Notifier, NotifyKind};
use studio_desktop::quit_request::{self, Decision};
use studio_desktop::supervisor::{describe, Handshake, ServerSpec, SupEvent, Supervisor};
use tao::dpi::{LogicalSize, PhysicalPosition};
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder};
use tao::window::{UserAttentionType, WindowBuilder};
use wry::{PageLoadEvent, PermissionKind, PermissionResponse, WebViewBuilder};

fn parse_http_loopback_port(url: &str) -> Option<u16> {
    let rest = url.strip_prefix("http://")?;
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..end];
    if authority.is_empty()
        || authority.contains('@')
        || authority.contains('\\')
        || authority.chars().any(char::is_whitespace)
    {
        return None;
    }
    let (host, port_str) = authority.split_once(':')?;
    if port_str.contains(':') || !port_str.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let is_loopback = host == "127.0.0.1" || host.eq_ignore_ascii_case("localhost");
    if !is_loopback {
        return None;
    }
    port_str.parse::<u16>().ok().filter(|&p| p > 0)
}

// Security invariant: microphone/media access in the desktop shell is granted ONLY when
// the active top-level page matches Studio's own local loopback origin (127.0.0.1:<port>
// or localhost:<port>); every external or mismatched-port origin is denied.
fn is_studio_loopback_origin(url: &str, studio_url: &str) -> bool {
    let Some(studio_port) = parse_http_loopback_port(studio_url) else {
        return false;
    };
    parse_http_loopback_port(url) == Some(studio_port)
}

fn decide_webview_permission(
    kind: PermissionKind,
    loaded_url: &str,
    studio_url: &str,
) -> PermissionResponse {
    if !is_studio_loopback_origin(loaded_url, studio_url) {
        return PermissionResponse::Deny;
    }
    match kind {
        PermissionKind::Microphone | PermissionKind::Autoplay => PermissionResponse::Allow,
        _ => PermissionResponse::Deny,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
struct WindowGeometry {
    width: f64,
    height: f64,
    x: Option<i32>,
    y: Option<i32>,
}

impl Default for WindowGeometry {
    fn default() -> Self {
        Self {
            width: 1280.0,
            height: 840.0,
            x: None,
            y: None,
        }
    }
}

impl WindowGeometry {
    fn clamped(self) -> Self {
        Self {
            width: self.width.clamp(820.0, 3840.0),
            height: self.height.clamp(600.0, 2400.0),
            x: self.x,
            y: self.y,
        }
    }
}

// RATIONALE: STUDIO_DESKTOP_DATA_DIR isolates tests and side-by-side builds; the default is this shell's own folder, never the installed Agent Kernel Studio's.
fn data_dir() -> PathBuf {
    if let Some(d) = env::var_os("STUDIO_DESKTOP_DATA_DIR") {
        return PathBuf::from(d);
    }
    env::var_os("HOME")
        .map(|h| PathBuf::from(h).join("Library/Application Support/studio-next-desktop"))
        .unwrap_or_else(|| PathBuf::from("/tmp/studio-next-desktop"))
}

fn geometry_path() -> PathBuf {
    data_dir().join("window.json")
}

fn load_geometry() -> WindowGeometry {
    fs::read_to_string(geometry_path())
        .ok()
        .and_then(|raw| serde_json::from_str::<WindowGeometry>(&raw).ok())
        .map(WindowGeometry::clamped)
        .unwrap_or_default()
}

fn save_geometry(geom: WindowGeometry) {
    if let Ok(raw) = serde_json::to_string_pretty(&geom.clamped()) {
        let _ = fs::write(geometry_path(), raw);
    }
}

fn resolve_sibling_binary(name: &str) -> Option<PathBuf> {
    let exe = env::current_exe().ok()?;
    let sibling = exe.parent()?.join(name);
    sibling.is_file().then_some(sibling)
}

fn bundle_contents() -> Option<String> {
    let exe = env::current_exe().ok()?.display().to_string();
    let idx = exe.find(".app/Contents/MacOS/")?;
    Some(exe[..idx + ".app/Contents/".len()].to_string())
}

fn server_spec() -> ServerSpec {
    let bundle = bundle_contents();
    let start = env::var_os("STUDIO_DESKTOP_WORKSPACE")
        .map(PathBuf::from)
        .unwrap_or_else(|| env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
    let home = env::var_os("HOME").map(PathBuf::from);
    let workspace = if bundle.is_some() {
        app_env::usable_workspace(&start, home.as_deref())
    } else {
        start
    };
    let web_dir = env::var_os("STUDIO_DESKTOP_WEB_DIR")
        .map(PathBuf::from)
        .or_else(|| app_env::bundled_web_dir(bundle.as_deref()))
        .or_else(|| {
            let cand = workspace.join("apps/studio-web/dist");
            cand.is_dir().then_some(cand)
        });
    let bin = env::var_os("STUDIO_DESKTOP_SERVER_BIN")
        .map(PathBuf::from)
        .or_else(|| resolve_sibling_binary("studio-server"))
        .unwrap_or_else(|| PathBuf::from("target/debug/studio-server"));
    ServerSpec {
        bin,
        workspace,
        web_dir,
        hyperdive_bin: resolve_sibling_binary("studio-hyperdive"),
        data_dir: env::var_os("STUDIO_DESKTOP_SERVER_DATA_DIR").map(PathBuf::from),
        log_dir: data_dir().join("logs"),
        bundle_contents: bundle,
    }
}

struct RfdPicker;

impl FolderPicker for RfdPicker {
    fn pick(&self) -> Option<PathBuf> {
        rfd::FileDialog::new()
            .set_title("选择项目文件夹")
            .pick_folder()
    }
}

// RATIONALE: headless mode drives the same lock, supervisor and quit path without a window, so real-process tests never put UI on the developer's screen.
fn run_headless() -> ExitCode {
    app_env::prepare_when_bundled(bundle_contents().as_deref());
    let lock = match instance_lock::acquire(&data_dir()) {
        Ok(Acquire::Primary(l)) => l,
        Ok(Acquire::Secondary { woke, installing }) => {
            println!("SECONDARY woke={woke}");
            if installing {
                println!("INSTALLING {}", quit_request::installing_message());
            }
            return ExitCode::SUCCESS;
        }
        Err(e) => {
            eprintln!("lock_failed:{}: {e}", e.kind());
            return ExitCode::from(1);
        }
    };
    enum Ev {
        Line(String),
        Eof,
        Quit(QuitEvent),
    }
    let (tx, rx) = mpsc::channel::<Ev>();
    {
        let tx = tx.clone();
        let _ = lock.serve(
            || println!("WAKE"),
            Some(Arc::new(move |e| {
                let _ = tx.send(Ev::Quit(e));
            })),
        );
    }
    let current: Arc<Mutex<Option<(String, String)>>> = Arc::new(Mutex::new(None));
    let sup = {
        let current = Arc::clone(&current);
        Supervisor::new(server_spec(), move |e| {
            if let SupEvent::Ready(h) = &e {
                if let Ok(mut c) = current.lock() {
                    *c = Some((h.url.clone(), h.token.clone()));
                }
                println!(
                    "READY {}",
                    json!({"url": h.url, "token": h.token, "pid": h.pid})
                );
            } else {
                println!("EVENT {}", describe(&e));
            }
        })
    };
    match sup.start() {
        Ok(h) => {
            if let Ok(mut c) = current.lock() {
                *c = Some((h.url.clone(), h.token.clone()));
            }
            println!(
                "READY {}",
                json!({"url": h.url, "token": h.token, "pid": h.pid})
            )
        }
        Err(e) => {
            println!("EVENT start_failed reason={e}");
            return ExitCode::from(1);
        }
    }
    if let Some(p) = sup.log_path() {
        println!("LOG {}", p.display());
    }
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines().map_while(Result::ok) {
            if tx.send(Ev::Line(line)).is_err() {
                return;
            }
        }
        let _ = tx.send(Ev::Eof);
    });
    let mut accepted: Option<QuitSession> = None;
    while let Ok(ev) = rx.recv() {
        match ev {
            Ev::Line(l) => match l.trim() {
                "retry" => sup.retry(),
                "quit" => break,
                _ => {}
            },
            Ev::Eof => break,
            Ev::Quit(QuitEvent::Confirmed(session)) => {
                let busy = match current.lock().ok().and_then(|c| c.clone()) {
                    Some((url, token)) => {
                        quit_request::fetch_busy(&url, &token, quit_request::READINESS_TIMEOUT)
                    }
                    None => vec!["unknown".to_string()],
                };
                match quit_request::headless_decision(&busy) {
                    Decision::Accept => {
                        session.accept();
                        println!("QUIT_REQUEST accepted");
                        accepted = Some(session);
                        break;
                    }
                    Decision::Decline(reason) => {
                        session.decline(&reason);
                        println!("QUIT_REQUEST declined {reason}");
                    }
                }
            }
            Ev::Quit(QuitEvent::Cancelled(id)) => println!("QUIT_REQUEST cancelled {id}"),
        }
    }
    let started = Instant::now();
    let r = sup.shutdown();
    println!(
        "QUIT {}",
        json!({"ms": started.elapsed().as_millis() as u64, "targeted": r.targeted, "killed": r.killed, "survivors": r.survivors})
    );
    drop(lock);
    drop(accepted);
    ExitCode::SUCCESS
}

#[derive(Debug)]
enum UserEvent {
    Wake,
    Sup(SupEvent),
    Menu(String),
    Ipc(String),
    Quit(QuitEvent),
}

fn accel(code: Code) -> Option<Accelerator> {
    Some(Accelerator::new(Some(Modifiers::SUPER), code))
}

fn build_menu() -> Result<Menu, muda::Error> {
    let menu = Menu::new();
    let app = Submenu::with_items(
        "AK Studio",
        true,
        &[
            &PredefinedMenuItem::about(None, None),
            &PredefinedMenuItem::separator(),
            &MenuItem::with_id("settings", "设置…", true, accel(Code::Comma)),
            &PredefinedMenuItem::separator(),
            &PredefinedMenuItem::hide(None),
            &PredefinedMenuItem::hide_others(None),
            &PredefinedMenuItem::separator(),
            &MenuItem::with_id("quit", "退出 AK Studio", true, accel(Code::KeyQ)),
        ],
    )?;
    let file = Submenu::with_items(
        "文件",
        true,
        &[&MenuItem::with_id(
            "add_folder",
            "添加项目文件夹…",
            true,
            accel(Code::KeyO),
        )],
    )?;
    let edit = Submenu::with_items(
        "编辑",
        true,
        &[
            &PredefinedMenuItem::undo(None),
            &PredefinedMenuItem::redo(None),
            &PredefinedMenuItem::separator(),
            &PredefinedMenuItem::cut(None),
            &PredefinedMenuItem::copy(None),
            &PredefinedMenuItem::paste(None),
            &PredefinedMenuItem::select_all(None),
            &PredefinedMenuItem::separator(),
            &MenuItem::with_id("find", "查找", true, accel(Code::KeyF)),
        ],
    )?;
    let view = Submenu::with_items(
        "显示",
        true,
        &[
            &MenuItem::with_id("toggle_sidebar", "显示或隐藏侧栏", true, accel(Code::KeyB)),
            &MenuItem::with_id(
                "toggle_panel",
                "显示或隐藏右侧面板",
                true,
                accel(Code::Backslash),
            ),
            &PredefinedMenuItem::separator(),
            &MenuItem::with_id("reload", "重新载入", true, accel(Code::KeyR)),
        ],
    )?;
    let window = Submenu::with_items(
        "窗口",
        true,
        &[
            &PredefinedMenuItem::minimize(None),
            &PredefinedMenuItem::fullscreen(None),
        ],
    )?;
    menu.append_items(&[&app, &file, &edit, &view, &window])?;
    Ok(menu)
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().collect();
    match args.get(1).map(String::as_str) {
        Some("--version") => {
            println!("studio-desktop {}", env!("CARGO_PKG_VERSION"));
            return ExitCode::SUCCESS;
        }
        Some("--check-config") => {
            let spec = server_spec();
            println!(
                "{}",
                json!({
                    "ok": true,
                    "shell": "wry-native",
                    "server_bin": spec.bin.display().to_string(),
                    "server_bin_exists": spec.bin.is_file(),
                    "web_dir_ready": spec.web_dir.is_some(),
                    "data_dir": data_dir().display().to_string(),
                    "product_verdict": "UNVERIFIED",
                    "release_auth": "CONDITIONS_NOT_MET"
                })
            );
            return ExitCode::SUCCESS;
        }
        Some("--headless") => return run_headless(),
        Some("--web-task") => {
            return studio_desktop::web_task::run(args.get(2).map_or("", String::as_str));
        }
        _ => {}
    }
    app_env::prepare_when_bundled(bundle_contents().as_deref());

    let lock = match instance_lock::acquire(&data_dir()) {
        Ok(Acquire::Primary(l)) => l,
        Ok(Acquire::Secondary { woke, installing }) => {
            eprintln!("studio_desktop_already_running woke={woke}");
            // RATIONALE: the installer holds the lock while it replaces the app; say so instead of quitting without a word.
            if installing {
                let _ = rfd::MessageDialog::new()
                    .set_title("AK Studio Next")
                    .set_description(quit_request::installing_message())
                    .set_level(rfd::MessageLevel::Info)
                    .show();
            }
            return ExitCode::SUCCESS;
        }
        Err(e) => {
            eprintln!("studio_desktop_lock_failed:{}: {e}", e.kind());
            return ExitCode::from(1);
        }
    };

    let event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build();
    let proxy = event_loop.create_proxy();
    {
        let p = proxy.clone();
        let q = Mutex::new(proxy.clone());
        let _ = lock.serve(
            move || {
                let _ = p.send_event(UserEvent::Wake);
            },
            Some(Arc::new(move |e| {
                if let Ok(q) = q.lock() {
                    let _ = q.send_event(UserEvent::Quit(e));
                }
            })),
        );
    }
    let sup = {
        let p = proxy.clone();
        Supervisor::new(server_spec(), move |e| {
            let _ = p.send_event(UserEvent::Sup(e));
        })
    };
    let first = match sup.start() {
        Ok(h) => h,
        Err(err) => {
            eprintln!("studio_desktop_startup_error:{err}");
            return ExitCode::from(1);
        }
    };
    let current: Arc<Mutex<Handshake>> = Arc::new(Mutex::new(first.clone()));

    let menu = build_menu().ok();
    #[cfg(target_os = "macos")]
    if let Some(m) = &menu {
        m.init_for_nsapp();
    }
    {
        let p = proxy.clone();
        MenuEvent::set_event_handler(Some(move |e: MenuEvent| {
            let _ = p.send_event(UserEvent::Menu(e.id().0.clone()));
        }));
    }

    let geom = load_geometry();
    let mut builder = WindowBuilder::new()
        .with_title("AK Studio Next · 搭档工作台")
        .with_inner_size(LogicalSize::new(geom.width, geom.height));
    if let (Some(x), Some(y)) = (geom.x, geom.y) {
        builder = builder.with_position(PhysicalPosition::new(x, y));
    }
    let window = match builder.build(&event_loop) {
        Ok(w) => w,
        Err(err) => {
            sup.shutdown();
            eprintln!("create_window_failed:{err}");
            return ExitCode::from(1);
        }
    };
    let ipc_proxy = proxy.clone();
    let loaded_url: Arc<Mutex<String>> = Arc::new(Mutex::new(first.url.clone()));
    let loaded_for_load = Arc::clone(&loaded_url);
    let loaded_for_perm = Arc::clone(&loaded_url);
    let studio_for_perm = Arc::clone(&current);
    let webview = match WebViewBuilder::new()
        .with_initialization_script(bridge::session_init_script(&first.url, &first.token))
        .with_url(&first.url)
        .with_on_page_load_handler(move |_event: PageLoadEvent, url: String| {
            if let Ok(mut current_loaded) = loaded_for_load.lock() {
                *current_loaded = url;
            }
        })
        .with_permission_handler(move |kind| {
            let loaded = loaded_for_perm
                .lock()
                .map(|u| u.clone())
                .unwrap_or_default();
            let studio_url = studio_for_perm
                .lock()
                .map(|c| c.url.clone())
                .unwrap_or_default();
            decide_webview_permission(kind, &loaded, &studio_url)
        })
        .with_ipc_handler(move |req| {
            let _ = ipc_proxy.send_event(UserEvent::Ipc(req.body().clone()));
        })
        .build(&window)
    {
        Ok(wv) => wv,
        Err(err) => {
            sup.shutdown();
            eprintln!("create_webview_failed:{err}");
            return ExitCode::from(1);
        }
    };

    let notifier = Notifier::new(CommandSink::from_env());
    let mut geom_now = geom;
    let mut focused = true;
    let mut quitting = false;
    let mut lock_slot = Some(lock);
    let _menu_keepalive = menu;
    let mut quit_req: Option<(QuitSession, Instant)> = None;

    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::Wait;
        // RATIONALE: an unanswered quit request expires on its own: the prompt is withdrawn, the installer is told "no_answer" and the app keeps running.
        if quit_req.as_ref().is_some_and(|(_, until)| Instant::now() >= *until) {
            if let Some((s, _)) = quit_req.take() {
                s.decline("no_answer");
                let _ = webview.evaluate_script(&bridge::shell_event_script(&json!({"type": "quit_cancel", "id": s.id})));
            }
        }
        if let Some((_, until)) = &quit_req {
            *control_flow = ControlFlow::WaitUntil(*until);
        }
        // RATIONALE: if the user quits on their own while an installer is waiting, that is a yes.
        let user_quit = |quit_req: &mut Option<(QuitSession, Instant)>| {
            if let Some((s, _)) = quit_req.take() {
                s.accept();
            }
        };
        let quit = |control_flow: &mut ControlFlow, quitting: &mut bool, geom: WindowGeometry, lock_slot: &mut Option<instance_lock::InstanceLock>| {
            if *quitting {
                return;
            }
            *quitting = true;
            save_geometry(geom);
            sup.shutdown();
            lock_slot.take();
            *control_flow = ControlFlow::Exit;
        };
        match event {
            Event::WindowEvent { event: WindowEvent::Resized(size), .. } => {
                let sf = window.scale_factor().max(1.0);
                geom_now.width = size.width as f64 / sf;
                geom_now.height = size.height as f64 / sf;
            }
            Event::WindowEvent { event: WindowEvent::Moved(pos), .. } => {
                geom_now.x = Some(pos.x);
                geom_now.y = Some(pos.y);
            }
            Event::WindowEvent { event: WindowEvent::Focused(f), .. } => focused = f,
            Event::WindowEvent { event: WindowEvent::CloseRequested, .. } => {
                user_quit(&mut quit_req);
                quit(control_flow, &mut quitting, geom_now, &mut lock_slot)
            }
            Event::UserEvent(UserEvent::Quit(QuitEvent::Confirmed(s))) => {
                if quitting || quit_req.is_some() {
                    s.decline("already_busy");
                } else {
                    window.request_user_attention(Some(UserAttentionType::Informational));
                    let _ = webview.evaluate_script(&bridge::shell_event_script(&json!({"type": "quit_request", "id": s.id})));
                    let until = Instant::now() + quit_request::ANSWER_TIMEOUT;
                    *control_flow = ControlFlow::WaitUntil(until);
                    quit_req = Some((s, until));
                }
            }
            Event::UserEvent(UserEvent::Quit(QuitEvent::Cancelled(id))) => {
                if quit_req.as_ref().is_some_and(|(s, _)| s.id == id) {
                    quit_req = None;
                    let _ = webview.evaluate_script(&bridge::shell_event_script(&json!({"type": "quit_cancel", "id": id})));
                }
            }
            Event::UserEvent(UserEvent::Wake) => {
                window.set_visible(true);
                window.set_minimized(false);
                window.set_focus();
            }
            Event::UserEvent(UserEvent::Sup(e)) => match e {
                SupEvent::Ready(h) => {
                    let same_origin = current.lock().map(|c| c.url == h.url).unwrap_or(false);
                    if let Ok(mut u) = loaded_url.lock() {
                        *u = h.url.clone();
                    }
                    let _ = if same_origin {
                        webview.evaluate_script(&bridge::reload_script(&h.token))
                    } else {
                        webview.load_url(&bridge::restart_url(&h.url, &h.token))
                    };
                    if let Ok(mut c) = current.lock() {
                        *c = h;
                    }
                }
                SupEvent::Restarting { delay_ms, attempt } => {
                    let _ = webview.evaluate_script(&bridge::banner_script(
                        "后台服务意外退出",
                        &format!("正在自动重启（第 {attempt} 次，{} 秒后）。不会重做任何操作。", delay_ms.div_ceil(1000)),
                        false,
                    ));
                }
                SupEvent::GaveUp { .. } => {
                    let _ = webview.evaluate_script(&bridge::banner_script(
                        "后台服务多次意外退出，已停止自动重启",
                        "300 秒内已自动重启 3 次。点“重试”会重新启动服务，不会重做任何操作。日志在数据目录的 logs/sidecar-studio.log。",
                        true,
                    ));
                    notifier.notify(NotifyKind::ServerDown, focused, Instant::now());
                }
                SupEvent::Crashed { .. } | SupEvent::StartFailed { .. } => {}
            },
            Event::UserEvent(UserEvent::Ipc(raw)) => match bridge::parse_ipc(&raw) {
                Some(IpcMessage::Retry) => sup.retry(),
                Some(IpcMessage::PickFolder) => pick_folder(&webview, &current),
                Some(IpcMessage::QuitAnswer { id, accept, reason }) => {
                    if quit_req.as_ref().is_some_and(|(s, _)| s.id == id) {
                        if let Some((s, _)) = quit_req.take() {
                            if accept {
                                s.accept();
                                quit(control_flow, &mut quitting, geom_now, &mut lock_slot);
                            } else {
                                s.decline(if reason.is_empty() { "user" } else { &reason });
                            }
                        }
                    }
                }
                Some(IpcMessage::QuitWait { id }) => {
                    if let Some((s, until)) = quit_req.as_mut() {
                        if s.id == id {
                            *until = Instant::now() + quit_request::WAIT_CAP + Duration::from_secs(30);
                            *control_flow = ControlFlow::WaitUntil(*until);
                        }
                    }
                }
                Some(IpcMessage::Notify(kind)) => {
                    if let Some(k) = NotifyKind::parse(&kind).filter(|k| *k != NotifyKind::ServerDown) {
                        notifier.notify(k, focused, Instant::now());
                    }
                }
                None => {}
            },
            Event::UserEvent(UserEvent::Menu(id)) => match id.as_str() {
                "quit" => {
                    user_quit(&mut quit_req);
                    quit(control_flow, &mut quitting, geom_now, &mut lock_slot)
                }
                "add_folder" => pick_folder(&webview, &current),
                "reload" => {
                    if let Ok(c) = current.lock() {
                        let _ = webview.evaluate_script(&bridge::reload_script(&c.token));
                    }
                }
                "settings" | "toggle_sidebar" | "toggle_panel" | "find" => {
                    let _ = webview.evaluate_script(&bridge::shortcut_script(&id));
                }
                _ => {}
            },
            Event::LoopDestroyed => {
                user_quit(&mut quit_req);
                quit(control_flow, &mut quitting, geom_now, &mut lock_slot)
            }
            _ => {}
        }
    });
}

fn pick_folder(webview: &wry::WebView, current: &Arc<Mutex<Handshake>>) {
    let Ok(c) = current.lock().map(|c| c.clone()) else {
        return;
    };
    let home = env::var_os("HOME").map(PathBuf::from);
    let detail = match folder_pick::pick_and_register(
        &RfdPicker,
        &c.url,
        &c.token,
        home.as_deref().map(Path::new),
    ) {
        PickResult::Cancelled => return,
        PickResult::Added { workspace_id, path } => {
            json!({"type": "folder_added", "workspace_id": workspace_id, "path": path})
        }
        PickResult::Refused(reason) => json!({"type": "folder_refused", "reason": reason}),
    };
    let _ = webview.evaluate_script(&bridge::shell_event_script(&detail));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn studio_loopback_origin_allows_matching_loopback_and_denies_external_origins() {
        let studio = "http://127.0.0.1:17420";
        for allowed in [
            "http://127.0.0.1:17420",
            "http://127.0.0.1:17420/",
            "http://127.0.0.1:17420/workspace/abc?tab=voice#top",
            "http://localhost:17420/",
            "http://LOCALHOST:17420/index.html",
        ] {
            assert!(
                is_studio_loopback_origin(allowed, studio),
                "expected allowed: {allowed}"
            );
            assert_eq!(
                decide_webview_permission(PermissionKind::Microphone, allowed, studio),
                PermissionResponse::Allow,
                "mic must be granted for {allowed}"
            );
            assert_eq!(
                decide_webview_permission(PermissionKind::DisplayCapture, allowed, studio),
                PermissionResponse::Deny,
                "display capture must remain denied for {allowed}"
            );
            assert_eq!(
                decide_webview_permission(PermissionKind::Camera, allowed, studio),
                PermissionResponse::Deny,
                "camera must remain denied for {allowed}"
            );
        }

        for denied in [
            "https://evil.example",
            "https://evil.example/127.0.0.1:17420",
            "http://evil.example:17420/",
            "http://127.0.0.1:17420.evil.example/",
            "http://127.0.0.1@evil.example:17420/",
            "http://127.0.0.1:17421/",
            "http://localhost:5173/",
            "https://127.0.0.1:17420/",
            "file:///etc/passwd",
            "about:blank",
            "",
        ] {
            assert!(
                !is_studio_loopback_origin(denied, studio),
                "expected denied: {denied}"
            );
            assert_eq!(
                decide_webview_permission(PermissionKind::Microphone, denied, studio),
                PermissionResponse::Deny,
                "mic must be denied for {denied}"
            );
        }
    }
}
