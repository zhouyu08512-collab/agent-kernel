use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command as StdCommand;
use std::sync::Arc;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use tokio::sync::RwLock;
use tokio_util::sync::CancellationToken;

use crate::domain::{KernelError, Result};
use crate::fact_bus::FactBus;
use crate::git_workspace::GitWorkspaceManager;
use crate::quota::QuotaLedger;
use crate::quota_sync::sync_live_quotas_for_slots;
use crate::router::{FailoverExecutor, FailoverMode, ProvidersConfig, RoutingRequest};
use crate::setup::{resolve_runtime_assets, resolve_slot_adapter_paths};
use crate::store::sqlite::SqliteStore;
use crate::store::KernelStore;
use crate::worker::{compose_repo_context, SubtaskKind, SubtaskSpec, WorkerContext};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RoleBot {
    pub id: String,
    pub name: String,
    pub avatar: String,
    pub tagline: String,
    pub persona_prompt: String,
    /// One of: "investigate", "verifier_design", "implement", "semantic_review"
    pub subtask_kind: String,
    /// Slot ID ("codex-local", "antigravity-local", "gemini-cloud") or None/"auto"
    #[serde(default)]
    pub preferred_slot: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub reasoning_effort: Option<String>,
    /// Optional bot ID whose last used vendor should be avoided for cross-vendor checking
    #[serde(default)]
    pub avoid_same_vendor_as: Option<String>,
    #[serde(default)]
    pub can_delegate: bool,
    #[serde(default)]
    pub built_in: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatMessage {
    pub id: String,
    pub thread_id: String,
    /// "user" | "assistant" | "system"
    pub role: String,
    pub bot_id: Option<String>,
    pub bot_name: String,
    pub bot_avatar: String,
    pub text: String,
    #[serde(default)]
    pub attachments: Vec<String>,
    #[serde(default)]
    pub slot_used: Option<String>,
    #[serde(default)]
    pub model_used: Option<String>,
    #[serde(default)]
    pub effort_used: Option<String>,
    #[serde(default)]
    pub tokens: Option<u64>,
    #[serde(default)]
    pub checkpoint_sha: Option<String>,
    #[serde(default)]
    pub changed_files: Vec<String>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct StudioRunState {
    pub running: bool,
    pub thread_id: String,
    pub active_bot_id: Option<String>,
    pub active_bot_name: Option<String>,
    pub status_line: String,
    pub started_at: Option<DateTime<Utc>>,
}

pub type StudioRunMap = Arc<RwLock<HashMap<String, StudioRunState>>>;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkspaceFilesPayload {
    pub preview_html_files: Vec<String>,
    pub doc_files: Vec<String>,
    pub upload_files: Vec<String>,
    pub recent_changed: Vec<String>,
}

pub fn default_role_bots() -> Vec<RoleBot> {
    vec![
        RoleBot {
            id: "researcher".into(),
            name: "调研官".into(),
            avatar: "🔍".into(),
            tagline: "产品对比、竞品分析、方案研究与需求澄清".into(),
            persona_prompt: "You are 调研官 (Researcher). Research thoroughly from local workspace context and domain knowledge, compare tradeoffs honestly, write structured findings cleanly into readable markdown docs under `docs/research/` only if explicitly asked to write, otherwise present crisp actionable comparisons directly in chat. Respond in Chinese unless user writes English.".into(),
            subtask_kind: "investigate".into(),
            preferred_slot: Some("antigravity-local".into()),
            model: None,
            reasoning_effort: None,
            avoid_same_vendor_as: None,
            can_delegate: true,
            built_in: true,
        },
        RoleBot {
            id: "architect".into(),
            name: "架构师".into(),
            avatar: "🏛".into(),
            tagline: "系统架构、接口契约与关键技术选型".into(),
            persona_prompt: "You are 架构师 (Architect). Define crisp system boundaries, shared data schemas, module structure, and failure-mode protections directly without bloat. Keep specifications directly readable and minimal. Respond in Chinese unless user writes English.".into(),
            subtask_kind: "verifier_design".into(),
            preferred_slot: Some("codex-local".into()),
            model: None,
            reasoning_effort: None,
            avoid_same_vendor_as: None,
            can_delegate: true,
            built_in: true,
        },
        RoleBot {
            id: "designer".into(),
            name: "设计师".into(),
            avatar: "🎨".into(),
            tagline: "交互原型、高保真界面与视觉参考对齐".into(),
            persona_prompt: "You are 设计师 (UI/UX Designer). Build clean, real interactive web prototypes and UI improvements directly in the repository workspace (for example `design/prototype/index.html` or the active frontend files). Always honor attached reference screenshots (`attachments`), keep real interactive controls instead of static placeholders, and report which files changed. Respond in Chinese unless user writes English.".into(),
            subtask_kind: "implement".into(),
            preferred_slot: Some("antigravity-local".into()),
            model: None,
            reasoning_effort: None,
            avoid_same_vendor_as: None,
            can_delegate: true,
            built_in: true,
        },
        RoleBot {
            id: "engineer".into(),
            name: "工程师".into(),
            avatar: "💻".into(),
            tagline: "前后端功能开发、Bug 修复与实跑测试".into(),
            persona_prompt: "You are 工程师 (Full-Stack Engineer). Implement clean, production-quality code directly in the workspace, run the real build/test commands, and verify edge cases honestly. Never fabricate passes or skip tests. Respond in Chinese unless user writes English.".into(),
            subtask_kind: "implement".into(),
            preferred_slot: Some("codex-local".into()),
            model: None,
            reasoning_effort: None,
            avoid_same_vendor_as: None,
            can_delegate: true,
            built_in: true,
        },
        RoleBot {
            id: "critic".into(),
            name: "验收官".into(),
            avatar: "🧪".into(),
            tagline: "异构独立挑刺、端到端实测与还原度把关".into(),
            persona_prompt: "You are 验收官 (Independent QA & Critic). Inspect recent workspace changes, run real checks/tests, compare UI/behavior against user goals and reference images, and ruthlessly surface concrete defects rather than flattering the implementation. Do not edit application code in this role. Respond in Chinese unless user writes English.".into(),
            subtask_kind: "semantic_review".into(),
            preferred_slot: Some("auto".into()),
            model: None,
            reasoning_effort: None,
            avoid_same_vendor_as: Some("engineer".into()),
            can_delegate: false,
            built_in: true,
        },
    ]
}

/// Builds the fenced `.studio/memories/` recall + active `.studio/skills/` block for a coordinator turn.
pub fn build_studio_context_prompt(repo: &Path, bot_id: &str, user_text: &str) -> String {
    let mem = crate::memory::recall_for_prompt(repo, user_text, Utc::now().date_naive(), 4_000);
    let skills = crate::skills_pkg::load_active_skills_for_bot(repo, bot_id);

    let mut out = String::new();
    if !mem.live_entries.is_empty() || !mem.topic_index.is_empty() {
        out.push_str(&mem.prompt_block);
        out.push('\n');
    }
    if !skills.is_empty() {
        out.push_str("### Active Team Skills\n");
        for sk in skills {
            let trimmed_body: String = sk.body.chars().take(1_200).collect();
            out.push_str(&format!(
                "- **{} (`{}`)**:\n{}\n\n",
                sk.title, sk.id, trimmed_body
            ));
        }
    }
    out
}

fn sanitize_thread_id(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .collect();
    if cleaned.is_empty() {
        "team".to_string()
    } else {
        cleaned
    }
}

fn bots_file_path(repo: &Path) -> PathBuf {
    repo.join(".agent-kernel").join("bots.json")
}

fn chat_file_path(repo: &Path, thread_id: &str) -> PathBuf {
    repo.join(".agent-kernel")
        .join("chats")
        .join(format!("{}.jsonl", sanitize_thread_id(thread_id)))
}

pub fn load_bots(repo: &Path) -> Vec<RoleBot> {
    let path = bots_file_path(repo);
    if path.is_file() {
        if let Ok(raw) = std::fs::read_to_string(&path) {
            if let Ok(parsed) = serde_json::from_str::<Vec<RoleBot>>(&raw) {
                if !parsed.is_empty() {
                    return parsed;
                }
            }
        }
    }
    let defaults = default_role_bots();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(json) = serde_json::to_string_pretty(&defaults) {
        let _ = std::fs::write(&path, json);
    }
    defaults
}

pub fn save_bot(repo: &Path, mut bot: RoleBot) -> Result<Vec<RoleBot>> {
    bot.id = sanitize_thread_id(&bot.id).to_ascii_lowercase();
    if bot.name.trim().is_empty() {
        return Err(KernelError::StoreError("bot name cannot be empty".into()));
    }
    let mut bots = load_bots(repo);
    if let Some(existing) = bots.iter_mut().find(|b| b.id == bot.id) {
        bot.built_in = existing.built_in;
        *existing = bot;
    } else {
        bot.built_in = false;
        bots.push(bot);
    }
    let path = bots_file_path(repo);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| KernelError::StoreError(e.to_string()))?;
    }
    let raw =
        serde_json::to_string_pretty(&bots).map_err(|e| KernelError::StoreError(e.to_string()))?;
    std::fs::write(&path, raw).map_err(|e| KernelError::StoreError(e.to_string()))?;
    Ok(bots)
}

