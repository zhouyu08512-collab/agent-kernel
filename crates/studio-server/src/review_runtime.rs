use crate::studio_runtime::{
    check_turn, execute_provider_streaming, now_epoch_ms, StudioAppState, TurnCheck,
    TurnObservation,
};
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use rusqlite::{params, Connection, OptionalExtension};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};
use studio_glacier::kernel_store::OutboxLane;
use studio_seams::ReviewFinding;
use studio_workbench::safe_git;
use studio_workbench::structured_review::{
    assert_monotonic_convergence, check_deleted_exports, lock_verdict, normalize_vendor,
    parse_reviewer_output, vendor_of_model, vendor_of_provider, verify_findings_against_sources,
    ReviewVerdict,
};

const DEFAULT_MAX_TOTAL_BYTES: usize = 6_000_000;
const DEFAULT_MAX_BATCH_BYTES: usize = 200_000;
const MAX_BATCHES: usize = 64;
const BASE_REF_UNRESOLVED: &str = "base_ref_unresolved";
const SOURCE_EXTENSIONS: [&str; 41] = [
    "rs", "ts", "tsx", "js", "jsx", "mjs", "cjs", "py", "sh", "bash", "zsh", "toml", "json",
    "yaml", "yml", "md", "txt", "css", "html", "c", "h", "cc", "cpp", "hpp", "go", "java", "kt",
    "swift", "sql", "lock", "m", "mm", "vue", "svelte", "scss", "rb", "php", "cs", "scala", "lua",
    "proto",
];

fn looks_like_source(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    if matches!(
        name,
        "Makefile" | "Dockerfile" | ".gitignore" | ".gitattributes"
    ) {
        return true;
    }
    name.rsplit_once('.')
        .is_some_and(|(_, ext)| SOURCE_EXTENSIONS.contains(&ext.to_ascii_lowercase().as_str()))
}
const HIDDEN_FROM_REVIEWER: [&str; 2] = ["docs/traces/", ".studio/memory-pages"];

#[derive(Debug, Deserialize)]
pub struct ReviewAuthQuery {
    token: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct CrossVendorReviewBody {
    author_vendor: String,
    provider: String,
    model_id: String,
    #[serde(default)]
    account_slot: Option<String>,
    #[serde(default)]
    effort: Option<String>,
    #[serde(default)]
    base_ref: Option<String>,
    #[serde(default)]
    approved_removals: Vec<String>,
    #[serde(default)]
    max_total_bytes: Option<usize>,
    #[serde(default)]
    max_batch_bytes: Option<usize>,
    #[serde(default)]
    allow_same_vendor_advisory: bool,
}

impl CrossVendorReviewBody {
    pub(crate) fn auto(
        author_vendor: &str,
        provider: &str,
        model_id: &str,
        account_slot: Option<String>,
    ) -> Self {
        Self {
            author_vendor: author_vendor.to_string(),
            provider: provider.to_string(),
            model_id: model_id.to_string(),
            account_slot,
            effort: Some("medium".to_string()),
            base_ref: None,
            approved_removals: Vec::new(),
            max_total_bytes: None,
            max_batch_bytes: None,
            allow_same_vendor_advisory: false,
        }
    }
}

// RATIONALE: the automatic trigger reuses the exact manual flow (vendor check, batches, +-2 line disk check, convergence, deleted exports, append-only ledger) instead of a second copy.
// Security invariant: the project is the one the change was made in; the person may have switched to another project while the review was waiting, and that project must never be sent out instead.
pub(crate) async fn run_review_for_auto(
    state: Arc<StudioAppState>,
    ws_id: String,
    body: CrossVendorReviewBody,
) -> Response {
    match tokio::spawn(run_cross_vendor_review(state, ws_id, body)).await {
        Ok(resp) => resp,
        Err(e) => fail(
            StatusCode::INTERNAL_SERVER_ERROR,
            "reviewer_task_failed",
            json!({"detail": e.to_string()}),
        ),
    }
}

fn fail(status: StatusCode, error: &str, extra: Value) -> Response {
    let mut body = json!({"ok": false, "error": error});
    if let (Some(obj), Value::Object(more)) = (body.as_object_mut(), extra) {
        obj.extend(more);
    }
    (status, Json(body)).into_response()
}

pub struct ReviewLedger {
    conn: Connection,
}

impl std::fmt::Debug for ReviewLedger {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ReviewLedger").finish_non_exhaustive()
    }
}

