use crate::studio_runtime::{now_epoch_ms, AuthQuery, StudioAppState};
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use rusqlite::types::ValueRef;
use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

// RATIONALE: attachments and visual evidence were never cleaned up. This only shows what they use and offers a manual, confirmed cleanup; nothing is ever deleted automatically.
pub const CLEANUP_CONFIRMATION: &str = "HUMAN_CONFIRMED_CLEANUP";
// RATIONALE: a desktop task still running has not written its evidence anywhere yet, and a page that died without reporting its draft may still come back; anything this recent is treated as in use.
pub const IN_USE_GRACE_MS: u64 = 24 * 60 * 60 * 1000;
// RATIONALE: open pages report the attachments in their drafts every 60s; a report older than this is from a page that is gone.
pub const DRAFT_REPORT_TTL_MS: u64 = 3 * 60 * 1000;
// RATIONALE: arena files are small text; anything larger cannot be checked cheaply, so it blocks cleanup instead of being skipped.
const MAX_SCANNED_FILE_BYTES: u64 = 16 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StorageKind {
    Attachments,
    VisualEvidence,
}

impl StorageKind {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "attachments" => Some(Self::Attachments),
            "visual_evidence" => Some(Self::VisualEvidence),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Attachments => "attachments",
            Self::VisualEvidence => "visual_evidence",
        }
    }

    pub fn dir_name(self) -> &'static str {
        match self {
            Self::Attachments => "attachments",
            Self::VisualEvidence => "visual-evidence",
        }
    }

    // Security invariant: only entries this server itself names can ever be deleted; anything else in the folder is reported and left alone.
    pub fn owns(self, name: &str) -> bool {
        match self {
            Self::Attachments => {
                name.len() == 36
                    && name.starts_with("att-")
                    && name[4..].chars().all(|c| c.is_ascii_hexdigit())
            }
            Self::VisualEvidence => {
                name.len() > 3
                    && name.len() <= 23
                    && name.starts_with("vt-")
                    && name[3..].chars().all(|c| c.is_ascii_digit())
            }
        }
    }

    // RATIONALE: the kernel's two event tables are an append-only stream and are never pruned. For attachments they do not mean "still in use" (deleting the thread removes the real reference). For desktop evidence the stream is the only record of the task, so it keeps counting until the user decides otherwise.
    fn ignores_table(self, db_file: &str, table: &str) -> bool {
        self == Self::Attachments
            && db_file == "kernel.sqlite"
            && matches!(table, "events" | "studio_events")
    }
}

pub fn extract_names(bytes: &[u8], out: &mut BTreeSet<String>) {
    let n = bytes.len();
    let mut i = 0;
    while i + 3 < n {
        if bytes[i] == b'a' && bytes[i + 1] == b't' && bytes[i + 2] == b't' && bytes[i + 3] == b'-'
        {
            let end = i + 4 + 32;
            if end <= n && bytes[i + 4..end].iter().all(u8::is_ascii_hexdigit) {
                out.insert(String::from_utf8_lossy(&bytes[i..end]).into_owned());
                i = end;
                continue;
            }
        } else if bytes[i] == b'v' && bytes[i + 1] == b't' && bytes[i + 2] == b'-' {
            let mut end = i + 3;
            while end < n && end - i < 23 && bytes[end].is_ascii_digit() {
                end += 1;
            }
            if end > i + 3 {
                out.insert(String::from_utf8_lossy(&bytes[i..end]).into_owned());
                i = end;
                continue;
            }
        }
        i += 1;
    }
}

