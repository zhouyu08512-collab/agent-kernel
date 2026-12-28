use crate::acp_write_tools::{
    studio_prefixed_tool, DELETE, DESKTOP_TASK, EDIT, MOVE, RUN_COMMAND, WRITE,
};
use crate::live_adapters::{FileChangeProposal, WriteProposal};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use studio_seams::ProviderProtocol;

const MAX_STEPS: usize = 200;
const MAX_FILES: usize = 50;
const MAX_TEXT_CHARS: usize = 400;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActivityKind {
    Thinking,
    Command,
    Read,
    FileChange,
    Search,
    Tool,
    Permission,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActivityStatus {
    Running,
    Completed,
    Failed,
    Declined,
    Interrupted,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActivityFileChange {
    pub path: String,
    pub change: String,
    pub added: u64,
    pub removed: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActivityStep {
    pub step_id: String,
    pub kind: ActivityKind,
    pub status: ActivityStatus,
    pub title: String,
    pub detail: Option<String>,
    pub files: Vec<ActivityFileChange>,
    pub started_at_ms: u64,
    pub duration_ms: Option<u64>,
}

#[derive(Debug)]
pub struct ActivityTracker {
    protocol: ProviderProtocol,
    steps: Vec<ActivityStep>,
    open_thinking: Option<usize>,
    thinking_streamed: bool,
    thinking_count: u64,
    dropped_steps: u64,
}

struct Patch {
    kind: ActivityKind,
    status: ActivityStatus,
    title: Option<String>,
    detail: Option<String>,
    files: Vec<ActivityFileChange>,
}

fn clip(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.chars().count() <= MAX_TEXT_CHARS {
        return trimmed.to_string();
    }
    let mut out: String = trimmed.chars().take(MAX_TEXT_CHARS).collect();
    out.push('…');
    out
}

fn text_at<'a>(v: &'a Value, pointer: &str) -> Option<&'a str> {
    v.pointer(pointer)
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
}

fn line_count(text: &str) -> u64 {
    text.lines().count() as u64
}

fn count_unified_diff(diff: &str, change: &str) -> (u64, u64) {
    if !diff.lines().any(|l| l.starts_with("@@")) {
        // RATIONALE: Codex sends full file content instead of hunks for added and deleted files.
        return match change {
            "add" => (line_count(diff), 0),
            "delete" => (0, line_count(diff)),
            _ => (0, 0),
        };
    }
    let mut added = 0;
    let mut removed = 0;
    for line in diff.lines() {
        if line.starts_with('+') && !line.starts_with("+++") {
            added += 1;
        } else if line.starts_with('-') && !line.starts_with("---") {
            removed += 1;
        }
    }
    (added, removed)
}

fn count_text_replacement(old: &str, new: &str) -> (u64, u64) {
    let a: Vec<&str> = old.lines().collect();
    let b: Vec<&str> = new.lines().collect();
    let prefix = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let suffix = a[prefix..]
        .iter()
        .rev()
        .zip(b[prefix..].iter().rev())
        .take_while(|(x, y)| x == y)
        .count();
    (
        (b.len() - prefix - suffix) as u64,
        (a.len() - prefix - suffix) as u64,
    )
}

fn codex_status(raw: Option<&str>, finished: bool) -> ActivityStatus {
    match raw {
        Some("failed") => ActivityStatus::Failed,
        Some("declined") => ActivityStatus::Declined,
        Some("completed") => ActivityStatus::Completed,
        _ if finished => ActivityStatus::Completed,
        _ => ActivityStatus::Running,
    }
}

fn codex_patch(item: &Value, finished: bool) -> Option<Patch> {
    let status = codex_status(item.get("status").and_then(Value::as_str), finished);
    let kind_name = item.get("type").and_then(Value::as_str)?;
    let mut patch = Patch {
        kind: ActivityKind::Tool,
        status,
        title: None,
        detail: None,
        files: Vec::new(),
    };
    match kind_name {
        "reasoning" => {
            patch.kind = ActivityKind::Thinking;
            patch.detail = item.get("summary").and_then(Value::as_array).map(|parts| {
                parts
                    .iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join("\n")
            });
        }
        "commandExecution" => {
            patch.kind = ActivityKind::Command;
            patch.title = text_at(item, "/command").map(str::to_string);
            let actions = item
                .get("commandActions")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let reads: Vec<ActivityFileChange> = actions
                .iter()
                .filter(|a| a.get("type").and_then(Value::as_str) == Some("read"))
                .filter_map(|a| text_at(a, "/path").or_else(|| text_at(a, "/name")))
                .map(read_entry)
                .collect();
            if !reads.is_empty() && reads.len() == actions.len() {
                patch.kind = ActivityKind::Read;
            }
            patch.files = reads;
            if let Some(code) = item.get("exitCode").and_then(Value::as_i64) {
                patch.detail = Some(format!("exit {code}"));
                if code != 0 && patch.status == ActivityStatus::Completed {
                    patch.status = ActivityStatus::Failed;
                }
            }
        }
        "fileChange" => {
            patch.kind = ActivityKind::FileChange;
            patch.files = item
                .get("changes")
                .and_then(Value::as_array)
                .map(|list| list.iter().filter_map(codex_file_change).collect())
                .unwrap_or_default();
        }
        "mcpToolCall" => {
            patch.title = Some(format!(
                "{} / {}",
                text_at(item, "/server").unwrap_or("mcp"),
                text_at(item, "/tool").unwrap_or("tool")
            ));
            patch.detail = text_at(item, "/error/message").map(str::to_string);
        }
        "dynamicToolCall" | "collabAgentToolCall" => {
            patch.title = text_at(item, "/tool").map(str::to_string);
        }
        "webSearch" => {
            patch.kind = ActivityKind::Search;
            patch.title = text_at(item, "/query").map(str::to_string);
        }
        _ => return None,
    }
    Some(patch)
}

fn read_entry(path: &str) -> ActivityFileChange {
    ActivityFileChange {
        path: path.to_string(),
        change: "read".to_string(),
        added: 0,
        removed: 0,
    }
}

fn codex_file_change(change: &Value) -> Option<ActivityFileChange> {
    let path = text_at(change, "/path")?;
    let kind = text_at(change, "/kind/type").unwrap_or("update");
    let diff = change.get("diff").and_then(Value::as_str).unwrap_or("");
    let (added, removed) = count_unified_diff(diff, kind);
    Some(ActivityFileChange {
        path: path.to_string(),
        change: kind.to_string(),
        added,
        removed,
    })
}

fn acp_patch(update: &Value) -> Patch {
    let studio_name = text_at(update, "/name").and_then(studio_prefixed_tool);
    let written = studio_target(update);
    let kind = match studio_name {
        Some(RUN_COMMAND) => ActivityKind::Command,
        Some(EDIT | WRITE | DELETE | MOVE) => ActivityKind::FileChange,
        Some(DESKTOP_TASK) => ActivityKind::Tool,
        _ => match update.get("kind").and_then(Value::as_str) {
            Some("execute") => ActivityKind::Command,
            Some("edit" | "delete" | "move") => ActivityKind::FileChange,
            Some("read") => ActivityKind::Read,
            Some("search" | "fetch") => ActivityKind::Search,
            _ => ActivityKind::Tool,
        },
    };
    let status = match update.get("status").and_then(Value::as_str) {
        Some("completed") => ActivityStatus::Completed,
        Some("failed") => ActivityStatus::Failed,
        _ => ActivityStatus::Running,
    };
    let mut files: Vec<ActivityFileChange> = update
        .get("content")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|c| c.get("type").and_then(Value::as_str) == Some("diff"))
        .filter_map(|c| {
            let old = c.get("oldText").and_then(Value::as_str);
            let new = c.get("newText").and_then(Value::as_str).unwrap_or("");
            let (added, removed) = count_text_replacement(old.unwrap_or(""), new);
            Some(ActivityFileChange {
                path: text_at(c, "/path")?.to_string(),
                change: if old.is_some() { "update" } else { "add" }.to_string(),
                added,
                removed,
            })
        })
        .collect();
    if files.is_empty() && kind == ActivityKind::Read {
        files = update
            .get("locations")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|l| text_at(l, "/path").map(read_entry))
            .collect();
    }
    Patch {
        kind,
        status,
        title: written
            .or_else(|| text_at(update, "/title"))
            .map(str::to_string),
        detail: None,
        files,
    }
}