impl ReviewLedger {
    pub fn open(path: &Path) -> Result<Self, rusqlite::Error> {
        let conn = Connection::open(path)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "FULL")?;
        // Security invariant: the ledger is append-only; triggers refuse every UPDATE and DELETE.
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS review_runs (
                run_id TEXT PRIMARY KEY,
                workspace_id TEXT NOT NULL,
                head_sha TEXT NOT NULL,
                author_vendor TEXT NOT NULL,
                reviewer_vendor TEXT NOT NULL,
                provider TEXT NOT NULL,
                model_id TEXT NOT NULL,
                verdict TEXT NOT NULL,
                score REAL NOT NULL,
                accepted_json TEXT NOT NULL,
                dropped_json TEXT NOT NULL,
                gates_json TEXT NOT NULL,
                created_at_ms INTEGER NOT NULL
            );
            CREATE TRIGGER IF NOT EXISTS review_runs_no_update BEFORE UPDATE ON review_runs
            BEGIN SELECT RAISE(ABORT, 'review_ledger_append_only'); END;
            CREATE TRIGGER IF NOT EXISTS review_runs_no_delete BEFORE DELETE ON review_runs
            BEGIN SELECT RAISE(ABORT, 'review_ledger_append_only'); END;",
        )?;
        Ok(Self { conn })
    }

    fn last_run(
        &self,
        workspace_id: &str,
    ) -> Result<Option<(String, Vec<ReviewFinding>)>, rusqlite::Error> {
        self.conn
            .query_row(
                "SELECT head_sha, accepted_json FROM review_runs WHERE workspace_id = ?1
                 ORDER BY created_at_ms DESC, rowid DESC LIMIT 1",
                params![workspace_id],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
            )
            .optional()
            .and_then(|o| match o {
                None => Ok(None),
                Some((sha, raw)) => serde_json::from_str::<Vec<ReviewFinding>>(&raw)
                    .map(|findings| Some((sha, findings)))
                    .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e))),
            })
    }

    fn head_ever_failed(
        &self,
        workspace_id: &str,
        head_sha: &str,
    ) -> Result<bool, rusqlite::Error> {
        self.conn
            .prepare("SELECT 1 FROM review_runs WHERE workspace_id = ?1 AND head_sha = ?2 AND verdict = 'fail'")?
            .exists(params![workspace_id, head_sha])
    }

    #[allow(clippy::too_many_arguments)]
    fn append(
        &self,
        run_id: &str,
        workspace_id: &str,
        head_sha: &str,
        author_vendor: &str,
        reviewer_vendor: &str,
        provider: &str,
        model_id: &str,
        verdict: ReviewVerdict,
        score: f64,
        accepted: &Value,
        dropped: &Value,
        gates: &Value,
    ) -> Result<(), rusqlite::Error> {
        self.conn.execute(
            "INSERT INTO review_runs (run_id, workspace_id, head_sha, author_vendor, reviewer_vendor, provider,
             model_id, verdict, score, accepted_json, dropped_json, gates_json, created_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
            params![
                run_id,
                workspace_id,
                head_sha,
                author_vendor,
                reviewer_vendor,
                provider,
                model_id,
                if verdict == ReviewVerdict::Pass { "pass" } else { "fail" },
                score,
                accepted.to_string(),
                dropped.to_string(),
                gates.to_string(),
                now_epoch_ms() as i64
            ],
        )?;
        Ok(())
    }

    pub fn list(&self, workspace_id: &str) -> Result<Vec<Value>, rusqlite::Error> {
        let mut stmt = self.conn.prepare(
            "SELECT run_id, head_sha, author_vendor, reviewer_vendor, model_id, verdict, score,
                    accepted_json, dropped_json, gates_json, created_at_ms
             FROM review_runs WHERE workspace_id = ?1 ORDER BY created_at_ms DESC, rowid DESC LIMIT 50",
        )?;
        let rows = stmt
            .query_map(params![workspace_id], |r| {
                Ok(json!({
                    "run_id": r.get::<_, String>(0)?,
                    "head_sha": r.get::<_, String>(1)?,
                    "author_vendor": r.get::<_, String>(2)?,
                    "reviewer_vendor": r.get::<_, String>(3)?,
                    "model_id": r.get::<_, String>(4)?,
                    "verdict": r.get::<_, String>(5)?,
                    "score": r.get::<_, f64>(6)?,
                    "accepted": serde_json::from_str::<Value>(&r.get::<_, String>(7)?).unwrap_or(Value::Null),
                    "dropped_hallucinations": serde_json::from_str::<Value>(&r.get::<_, String>(8)?).unwrap_or(Value::Null),
                    "gates": serde_json::from_str::<Value>(&r.get::<_, String>(9)?).unwrap_or(Value::Null),
                    "created_at_ms": r.get::<_, i64>(10)?
                }))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }
}

fn ledger_for(
    state: &StudioAppState,
) -> Result<&'static Mutex<BTreeMap<String, ReviewLedger>>, String> {
    static LEDGERS: OnceLock<Mutex<BTreeMap<String, ReviewLedger>>> = OnceLock::new();
    let map = LEDGERS.get_or_init(|| Mutex::new(BTreeMap::new()));
    let key = state.data_dir.display().to_string();
    let mut guard = map
        .lock()
        .map_err(|_| "review_ledger_lock_poisoned".to_string())?;
    if let std::collections::btree_map::Entry::Vacant(slot) = guard.entry(key) {
        let ledger = ReviewLedger::open(&state.data_dir.join("review_ledger.sqlite"))
            .map_err(|e| format!("review_ledger_open:{e}"))?;
        slot.insert(ledger);
    }
    drop(guard);
    Ok(map)
}

