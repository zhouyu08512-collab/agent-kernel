// RATIONALE: F06-04 asks for a cross-vendor blind review after large or security-sensitive changes. This module only decides whether one is due and records why; the review itself is the existing review_runtime flow, so the ledger, the +-2 line disk check and the convergence and deleted-export gates are shared, not copied.
use crate::review_runtime::{self, CrossVendorReviewBody};
use crate::studio_runtime::{now_epoch_ms, StudioAppState};
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use studio_glacier::kernel_store::OutboxLane;
use studio_workbench::safe_git;
use studio_workbench::structured_review::{vendor_of_model, vendor_of_provider};

pub const PROD_LINE_THRESHOLD: u64 = 100;

// Security invariant: a path is security-sensitive when one of its words (split on separators and camelCase) is one of these; whole words only, so author.rs, tokenizer or design-tokens.css do not match.
const SECURITY_WORDS: [&str; 30] = [
    "auth",
    "oauth",
    "authn",
    "authz",
    "authentication",
    "authorization",
    "token",
    "credential",
    "credentials",
    "secret",
    "secrets",
    "keychain",
    "sandbox",
    "seatbelt",
    "estop",
    "emergency",
    "approval",
    "approvals",
    "permission",
    "permissions",
    "egress",
    "firewall",
    "proxy",
    "codesign",
    "notarize",
    "notarization",
    "entitlements",
    "signing",
    "packaging",
    "signature",
];

// Security invariant: adjacent word pairs that name a security boundary even though each word alone is ordinary.
const SECURITY_PAIRS: [(&str, &str); 3] =
    [("turn", "access"), ("e", "stop"), ("network", "policy")];

static RUNNING: AtomicBool = AtomicBool::new(false);
static MANUAL: AtomicUsize = AtomicUsize::new(0);

