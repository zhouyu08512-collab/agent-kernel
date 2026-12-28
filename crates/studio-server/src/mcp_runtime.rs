use crate::studio_runtime::{now_epoch_ms, StudioAppState};
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use rusqlite::{params, Connection, OptionalExtension};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, OnceLock};
use studio_glacier::egress_client::scan_payload_for_secrets;
use studio_glacier::freeze_boundary::generate_owner_token_hex;
use studio_glacier::kernel_store::OutboxLane;
use studio_memory::memory_store::{MemoryStore, MemoryStoreError};
use studio_seams::{MemoryItemInput, MemoryRecordKind, RepoTrustState};
use studio_workbench::mcp_gateway::{
    gate_memory_write, sanitize_tool_arguments, AbortHandle, ConfirmationView, ForwardOutcome,
    McpGatewayError, McpMemoryDecision, McpUpstreamProxy, StdioMcpTransport, DEFAULT_RPC_TIMEOUT,
};

#[derive(Debug, Deserialize)]
pub struct McpAuthQuery {
    token: Option<String>,
}

fn open_db(path: &std::path::Path) -> Result<Connection, rusqlite::Error> {
    let conn = Connection::open(path)?;
    conn.pragma_update(None, "journal_mode", "WAL")?;
    conn.pragma_update(None, "secure_delete", "ON")?;
    // Security invariant: MCP memory writes are append-only; promotion to Veto/Confirmed happens elsewhere, by a human. The one change allowed later is emptying the text of a memory the person deleted.
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS mcp_memory_writes (
            write_id TEXT PRIMARY KEY,
            workspace_id TEXT NOT NULL,
            requested_tier TEXT NOT NULL,
            stored_tier TEXT NOT NULL,
            status TEXT NOT NULL,
            entity_key TEXT NOT NULL,
            body TEXT NOT NULL,
            stripped_json TEXT NOT NULL,
            created_at_ms INTEGER NOT NULL
        );
        DROP TRIGGER IF EXISTS mcp_memory_writes_no_update;
        CREATE TRIGGER IF NOT EXISTS mcp_memory_writes_only_erase BEFORE UPDATE ON mcp_memory_writes
        WHEN NEW.body <> '' OR NEW.write_id IS NOT OLD.write_id OR NEW.workspace_id IS NOT OLD.workspace_id
          OR NEW.requested_tier IS NOT OLD.requested_tier OR NEW.stored_tier IS NOT OLD.stored_tier
          OR NEW.status IS NOT OLD.status OR NEW.entity_key IS NOT OLD.entity_key
          OR NEW.stripped_json IS NOT OLD.stripped_json OR NEW.created_at_ms IS NOT OLD.created_at_ms
        BEGIN SELECT RAISE(ABORT, 'mcp_memory_writes_append_only'); END;
        CREATE TRIGGER IF NOT EXISTS mcp_memory_writes_no_delete BEFORE DELETE ON mcp_memory_writes
        BEGIN SELECT RAISE(ABORT, 'mcp_memory_writes_append_only'); END;
        CREATE TABLE IF NOT EXISTS mcp_memory_proposals (
            write_id TEXT PRIMARY KEY,
            workspace_id TEXT NOT NULL,
            repo_id TEXT NOT NULL,
            requested_tier TEXT NOT NULL,
            entity_key TEXT NOT NULL,
            body TEXT NOT NULL,
            created_at_ms INTEGER NOT NULL,
            status TEXT NOT NULL DEFAULT 'pending',
            decided_at_ms INTEGER,
            memory_item_id TEXT
        );
        DROP TRIGGER IF EXISTS mcp_memory_proposals_decide_once;
        CREATE TRIGGER IF NOT EXISTS mcp_memory_proposals_decide_or_erase BEFORE UPDATE ON mcp_memory_proposals
        WHEN NOT (OLD.status = 'approved' AND NEW.status = 'approved' AND NEW.body = '' AND NEW.decided_at_ms IS OLD.decided_at_ms
                  AND NEW.memory_item_id IS OLD.memory_item_id AND NEW.created_at_ms IS OLD.created_at_ms)
             AND (OLD.status <> 'pending' OR NEW.status NOT IN ('approved', 'rejected') OR NEW.body IS NOT OLD.body)
          OR NEW.write_id IS NOT OLD.write_id OR NEW.workspace_id IS NOT OLD.workspace_id OR NEW.repo_id IS NOT OLD.repo_id
          OR NEW.requested_tier IS NOT OLD.requested_tier OR NEW.entity_key IS NOT OLD.entity_key
        BEGIN SELECT RAISE(ABORT, 'mcp_memory_proposal_decided_once'); END;
        CREATE TRIGGER IF NOT EXISTS mcp_memory_proposals_no_delete BEFORE DELETE ON mcp_memory_proposals
        BEGIN SELECT RAISE(ABORT, 'mcp_memory_proposals_append_only'); END;",
    )?;
    Ok(conn)
}

type Db = Arc<Mutex<Connection>>;

const ITEM_PREFIX: &str = "mcp-";

fn erase_text(conn: &Connection, item_id: &str) -> Result<(), rusqlite::Error> {
    let Some(write_id) = item_id.strip_prefix(ITEM_PREFIX) else {
        return Ok(());
    };
    conn.execute(
        "UPDATE mcp_memory_writes SET body = '' WHERE write_id = ?1 AND body <> ''",
        params![write_id],
    )?;
    conn.execute(
        "UPDATE mcp_memory_proposals SET body = '' WHERE write_id = ?1 AND status = 'approved' AND body <> ''",
        params![write_id],
    )?;
    conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))
}