fn git_text(root: &Path, args: &[&str]) -> Option<String> {
    let out = safe_git::git(root, args).output().ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).to_string())
}

enum Blob {
    Text(String),
    Binary,
}

struct TreeEntry {
    kind: String,
    oid: String,
    path: String,
}

// RATIONALE: blobs are requested by object id, so a path containing a newline cannot shift the cat-file stream.
fn tree_entries(root: &Path, rev: &str) -> Option<Vec<TreeEntry>> {
    let raw = git_text(root, &["ls-tree", "-r", "-z", "--full-tree", rev])?;
    let mut out = Vec::new();
    for rec in raw.split('\0').filter(|s| !s.is_empty()) {
        let (meta, path) = rec.split_once('\t')?;
        let mut parts = meta.split(' ');
        let (_mode, kind, oid) = (parts.next()?, parts.next()?, parts.next()?);
        out.push(TreeEntry {
            kind: kind.to_string(),
            oid: oid.to_string(),
            path: path.to_string(),
        });
    }
    Some(out)
}

fn read_blobs(root: &Path, oids: &[String]) -> Result<BTreeMap<String, Blob>, String> {
    let mut out = BTreeMap::new();
    if oids.is_empty() {
        return Ok(out);
    }
    let request: String = oids.iter().map(|o| format!("{o}\n")).collect();
    let raw = safe_git::git(root, &["cat-file", "--batch"])
        .output_for(request.as_bytes())
        .map_err(|e| format!("git_cat_file:{e}"))?
        .stdout;
    let mut pos = 0;
    for oid in oids {
        let Some(nl) = raw[pos..].iter().position(|b| *b == b'\n') else {
            break;
        };
        let header = String::from_utf8_lossy(&raw[pos..pos + nl]).to_string();
        pos += nl + 1;
        let parts: Vec<&str> = header.split(' ').collect();
        if parts.len() == 3 && parts[0] == oid && parts[1] == "blob" {
            let size: usize = parts[2].parse().map_err(|_| "git_cat_file_bad_size")?;
            if pos + size > raw.len() {
                break;
            }
            let body = &raw[pos..pos + size];
            pos += size + 1;
            let blob = if body.contains(&0) {
                Blob::Binary
            } else {
                Blob::Text(String::from_utf8_lossy(body).into_owned())
            };
            out.insert(oid.clone(), blob);
        }
    }
    Ok(out)
}

struct Chunk {
    path: String,
    start_line: usize,
    text: String,
}

// RATIONALE: large files are split on line boundaries and every chunk keeps its real line numbers, so nothing is skipped for size.
fn build_batches(sources: &BTreeMap<String, String>, max_batch: usize) -> Vec<Vec<Chunk>> {
    let mut chunks = Vec::new();
    for (path, text) in sources {
        let mut cur = String::new();
        let mut start = 1;
        let mut line_no = 0;
        for line in text.split_inclusive('\n') {
            line_no += 1;
            if !cur.is_empty() && cur.len() + line.len() > max_batch {
                chunks.push(Chunk {
                    path: path.clone(),
                    start_line: start,
                    text: std::mem::take(&mut cur),
                });
                start = line_no;
            }
            cur.push_str(line);
        }
        if !cur.is_empty() || text.is_empty() {
            chunks.push(Chunk {
                path: path.clone(),
                start_line: start,
                text: cur,
            });
        }
    }
    let mut batches: Vec<Vec<Chunk>> = Vec::new();
    let mut size = 0;
    for c in chunks {
        if batches.is_empty() || (size > 0 && size + c.text.len() > max_batch) {
            batches.push(Vec::new());
            size = 0;
        }
        size += c.text.len();
        if let Some(last) = batches.last_mut() {
            last.push(c);
        }
    }
    batches
}