// RATIONALE: to the vendor these are nameless outside tools; to the person they are what the model does to a file or command.
fn studio_target(call: &Value) -> Option<&str> {
    match studio_prefixed_tool(text_at(call, "/name")?)? {
        RUN_COMMAND => text_at(call, "/rawInput/command"),
        MOVE => text_at(call, "/rawInput/to_path").or_else(|| text_at(call, "/rawInput/from_path")),
        DESKTOP_TASK => text_at(call, "/rawInput/target"),
        _ => text_at(call, "/rawInput/path"),
    }
}

fn claude_tool_patch(name: &str, input: &Value) -> Patch {
    if let Some(studio_name) = studio_prefixed_tool(name) {
        return match studio_name {
            RUN_COMMAND => Patch {
                kind: ActivityKind::Command,
                status: ActivityStatus::Running,
                title: text_at(input, "/command")
                    .or(Some(name))
                    .map(str::to_string),
                detail: None,
                files: Vec::new(),
            },
            EDIT | WRITE | DELETE | MOVE => {
                let target_path = text_at(input, "/path")
                    .or_else(|| text_at(input, "/to_path"))
                    .or_else(|| text_at(input, "/from_path"));
                let change = match studio_name {
                    WRITE => "write",
                    DELETE => "delete",
                    MOVE => "move",
                    _ => "update",
                };
                Patch {
                    kind: ActivityKind::FileChange,
                    status: ActivityStatus::Running,
                    title: target_path.or(Some(name)).map(str::to_string),
                    detail: None,
                    files: target_path
                        .map(|p| ActivityFileChange {
                            path: p.to_string(),
                            change: change.to_string(),
                            added: 0,
                            removed: 0,
                        })
                        .into_iter()
                        .collect(),
                }
            }
            DESKTOP_TASK => Patch {
                kind: ActivityKind::Tool,
                status: ActivityStatus::Running,
                title: text_at(input, "/target").or(Some(name)).map(str::to_string),
                detail: text_at(input, "/goal").map(str::to_string),
                files: Vec::new(),
            },
            _ => Patch {
                kind: ActivityKind::Tool,
                status: ActivityStatus::Running,
                title: Some(name.to_string()),
                detail: None,
                files: Vec::new(),
            },
        };
    }
    let path = text_at(input, "/file_path").or_else(|| text_at(input, "/notebook_path"));
    let mut patch = Patch {
        kind: ActivityKind::Tool,
        status: ActivityStatus::Running,
        title: Some(name.to_string()),
        detail: None,
        files: Vec::new(),
    };
    match name {
        "Bash" => {
            patch.kind = ActivityKind::Command;
            if let Some(cmd) = text_at(input, "/command") {
                patch.title = Some(cmd.to_string());
            }
        }
        "Read" => {
            patch.kind = ActivityKind::Read;
            patch.files = path.map(read_entry).into_iter().collect();
        }
        "Edit" | "MultiEdit" | "Write" | "NotebookEdit" => {
            patch.kind = ActivityKind::FileChange;
            let empty = Vec::new();
            let edits = input
                .get("edits")
                .and_then(Value::as_array)
                .unwrap_or(&empty);
            let pairs: Vec<&Value> = if edits.is_empty() {
                vec![input]
            } else {
                edits.iter().collect()
            };
            let (mut added, mut removed) = (0, 0);
            for edit in pairs {
                let old = text_at(edit, "/old_string").unwrap_or("");
                let new = text_at(edit, "/new_string")
                    .or_else(|| text_at(edit, "/content"))
                    .or_else(|| text_at(edit, "/new_source"))
                    .unwrap_or("");
                let (a, r) = count_text_replacement(old, new);
                added += a;
                removed += r;
            }
            patch.files = path
                .map(|p| ActivityFileChange {
                    path: p.to_string(),
                    change: if name == "Write" { "write" } else { "update" }.to_string(),
                    added,
                    removed,
                })
                .into_iter()
                .collect();
        }
        "Glob" | "Grep" | "WebSearch" | "WebFetch" => {
            patch.kind = ActivityKind::Search;
            patch.title = text_at(input, "/pattern")
                .or_else(|| text_at(input, "/query"))
                .or_else(|| text_at(input, "/url"))
                .map(str::to_string)
                .or(patch.title);
        }
        _ => {}
    }
    patch
}

