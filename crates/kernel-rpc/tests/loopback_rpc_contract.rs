use axum::body::Body;
use axum::http::{Request, StatusCode};
use futures_util::{SinkExt, StreamExt};
use http_body_util::BodyExt;
use rusqlite::Connection;
use std::fs;
use std::net::SocketAddr;
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use studio_glacier::estop_controller::DirectEStopController;
use studio_glacier::kernel_store::KernelStore;
use studio_kernel_rpc::loopback_rpc::{
    build_router, spawn_loopback_server, KernelRpcState, LoopbackBindAddr, RpcBindError,
};
use studio_seams::{
    ActionId, ActionIntent, CapabilityGrant, KernelEventRecord, LeaseEpoch, RpcErrorCode,
    RpcRequestEnvelope, RpcRequestPayload, RpcResponseEnvelope, TargetIdentity, TaskId,
    RPC_SCHEMA_VERSION,
};
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::Message;
use tower::ServiceExt;

const TEST_TOKEN: &str = "studio-next-test-bearer-token-0123456789";

fn sample_intent(id: &str) -> ActionIntent {
    ActionIntent {
        action_id: ActionId::try_new(id).unwrap(),
        task_id: TaskId::try_new("task-rpc-1").unwrap(),
        intent_revision: 1,
        lease_epoch: LeaseEpoch(1),
        target: TargetIdentity {
            pid: 9001,
            process_start_time_us: 1_700_000_000,
            window_id: 12,
            bundle_id: "com.apple.calculator".to_string(),
        },
        permission: CapabilityGrant::Observe,
        expires_at_ms: 99_999_999,
        payload_sha256: "e".repeat(64),
    }
}

fn temp_db(tag: &str) -> std::path::PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    std::env::temp_dir().join(format!("studio-next-rpc-{tag}-{nanos}.db"))
}