// CONCURRENCY: reads one SQLite file through its own read-only connection, so the server's main store lock is never held while scanning.
pub fn scan_sqlite(
    path: &Path,
    kind: StorageKind,
    out: &mut BTreeSet<String>,
) -> Result<(), String> {
    let file = path
        .file_name()
        .map(|f| f.to_string_lossy().to_string())
        .unwrap_or_default();
    let why = |e: rusqlite::Error| format!("unreadable:{file}:{e}");
    let conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(why)?;
    let tables: Vec<String> = {
        let mut stmt = conn
            .prepare(
                "SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%'",
            )
            .map_err(why)?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0)).map_err(why)?;
        rows.collect::<Result<_, _>>().map_err(why)?
    };
    for table in tables {
        if kind.ignores_table(&file, &table) {
            continue;
        }
        let sql = format!("SELECT * FROM \"{}\"", table.replace('"', "\"\""));
        let mut stmt = conn.prepare(&sql).map_err(why)?;
        let width = stmt.column_count();
        let mut rows = stmt.query([]).map_err(why)?;
        while let Some(row) = rows.next().map_err(why)? {
            for col in 0..width {
                match row.get_ref(col).map_err(why)? {
                    ValueRef::Text(t) | ValueRef::Blob(t) => extract_names(t, out),
                    _ => {}
                }
            }
        }
    }
    Ok(())
}

// OS-INVARIANT: symlink_metadata never follows links; a link, pipe or socket inside a scanned folder is neither read nor followed.
fn scan_path(path: &Path, out: &mut BTreeSet<String>) -> Result<(), String> {
    let why = |e: std::io::Error| format!("unreadable:{}:{e}", path.display());
    let meta = fs::symlink_metadata(path).map_err(why)?;
    if meta.is_dir() {
        for entry in fs::read_dir(path).map_err(why)? {
            scan_path(&entry.map_err(why)?.path(), out)?;
        }
    } else if meta.is_file() {
        if meta.len() > MAX_SCANNED_FILE_BYTES {
            return Err(format!("too_large_to_check:{}", path.display()));
        }
        extract_names(&fs::read(path).map_err(why)?, out);
    }
    Ok(())
}

// RATIONALE: every place that can still point at a stored file: each *.sqlite in the data folder (kernel, memory, MCP gateway, review ledger, auto review and any added later) and the arena's run.json and receipts.
pub fn collect_references(data_dir: &Path, kind: StorageKind) -> Result<BTreeSet<String>, String> {
    let mut out = BTreeSet::new();
    let rd = fs::read_dir(data_dir).map_err(|e| format!("unreadable:data_dir:{e}"))?;
    let mut dbs = Vec::new();
    for entry in rd {
        let entry = entry.map_err(|e| format!("unreadable:data_dir:{e}"))?;
        let name = entry.file_name().to_string_lossy().to_string();
        if name.ends_with(".sqlite") {
            dbs.push(entry.path());
        }
    }
    dbs.sort();
    for db in dbs {
        scan_sqlite(&db, kind, &mut out)?;
    }
    scan_arena(&data_dir.join("arena"), &mut out)?;
    Ok(out)
}