// Security invariant: deleting a memory also empties the copy an external tool left in the write ledger; the redacted record stays.
pub(crate) fn erase_deleted_text(state: &StudioAppState, item_id: &str) {
    if !item_id.starts_with(ITEM_PREFIX) {
        return;
    }
    if let Ok(db) = db_for(state) {
        if let Ok(conn) = db.lock() {
            let _ = erase_text(&conn, item_id);
        }
    }
}

// CRASH-RECOVERY: covers a stop between the two deletions and ledgers written before the text was emptied at all; whatever fails here is tried again at the next start.
pub(crate) fn erase_text_of_deleted_items(data_dir: &std::path::Path, memory: &MemoryStore) {
    let path = data_dir.join("mcp_gateway.sqlite");
    if !path.is_file() {
        return;
    }
    let _ = (|| -> Result<(), rusqlite::Error> {
        let conn = open_db(&path)?;
        let kept: Vec<String> = conn
            .prepare(
                "SELECT write_id FROM mcp_memory_writes WHERE status = 'accepted' AND body <> ''
                 UNION SELECT write_id FROM mcp_memory_proposals WHERE status = 'approved' AND body <> ''",
            )?
            .query_map([], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        let mut erased = false;
        for write_id in kept {
            let item_id = format!("{ITEM_PREFIX}{write_id}");
            if matches!(memory.was_deleted(&item_id), Ok(true)) {
                erase_text(&conn, &item_id)?;
                erased = true;
            }
        }
        if erased {
            conn.execute_batch("VACUUM; PRAGMA wal_checkpoint(TRUNCATE);")?;
        }
        Ok(())
    })();
}

struct UpstreamSlot {
    proxy: Mutex<McpUpstreamProxy>,
    abort: Arc<AbortHandle>,
}

// CONCURRENCY: the registry lock only guards the name->slot map and is never held across an upstream call; each upstream has its own call lock.
#[derive(Default)]
struct Registry {
    dbs: BTreeMap<String, Db>,
    upstreams: BTreeMap<String, BTreeMap<String, Arc<UpstreamSlot>>>,
}

fn registry() -> &'static Mutex<Registry> {
    static R: OnceLock<Mutex<Registry>> = OnceLock::new();
    R.get_or_init(|| Mutex::new(Registry::default()))
}

fn data_key(state: &StudioAppState) -> String {
    state.data_dir.display().to_string()
}

fn db_for(state: &StudioAppState) -> Result<Db, String> {
    let key = data_key(state);
    let mut reg = registry()
        .lock()
        .map_err(|_| "mcp_registry_lock_poisoned".to_string())?;
    if let Some(db) = reg.dbs.get(&key) {
        return Ok(Arc::clone(db));
    }
    let db = Arc::new(Mutex::new(
        open_db(&state.data_dir.join("mcp_gateway.sqlite"))
            .map_err(|e| format!("mcp_db_open:{e}"))?,
    ));
    reg.dbs.insert(key, Arc::clone(&db));
    Ok(db)
}

fn slot_for(state: &StudioAppState, name: &str) -> Result<Option<Arc<UpstreamSlot>>, String> {
    let reg = registry()
        .lock()
        .map_err(|_| "mcp_registry_lock_poisoned".to_string())?;
    Ok(reg
        .upstreams
        .get(&data_key(state))
        .and_then(|m| m.get(name))
        .cloned())
}

fn take_slot(state: &StudioAppState, name: &str) -> Result<Option<Arc<UpstreamSlot>>, String> {
    let mut reg = registry()
        .lock()
        .map_err(|_| "mcp_registry_lock_poisoned".to_string())?;
    Ok(reg
        .upstreams
        .get_mut(&data_key(state))
        .and_then(|m| m.remove(name)))
}

fn put_slot(
    state: &StudioAppState,
    name: String,
    slot: Arc<UpstreamSlot>,
) -> Result<Option<Arc<UpstreamSlot>>, String> {
    let mut reg = registry()
        .lock()
        .map_err(|_| "mcp_registry_lock_poisoned".to_string())?;
    Ok(reg
        .upstreams
        .entry(data_key(state))
        .or_default()
        .insert(name, slot))
}

// Security invariant: /mcp has its own bearer token (0600 file in data_dir); it is accepted nowhere else, and the control token is not accepted on /mcp.
fn mcp_token(state: &StudioAppState) -> Result<String, String> {
    static CACHE: OnceLock<Mutex<BTreeMap<String, String>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(BTreeMap::new()));
    let key = data_key(state);
    let mut guard = cache
        .lock()
        .map_err(|_| "mcp_token_lock_poisoned".to_string())?;
    if let Some(t) = guard.get(&key) {
        return Ok(t.clone());
    }
    let path = state.data_dir.join("mcp_token");
    let token = match std::fs::read_to_string(&path) {
        Ok(t) if t.trim().len() >= 32 => t.trim().to_string(),
        _ => {
            let t = format!(
                "{}{}",
                generate_owner_token_hex().map_err(|_| "mcp_token_entropy")?,
                generate_owner_token_hex().map_err(|_| "mcp_token_entropy")?
            );
            std::fs::create_dir_all(&state.data_dir).map_err(|e| format!("mcp_token_dir:{e}"))?;
            let mut f = std::fs::OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .mode(0o600)
                .open(&path)
                .map_err(|e| format!("mcp_token_write:{e}"))?;
            f.write_all(t.as_bytes())
                .map_err(|e| format!("mcp_token_write:{e}"))?;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))
                .map_err(|e| format!("mcp_token_chmod:{e}"))?;
            t
        }
    };
    guard.insert(key, token.clone());
    Ok(token)
}