// RATIONALE: read-only for the quit check: an automatic or a manual review is under way.
pub(crate) fn review_running() -> bool {
    RUNNING.load(Ordering::SeqCst) || MANUAL.load(Ordering::SeqCst) > 0
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileStat {
    pub path: String,
    pub added: u64,
    pub removed: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Assessment {
    pub prod_lines: u64,
    pub ignored_lines: u64,
    pub security_paths: Vec<String>,
    pub due: bool,
}

fn lower(path: &str) -> String {
    path.replace('\\', "/").to_ascii_lowercase()
}

pub fn is_excluded(path: &str) -> bool {
    let p = lower(path);
    let name = p.rsplit('/').next().unwrap_or(&p);
    let lock = name.ends_with(".lock")
        || matches!(
            name,
            "package-lock.json"
                | "pnpm-lock.yaml"
                | "yarn.lock"
                | "cargo.lock"
                | "go.sum"
                | "bun.lockb"
        );
    let doc = p.starts_with("docs/")
        || p.contains("/docs/")
        || [".md", ".markdown", ".txt", ".rst", ".adoc"]
            .iter()
            .any(|ext| name.ends_with(ext));
    let test = p.starts_with("tests/")
        || p.contains("/tests/")
        || p.contains("/__tests__/")
        || p.contains("/fixtures/")
        || name.contains(".test.")
        || name.contains(".spec.")
        || name.ends_with("_test.rs")
        || name.ends_with("_tests.rs")
        || name.ends_with("_test.go")
        || name.starts_with("test_");
    lock || doc || test
}

pub fn path_words(path: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut cur = String::new();
    let mut prev_lower = false;
    for ch in path.chars() {
        if ch.is_alphanumeric() {
            if ch.is_uppercase() && prev_lower && !cur.is_empty() {
                words.push(std::mem::take(&mut cur));
            }
            prev_lower = ch.is_lowercase() || ch.is_ascii_digit();
            cur.extend(ch.to_lowercase());
        } else {
            if !cur.is_empty() {
                words.push(std::mem::take(&mut cur));
            }
            prev_lower = false;
        }
    }
    if !cur.is_empty() {
        words.push(cur);
    }
    words
}

// RATIONALE: docs, lock files and tests never count as security paths even when their names mention auth; they cost review quota without touching the boundary.
pub fn is_security_path(path: &str) -> bool {
    if is_excluded(path) {
        return false;
    }
    let words = path_words(path);
    words.iter().any(|w| SECURITY_WORDS.contains(&w.as_str()))
        || words.windows(2).any(|pair| {
            SECURITY_PAIRS
                .iter()
                .any(|(x, y)| pair[0] == *x && pair[1] == *y)
        })
}

// RATIONALE: the threshold is a pure function so the rule in the spec (over 100 production lines, or any security path; tests, docs and lock files do not count) is tested without git or a model.
pub fn assess(files: &[FileStat]) -> Assessment {
    let mut prod = 0u64;
    let mut ignored = 0u64;
    let mut security = Vec::new();
    for f in files {
        let lines = f.added.saturating_add(f.removed);
        if is_security_path(&f.path) {
            security.push(f.path.clone());
        }
        if is_excluded(&f.path) {
            ignored = ignored.saturating_add(lines);
        } else {
            prod = prod.saturating_add(lines);
        }
    }
    let due = prod > PROD_LINE_THRESHOLD || !security.is_empty();
    Assessment {
        prod_lines: prod,
        ignored_lines: ignored,
        security_paths: security,
        due,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Gate {
    Disabled,
    EstopEngaged,
    ShuttingDown,
    PlanMode,
    TurnFailed,
    NoChange,
    SameDiff,
    BelowThreshold,
    Uncommitted,
    NoReviewer,
    SameVendor,
    UnknownVendor,
    ManualRunning,
    AlreadyRunning,
    Start,
}

impl Gate {
    pub fn code(self) -> &'static str {
        match self {
            Gate::Disabled => "auto_off",
            Gate::EstopEngaged => "estop_engaged",
            Gate::ShuttingDown => "shutting_down",
            Gate::PlanMode => "plan_mode",
            Gate::TurnFailed => "turn_failed",
            Gate::NoChange => "no_change",
            Gate::SameDiff => "same_diff",
            Gate::BelowThreshold => "below_threshold",
            Gate::Uncommitted => "uncommitted_changes",
            Gate::NoReviewer => "no_other_vendor",
            Gate::SameVendor => "no_other_vendor",
            Gate::UnknownVendor => "vendor_unknown",
            Gate::ManualRunning => "manual_review_running",
            Gate::AlreadyRunning => "auto_review_running",
            Gate::Start => "started",
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct GateInput<'a> {
    pub enabled: bool,
    pub estop: bool,
    pub shutting_down: bool,
    pub plan_mode: bool,
    pub turn_ok: bool,
    pub changed: bool,
    pub digest: &'a str,
    pub last_digest: Option<&'a str>,
    pub due: bool,
    pub uncommitted: bool,
    pub author_vendor: Option<&'a str>,
    pub reviewer_vendor: Option<&'a str>,
    pub vendor_unknown: bool,
    pub manual_running: bool,
    pub auto_running: bool,
}

// RATIONALE: quiet outcomes come first (same diff, nothing written, below threshold) so ordinary turns leave no trace; then hard stops (estop, shutdown, plan, failed turn); then whether the switch is on and a review can run now. Disabled comes after the threshold so the panel can offer a one-click review.
pub fn decide(i: &GateInput<'_>) -> Gate {
    if i.last_digest == Some(i.digest) {
        return Gate::SameDiff;
    }
    if !i.changed {
        return Gate::NoChange;
    }
    if !i.due {
        return Gate::BelowThreshold;
    }
    if i.estop {
        return Gate::EstopEngaged;
    }
    if i.shutting_down {
        return Gate::ShuttingDown;
    }
    if i.plan_mode {
        return Gate::PlanMode;
    }
    if !i.turn_ok {
        return Gate::TurnFailed;
    }
    if !i.enabled {
        return Gate::Disabled;
    }
    if i.uncommitted {
        return Gate::Uncommitted;
    }
    if i.vendor_unknown {
        return Gate::UnknownVendor;
    }
    let (Some(author), Some(reviewer)) = (i.author_vendor, i.reviewer_vendor) else {
        return Gate::NoReviewer;
    };
    if author == reviewer {
        return Gate::SameVendor;
    }
    if i.manual_running {
        return Gate::ManualRunning;
    }
    if i.auto_running {
        return Gate::AlreadyRunning;
    }
    Gate::Start
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct AutoReviewPrefs {
    pub enabled: bool,
    pub provider: String,
    pub model_id: String,
    #[serde(default)]
    pub account_slot: String,
}

pub struct AutoReviewStore {
    conn: Connection,
}

impl std::fmt::Debug for AutoReviewStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AutoReviewStore").finish_non_exhaustive()
    }
}

impl AutoReviewStore {
    pub fn open(path: &Path) -> Result<Self, rusqlite::Error> {
        let conn = Connection::open(path)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        // Security invariant: the event log is append-only like the review ledger; only the single prefs row may change.
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS auto_review_prefs (
                id INTEGER PRIMARY KEY CHECK (id = 1),
                prefs_json TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS auto_review_events (
                event_id INTEGER PRIMARY KEY AUTOINCREMENT,
                workspace_id TEXT NOT NULL,
                thread_id TEXT NOT NULL,
                digest TEXT NOT NULL,
                head_sha TEXT NOT NULL,
                outcome TEXT NOT NULL,
                detail_json TEXT NOT NULL,
                created_at_ms INTEGER NOT NULL
            );
            CREATE TRIGGER IF NOT EXISTS auto_review_events_no_update BEFORE UPDATE ON auto_review_events
            BEGIN SELECT RAISE(ABORT, 'auto_review_events_append_only'); END;
            CREATE TRIGGER IF NOT EXISTS auto_review_events_no_delete BEFORE DELETE ON auto_review_events
            BEGIN SELECT RAISE(ABORT, 'auto_review_events_append_only'); END;
            CREATE TABLE IF NOT EXISTS auto_review_waits (
                workspace_id TEXT PRIMARY KEY,
                thread_id TEXT NOT NULL,
                provider TEXT NOT NULL,
                model_id TEXT NOT NULL,
                base TEXT,
                since_ms INTEGER NOT NULL
            );",
        )?;
        // CRASH-RECOVERY: a review that was running when the app stopped never reports back; it is closed as an error so the panel does not wait forever and the person can retry.
        conn.execute(
            "INSERT INTO auto_review_events (workspace_id, thread_id, digest, head_sha, outcome, detail_json, created_at_ms)
             SELECT workspace_id, thread_id, digest, head_sha, 'error', json_set(detail_json, '$.error', 'interrupted'), ?1
             FROM auto_review_events s WHERE s.outcome = 'started' AND NOT EXISTS (
                SELECT 1 FROM auto_review_events e WHERE e.event_id > s.event_id AND e.workspace_id = s.workspace_id
                AND e.digest = s.digest AND e.outcome IN ('passed', 'failed', 'error'))",
            params![now_epoch_ms() as i64],
        )?;
        Ok(Self { conn })
    }

    pub fn prefs(&self) -> Result<AutoReviewPrefs, rusqlite::Error> {
        let raw: Option<String> = self
            .conn
            .query_row(
                "SELECT prefs_json FROM auto_review_prefs WHERE id = 1",
                [],
                |r| r.get(0),
            )
            .optional()?;
        Ok(raw
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default())
    }

    pub fn set_prefs(&self, prefs: &AutoReviewPrefs) -> Result<(), rusqlite::Error> {
        let raw = serde_json::to_string(prefs).unwrap_or_else(|_| "{}".to_string());
        self.conn.execute(
            "INSERT INTO auto_review_prefs (id, prefs_json) VALUES (1, ?1)
             ON CONFLICT(id) DO UPDATE SET prefs_json = excluded.prefs_json",
            params![raw],
        )?;
        Ok(())
    }

    // RATIONALE: "the same diff is reviewed once" looks at what happened to this digest after it was sent: running, passed or failed blocks a repeat; an error (quota, outage) lets the user retry by hand.
    pub fn digest_state(
        &self,
        workspace_id: &str,
        digest: &str,
    ) -> Result<Option<String>, rusqlite::Error> {
        self.conn
            .query_row(
                "SELECT outcome FROM auto_review_events WHERE workspace_id = ?1 AND digest = ?2
                 AND outcome IN ('started', 'passed', 'failed', 'error') ORDER BY event_id DESC LIMIT 1",
                params![workspace_id, digest],
                |r| r.get(0),
            )
            .optional()
    }

    pub fn append(
        &self,
        workspace_id: &str,
        thread_id: &str,
        digest: &str,
        head_sha: &str,
        outcome: &str,
        detail: &Value,
    ) -> Result<i64, rusqlite::Error> {
        self.conn.execute(
            "INSERT INTO auto_review_events (workspace_id, thread_id, digest, head_sha, outcome, detail_json, created_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                workspace_id,
                thread_id,
                digest,
                head_sha,
                outcome,
                detail.to_string(),
                now_epoch_ms() as i64
            ],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    pub(crate) fn save_wait(&self, wait: &Waiting) -> Result<(), rusqlite::Error> {
        self.conn.execute(
            "INSERT INTO auto_review_waits (workspace_id, thread_id, provider, model_id, base, since_ms) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(workspace_id) DO UPDATE SET thread_id = excluded.thread_id, provider = excluded.provider,
             model_id = excluded.model_id, base = excluded.base, since_ms = excluded.since_ms",
            params![
                wait.facts.ws_id,
                wait.facts.thr_id,
                wait.facts.provider,
                wait.facts.model_id,
                wait.facts.base,
                wait.since_ms as i64
            ],
        )?;
        Ok(())
    }

    pub(crate) fn drop_wait(&self, workspace_id: &str) -> Result<(), rusqlite::Error> {
        self.conn.execute(
            "DELETE FROM auto_review_waits WHERE workspace_id = ?1",
            params![workspace_id],
        )?;
        Ok(())
    }

    // RATIONALE: only a finished, writing turn outside plan mode ever gets as far as waiting for a commit, so those three facts are not stored.
    pub(crate) fn waits(&self) -> Result<Vec<Waiting>, rusqlite::Error> {
        let mut stmt = self.conn.prepare(
            "SELECT workspace_id, thread_id, provider, model_id, base, since_ms FROM auto_review_waits",
        )?;
        let rows = stmt
            .query_map([], |r| {
                Ok(Waiting {
                    facts: TurnFacts {
                        ws_id: r.get(0)?,
                        thr_id: r.get(1)?,
                        provider: r.get(2)?,
                        model_id: r.get(3)?,
                        plan_mode: false,
                        turn_ok: true,
                        wrote: true,
                        base: r.get(4)?,
                    },
                    since_ms: r.get::<_, i64>(5)?.max(0) as u64,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn recent(&self, workspace_id: &str, limit: usize) -> Result<Vec<Value>, rusqlite::Error> {
        let mut stmt = self.conn.prepare(
            "SELECT event_id, thread_id, digest, head_sha, outcome, detail_json, created_at_ms
             FROM auto_review_events WHERE workspace_id = ?1 ORDER BY event_id DESC LIMIT ?2",
        )?;
        let rows = stmt
            .query_map(params![workspace_id, limit as i64], |r| {
                Ok(json!({
                    "event_id": r.get::<_, i64>(0)?,
                    "thread_id": r.get::<_, String>(1)?,
                    "digest": r.get::<_, String>(2)?,
                    "head_sha": r.get::<_, String>(3)?,
                    "outcome": r.get::<_, String>(4)?,
                    "detail": serde_json::from_str::<Value>(&r.get::<_, String>(5)?).unwrap_or(Value::Null),
                    "created_at_ms": r.get::<_, i64>(6)?
                }))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }
}

fn store_for(
    state: &StudioAppState,
) -> Result<std::sync::MutexGuard<'static, Vec<(String, AutoReviewStore)>>, String> {
    static STORES: OnceLock<Mutex<Vec<(String, AutoReviewStore)>>> = OnceLock::new();
    let map = STORES.get_or_init(|| Mutex::new(Vec::new()));
    let key = state.data_dir.display().to_string();
    let mut guard = map
        .lock()
        .map_err(|_| "auto_review_lock_poisoned".to_string())?;
    if !guard.iter().any(|(k, _)| *k == key) {
        let store = AutoReviewStore::open(&state.data_dir.join("auto_review.sqlite"))
            .map_err(|e| format!("auto_review_open:{e}"))?;
        guard.push((key, store));
    }
    Ok(guard)
}

fn with_store<T>(
    state: &StudioAppState,
    f: impl FnOnce(&AutoReviewStore) -> Result<T, rusqlite::Error>,
) -> Result<T, String> {
    let guard = store_for(state)?;
    let key = state.data_dir.display().to_string();
    let store = guard
        .iter()
        .find(|(k, _)| *k == key)
        .map(|(_, s)| s)
        .ok_or_else(|| "auto_review_store_missing".to_string())?;
    f(store).map_err(|e| e.to_string())
}

fn git(root: &Path, args: &[&str]) -> Option<String> {
    let out = safe_git::git(root, args).output().ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).to_string())
}

fn hash_object_args(root: &Path, args: &[&str], bytes: &[u8]) -> Option<String> {
    let out = safe_git::git(root, args).output_for(bytes).ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}

// RATIONALE: -z output keeps every path verbatim (spaces, quotes, Chinese) instead of C-quoting it.
pub fn parse_numstat_z(raw: &str) -> Vec<FileStat> {
    raw.split('\0')
        .filter_map(|rec| {
            let mut parts = rec.trim_start_matches('\n').splitn(3, '\t');
            let added = parts.next()?;
            let removed = parts.next()?;
            let path = parts.next()?;
            if path.is_empty() {
                return None;
            }
            // RATIONALE: binary files report "-"; they carry no line count but their path can still be security-sensitive.
            Some(FileStat {
                path: path.to_string(),
                added: added.parse().unwrap_or(0),
                removed: removed.parse().unwrap_or(0),
            })
        })
        .collect()
}

pub fn untracked_z(status: &str) -> Vec<String> {
    status
        .split('\0')
        .filter_map(|rec| rec.strip_prefix("?? "))
        .map(str::to_string)
        .collect()
}

#[derive(Debug)]
pub struct Snapshot {
    pub head_sha: String,
    pub digest: String,
    pub files: Vec<FileStat>,
    pub uncommitted: bool,
}

// RATIONALE: the measured range is everything since the last commit this topic had reviewed, plus uncommitted work. Without one, uncommitted work is measured from HEAD, so an older commit nobody asked about cannot trigger a review, and a clean tree from the parent of HEAD; the digest covers the full content so an identical tree is never reviewed twice.
pub fn snapshot(root: &Path, base: Option<&str>) -> Option<Snapshot> {
    let head_sha = git(root, &["rev-parse", "HEAD"])?.trim().to_string();
    let status = git(
        root,
        &["status", "--porcelain", "-z", "--untracked-files=all"],
    )
    .unwrap_or_default();
    let uncommitted = !status.trim_matches('\0').trim().is_empty();
    // RATIONALE: on a repository's first commit there is no HEAD^, so the comparison starts from the empty tree; diffing against HEAD would only show uncommitted work.
    let base = base
        .filter(|b| git(root, &["merge-base", "--is-ancestor", b, "HEAD"]).is_some())
        .map(str::to_string)
        .or_else(|| uncommitted.then(|| head_sha.clone()))
        .or_else(|| {
            git(root, &["rev-parse", "--verify", "-q", "HEAD^"]).map(|s| s.trim().to_string())
        })
        .or_else(|| hash_object_args(root, &["hash-object", "-t", "tree", "--stdin"], b""))?;
    let mut files = parse_numstat_z(&git(
        root,
        &["diff", "--numstat", "-z", "--no-renames", &base],
    )?);
    for path in untracked_z(&status) {
        let lines = std::fs::read_to_string(root.join(&path))
            .map(|s| s.lines().count() as u64)
            .unwrap_or(0);
        files.push(FileStat {
            path,
            added: lines,
            removed: 0,
        });
    }
    let tree = git(root, &["rev-parse", "HEAD^{tree}"]).unwrap_or_default();
    let patch = git(root, &["diff", "--binary", "HEAD"]).unwrap_or_default();
    let digest = hash_object_args(
        root,
        &["hash-object", "--stdin"],
        format!("{tree}\n{status}\n{patch}").as_bytes(),
    )?;
    Some(Snapshot {
        head_sha,
        digest,
        files,
        uncommitted,
    })
}

pub fn is_clean(root: &Path) -> bool {
    git(
        root,
        &["status", "--porcelain", "-z", "--untracked-files=all"],
    )
    .is_some_and(|s| s.trim_matches('\0').trim().is_empty())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TurnFacts {
    pub ws_id: String,
    pub thr_id: String,
    pub provider: String,
    pub model_id: String,
    pub plan_mode: bool,
    pub turn_ok: bool,
    pub wrote: bool,
    pub base: Option<String>,
}

pub(crate) fn manual_started() -> ManualGuard {
    MANUAL.fetch_add(1, Ordering::SeqCst);
    ManualGuard
}

pub(crate) struct ManualGuard;

impl Drop for ManualGuard {
    fn drop(&mut self) {
        MANUAL.fetch_sub(1, Ordering::SeqCst);
    }
}

struct RunningGuard;

impl Drop for RunningGuard {
    fn drop(&mut self) {
        RUNNING.store(false, Ordering::SeqCst);
    }
}

fn emit(state: &StudioAppState, ws_id: &str, thr_id: &str, outcome: &str, detail: &Value) {
    state.emit_push_in_lane(
        OutboxLane::Audit,
        "auto_review_status",
        json!({"workspace_id": ws_id, "thread_id": thr_id, "outcome": outcome, "detail": detail}),
    );
}

pub const WAIT_POLL: std::time::Duration = std::time::Duration::from_secs(15);
pub const WAIT_MAX: std::time::Duration = std::time::Duration::from_secs(2 * 60 * 60);

// RATIONALE: the start is wall-clock time because the wait is stored and must keep counting while the app is closed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Waiting {
    pub facts: TurnFacts,
    pub since_ms: u64,
}

fn wait_is_over(since_ms: u64, now_ms: u64) -> bool {
    now_ms.saturating_sub(since_ms) > WAIT_MAX.as_millis() as u64
}

fn waiting() -> &'static Mutex<std::collections::BTreeMap<String, Waiting>> {
    static WAITING: OnceLock<Mutex<std::collections::BTreeMap<String, Waiting>>> = OnceLock::new();
    WAITING.get_or_init(|| Mutex::new(std::collections::BTreeMap::new()))
}

pub(crate) fn is_waiting(ws_id: &str) -> bool {
    waiting()
        .lock()
        .map(|w| w.contains_key(ws_id))
        .unwrap_or(false)
}

// CONCURRENCY: called after a turn has been stored and announced; all git work and the review itself run on a background task so the turn reply is never delayed.
pub(crate) fn after_turn(state: &Arc<StudioAppState>, facts: TurnFacts) {
    if !facts.wrote {
        return;
    }
    let state = Arc::clone(state);
    tokio::spawn(attempt(state, facts, None));
}

// CRASH-RECOVERY: a wait that was open when the app stopped goes on from its original start. The usual gates run again before anything is sent, so a commit made while the app was closed is reviewed once and an expired wait only says so.
pub(crate) fn resume_waits(state: &Arc<StudioAppState>) {
    for wait in with_store(state, AutoReviewStore::waits).unwrap_or_default() {
        let ws_id = wait.facts.ws_id.clone();
        let spawn = waiting()
            .lock()
            .is_ok_and(|mut w| w.insert(ws_id.clone(), wait).is_none());
        if spawn {
            tokio::spawn(watch(Arc::clone(state), ws_id));
        }
    }
}

async fn attempt(state: Arc<StudioAppState>, facts: TurnFacts, since_ms: Option<u64>) {
    let s = Arc::clone(&state);
    let f = facts.clone();
    let ready = tokio::task::spawn_blocking(move || prepare(&s, &f, false)).await;
    if since_ms.is_some() && !matches!(ready, Ok(Err(Gate::Uncommitted))) {
        forget_saved_wait(&state, &facts.ws_id);
    }
    match ready {
        Ok(Ok(job)) => run(state, job).await,
        Ok(Err(Gate::Uncommitted)) => {
            // RATIONALE: the work may be committed in several steps, so the range starts where the wait began, not at the parent of the last commit.
            let mut facts = facts;
            if facts.base.is_none() {
                facts.base = state
                    .workspace_root_for(&facts.ws_id)
                    .ok()
                    .and_then(|root| git(&root, &["rev-parse", "HEAD"]))
                    .map(|s| s.trim().to_string());
            }
            let (ws_id, thr_id) = (facts.ws_id.clone(), facts.thr_id.clone());
            start_wait(&state, facts, since_ms.unwrap_or_else(now_epoch_ms));
            // CONCURRENCY: the first notice went out before the wait existed, so a page that read the state in between would still offer the manual button.
            emit(
                &state,
                &ws_id,
                &thr_id,
                Gate::Uncommitted.code(),
                &json!({"waiting": true}),
            );
        }
        _ => {}
    }
}

// CONCURRENCY: one wait per workspace; a newer turn replaces the waiting facts and keeps the same watcher task, so polling never multiplies.
fn start_wait(state: &Arc<StudioAppState>, mut facts: TurnFacts, since_ms: u64) {
    let ws_id = facts.ws_id.clone();
    let spawn = match waiting().lock() {
        Ok(mut w) => {
            if let Some(earlier) = w.get(&ws_id).and_then(|old| old.facts.base.clone()) {
                facts.base = Some(earlier);
            }
            let wait = Waiting { facts, since_ms };
            let _ = with_store(state, |s| s.save_wait(&wait));
            w.insert(ws_id.clone(), wait).is_none()
        }
        Err(_) => false,
    };
    if spawn {
        tokio::spawn(watch(Arc::clone(state), ws_id));
    }
}

// CONCURRENCY: the stored row changes only while the waiting map is locked, so a newer wait for the same workspace is never erased.
fn forget_saved_wait(state: &StudioAppState, ws_id: &str) {
    if let Ok(w) = waiting().lock() {
        if !w.contains_key(ws_id) {
            let _ = with_store(state, |s| s.drop_wait(ws_id));
        }
    }
}

fn stop_wait(state: &StudioAppState, ws_id: &str, outcome: Option<&str>) {
    let gone = waiting().lock().ok().and_then(|mut w| w.remove(ws_id));
    forget_saved_wait(state, ws_id);
    if let (Some(gone), Some(outcome)) = (gone, outcome) {
        let detail =
            json!({"author_provider": gone.facts.provider, "author_model": gone.facts.model_id});
        let _ = with_store(state, |s| {
            s.append(ws_id, &gone.facts.thr_id, "", "", outcome, &detail)
        });
        emit(state, ws_id, &gone.facts.thr_id, outcome, &detail);
    }
}

// RATIONALE: models usually leave edits uncommitted, so a blocked review waits for the user's commit: every WAIT_POLL it checks for a clean tree, then runs every gate again (switch, estop, same diff, manual priority...). It gives up after WAIT_MAX, when the switch is turned off, or when the app shuts down.
async fn watch(state: Arc<StudioAppState>, ws_id: String) {
    loop {
        tokio::time::sleep(WAIT_POLL).await;
        if state.shutting_down.load(Ordering::SeqCst) {
            // CRASH-RECOVERY: the stored row stays, so the next start picks the wait up again.
            if let Ok(mut w) = waiting().lock() {
                w.remove(&ws_id);
            }
            return;
        }
        let enabled = with_store(&state, |s| s.prefs())
            .map(|p| p.enabled)
            .unwrap_or(false);
        let since_ms = match waiting().lock() {
            Ok(w) => match w.get(&ws_id) {
                Some(entry) => entry.since_ms,
                None => return,
            },
            Err(_) => return,
        };
        if !enabled {
            stop_wait(&state, &ws_id, Some("wait_stopped"));
            return;
        }
        if wait_is_over(since_ms, now_epoch_ms()) {
            stop_wait(&state, &ws_id, Some("wait_expired"));
            return;
        }
        let Ok(root) = state.workspace_root_for(&ws_id) else {
            stop_wait(&state, &ws_id, None);
            return;
        };
        let clean = tokio::task::spawn_blocking(move || is_clean(&root))
            .await
            .unwrap_or(false);
        if !clean {
            continue;
        }
        let Some(entry) = waiting().lock().ok().and_then(|mut w| w.remove(&ws_id)) else {
            return;
        };
        Box::pin(attempt(
            Arc::clone(&state),
            entry.facts,
            Some(entry.since_ms),
        ))
        .await;
        return;
    }
}

struct Job {
    ws_id: String,
    thr_id: String,
    digest: String,
    head_sha: String,
    detail: Value,
    author_vendor: &'static str,
    prefs: AutoReviewPrefs,
    _running: RunningGuard,
}

// RATIONALE: `force` is the panel's "review now" button; it stands in for the switch and allows a retry after an errored run, every other gate still applies. The Err value is the reason shown to the user.
fn prepare(state: &Arc<StudioAppState>, facts: &TurnFacts, force: bool) -> Result<Job, Gate> {
    let prefs = with_store(state, |s| s.prefs()).unwrap_or_default();
    let root = state
        .workspace_root_for(&facts.ws_id)
        .map_err(|_| Gate::NoChange)?;
    let base = with_store(state, |s| {
        s.conn
            .query_row(
                "SELECT head_sha FROM auto_review_events WHERE workspace_id = ?1 AND thread_id = ?2
                 AND outcome IN ('passed', 'failed') ORDER BY event_id DESC LIMIT 1",
                params![facts.ws_id, facts.thr_id],
                |r| r.get::<_, String>(0),
            )
            .optional()
    })
    .ok()
    .flatten()
    .or_else(|| facts.base.clone());
    let snap = snapshot(&root, base.as_deref()).ok_or(Gate::NoChange)?;
    let assessment = assess(&snap.files);
    let digest_state = with_store(state, |s| s.digest_state(&facts.ws_id, &snap.digest))
        .ok()
        .flatten();
    let reviewed = match digest_state.as_deref() {
        None => false,
        Some("error") => !force,
        Some(_) => true,
    };
    let author_vendor = vendor_of_model(&facts.provider, &facts.model_id);
    let reviewer_vendor = (!prefs.provider.trim().is_empty() && !prefs.model_id.trim().is_empty())
        .then(|| vendor_of_model(prefs.provider.trim(), prefs.model_id.trim()))
        .flatten();
    // RATIONALE: only an official channel whose model name gives no vendor is "unknown"; no channel, or a custom one, keeps its own message.
    let unclear = |provider: &str, vendor: Option<&str>| {
        vendor.is_none() && vendor_of_provider(provider).is_some()
    };
    let vendor_unknown = unclear(&facts.provider, author_vendor)
        || (!prefs.model_id.trim().is_empty() && unclear(prefs.provider.trim(), reviewer_vendor));
    let auto_running = RUNNING.swap(true, Ordering::SeqCst);
    let guard_owned = !auto_running;
    let gate = decide(&GateInput {
        enabled: prefs.enabled || force,
        estop: state.estop.is_engaged(),
        shutting_down: state.shutting_down.load(Ordering::SeqCst),
        plan_mode: facts.plan_mode,
        turn_ok: facts.turn_ok,
        changed: facts.wrote && !snap.files.is_empty(),
        digest: &snap.digest,
        last_digest: reviewed.then_some(snap.digest.as_str()),
        due: assessment.due,
        uncommitted: snap.uncommitted,
        author_vendor,
        reviewer_vendor,
        vendor_unknown,
        manual_running: MANUAL.load(Ordering::SeqCst) > 0,
        auto_running,
    });
    if gate != Gate::Start && guard_owned {
        RUNNING.store(false, Ordering::SeqCst);
    }
    // RATIONALE: quiet outcomes (no change, same diff, below threshold) are not worth a panel line; everything that blocked a due review is recorded with its reason.
    if matches!(gate, Gate::NoChange | Gate::SameDiff | Gate::BelowThreshold) {
        return Err(gate);
    }
    let detail = json!({
        "prod_lines": assessment.prod_lines,
        "ignored_lines": assessment.ignored_lines,
        "security_paths": assessment.security_paths,
        "threshold": PROD_LINE_THRESHOLD,
        "author_vendor": author_vendor,
        "reviewer_vendor": reviewer_vendor,
        "reviewer_provider": prefs.provider,
        "author_provider": facts.provider,
        "author_model": facts.model_id,
        "waiting": gate == Gate::Uncommitted && prefs.enabled && !force,
    });
    let _ = with_store(state, |s| {
        s.append(
            &facts.ws_id,
            &facts.thr_id,
            &snap.digest,
            &snap.head_sha,
            gate.code(),
            &detail,
        )
    });
    emit(state, &facts.ws_id, &facts.thr_id, gate.code(), &detail);
    if gate != Gate::Start {
        return Err(gate);
    }
    Ok(Job {
        ws_id: facts.ws_id.clone(),
        thr_id: facts.thr_id.clone(),
        digest: snap.digest,
        head_sha: snap.head_sha,
        detail,
        author_vendor: author_vendor.ok_or(Gate::NoReviewer)?,
        prefs,
        _running: RunningGuard,
    })
}

async fn run(state: Arc<StudioAppState>, job: Job) {
    let body = CrossVendorReviewBody::auto(
        job.author_vendor,
        job.prefs.provider.trim(),
        job.prefs.model_id.trim(),
        (!job.prefs.account_slot.trim().is_empty())
            .then(|| job.prefs.account_slot.trim().to_string()),
    );
    // Security invariant: the automatic run is the same read-only blind review as the manual one; it never approves, edits or starts another turn, whatever the verdict.
    let resp =
        review_runtime::run_review_for_auto(Arc::clone(&state), job.ws_id.clone(), body).await;
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), 4 * 1024 * 1024)
        .await
        .unwrap_or_default();
    let reply: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    let (outcome, result) = if status.is_success() && reply["ok"] == true {
        let blockers = reply["blockers"].as_array().map(Vec::len).unwrap_or(0);
        (
            if reply["verdict"] == "pass" {
                "passed"
            } else {
                "failed"
            },
            json!({"run_id": reply["run_id"], "verdict": reply["verdict"], "blockers": blockers, "accepted": reply["accepted"].as_array().map(Vec::len).unwrap_or(0)}),
        )
    } else {
        (
            "error",
            json!({"status": status.as_u16(), "error": reply["error"], "detail": reply.get("detail")}),
        )
    };
    // RATIONALE: the panel shows and retries from the newest row alone, so the row keeps the size of the change and who wrote it.
    let mut detail = job.detail.clone();
    if let (Some(all), Value::Object(more)) = (detail.as_object_mut(), result) {
        all.extend(more);
    }
    let _ = with_store(&state, |s| {
        s.append(
            &job.ws_id,
            &job.thr_id,
            &job.digest,
            &job.head_sha,
            outcome,
            &detail,
        )
    });
    emit(&state, &job.ws_id, &job.thr_id, outcome, &detail);
}

#[derive(Debug, Deserialize)]
pub struct AuthQuery {
    token: Option<String>,
}

fn unauthorized() -> Response {
    (
        StatusCode::UNAUTHORIZED,
        Json(json!({"error": "unauthorized"})),
    )
        .into_response()
}

pub async fn api_auto_review_get(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return unauthorized();
    }
    let (ws_id, _) = state.active_scope();
    let result = with_store(&state, |s| Ok((s.prefs()?, s.recent(&ws_id, 20)?)));
    match result {
        Ok((prefs, events)) => Json(json!({
            "ok": true,
            "prefs": prefs,
            "running": RUNNING.load(Ordering::SeqCst),
            "waiting": is_waiting(&ws_id),
            "threshold": PROD_LINE_THRESHOLD,
            "events": events
        }))
        .into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"ok": false, "error": "auto_review_store_unavailable", "detail": e})),
        )
            .into_response(),
    }
}

pub async fn api_auto_review_set(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    Json(body): Json<AutoReviewPrefs>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return unauthorized();
    }
    let mut prefs = body;
    prefs.provider = prefs.provider.trim().to_string();
    prefs.model_id = prefs.model_id.trim().to_string();
    prefs.account_slot = prefs.account_slot.trim().to_string();
    if !prefs.provider.is_empty() && vendor_of_provider(&prefs.provider).is_none() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"ok": false, "error": "reviewer_provider_not_official"})),
        )
            .into_response();
    }
    match with_store(&state, |s| s.set_prefs(&prefs)) {
        Ok(()) => {
            if !prefs.enabled {
                let (ws_id, _) = state.active_scope();
                stop_wait(&state, &ws_id, Some("wait_stopped"));
            }
            Json(json!({"ok": true, "prefs": prefs})).into_response()
        }
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"ok": false, "error": "auto_review_store_unavailable", "detail": e})),
        )
            .into_response(),
    }
}