struct ReviewDir(std::path::PathBuf);

impl Drop for ReviewDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

// Security invariant: the reviewer process is launched in a scratch directory that holds only the reviewed files, with no .git, traces or memory pages.
fn materialize_review_dir(sources: &BTreeMap<String, String>) -> Result<ReviewDir, String> {
    let dir = std::env::temp_dir().join(format!(
        "sn-review-{}-{}",
        std::process::id(),
        now_epoch_ms()
    ));
    let guard = ReviewDir(dir.clone());
    std::fs::create_dir_all(&dir).map_err(|e| format!("review_dir:{e}"))?;
    for (path, text) in sources {
        let rel = Path::new(path);
        if rel.is_absolute()
            || rel
                .components()
                .any(|c| !matches!(c, std::path::Component::Normal(_)))
        {
            return Err(format!("review_dir_bad_path:{path}"));
        }
        let target = dir.join(rel);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("review_dir:{e}"))?;
        }
        std::fs::write(&target, text).map_err(|e| format!("review_dir:{e}"))?;
    }
    Ok(guard)
}

fn hidden(path: &str) -> bool {
    HIDDEN_FROM_REVIEWER.iter().any(|p| path.starts_with(p))
}

fn build_prompt(head_sha: &str, batch: usize, batches: usize, chunks: &[Chunk]) -> String {
    let mut out = format!(
        "你是独立的代码审查者，正在对提交 {head_sha} 的完整代码做盲审（第 {batch}/{batches} 批）。你看不到作者的自评、提交说明或开发留痕。\n\
         这一轮只读：不要修改任何文件，不要运行会改动工作区的命令。\n\
         只报告你能在下面原文中逐字指出的缺陷。每条必须引用出问题的那一行原文（quote），并给出文件路径（file）和行号（line）。\n\
         严重度只能是 blocker、major、minor、nit 之一。\n\
         最后只输出一个 JSON 数组，不要输出其他内容，格式：\n\
         [{{\"file\":\"src/lib.rs\",\"line\":12,\"quote\":\"let x = y.unwrap();\",\"severity\":\"major\",\"message\":\"…\"}}]\n\
         没有发现问题时输出 []。\n\n"
    );
    for c in chunks {
        let count = c.text.lines().count().max(1);
        out.push_str(&format!(
            "===== FILE {} (lines {}-{}) =====\n",
            c.path,
            c.start_line,
            c.start_line + count - 1
        ));
        for (i, line) in c.text.lines().enumerate() {
            out.push_str(&format!("{:>5} | {line}\n", c.start_line + i));
        }
    }
    out
}

pub async fn api_review_run_cross_vendor(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<ReviewAuthQuery>,
    Json(body): Json<CrossVendorReviewBody>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        )
            .into_response();
    }
    // CONCURRENCY: a review takes minutes and is already paid for, so it finishes and reaches the ledger even if the page is closed. While it runs, automatic reviews stand aside.
    let manual = crate::auto_review::manual_started();
    let (ws_id, _) = state.active_scope();
    let joined = tokio::spawn(run_cross_vendor_review(state, ws_id, body)).await;
    drop(manual);
    match joined {
        Ok(resp) => resp,
        Err(e) => fail(
            StatusCode::INTERNAL_SERVER_ERROR,
            "reviewer_task_failed",
            json!({"detail": e.to_string()}),
        ),
    }
}