fn mcp_token_ok(state: &StudioAppState, headers: &HeaderMap) -> bool {
    let Ok(expected) = mcp_token(state) else {
        return false;
    };
    let got = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .unwrap_or_default();
    got.len() == expected.len()
        && got
            .bytes()
            .zip(expected.bytes())
            .fold(0u8, |acc, (a, b)| acc | (a ^ b))
            == 0
}

fn unauthorized() -> Response {
    (
        StatusCode::UNAUTHORIZED,
        Json(json!({"error": "unauthorized"})),
    )
        .into_response()
}

fn fail(status: StatusCode, error: &str, extra: Value) -> Response {
    let mut body = json!({"ok": false, "error": error});
    if let (Some(obj), Value::Object(more)) = (body.as_object_mut(), extra) {
        obj.extend(more);
    }
    (status, Json(body)).into_response()
}

// Security invariant: the confirmation code travels only on the live UI socket; it is never persisted, kept in push history or returned over HTTP.
fn push_ui_only(state: &StudioAppState, event_type: &str, payload: Value) {
    crate::event_stream::push_unrecorded(state, event_type, payload);
}

fn rpc_result(id: &Value, result: Value) -> Response {
    Json(json!({"jsonrpc": "2.0", "id": id, "result": result})).into_response()
}

fn rpc_error(id: &Value, code: i64, message: &str) -> Response {
    Json(json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}}))
        .into_response()
}

fn server_tools() -> Value {
    json!([
        {
            "name": "memory_write",
            "description": "Record project memory. tier must be evidence or hypothesis; veto/confirmed are filed as a hypothesis awaiting human approval.",
            "inputSchema": {"type": "object", "required": ["tier", "entity_key", "body"], "properties": {
                "tier": {"type": "string", "enum": ["evidence", "hypothesis"]},
                "entity_key": {"type": "string"},
                "body": {"type": "string"}
            }},
            "annotations": {"readOnlyHint": false, "destructiveHint": false, "idempotentHint": false, "openWorldHint": false}
        }
    ])
}

pub async fn api_mcp_server(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Json(msg): Json<Value>,
) -> Response {
    if !mcp_token_ok(&state, &headers) {
        return unauthorized();
    }
    let id = msg.get("id").cloned().unwrap_or(Value::Null);
    let method = msg
        .get("method")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if method.starts_with("notifications/") {
        return StatusCode::ACCEPTED.into_response();
    }
    match method {
        "ping" => rpc_result(&id, json!({})),
        "initialize" => rpc_result(
            &id,
            json!({"protocolVersion": "2025-06-18", "serverInfo": {"name": "studio-next", "version": env!("CARGO_PKG_VERSION")}, "capabilities": {"tools": {}}}),
        ),
        "tools/list" => rpc_result(&id, json!({"tools": server_tools()})),
        "tools/call" => {
            if state.estop.is_engaged() {
                return rpc_error(&id, -32000, "estop_engaged");
            }
            let params = msg.get("params").cloned().unwrap_or(Value::Null);
            if params.get("name").and_then(Value::as_str) != Some("memory_write") {
                return rpc_error(&id, -32602, "unknown_tool");
            }
            let (args, stripped) =
                sanitize_tool_arguments(&params.get("arguments").cloned().unwrap_or(Value::Null));
            let field = |k: &str| {
                args.get(k)
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .trim()
                    .to_string()
            };
            let (tier, entity_key, body) = (field("tier"), field("entity_key"), field("body"));
            if entity_key.is_empty() || body.is_empty() {
                return rpc_error(&id, -32602, "entity_key_and_body_required");
            }
            if scan_payload_for_secrets(&body, &BTreeMap::new()).is_err() {
                return rpc_error(&id, -32602, "memory_body_contains_secret");
            }
            let decision = match gate_memory_write(&tier) {
                Ok(d) => d,
                Err(_) => return rpc_error(&id, -32602, "unknown_memory_tier"),
            };
            let (requested, stored, status) = match decision {
                McpMemoryDecision::Accept(t) => (t, t, "accepted"),
                McpMemoryDecision::RequiresHumanApproval {
                    requested,
                    stored_as,
                } => (requested, stored_as, "pending_human_approval"),
            };
            let (ws_id, _) = state.active_scope();
            let write_id = format!(
                "mcpw-{}-{}",
                now_epoch_ms(),
                state.seq_counter.fetch_add(1, Ordering::SeqCst)
            );
            let write_ws = ws_id.clone();
            let req = ExternalWrite {
                write_id: write_id.clone(),
                workspace_id: ws_id,
                requested: requested.as_str().to_string(),
                stored: stored.as_str().to_string(),
                status: status.to_string(),
                entity_key,
                body,
                stripped_json: json!(stripped).to_string(),
            };
            let st = Arc::clone(&state);
            let done = tokio::task::spawn_blocking(move || record_external_write(&st, req))
                .await
                .map_err(|_| "memory_write_failed".to_string())
                .and_then(|r| r);
            let (repo_id, memory_item_id) = match done {
                Ok(v) => v,
                Err(code) => return rpc_error(&id, -32602, &code),
            };
            state.emit_push_in_lane(
                OutboxLane::Audit,
                "mcp_memory_written",
                json!({"write_id": write_id, "stored_tier": stored.as_str(), "status": status}),
            );
            if status == "accepted" {
                let _ = crate::memory_runtime::sync_mirror(&state, &write_ws);
                state.emit_push(
                    "memory_updated",
                    json!({"action": "mcp_write", "item_id": memory_item_id}),
                );
            } else {
                state.emit_push(
                    "mcp_memory_proposal",
                    json!({"write_id": write_id, "repo_id": repo_id, "requested_tier": requested.as_str(), "status": "pending"}),
                );
            }
            rpc_result(
                &id,
                json!({"content": [{"type": "text", "text": format!("{status}: stored as {}", stored.as_str())}],
                       "structuredContent": {"write_id": write_id, "status": status, "stored_tier": stored.as_str(), "stripped": stripped, "memory_item_id": memory_item_id}}),
            )
        }
        _ => rpc_error(&id, -32601, "method_not_found"),
    }
}

