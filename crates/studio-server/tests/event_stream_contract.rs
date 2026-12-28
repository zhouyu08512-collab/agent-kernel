use std::fs;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use studio_kernel_rpc::loopback_rpc::LoopbackBindAddr;
use studio_server::studio_runtime::{
    spawn_studio_server, StudioAppState, StudioServerConfig, StudioServerHandle,
};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

const TOKEN: &str = "event-stream-token";

struct Rig {
    base: PathBuf,
    state: Arc<StudioAppState>,
    server: StudioServerHandle,
}

struct Window(WebSocketStream<MaybeTlsStream<TcpStream>>);

impl Rig {
    async fn new(tag: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let base = PathBuf::from(format!("/tmp/sn-ev-{tag}-{}-{nanos}", std::process::id()));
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

    fn url(&self, token: &str, last_seq: u64) -> String {
        let port = self.server.local_addr.port();
        format!("ws://127.0.0.1:{port}/ws?token={token}&last_seq={last_seq}")
    }

    // RATIONALE: returns only once the window has read a marker, so its position is known to be past everything emitted before.
    async fn window(&self) -> (Window, u64) {
        let marker = self.state.emit_push("marker", json!({})).seq;
        let mut window = self.window_from(marker - 1).await;
        window.until_seq(marker).await;
        (window, marker)
    }

    async fn window_from(&self, last_seq: u64) -> Window {
        let url = self.url(TOKEN, last_seq);
        Window(tokio_tungstenite::connect_async(url).await.unwrap().0)
    }

    fn emit_many(&self, count: u64) -> Vec<u64> {
        (0..count)
            .map(|i| self.state.emit_push("ordinary", json!({ "i": i })).seq)
            .collect()
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.base);
    }
}

impl Window {
    async fn next(&mut self) -> Value {
        loop {
            let frame = tokio::time::timeout(Duration::from_secs(8), self.0.next())
                .await
                .expect("the window heard nothing for 8 s")
                .unwrap()
                .unwrap();
            if let Message::Text(raw) = frame {
                return serde_json::from_str(&raw).unwrap();
            }
        }
    }

    // RATIONALE: ordered numbers only; urgent copies are returned separately because they may arrive at any point.
    async fn until_seq(&mut self, last: u64) -> (Vec<u64>, Vec<u64>) {
        let (mut ordered, mut urgent) = (Vec::new(), Vec::new());
        while ordered.last() != Some(&last) {
            let event = self.next().await;
            let seq = event["seq"].as_u64().unwrap();
            if event["preempt"] == true {
                urgent.push(seq);
            } else {
                assert!(
                    ordered.last().is_none_or(|l| *l < seq),
                    "out of order: {event}"
                );
                ordered.push(seq);
            }
        }
        (ordered, urgent)
    }

    async fn is_quiet(&mut self) -> bool {
        tokio::time::timeout(Duration::from_millis(300), self.0.next())
            .await
            .is_err()
    }
}

#[tokio::test(flavor = "current_thread")]
async fn contract_event_stream_positive_what_a_stop_overtakes_still_arrives() {
    let rig = Rig::new("overtake").await;
    let (mut window, marker) = rig.window().await;
    let queued = rig.emit_many(50);
    let stop = rig.state.trigger_control_stop("test").seq;

    let first = window.next().await;
    assert_eq!(first["event_type"], "control_stop", "{first}");
    assert_eq!(first["preempt"], true);
    let mut wanted = queued.clone();
    wanted.push(stop);
    assert_eq!(window.until_seq(stop).await, (wanted.clone(), vec![]));
    assert!(window.is_quiet().await, "nothing comes twice");

    // RATIONALE: a window that saw only the urgent copy before it lost the connection asks again from its old position.
    let mut again = rig.window_from(marker).await;
    assert_eq!(again.until_seq(stop).await.0, wanted);
}

