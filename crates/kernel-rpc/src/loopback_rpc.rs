use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::IntoResponse;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use std::fmt;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};
use studio_glacier::estop_controller::DirectEStopController;
use studio_glacier::kernel_store::{KernelStore, KernelStoreError};
use studio_seams::{
    KernelEventRecord, RpcErrorCode, RpcRequestEnvelope, RpcRequestPayload, RpcResponseEnvelope,
    RPC_SCHEMA_VERSION,
};
use tokio::net::TcpListener;
use tokio::sync::{broadcast, oneshot};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LoopbackBindAddr(SocketAddr);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RpcBindError {
    NonLoopbackForbidden(SocketAddr),
    EmptyBearerToken,
    BindFailed(String),
}

impl fmt::Display for RpcBindError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for RpcBindError {}

impl LoopbackBindAddr {
    pub fn try_new(addr: SocketAddr) -> Result<Self, RpcBindError> {
        if !addr.ip().is_loopback() {
            return Err(RpcBindError::NonLoopbackForbidden(addr));
        }
        Ok(Self(addr))
    }

    pub fn addr(&self) -> SocketAddr {
        self.0
    }
}

#[derive(Clone)]
pub struct KernelRpcState {
    pub store: Arc<Mutex<KernelStore>>,
    pub estop: Arc<DirectEStopController>,
    pub event_tx: broadcast::Sender<KernelEventRecord>,
    bearer_token: Arc<String>,
}

impl fmt::Debug for KernelRpcState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("KernelRpcState")
            .field("estop", &self.estop)
            .finish_non_exhaustive()
    }
}

impl KernelRpcState {
    pub fn try_new(
        store: Arc<Mutex<KernelStore>>,
        estop: Arc<DirectEStopController>,
        bearer_token: impl Into<String>,
    ) -> Result<Self, RpcBindError> {
        let token = bearer_token.into();
        if token.trim().len() < 16 {
            return Err(RpcBindError::EmptyBearerToken);
        }
        let (event_tx, _) = broadcast::channel(256);
        Ok(Self {
            store,
            estop,
            event_tx,
            bearer_token: Arc::new(token),
        })
    }

    fn verify_auth(&self, headers: &HeaderMap) -> bool {
        let Some(raw) = headers.get("authorization").and_then(|v| v.to_str().ok()) else {
            return false;
        };
        let Some(provided) = raw.strip_prefix("Bearer ") else {
            return false;
        };
        constant_time_eq(provided.as_bytes(), self.bearer_token.as_bytes())
    }
}

#[derive(Debug, Serialize)]
struct HealthResponse {
    ok: bool,
    schema_version: u32,
    estop_engaged: bool,
    estop_epoch: u64,
}

#[derive(Debug, Deserialize)]
struct WsQuery {
    #[serde(default)]
    last_seq: u64,
}

#[derive(Debug)]
pub struct LoopbackServerHandle {
    pub local_addr: SocketAddr,
    shutdown_tx: Option<oneshot::Sender<()>>,
}

impl LoopbackServerHandle {
    pub fn shutdown(mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
    }
}

pub fn build_router(state: KernelRpcState) -> Router {
    Router::new()
        .route("/health", get(health_handler))
        .route("/rpc", post(rpc_handler))
        .route("/ws", get(ws_handler))
        .with_state(state)
}

pub async fn spawn_loopback_server(
    bind: LoopbackBindAddr,
    state: KernelRpcState,
) -> Result<LoopbackServerHandle, RpcBindError> {
    let listener = TcpListener::bind(bind.addr())
        .await
        .map_err(|e| RpcBindError::BindFailed(e.to_string()))?;
    let local_addr = listener
        .local_addr()
        .map_err(|e| RpcBindError::BindFailed(e.to_string()))?;
    let router = build_router(state);
    let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();

    tokio::spawn(async move {
        let server = axum::serve(listener, router).with_graceful_shutdown(async {
            let _ = shutdown_rx.await;
        });
        let _ = server.await;
    });

    Ok(LoopbackServerHandle {
        local_addr,
        shutdown_tx: Some(shutdown_tx),
    })
}

async fn health_handler(State(state): State<KernelRpcState>) -> Json<HealthResponse> {
    Json(HealthResponse {
        ok: true,
        schema_version: RPC_SCHEMA_VERSION,
        estop_engaged: state.estop.is_engaged(),
        estop_epoch: state.estop.current_epoch(),
    })
}

async fn rpc_handler(
    State(state): State<KernelRpcState>,
    headers: HeaderMap,
    Json(req): Json<RpcRequestEnvelope>,
) -> impl IntoResponse {
    if !state.verify_auth(&headers) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(error_response(
                req.request_id,
                RpcErrorCode::Unauthorized,
                "unauthorized",
            )),
        );
    }
    let resp = dispatch_rpc(&state, req);
    let status = if resp.ok {
        StatusCode::OK
    } else if matches!(
        resp.error_code,
        Some(RpcErrorCode::UnsupportedSchemaVersion | RpcErrorCode::InvalidRequestId)
    ) {
        StatusCode::BAD_REQUEST
    } else {
        StatusCode::CONFLICT
    };
    (status, Json(resp))
}