pub async fn api_mcp_memory_writes(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<McpAuthQuery>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return unauthorized();
    }
    let (ws_id, _) = state.active_scope();
    let db = match db_for(&state) {
        Ok(d) => d,
        Err(e) => {
            return fail(
                StatusCode::INTERNAL_SERVER_ERROR,
                "mcp_runtime_unavailable",
                json!({"detail": e}),
            )
        }
    };
    let rows = tokio::task::spawn_blocking(move || -> Result<Result<Vec<Value>, rusqlite::Error>, String> {
        let conn = db.lock().map_err(|_| "mcp_db_lock_poisoned".to_string())?;
        let run = || -> Result<Vec<Value>, rusqlite::Error> {
            let mut stmt = conn.prepare(
                "SELECT write_id, requested_tier, stored_tier, status, entity_key, body, created_at_ms
                 FROM mcp_memory_writes WHERE workspace_id = ?1 ORDER BY created_at_ms DESC, rowid DESC LIMIT 200",
            )?;
            let out = stmt
                .query_map(params![ws_id], |r| {
                    Ok(json!({
                        "write_id": r.get::<_, String>(0)?,
                        "requested_tier": r.get::<_, String>(1)?,
                        "stored_tier": r.get::<_, String>(2)?,
                        "status": r.get::<_, String>(3)?,
                        "entity_key": r.get::<_, String>(4)?,
                        "body": r.get::<_, String>(5)?,
                        "created_at_ms": r.get::<_, i64>(6)?
                    }))
                })?
                .collect::<Result<Vec<_>, _>>()?;
            Ok(out)
        };
        Ok(run())
    })
    .await
    .map_err(|e| e.to_string())
    .and_then(|r| r);
    match rows {
        Ok(Ok(items)) => Json(json!({"ok": true, "items": items})).into_response(),
        Ok(Err(e)) => fail(
            StatusCode::INTERNAL_SERVER_ERROR,
            "mcp_db_read_failed",
            json!({"detail": e.to_string()}),
        ),
        Err(e) => fail(
            StatusCode::INTERNAL_SERVER_ERROR,
            "mcp_runtime_unavailable",
            json!({"detail": e}),
        ),
    }
}

#[derive(Debug, Deserialize)]
pub struct RegisterUpstreamBody {
    name: String,
    command: String,
    #[serde(default)]
    args: Vec<String>,
    #[serde(default)]
    env: BTreeMap<String, String>,
    #[serde(default)]
    read_only_tools: Vec<String>,
    #[serde(default)]
    rpc_timeout_ms: Option<u64>,
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

pub async fn api_mcp_upstream_register(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<McpAuthQuery>,
    Json(body): Json<RegisterUpstreamBody>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return unauthorized();
    }
    if state.estop.is_engaged() {
        return fail(StatusCode::CONFLICT, "estop_engaged", json!({}));
    }
    if !valid_name(&body.name) {
        return fail(StatusCode::BAD_REQUEST, "invalid_upstream_name", json!({}));
    }
    let ws_root = state.active_workspace_root().ok();
    let spawned = {
        let (cmd, args, env) = (body.command.clone(), body.args.clone(), body.env.clone());
        let estop = Arc::clone(&state.estop);
        let timeout = body
            .rpc_timeout_ms
            .map(|ms| std::time::Duration::from_millis(ms.clamp(100, 120_000)))
            .unwrap_or(DEFAULT_RPC_TIMEOUT);
        tokio::task::spawn_blocking(move || {
            StdioMcpTransport::spawn(&cmd, &args, ws_root, &env, timeout, Some(estop))
        })
        .await
        .map_err(|e| e.to_string())
        .and_then(|r| r)
    };
    let transport = match spawned {
        Ok(t) => t,
        Err(e) => {
            return fail(
                StatusCode::BAD_GATEWAY,
                "mcp_upstream_spawn_failed",
                json!({"detail": e}),
            )
        }
    };
    let known_secrets: Vec<String> = body.env.values().cloned().collect();
    let read_only: BTreeSet<String> = body.read_only_tools.iter().cloned().collect();
    let name = body.name.clone();
    let host = format!("stdio:{name}");
    let proxy = McpUpstreamProxy::new(host, Box::new(transport), read_only, known_secrets);
    let slot = Arc::new(UpstreamSlot {
        abort: proxy.abort_handle(),
        proxy: Mutex::new(proxy),
    });
    let done = put_slot(&state, name, slot).map(|old| {
        if let Some(old) = old {
            old.abort.abort();
        }
    });
    if let Err(e) = done {
        return fail(
            StatusCode::INTERNAL_SERVER_ERROR,
            "mcp_runtime_unavailable",
            json!({"detail": e}),
        );
    }
    // Security invariant: env values (OAuth tokens) are never echoed back; only their names are acknowledged.
    Json(json!({"ok": true, "name": body.name, "env_keys": body.env.keys().collect::<Vec<_>>(), "read_only_tools": body.read_only_tools}))
        .into_response()
}