impl ActivityTracker {
    pub fn new(protocol: ProviderProtocol) -> Self {
        Self {
            protocol,
            steps: Vec::new(),
            open_thinking: None,
            thinking_streamed: false,
            thinking_count: 0,
            dropped_steps: 0,
        }
    }

    pub fn steps(&self) -> &[ActivityStep] {
        &self.steps
    }

    pub fn dropped_steps(&self) -> u64 {
        self.dropped_steps
    }

    pub fn observe(&mut self, msg: &Value, now_ms: u64) -> Vec<ActivityStep> {
        let touched = match self.protocol {
            ProviderProtocol::CodexAppServer => self.observe_codex(msg, now_ms),
            ProviderProtocol::AcpOfficial => self.observe_acp(msg, now_ms),
            ProviderProtocol::ClaudeBidirectionalStream => self.observe_claude(msg, now_ms),
            ProviderProtocol::OfficialRestApi => Vec::new(),
        };
        touched
            .into_iter()
            .filter_map(|i| self.steps.get(i).cloned())
            .collect()
    }

    pub fn finish(&mut self, now_ms: u64, succeeded: bool) -> Vec<ActivityStep> {
        let thinking = self.close_thinking(now_ms);
        let mut changed: Vec<ActivityStep> = thinking
            .and_then(|i| self.steps.get(i).cloned())
            .into_iter()
            .collect();
        for step in &mut self.steps {
            if step.status == ActivityStatus::Running {
                let thought_done = succeeded && step.kind == ActivityKind::Thinking;
                step.status = if thought_done {
                    ActivityStatus::Completed
                } else {
                    ActivityStatus::Interrupted
                };
                step.duration_ms = Some(now_ms.saturating_sub(step.started_at_ms));
                changed.push(step.clone());
            }
        }
        changed
    }

