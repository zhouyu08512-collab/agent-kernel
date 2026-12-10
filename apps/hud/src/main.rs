use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tao::dpi::LogicalSize;
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder};
use tao::window::WindowBuilder;
use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, TrayIconBuilder};
use wry::WebViewBuilder;

#[cfg(target_os = "macos")]
use tao::platform::macos::{ActivationPolicy, EventLoopExtMacOS};
#[cfg(target_os = "macos")]
use tray_icon::menu::Submenu;

const CONTROL_PORT: u16 = 17420;
const PREVIEW_PORT: u16 = 17421;
const CONTROL_URL: &str = "http://127.0.0.1:17420/";
const PREVIEW_URL: &str = "http://127.0.0.1:17421/";

#[derive(Debug, Clone)]
enum UserEvent {
    ToggleWindow,
    OpenPreview,
    ReloadUi,
    Quit,
    SummaryUpdate { tray_title: String, tooltip: String },
}

fn port_is_reachable(port: u16) -> bool {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    TcpStream::connect_timeout(&addr, Duration::from_millis(300)).is_ok()
}

fn find_agent_kernel_bin() -> PathBuf {
    let exe_name = if cfg!(windows) {
        "agent-kernel.exe"
    } else {
        "agent-kernel"
    };
    if let Ok(cur) = std::env::current_exe() {
        if let Some(dir) = cur.parent() {
            let sibling = dir.join(exe_name);
            if sibling.is_file() {
                return sibling;
            }
        }
    }
    PathBuf::from(exe_name)
}

fn resolve_initial_repo() -> PathBuf {
    let args: Vec<String> = std::env::args().collect();
    for pair in args.windows(2) {
        if pair[0] == "--repo" {
            let p = PathBuf::from(&pair[1]);
            if p.is_dir() {
                return p;
            }
        }
    }
    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
        let proj_file = home.join(".config/agent-kernel/projects.json");
        if let Ok(raw) = std::fs::read_to_string(&proj_file) {
            if let Ok(list) = serde_json::from_str::<Vec<String>>(&raw) {
                for item in list {
                    let p = PathBuf::from(item);
                    if p.is_dir() {
                        return p;
                    }
                }
            }
        }
    }
    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