pub fn delete_bot(repo: &Path, id: &str) -> Result<Vec<RoleBot>> {
    let target = sanitize_thread_id(id);
    let mut bots = load_bots(repo);
    let before = bots.len();
    bots.retain(|b| !(b.id == target && !b.built_in));
    if bots.len() == before {
        return Err(KernelError::StoreError(
            "cannot delete built-in role bot (edit it instead) or bot not found".into(),
        ));
    }
    let path = bots_file_path(repo);
    let raw =
        serde_json::to_string_pretty(&bots).map_err(|e| KernelError::StoreError(e.to_string()))?;
    std::fs::write(&path, raw).map_err(|e| KernelError::StoreError(e.to_string()))?;
    Ok(bots)
}

pub fn load_chat_history(repo: &Path, thread_id: &str) -> Vec<ChatMessage> {
    let path = chat_file_path(repo, thread_id);
    let Ok(raw) = std::fs::read_to_string(&path) else {
        return Vec::new();
    };
    raw.lines()
        .filter(|l| !l.trim().is_empty())
        .filter_map(|l| serde_json::from_str::<ChatMessage>(l).ok())
        .collect()
}

pub fn append_chat_message(repo: &Path, msg: &ChatMessage) -> Result<()> {
    let path = chat_file_path(repo, &msg.thread_id);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| KernelError::StoreError(e.to_string()))?;
    }
    let line = serde_json::to_string(msg).map_err(|e| KernelError::StoreError(e.to_string()))?;
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .map_err(|e| KernelError::StoreError(e.to_string()))?;
    writeln!(f, "{line}").map_err(|e| KernelError::StoreError(e.to_string()))?;
    Ok(())
}