// RATIONALE: while a run is going, arena/<id>/copies holds whole copies of the user's project. They are not records of Studio, can be huge, and are removed when the run ends.
fn scan_arena(root: &Path, out: &mut BTreeSet<String>) -> Result<(), String> {
    let why = |e: std::io::Error| format!("unreadable:arena:{e}");
    let runs = match fs::read_dir(root) {
        Ok(rd) => rd,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(why(e)),
    };
    for run in runs {
        let run = run.map_err(why)?;
        if !run.file_type().map_err(why)?.is_dir() {
            continue;
        }
        for entry in fs::read_dir(run.path()).map_err(why)? {
            let entry = entry.map_err(why)?;
            if entry.file_name() != "copies" {
                scan_path(&entry.path(), out)?;
            }
        }
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredEntry {
    pub name: String,
    pub bytes: u64,
    pub modified_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct KeptEntry {
    pub name: String,
    pub bytes: u64,
    pub reason: &'static str,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct CleanupPlan {
    pub deletable: Vec<String>,
    pub deletable_bytes: u64,
    pub kept: Vec<KeptEntry>,
    pub total_bytes: u64,
}

pub fn plan_cleanup(
    kind: StorageKind,
    entries: &[StoredEntry],
    referenced: &BTreeSet<String>,
    in_use: &BTreeSet<String>,
    now_ms: u64,
) -> CleanupPlan {
    let mut plan = CleanupPlan::default();
    for e in entries {
        plan.total_bytes += e.bytes;
        let reason = if !kind.owns(&e.name) {
            Some("not_ours")
        } else if in_use.contains(&e.name) {
            Some("in_draft")
        } else if referenced.contains(&e.name) {
            Some("referenced")
        } else if now_ms.saturating_sub(e.modified_ms) < IN_USE_GRACE_MS {
            Some("recent")
        } else {
            None
        };
        match reason {
            Some(reason) => plan.kept.push(KeptEntry {
                name: e.name.clone(),
                bytes: e.bytes,
                reason,
            }),
            None => {
                plan.deletable.push(e.name.clone());
                plan.deletable_bytes += e.bytes;
            }
        }
    }
    plan
}

// OS-INVARIANT: symlink_metadata never follows links, so a link inside the folder is counted as itself and never leads the walk outside the data directory.
fn measure(path: &Path) -> (u64, u64) {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return (0, 0);
    };
    let modified = meta
        .modified()
        .ok()
        .and_then(|m| m.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    if !meta.is_dir() {
        return (meta.len(), modified);
    }
    let (mut bytes, mut newest) = (0u64, modified);
    if let Ok(rd) = fs::read_dir(path) {
        for entry in rd.flatten() {
            let (b, m) = measure(&entry.path());
            bytes += b;
            newest = newest.max(m);
        }
    }
    (bytes, newest)
}

// Security invariant: if the storage folder itself is a link, read_dir would walk into wherever it points; such a folder is neither scanned nor cleaned.
pub fn storage_root(data_dir: &Path, kind: StorageKind) -> Result<Option<PathBuf>, String> {
    let root = data_dir.join(kind.dir_name());
    match fs::symlink_metadata(&root) {
        Ok(m) if m.file_type().is_symlink() => Err("storage_root_is_link".to_string()),
        Ok(m) if m.is_dir() => Ok(Some(root)),
        Ok(_) => Err("storage_root_not_a_folder".to_string()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("unreadable:{}:{e}", root.display())),
    }
}

pub fn scan(dir: &Path) -> Vec<StoredEntry> {
    let mut out = Vec::new();
    if let Ok(rd) = fs::read_dir(dir) {
        for entry in rd.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            let (bytes, modified_ms) = measure(&entry.path());
            out.push(StoredEntry {
                name,
                bytes,
                modified_ms,
            });
        }
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

// OS-INVARIANT: a symlinked entry is removed as a link, and remove_dir_all removes links inside a folder without following them, so nothing outside the data folder is ever deleted.
pub fn remove_entry(kind: StorageKind, dir: &Path, name: &str) -> std::io::Result<u64> {
    if !kind.owns(name) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "not_ours",
        ));
    }
    let path = dir.join(name);
    let (bytes, _) = measure(&path);
    let meta = fs::symlink_metadata(&path)?;
    if meta.is_dir() {
        fs::remove_dir_all(&path)?;
    } else {
        fs::remove_file(&path)?;
    }
    Ok(bytes)
}

type DraftReports = BTreeMap<(PathBuf, String), (BTreeSet<String>, u64)>;

fn draft_reports() -> &'static Mutex<DraftReports> {
    static REPORTS: OnceLock<Mutex<DraftReports>> = OnceLock::new();
    REPORTS.get_or_init(|| Mutex::new(BTreeMap::new()))
}