#[derive(Debug, Deserialize)]
pub struct UpstreamCallBody {
    name: String,
    tool: String,
    #[serde(default)]
    arguments: Value,
}

#[derive(Debug, Deserialize)]
pub struct UpstreamConfirmBody {
    name: String,
    ticket: String,
    code: String,
}

#[derive(Debug, Deserialize)]
pub struct UpstreamRevokeBody {
    name: String,
}

fn egress_env() -> BTreeMap<String, String> {
    std::env::vars().collect()
}

fn outcome_response(
    state: &StudioAppState,
    name: &str,
    out: Result<(ForwardOutcome, Option<ConfirmationView>), McpGatewayError>,
) -> Response {
    match out {
        Ok((
            ForwardOutcome::Delivered {
                receipt,
                response,
                stripped,
            },
            _,
        )) => Json(json!({
            "ok": true, "status": "delivered", "response": response, "stripped": stripped,
            "egress_seq": receipt.seq, "egress_receipt_sha256": receipt.receipt_sha256
        }))
        .into_response(),
        Ok((ForwardOutcome::NeedsOutOfBandConfirmation { ticket, tool }, view)) => {
            let (ws_id, _) = state.active_scope();
            let ws_root = state
                .workspace_root_for(&ws_id)
                .map(|p| p.display().to_string())
                .ok();
            if let Some(v) = view {
                push_ui_only(
                    state,
                    "mcp_confirmation_requested",
                    json!({"name": name, "ticket": v.ticket, "tool": v.tool, "code": v.code,
                           "arguments_redacted": v.arguments_redacted, "arguments_truncated": v.arguments_truncated,
                           "expires_at_ms": v.expires_at_ms, "workspace_id": ws_id, "workspace_root": ws_root}),
                );
            }
            (
                StatusCode::ACCEPTED,
                Json(json!({"ok": true, "status": "needs_out_of_band_confirmation", "ticket": ticket, "tool": tool})),
            )
                .into_response()
        }
        Err(McpGatewayError::Revoked) => fail(StatusCode::GONE, "mcp_upstream_revoked", json!({})),
        Err(McpGatewayError::Egress(d)) => fail(
            StatusCode::FORBIDDEN,
            "mcp_egress_blocked",
            json!({"detail": d}),
        ),
        Err(McpGatewayError::ConfirmationCodeMismatch) => fail(
            StatusCode::FORBIDDEN,
            "confirmation_code_mismatch",
            json!({}),
        ),
        Err(McpGatewayError::NotConfirmed) => {
            fail(StatusCode::FORBIDDEN, "not_confirmed", json!({}))
        }
        Err(McpGatewayError::TooManyPending) => fail(
            StatusCode::TOO_MANY_REQUESTS,
            "too_many_pending_confirmations",
            json!({}),
        ),
        Err(McpGatewayError::TicketExpired) => {
            fail(StatusCode::GONE, "confirmation_ticket_expired", json!({}))
        }
        Err(McpGatewayError::UnknownConfirmationTicket) => fail(
            StatusCode::NOT_FOUND,
            "unknown_confirmation_ticket",
            json!({}),
        ),
        Err(McpGatewayError::Transport(d)) => fail(
            StatusCode::BAD_GATEWAY,
            "mcp_upstream_failed",
            json!({"detail": d}),
        ),
        Err(e) => fail(
            StatusCode::INTERNAL_SERVER_ERROR,
            "mcp_gateway_error",
            json!({"detail": format!("{e:?}")}),
        ),
    }
}

async fn on_upstream<T: Send + 'static>(
    state: &Arc<StudioAppState>,
    name: String,
    f: impl FnOnce(&mut McpUpstreamProxy) -> T + Send + 'static,
) -> Result<Option<T>, String> {
    let Some(slot) = slot_for(state, &name)? else {
        return Ok(None);
    };
    tokio::task::spawn_blocking(move || {
        let mut proxy = slot
            .proxy
            .lock()
            .map_err(|_| "mcp_upstream_lock_poisoned".to_string())?;
        Ok(Some(f(&mut proxy)))
    })
    .await
    .map_err(|e| e.to_string())
    .and_then(|r| r)
}

// RATIONALE: confirmation cards are push-only; a reloaded page re-reads the still-answerable ones here.
// Security invariant: only unexpired, unanswered tickets of non-revoked upstreams are listed; confirm still re-checks expiry and revocation.
pub async fn api_mcp_confirmations(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<McpAuthQuery>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return unauthorized();
    }
    let slots: Vec<(String, Arc<UpstreamSlot>)> = match registry().lock() {
        Ok(reg) => reg
            .upstreams
            .get(&data_key(&state))
            .map(|m| m.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
            .unwrap_or_default(),
        Err(_) => {
            return fail(
                StatusCode::INTERNAL_SERVER_ERROR,
                "mcp_registry_lock_poisoned",
                json!({}),
            )
        }
    };
    let (ws_id, _) = state.active_scope();
    let ws_root = state
        .workspace_root_for(&ws_id)
        .map(|p| p.display().to_string())
        .ok();
    let listed = tokio::task::spawn_blocking(move || {
        let mut out = Vec::new();
        for (name, slot) in slots {
            // CONCURRENCY: a poisoned or busy-then-poisoned proxy is skipped rather than failing the whole list.
            let Ok(proxy) = slot.proxy.lock() else {
                continue;
            };
            for v in proxy.pending_views() {
                out.push((name.clone(), v));
            }
        }
        out
    })
    .await
    .unwrap_or_default();
    let items: Vec<Value> = listed
        .into_iter()
        .map(|(name, v)| {
            json!({"name": name, "ticket": v.ticket, "tool": v.tool, "code": v.code,
                   "arguments_redacted": v.arguments_redacted, "arguments_truncated": v.arguments_truncated,
                   "expires_at_ms": v.expires_at_ms, "workspace_id": ws_id, "workspace_root": ws_root})
        })
        .collect();
    Json(json!({"ok": true, "confirmations": items})).into_response()
}