pub fn clear_chat_history(repo: &Path, thread_id: &str) -> Result<()> {
    let path = chat_file_path(repo, thread_id);
    if path.exists() {
        std::fs::remove_file(&path).map_err(|e| KernelError::StoreError(e.to_string()))?;
    }
    Ok(())
}

/// Resolves which RoleBots should respond in order:
/// - In a direct bot thread (`thread_id != "team"`), runs that bot first, plus any extra `@bot` tagged.
/// - In `"team"` group chat, runs every `@id` / `@name` mentioned in appearance order; if none tagged,
///   routes automatically to `[researcher]` or `[designer]` / `[engineer]` by clear keywords.
pub fn resolve_mentioned_bots(thread_id: &str, text: &str, bots: &[RoleBot]) -> Vec<RoleBot> {
    let tid = sanitize_thread_id(thread_id);
    let low = text.to_ascii_lowercase();
    let mut chosen: Vec<RoleBot> = Vec::new();

    if tid != "team" {
        if let Some(primary) = bots.iter().find(|b| b.id == tid) {
            chosen.push(primary.clone());
        }
    }

    let mut tagged_positions: Vec<(usize, RoleBot)> = Vec::new();
    for b in bots {
        let mut best_pos: Option<usize> = None;
        for token in [
            format!("@{}", b.id.to_ascii_lowercase()),
            format!("@{}", b.name.to_ascii_lowercase()),
        ] {
            if let Some(pos) = low.find(&token) {
                best_pos = Some(best_pos.map_or(pos, |cur| cur.min(pos)));
            }
        }
        if let Some(pos) = best_pos {
            if !chosen.iter().any(|c| c.id == b.id) {
                tagged_positions.push((pos, b.clone()));
            }
        }
    }
    tagged_positions.sort_by_key(|(pos, _)| *pos);
    for (_, b) in tagged_positions {
        chosen.push(b);
    }

    if chosen.is_empty() {
        if low.contains("ui")
            || low.contains("界面")
            || low.contains("原型")
            || low.contains("设计")
            || low.contains("html")
        {
            if let Some(d) = bots.iter().find(|b| b.id == "designer") {
                chosen.push(d.clone());
            }
        } else if low.contains("调研")
            || low.contains("对比")
            || low.contains("research")
            || low.contains("分析")
        {
            if let Some(r) = bots.iter().find(|b| b.id == "researcher") {
                chosen.push(r.clone());
            }
        } else if low.contains("验收") || low.contains("测试") || low.contains("review") {
            if let Some(c) = bots.iter().find(|b| b.id == "critic") {
                chosen.push(c.clone());
            }
        }
        if chosen.is_empty() {
            if let Some(first) = bots
                .iter()
                .find(|b| b.id == "engineer")
                .or_else(|| bots.first())
            {
                chosen.push(first.clone());
            }
        }
    }
    chosen
}

