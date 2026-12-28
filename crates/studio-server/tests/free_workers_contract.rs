use std::fs;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use studio_kernel_rpc::loopback_rpc::LoopbackBindAddr;
use studio_server::studio_runtime::{
    spawn_studio_server, StudioAppState, StudioServerConfig, StudioServerHandle,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

const TOKEN: &str = "free-workers-token";

struct Rig {
    base: PathBuf,
    state: Arc<StudioAppState>,
    server: StudioServerHandle,
}

impl Rig {
    async fn new(tag: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let base = std::env::temp_dir().join(format!("sn-fw-{tag}-{}-{nanos}", std::process::id()));
        fs::create_dir_all(base.join("ws")).unwrap();
        let state = StudioAppState::try_new(StudioServerConfig {
            workspace_root: base.join("ws"),
            data_dir: base.join("data"),
            web_dir: None,
            hyperdive_bin: None,
            bearer_token: TOKEN.to_string(),
        })
        .unwrap();
        let bind =
            LoopbackBindAddr::try_new(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0)).unwrap();
        let server = spawn_studio_server(bind, Arc::clone(&state)).await.unwrap();
        Self {
            base,
            state,
            server,
        }
    }

    fn call(
        &self,
        method: &str,
        path: &str,
        token: &str,
    ) -> impl std::future::Future<Output = u16> {
        let addr = self.server.local_addr;
        let request = format!(
            "{method} {path} HTTP/1.1\r\nhost: {addr}\r\nauthorization: Bearer {token}\r\ncontent-type: application/json\r\ncontent-length: 15\r\nconnection: close\r\n\r\n{{\"reason\":\"fw\"}}"
        );
        async move {
            let mut stream = TcpStream::connect(addr).await.unwrap();
            stream.write_all(request.as_bytes()).await.unwrap();
            let mut reply = String::new();
            stream.read_to_string(&mut reply).await.unwrap();
            reply.split(' ').nth(1).unwrap().parse().unwrap()
        }
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.base);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn contract_free_workers_positive_k387_local_halt_gets_through_when_requests_are_stuck() {
    let rig = Rig::new("stuck").await;
    let (held_tx, held_rx) = mpsc::channel();
    let (free_tx, free_rx) = mpsc::channel::<()>();
    let vault = Arc::clone(&rig.state.account_vault);
    // RATIONALE: the time limit turns a frozen server into a failed test instead of a hung one.
    let holder = std::thread::spawn(move || {
        let _vault = vault.lock().unwrap();
        held_tx.send(()).unwrap();
        free_rx.recv_timeout(Duration::from_secs(10)).is_ok()
    });
    held_rx.recv().unwrap();
    let stuck: Vec<_> = (0..12)
        .map(|_| tokio::spawn(rig.call("GET", "/api/accounts", TOKEN)))
        .collect();
    std::thread::sleep(Duration::from_millis(500));
    assert!(stuck.iter().all(|s| !s.is_finished()), "all are waiting");

    let began = Instant::now();
    assert_eq!(rig.call("GET", "/api/health", TOKEN).await, 200);
    assert_eq!(rig.call("POST", "/api/hyperdive/halt", TOKEN).await, 200);
    assert!(rig.state.desktop_gate.is_halted());
    assert!(!rig.state.estop.is_engaged());
    rig.state.estop.trigger_estop("busy_workers_guard");
    let took = began.elapsed();
    assert!(rig.state.estop.is_engaged());
    let _ = free_tx.send(());
    assert!(
        holder.join().unwrap() && took < Duration::from_secs(3),
        "the stop waited for the stuck requests: {took:?}"
    );
    for one in stuck {
        assert_eq!(one.await.unwrap(), 200, "stuck requests finish later");
    }
}

#[tokio::test(flavor = "current_thread")]
async fn contract_free_workers_negative_refusals_pass_unchanged_and_one_thread_is_enough() {
    let rig = Rig::new("plain").await;
    assert_eq!(rig.call("GET", "/api/health", TOKEN).await, 200);
    assert_eq!(rig.call("POST", "/api/hyperdive/halt", "wrong").await, 401);
    assert!(!rig.state.desktop_gate.is_halted());
    assert!(!rig.state.estop.is_engaged());
    assert_eq!(rig.call("POST", "/api/health", TOKEN).await, 405);
    assert_eq!(rig.call("GET", "/api/nothing-here", TOKEN).await, 404);
}
