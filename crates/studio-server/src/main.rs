#![forbid(unsafe_code)]

use serde_json::json;
use std::env;
use std::fs::File;
use std::io::Read;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::process::ExitCode;
use studio_kernel_rpc::loopback_rpc::LoopbackBindAddr;
use studio_server::studio_runtime::{spawn_studio_server, StudioAppState, StudioServerConfig};

#[tokio::main]
async fn main() -> ExitCode {
    let args: Vec<String> = env::args().collect();
    if args.get(1).map(String::as_str) == Some("--version") {
        println!("studio-server {}", env!("CARGO_PKG_VERSION"));
        return ExitCode::SUCCESS;
    }

    let mut port: u16 = 0;
    let mut workspace_root = env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let mut data_dir = env::var_os("HOME")
        .map(|h| PathBuf::from(h).join(".config/studio-next/runtime-data"))
        .unwrap_or_else(|| PathBuf::from("/tmp/studio-next-data"));
    let mut web_dir: Option<PathBuf> = None;
    let mut hyperdive_bin: Option<PathBuf> = None;
    let mut bearer_token: Option<String> = None;
    let mut instance_nonce: Option<String> = None;
    let mut parent_pid: Option<u32> = None;

    let mut idx = 1;
    while idx < args.len() {
        match args[idx].as_str() {
            "--port" if idx + 1 < args.len() => {
                port = args[idx + 1].parse().unwrap_or(0);
                idx += 2;
            }
            "--workspace" if idx + 1 < args.len() => {
                workspace_root = PathBuf::from(&args[idx + 1]);
                idx += 2;
            }
            "--data-dir" if idx + 1 < args.len() => {
                data_dir = PathBuf::from(&args[idx + 1]);
                idx += 2;
            }
            "--web-dir" if idx + 1 < args.len() => {
                web_dir = Some(PathBuf::from(&args[idx + 1]));
                idx += 2;
            }
            "--hyperdive-bin" if idx + 1 < args.len() => {
                hyperdive_bin = Some(PathBuf::from(&args[idx + 1]));
                idx += 2;
            }
            "--token" if idx + 1 < args.len() => {
                bearer_token = Some(args[idx + 1].clone());
                idx += 2;
            }
            "--instance-nonce" if idx + 1 < args.len() => {
                instance_nonce = Some(args[idx + 1].clone());
                idx += 2;
            }
            "--parent-pid" if idx + 1 < args.len() => {
                parent_pid = args[idx + 1].parse().ok();
                idx += 2;
            }
            _ => idx += 1,
        }
    }

    if web_dir.is_none() {
        let candidate = workspace_root.join("apps/studio-web/dist");
        if candidate.is_dir() {
            web_dir = Some(candidate);
        }
    }
    if hyperdive_bin.is_none() {
        if let Ok(exe) = env::current_exe() {
            if let Some(sibling) = exe.parent().map(|d| d.join("studio-hyperdive")) {
                if sibling.is_file() {
                    hyperdive_bin = Some(sibling);
                }
            }
        }
    }

    if let Some(n) = instance_nonce.as_deref() {
        if !studio_server::shell_identity::set_instance_nonce(n) {
            eprintln!("instance_nonce_invalid");
            return ExitCode::from(2);
        }
    }
    let token = bearer_token.unwrap_or_else(generate_session_token);
    let bind =
        match LoopbackBindAddr::try_new(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port)) {
            Ok(b) => b,
            Err(err) => {
                eprintln!("bind_error:{err}");
                return ExitCode::from(1);
            }
        };

    let state = match StudioAppState::try_new(StudioServerConfig {
        workspace_root,
        data_dir,
        web_dir,
        hyperdive_bin,
        bearer_token: token.clone(),
    }) {
        Ok(s) => s,
        Err(err) => {
            eprintln!("state_init_failed:{err}");
            return ExitCode::from(1);
        }
    };

    let handle = match spawn_studio_server(bind, state).await {
        Ok(h) => h,
        Err(err) => {
            eprintln!("spawn_failed:{err}");
            return ExitCode::from(1);
        }
    };

    let ready = json!({
        "url": format!("http://{}", handle.local_addr),
        "token": token,
        "instance": studio_server::shell_identity::instance_nonce(),
        "pid": std::process::id()
    });
    println!("STUDIO_SERVER_READY={ready}");

    let reason = wait_for_exit(parent_pid).await;
    handle.shutdown();
    if reason == ExitReason::ParentGone {
        reap_own_group();
    }
    ExitCode::SUCCESS
}

#[derive(Debug, PartialEq, Eq)]
enum ExitReason {
    Signal,
    ParentGone,
}

// RATIONALE: SIGINT, SIGTERM and the loss of the owning shell all take the same graceful path, so a force-quit shell still leaves no server behind.
async fn wait_for_exit(parent_pid: Option<u32>) -> ExitReason {
    let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).ok();
    let parent_watch = async {
        let Some(pid) = parent_pid else {
            return std::future::pending::<()>().await;
        };
        let mut tick = tokio::time::interval(std::time::Duration::from_millis(250));
        loop {
            tick.tick().await;
            if std::os::unix::process::parent_id() != pid {
                return;
            }
        }
    };
    tokio::select! {
        _ = tokio::signal::ctrl_c() => ExitReason::Signal,
        _ = async { match term.as_mut() { Some(t) => { t.recv().await; } None => std::future::pending::<()>().await } } => ExitReason::Signal,
        _ = parent_watch => ExitReason::ParentGone,
    }
}

// OS-INVARIANT: only when this server leads its own process group (the desktop shell spawns it that way) does it signal the group, so a terminal launch never touches the terminal's group.
fn reap_own_group() {
    let me = std::process::id();
    let pgid = std::process::Command::new("/bin/ps")
        .args(["-o", "pgid=", "-p", &me.to_string()])
        .output()
        .ok()
        .and_then(|o| {
            String::from_utf8_lossy(&o.stdout)
                .trim()
                .parse::<u32>()
                .ok()
        });
    if pgid == Some(me) {
        let _ = std::process::Command::new("/bin/kill")
            .args(["-TERM", "--", &format!("-{me}")])
            .status();
    }
}

fn generate_session_token() -> String {
    let mut buf = [0u8; 24];
    if let Ok(mut f) = File::open("/dev/urandom") {
        if f.read_exact(&mut buf).is_ok() {
            return buf.iter().map(|b| format!("{b:02x}")).collect();
        }
    }
    "studio-next-fallback-local-session-token-01".to_string()
}