    pub(crate) fn planned(
        &mut self,
        id: &str,
        proposal: &WriteProposal,
        now_ms: u64,
    ) -> Option<ActivityStep> {
        let patch = match proposal {
            WriteProposal::Files { changes } => {
                let count = |c: &FileChangeProposal| {
                    let (added, removed) = count_unified_diff(&c.diff, &c.kind);
                    ActivityFileChange {
                        path: c.path.clone(),
                        change: c.kind.clone(),
                        added,
                        removed,
                    }
                };
                Patch {
                    kind: ActivityKind::FileChange,
                    status: ActivityStatus::Completed,
                    title: None,
                    detail: None,
                    files: changes.iter().map(count).collect(),
                }
            }
            WriteProposal::Command { command, .. } => Patch {
                kind: ActivityKind::Command,
                status: ActivityStatus::Completed,
                title: Some(command.clone()),
                detail: None,
                files: Vec::new(),
            },
        };
        let at = self.upsert(id, patch, now_ms)?;
        self.steps.get(at).cloned()
    }

    pub(crate) fn noted(&mut self, id: &str, detail: &str, now_ms: u64) -> Option<ActivityStep> {
        let patch = Patch {
            kind: ActivityKind::Tool,
            status: ActivityStatus::Completed,
            title: Some("Studio".to_string()),
            detail: Some(detail.to_string()),
            files: Vec::new(),
        };
        let at = self.upsert(id, patch, now_ms)?;
        self.steps.get(at).cloned()
    }

    pub fn declined(
        &mut self,
        id: &str,
        title: &str,
        why: &str,
        now_ms: u64,
    ) -> Option<ActivityStep> {
        let id = format!("permission-{id}");
        let at = self.upsert(&id, declined_patch(title, why), now_ms)?;
        self.steps.get(at).cloned()
    }