// CONCURRENCY: other open pages report their drafts here; a poisoned lock means "cannot tell", which blocks cleanup.
fn drafts_in_use(data_dir: &Path, now_ms: u64) -> Result<BTreeSet<String>, String> {
    let mut reports = draft_reports()
        .lock()
        .map_err(|_| "draft_reports_lock_poisoned".to_string())?;
    reports.retain(|_, (_, at)| now_ms.saturating_sub(*at) < DRAFT_REPORT_TTL_MS);
    Ok(reports
        .iter()
        .filter(|((dir, _), _)| dir == data_dir)
        .flat_map(|(_, (ids, _))| ids.iter().cloned())
        .collect())
}

fn plan_for(
    state: &StudioAppState,
    kind: StorageKind,
    request_in_use: &BTreeSet<String>,
) -> Result<(Option<PathBuf>, CleanupPlan), String> {
    let Some(root) = storage_root(&state.data_dir, kind)? else {
        return Ok((None, CleanupPlan::default()));
    };
    let entries = scan(&root);
    let mut referenced = collect_references(&state.data_dir, kind)?;
    // RATIONALE: saved checkpoints are already covered by the kernel.sqlite scan (workspace_checkpoints); this run also has checkpoints that could not be saved, so the in-memory ledger is searched too. A poisoned lock means "cannot tell", which blocks cleanup.
    let ledger = format!(
        "{:?}",
        *state
            .checkpoint_ledger
            .lock()
            .map_err(|_| "checkpoint_lock_poisoned".to_string())?
    );
    extract_names(ledger.as_bytes(), &mut referenced);
    let now = now_epoch_ms();
    let mut in_use = drafts_in_use(&state.data_dir, now)?;
    in_use.extend(request_in_use.iter().cloned());
    Ok((
        Some(root),
        plan_cleanup(kind, &entries, &referenced, &in_use, now),
    ))
}

fn fail(status: StatusCode, code: &str) -> Response {
    (status, Json(json!({"ok": false, "error": code}))).into_response()
}

fn view(kind: StorageKind, plan: &CleanupPlan) -> Value {
    let count = |r: &str| plan.kept.iter().filter(|k| k.reason == r).count();
    json!({
        "kind": kind.as_str(),
        "total_bytes": plan.total_bytes,
        "count": plan.deletable.len() + plan.kept.len(),
        "deletable": plan.deletable,
        "deletable_bytes": plan.deletable_bytes,
        "kept_referenced": count("referenced"),
        "kept_recent": count("recent"),
        "kept_in_draft": count("in_draft"),
        "kept_not_ours": count("not_ours"),
    })
}

pub fn routes() -> Router<Arc<StudioAppState>> {
    Router::new()
        .route("/api/storage/usage", get(api_storage_usage))
        .route("/api/storage/cleanup", post(api_storage_cleanup))
        .route("/api/storage/in-use", post(api_storage_in_use))
}

#[derive(Debug, Deserialize)]
pub struct UsageQuery {
    token: Option<String>,
    #[serde(default)]
    in_use: String,
}

fn ids(raw: impl IntoIterator<Item = String>) -> BTreeSet<String> {
    raw.into_iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

async fn api_storage_usage(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<UsageQuery>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return fail(StatusCode::UNAUTHORIZED, "unauthorized");
    }
    let st = Arc::clone(&state);
    let in_use = ids(q.in_use.split(',').map(str::to_string));
    let out = tokio::task::spawn_blocking(move || {
        let mut kinds = Vec::new();
        for kind in [StorageKind::Attachments, StorageKind::VisualEvidence] {
            match plan_for(&st, kind, &in_use) {
                Ok((_, plan)) => kinds.push(view(kind, &plan)),
                // RATIONALE: when any source cannot be read nobody can say what is still referenced, so the kind is shown as "cannot check" with nothing offered.
                Err(why) => kinds.push(json!({"kind": kind.as_str(), "error": why, "deletable": [], "deletable_bytes": 0})),
            }
        }
        kinds
    })
    .await;
    match out {
        Ok(kinds) => {
            Json(json!({"ok": true, "kinds": kinds, "grace_ms": IN_USE_GRACE_MS})).into_response()
        }
        Err(_) => fail(StatusCode::INTERNAL_SERVER_ERROR, "storage_scan_failed"),
    }
}