#[tokio::test(flavor = "current_thread")]
async fn contract_event_stream_positive_a_window_far_behind_is_caught_up_without_gaps() {
    let rig = Rig::new("behind").await;
    let (mut window, marker) = rig.window().await;
    let queued = rig.emit_many(1300);
    let stop = rig.state.trigger_control_stop("test").seq;
    assert_eq!(window.next().await["event_type"], "control_stop");
    let mut wanted = queued;
    wanted.push(stop);
    assert_eq!(window.until_seq(stop).await.0, wanted);

    let mut fresh = rig.window_from(marker).await;
    assert_eq!(fresh.until_seq(stop).await.0, wanted, "over two pages");
    let live = rig.emit_many(3);
    assert_eq!(fresh.until_seq(live[2]).await.0, live);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn contract_event_stream_positive_events_from_many_threads_stay_in_order_and_complete() {
    let rig = Rig::new("threads").await;
    let (mut window, _) = rig.window().await;
    let threads: Vec<_> = (0..8)
        .map(|t| {
            let state = Arc::clone(&rig.state);
            std::thread::spawn(move || {
                (0..60)
                    .map(|i| state.emit_push("ordinary", json!({ "t": t, "i": i })).seq)
                    .collect::<Vec<_>>()
            })
        })
        .collect();
    let mut wanted: Vec<u64> = threads
        .into_iter()
        .flat_map(|t| t.join().unwrap())
        .collect();
    let last = rig.emit_many(1)[0];
    wanted.push(last);
    wanted.sort_unstable();
    assert_eq!(window.until_seq(last).await, (wanted, vec![]));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn contract_event_stream_negative_a_stuck_store_or_bad_message_never_holds_up_a_stop() {
    let rig = Rig::new("stuck").await;
    let refused = tokio_tungstenite::connect_async(rig.url("wrong", 0)).await;
    assert!(refused.is_err(), "a wrong token opens no stream");

    let (mut window, _) = rig.window().await;
    for text in [
        "not json",
        "[]",
        r#"{"lane":"telemetry","command":"estop"}"#,
        r#"{"lane":"control","command":"later"}"#,
    ] {
        window.0.send(Message::Text(text.into())).await.unwrap();
    }
    assert!(window.is_quiet().await);
    assert!(!rig.state.estop.is_engaged());

    let (held_tx, held_rx) = std::sync::mpsc::channel();
    let (free_tx, free_rx) = std::sync::mpsc::channel::<()>();
    let store = Arc::clone(&rig.state.kernel_store);
    let holder = std::thread::spawn(move || {
        let _store = store.lock().unwrap();
        held_tx.send(()).unwrap();
        free_rx.recv_timeout(Duration::from_secs(10)).is_ok()
    });
    held_rx.recv().unwrap();
    // RATIONALE: this window has to be caught up from the store, which is stuck, when the stop comes.
    let mut late = rig.window_from(0).await;
    assert!(late.is_quiet().await, "the store is stuck");
    let state = Arc::clone(&rig.state);
    let ordinary = std::thread::spawn(move || state.emit_push("ordinary", json!({})).seq);
    let mid_send = || {
        let history = rig.state.push_history.lock().unwrap();
        history.last().unwrap().event_type == "ordinary"
    };
    while !mid_send() {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let stop = rig.state.trigger_control_stop("test").seq;
    for one in [&mut window, &mut late] {
        let event = one.next().await;
        assert_eq!(
            (&event["seq"], &event["preempt"]),
            (&json!(stop), &json!(true))
        );
    }
    let _ = free_tx.send(());
    assert!(
        holder.join().unwrap(),
        "the stop only arrived after the store was free"
    );
    let other = ordinary.join().unwrap();
    for one in [&mut window, &mut late] {
        loop {
            let event = one.next().await;
            assert_ne!(event["preempt"], true);
            if event["seq"] == other {
                break;
            }
        }
    }
}