async fn run_cross_vendor_review(
    state: Arc<StudioAppState>,
    ws_id: String,
    body: CrossVendorReviewBody,
) -> Response {
    if state.estop.is_engaged() {
        return fail(StatusCode::CONFLICT, "estop_engaged", json!({}));
    }
    let Some(author_vendor) = normalize_vendor(&body.author_vendor) else {
        return fail(
            StatusCode::BAD_REQUEST,
            "unknown_author_vendor",
            json!({"author_vendor": body.author_vendor}),
        );
    };
    let ready = match check_turn(
        &state,
        &TurnCheck {
            ws_id: &ws_id,
            thr_id: "cross-vendor-review",
            text: "",
            provider: body.provider.trim(),
            model_id: body.model_id.trim(),
            account_slot: body.account_slot.as_deref(),
            effort: Some(body.effort.as_deref().unwrap_or("medium")),
            unattended: false,
            root_task_id: None,
            est_units: 1,
            attachment_ids: &[],
            target_bots: &[],
        },
    ) {
        Ok(ready) => ready,
        Err(resp) => return resp,
    };
    // Security invariant: the vendor comes from the account that will really run, so a mislabelled provider cannot pass a same-vendor review.
    let provider = ready.provider;
    if vendor_of_provider(&provider).is_none() {
        return fail(
            StatusCode::BAD_REQUEST,
            "reviewer_provider_not_official",
            json!({"provider": provider}),
        );
    }
    let Some(reviewer_vendor) = vendor_of_model(&provider, body.model_id.trim()) else {
        return fail(
            StatusCode::BAD_REQUEST,
            "reviewer_model_vendor_unknown",
            json!({"provider": provider, "model_id": body.model_id.trim()}),
        );
    };
    let same_vendor_advisory = reviewer_vendor == author_vendor;
    if same_vendor_advisory && !body.allow_same_vendor_advisory {
        state.emit_push_in_lane(
            OutboxLane::Audit,
            "review_run_completed",
            json!({"workspace_id": ws_id, "ok": false, "error_code": "same_vendor_review_not_heterogeneous"}),
        );
        return fail(
            StatusCode::CONFLICT,
            "same_vendor_review_not_heterogeneous",
            json!({"author_vendor": author_vendor, "reviewer_vendor": reviewer_vendor}),
        );
    }
    let effort = ready.effort;
    let resolved_slot = ready.resolved_slot;
    let ws_root = match state.workspace_root_for(&ws_id) {
        Ok(r) => r,
        Err(e) => {
            return fail(
                StatusCode::CONFLICT,
                "active_workspace_unavailable",
                json!({"detail": e}),
            )
        }
    };
    let Some(head_sha) = git_text(&ws_root, &["rev-parse", "HEAD"]).map(|s| s.trim().to_string())
    else {
        return fail(StatusCode::CONFLICT, "no_head_commit", json!({}));
    };

    let collected = {
        let root = ws_root.clone();
        let head = head_sha.clone();
        let base = body.base_ref.clone();
        tokio::task::spawn_blocking(move || collect_review_inputs(&root, &head, base.as_deref()))
            .await
            .map_err(|e| e.to_string())
            .and_then(|r| r)
    };
    let inputs = match collected {
        Ok(v) => v,
        Err(e) if e.starts_with(BASE_REF_UNRESOLVED) => {
            return fail(
                StatusCode::BAD_REQUEST,
                BASE_REF_UNRESOLVED,
                json!({"base_ref": body.base_ref}),
            )
        }
        Err(e) => {
            return fail(
                StatusCode::INTERNAL_SERVER_ERROR,
                "head_snapshot_failed",
                json!({"detail": e}),
            )
        }
    };
    let max_total = body.max_total_bytes.unwrap_or(DEFAULT_MAX_TOTAL_BYTES);
    let total: usize = inputs.sources.values().map(String::len).sum();
    if total > max_total {
        return fail(
            StatusCode::PAYLOAD_TOO_LARGE,
            "head_too_large_for_full_review",
            json!({"total_bytes": total, "max_total_bytes": max_total, "files": inputs.sources.len()}),
        );
    }

    let approved: BTreeSet<String> = body.approved_removals.iter().cloned().collect();
    let mut deleted_exports = Vec::new();
    for (path, old) in &inputs.base_rust {
        let new = inputs
            .head_rust
            .get(path)
            .map(String::as_str)
            .unwrap_or_default();
        if let Err(
            studio_workbench::structured_review::ReviewGateError::DeletedExportWithoutAllowlist(
                syms,
            ),
        ) = check_deleted_exports(old, new, &approved)
        {
            deleted_exports.extend(syms.into_iter().map(|s| format!("{path}::{s}")));
        }
    }

    let max_batch = body
        .max_batch_bytes
        .unwrap_or(DEFAULT_MAX_BATCH_BYTES)
        .max(1024);
    let batches = build_batches(&inputs.sources, max_batch);
    if batches.len() > MAX_BATCHES {
        return fail(
            StatusCode::PAYLOAD_TOO_LARGE,
            "too_many_review_batches",
            json!({"batches": batches.len(), "max_batches": MAX_BATCHES}),
        );
    }
    let review_dir = match materialize_review_dir(&inputs.sources) {
        Ok(d) => d,
        Err(e) => {
            return fail(
                StatusCode::INTERNAL_SERVER_ERROR,
                "review_dir_failed",
                json!({"detail": e}),
            )
        }
    };
    let prompts: Vec<String> = batches
        .iter()
        .enumerate()
        .map(|(i, b)| build_prompt(&head_sha, i + 1, batches.len(), b))
        .collect();
    let batch_count = prompts.len();
    let call_state = Arc::clone(&state);
    let call_ws = ws_id.clone();
    let call_dir = review_dir.0.clone();
    let model_id = body.model_id.trim().to_string();
    let (provider_c, model_c) = (provider.clone(), model_id.clone());
    let replies = tokio::task::spawn_blocking(move || {
        let mut out = Vec::new();
        for prompt in &prompts {
            let mut on_activity = |_: &studio_gateway::activity_timeline::ActivityStep| {};
            // Security invariant: blind review is always ReadOnly; no write baseline or approval path is created.
            let mut writes = crate::turn_access::TurnWriteSession::begin(
                &call_state,
                (&call_ws, "cross-vendor-review"),
                "cross-vendor-reviewer",
                "cross-vendor-review",
                std::path::PathBuf::new(),
                studio_gateway::live_adapters::TurnAccess::ReadOnly,
                Arc::new(std::sync::atomic::AtomicBool::new(false)),
            );
            // Security invariant: the reviewer runs in an isolated session and never resumes the author's conversation.
            let mut observation = TurnObservation {
                isolated_session: true,
                context_usage: None,
                on_activity: &mut on_activity,
                writes: &mut writes,
                cwd_override: Some((call_dir.clone(), "blind-review".to_string())),
                images: Vec::new(),
                on_model_call: &|| {},
                stop: Arc::default(),
            };
            let mut sink = |_: &str| {};
            let (text, _confirmed, label, receipt) = execute_provider_streaming(
                &call_state,
                &call_ws,
                prompt,
                &provider_c,
                &model_c,
                effort,
                resolved_slot.as_ref(),
                &mut sink,
                &mut observation,
            );
            let stop = receipt.is_none();
            out.push((text, label, receipt));
            if stop {
                break;
            }
        }
        out
    })
    .await;
    drop(review_dir);
    let replies = match replies {
        Ok(v) => v,
        Err(e) => {
            return fail(
                StatusCode::INTERNAL_SERVER_ERROR,
                "reviewer_task_failed",
                json!({"detail": e.to_string()}),
            )
        }
    };
    let mut receipts = Vec::new();
    let mut seen = BTreeSet::new();
    let mut parsed = studio_workbench::structured_review::ParsedReview::default();
    for (i, (text, label, receipt)) in replies.into_iter().enumerate() {
        let Some(receipt) = receipt else {
            // RATIONALE: a batch the model could not answer (context overflow, outage) means part of HEAD went unreviewed, so no verdict is issued.
            return fail(
                StatusCode::BAD_GATEWAY,
                "reviewer_unavailable",
                json!({"batch": i + 1, "batches": batch_count, "detail": text.chars().take(500).collect::<String>(), "label": label}),
            );
        };
        receipts.push(receipt);
        let p = parse_reviewer_output(&text, reviewer_vendor);
        parsed.malformed += p.malformed;
        parsed.parse_failed |= p.parse_failed;
        for mut f in p.findings {
            let identity = (
                f.file_path.clone(),
                f.line_number,
                f.quoted_source_line.clone(),
                format!("{:?}", f.severity),
            );
            if !seen.insert(identity) {
                continue;
            }
            f.finding_id = format!("b{}-{}", i + 1, f.finding_id);
            parsed.findings.push(f);
        }
    }
    let (accepted, dropped) = verify_findings_against_sources(&inputs.sources, &parsed.findings);
    let mut gate_failures = Vec::new();
    if parsed.parse_failed {
        gate_failures.push("reviewer_output_unparseable".to_string());
    }
    if parsed.malformed > 0 {
        gate_failures.push("reviewer_output_malformed".to_string());
    }
    if !inputs.not_reviewed.is_empty() {
        gate_failures.push("files_not_reviewed".to_string());
    }
    if !deleted_exports.is_empty() {
        gate_failures.push("deleted_exports_without_allowlist".to_string());
    }
    let ledgers = match ledger_for(&state) {
        Ok(l) => l,
        Err(e) => {
            return fail(
                StatusCode::INTERNAL_SERVER_ERROR,
                "review_ledger_unavailable",
                json!({"detail": e}),
            )
        }
    };
    let Ok(guard) = ledgers.lock() else {
        return fail(
            StatusCode::INTERNAL_SERVER_ERROR,
            "review_ledger_lock_poisoned",
            json!({}),
        );
    };
    let Some(ledger) = guard.get(&state.data_dir.display().to_string()) else {
        return fail(
            StatusCode::INTERNAL_SERVER_ERROR,
            "review_ledger_missing",
            json!({}),
        );
    };
    let previous = match ledger.last_run(&ws_id) {
        Ok(p) => p,
        Err(e) => {
            return fail(
                StatusCode::INTERNAL_SERVER_ERROR,
                "review_ledger_read_failed",
                json!({"detail": e.to_string()}),
            )
        }
    };
    let mut monotonic = json!({"ok": true, "previous_run": previous.is_some()});
    if let Some((_, prev_findings)) = &previous {
        if let Err(
            studio_workbench::structured_review::ReviewGateError::NonMonotonicConvergence {
                prev_blockers,
                curr_blockers,
            },
        ) = assert_monotonic_convergence(prev_findings, &accepted)
        {
            gate_failures.push("non_monotonic_convergence".to_string());
            monotonic = json!({"ok": false, "prev_blocking": prev_blockers, "curr_blocking": curr_blockers});
        }
    }
    match ledger.head_ever_failed(&ws_id, &head_sha) {
        Ok(true) => gate_failures.push("head_previously_failed".to_string()),
        Ok(false) => {}
        Err(e) => {
            return fail(
                StatusCode::INTERNAL_SERVER_ERROR,
                "review_ledger_read_failed",
                json!({"detail": e.to_string()}),
            )
        }
    }
    let locked = lock_verdict(&accepted, &gate_failures);
    let run_id = format!(
        "rv-{}-{}",
        now_epoch_ms(),
        &head_sha[..head_sha.len().min(8)]
    );
    let gates = json!({
        "monotonic_convergence": monotonic,
        "deleted_exports": {"ok": deleted_exports.is_empty(), "checked": inputs.base_ref.is_some(), "reason": if inputs.base_ref.is_none() { Some("no_parent_commit") } else { None }, "symbols": deleted_exports, "base_ref": inputs.base_ref},
        "parse": {"ok": !parsed.parse_failed, "malformed": parsed.malformed},
        "reasons": locked.reasons,
        "binary_files": inputs.binary,
        "files_not_reviewed": inputs.not_reviewed,
        "batches": batch_count,
        "same_vendor_advisory": same_vendor_advisory
    });
    let accepted_json = serde_json::to_value(&accepted).unwrap_or(Value::Null);
    let dropped_json = json!(dropped);
    if let Err(e) = ledger.append(
        &run_id,
        &ws_id,
        &head_sha,
        author_vendor,
        reviewer_vendor,
        &provider,
        &model_id,
        locked.verdict,
        locked.score,
        &accepted_json,
        &dropped_json,
        &gates,
    ) {
        return fail(
            StatusCode::INTERNAL_SERVER_ERROR,
            "review_ledger_write_failed",
            json!({"detail": e.to_string()}),
        );
    }
    drop(guard);
    state.emit_push_in_lane(
        OutboxLane::Audit,
        "review_run_completed",
        json!({
            "workspace_id": ws_id,
            "run_id": run_id,
            "head_sha": head_sha,
            "verdict": locked.verdict,
            "accepted_count": accepted.len(),
            "dropped_count": dropped.len(),
            "reviewer_vendor": reviewer_vendor,
            "same_vendor_advisory": same_vendor_advisory
        }),
    );
    Json(json!({
        "ok": true,
        "run_id": run_id,
        "head_sha": head_sha,
        "mode": if same_vendor_advisory { "single_vendor_advisory" } else { "cross_vendor_full_head" },
        "author_vendor": author_vendor,
        "reviewer_vendor": reviewer_vendor,
        "same_vendor_advisory": same_vendor_advisory,
        "verdict": locked.verdict,
        "score": locked.score,
        "blockers": locked.blockers,
        "accepted": accepted,
        "dropped_hallucinations": dropped,
        "gates": gates,
        "files_reviewed": inputs.sources.len(),
        "model_receipts": receipts
    }))
    .into_response()
}

