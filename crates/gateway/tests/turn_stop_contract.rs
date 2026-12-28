use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{mpsc, Arc};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use studio_gateway::custom_api_adapter::{
    write_isolated_api_key, CustomApiDialect, CustomApiProfileConfig, CustomApiSseAdapter,
};
use studio_gateway::live_adapters::{PersistentStdioModelAdapter, StdioProviderConfig, TurnAccess};
use studio_gateway::model_gateway::{RawAdapterTurnOutput, TurnRequest};
use studio_gateway::turn_stop::{TurnStop, TURN_STOPPED};
use studio_glacier::process_supervisor::{is_process_group_dead_esrch, ProcessGroupHandle};
use studio_seams::{BillingPolicy, LockedModelSelection, ProviderProtocol, ReasoningEffort};

const FAKE_CLAUDE: &str = r#"#!/usr/bin/env python3
import json, os, signal, sys, time
def out(*frames):
    sys.stdout.write("".join(json.dumps(o) + "\n" for o in frames))
    sys.stdout.flush()
def asked(*_):
    open("asked", "w").close()
    time.sleep(0.2)
    os._exit(0)
signal.signal(signal.SIGTERM, asked)
for raw in sys.stdin:
    text = json.loads(raw)["message"]["content"][0]["text"]
    if "STUBBORN" in text: signal.signal(signal.SIGTERM, signal.SIG_IGN)
    out({"type":"system","subtype":"init","session_id":"cl-1","model":"m"})
    if "BURST" in text:
        out({"type":"content_block_delta","delta":{"text":text}}, {"type":"result","session_id":"cl-1","model":"m","is_error":False,"usage":{"input_tokens":1,"output_tokens":1}})
        continue
    out({"type":"content_block_delta","delta":{"text":f"{text} by {os.getpid()}"}})
    if "SLOW" in text: time.sleep(1.5)
    if "ENDLESS" in text or "STUBBORN" in text: time.sleep(60)
    out({"type":"result","session_id":"cl-1","model":"m","is_error":False,"usage":{"input_tokens":1,"output_tokens":1}})
"#;

fn tmp_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let dir = PathBuf::from(format!("/tmp/sn-stop-{tag}-{}-{nanos}", std::process::id()));
    fs::create_dir_all(&dir).expect("mkdir");
    dir
}

fn turn(prompt: &str, provider: ProviderProtocol, host: &str) -> TurnRequest {
    TurnRequest {
        turn_id: format!("t-{prompt}"),
        session_id: "s".to_string(),
        prompt: prompt.to_string(),
        selection: LockedModelSelection {
            account_slot: "slot".to_string(),
            provider,
            model_id: "m".to_string(),
            effort: ReasoningEffort::Low,
            billing_policy: BillingPolicy::AllowPaidApiOptIn,
            allow_elastic_escalation: false,
        },
        overlay: None,
        target_host: host.to_string(),
    }
}

fn fake_claude(dir: &Path) -> Arc<PersistentStdioModelAdapter> {
    let exe = dir.join("claude.py");
    fs::write(&exe, FAKE_CLAUDE).expect("fake");
    fs::set_permissions(&exe, fs::Permissions::from_mode(0o755)).expect("chmod");
    Arc::new(PersistentStdioModelAdapter::new(
        StdioProviderConfig::claude_stream_json("slot", exe, dir.to_path_buf(), None),
    ))
}

type Outcome = Result<RawAdapterTurnOutput, String>;

struct Running {
    stop: Arc<TurnStop>,
    first_text: mpsc::Receiver<String>,
    handle: thread::JoinHandle<Outcome>,
}

fn run(adapter: &Arc<PersistentStdioModelAdapter>, prompt: &str) -> Running {
    let stop: Arc<TurnStop> = Arc::default();
    let (tx, first_text) = mpsc::channel();
    let (own, adapter) = (Arc::clone(&stop), Arc::clone(adapter));
    let req = turn(
        prompt,
        ProviderProtocol::ClaudeBidirectionalStream,
        "api.anthropic.com",
    );
    let handle = thread::spawn(move || {
        adapter.start_turn_stoppable(
            &req,
            &TurnAccess::ReadOnly,
            &own,
            |d| drop(tx.send(d.to_string())),
            |_| {},
            |_| false,
        )
    });
    Running {
        stop,
        first_text,
        handle,
    }
}

impl Running {
    fn started(&self) -> String {
        self.first_text
            .recv_timeout(Duration::from_secs(10))
            .expect("the model started writing")
    }
}

fn sleeper() -> ProcessGroupHandle {
    let mut cmd = Command::new("/bin/sleep");
    cmd.arg("60");
    ProcessGroupHandle::spawn_command(cmd, None).expect("sleep")
}

#[test]
fn contract_turn_stop_positive_ends_even_a_child_that_ignores_the_polite_signal() {
    for prompt in ["ENDLESS", "STUBBORN"] {
        let dir = tmp_dir("ends");
        let adapter = fake_claude(&dir);
        let running = run(&adapter, prompt);
        running.started();
        let pgid = adapter.active_pgid().expect("running");
        let at = Instant::now();
        running.stop.stop();
        assert!(
            at.elapsed() < Duration::from_millis(100),
            "stop does not block"
        );
        let out = running.handle.join().unwrap();
        assert!(at.elapsed() < Duration::from_secs(1), "{prompt}");
        assert_eq!(out.unwrap_err(), TURN_STOPPED, "{prompt}");
        assert!(is_process_group_dead_esrch(pgid), "{prompt} left a process");
        assert_eq!(
            fs::remove_file(dir.join("asked")).is_ok(),
            prompt == "ENDLESS",
            "a child that listens gets time to clean up"
        );
        assert!(running.stop.wait_released(Duration::ZERO));

        let next = run(&adapter, "next").handle.join().unwrap();
        assert!(next.unwrap().text_chunks.join("").starts_with("next by"));
        adapter.shutdown();
        let _ = fs::remove_dir_all(&dir);
    }
}