#[tokio::test]
async fn contract_loopback_rpc_positive_auth_ws_last_seq_replay_live_push_and_removed_global_command(
) {
    let db_path = temp_db("pos");
    let store = Arc::new(Mutex::new(
        KernelStore::open(&db_path, LeaseEpoch(1), vec!["api.openai.com".to_string()]).unwrap(),
    ));
    let estop = Arc::new(DirectEStopController::new(1));
    let state =
        KernelRpcState::try_new(Arc::clone(&store), Arc::clone(&estop), TEST_TOKEN).unwrap();

    let bind = LoopbackBindAddr::try_new("127.0.0.1:0".parse::<SocketAddr>().unwrap()).unwrap();
    let server = spawn_loopback_server(bind, state.clone()).await.unwrap();
    let app = build_router(state.clone());

    for (req_id, act_id) in [("r1", "act-rpc-1"), ("r2", "act-rpc-2")] {
        let env = RpcRequestEnvelope {
            schema_version: RPC_SCHEMA_VERSION,
            request_id: req_id.to_string(),
            payload: RpcRequestPayload::SubmitIntent {
                intent: sample_intent(act_id),
            },
        };
        let req = Request::builder()
            .method("POST")
            .uri("/rpc")
            .header("content-type", "application/json")
            .header("authorization", format!("Bearer {TEST_TOKEN}"))
            .body(Body::from(serde_json::to_string(&env).unwrap()))
            .unwrap();
        let resp = app.clone().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
    }

    let ws_url = format!("ws://{}/ws?last_seq=1", server.local_addr);
    let mut ws_req = ws_url.into_client_request().unwrap();
    ws_req.headers_mut().insert(
        "Authorization",
        format!("Bearer {TEST_TOKEN}").parse().unwrap(),
    );
    let (mut ws_stream, _) = tokio_tungstenite::connect_async(ws_req).await.unwrap();

    let first_msg = tokio::time::timeout(Duration::from_secs(2), ws_stream.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let replayed: KernelEventRecord = serde_json::from_str(first_msg.to_text().unwrap()).unwrap();
    assert_eq!(replayed.seq, 2);
    assert_eq!(replayed.action_id.as_deref(), Some("act-rpc-2"));

    let env3 = RpcRequestEnvelope {
        schema_version: RPC_SCHEMA_VERSION,
        request_id: "r3".to_string(),
        payload: RpcRequestPayload::SubmitIntent {
            intent: sample_intent("act-rpc-3"),
        },
    };
    let req3 = Request::builder()
        .method("POST")
        .uri("/rpc")
        .header("content-type", "application/json")
        .header("authorization", format!("Bearer {TEST_TOKEN}"))
        .body(Body::from(serde_json::to_string(&env3).unwrap()))
        .unwrap();
    let resp3 = app.clone().oneshot(req3).await.unwrap();
    assert_eq!(resp3.status(), StatusCode::OK);

    let live_msg = tokio::time::timeout(Duration::from_secs(2), ws_stream.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let live_ev: KernelEventRecord = serde_json::from_str(live_msg.to_text().unwrap()).unwrap();
    assert_eq!(live_ev.seq, 3);
    assert_eq!(live_ev.action_id.as_deref(), Some("act-rpc-3"));

    let (locked_tx, locked_rx) = mpsc::channel::<()>();
    let db_lock_path = db_path.clone();
    let locker = thread::spawn(move || {
        let conn = Connection::open(&db_lock_path).unwrap();
        conn.execute_batch("BEGIN EXCLUSIVE;").unwrap();
        let _ = locked_tx.send(());
        thread::sleep(Duration::from_millis(300));
        let _ = conn.execute_batch("COMMIT;");
    });
    locked_rx.recv_timeout(Duration::from_secs(2)).unwrap();

    ws_stream
        .send(Message::Text(
            serde_json::json!({"schema_version": RPC_SCHEMA_VERSION, "request_id":"r-estop",
         "payload":{"method":"trigger_estop","reason":"removed"}})
            .to_string()
            .into(),
        ))
        .await
        .unwrap();

    let estop_reply = tokio::time::timeout(Duration::from_secs(2), ws_stream.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let estop_resp: RpcResponseEnvelope =
        serde_json::from_str(estop_reply.to_text().unwrap()).unwrap();
    assert!(!estop_resp.ok);
    assert_eq!(estop_resp.message.as_deref(), Some("invalid_envelope"));
    assert_eq!(estop.current_epoch(), 1);
    assert!(!estop.is_engaged());

    locker.join().unwrap();
    server.shutdown();
    let _ = fs::remove_file(&db_path);
    let _ = fs::remove_file(format!("{}-wal", db_path.display()));
    let _ = fs::remove_file(format!("{}-shm", db_path.display()));
}

#[tokio::test]
async fn contract_loopback_rpc_negative_rejects_non_loopback_unauth_bad_schema_and_post_estop() {
    let non_loopback: SocketAddr = "0.0.0.0:8080".parse().unwrap();
    assert_eq!(
        LoopbackBindAddr::try_new(non_loopback),
        Err(RpcBindError::NonLoopbackForbidden(non_loopback))
    );

    let db_path = temp_db("neg");
    let store = Arc::new(Mutex::new(
        KernelStore::open(&db_path, LeaseEpoch(1), vec!["api.openai.com".to_string()]).unwrap(),
    ));
    let estop = Arc::new(DirectEStopController::new(1));
    assert_eq!(
        KernelRpcState::try_new(Arc::clone(&store), Arc::clone(&estop), "too-short").unwrap_err(),
        RpcBindError::EmptyBearerToken
    );

    let state =
        KernelRpcState::try_new(Arc::clone(&store), Arc::clone(&estop), TEST_TOKEN).unwrap();
    let app = build_router(state);

    let health_env = RpcRequestEnvelope {
        schema_version: RPC_SCHEMA_VERSION,
        request_id: "unauth-1".to_string(),
        payload: RpcRequestPayload::Health,
    };
    let unauth_req = Request::builder()
        .method("POST")
        .uri("/rpc")
        .header("content-type", "application/json")
        .body(Body::from(serde_json::to_string(&health_env).unwrap()))
        .unwrap();
    let unauth_resp = app.clone().oneshot(unauth_req).await.unwrap();
    assert_eq!(unauth_resp.status(), StatusCode::UNAUTHORIZED);

    let bad_ver_env = RpcRequestEnvelope {
        schema_version: 99,
        request_id: "bad-ver".to_string(),
        payload: RpcRequestPayload::Health,
    };
    let bad_ver_req = Request::builder()
        .method("POST")
        .uri("/rpc")
        .header("content-type", "application/json")
        .header("authorization", format!("Bearer {TEST_TOKEN}"))
        .body(Body::from(serde_json::to_string(&bad_ver_env).unwrap()))
        .unwrap();
    let bad_ver_resp = app.clone().oneshot(bad_ver_req).await.unwrap();
    assert_eq!(bad_ver_resp.status(), StatusCode::BAD_REQUEST);

    let unknown_field_req = Request::builder()
        .method("POST")
        .uri("/rpc")
        .header("content-type", "application/json")
        .header("authorization", format!("Bearer {TEST_TOKEN}"))
        .body(Body::from(
            r#"{"schema_version":1,"request_id":"x","extra_forbidden":true,"payload":{"method":"health"}}"#,
        ))
        .unwrap();
    let unknown_resp = app.clone().oneshot(unknown_field_req).await.unwrap();
    assert_eq!(unknown_resp.status(), StatusCode::UNPROCESSABLE_ENTITY);

    estop.trigger_estop("block_rpc_submit");
    let blocked_env = RpcRequestEnvelope {
        schema_version: RPC_SCHEMA_VERSION,
        request_id: "blocked-after-estop".to_string(),
        payload: RpcRequestPayload::SubmitIntent {
            intent: sample_intent("act-after-estop"),
        },
    };
    let blocked_req = Request::builder()
        .method("POST")
        .uri("/rpc")
        .header("content-type", "application/json")
        .header("authorization", format!("Bearer {TEST_TOKEN}"))
        .body(Body::from(serde_json::to_string(&blocked_env).unwrap()))
        .unwrap();
    let blocked_resp = app.oneshot(blocked_req).await.unwrap();
    assert_eq!(blocked_resp.status(), StatusCode::CONFLICT);
    let body_bytes = blocked_resp.into_body().collect().await.unwrap().to_bytes();
    let parsed: RpcResponseEnvelope = serde_json::from_slice(&body_bytes).unwrap();
    assert_eq!(parsed.error_code, Some(RpcErrorCode::EstopEngaged));

    let _ = fs::remove_file(&db_path);
    let _ = fs::remove_file(format!("{}-wal", db_path.display()));
    let _ = fs::remove_file(format!("{}-shm", db_path.display()));
}
