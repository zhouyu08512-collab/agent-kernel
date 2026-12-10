use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use async_trait::async_trait;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio_util::sync::CancellationToken;

use crate::domain::{HandoffBundle, KernelError, Result, SourcedClaim, UsageStats, WipSnapshot};
use crate::fact_bus::{FactBus, FactEvent};

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SubtaskKind {
    Investigate,
    Repro,
    VerifierDesign,
    AmbiguityHunter,
    Implement,
    RacePrototype,
    SemanticReview,
}

impl SubtaskKind {
    pub fn policy_filename(&self) -> &'static str {
        match self {
            Self::Investigate | Self::Repro => "investigator.md",
            Self::AmbiguityHunter => "ambiguity_hunter.md",
            Self::VerifierDesign => "verifier_designer.md",
            Self::Implement | Self::RacePrototype => "implementer.md",
            Self::SemanticReview => "reviewer.md",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SubtaskSpec {
    pub id: String,
    pub kind: SubtaskKind,
    pub description: String,
    pub depends_on: Vec<String>,
    pub hypothesis_id: Option<String>,
    pub race_group: Option<String>,
    pub needs_worktree: bool,
    pub worker_override: Option<String>,
}

#[derive(Clone)]
pub struct WorkerContext {
    pub task_id: String,
    pub spec_rev: i64,
    pub raw_user_prompt: String,
    pub subtask: SubtaskSpec,
    pub repo_path: PathBuf,
    pub worktree_path: Option<PathBuf>,
    pub handoff: HandoffBundle,
    pub policy_text: String,
    pub fact_bus: FactBus,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct WorkerOutput {
    pub summary: String,
    pub candidate_sha: Option<String>,
    pub claims: Vec<SourcedClaim>,
    pub proposed_subtasks: Vec<SubtaskSpec>,
}

#[async_trait]
pub trait AgentWorker: Send + Sync {
    fn worker_id(&self) -> &str;
    async fn execute(&self, ctx: WorkerContext, cancel: CancellationToken) -> Result<WorkerOutput>;
}

/// Safe environment allowlist passed to external coding agent subprocesses.
/// Credentials/secrets (e.g. PROD_API_KEY, AWS_SECRET_ACCESS_KEY) are scrubbed
/// so the worker physically cannot bypass EffectBroker.
const SAFE_ENV_ALLOWLIST: &[&str] = &["PATH", "HOME", "TMPDIR", "TERM", "LANG", "USER"];

/// Drives any external CLI coding agent (Claude Code, Codex CLI, Gemini CLI,
/// or custom scripts) via JSON stdin/stdout while enforcing credential scrubbing
/// and deterministic cancellation.
#[derive(Debug, Clone)]
pub struct SubprocessAgentWorker {
    id: String,
    program: String,
    args: Vec<String>,
}

impl SubprocessAgentWorker {
    pub fn new(id: impl Into<String>, program: impl Into<String>, args: Vec<String>) -> Self {
        Self {
            id: id.into(),
            program: program.into(),
            args,
        }
    }
}

#[derive(Serialize)]
struct SubprocessInputPayload<'a> {
    task_id: &'a str,
    spec_rev: i64,
    raw_user_prompt: &'a str,
    subtask: &'a SubtaskSpec,
    worktree_path: Option<&'a PathBuf>,
    policy_text: &'a str,
    handoff: &'a HandoffBundle,
}

#[async_trait]
impl AgentWorker for SubprocessAgentWorker {
    fn worker_id(&self) -> &str {
        &self.id
    }

    async fn execute(&self, ctx: WorkerContext, cancel: CancellationToken) -> Result<WorkerOutput> {
        let mut cmd = Command::new(&self.program);
        cmd.args(&self.args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .env_clear();

        if let Some(ref wt) = ctx.worktree_path {
            cmd.current_dir(wt);
        } else {
            cmd.current_dir(&ctx.repo_path);
        }

        for key in SAFE_ENV_ALLOWLIST {
            if let Ok(val) = std::env::var(key) {
                cmd.env(key, val);
            }
        }

        let mut child = cmd
            .spawn()
            .map_err(|e| KernelError::WorkerError(format!("spawn '{}': {e}", self.program)))?;

        let payload = SubprocessInputPayload {
            task_id: &ctx.task_id,
            spec_rev: ctx.spec_rev,
            raw_user_prompt: &ctx.raw_user_prompt,
            subtask: &ctx.subtask,
            worktree_path: ctx.worktree_path.as_ref(),
            policy_text: &ctx.policy_text,
            handoff: &ctx.handoff,
        };
        let payload_bytes =
            serde_json::to_vec(&payload).map_err(|e| KernelError::WorkerError(e.to_string()))?;

        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(&payload_bytes).await;
            let _ = stdin.shutdown().await;
        }

        // Wait for either completion or cancellation, killing the child process cleanly if cancelled.
        let stdout_pipe = child.stdout.take();
        let stderr_pipe = child.stderr.take();

        tokio::select! {
            _ = cancel.cancelled() => {
                let _ = child.kill().await;
                let _ = child.wait().await;
                Err(KernelError::WorkerError(format!(
                    "subtask '{}' cancelled by FactBus preemption",
                    ctx.subtask.id
                )))
            }
            status_res = child.wait() => {
                let status = status_res.map_err(|e| KernelError::WorkerError(e.to_string()))?;
                let mut stdout_buf = Vec::new();
                if let Some(mut out) = stdout_pipe {
                    use tokio::io::AsyncReadExt;
                    let _ = out.read_to_end(&mut stdout_buf).await;
                }
                let mut stderr_buf = Vec::new();
                if let Some(mut err) = stderr_pipe {
                    use tokio::io::AsyncReadExt;
                    let _ = err.read_to_end(&mut stderr_buf).await;
                }

                let stdout_str = String::from_utf8_lossy(&stdout_buf).trim().to_string();
                let stderr_str = String::from_utf8_lossy(&stderr_buf).trim().to_string();

                if !status.success() {
                    return Err(KernelError::WorkerError(format!(
                        "worker '{}' exited with {}: {}",
                        self.id, status, stderr_str
                    )));
                }

                if let Ok(parsed) = serde_json::from_str::<WorkerOutput>(&stdout_str) {
                    Ok(parsed)
                } else {
                    Ok(WorkerOutput {
                        summary: stdout_str,
                        candidate_sha: None,
                        claims: Vec::new(),
                        proposed_subtasks: Vec::new(),
                    })
                }
            }
        }
    }
}

pub fn load_policy_text(policies_dir: Option<&std::path::Path>, kind: SubtaskKind) -> String {
    if let Some(dir) = policies_dir {
        let path = dir.join(kind.policy_filename());
        if let Ok(text) = std::fs::read_to_string(&path) {
            return text;
        }
    }
    format!(
        "Default policy for {:?}: read raw_user_prompt directly and emit sourced claims.",
        kind
    )
}

/// Automatically discovers and composes the progressive context bundle for a worker:
/// global role policy + repo `AGENTS.md` + `docs/repository-map.md` + optional
/// project-local role override `.agent-kernel/roles/<role>.md`.
pub fn compose_repo_context(
    repo_path: &std::path::Path,
    policies_dir: Option<&std::path::Path>,
    kind: SubtaskKind,
) -> String {
    let mut parts = vec![load_policy_text(policies_dir, kind)];

    for (label, rel) in [
        ("Repo AGENTS.md", "AGENTS.md"),
        ("Repository Map", "docs/repository-map.md"),
    ] {
        let p = repo_path.join(rel);
        if let Ok(txt) = std::fs::read_to_string(&p) {
            parts.push(format!("## {label}\n{txt}"));
        }
    }

    let local_override = repo_path
        .join(".agent-kernel/roles")
        .join(kind.policy_filename());
    if let Ok(txt) = std::fs::read_to_string(&local_override) {
        parts.push(format!("## Project Role Override\n{txt}"));
    }

    parts.join("\n\n")
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct ResolvedModelInfo {
    #[serde(default)]
    pub requested_model: Option<String>,
    #[serde(default)]
    pub actual_model: Option<String>,
    #[serde(default)]
    pub reasoning_effort: Option<String>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RateLimitKind {
    RpmBurst,
    WindowExhausted,
    QuotaExhausted,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum AdapterEvent {
    Heartbeat,
    Progress {
        message: String,
    },
    ModelResolved {
        #[serde(default)]
        requested_model: Option<String>,
        #[serde(default)]
        actual_model: Option<String>,
        #[serde(default)]
        reasoning_effort: Option<String>,
    },
    Usage {
        input_tokens: u64,
        output_tokens: u64,
        #[serde(default)]
        cached_tokens: u64,
    },
    Claim {
        claim: SourcedClaim,
    },
    RateLimited {
        kind: RateLimitKind,
        retry_after_secs: Option<u64>,
        message: String,
    },
    NetworkError {
        message: String,
    },
    Done {
        summary: String,
        candidate_sha: Option<String>,
        #[serde(default)]
        claims: Vec<SourcedClaim>,
    },
}

#[derive(Debug, Clone)]
pub enum AdapterOutcome {
    Completed {
        output: WorkerOutput,
        usage: UsageStats,
        raw_log_path: PathBuf,
    },
    RateLimited {
        kind: RateLimitKind,
        retry_after_secs: Option<u64>,
        message: String,
        usage: UsageStats,
        raw_log_path: PathBuf,
    },
    NetworkOffline {
        message: String,
        usage: UsageStats,
        raw_log_path: PathBuf,
    },
    Stalled {
        idle_secs: u64,
        usage: UsageStats,
        raw_log_path: PathBuf,
    },
    Cancelled {
        usage: UsageStats,
        raw_log_path: PathBuf,
    },
    Failed {
        error: String,
        usage: UsageStats,
        raw_log_path: PathBuf,
    },
}

#[derive(Debug, Clone)]
pub struct AdapterRunResult {
    pub pgid: Option<i32>,
    pub model_info: ResolvedModelInfo,
    pub outcome: AdapterOutcome,
}

#[async_trait]
pub trait HeartbeatRenewHook: Send + Sync {
    async fn on_heartbeat(&self);
}

#[derive(Serialize)]
struct AdapterInputPayload<'a> {
    task_id: &'a str,
    spec_rev: i64,
    raw_user_prompt: &'a str,
    subtask: &'a SubtaskSpec,
    worktree_path: Option<&'a PathBuf>,
    policy_text: &'a str,
    handoff: &'a HandoffBundle,
    wip_snapshot: Option<&'a WipSnapshot>,
}

/// Sends SIGKILL to the entire process group `pgid` and polls until the kernel
/// reports `ESRCH`, guaranteeing no descendant processes (test servers, file
/// locks, sleep processes) outlive preemption or stall kill.
pub async fn kill_process_group_and_wait(pgid: Option<i32>) {
    #[cfg(unix)]
    if let Some(id) = pgid {
        if id > 0 {
            unsafe {
                libc::killpg(id, libc::SIGKILL);
            }
            for _ in 0..500 {
                let rc = unsafe { libc::killpg(id, 0) };
                if rc == -1 && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }
    }
    #[cfg(not(unix))]
    let _ = pgid;
}

/// Runs an external JSONL adapter inside an isolated session/process group with:
/// - `env_clear()` + safe allowlist + single-slot config only
/// - Configurable Watchdog idle timeout (default >= 180s) reset by `Heartbeat`/`Progress`
/// - Reservation heartbeat renewal callback on `Heartbeat`/`Progress`
/// - Full process-group `killpg` on stall, cancellation, or rate-limit termination
#[derive(Debug, Clone)]
pub struct JsonlAdapterRunner {
    pub program: String,
    pub args: Vec<String>,
    pub slot_env: Vec<(String, String)>,
    pub stall_timeout: Duration,
}

impl JsonlAdapterRunner {
    pub fn new(
        program: impl Into<String>,
        args: Vec<String>,
        slot_env: Vec<(String, String)>,
        stall_timeout: Duration,
    ) -> Self {
        Self {
            program: program.into(),
            args,
            slot_env,
            stall_timeout,
        }
    }

    pub async fn run(
        &self,
        ctx: &WorkerContext,
        wip_snapshot: Option<&WipSnapshot>,
        raw_log_path: PathBuf,
        cancel: CancellationToken,
        heartbeat_hook: Option<&dyn HeartbeatRenewHook>,
    ) -> Result<AdapterRunResult> {
        if let Some(parent) = raw_log_path.parent() {
            tokio::fs::create_dir_all(parent)
                .await
                .map_err(|e| KernelError::WorkerError(e.to_string()))?;
        }

        let mut cmd = Command::new(&self.program);
        cmd.args(&self.args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .env_clear();

        if let Some(ref wt) = ctx.worktree_path {
            cmd.current_dir(wt);
        } else {
            cmd.current_dir(&ctx.repo_path);
        }

        for key in SAFE_ENV_ALLOWLIST {
            if let Ok(val) = std::env::var(key) {
                cmd.env(key, val);
            }
        }
        for (k, v) in &self.slot_env {
            cmd.env(k, v);
        }

        #[cfg(unix)]
        unsafe {
            cmd.pre_exec(|| {
                if libc::setsid() == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }

        let mut child = cmd
            .spawn()
            .map_err(|e| KernelError::WorkerError(format!("spawn '{}': {e}", self.program)))?;
        let pgid = child.id().map(|pid| pid as i32);

        let payload = AdapterInputPayload {
            task_id: &ctx.task_id,
            spec_rev: ctx.spec_rev,
            raw_user_prompt: &ctx.raw_user_prompt,
            subtask: &ctx.subtask,
            worktree_path: ctx.worktree_path.as_ref(),
            policy_text: &ctx.policy_text,
            handoff: &ctx.handoff,
            wip_snapshot,
        };
        let payload_bytes =
            serde_json::to_vec(&payload).map_err(|e| KernelError::WorkerError(e.to_string()))?;

        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(&payload_bytes).await;
            let _ = stdin.shutdown().await;
        }

        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| KernelError::WorkerError("missing adapter stdout".into()))?;
        let stderr = child.stderr.take();

        let stderr_task = tokio::spawn(async move {
            let mut buf = Vec::new();
            if let Some(mut err) = stderr {
                let _ = err.read_to_end(&mut buf).await;
            }
            String::from_utf8_lossy(&buf).trim().to_string()
        });

        let mut lines = BufReader::new(stdout).lines();
        let mut raw_log = String::new();
        let mut usage = UsageStats::default();
        let mut collected_claims: Vec<SourcedClaim> = Vec::new();
        let mut done_output: Option<WorkerOutput> = None;
        let mut rate_limit_hit: Option<(RateLimitKind, Option<u64>, String)> = None;
        let mut network_error_hit: Option<String> = None;
        let mut model_info = ResolvedModelInfo {
            requested_model: self
                .slot_env
                .iter()
                .find(|(k, _)| k == "AGENT_KERNEL_MODEL")
                .map(|(_, v)| v.clone()),
            actual_model: None,
            reasoning_effort: self
                .slot_env
                .iter()
                .find(|(k, _)| k == "AGENT_KERNEL_REASONING_EFFORT")
                .map(|(_, v)| v.clone()),
        };

        let watchdog = tokio::time::sleep(self.stall_timeout);
        tokio::pin!(watchdog);

        loop {
            tokio::select! {
                _ = cancel.cancelled() => {
                    kill_process_group_and_wait(pgid).await;
                    let _ = child.wait().await;
                    let _ = tokio::fs::write(&raw_log_path, raw_log.as_bytes()).await;
                    return Ok(AdapterRunResult {
                        pgid,
                        model_info,
                        outcome: AdapterOutcome::Cancelled { usage, raw_log_path },
                    });
                }
                _ = &mut watchdog => {
                    kill_process_group_and_wait(pgid).await;
                    let _ = child.wait().await;
                    let _ = tokio::fs::write(&raw_log_path, raw_log.as_bytes()).await;
                    return Ok(AdapterRunResult {
                        pgid,
                        model_info,
                        outcome: AdapterOutcome::Stalled {
                            idle_secs: self.stall_timeout.as_secs(),
                            usage,
                            raw_log_path,
                        },
                    });
                }
                line_res = lines.next_line() => {
                    match line_res {
                        Ok(Some(line)) => {
                            watchdog.as_mut().reset(tokio::time::Instant::now() + self.stall_timeout);
                            raw_log.push_str(&line);
                            raw_log.push('\n');

                            let trimmed = line.trim();
                            if trimmed.is_empty() {
                                continue;
                            }
                            if let Ok(evt) = serde_json::from_str::<AdapterEvent>(trimmed) {
                                match evt {
                                    AdapterEvent::Heartbeat | AdapterEvent::Progress { .. } => {
                                        if let Some(hook) = heartbeat_hook {
                                            hook.on_heartbeat().await;
                                        }
                                    }
                                    AdapterEvent::ModelResolved {
                                        requested_model,
                                        actual_model,
                                        reasoning_effort,
                                    } => {
                                        if requested_model.is_some() {
                                            model_info.requested_model = requested_model;
                                        }
                                        if actual_model.is_some() {
                                            model_info.actual_model = actual_model;
                                        }
                                        if reasoning_effort.is_some() {
                                            model_info.reasoning_effort = reasoning_effort;
                                        }
                                    }
                                    AdapterEvent::Usage { input_tokens, output_tokens, cached_tokens } => {
                                        usage.input_tokens = usage.input_tokens.saturating_add(input_tokens);
                                        usage.output_tokens = usage.output_tokens.saturating_add(output_tokens);
                                        usage.cached_tokens = usage.cached_tokens.saturating_add(cached_tokens);
                                    }
                                    AdapterEvent::Claim { claim } => {
                                        ctx.fact_bus.publish(FactEvent::DiscoveryPublished {
                                            subtask_id: ctx.subtask.id.clone(),
                                            claim: claim.clone(),
                                            timestamp: Utc::now(),
                                        }).await;
                                        collected_claims.push(claim);
                                    }
                                    AdapterEvent::RateLimited { kind, retry_after_secs, message } => {
                                        rate_limit_hit = Some((kind, retry_after_secs, message));
                                        break;
                                    }
                                    AdapterEvent::NetworkError { message } => {
                                        network_error_hit = Some(message);
                                        break;
                                    }
                                    AdapterEvent::Done { summary, candidate_sha, mut claims } => {
                                        collected_claims.append(&mut claims);
                                        done_output = Some(WorkerOutput {
                                            summary,
                                            candidate_sha,
                                            claims: std::mem::take(&mut collected_claims),
                                            proposed_subtasks: vec![],
                                        });
                                        break;
                                    }
                                }
                            }
                        }
                        Ok(None) => break,
                        Err(e) => {
                            kill_process_group_and_wait(pgid).await;
                            let _ = child.wait().await;
                            let _ = tokio::fs::write(&raw_log_path, raw_log.as_bytes()).await;
                            return Ok(AdapterRunResult {
                                pgid,
                                model_info,
                                outcome: AdapterOutcome::Failed {
                                    error: format!("stdout read error: {e}"),
                                    usage,
                                    raw_log_path,
                                },
                            });
                        }
                    }
                }
            }
        }

        if rate_limit_hit.is_some() || network_error_hit.is_some() {
            kill_process_group_and_wait(pgid).await;
        }
        let status = child
            .wait()
            .await
            .map_err(|e| KernelError::WorkerError(e.to_string()))?;
        let stderr_str = stderr_task.await.unwrap_or_default();
        if !stderr_str.is_empty() {
            raw_log.push_str("[stderr] ");
            raw_log.push_str(&stderr_str);
            raw_log.push('\n');
        }
        let _ = tokio::fs::write(&raw_log_path, raw_log.as_bytes()).await;

        if let Some(message) = network_error_hit {
            return Ok(AdapterRunResult {
                pgid,
                model_info,
                outcome: AdapterOutcome::NetworkOffline {
                    message,
                    usage,
                    raw_log_path,
                },
            });
        }

        if let Some((kind, retry_after_secs, message)) = rate_limit_hit {
            return Ok(AdapterRunResult {
                pgid,
                model_info,
                outcome: AdapterOutcome::RateLimited {
                    kind,
                    retry_after_secs,
                    message,
                    usage,
                    raw_log_path,
                },
            });
        }

        if let Some(output) = done_output {
            return Ok(AdapterRunResult {
                pgid,
                model_info,
                outcome: AdapterOutcome::Completed {
                    output,
                    usage,
                    raw_log_path,
                },
            });
        }

        if status.success() {
            return Ok(AdapterRunResult {
                pgid,
                model_info,
                outcome: AdapterOutcome::Completed {
                    output: WorkerOutput {
                        summary: raw_log.trim().to_string(),
                        candidate_sha: None,
                        claims: collected_claims,
                        proposed_subtasks: vec![],
                    },
                    usage,
                    raw_log_path,
                },
            });
        }

        Ok(AdapterRunResult {
            pgid,
            model_info,
            outcome: AdapterOutcome::Failed {
                error: format!("adapter exited with {}: {}", status, stderr_str),
                usage,
                raw_log_path,
            },
        })
    }
}