struct ReviewInputs {
    sources: BTreeMap<String, String>,
    head_rust: BTreeMap<String, String>,
    base_rust: BTreeMap<String, String>,
    base_ref: Option<String>,
    binary: Vec<String>,
    not_reviewed: Vec<Value>,
}

fn collect_review_inputs(
    root: &Path,
    head: &str,
    base_ref: Option<&str>,
) -> Result<ReviewInputs, String> {
    let entries = tree_entries(root, head).ok_or("git_ls_tree_failed")?;
    let oids: Vec<String> = entries
        .iter()
        .filter(|e| e.kind == "blob" && !hidden(&e.path))
        .map(|e| e.oid.clone())
        .collect();
    let blobs = read_blobs(root, &oids)?;
    let mut sources = BTreeMap::new();
    let mut binary = Vec::new();
    let mut not_reviewed = Vec::new();
    for e in entries {
        if hidden(&e.path) {
            continue;
        }
        if e.kind != "blob" {
            binary.push(format!("{} ({})", e.path, e.kind));
            continue;
        }
        match blobs.get(&e.oid) {
            Some(Blob::Text(t)) => {
                sources.insert(e.path, t.clone());
            }
            Some(Blob::Binary) if looks_like_source(&e.path) => {
                // Security invariant: a NUL byte inside a source file must not hide it from review; it counts as not reviewed.
                not_reviewed.push(json!({"path": e.path, "reason": "nul_byte_in_source_file"}));
            }
            Some(Blob::Binary) => binary.push(e.path),
            None => not_reviewed.push(json!({"path": e.path, "reason": "blob_unreadable"})),
        }
    }
    let explicit_base = base_ref.is_some();
    let base = base_ref.unwrap_or("HEAD~1").trim().to_string();
    let base_resolved = git_text(
        root,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("{base}^{{commit}}"),
        ],
    )
    .map(|s| s.trim().to_string())
    .filter(|s| !s.is_empty());
    if explicit_base && base_resolved.is_none() {
        return Err(format!("{BASE_REF_UNRESOLVED}:{base}"));
    }
    let head_rust: BTreeMap<String, String> = sources
        .iter()
        .filter(|(p, _)| p.ends_with(".rs"))
        .map(|(p, t)| (p.clone(), t.clone()))
        .collect();
    let mut base_rust = BTreeMap::new();
    if let Some(b) = &base_resolved {
        let old: Vec<TreeEntry> = tree_entries(root, b)
            .ok_or("git_ls_tree_base_failed")?
            .into_iter()
            .filter(|e| e.kind == "blob" && e.path.ends_with(".rs"))
            .collect();
        let old_oids: Vec<String> = old.iter().map(|e| e.oid.clone()).collect();
        let old_blobs = read_blobs(root, &old_oids)?;
        for e in old {
            if let Some(Blob::Text(t)) = old_blobs.get(&e.oid) {
                if head_rust.get(&e.path) != Some(t) {
                    base_rust.insert(e.path, t.clone());
                }
            }
        }
    }
    Ok(ReviewInputs {
        sources,
        head_rust,
        base_rust,
        base_ref: base_resolved,
        binary,
        not_reviewed,
    })
}

pub async fn api_review_ledger(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<ReviewAuthQuery>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        )
            .into_response();
    }
    let (ws_id, _) = state.active_scope();
    let ledgers = match ledger_for(&state) {
        Ok(l) => l,
        Err(e) => {
            return fail(
                StatusCode::INTERNAL_SERVER_ERROR,
                "review_ledger_unavailable",
                json!({"detail": e}),
            )
        }
    };
    let listed = ledgers
        .lock()
        .map_err(|_| "review_ledger_lock_poisoned".to_string())
        .and_then(|g| {
            g.get(&state.data_dir.display().to_string())
                .ok_or_else(|| "review_ledger_missing".to_string())
                .and_then(|l| l.list(&ws_id).map_err(|e| e.to_string()))
        });
    let runs = match listed {
        Ok(r) => r,
        Err(e) => {
            return fail(
                StatusCode::INTERNAL_SERVER_ERROR,
                "review_ledger_read_failed",
                json!({"detail": e}),
            )
        }
    };
    Json(json!({"ok": true, "workspace_id": ws_id, "runs": runs})).into_response()
}
