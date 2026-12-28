use crate::studio_runtime::{
    begin_wal_side_effect, check_turn, checkpoint_scope_key, enforce_thread_permission_gate,
    execute_provider_streaming, finish_wal_side_effect_err, finish_wal_side_effect_ok,
    now_epoch_ms, release_isolated_adapters, stop_isolated_adapters, AuthQuery,
    SideEffectIntentParams, StudioAppState, TurnCheck, TurnObservation, TurnReady,
};
use crate::turn_access::{access_prompt, TurnWriteSession};
use axum::extract::{Path as AxPath, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Barrier, Mutex};
use std::time::{Duration, Instant};
use studio_arena::concurrent_arena::{aggregate_judge_outcomes, ArenaJudgeOutcome, ArenaVerdict};
use studio_arena::contest::{
    answer_format, clip_evidence, find_contamination, judge_prompt, label, mask_vendor_names,
    parse_file_edits, parse_judgement, FileEdit, EVIDENCE_STAMP, MAX_CONTESTANTS, MIN_CONTESTANTS,
};
use studio_gateway::live_adapters::TurnAccess;
use studio_glacier::egress_client::{scrub_child_env, sha256_hex};
use studio_glacier::freeze_boundary::generate_owner_token_hex;
use studio_glacier::kernel_store::OutboxLane;
use studio_glacier::process_supervisor::{run_supervised, SupervisedRunSpec, SupervisedStatus};
use studio_glacier::tier1_sandbox::{is_tier1_sandbox_available, MACOS_SANDBOX_EXEC_PATH};
use studio_seams::{CapabilityGrant, TurnReceipt};
use studio_workbench::contest_copy::{
    apply_contest_patch, check_contest_patch, collect_contest_patch, contest_patch_in_place,
    create_contest_copy, head_commit, remove_contest_copy, revert_contest_patch,
    write_contest_file, ContestCopy,
};
use studio_workbench::cow_worktree::LaneError;
use studio_workbench::structured_review::{vendor_of_model, vendor_of_provider};

const MAX_TASK_CHARS: usize = 20_000;
const REPLY_CHARS: usize = 200_000;
const JUDGE_PATCH_CHARS: usize = 60_000;
const MAX_LISTED: usize = 20;
static OP_SEQ: AtomicU64 = AtomicU64::new(0);

pub(crate) fn routes() -> Router<Arc<StudioAppState>> {
    Router::new()
        .route("/api/arena/run", post(api_run))
        .route("/api/arena/runs", get(api_list))
        .route("/api/arena/{arena_id}", get(api_get))
        .route("/api/arena/{arena_id}/patch", get(api_patch))
        .route("/api/arena/{arena_id}/cancel", post(api_cancel))
        .route("/api/arena/{arena_id}/apply-winner", post(api_apply))
        .route("/api/arena/{arena_id}/undo-winner", post(api_undo))
}

#[derive(Debug, Clone, Deserialize)]
struct Entrant {
    provider: String,
    model_id: String,
    #[serde(default)]
    account_slot: Option<String>,
    #[serde(default)]
    effort: Option<String>,
}