fn parse_subtask_kind(raw: &str) -> SubtaskKind {
    match raw.trim().to_ascii_lowercase().as_str() {
        "investigate" => SubtaskKind::Investigate,
        "repro" => SubtaskKind::Repro,
        "verifier_design" | "architect" => SubtaskKind::VerifierDesign,
        "ambiguity_hunter" => SubtaskKind::AmbiguityHunter,
        "semantic_review" | "critic" => SubtaskKind::SemanticReview,
        "race_prototype" => SubtaskKind::RacePrototype,
        _ => SubtaskKind::Implement,
    }
}

fn collect_git_dirty_files(repo: &Path) -> Vec<String> {
    let Ok(out) = StdCommand::new("git")
        .args(["status", "--porcelain"])
        .current_dir(repo)
        .output()
    else {
        return Vec::new();
    };
    if !out.status.success() {
        return Vec::new();
    }
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|line| {
            let trimmed = line.trim();
            if trimmed.len() >= 4 {
                let p = line[3..].trim();
                if p.starts_with(".agent-kernel/") {
                    None
                } else {
                    Some(p.to_string())
                }
            } else {
                None
            }
        })
        .collect()
}

pub fn list_workspace_files(repo: &Path) -> WorkspaceFilesPayload {
    let mut preview_html_files = Vec::new();
    let mut doc_files = Vec::new();
    let mut upload_files = Vec::new();

    fn walk(
        dir: &Path,
        root: &Path,
        htmls: &mut Vec<String>,
        docs: &mut Vec<String>,
        depth: usize,
    ) {
        if depth > 5 {
            return;
        }
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let p = entry.path();
            let name = entry.file_name().to_string_lossy().to_string();
            if name == ".git"
                || name == "target"
                || name == "node_modules"
                || name == ".agent-kernel"
                || name.starts_with('.')
            {
                continue;
            }
            if p.is_dir() {
                walk(&p, root, htmls, docs, depth + 1);
            } else if p.is_file() {
                if let Ok(rel) = p.strip_prefix(root) {
                    let s = rel.to_string_lossy().replace('\\', "/");
                    let low = s.to_ascii_lowercase();
                    if low.ends_with(".html") || low.ends_with(".htm") {
                        htmls.push(s);
                    } else if low.ends_with(".md") {
                        docs.push(s);
                    }
                }
            }
        }
    }

    walk(repo, repo, &mut preview_html_files, &mut doc_files, 0);

    // Also include `.agent-kernel/review/` docs and `.agent-kernel/uploads/` references
    let review_dir = repo.join(".agent-kernel").join("review");
    if review_dir.is_dir() {
        walk_ak(
            &review_dir,
            repo,
            &mut preview_html_files,
            &mut doc_files,
            0,
        );
    }
    fn walk_ak(
        dir: &Path,
        root: &Path,
        htmls: &mut Vec<String>,
        docs: &mut Vec<String>,
        depth: usize,
    ) {
        if depth > 4 {
            return;
        }
        if let Ok(entries) = std::fs::read_dir(dir) {
            for entry in entries.flatten() {
                let p = entry.path();
                if p.is_dir() {
                    walk_ak(&p, root, htmls, docs, depth + 1);
                } else if p.is_file() {
                    if let Ok(rel) = p.strip_prefix(root) {
                        let s = rel.to_string_lossy().replace('\\', "/");
                        let low = s.to_ascii_lowercase();
                        if low.ends_with(".html") {
                            htmls.push(s);
                        } else if low.ends_with(".md") {
                            docs.push(s);
                        }
                    }
                }
            }
        }
    }

    let uploads_dir = repo.join(".agent-kernel").join("uploads");
    if let Ok(entries) = std::fs::read_dir(&uploads_dir) {
        for entry in entries.flatten() {
            if entry.path().is_file() {
                if let Ok(rel) = entry.path().strip_prefix(repo) {
                    upload_files.push(rel.to_string_lossy().replace('\\', "/"));
                }
            }
        }
    }

    preview_html_files.sort();
    doc_files.sort();
    upload_files.sort();
    upload_files.reverse();
    let recent_changed = collect_git_dirty_files(repo);

    WorkspaceFilesPayload {
        preview_html_files,
        doc_files,
        upload_files,
        recent_changed,
    }
}