#[test]
fn contract_turn_stop_negative_a_waiting_turn_leaves_without_touching_the_running_one() {
    let dir = tmp_dir("shared");
    let adapter = fake_claude(&dir);
    let first = run(&adapter, "SLOW");
    let text = first.started();
    let waiting = run(&adapter, "second");
    thread::sleep(Duration::from_millis(100));

    let at = Instant::now();
    waiting.stop.stop();
    assert_eq!(waiting.handle.join().unwrap().unwrap_err(), TURN_STOPPED);
    assert!(at.elapsed() < Duration::from_millis(300));
    assert!(waiting.first_text.try_recv().is_err(), "it never started");

    let out = first
        .handle
        .join()
        .unwrap()
        .expect("the first turn finishes");
    assert_eq!(out.text_chunks.join(""), text);

    let warm = adapter.active_pgid().expect("the child stays warm");
    first.stop.stop();
    waiting.stop.stop();
    let again = run(&adapter, "third").handle.join().unwrap().unwrap();
    assert_eq!(
        again.text_chunks.join(""),
        format!("third by {warm}"),
        "a stop after the end reaches nobody"
    );
    adapter.shutdown();
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn contract_turn_stop_negative_a_stop_during_the_last_frame_leaves_no_dying_child() {
    let dir = tmp_dir("last");
    let adapter = fake_claude(&dir);
    let stop: Arc<TurnStop> = Arc::default();
    let own = Arc::clone(&stop);
    let req = turn(
        "BURST",
        ProviderProtocol::ClaudeBidirectionalStream,
        "api.anthropic.com",
    );
    let out = adapter.start_turn_stoppable(
        &req,
        &TurnAccess::ReadOnly,
        &stop,
        move |_| own.stop(),
        |_| {},
        |_| false,
    );
    assert_eq!(out.expect("the answer was complete").text_chunks, ["BURST"]);
    let next = run(&adapter, "next").handle.join().unwrap();
    assert!(next.unwrap().text_chunks.join("").starts_with("next by"));
    adapter.shutdown();
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn contract_turn_stop_negative_signals_nothing_outside_the_lease() {
    let mut child = sleeper();
    let ended: Arc<TurnStop> = Arc::default();
    drop(ended.bind(child.pgid()).expect("lease"));
    ended.stop();
    let early: Arc<TurnStop> = Arc::default();
    early.stop();
    assert!(early.is_stopped());
    assert!(
        early.bind(child.pgid()).is_none(),
        "a stopped turn cannot start"
    );
    thread::sleep(Duration::from_millis(400));
    assert!(matches!(child.try_wait(), Ok(None)), "the child is alive");

    let held: Arc<TurnStop> = Arc::default();
    let lease = held.bind(child.pgid()).expect("lease");
    assert!(!held.wait_released(Duration::from_millis(20)));
    held.stop();
    held.stop();
    let deadline = Instant::now() + Duration::from_secs(1);
    while matches!(child.try_wait(), Ok(None)) && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(10));
    }
    assert!(child.is_reaped(), "the held lease is what gets signalled");
    drop(lease);
}

#[test]
fn contract_turn_stop_positive_ends_a_custom_api_stream() {
    let dir = tmp_dir("api");
    write_isolated_api_key(&dir, "sk-test-stop-key").expect("key");
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = listener.local_addr().expect("addr");
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept");
        let mut buf = [0u8; 4096];
        let _ = stream.read(&mut buf);
        stream
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: {\"model\":\"m\",\"choices\":[{\"delta\":{\"content\":\"hi\"}}]}\n\n")
            .expect("write");
        stream
            .set_read_timeout(Some(Duration::from_secs(10)))
            .expect("timeout");
        let at = Instant::now();
        while matches!(stream.read(&mut buf), Ok(n) if n > 0) {}
        at.elapsed()
    });
    let adapter = CustomApiSseAdapter::new(
        CustomApiProfileConfig {
            slot_id: "slot".to_string(),
            dialect: CustomApiDialect::OpenAiCompat,
            endpoint_url: format!("http://{addr}/v1/chat/completions"),
            target_host: "127.0.0.1".to_string(),
            model_id: "m".to_string(),
        },
        dir.clone(),
        vec!["127.0.0.1".to_string()],
        None,
    );
    let req = turn("hi", ProviderProtocol::OfficialRestApi, "127.0.0.1");
    let stop: Arc<TurnStop> = Arc::default();
    let own = Arc::clone(&stop);
    let out = adapter.start_turn_stoppable(&req, &stop, &mut |_| own.stop());
    assert_eq!(out.unwrap_err(), TURN_STOPPED);
    assert!(
        server.join().unwrap() < Duration::from_secs(1),
        "the connection closed, so the vendor stops writing"
    );
    let left = fs::read_dir(&dir).unwrap().flatten();
    assert!(
        !left
            .map(|e| e.file_name())
            .any(|n| n.to_string_lossy().starts_with("req-")),
        "the request body file is removed"
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn contract_turn_stop_positive_the_next_turn_waits_until_the_conversation_is_stored() {
    let turn: Arc<TurnStop> = Arc::default();
    let saving = turn.saving();
    turn.stop();
    assert!(turn.wait_released(Duration::ZERO), "no program is running");
    assert!(!turn.wait_settled(Duration::from_millis(20)));
    let storing = thread::spawn(move || {
        thread::sleep(Duration::from_millis(50));
        drop(saving);
    });
    assert!(turn.wait_settled(Duration::from_secs(5)));
    storing.join().unwrap();
}