    fn upsert(&mut self, id: &str, patch: Patch, now_ms: u64) -> Option<usize> {
        let done = patch.status != ActivityStatus::Running;
        let idx = match self.steps.iter().position(|s| s.step_id == id) {
            Some(i) => i,
            None => {
                if self.steps.len() >= MAX_STEPS {
                    self.dropped_steps += 1;
                    return None;
                }
                self.steps.push(ActivityStep {
                    step_id: id.to_string(),
                    kind: patch.kind,
                    status: ActivityStatus::Running,
                    title: String::new(),
                    detail: None,
                    files: Vec::new(),
                    started_at_ms: now_ms,
                    duration_ms: None,
                });
                let i = self.steps.len() - 1;
                if done {
                    // RATIONALE: a step first seen as finished has no observable start, so its duration stays unknown.
                    self.steps[i].status = patch.status;
                }
                i
            }
        };
        let step = &mut self.steps[idx];
        if patch.kind != ActivityKind::Tool || step.kind == ActivityKind::Tool {
            step.kind = patch.kind;
        }
        if let Some(t) = patch.title {
            step.title = clip(&t);
        }
        if let Some(d) = patch.detail.filter(|d| !d.trim().is_empty()) {
            step.detail = Some(clip(&d));
        }
        if !patch.files.is_empty() {
            step.files = patch.files;
            step.files.truncate(MAX_FILES);
        }
        if done {
            if step.status == ActivityStatus::Running {
                step.duration_ms = Some(now_ms.saturating_sub(step.started_at_ms));
            }
            step.status = patch.status;
        }
        Some(idx)
    }

    fn push_thinking(&mut self, text: &str, now_ms: u64) -> Option<usize> {
        if let Some(idx) = self.open_thinking {
            let step = &mut self.steps[idx];
            let joined = format!("{}{text}", step.detail.as_deref().unwrap_or(""));
            step.detail = Some(joined.chars().take(MAX_TEXT_CHARS).collect());
            return None;
        }
        self.thinking_count += 1;
        let id = format!("thinking-{}", self.thinking_count);
        let idx = self.upsert(&id, thinking_patch(ActivityStatus::Running, text), now_ms);
        self.open_thinking = idx;
        idx
    }

    fn close_thinking(&mut self, now_ms: u64) -> Option<usize> {
        let idx = self.open_thinking.take()?;
        let step = &mut self.steps[idx];
        step.status = ActivityStatus::Completed;
        step.duration_ms = Some(now_ms.saturating_sub(step.started_at_ms));
        Some(idx)
    }

    fn observe_codex(&mut self, msg: &Value, now_ms: u64) -> Vec<usize> {
        let finished = match msg.get("method").and_then(Value::as_str) {
            Some("item/started") => false,
            Some("item/completed") => true,
            _ => return Vec::new(),
        };
        let Some(item) = msg.pointer("/params/item") else {
            return Vec::new();
        };
        let (Some(id), Some(patch)) = (text_at(item, "/id"), codex_patch(item, finished)) else {
            return Vec::new();
        };
        self.upsert(id, patch, now_ms).into_iter().collect()
    }

    fn observe_acp(&mut self, msg: &Value, now_ms: u64) -> Vec<usize> {
        if msg.get("method").and_then(Value::as_str) == Some("session/request_permission") {
            let title = text_at(msg, "/params/toolCall/title").unwrap_or("工具调用");
            let id = text_at(msg, "/params/toolCall/toolCallId").unwrap_or("unknown");
            return self
                .upsert(
                    &format!("permission-{id}"),
                    declined_patch(title, NOBODY_APPROVED),
                    now_ms,
                )
                .into_iter()
                .collect();
        }
        let Some(update) = msg.pointer("/params/update") else {
            return Vec::new();
        };
        let kind = update
            .get("sessionUpdate")
            .and_then(Value::as_str)
            .unwrap_or("agent_message_chunk");
        if kind == "agent_thought_chunk" {
            let text = update.pointer("/content/text").and_then(Value::as_str);
            return self
                .push_thinking(text.unwrap_or(""), now_ms)
                .into_iter()
                .collect();
        }
        let mut touched: Vec<usize> = Vec::new();
        if matches!(
            kind,
            "agent_message_chunk" | "tool_call" | "tool_call_update"
        ) {
            touched.extend(self.close_thinking(now_ms));
        }
        if matches!(kind, "tool_call" | "tool_call_update") {
            if let Some(id) = text_at(update, "/toolCallId") {
                touched.extend(self.upsert(id, acp_patch(update), now_ms));
            }
        }
        touched
    }