pub async fn api_mcp_upstream_call(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<McpAuthQuery>,
    Json(body): Json<UpstreamCallBody>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return unauthorized();
    }
    if state.estop.is_engaged() {
        return fail(StatusCode::CONFLICT, "estop_engaged", json!({}));
    }
    let (tool, args) = (body.tool.clone(), body.arguments.clone());
    let res = on_upstream(&state, body.name.clone(), move |p| {
        p.forward(&tool, &args, &egress_env()).map(|o| {
            let code = match &o {
                ForwardOutcome::NeedsOutOfBandConfirmation { ticket, .. } => {
                    p.confirmation_view(ticket)
                }
                ForwardOutcome::Delivered { .. } => None,
            };
            (o, code)
        })
    })
    .await;
    match res {
        Ok(Some(out)) => outcome_response(&state, &body.name, out),
        Ok(None) => fail(StatusCode::NOT_FOUND, "unknown_upstream", json!({})),
        Err(e) => fail(
            StatusCode::INTERNAL_SERVER_ERROR,
            "mcp_runtime_unavailable",
            json!({"detail": e}),
        ),
    }
}

pub async fn api_mcp_upstream_confirm(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<McpAuthQuery>,
    Json(body): Json<UpstreamConfirmBody>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return unauthorized();
    }
    if state.estop.is_engaged() {
        return fail(StatusCode::CONFLICT, "estop_engaged", json!({}));
    }
    let (ticket, code) = (body.ticket.clone(), body.code.clone());
    let res = on_upstream(&state, body.name.clone(), move |p| {
        p.confirm_out_of_band(&ticket, &code)?;
        p.forward_confirmed(&ticket, &egress_env())
            .map(|o| (o, None))
    })
    .await;
    match res {
        Ok(Some(out)) => outcome_response(&state, &body.name, out),
        Ok(None) => fail(StatusCode::NOT_FOUND, "unknown_upstream", json!({})),
        Err(e) => fail(
            StatusCode::INTERNAL_SERVER_ERROR,
            "mcp_runtime_unavailable",
            json!({"detail": e}),
        ),
    }
}

pub async fn api_mcp_upstream_revoke(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<McpAuthQuery>,
    Json(body): Json<UpstreamRevokeBody>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return unauthorized();
    }
    // CONCURRENCY: revoke never waits for the call lock; it kills the upstream process group so a blocked call returns Revoked.
    let removed = take_slot(&state, &body.name).map(|slot| {
        slot.map(|s| {
            s.abort.abort();
        })
    });
    match removed {
        Ok(Some(())) => {
            state.emit_push_in_lane(
                OutboxLane::Audit,
                "mcp_upstream_revoked",
                json!({"name": body.name}),
            );
            Json(json!({"ok": true, "name": body.name, "revoked": true})).into_response()
        }
        Ok(None) => fail(StatusCode::NOT_FOUND, "unknown_upstream", json!({})),
        Err(e) => fail(
            StatusCode::INTERNAL_SERVER_ERROR,
            "mcp_runtime_unavailable",
            json!({"detail": e}),
        ),
    }
}

pub async fn api_mcp_token(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<McpAuthQuery>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return unauthorized();
    }
    match mcp_token(&state) {
        Ok(t) => Json(json!({"ok": true, "mcp_token": t, "endpoint": "/mcp"})).into_response(),
        Err(e) => fail(
            StatusCode::INTERNAL_SERVER_ERROR,
            "mcp_token_unavailable",
            json!({"detail": e}),
        ),
    }
}

pub const MCP_SOURCE_PREFIX: &str = "mcp-tool:";

struct ExternalWrite {
    write_id: String,
    workspace_id: String,
    requested: String,
    stored: String,
    status: String,
    entity_key: String,
    body: String,
    stripped_json: String,
}

fn live_env() -> BTreeMap<String, String> {
    std::env::vars().collect()
}

fn trust_gate(state: &StudioAppState, repo_id: &str) -> Result<(), String> {
    let mut store = state
        .memory_store
        .lock()
        .map_err(|_| "memory_write_failed".to_string())?;
    store
        .ensure_repo_trust(repo_id, RepoTrustState::ReadWrite)
        .map_err(|_| "memory_write_failed".to_string())?;
    match store.get_repo_trust(repo_id) {
        Ok(RepoTrustState::ReadWrite) => Ok(()),
        Ok(RepoTrustState::ReadOnly) => Err("memory_repo_read_only".to_string()),
        _ => Err("memory_repo_access_denied".to_string()),
    }
}

// Security invariant: an external write may not land on an entity the user has vetoed in the same repo.
fn veto_gate(state: &StudioAppState, repo_id: &str, entity_key: &str) -> Result<(), String> {
    let key = entity_key.trim();
    let hit = state
        .memory_store
        .lock()
        .map_err(|_| "memory_write_failed".to_string())?
        .list_active_items_for_repo(repo_id, now_epoch_ms())
        .map_err(|_| "memory_write_failed".to_string())?
        .into_iter()
        .any(|h| h.kind == MemoryRecordKind::HardVeto && h.entity_key.trim() == key);
    if hit {
        return Err("memory_conflicts_with_veto".to_string());
    }
    Ok(())
}