pub fn read_workspace_file(repo: &Path, rel_path: &str) -> Result<String> {
    let trimmed = rel_path.trim().trim_start_matches('/');
    if trimmed.is_empty()
        || trimmed.contains("..")
        || trimmed.starts_with(".git/")
        || trimmed == ".git"
        || trimmed.ends_with(".db")
        || trimmed.ends_with(".db-wal")
        || trimmed.ends_with(".db-shm")
        || trimmed.ends_with(".env")
        || trimmed.contains("/.env")
    {
        return Err(KernelError::StoreError("forbidden file path".into()));
    }
    let canon_repo = repo
        .canonicalize()
        .map_err(|e| KernelError::StoreError(e.to_string()))?;
    let canon_file = repo
        .join(trimmed)
        .canonicalize()
        .map_err(|e| KernelError::NotFound(format!("{trimmed}: {e}")))?;
    if !canon_file.starts_with(&canon_repo) || !canon_file.is_file() {
        return Err(KernelError::StoreError("path outside workspace".into()));
    }
    let bytes = std::fs::read(&canon_file).map_err(|e| KernelError::StoreError(e.to_string()))?;
    let max_bytes = 512 * 1024;
    if bytes.len() > max_bytes {
        Ok(format!(
            "{}\n\n... [Truncated at 512 KiB of {} bytes]",
            String::from_utf8_lossy(&bytes[..max_bytes]),
            bytes.len()
        ))
    } else {
        Ok(String::from_utf8_lossy(&bytes).to_string())
    }
}