    fn observe_claude(&mut self, msg: &Value, now_ms: u64) -> Vec<usize> {
        match msg.get("type").and_then(Value::as_str).unwrap_or("") {
            "stream_event" => msg
                .get("event")
                .map(|ev| self.observe_claude_block(ev, now_ms))
                .unwrap_or_default(),
            "content_block_start" | "content_block_delta" | "content_block_stop" => {
                self.observe_claude_block(msg, now_ms)
            }
            "assistant" => {
                let mut touched: Vec<usize> = self.close_thinking(now_ms).into_iter().collect();
                for block in content_blocks(msg) {
                    match block.get("type").and_then(Value::as_str) {
                        Some("thinking") if !self.thinking_streamed => {
                            self.thinking_count += 1;
                            let id = format!("thinking-{}", self.thinking_count);
                            let text = block.get("thinking").and_then(Value::as_str);
                            let patch =
                                thinking_patch(ActivityStatus::Completed, text.unwrap_or(""));
                            touched.extend(self.upsert(&id, patch, now_ms));
                        }
                        Some("tool_use") => {
                            if let Some(id) = text_at(block, "/id") {
                                let name = text_at(block, "/name").unwrap_or("tool");
                                let input = block.get("input").unwrap_or(&Value::Null);
                                touched.extend(self.upsert(
                                    id,
                                    claude_tool_patch(name, input),
                                    now_ms,
                                ));
                            }
                        }
                        _ => {}
                    }
                }
                touched
            }
            "user" => {
                let mut touched = Vec::new();
                for block in content_blocks(msg) {
                    let Some(id) = text_at(block, "/tool_use_id") else {
                        continue;
                    };
                    let Some(kind) = self
                        .steps
                        .iter()
                        .find(|s| s.step_id == id)
                        .map(|s| (s.kind, s.status))
                        .filter(|(_, st)| *st == ActivityStatus::Running)
                        .map(|(k, _)| k)
                    else {
                        continue;
                    };
                    let failed = block.get("is_error").and_then(Value::as_bool) == Some(true);
                    let patch = Patch {
                        kind,
                        status: if failed {
                            ActivityStatus::Failed
                        } else {
                            ActivityStatus::Completed
                        },
                        title: None,
                        detail: None,
                        files: Vec::new(),
                    };
                    touched.extend(self.upsert(id, patch, now_ms));
                }
                touched
            }
            "control_request" => {
                let id = text_at(msg, "/request_id").unwrap_or("unknown");
                let tool = text_at(msg, "/request/tool_name").unwrap_or("工具调用");
                self.upsert(
                    &format!("permission-{id}"),
                    declined_patch(tool, NOBODY_APPROVED),
                    now_ms,
                )
                .into_iter()
                .collect()
            }
            _ => Vec::new(),
        }
    }

    fn observe_claude_block(&mut self, ev: &Value, now_ms: u64) -> Vec<usize> {
        let block_type = text_at(ev, "/content_block/type");
        if let Some(text) = ev.pointer("/delta/thinking").and_then(Value::as_str) {
            self.thinking_streamed = true;
            return self.push_thinking(text, now_ms).into_iter().collect();
        }
        if block_type == Some("thinking") {
            self.thinking_streamed = true;
            return self.push_thinking("", now_ms).into_iter().collect();
        }
        let mut touched: Vec<usize> = self.close_thinking(now_ms).into_iter().collect();
        if block_type == Some("tool_use") {
            if let Some(id) = text_at(ev, "/content_block/id") {
                let name = text_at(ev, "/content_block/name").unwrap_or("tool");
                touched.extend(self.upsert(id, claude_tool_patch(name, &Value::Null), now_ms));
            }
        }
        touched
    }
}

fn content_blocks(msg: &Value) -> impl Iterator<Item = &Value> {
    msg.pointer("/message/content")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
}

fn thinking_patch(status: ActivityStatus, text: &str) -> Patch {
    Patch {
        kind: ActivityKind::Thinking,
        status,
        title: None,
        detail: Some(text.to_string()),
        files: Vec::new(),
    }
}

const NOBODY_APPROVED: &str = "无人批准，已按默认拒绝处理";

fn declined_patch(title: &str, why: &str) -> Patch {
    Patch {
        kind: ActivityKind::Permission,
        status: ActivityStatus::Declined,
        title: Some(title.to_string()),
        detail: Some(why.to_string()),
        files: Vec::new(),
    }
}