fn store_error_code(e: &MemoryStoreError) -> String {
    match e {
        MemoryStoreError::RepoReadOnly(_) => "memory_repo_read_only",
        MemoryStoreError::RepoAccessDenied(_) => "memory_repo_access_denied",
        MemoryStoreError::SecretDetectedInMemory(_) => "memory_body_contains_secret",
        _ => "memory_write_failed",
    }
    .to_string()
}

// Security invariant: an external tool's write is always a verified_fact tagged mcp-tool:*, never a user_rule or hard_veto, whatever tier it asked for.
fn write_external_item(
    state: &StudioAppState,
    repo_id: &str,
    item_id: &str,
    entity_key: &str,
    body: &str,
    source_ref: String,
) -> Result<(), String> {
    let input = MemoryItemInput {
        item_id: item_id.to_string(),
        repo_id: repo_id.to_string(),
        kind: MemoryRecordKind::VerifiedFact,
        entity_key: entity_key.to_string(),
        body: body.to_string(),
        source_ref,
        expires_at_ms: None,
        supersedes_item_id: None,
    };
    state
        .memory_store
        .lock()
        .map_err(|_| "memory_write_failed".to_string())?
        .write_item(&input, &live_env(), now_epoch_ms())
        .map_err(|e| store_error_code(&e))
}

fn rollback_item(state: &StudioAppState, repo_id: &str, item_id: &str) {
    if let Ok(mut store) = state.memory_store.lock() {
        let _ = store.unsay_or_delete(repo_id, item_id, "mcp_ledger_write_failed", now_epoch_ms());
    }
}

// RATIONALE: every check (project, trust, secrets) runs before anything is written; an accepted write lands in the project store first and is rolled back if the ledger insert fails.
fn record_external_write(
    state: &StudioAppState,
    w: ExternalWrite,
) -> Result<(String, Option<String>), String> {
    let repo_id = state
        .memory_repo_id_for(&w.workspace_id)
        .map_err(|_| "active_workspace_unavailable".to_string())?;
    trust_gate(state, &repo_id)?;
    veto_gate(state, &repo_id, &w.entity_key)?;
    let env = live_env();
    if scan_payload_for_secrets(&w.body, &env).is_err()
        || scan_payload_for_secrets(&w.entity_key, &env).is_err()
    {
        return Err("memory_body_contains_secret".to_string());
    }
    let db = db_for(state).map_err(|_| "memory_write_failed".to_string())?;
    let mut conn = db.lock().map_err(|_| "memory_write_failed".to_string())?;
    let now = now_epoch_ms() as i64;
    let accepted = w.status == "accepted";
    let item_id = format!("{ITEM_PREFIX}{}", w.write_id);
    if accepted {
        write_external_item(
            state,
            &repo_id,
            &item_id,
            &w.entity_key,
            &w.body,
            format!("{MCP_SOURCE_PREFIX}{}:{}", w.stored, w.write_id),
        )?;
    }
    let ledger = (|| -> Result<(), rusqlite::Error> {
        let tx = conn.transaction()?;
        tx.execute(
            "INSERT INTO mcp_memory_writes VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                w.write_id,
                w.workspace_id,
                w.requested,
                w.stored,
                w.status,
                w.entity_key,
                w.body,
                w.stripped_json,
                now
            ],
        )?;
        if !accepted {
            tx.execute(
                "INSERT INTO mcp_memory_proposals (write_id, workspace_id, repo_id, requested_tier, entity_key, body, created_at_ms) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![w.write_id, w.workspace_id, repo_id, w.requested, w.entity_key, w.body, now],
            )?;
        }
        tx.commit()
    })();
    if ledger.is_err() {
        if accepted {
            rollback_item(state, &repo_id, &item_id);
        }
        return Err("memory_write_failed".to_string());
    }
    Ok((repo_id, accepted.then_some(item_id)))
}

#[derive(Debug, Deserialize)]
pub struct ProposalDecisionBody {
    write_id: String,
}

fn proposal_json(r: &rusqlite::Row<'_>) -> Result<Value, rusqlite::Error> {
    Ok(json!({
        "write_id": r.get::<_, String>(0)?,
        "workspace_id": r.get::<_, String>(1)?,
        "repo_id": r.get::<_, String>(2)?,
        "requested_tier": r.get::<_, String>(3)?,
        "entity_key": r.get::<_, String>(4)?,
        "body": r.get::<_, String>(5)?,
        "created_at_ms": r.get::<_, i64>(6)?,
        "status": r.get::<_, String>(7)?,
        "decided_at_ms": r.get::<_, Option<i64>>(8)?,
        "memory_item_id": r.get::<_, Option<String>>(9)?
    }))
}

const PROPOSAL_COLS: &str = "write_id, workspace_id, repo_id, requested_tier, entity_key, body, created_at_ms, status, decided_at_ms, memory_item_id";

pub async fn api_mcp_memory_proposals(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<McpAuthQuery>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return unauthorized();
    }
    let (ws_id, _) = state.active_scope();
    let st = Arc::clone(&state);
    let rows = tokio::task::spawn_blocking(move || -> Result<Vec<Value>, String> {
        let db = db_for(&st)?;
        let conn = db.lock().map_err(|_| "mcp_db_lock_poisoned".to_string())?;
        let mut stmt = conn
            .prepare(&format!("SELECT {PROPOSAL_COLS} FROM mcp_memory_proposals WHERE workspace_id = ?1 ORDER BY (status = 'pending') DESC, created_at_ms DESC, rowid DESC LIMIT 200"))
            .map_err(|e| e.to_string())?;
        let out = stmt
            .query_map(params![ws_id], proposal_json)
            .map_err(|e| e.to_string())?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string());
        out
    })
    .await
    .map_err(|e| e.to_string())
    .and_then(|r| r);
    match rows {
        Ok(items) => Json(json!({"ok": true, "items": items})).into_response(),
        Err(e) => fail(
            StatusCode::INTERNAL_SERVER_ERROR,
            "mcp_db_read_failed",
            json!({"detail": e}),
        ),
    }
}