fn decode_base64_bytes(input: &str) -> Result<Vec<u8>> {
    let raw = input.split(',').next_back().unwrap_or(input);
    let mut out = Vec::with_capacity(raw.len() * 3 / 4);
    let mut buf: u32 = 0;
    let mut bits: u8 = 0;
    for b in raw.bytes() {
        let val = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' | b'\n' | b'\r' | b' ' | b'\t' => continue,
            _ => return Err(KernelError::StoreError("invalid base64 payload".into())),
        };
        buf = (buf << 6) | (val as u32);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buf >> bits) as u8);
            buf &= (1 << bits) - 1;
        }
    }
    Ok(out)
}

pub fn save_uploaded_attachment(repo: &Path, filename: &str, data_base64: &str) -> Result<String> {
    let bytes = decode_base64_bytes(data_base64)?;
    if bytes.len() > 10 * 1024 * 1024 {
        return Err(KernelError::StoreError(
            "uploaded attachment exceeds 10 MiB limit".into(),
        ));
    }
    let safe_name: String = Path::new(filename)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("attachment.bin")
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let ts = Utc::now().timestamp_millis();
    let rel = format!(".agent-kernel/uploads/{ts}-{safe_name}");
    let abs = repo.join(&rel);
    if let Some(parent) = abs.parent() {
        std::fs::create_dir_all(parent).map_err(|e| KernelError::StoreError(e.to_string()))?;
    }
    std::fs::write(&abs, &bytes).map_err(|e| KernelError::StoreError(e.to_string()))?;
    Ok(rel)
}

pub async fn undo_to_checkpoint(repo: &Path, sha: &str) -> Result<String> {
    let clean_sha = sha.trim();
    if clean_sha.is_empty() || !clean_sha.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(KernelError::GitError("invalid checkpoint sha".into()));
    }
    let out = tokio::process::Command::new("git")
        .args(["reset", "--hard", clean_sha])
        .current_dir(repo)
        .output()
        .await
        .map_err(|e| KernelError::GitError(e.to_string()))?;
    if !out.status.success() {
        return Err(KernelError::GitError(
            String::from_utf8_lossy(&out.stderr).to_string(),
        ));
    }
    Ok(clean_sha.to_string())
}

async fn update_run_state(run_states: &StudioRunMap, repo: &Path, state: StudioRunState) {
    let key = repo.display().to_string();
    let mut guard = run_states.write().await;
    guard.insert(key, state);
}