fn ensure_backend_server(owned_child: &Arc<Mutex<Option<Child>>>) {
    if port_is_reachable(CONTROL_PORT) {
        return;
    }
    let bin = find_agent_kernel_bin();
    let repo = resolve_initial_repo();
    if let Ok(child) = Command::new(bin)
        .arg("ui")
        .arg("--repo")
        .arg(repo)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        if let Ok(mut guard) = owned_child.lock() {
            *guard = Some(child);
        }
        for _ in 0..20 {
            if port_is_reachable(CONTROL_PORT) {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

fn open_in_os_browser(url: &str) {
    #[cfg(target_os = "macos")]
    {
        let _ = Command::new("open").arg(url).spawn();
    }
    #[cfg(target_os = "linux")]
    {
        let _ = Command::new("xdg-open").arg(url).spawn();
    }
    #[cfg(target_os = "windows")]
    {
        let _ = Command::new("cmd").args(["/C", "start", "", url]).spawn();
    }
}

fn fetch_summary() -> Option<serde_json::Value> {
    let addr = SocketAddr::from(([127, 0, 0, 1], CONTROL_PORT));
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_millis(450)).ok()?;
    stream
        .set_read_timeout(Some(Duration::from_millis(600)))
        .ok()?;
    let req = format!(
        "GET /api/summary HTTP/1.1\r\nHost: 127.0.0.1:{CONTROL_PORT}\r\nConnection: close\r\n\r\n"
    );
    stream.write_all(req.as_bytes()).ok()?;
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).ok()?;
    let text = String::from_utf8_lossy(&raw);
    let (_, body) = text.split_once("\r\n\r\n")?;
    serde_json::from_str::<serde_json::Value>(body).ok()
}

fn build_ak_tray_icon() -> Icon {
    // 32x32 procedural RGBA badge ("AK") with cyan gradient border on dark slate background
    let size = 32usize;
    let mut rgba = vec![0u8; size * size * 4];
    for y in 0..size {
        for x in 0..size {
            let idx = (y * size + x) * 4;
            let border = x < 2 || x >= size - 2 || y < 2 || y >= size - 2;
            let corner_cut = (x < 3 && y < 3)
                || (x >= size - 3 && y < 3)
                || (x < 3 && y >= size - 3)
                || (x >= size - 3 && y >= size - 3);
            if corner_cut {
                rgba[idx..idx + 4].copy_from_slice(&[0, 0, 0, 0]);
                continue;
            }
            if border {
                rgba[idx..idx + 4].copy_from_slice(&[56, 189, 248, 255]);
            } else {
                rgba[idx..idx + 4].copy_from_slice(&[15, 23, 42, 255]);
            }
        }
    }
    // Draw crisp pixel glyphs for 'AK' centered in the badge
    let glyph: [&str; 9] = [
        "..###....#...#",
        ".#...#...#..#.",
        "#.....#..#.#..",
        "#.....#..##...",
        "#######..#.#..",
        "#.....#..#..#.",
        "#.....#..#...#",
        "#.....#..#...#",
        "..............",
    ];
    let ox = 9usize;
    let oy = 12usize;
    for (gy, row) in glyph.iter().enumerate() {
        for (gx, ch) in row.chars().enumerate() {
            if ch == '#' {
                let px = ox + gx;
                let py = oy + gy;
                if px < size && py < size {
                    let idx = (py * size + px) * 4;
                    rgba[idx..idx + 4].copy_from_slice(&[248, 250, 252, 255]);
                }
            }
        }
    }
    Icon::from_rgba(rgba, size as u32, size as u32).expect("valid static 32x32 RGBA tray icon")
}

fn detect_zh_locale() -> bool {
    if let Ok(custom) = std::env::var("AGENT_KERNEL_LANG") {
        let low = custom.trim().to_ascii_lowercase();
        if low.starts_with("zh") {
            return true;
        }
        if low.starts_with("en") {
            return false;
        }
    }
    for var in ["LC_ALL", "LC_MESSAGES", "LANG"] {
        if let Ok(val) = std::env::var(var) {
            if val.trim().to_ascii_lowercase().starts_with("zh") {
                return true;
            }
        }
    }
    #[cfg(target_os = "macos")]
    {
        if let Ok(out) = Command::new("defaults")
            .args(["read", "-g", "AppleLocale"])
            .output()
        {
            if out.status.success() {
                let loc = String::from_utf8_lossy(&out.stdout)
                    .trim()
                    .to_ascii_lowercase();
                if loc.starts_with("zh") {
                    return true;
                }
            }
        }
    }
    false
}

fn main() {
    let is_zh = detect_zh_locale();
    let owned_child: Arc<Mutex<Option<Child>>> = Arc::new(Mutex::new(None));
    ensure_backend_server(&owned_child);

    let mut builder = EventLoopBuilder::<UserEvent>::with_user_event();
    #[cfg(target_os = "macos")]
    let mut event_loop = builder.build();
    #[cfg(not(target_os = "macos"))]
    let event_loop = builder.build();

    #[cfg(target_os = "macos")]
    event_loop.set_activation_policy(ActivationPolicy::Regular);

    #[cfg(target_os = "macos")]
    let _app_menu = {
        let app_submenu = Submenu::with_items(
            "Agent Kernel Studio",
            true,
            &[
                &PredefinedMenuItem::hide(None),
                &PredefinedMenuItem::hide_others(None),
                &PredefinedMenuItem::separator(),
                &PredefinedMenuItem::quit(None),
            ],
        )
        .ok();
        let edit_submenu = Submenu::with_items(
            "Edit",
            true,
            &[
                &PredefinedMenuItem::undo(None),
                &PredefinedMenuItem::redo(None),
                &PredefinedMenuItem::separator(),
                &PredefinedMenuItem::cut(None),
                &PredefinedMenuItem::copy(None),
                &PredefinedMenuItem::paste(None),
                &PredefinedMenuItem::select_all(None),
            ],
        )
        .ok();
        let window_submenu = Submenu::with_items(
            "Window",
            true,
            &[
                &PredefinedMenuItem::minimize(None),
                &PredefinedMenuItem::close_window(None),
            ],
        )
        .ok();
        let menu = Menu::new();
        if let Some(ref sub) = app_submenu {
            let _ = menu.append(sub);
        }
        if let Some(ref sub) = edit_submenu {
            let _ = menu.append(sub);
        }
        if let Some(ref sub) = window_submenu {
            let _ = menu.append(sub);
        }
        menu.init_for_nsapp();
        menu
    };

    let proxy = event_loop.create_proxy();

    let (lbl_toggle, lbl_preview, lbl_reload, lbl_quit, win_title, init_tip) = if is_zh {
        (
            "显示 / 隐藏 Agent Kernel Studio",
            format!("在浏览器中打开实时预览 ({PREVIEW_PORT})"),
            "刷新工作区",
            "退出 Agent Kernel Studio",
            "Agent Kernel Studio",
            "Agent Kernel Studio — 本地多角色 AI 创作台",
        )
    } else {
        (
            "Toggle Agent Kernel Studio",
            format!("Open Live Preview in Browser ({PREVIEW_PORT})"),
            "Reload Studio",
            "Quit Agent Kernel Studio",
            "Agent Kernel Studio",
            "Agent Kernel Studio — Multi-Role AI Workspace",
        )
    };

    let item_toggle = MenuItem::new(lbl_toggle, true, None);
    let item_preview = MenuItem::new(lbl_preview, true, None);
    let item_reload = MenuItem::new(lbl_reload, true, None);
    let item_quit = MenuItem::new(lbl_quit, true, None);

    let id_toggle = item_toggle.id().clone();
    let id_preview = item_preview.id().clone();
    let id_reload = item_reload.id().clone();
    let id_quit = item_quit.id().clone();

    let tray_menu = Menu::new();
    let _ = tray_menu.append_items(&[
        &item_toggle,
        &item_preview,
        &item_reload,
        &PredefinedMenuItem::separator(),
        &item_quit,
    ]);

    let icon = build_ak_tray_icon();
    let tray_icon = TrayIconBuilder::new()
        .with_menu(Box::new(tray_menu))
        .with_tooltip(init_tip)
        .with_title("AK")
        .with_icon(icon)
        .build()
        .expect("build system tray icon");

    let menu_proxy = proxy.clone();
    MenuEvent::set_event_handler(Some(Arc::new(move |ev: MenuEvent| {
        if ev.id == id_toggle {
            let _ = menu_proxy.send_event(UserEvent::ToggleWindow);
        } else if ev.id == id_preview {
            let _ = menu_proxy.send_event(UserEvent::OpenPreview);
        } else if ev.id == id_reload {
            let _ = menu_proxy.send_event(UserEvent::ReloadUi);
        } else if ev.id == id_quit {
            let _ = menu_proxy.send_event(UserEvent::Quit);
        }
    })));

    let window = WindowBuilder::new()
        .with_title(win_title)
        .with_inner_size(LogicalSize::new(1280.0, 840.0))
        .with_visible(true)
        .build(&event_loop)
        .expect("create Studio desktop window");

    let webview = WebViewBuilder::new()
        .with_url(CONTROL_URL)
        .build(&window)
        .expect("build wry WebView");

    let poll_proxy = proxy.clone();
    std::thread::spawn(move || loop {
        if let Some(summary) = fetch_summary() {
            let stage = summary
                .get("stage")
                .and_then(|v| v.as_str())
                .unwrap_or("idle");
            let attn = summary
                .get("needs_attention")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let min_hr = summary
                .get("min_headroom_pct")
                .and_then(|v| v.as_u64())
                .unwrap_or(100);
            let active_sub = summary
                .get("active_subtasks")
                .and_then(|v| v.as_u64())
                .unwrap_or(0);
            let total_sub = summary
                .get("total_subtasks")
                .and_then(|v| v.as_u64())
                .unwrap_or(0);
            let repo = summary
                .get("active_repo")
                .and_then(|v| v.as_str())
                .unwrap_or(".");
            let tray_title = if attn {
                format!("AK ! {stage} {min_hr}%")
            } else if stage == "idle" {
                format!("AK {min_hr}%")
            } else {
                format!("AK {stage} {active_sub}/{total_sub} {min_hr}%")
            };
            let tooltip = if is_zh {
                format!(
                    "agent-kernel | 阶段={stage} | 子任务={active_sub}/{total_sub} | 最低余量={min_hr}% | 仓库={repo}"
                )
            } else {
                format!(
                    "agent-kernel | stage={stage} | subtasks={active_sub}/{total_sub} | min_headroom={min_hr}% | repo={repo}"
                )
            };
            let _ = poll_proxy.send_event(UserEvent::SummaryUpdate {
                tray_title,
                tooltip,
            });
        } else {
            let offline_tip = if is_zh {
                "无法连接 agent-kernel 控制台 (127.0.0.1:17420)".to_string()
            } else {
                "agent-kernel UI server unreachable on 127.0.0.1:17420".to_string()
            };
            let _ = poll_proxy.send_event(UserEvent::SummaryUpdate {
                tray_title: "AK (offline)".to_string(),
                tooltip: offline_tip,
            });
        }
        std::thread::sleep(Duration::from_secs(3));
    });

    let child_on_exit = Arc::clone(&owned_child);
    event_loop.run(move |event, _, control_flow| {
        #[cfg(target_os = "macos")]
        let _ = &_app_menu;
        *control_flow = ControlFlow::Wait;
        match event {
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            } => {
                window.set_visible(false);
            }
            Event::UserEvent(ue) => match ue {
                UserEvent::ToggleWindow => {
                    let visible = window.is_visible();
                    window.set_visible(!visible);
                    if !visible {
                        window.set_focus();
                    }
                }
                UserEvent::OpenPreview => {
                    open_in_os_browser(PREVIEW_URL);
                }
                UserEvent::ReloadUi => {
                    let _ = webview.load_url(CONTROL_URL);
                }
                UserEvent::SummaryUpdate {
                    tray_title,
                    tooltip,
                } => {
                    let _ = tray_icon.set_tooltip(Some(&tooltip));
                    #[cfg(target_os = "macos")]
                    tray_icon.set_title(Some(&tray_title));
                    #[cfg(not(target_os = "macos"))]
                    let _ = tray_title;
                }
                UserEvent::Quit => {
                    if let Ok(mut guard) = child_on_exit.lock() {
                        if let Some(ref mut ch) = *guard {
                            let _ = ch.kill();
                            let _ = ch.wait();
                        }
                    }
                    *control_flow = ControlFlow::Exit;
                }
            },
            _ => {}
        }
    });
}