pub async fn api_mcp_memory_proposal_approve(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<McpAuthQuery>,
    Json(body): Json<ProposalDecisionBody>,
) -> Response {
    decide_proposal(state, headers, q, body, true).await
}

pub async fn api_mcp_memory_proposal_reject(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<McpAuthQuery>,
    Json(body): Json<ProposalDecisionBody>,
) -> Response {
    decide_proposal(state, headers, q, body, false).await
}

fn decide_status(code: &str) -> StatusCode {
    match code {
        "proposal_not_found" => StatusCode::NOT_FOUND,
        "memory_body_contains_secret" => StatusCode::UNPROCESSABLE_ENTITY,
        "memory_write_failed" | "mcp_db_lock_poisoned" => StatusCode::INTERNAL_SERVER_ERROR,
        _ => StatusCode::CONFLICT,
    }
}

// CONCURRENCY: the gateway db lock is held from the pending check to the status update, so one proposal is decided exactly once; lock order is gateway db, then memory store.
fn decide_blocking(state: &StudioAppState, write_id: &str, approve: bool) -> Result<Value, String> {
    let db = db_for(state).map_err(|_| "memory_write_failed".to_string())?;
    let conn = db.lock().map_err(|_| "mcp_db_lock_poisoned".to_string())?;
    let row = conn
        .query_row(
            &format!("SELECT {PROPOSAL_COLS} FROM mcp_memory_proposals WHERE write_id = ?1"),
            params![write_id],
            proposal_json,
        )
        .optional()
        .map_err(|_| "memory_write_failed".to_string())?
        .ok_or_else(|| "proposal_not_found".to_string())?;
    let field = |k: &str| row[k].as_str().unwrap_or_default().to_string();
    if field("status") != "pending" {
        return Err("proposal_already_decided".to_string());
    }
    let (ws_now, _) = state.active_scope();
    if ws_now != field("workspace_id") {
        return Err("proposal_workspace_mismatch".to_string());
    }
    let repo_id = field("repo_id");
    if state.memory_repo_id_for(&ws_now).ok().as_deref() != Some(repo_id.as_str()) {
        return Err("proposal_repo_mismatch".to_string());
    }
    let now = now_epoch_ms() as i64;
    let mut item_id: Option<String> = None;
    if approve {
        if state.estop.is_engaged() {
            return Err("estop_engaged".to_string());
        }
        trust_gate(state, &repo_id)?;
        veto_gate(state, &repo_id, &field("entity_key"))?;
        let id = format!("{ITEM_PREFIX}{write_id}");
        write_external_item(
            state,
            &repo_id,
            &id,
            &field("entity_key"),
            &field("body"),
            format!(
                "{MCP_SOURCE_PREFIX}approved:{}:{write_id}",
                field("requested_tier")
            ),
        )?;
        item_id = Some(id);
    }
    let updated = conn.execute(
        "UPDATE mcp_memory_proposals SET status = ?2, decided_at_ms = ?3, memory_item_id = ?4 WHERE write_id = ?1 AND status = 'pending'",
        params![write_id, if approve { "approved" } else { "rejected" }, now, item_id],
    );
    if !matches!(updated, Ok(1)) {
        if let Some(id) = &item_id {
            rollback_item(state, &repo_id, id);
        }
        return Err("proposal_already_decided".to_string());
    }
    Ok(
        json!({"write_id": write_id, "workspace_id": field("workspace_id"), "repo_id": repo_id, "status": if approve { "approved" } else { "rejected" }, "memory_item_id": item_id}),
    )
}

async fn decide_proposal(
    state: Arc<StudioAppState>,
    headers: HeaderMap,
    q: McpAuthQuery,
    body: ProposalDecisionBody,
    approve: bool,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return unauthorized();
    }
    let write_id = body.write_id.trim().to_string();
    if write_id.is_empty() {
        return fail(StatusCode::BAD_REQUEST, "proposal_not_found", json!({}));
    }
    if approve && state.estop.is_engaged() {
        return fail(StatusCode::CONFLICT, "estop_engaged", json!({}));
    }
    let st = Arc::clone(&state);
    let wid = write_id.clone();
    let out = tokio::task::spawn_blocking(move || decide_blocking(&st, &wid, approve))
        .await
        .map_err(|_| "memory_write_failed".to_string())
        .and_then(|r| r);
    match out {
        Ok(v) => {
            if approve {
                let ws = v["workspace_id"].as_str().unwrap_or_default().to_string();
                let _ = crate::memory_runtime::sync_mirror(&state, &ws);
                state.emit_push(
                    "memory_updated",
                    json!({"action": "mcp_approve", "item_id": v["memory_item_id"]}),
                );
            }
            state.emit_push_in_lane(OutboxLane::Audit, "mcp_memory_proposal_audit", v.clone());
            state.emit_push("mcp_memory_proposal_decided", v.clone());
            let mut body = v;
            body["ok"] = json!(true);
            Json(body).into_response()
        }
        Err(code) => fail(decide_status(&code), &code, json!({"write_id": write_id})),
    }
}