pub async fn execute_studio_chat_turn(
    repo: PathBuf,
    thread_id: String,
    user_text: String,
    attachments: Vec<String>,
    run_states: StudioRunMap,
) {
    let tid = sanitize_thread_id(&thread_id);
    let bots = load_bots(&repo);
    let target_bots = resolve_mentioned_bots(&tid, &user_text, &bots);
    let history = load_chat_history(&repo, &tid);

    let result: Result<()> = async {
        let ak_dir = repo.join(".agent-kernel");
        tokio::fs::create_dir_all(&ak_dir)
            .await
            .map_err(|e| KernelError::StoreError(e.to_string()))?;
        let db_url = format!("sqlite://{}", ak_dir.join("kernel.db").display());
        let store = Arc::new(SqliteStore::connect(&db_url).await?);
        store.migrate().await?;

        let assets = resolve_runtime_assets(None, &repo)?;
        let cfg = ProvidersConfig::from_file(&assets.config_path)?;
        let slot_models = cfg.slot_model_map();
        let mut slots = cfg.to_provider_slots()?;
        resolve_slot_adapter_paths(&mut slots, &assets);
        for slot in &mut slots {
            let _ = store.sync_slot_config(slot).await;
        }
        let _ = sync_live_quotas_for_slots(store.as_ref(), &slots).await;

        let base_sha = GitWorkspaceManager::head_sha(&repo)
            .await
            .unwrap_or_else(|_| "HEAD".into());
        let studio_task_id = format!("studio-{}", &uuid::Uuid::new_v4().to_string()[..8]);
        let _ = store
            .create_task(
                &studio_task_id,
                &user_text,
                &base_sha,
                vec![],
                vec!["Studio interactive turn".into()],
                serde_json::json!({ "mode": "studio", "thread_id": tid }),
                3,
            )
            .await?;
        let lease = store
            .acquire_or_takeover_lease(&studio_task_id, "studio-coordinator", 600, true)
            .await?;
        let handoff = store.build_handoff_bundle(&studio_task_id).await?;
        let log_dir = ak_dir.join("logs").join(&studio_task_id);
        let exec = FailoverExecutor::new(store.clone(), store.clone(), cfg.router.clone())
            .with_slot_models(slot_models);

        let mut last_vendor_by_bot: HashMap<String, String> = HashMap::new();
        for m in history.iter().rev() {
            if let (Some(ref bid), Some(ref slot_id)) = (&m.bot_id, &m.slot_used) {
                if !last_vendor_by_bot.contains_key(bid) {
                    if let Some(s) = slots.iter().find(|sl| &sl.slot_id == slot_id) {
                        last_vendor_by_bot.insert(bid.clone(), s.vendor.clone());
                    }
                }
            }
        }

        let transcript: String = history
            .iter()
            .rev()
            .take(8)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .map(|m| format!("[{}]: {}", m.bot_name, m.text))
            .collect::<Vec<_>>()
            .join("\n");

        let attach_block = if attachments.is_empty() {
            String::new()
        } else {
            format!(
                "\n\nATTACHED REFERENCE FILES / IMAGES (inspect these files directly if relevant):\n{}",
                attachments
                    .iter()
                    .map(|p| format!("- {}", repo.join(p).display()))
                    .collect::<Vec<_>>()
                    .join("\n")
            )
        };

        for bot in target_bots {
            update_run_state(
                &run_states,
                &repo,
                StudioRunState {
                    running: true,
                    thread_id: tid.clone(),
                    active_bot_id: Some(bot.id.clone()),
                    active_bot_name: Some(format!("{} {}", bot.avatar, bot.name)),
                    status_line: format!("{} {} 正在思考与处理...", bot.avatar, bot.name),
                    started_at: Some(Utc::now()),
                },
            )
            .await;

            let kind = parse_subtask_kind(&bot.subtask_kind);
            let is_writer = matches!(kind, SubtaskKind::Implement | SubtaskKind::RacePrototype);
            let checkpoint_sha = if is_writer {
                GitWorkspaceManager::head_sha(&repo).await.ok()
            } else {
                None
            };

            let before_dirty: Vec<String> = collect_git_dirty_files(&repo);

            let shared_ctx = build_studio_context_prompt(&repo, &bot.id, &user_text);
            let ctx_section = if shared_ctx.trim().is_empty() {
                String::new()
            } else {
                format!("\n\nSHARED STUDIO CONTEXT (.studio/Memories & Active Skills):\n{shared_ctx}")
            };

            let full_prompt = format!(
                "ROLE BOT PERSONA ({name}):\n{persona}{ctx_section}\n\nRECENT CONVERSATION TRANSCRIPT:\n{transcript}\n\nCURRENT USER MESSAGE:\n{user_text}{attach_block}",
                name = bot.name,
                persona = bot.persona_prompt,
            );

            let subtask_id = format!("chat-{}-{}", bot.id, &uuid::Uuid::new_v4().to_string()[..6]);
            let ctx = WorkerContext {
                task_id: studio_task_id.clone(),
                spec_rev: 1,
                raw_user_prompt: full_prompt.clone(),
                subtask: SubtaskSpec {
                    id: subtask_id.clone(),
                    kind,
                    description: full_prompt,
                    depends_on: vec![],
                    hypothesis_id: None,
                    race_group: None,
                    needs_worktree: false,
                    worker_override: None,
                },
                repo_path: repo.clone(),
                worktree_path: if is_writer { Some(repo.clone()) } else { None },
                handoff: handoff.clone(),
                policy_text: compose_repo_context(&repo, Some(&assets.policies_dir), kind),
                fact_bus: FactBus::new(16),
            };

            let mut req = RoutingRequest::for_subtask(&studio_task_id, &subtask_id, kind);
            req.allow_subscription_slots = true;
            req.allow_downgrade = true;
            req.failover_mode = FailoverMode::PeerTierFailover;
            req.requested_model = bot.model.clone();
            req.reasoning_effort = bot.reasoning_effort.clone();
            if let Some(ref pref) = bot.preferred_slot {
                let p = pref.trim();
                if !p.is_empty() && p != "auto" {
                    req.pin_slot_or_vendor = Some(p.to_string());
                }
            }
            if let Some(ref avoid_bot) = bot.avoid_same_vendor_as {
                if let Some(v) = last_vendor_by_bot.get(avoid_bot) {
                    req.avoid_vendor = Some(v.clone());
                }
            }

            let run_res = exec
                .run_with_failover(
                    &ctx,
                    req,
                    lease.epoch,
                    &log_dir,
                    CancellationToken::new(),
                )
                .await;

            match run_res {
                Ok(report) => {
                    if let Some(s) = slots.iter().find(|sl| sl.slot_id == report.final_slot_id) {
                        last_vendor_by_bot.insert(bot.id.clone(), s.vendor.clone());
                    }
                    let after_dirty = collect_git_dirty_files(&repo);
                    let changed_files: Vec<String> = after_dirty
                        .into_iter()
                        .filter(|f| !before_dirty.contains(f) || is_writer)
                        .collect();
                    let _ = sync_live_quotas_for_slots(store.as_ref(), &slots).await;

                    let reply = ChatMessage {
                        id: uuid::Uuid::new_v4().to_string(),
                        thread_id: tid.clone(),
                        role: "assistant".into(),
                        bot_id: Some(bot.id.clone()),
                        bot_name: bot.name.clone(),
                        bot_avatar: bot.avatar.clone(),
                        text: if report.output.summary.trim().is_empty() {
                            "已完成操作，请查看右侧工作区预览或文件变化。".into()
                        } else {
                            report.output.summary
                        },
                        attachments: vec![],
                        slot_used: Some(report.final_slot_id),
                        model_used: report.model_info.actual_model,
                        effort_used: report.model_info.reasoning_effort,
                        tokens: Some(report.total_tokens_spent),
                        checkpoint_sha,
                        changed_files,
                        created_at: Utc::now(),
                    };
                    let _ = append_chat_message(&repo, &reply);
                }
                Err(err) => {
                    let err_msg = ChatMessage {
                        id: uuid::Uuid::new_v4().to_string(),
                        thread_id: tid.clone(),
                        role: "system".into(),
                        bot_id: Some(bot.id.clone()),
                        bot_name: bot.name.clone(),
                        bot_avatar: "⚠️".into(),
                        text: format!("执行中断：{err}"),
                        attachments: vec![],
                        slot_used: None,
                        model_used: None,
                        effort_used: None,
                        tokens: None,
                        checkpoint_sha,
                        changed_files: vec![],
                        created_at: Utc::now(),
                    };
                    let _ = append_chat_message(&repo, &err_msg);
                }
            }
        }
        Ok(())
    }
    .await;

    if let Err(err) = result {
        let sys_msg = ChatMessage {
            id: uuid::Uuid::new_v4().to_string(),
            thread_id: tid.clone(),
            role: "system".into(),
            bot_id: None,
            bot_name: "Studio".into(),
            bot_avatar: "⚠️".into(),
            text: format!("Studio 启动会话失败：{err}"),
            attachments: vec![],
            slot_used: None,
            model_used: None,
            effort_used: None,
            tokens: None,
            checkpoint_sha: None,
            changed_files: vec![],
            created_at: Utc::now(),
        };
        let _ = append_chat_message(&repo, &sys_msg);
    }

    update_run_state(
        &run_states,
        &repo,
        StudioRunState {
            running: false,
            thread_id: tid,
            active_bot_id: None,
            active_bot_name: None,
            status_line: String::new(),
            started_at: None,
        },
    )
    .await;
}