async fn ws_handler(
    State(state): State<KernelRpcState>,
    headers: HeaderMap,
    Query(query): Query<WsQuery>,
    ws: WebSocketUpgrade,
) -> impl IntoResponse {
    if !state.verify_auth(&headers) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    ws.on_upgrade(move |socket| handle_ws_socket(socket, state, query.last_seq))
        .into_response()
}

async fn handle_ws_socket(mut socket: WebSocket, state: KernelRpcState, last_seq: u64) {
    let mut live_rx = state.event_tx.subscribe();
    let mut highest_seq = last_seq;

    let backlog = match state.store.lock() {
        Ok(guard) => guard.events_since(last_seq, 500).unwrap_or_default(),
        Err(_) => Vec::new(),
    };
    for ev in backlog {
        if ev.seq > highest_seq {
            highest_seq = ev.seq;
            if let Ok(txt) = serde_json::to_string(&ev) {
                if socket.send(Message::Text(txt.into())).await.is_err() {
                    return;
                }
            }
        }
    }

    loop {
        tokio::select! {
            live = live_rx.recv() => {
                match live {
                    Ok(ev) if ev.seq > highest_seq => {
                        highest_seq = ev.seq;
                        if let Ok(txt) = serde_json::to_string(&ev) {
                            if socket.send(Message::Text(txt.into())).await.is_err() {
                                break;
                            }
                        }
                    }
                    Ok(_) => {}
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
            incoming = socket.recv() => {
                match incoming {
                    Some(Ok(Message::Text(raw))) => {
                        let resp = match serde_json::from_str::<RpcRequestEnvelope>(&raw) {
                            Ok(req) => dispatch_rpc(&state, req),
                            Err(_) => error_response("parse_error".to_string(), RpcErrorCode::UnsupportedSchemaVersion, "invalid_envelope"),
                        };
                        if let Ok(txt) = serde_json::to_string(&resp) {
                            if socket.send(Message::Text(txt.into())).await.is_err() {
                                break;
                            }
                        }
                    }
                    Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break,
                    Some(Ok(_)) => {}
                }
            }
        }
    }
}

pub fn dispatch_rpc(state: &KernelRpcState, req: RpcRequestEnvelope) -> RpcResponseEnvelope {
    if let Err(code) = req.validate() {
        return error_response(req.request_id, code, "invalid_envelope");
    }

    match req.payload {
        RpcRequestPayload::Health => RpcResponseEnvelope {
            schema_version: RPC_SCHEMA_VERSION,
            request_id: req.request_id,
            ok: true,
            error_code: None,
            message: Some("ok".to_string()),
            events: Vec::new(),
            estop_epoch: Some(state.estop.current_epoch()),
        },
        RpcRequestPayload::GetEventsSince { last_seq, limit } => {
            let Ok(guard) = state.store.lock() else {
                return error_response(
                    req.request_id,
                    RpcErrorCode::InternalError,
                    "store_lock_poisoned",
                );
            };
            match guard.events_since(last_seq, limit) {
                Ok(events) => RpcResponseEnvelope {
                    schema_version: RPC_SCHEMA_VERSION,
                    request_id: req.request_id,
                    ok: true,
                    error_code: None,
                    message: None,
                    events,
                    estop_epoch: Some(state.estop.current_epoch()),
                },
                Err(err) => error_response(
                    req.request_id,
                    RpcErrorCode::InternalError,
                    &err.to_string(),
                ),
            }
        }
        RpcRequestPayload::SubmitIntent { intent } => {
            if state.estop.is_engaged() {
                return error_response(req.request_id, RpcErrorCode::EstopEngaged, "estop_engaged");
            }
            let Ok(mut guard) = state.store.lock() else {
                return error_response(
                    req.request_id,
                    RpcErrorCode::InternalError,
                    "store_lock_poisoned",
                );
            };
            let root = intent.task_id.clone();
            match guard.propose_intent(intent, &root, now_epoch_ms()) {
                Ok(ev) => {
                    let _ = state.event_tx.send(ev.clone());
                    RpcResponseEnvelope {
                        schema_version: RPC_SCHEMA_VERSION,
                        request_id: req.request_id,
                        ok: true,
                        error_code: None,
                        message: Some("proposed".to_string()),
                        events: vec![ev],
                        estop_epoch: Some(state.estop.current_epoch()),
                    }
                }
                Err(KernelStoreError::BudgetExhausted { .. }) => error_response(
                    req.request_id,
                    RpcErrorCode::BudgetExhausted,
                    "budget_exhausted",
                ),
                Err(KernelStoreError::EstopEngaged) => {
                    error_response(req.request_id, RpcErrorCode::EstopEngaged, "estop_engaged")
                }
                Err(err) => error_response(
                    req.request_id,
                    RpcErrorCode::InvalidTransition,
                    &err.to_string(),
                ),
            }
        }
    }
}

fn error_response(request_id: String, code: RpcErrorCode, msg: &str) -> RpcResponseEnvelope {
    RpcResponseEnvelope {
        schema_version: RPC_SCHEMA_VERSION,
        request_id,
        ok: false,
        error_code: Some(code),
        message: Some(msg.to_string()),
        events: Vec::new(),
        estop_epoch: None,
    }
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}