#[derive(Debug, Deserialize)]
struct RunBody {
    task: String,
    contestants: Vec<Entrant>,
    #[serde(default)]
    test_command: Option<String>,
    #[serde(default)]
    judge: Option<Entrant>,
    #[serde(default)]
    timeout_s: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunStatus {
    Preparing,
    Running,
    Judging,
    Done,
    Cancelled,
    Failed,
    Interrupted,
}

impl RunStatus {
    fn live(self) -> bool {
        matches!(self, Self::Preparing | Self::Running | Self::Judging)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EntryStatus {
    Waiting,
    Running,
    Done,
    Failed,
    TimedOut,
    Cancelled,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TestResult {
    pub status: String,
    pub exit_code: Option<i32>,
    pub output: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Entry {
    pub label: String,
    pub provider: String,
    pub model_id: String,
    pub account_slot: Option<String>,
    pub edits_directly: bool,
    pub status: EntryStatus,
    pub error: Option<String>,
    pub started_at_ms: Option<u64>,
    pub ended_at_ms: Option<u64>,
    pub files: Vec<String>,
    pub added: usize,
    pub removed: usize,
    pub patch_sha256: Option<String>,
    pub test: Option<TestResult>,
    pub reply: String,
    pub receipt: Option<TurnReceipt>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JudgeReport {
    pub provider: String,
    pub model_id: String,
    pub scores: BTreeMap<String, Option<u32>>,
    pub verdict: String,
    pub reason: String,
    pub same_vendor_as: Vec<String>,
    pub clipped: bool,
    pub contaminated: Option<String>,
    #[serde(default)]
    pub receipt: Option<TurnReceipt>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Applied {
    pub label: String,
    pub checkpoint_id: String,
    pub files: Vec<String>,
    pub at_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ArenaRun {
    pub arena_id: String,
    pub workspace_id: String,
    pub task: String,
    pub test_command: Option<String>,
    pub base_commit: String,
    pub had_uncommitted: bool,
    pub replicates: u32,
    pub status: RunStatus,
    pub error: Option<String>,
    pub created_at_ms: u64,
    pub finished_at_ms: Option<u64>,
    pub contestants: Vec<Entry>,
    pub judge: Option<JudgeReport>,
    pub applied: Option<Applied>,
}

#[derive(Debug)]
struct LiveRun {
    run: Mutex<ArenaRun>,
    cancelled: Arc<AtomicBool>,
}

#[derive(Debug, Default)]
pub struct ArenaRuntime {
    live: Mutex<BTreeMap<String, Arc<LiveRun>>>,
    applying: Mutex<()>,
}

impl ArenaRuntime {
    // RATIONALE: read-only for the quit check; a run stays in the live map until it finishes or is cancelled. A poisoned lock counts as running.
    pub(crate) fn live_count(&self) -> usize {
        self.live.lock().map(|m| m.len()).unwrap_or(1)
    }
}

fn fail(status: StatusCode, error: &str, extra: Value) -> Response {
    let mut body = json!({"ok": false, "error": error});
    if let (Some(obj), Value::Object(more)) = (body.as_object_mut(), extra) {
        obj.extend(more);
    }
    (status, Json(body)).into_response()
}

fn authorize(state: &StudioAppState, headers: &HeaderMap, q: &AuthQuery) -> Result<(), Response> {
    if state.verify_token(headers, q.token.as_deref()) {
        Ok(())
    } else {
        Err(fail(StatusCode::UNAUTHORIZED, "unauthorized", json!({})))
    }
}

fn arena_root(state: &StudioAppState) -> PathBuf {
    state.data_dir.join("arena")
}

fn valid_id(id: &str) -> bool {
    id.strip_prefix("arena-")
        .is_some_and(|rest| rest.len() == 32 && rest.bytes().all(|b| b.is_ascii_hexdigit()))
}

fn private_dir(path: &Path) -> std::io::Result<()> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)
}

fn save(state: &StudioAppState, run: &ArenaRun) {
    let dir = arena_root(state).join(&run.arena_id);
    let staged = dir.join("run.json.tmp");
    let written = serde_json::to_vec_pretty(run)
        .map_err(std::io::Error::other)
        .and_then(|raw| fs::write(&staged, raw))
        .and_then(|()| fs::rename(&staged, dir.join("run.json")));
    if written.is_err() {
        state.emit_push_in_lane(
            OutboxLane::Audit,
            "arena_save_failed",
            json!({"arena_id": run.arena_id}),
        );
    }
}

fn load(state: &StudioAppState, id: &str) -> Option<ArenaRun> {
    if !valid_id(id) {
        return None;
    }
    let live = state.arena.live.lock().ok()?.get(id).cloned();
    if let Some(live) = live {
        return live.run.lock().ok().map(|r| r.clone());
    }
    let raw = fs::read(arena_root(state).join(id).join("run.json")).ok()?;
    let mut run: ArenaRun = serde_json::from_slice(&raw).ok()?;
    // CRASH-RECOVERY: a run that was still going when the app closed is reported as interrupted and its copies are removed.
    if run.status.live() {
        run.status = RunStatus::Interrupted;
        run.finished_at_ms = Some(now_epoch_ms());
        for entry in &mut run.contestants {
            if matches!(entry.status, EntryStatus::Waiting | EntryStatus::Running) {
                entry.status = EntryStatus::Cancelled;
            }
        }
        if let Ok(root) = state.workspace_root_for(&run.workspace_id) {
            remove_copies(&root, &arena_root(state).join(id).join("copies"));
        }
        save(state, &run);
    }
    Some(run)
}

fn remove_copies(repo: &Path, home: &Path) {
    let Ok(home) = fs::canonicalize(home) else {
        return;
    };
    if let Ok(entries) = fs::read_dir(&home) {
        for entry in entries.flatten() {
            let _ = remove_contest_copy(repo, &home, &entry.path());
        }
    }
    let _ = fs::remove_dir(&home);
}

fn update(state: &StudioAppState, live: &LiveRun, change: impl FnOnce(&mut ArenaRun)) {
    let Ok(mut run) = live.run.lock() else {
        return;
    };
    change(&mut run);
    save(state, &run);
    let push =
        json!({"arena_id": run.arena_id, "workspace_id": run.workspace_id, "status": run.status});
    drop(run);
    state.emit_push("arena_updated", push);
}

fn lane_error(err: &LaneError) -> Response {
    let code = match err {
        LaneError::Unsupported(code) | LaneError::InvalidLane(code) => code,
        _ => "arena_copy_failed",
    };
    fail(
        StatusCode::CONFLICT,
        code,
        json!({"detail": format!("{err:?}")}),
    )
}

struct Ready {
    entrant: Entrant,
    turn: TurnReady,
}

fn slot_id(ready: &Ready) -> Option<&str> {
    ready
        .turn
        .resolved_slot
        .as_ref()
        .map(|s| s.0.slot_id.as_str())
}

fn edits_directly_in_arena(provider: &str) -> bool {
    matches!(
        provider,
        "codex_app_server" | "claude_stream_json" | "antigravity_acp" | "gemini_cli"
    )
}

fn check_entrant(
    state: &Arc<StudioAppState>,
    ws_id: &str,
    text: &str,
    entrant: &Entrant,
) -> Result<Ready, Response> {
    let turn = check_turn(
        state,
        &TurnCheck {
            ws_id,
            thr_id: "arena",
            text,
            provider: entrant.provider.trim(),
            model_id: entrant.model_id.trim(),
            account_slot: entrant.account_slot.as_deref(),
            effort: Some(entrant.effort.as_deref().unwrap_or("medium")),
            unattended: false,
            root_task_id: None,
            est_units: 1,
            attachment_ids: &[],
            target_bots: &[],
        },
    )?;
    let resolved_model = if !turn.model_id.trim().is_empty() {
        turn.model_id.trim().to_string()
    } else {
        entrant.model_id.trim().to_string()
    };
    let supported_provider = edits_directly_in_arena(&turn.provider)
        || matches!(turn.provider.as_str(), "custom_api" | "official_rest_api");
    let custom_missing_slot = matches!(turn.provider.as_str(), "custom_api" | "official_rest_api")
        && turn.resolved_slot.is_none();
    if !supported_provider || custom_missing_slot || resolved_model.is_empty() {
        return Err(fail(
            StatusCode::BAD_REQUEST,
            "arena_needs_supported_model",
            json!({"provider": turn.provider}),
        ));
    }
    let mut entrant = entrant.clone();
    entrant.provider = turn.provider.clone();
    entrant.model_id = resolved_model;
    Ok(Ready { entrant, turn })
}

async fn api_run(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    Json(body): Json<RunBody>,
) -> Response {
    if let Err(resp) = authorize(&state, &headers, &q) {
        return resp;
    }
    if state.estop.is_engaged() {
        return fail(StatusCode::CONFLICT, "estop_engaged", json!({}));
    }
    let task = body.task.trim().to_string();
    if task.is_empty() || task.chars().count() > MAX_TASK_CHARS {
        return fail(StatusCode::BAD_REQUEST, "arena_task_length", json!({}));
    }
    if let Some(why) = find_contamination(&task, &arena_root(&state).to_string_lossy()) {
        return fail(
            StatusCode::BAD_REQUEST,
            "arena_task_contaminated",
            json!({"detail": why}),
        );
    }
    if !(MIN_CONTESTANTS..=MAX_CONTESTANTS).contains(&body.contestants.len()) {
        return fail(StatusCode::BAD_REQUEST, "arena_contestant_count", json!({}));
    }
    let (ws_id, _) = state.active_scope();
    let root = match state.workspace_root_for(&ws_id) {
        Ok(root) => root,
        Err(e) => {
            return fail(
                StatusCode::CONFLICT,
                "active_workspace_unavailable",
                json!({"detail": e}),
            )
        }
    };
    let mut ready = Vec::new();
    for entrant in &body.contestants {
        match check_entrant(&state, &ws_id, &task, entrant) {
            Ok(r) => ready.push(r),
            Err(resp) => return resp,
        }
    }
    let judge = match &body.judge {
        None => None,
        Some(j) => match check_entrant(&state, &ws_id, &task, j) {
            Ok(r) => Some(r),
            Err(resp) => return resp,
        },
    };
    // Security invariant: a model or bound account slot never scores its own answer.
    // Note: two entrants with `account_slot: None` on DIFFERENT models are NOT the same slot.
    let same_bound_slot =
        |r: &Ready, j: &Ready| matches!((slot_id(r), slot_id(j)), (Some(a), Some(b)) if a == b);
    if judge.as_ref().is_some_and(|j| {
        ready.iter().any(|r| {
            r.entrant.provider == j.entrant.provider
                && (r.entrant.model_id == j.entrant.model_id || same_bound_slot(r, j))
        })
    }) {
        return fail(StatusCode::CONFLICT, "arena_judge_is_contestant", json!({}));
    }
    let inspected = {
        let root = root.clone();
        tokio::task::spawn_blocking(move || {
            let head = head_commit(&root)?;
            let dirty = studio_workbench::cow_worktree::has_uncommitted(&root)?;
            Ok::<_, LaneError>((head, dirty))
        })
        .await
    };
    let (base_commit, had_uncommitted) = match inspected {
        Ok(Ok(v)) => v,
        Ok(Err(e)) => return lane_error(&e),
        Err(_) => return fail(StatusCode::INTERNAL_SERVER_ERROR, "arena_failed", json!({})),
    };
    let Ok(token) = generate_owner_token_hex() else {
        return fail(StatusCode::INTERNAL_SERVER_ERROR, "arena_failed", json!({}));
    };
    let arena_id = format!("arena-{}", token.chars().take(32).collect::<String>());
    let run = ArenaRun {
        arena_id: arena_id.clone(),
        workspace_id: ws_id.clone(),
        task,
        test_command: body
            .test_command
            .map(|c| c.trim().to_string())
            .filter(|c| !c.is_empty()),
        base_commit,
        had_uncommitted,
        replicates: 1,
        status: RunStatus::Preparing,
        error: None,
        created_at_ms: now_epoch_ms(),
        finished_at_ms: None,
        contestants: ready
            .iter()
            .enumerate()
            .map(|(i, r)| Entry {
                label: label(i),
                provider: r.entrant.provider.clone(),
                model_id: r.entrant.model_id.clone(),
                account_slot: r.entrant.account_slot.clone(),
                edits_directly: edits_directly_in_arena(&r.entrant.provider),
                status: EntryStatus::Waiting,
                error: None,
                started_at_ms: None,
                ended_at_ms: None,
                files: Vec::new(),
                added: 0,
                removed: 0,
                patch_sha256: None,
                test: None,
                reply: String::new(),
                receipt: None,
            })
            .collect(),
        judge: None,
        applied: None,
    };
    let live = Arc::new(LiveRun {
        run: Mutex::new(run.clone()),
        cancelled: Arc::new(AtomicBool::new(false)),
    });
    {
        let Ok(mut map) = state.arena.live.lock() else {
            return fail(StatusCode::INTERNAL_SERVER_ERROR, "arena_failed", json!({}));
        };
        let busy = map.values().any(|l| {
            l.run
                .lock()
                .is_ok_and(|r| r.workspace_id == ws_id && r.status.live())
        });
        if busy {
            return fail(StatusCode::CONFLICT, "arena_already_running", json!({}));
        }
        if private_dir(&arena_root(&state).join(&arena_id)).is_err() {
            return fail(StatusCode::INTERNAL_SERVER_ERROR, "arena_failed", json!({}));
        }
        map.insert(arena_id.clone(), Arc::clone(&live));
    }
    save(&state, &run);
    let timeout = Duration::from_secs(body.timeout_s.unwrap_or(900).clamp(5, 3600));
    let job = Job {
        state: Arc::clone(&state),
        live,
        root,
        dir: arena_root(&state).join(&arena_id),
        timeout,
    };
    std::thread::spawn(move || job.run(ready, judge));
    (StatusCode::ACCEPTED, Json(json!({"ok": true, "run": run}))).into_response()
}

struct Job {
    state: Arc<StudioAppState>,
    live: Arc<LiveRun>,
    root: PathBuf,
    dir: PathBuf,
    timeout: Duration,
}

struct Answer {
    text: String,
    receipt: Option<TurnReceipt>,
    timed_out: bool,
}

impl Job {
    fn stopped(&self) -> bool {
        self.live.cancelled.load(Ordering::SeqCst)
            || self.state.estop.is_engaged()
            || self.state.shutting_down.load(Ordering::SeqCst)
    }

    fn snapshot(&self) -> Option<ArenaRun> {
        self.live.run.lock().ok().map(|r| r.clone())
    }

    fn entry(&self, index: usize, change: impl FnOnce(&mut Entry)) {
        update(&self.state, &self.live, |run| {
            if let Some(e) = run.contestants.get_mut(index) {
                change(e);
            }
        });
    }

    fn run(self, ready: Vec<Ready>, judge: Option<Ready>) {
        let home = self.dir.join("copies");
        let outcome = self.contest(&home, &ready, judge.as_ref());
        remove_copies(&self.root, &home);
        let stopped = self.stopped();
        update(&self.state, &self.live, |run| {
            run.finished_at_ms = Some(now_epoch_ms());
            run.status = match outcome {
                _ if stopped => RunStatus::Cancelled,
                Ok(()) => RunStatus::Done,
                Err(e) => {
                    run.error = Some(e);
                    RunStatus::Failed
                }
            };
            for entry in &mut run.contestants {
                if matches!(entry.status, EntryStatus::Waiting | EntryStatus::Running) {
                    entry.status = EntryStatus::Cancelled;
                }
            }
        });
        if let (Some(run), Ok(mut map)) = (self.snapshot(), self.state.arena.live.lock()) {
            map.remove(&run.arena_id);
        }
    }

    fn contest(&self, home: &Path, ready: &[Ready], judge: Option<&Ready>) -> Result<(), String> {
        let run = self.snapshot().ok_or("arena_failed")?;
        private_dir(home).map_err(|_| "arena_copy_failed")?;
        fs::write(self.dir.join("README.txt"), format!("{EVIDENCE_STAMP}\n"))
            .map_err(|_| "arena_copy_failed")?;
        let mut copies = Vec::new();
        for entry in &run.contestants {
            if self.stopped() {
                return Ok(());
            }
            let name = entry.label.to_ascii_lowercase();
            copies.push(
                create_contest_copy(&self.root, home, &name, &run.base_commit)
                    .map_err(|e| format!("arena_copy_failed:{e:?}"))?,
            );
        }
        update(&self.state, &self.live, |r| r.status = RunStatus::Running);
        // CONCURRENCY: nobody starts until every copy is ready, so no contestant gets a head start.
        let gate = Barrier::new(copies.len());
        std::thread::scope(|scope| {
            for (index, (copy, entrant)) in copies.iter().zip(ready).enumerate() {
                let (gate, run) = (&gate, &run);
                scope.spawn(move || {
                    gate.wait();
                    self.compete(index, copy, entrant, run);
                });
            }
        });
        if let Some(judge) = judge.filter(|_| !self.stopped()) {
            self.judge(judge);
        }
        Ok(())
    }

    fn compete(&self, index: usize, copy: &ContestCopy, ready: &Ready, run: &ArenaRun) {
        let evidence = self.dir.join(&run.contestants[index].label);
        self.entry(index, |e| {
            e.status = EntryStatus::Running;
            e.started_at_ms = Some(now_epoch_ms());
        });
        let result = self.answer_and_collect(index, copy, ready, run, &evidence);
        let stopped = self.stopped();
        self.entry(index, |e| {
            e.ended_at_ms = Some(now_epoch_ms());
            match result {
                _ if stopped => e.status = EntryStatus::Cancelled,
                Ok(()) => e.status = EntryStatus::Done,
                Err(why) => {
                    e.status = if why == "timed_out" {
                        EntryStatus::TimedOut
                    } else {
                        EntryStatus::Failed
                    };
                    e.error = Some(why);
                }
            }
        });
    }

    fn answer_and_collect(
        &self,
        index: usize,
        copy: &ContestCopy,
        ready: &Ready,
        run: &ArenaRun,
        evidence: &Path,
    ) -> Result<(), String> {
        let io = |_| "evidence_write_failed".to_string();
        private_dir(evidence).map_err(io)?;
        let direct = edits_directly_in_arena(&ready.entrant.provider);
        let access = if direct {
            TurnAccess::WorkspaceWrite {
                root: copy.path.clone(),
                allow_temp_dir: true,
            }
        } else {
            TurnAccess::ReadOnly
        };
        let how = if direct {
            access_prompt(&access, &ready.entrant.provider)
        } else {
            answer_format()
        };
        let prompt = format!(
            "你在一份独立的项目副本里工作，当前目录就是项目根目录。只完成下面的任务，不要改无关的文件，不要提交 git。\n{how}\n\n任务：\n{}",
            run.task
        );
        fs::write(evidence.join("prompt.txt"), &prompt).map_err(io)?;
        let tag = format!("{}:{}", run.arena_id, run.contestants[index].label);
        let answer = self.ask(ready, &prompt, copy.path.clone(), access, &tag);
        let (kept, _) = clip_evidence(&answer.text, REPLY_CHARS);
        fs::write(evidence.join("reply.txt"), &kept).map_err(io)?;
        if let Ok(raw) = serde_json::to_vec_pretty(&answer.receipt) {
            fs::write(evidence.join("receipt.json"), raw).map_err(io)?;
        }
        self.entry(index, |e| {
            e.reply = clip_evidence(&answer.text, 0).0;
            e.receipt = answer.receipt.clone();
        });
        if answer.timed_out {
            return Err("timed_out".to_string());
        }
        if answer.receipt.is_none() {
            return Err("model_unavailable".to_string());
        }
        let mut patch = collect_contest_patch(&self.root, copy).map_err(|e| match e {
            LaneError::Unsupported(code) => code.to_string(),
            _ => "patch_failed".to_string(),
        })?;
        // For non-direct providers (e.g. CustomApi / local Ollama) or direct providers that replied
        // with structured `<<<FILE` / `<<<DELETE` blocks instead of calling file tools, apply parsed edits.
        if patch.files.is_empty() {
            match parse_file_edits(&answer.text) {
                Ok(edits) => {
                    for edit in edits {
                        match edit {
                            FileEdit::Write { path, text } => {
                                write_contest_file(copy, &path, &text)
                            }
                            FileEdit::Delete { path } => {
                                studio_workbench::contest_copy::delete_contest_file(copy, &path)
                            }
                        }
                        .map_err(|_| "file_path_refused")?;
                    }
                    patch = collect_contest_patch(&self.root, copy).map_err(|e| match e {
                        LaneError::Unsupported(code) => code.to_string(),
                        _ => "patch_failed".to_string(),
                    })?;
                }
                Err(why) => {
                    if !direct || why != "no_files_in_answer" {
                        return Err(why.to_string());
                    }
                }
            }
        }
        fs::write(evidence.join("patch.diff"), &patch.patch).map_err(io)?;
        let shown = String::from_utf8_lossy(&patch.patch);
        let count = |sign: char, header: &str| {
            shown
                .lines()
                .filter(|l| l.starts_with(sign) && !l.starts_with(header))
                .count()
        };
        self.entry(index, |e| {
            e.files.clone_from(&patch.files);
            e.added = count('+', "+++ ");
            e.removed = count('-', "--- ");
            e.patch_sha256 = Some(sha256_hex(&patch.patch));
        });
        if patch.files.is_empty() {
            return Err("no_changes".to_string());
        }
        if let Some(command) = &run.test_command {
            let test = self.test(copy, evidence, command);
            fs::write(evidence.join("test.txt"), &test.output).map_err(io)?;
            self.entry(index, |e| e.test = Some(test));
        }
        Ok(())
    }

    fn ask(
        &self,
        ready: &Ready,
        prompt: &str,
        cwd: PathBuf,
        access: TurnAccess,
        tag: &str,
    ) -> Answer {
        let finished = AtomicBool::new(false);
        let timed_out = AtomicBool::new(false);
        let deadline = Instant::now() + self.timeout;
        let (text, receipt) = std::thread::scope(|scope| {
            scope.spawn(|| {
                while !finished.load(Ordering::SeqCst) {
                    let late = Instant::now() >= deadline;
                    if late || self.stopped() {
                        timed_out.fetch_or(late && !self.stopped(), Ordering::SeqCst);
                        stop_isolated_adapters(&self.state, tag);
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
            });
            let mut on_activity = |_: &studio_gateway::activity_timeline::ActivityStep| {};
            // RATIONALE: for writable arena turns, scope TurnWriteSession strictly to the isolated
            // arena copy so all 4 official vendors can edit safely inside the copy without creating
            // main-workspace checkpoints or touching user files.
            let mut writes = if matches!(access, TurnAccess::WorkspaceWrite { .. }) {
                TurnWriteSession::for_arena_copy(
                    &self.state,
                    ("", "arena"),
                    "arena-contestant",
                    tag,
                    cwd.clone(),
                    Arc::clone(&self.live.cancelled),
                )
                .with_blocked_loopback_ports(self.state.blocked_loopback_ports())
            } else {
                TurnWriteSession::begin(
                    &self.state,
                    ("", "arena"),
                    "arena-contestant",
                    tag,
                    PathBuf::new(),
                    access,
                    Arc::clone(&self.live.cancelled),
                )
            };
            let mut observation = TurnObservation {
                isolated_session: true,
                context_usage: None,
                on_activity: &mut on_activity,
                writes: &mut writes,
                cwd_override: Some((cwd, tag.to_string())),
                images: Vec::new(),
                on_model_call: &|| {},
                stop: Arc::default(),
            };
            let ws_id = self.snapshot().map(|r| r.workspace_id).unwrap_or_default();
            let mut sink = |_: &str| {};
            let (text, _, _, receipt) = execute_provider_streaming(
                &self.state,
                &ws_id,
                prompt,
                &ready.entrant.provider,
                &ready.entrant.model_id,
                ready.turn.effort,
                ready.turn.resolved_slot.as_ref(),
                &mut sink,
                &mut observation,
            );
            finished.store(true, Ordering::SeqCst);
            (text, receipt)
        });
        release_isolated_adapters(&self.state, tag);
        Answer {
            text,
            timed_out: receipt.is_none() && timed_out.load(Ordering::SeqCst),
            receipt,
        }
    }

    // Security invariant: test code was written by a model, so it runs without network and can write only inside its own copy and scratch directory.
    fn test(&self, copy: &ContestCopy, evidence: &Path, command: &str) -> TestResult {
        let not_run = |why: &str| TestResult {
            status: "not_run".to_string(),
            exit_code: None,
            output: why.to_string(),
        };
        let scratch = evidence.join("tmp");
        let ready = private_dir(&scratch).and_then(|()| fs::canonicalize(&scratch));
        let Ok(scratch) = ready else {
            return not_run("scratch_failed");
        };
        let paths = [copy.path.to_string_lossy(), scratch.to_string_lossy()];
        if !is_tier1_sandbox_available() || paths.iter().any(|p| p.contains(['"', '\\', '\n'])) {
            return not_run("sandbox_unavailable");
        }
        let profile = format!(
            "(version 1)(allow default)(deny network*)(deny file-write*)(allow file-write* (subpath \"{}\") (subpath \"{}\") (subpath \"/dev\"))",
            paths[0], paths[1]
        );
        let mut env = scrub_child_env(&std::env::vars().collect());
        env.insert("TMPDIR".to_string(), paths[1].to_string());
        let out = run_supervised(
            &SupervisedRunSpec {
                program: MACOS_SANDBOX_EXEC_PATH.to_string(),
                args: vec![
                    "-p".to_string(),
                    profile,
                    "/bin/sh".to_string(),
                    "-c".to_string(),
                    format!("exec 2>&1\n{command}"),
                ],
                cwd: Some(copy.path.clone()),
                env,
                require_terminal_marker: false,
                overall_timeout_ms: self.timeout.as_millis() as u64,
                post_eof_timeout_ms: 5_000,
                kill_grace_ms: 250,
            },
            Some(Arc::clone(&self.live.cancelled)),
            Some(&self.state.estop),
        );
        let _ = fs::remove_dir_all(&scratch);
        let status = match (out.status, out.exit_code) {
            (SupervisedStatus::Completed, _) => "passed",
            (SupervisedStatus::FailedTimeout, _) => "timed_out",
            (SupervisedStatus::FailedNonZeroExit, Some(126 | 127)) => "not_run",
            (SupervisedStatus::FailedNonZeroExit, _) => "failed",
            _ => "not_run",
        };
        TestResult {
            status: status.to_string(),
            exit_code: out.exit_code,
            output: clip_evidence(&out.stdout_lines.join("\n"), 0).0,
        }
    }

    fn judge(&self, judge: &Ready) {
        let Some(run) = self.snapshot() else {
            return;
        };
        let mut answers = Vec::new();
        let mut clipped = false;
        let mut contaminated = None;
        for entry in run
            .contestants
            .iter()
            .filter(|e| e.status == EntryStatus::Done)
        {
            let Ok(raw) = fs::read(self.dir.join(&entry.label).join("patch.diff")) else {
                continue;
            };
            let raw = String::from_utf8_lossy(&raw);
            let root = arena_root(&self.state);
            contaminated = contaminated.or(find_contamination(&raw, &root.to_string_lossy()));
            let (masked, _) = mask_vendor_names(&raw);
            let (shown, cut) = clip_evidence(&masked, JUDGE_PATCH_CHARS);
            clipped |= cut;
            answers.push((entry.label.clone(), shown));
        }
        if answers.len() < MIN_CONTESTANTS {
            return;
        }
        update(&self.state, &self.live, |r| r.status = RunStatus::Judging);
        let labels: Vec<String> = answers.iter().map(|(l, _)| l.clone()).collect();
        let desk = self.dir.join("judge");
        if private_dir(&desk.join("desk")).is_err() {
            return;
        }
        let prompt = judge_prompt(&run.task, &answers);
        let _ = fs::write(desk.join("prompt.txt"), &prompt);
        let tag = format!("{}:judge", run.arena_id);
        // RATIONALE: a contaminated answer is never shown to the judge; an empty reply is recorded as unverified for everyone.
        let (text, receipt) = if contaminated.is_some() {
            (String::new(), None)
        } else {
            let answer = self.ask(
                judge,
                &prompt,
                desk.join("desk"),
                TurnAccess::ReadOnly,
                &tag,
            );
            let _ = fs::write(desk.join("reply.txt"), &answer.text);
            match answer.receipt {
                Some(receipt) => (answer.text, Some(receipt)),
                None => (String::new(), None),
            }
        };
        let judged = parse_judgement(&text, &labels);
        let scores = judged
            .outcomes
            .iter()
            .map(|(l, o)| {
                let score = match o {
                    ArenaJudgeOutcome::Scored(s) => Some(*s),
                    ArenaJudgeOutcome::JudgeCrashed(_) => None,
                };
                (l.clone(), score)
            })
            .collect();
        let aggregated: Vec<ArenaVerdict> = judged
            .outcomes
            .values()
            .map(|o| aggregate_judge_outcomes(std::slice::from_ref(o), 1))
            .collect();
        let verdict = if let Some(reason) = aggregated.iter().find_map(|v| match v {
            ArenaVerdict::Unverified { reason } => Some(reason.clone()),
            _ => None,
        }) {
            reason
        } else if aggregated
            .iter()
            .any(|v| matches!(v, ArenaVerdict::Pass { .. }))
        {
            let single = aggregated.iter().any(|v| {
                matches!(
                    v,
                    ArenaVerdict::Pass {
                        single_replicate: true,
                        ..
                    }
                )
            });
            if single {
                "pass_single_replicate".to_string()
            } else {
                "pass".to_string()
            }
        } else if let Some(single) = aggregated.iter().find_map(|v| match v {
            ArenaVerdict::Fail {
                single_replicate, ..
            } => Some(*single_replicate),
            _ => None,
        }) {
            if single {
                "fail_single_replicate".to_string()
            } else {
                "fail".to_string()
            }
        } else {
            "unverified".to_string()
        };
        // RATIONALE: this is only a bias warning, so when the model name gives no vendor the channel's usual one is assumed: one warning too many rather than one too few.
        let vendor = |provider: &str, model: &str| {
            vendor_of_model(provider, model).or_else(|| vendor_of_provider(provider))
        };
        let judge_vendor = vendor(&judge.entrant.provider, &judge.entrant.model_id);
        let same_vendor_as = run
            .contestants
            .iter()
            .filter(|e| vendor(&e.provider, &e.model_id) == judge_vendor)
            .map(|e| e.label.clone())
            .collect();
        update(&self.state, &self.live, |r| {
            r.judge = Some(JudgeReport {
                provider: judge.entrant.provider.clone(),
                model_id: judge.entrant.model_id.clone(),
                scores,
                verdict,
                reason: judged.reason,
                same_vendor_as,
                clipped,
                contaminated: contaminated.map(str::to_string),
                receipt,
            });
        });
    }
}

async fn api_list(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
) -> Response {
    if let Err(resp) = authorize(&state, &headers, &q) {
        return resp;
    }
    let (ws_id, _) = state.active_scope();
    let listed = tokio::task::spawn_blocking(move || {
        let ids: Vec<String> = fs::read_dir(arena_root(&state))
            .map(|d| {
                d.flatten()
                    .filter_map(|e| e.file_name().into_string().ok())
                    .collect()
            })
            .unwrap_or_default();
        let mut runs: Vec<ArenaRun> = ids
            .iter()
            .filter_map(|id| load(&state, id))
            .filter(|r| r.workspace_id == ws_id)
            .collect();
        runs.sort_by_key(|r| std::cmp::Reverse(r.created_at_ms));
        runs.truncate(MAX_LISTED);
        runs
    })
    .await;
    match listed {
        Ok(runs) => Json(json!({"ok": true, "runs": runs})).into_response(),
        Err(_) => fail(StatusCode::INTERNAL_SERVER_ERROR, "arena_failed", json!({})),
    }
}

async fn api_get(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    AxPath(id): AxPath<String>,
) -> Response {
    if let Err(resp) = authorize(&state, &headers, &q) {
        return resp;
    }
    match load(&state, &id) {
        Some(run) => Json(json!({"ok": true, "run": run})).into_response(),
        None => fail(StatusCode::NOT_FOUND, "arena_not_found", json!({})),
    }
}

#[derive(Debug, Deserialize)]
struct PatchQuery {
    token: Option<String>,
    label: String,
}

fn read_patch(state: &StudioAppState, run: &ArenaRun, label: &str) -> Option<Vec<u8>> {
    let entry = run.contestants.iter().find(|e| e.label == label)?;
    let path = arena_root(state)
        .join(&run.arena_id)
        .join(&entry.label)
        .join("patch.diff");
    let raw = fs::read(path).ok()?;
    // Security invariant: what the user reviewed is what gets applied; a patch file changed afterwards is refused.
    (entry.patch_sha256.as_deref() == Some(sha256_hex(&raw).as_str())).then_some(raw)
}

async fn api_patch(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<PatchQuery>,
    AxPath(id): AxPath<String>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return fail(StatusCode::UNAUTHORIZED, "unauthorized", json!({}));
    }
    match load(&state, &id).and_then(|run| read_patch(&state, &run, &q.label)) {
        Some(raw) => {
            Json(json!({"ok": true, "patch": String::from_utf8_lossy(&raw)})).into_response()
        }
        None => fail(StatusCode::NOT_FOUND, "arena_patch_missing", json!({})),
    }
}

async fn api_cancel(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    AxPath(id): AxPath<String>,
) -> Response {
    if let Err(resp) = authorize(&state, &headers, &q) {
        return resp;
    }
    let live = state
        .arena
        .live
        .lock()
        .ok()
        .and_then(|map| map.get(&id).cloned());
    match live {
        Some(live) => {
            live.cancelled.store(true, Ordering::SeqCst);
            Json(json!({"ok": true})).into_response()
        }
        None => fail(StatusCode::CONFLICT, "arena_not_running", json!({})),
    }
}

#[derive(Debug, Deserialize)]
struct ApplyBody {
    label: String,
    #[serde(default)]
    approval_id: Option<String>,
}

#[derive(Debug, Deserialize)]
struct UndoBody {
    #[serde(default)]
    approval_id: Option<String>,
}

async fn api_undo(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    AxPath(id): AxPath<String>,
    Json(body): Json<UndoBody>,
) -> Response {
    if let Err(resp) = authorize(&state, &headers, &q) {
        return resp;
    }
    let approval = body.approval_id;
    match tokio::task::spawn_blocking(move || {
        change_project(&state, &id, None, approval.as_deref())
    })
    .await
    {
        Ok(resp) => resp,
        Err(_) => fail(StatusCode::INTERNAL_SERVER_ERROR, "arena_failed", json!({})),
    }
}

async fn api_apply(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    AxPath(id): AxPath<String>,
    Json(body): Json<ApplyBody>,
) -> Response {
    if let Err(resp) = authorize(&state, &headers, &q) {
        return resp;
    }
    match tokio::task::spawn_blocking(move || {
        change_project(&state, &id, Some(&body.label), body.approval_id.as_deref())
    })
    .await
    {
        Ok(resp) => resp,
        Err(_) => fail(StatusCode::INTERNAL_SERVER_ERROR, "arena_failed", json!({})),
    }
}

// RATIONALE: undoing reverses exactly the applied patch, because a checkpoint undo keeps newly created files and also rolls the conversation back.
fn change_project(
    state: &Arc<StudioAppState>,
    id: &str,
    adopt: Option<&str>,
    approval_id: Option<&str>,
) -> Response {
    let tool = if adopt.is_some() {
        "arena_apply_winner"
    } else {
        "arena_undo_winner"
    };
    if state.estop.is_engaged() {
        return fail(StatusCode::CONFLICT, "estop_engaged", json!({}));
    }
    // CONCURRENCY: two answers must never be checked against the same project state and then both written.
    let Ok(_applying) = state.arena.applying.lock() else {
        return fail(StatusCode::INTERNAL_SERVER_ERROR, "arena_failed", json!({}));
    };
    let Some(mut run) = load(state, id) else {
        return fail(StatusCode::NOT_FOUND, "arena_not_found", json!({}));
    };
    if run.status.live() {
        return fail(StatusCode::CONFLICT, "arena_still_running", json!({}));
    }
    let (ws_id, thr_id) = state.active_scope();
    if run.workspace_id != ws_id {
        return fail(StatusCode::CONFLICT, "arena_other_workspace", json!({}));
    }
    let Ok(root) = state.workspace_root_for(&ws_id) else {
        return fail(
            StatusCode::CONFLICT,
            "active_workspace_unavailable",
            json!({}),
        );
    };
    let Some(label) = adopt
        .map(str::to_string)
        .or_else(|| run.applied.as_ref().map(|a| a.label.clone()))
    else {
        return fail(StatusCode::CONFLICT, "arena_nothing_applied", json!({}));
    };
    let done = run
        .contestants
        .iter()
        .find(|e| e.label == label && e.status == EntryStatus::Done)
        .cloned();
    let (Some(entry), Some(patch)) = (done, read_patch(state, &run, &label)) else {
        return fail(StatusCode::CONFLICT, "arena_patch_missing", json!({}));
    };
    let earlier = run
        .applied
        .as_ref()
        .and_then(|a| read_patch(state, &run, &a.label));
    if adopt.is_some() && earlier.is_some_and(|p| contest_patch_in_place(&root, &p)) {
        return fail(StatusCode::CONFLICT, "arena_already_applied", json!({}));
    }
    for file in &entry.files {
        let target = root.join(file);
        let existing = target
            .ancestors()
            .find(|p| p.exists())
            .unwrap_or(&root)
            .to_path_buf();
        for t in [&target, &existing] {
            if let Err(e) = state.verify_workspace_target(&root, t, adopt.is_none()) {
                return fail(
                    StatusCode::FORBIDDEN,
                    "freeze_boundary_violation",
                    json!({"path": file, "detail": format!("{e:?}")}),
                );
            }
        }
    }
    let conflict = |e: &LaneError| {
        fail(
            StatusCode::CONFLICT,
            if adopt.is_some() {
                "arena_patch_conflict"
            } else {
                "arena_undo_conflict"
            },
            json!({"detail": format!("{e:?}")}),
        )
    };
    let fits = if adopt.is_some() {
        check_contest_patch(&root, &patch)
    } else if contest_patch_in_place(&root, &patch) {
        Ok(())
    } else {
        Err(LaneError::Unsupported("applied_patch_changed"))
    };
    if let Err(e) = fits {
        return conflict(&e);
    }
    let payload = json!({
        "workspace": root, "arena_id": run.arena_id, "label": entry.label, "patch_sha256": entry.patch_sha256
    })
    .to_string();
    let summary = format!(
        "{} {} 的改动，共 {} 个文件",
        if adopt.is_some() { "采用" } else { "撤销" },
        entry.label,
        entry.files.len()
    );
    if let Err(resp) = enforce_thread_permission_gate(state, tool, &summary, &payload, approval_id)
    {
        return resp;
    }
    let seq = OP_SEQ.fetch_add(1, Ordering::Relaxed);
    let checkpoint_id = format!("cp-{}-arena-{seq}", now_epoch_ms());
    let dialogue_seq = state
        .kernel_store
        .lock()
        .ok()
        .and_then(|s| s.latest_message_seq(&ws_id, &thr_id).ok())
        .unwrap_or(0);
    let captured = state.checkpoint_ledger.lock().is_ok_and(|mut l| {
        l.capture_scoped_checkpoint(
            &root,
            checkpoint_id.clone(),
            dialogue_seq,
            checkpoint_scope_key(&ws_id, &thr_id),
        )
        .is_ok()
    });
    // RATIONALE: without a checkpoint the user could not go back, so nothing is applied.
    if !captured {
        return fail(StatusCode::CONFLICT, "checkpoint_failed", json!({}));
    }
    let params = SideEffectIntentParams {
        action_id: format!("{tool}-{}-{seq}", now_epoch_ms()),
        task_id: "task-arena".to_string(),
        root_task_id: "root-arena".to_string(),
        lease_epoch: None,
        expires_at_ms: None,
        estimated_cost_units: 0,
        permission: CapabilityGrant::WorkspaceWrite,
        payload_digest_input: format!("{tool}|{payload}"),
    };
    let action_id = match begin_wal_side_effect(state, &params) {
        Ok(id) => id,
        Err(resp) => return resp,
    };
    let changed = if adopt.is_some() {
        apply_contest_patch(&root, &patch)
    } else {
        revert_contest_patch(&root, &patch)
    };
    if let Err(e) = changed {
        finish_wal_side_effect_err(state, &action_id, &format!("{e:?}"));
        return conflict(&e);
    }
    finish_wal_side_effect_ok(state, &action_id, &params.root_task_id, &params.task_id, 0);
    // RATIONALE: the arena applies a contestant's patch like a model turn, so its checkpoint is sealed the same way for C08.
    if let Ok(mut ledger) = state.checkpoint_ledger.lock() {
        let _ = ledger.seal_checkpoint(&root, &checkpoint_id);
    }
    run.applied = adopt.map(|_| Applied {
        label: entry.label,
        checkpoint_id: checkpoint_id.clone(),
        files: entry.files,
        at_ms: now_epoch_ms(),
    });
    save(state, &run);
    state.emit_push_in_lane(
        OutboxLane::Audit,
        "tool_completed",
        json!({"tool": tool, "action_id": action_id.as_str(), "ok": true}),
    );
    state.emit_push("git_file_changed", json!({"op": tool}));
    state.emit_push(
        "arena_updated",
        json!({"arena_id": run.arena_id, "workspace_id": run.workspace_id, "status": run.status}),
    );
    Json(json!({"ok": true, "run": run, "checkpoint_id": checkpoint_id})).into_response()
}