#[derive(Debug, Deserialize)]
pub struct RunNowBody {
    thread_id: String,
    author_provider: String,
    #[serde(default)]
    author_model: String,
}

pub async fn api_auto_review_run_now(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    Json(body): Json<RunNowBody>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return unauthorized();
    }
    let (ws_id, _) = state.active_scope();
    let facts = TurnFacts {
        ws_id,
        thr_id: body.thread_id,
        provider: body.author_provider,
        model_id: body.author_model,
        plan_mode: false,
        turn_ok: true,
        wrote: true,
        base: None,
    };
    let s = Arc::clone(&state);
    let job = match tokio::task::spawn_blocking(move || prepare(&s, &facts, true)).await {
        Ok(Ok(job)) => job,
        Ok(Err(gate)) => {
            return Json(json!({"ok": true, "started": false, "reason": gate.code()}))
                .into_response()
        }
        Err(_) => {
            return Json(json!({"ok": true, "started": false, "reason": "auto_review_task_failed"}))
                .into_response()
        }
    };
    // CONCURRENCY: the review takes minutes; the button returns at once and the panel follows auto_review_status pushes.
    tokio::spawn(run(Arc::clone(&state), job));
    Json(json!({"ok": true, "started": true})).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn f(path: &str, added: u64, removed: u64) -> FileStat {
        FileStat {
            path: path.to_string(),
            added,
            removed,
        }
    }

    type Tweak = Box<dyn Fn(&mut GateInput<'static>)>;

    fn base_input<'a>() -> GateInput<'a> {
        GateInput {
            enabled: true,
            turn_ok: true,
            changed: true,
            digest: "d2",
            last_digest: Some("d1"),
            due: true,
            author_vendor: Some("openai"),
            reviewer_vendor: Some("anthropic"),
            ..GateInput::default()
        }
    }

    #[test]
    fn contract_auto_review_positive_large_prod_change_is_due() {
        let a = assess(&[
            f("src/lib.rs", 80, 21),
            f("tests/a_test.rs", 500, 0),
            f("docs/x.md", 300, 0),
            f("Cargo.lock", 900, 900),
        ]);
        assert_eq!(a.prod_lines, 101);
        assert_eq!(a.ignored_lines, 2600);
        assert!(a.due);
    }

    #[test]
    fn contract_auto_review_positive_security_path_is_due_even_if_small() {
        for p in [
            "crates/x/src/auth.rs",
            "src/estop.rs",
            "packaging/studio-desktop/Info.plist",
            "src/egress_client.rs",
            "src/turn_access.rs",
        ] {
            let a = assess(&[f(p, 1, 0)]);
            assert!(a.due, "{p}");
            assert_eq!(a.security_paths, vec![p.to_string()]);
        }
    }

    #[test]
    fn contract_auto_review_positive_gate_starts_with_other_vendor() {
        assert_eq!(decide(&base_input()), Gate::Start);
    }

    #[test]
    fn contract_auto_review_positive_store_is_append_only_and_prefs_persist() {
        let dir = std::env::temp_dir().join(format!("auto-review-store-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("a.sqlite");
        {
            let s = AutoReviewStore::open(&path).expect("open");
            assert_eq!(s.prefs().expect("prefs"), AutoReviewPrefs::default());
            s.set_prefs(&AutoReviewPrefs {
                enabled: true,
                provider: "claude_stream_json".into(),
                model_id: "m".into(),
                account_slot: String::new(),
            })
            .expect("set");
            let who = json!({"author_provider": "codex_app_server"});
            s.append("w", "t", "d1", "h", "started", &who)
                .expect("append");
            assert!(s
                .conn
                .execute("DELETE FROM auto_review_events", [])
                .is_err());
            assert!(s
                .conn
                .execute("UPDATE auto_review_events SET outcome = 'x'", [])
                .is_err());
        }
        let s = AutoReviewStore::open(&path).expect("reopen");
        assert!(s.prefs().expect("prefs").enabled);
        assert_eq!(
            s.digest_state("w", "d1").expect("state").as_deref(),
            Some("error"),
            "a review cut off by a restart is closed, not left running"
        );
        assert_eq!(
            s.recent("w", 5).expect("recent")[0]["detail"],
            json!({"author_provider": "codex_app_server", "error": "interrupted"})
        );
        assert_eq!(s.recent("w", 5).expect("recent").len(), 2);
        s.append("w", "t", "d1", "h", "uncommitted_changes", &json!({}))
            .expect("append");
        assert_eq!(
            s.digest_state("w", "d1").expect("state").as_deref(),
            Some("error")
        );
        assert_eq!(s.digest_state("w", "other").expect("state"), None);
        drop(s);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn contract_auto_review_positive_waits_survive_a_reopen_with_their_start() {
        let dir = std::env::temp_dir().join(format!("auto-review-waits-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("a.sqlite");
        let wait = |ws: &str, base: Option<&str>, since_ms| Waiting {
            facts: TurnFacts {
                ws_id: ws.into(),
                thr_id: "t".into(),
                provider: "codex_app_server".into(),
                model_id: "gpt-6-luna".into(),
                plan_mode: false,
                turn_ok: true,
                wrote: true,
                base: base.map(str::to_string),
            },
            since_ms,
        };
        {
            let s = AutoReviewStore::open(&path).expect("open");
            s.save_wait(&wait("w1", None, 5)).expect("save");
            s.save_wait(&wait("w1", Some("abc"), 7)).expect("replace");
            s.save_wait(&wait("w2", None, 9)).expect("save");
            s.drop_wait("w2").expect("drop");
        }
        let s = AutoReviewStore::open(&path).expect("reopen");
        assert_eq!(
            s.waits().expect("waits"),
            vec![wait("w1", Some("abc"), 7)],
            "one wait per workspace, newest facts, original start"
        );
        let max = WAIT_MAX.as_millis() as u64;
        assert!(!wait_is_over(7, 7 + max));
        assert!(wait_is_over(7, 8 + max));
        assert!(!wait_is_over(7, 0), "a clock set back never ends a wait");
        drop(s);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn contract_auto_review_negative_small_or_excluded_change_is_not_due() {
        assert!(!assess(&[f("src/lib.rs", 60, 40)]).due);
        assert!(
            !assess(&[
                f("apps/web/tests/x.test.mjs", 900, 0),
                f("README.md", 400, 0),
                f("pnpm-lock.yaml", 4000, 0)
            ])
            .due
        );
        assert!(!assess(&[]).due);
    }

    #[test]
    fn contract_auto_review_negative_gates_refuse_with_reason() {
        let cases: Vec<(Tweak, Gate)> = vec![
            (Box::new(|i| i.estop = true), Gate::EstopEngaged),
            (Box::new(|i| i.shutting_down = true), Gate::ShuttingDown),
            (Box::new(|i| i.plan_mode = true), Gate::PlanMode),
            (Box::new(|i| i.turn_ok = false), Gate::TurnFailed),
            (Box::new(|i| i.changed = false), Gate::NoChange),
            (Box::new(|i| i.last_digest = Some("d2")), Gate::SameDiff),
            (Box::new(|i| i.due = false), Gate::BelowThreshold),
            (Box::new(|i| i.enabled = false), Gate::Disabled),
            (Box::new(|i| i.uncommitted = true), Gate::Uncommitted),
            (Box::new(|i| i.reviewer_vendor = None), Gate::NoReviewer),
            (Box::new(|i| i.vendor_unknown = true), Gate::UnknownVendor),
            (
                Box::new(|i| i.reviewer_vendor = Some("openai")),
                Gate::SameVendor,
            ),
            (Box::new(|i| i.manual_running = true), Gate::ManualRunning),
            (Box::new(|i| i.auto_running = true), Gate::AlreadyRunning),
        ];
        for (tweak, want) in cases {
            let mut i = base_input();
            tweak(&mut i);
            assert_eq!(decide(&i), want);
        }
        assert_eq!(Gate::SameVendor.code(), "no_other_vendor");
    }

    #[test]
    fn contract_auto_review_negative_numstat_ignores_garbage() {
        let parsed = parse_numstat_z("3\t1\tsrc/a.rs\0-\t-\tsrc/auth.png\0not a line\0\t\t\0");
        assert_eq!(parsed, vec![f("src/a.rs", 3, 1), f("src/auth.png", 0, 0)]);
        assert_eq!(
            untracked_z("?? 新 文件.rs\0 M src/a.rs\0?? b.rs\0"),
            vec!["新 文件.rs".to_string(), "b.rs".to_string()]
        );
    }

    #[test]
    fn contract_auto_review_negative_security_words_do_not_overmatch() {
        for p in [
            "src/author.rs",
            "src/authoring/mod.rs",
            "src/tokenizer.rs",
            "web/design-tokens.css",
            "docs/auth.md",
            "src/auth/README.md",
            "tests/auth_test.rs",
            "web/src/auth.test.ts",
            "auth.lock",
            "src/sandboxing_notes.rs",
        ] {
            assert!(!is_security_path(p), "{p}");
        }
        assert_eq!(
            path_words("src/AuthToken_v2-proxy.rs"),
            vec!["src", "auth", "token", "v2", "proxy", "rs"]
        );
    }

    #[test]
    fn contract_auto_review_positive_security_words_match_segments() {
        for p in [
            "src/auth.rs",
            "crates/x/src/auth/session.rs",
            "web/src/AuthToken.tsx",
            "src/turn_access.rs",
            "src/e_stop.rs",
            "src/egress_client.rs",
            "packaging/studio-desktop/Info.plist",
            "src/code_signing.rs",
        ] {
            assert!(is_security_path(p), "{p}");
        }
    }

    fn repo(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("auto-review-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("dir");
        for args in [
            &["init", "-q", "-b", "main"][..],
            &["config", "user.email", "t@t"][..],
            &["config", "user.name", "t"][..],
        ] {
            let out = std::process::Command::new("git")
                .args(args)
                .current_dir(&dir)
                .output()
                .expect("git");
            assert!(out.status.success(), "{args:?}");
        }
        dir
    }

    fn commit_all(dir: &Path) {
        for args in [&["add", "-A"][..], &["commit", "-qm", "c"][..]] {
            let out = std::process::Command::new("git")
                .args(args)
                .current_dir(dir)
                .output()
                .expect("git");
            assert!(out.status.success(), "{args:?}");
        }
    }

    #[test]
    fn contract_auto_review_positive_first_commit_counts_from_empty_tree() {
        let dir = repo("first");
        std::fs::write(dir.join("a.rs"), "fn a() {}\n".repeat(120)).expect("write");
        commit_all(&dir);
        let snap = snapshot(&dir, None).expect("snapshot");
        assert!(!snap.uncommitted);
        assert_eq!(snap.files, vec![f("a.rs", 120, 0)]);
        assert!(assess(&snap.files).due);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn contract_auto_review_positive_chinese_untracked_file_is_counted() {
        let dir = repo("cjk");
        std::fs::write(dir.join("a.txt"), "a\n").expect("write");
        commit_all(&dir);
        std::fs::create_dir_all(dir.join("源码")).expect("dir");
        std::fs::write(dir.join("源码/新 文件.rs"), "x\n".repeat(7)).expect("write");
        let snap = snapshot(&dir, None).expect("snapshot");
        assert!(snap.uncommitted);
        assert!(
            snap.files.contains(&f("源码/新 文件.rs", 7, 0)),
            "{:?}",
            snap.files
        );
        assert_eq!(
            snap.files.len(),
            1,
            "the earlier commit is not part of this change"
        );
        let base = snap.head_sha;
        assert!(!is_clean(&dir));
        commit_all(&dir);
        std::fs::write(dir.join("b.rs"), "y\n".repeat(3)).expect("write");
        commit_all(&dir);
        let steps = snapshot(&dir, Some(&base)).expect("snapshot");
        assert_eq!(steps.files.len(), 2, "two commits after the wait began");
        assert!(is_clean(&dir));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