#[derive(Debug, Deserialize)]
pub struct InUseBody {
    client_id: String,
    #[serde(default)]
    attachment_ids: Vec<String>,
}

async fn api_storage_in_use(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    Json(body): Json<InUseBody>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return fail(StatusCode::UNAUTHORIZED, "unauthorized");
    }
    let client = body.client_id.chars().take(64).collect::<String>();
    if client.is_empty() {
        return fail(StatusCode::BAD_REQUEST, "client_id_required");
    }
    let set: BTreeSet<String> = ids(body.attachment_ids)
        .into_iter()
        .filter(|n| StorageKind::Attachments.owns(n))
        .take(256)
        .collect();
    let Ok(mut reports) = draft_reports().lock() else {
        return fail(
            StatusCode::INTERNAL_SERVER_ERROR,
            "draft_reports_lock_poisoned",
        );
    };
    let key = (state.data_dir.clone(), client);
    if set.is_empty() {
        reports.remove(&key);
    } else {
        reports.insert(key, (set, now_epoch_ms()));
    }
    Json(json!({"ok": true, "ttl_ms": DRAFT_REPORT_TTL_MS})).into_response()
}

#[derive(Debug, Deserialize)]
pub struct CleanupBody {
    kind: String,
    confirmation_token: String,
    // RATIONALE: only what the user was shown may go; anything new since the listing is left for the next look.
    names: Vec<String>,
    #[serde(default)]
    in_use: Vec<String>,
}

async fn api_storage_cleanup(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    Json(body): Json<CleanupBody>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return fail(StatusCode::UNAUTHORIZED, "unauthorized");
    }
    if state.estop.is_engaged() {
        return fail(StatusCode::CONFLICT, "estop_engaged");
    }
    if body.confirmation_token != CLEANUP_CONFIRMATION {
        return fail(StatusCode::PRECONDITION_REQUIRED, "confirmation_required");
    }
    let Some(kind) = StorageKind::parse(&body.kind) else {
        return fail(StatusCode::BAD_REQUEST, "unknown_storage_kind");
    };
    let st = Arc::clone(&state);
    let shown: BTreeSet<String> = body.names.into_iter().collect();
    let in_use = ids(body.in_use);
    let out = tokio::task::spawn_blocking(move || {
        // CONCURRENCY: the plan is rebuilt right here, so a file that became referenced, was put in a draft or was touched after the listing is kept.
        let (root, plan) = plan_for(&st, kind, &in_use)?;
        let Some(dir) = root else {
            return Ok((0, 0, 0, shown.len()));
        };
        let (mut removed, mut freed, mut failed) = (0usize, 0u64, 0usize);
        for name in plan.deletable.iter().filter(|n| shown.contains(*n)) {
            match remove_entry(kind, &dir, name) {
                Ok(bytes) => {
                    removed += 1;
                    freed += bytes;
                }
                Err(_) => failed += 1,
            }
        }
        let skipped = shown.len().saturating_sub(removed + failed);
        Ok::<_, String>((removed, freed, failed, skipped))
    })
    .await
    .map_err(|e| e.to_string())
    .and_then(|r| r);
    match out {
        Ok((removed, freed, failed, skipped)) => Json(json!({
            "ok": failed == 0, "kind": kind.as_str(), "removed": removed,
            "freed_bytes": freed, "failed": failed, "kept_since_listed": skipped
        }))
        .into_response(),
        // Security invariant: anything that could not be checked deletes nothing.
        Err(why) => (
            StatusCode::CONFLICT,
            Json(json!({"ok": false, "error": "cannot_verify_references", "detail": why})),
        )
            .into_response(),
    }
}
