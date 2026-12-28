use crate::git_run_files::GitRunFiles;
use crate::ignored_watch::{in_short, Outcome, Watch};
use crate::studio_runtime::{
    approval_ticket_to_stored, checkpoint_scope_key, consume_approval_ticket, now_epoch_ms,
    stored_to_approval_ticket, StudioAppState,
};
use serde::Serialize;
use serde_json::json;
use std::collections::BTreeSet;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;
use studio_gateway::activity_timeline::{
    ActivityFileChange, ActivityKind, ActivityStatus, ActivityStep,
};
use studio_gateway::claude_writes::NOT_APPROVED;
use studio_gateway::live_adapters::{
    DesktopTaskHandler, FileChangeProposal, HyperDiveStatusHandler, HyperDiveStopHandler, Recheck,
    ToolAuthorizer, TurnAccess, WriteDesk, WriteProposal,
};
use studio_glacier::bash_guard::{
    evaluate_bash_command, ExecutionMode, GuardAvailability, GuardDecision, SafetyPolarity,
};
use studio_glacier::freeze_boundary::{resolve_path, FreezeBoundary};
use studio_glacier::kernel_store::OutboxLane;
use studio_orchestrator::governance::{
    ApprovalTicketStatus, PermissionMode, StudioApprovalBroker, MAX_APPROVAL_TTL_MS,
};
use studio_orchestrator::group_routing::ExecutionModeGate;
use studio_workbench::git_undo::{changed_paths_since, snapshot_untracked, UntrackedSnapshot};
use studio_workbench::repo_identity;
use studio_workbench::safe_git::{git, submodule_paths};

const CLAUDE: &str = "claude_stream_json";
const GEMINI: &str = "gemini_cli";
const ANTIGRAVITY: &str = "antigravity_acp";
const FILE_CHANGE: &str = "model_file_change";
const POLL: Duration = Duration::from_millis(100);
// Security invariant (Decision A2): strictly guard executable hook/env/MCP/Claude-hook config files in Auto mode
// (in addition to `.git/**`, which is always blocked); normal workspace config folders remain editable in Auto.
const SETTINGS_FOLDERS: [&str; 3] = [".husky", ".githooks", ".claude"];
const SETTINGS_FILES: [&str; 2] = [".mcp.json", ".envrc"];

pub(crate) struct AccessInput<'a> {
    pub gate: ExecutionModeGate,
    pub read_only_forced: bool,
    pub blind: bool,
    pub unattended: bool,
    pub mode: PermissionMode,
    pub provider: &'a str,
}

pub(crate) fn decide_access(
    input: &AccessInput<'_>,
    ws_root: &Path,
    freeze: Option<&FreezeBoundary>,
) -> TurnAccess {
    let may_write = input.gate == ExecutionModeGate::WorkspaceWrite
        && !input.read_only_forced
        && !input.blind
        && matches!(
            input.provider,
            "codex_app_server" | CLAUDE | GEMINI | ANTIGRAVITY
        );
    match input.mode {
        PermissionMode::Ask if may_write && !input.unattended => TurnAccess::AskFirst,
        PermissionMode::Auto if may_write => match freeze {
            None => TurnAccess::WorkspaceWrite {
                root: ws_root.to_path_buf(),
                allow_temp_dir: true,
            },
            Some(b) if b.boundary_physical().is_dir() => TurnAccess::WorkspaceWrite {
                root: b.boundary_physical().to_path_buf(),
                allow_temp_dir: false,
            },
            Some(_) => TurnAccess::ReadOnly,
        },
        _ => TurnAccess::ReadOnly,
    }
}

pub(crate) fn access_label(access: &TurnAccess) -> &'static str {
    match access {
        TurnAccess::ReadOnly => "read_only",
        TurnAccess::AskFirst => "ask_first",
        TurnAccess::WorkspaceWrite { .. } => "workspace_write",
    }
}

pub(crate) fn access_prompt(access: &TurnAccess, provider: &str) -> String {
    let tools = match provider {
        CLAUDE => Some(
            "Edit 或 Write，或 Studio MCP 工具（mcp__studio__edit_project_file、mcp__studio__write_project_file、mcp__studio__delete_project_file、mcp__studio__move_project_file、mcp__studio__run_command）",
        ),
        GEMINI => Some(
            "Studio MCP 工具（studio_edit_project_file、studio_write_project_file、studio_delete_project_file、studio_move_project_file、studio_run_command）或 replace 或 write_file",
        ),
        ANTIGRAVITY => Some(
            "Studio MCP 工具（mcp_studio_edit_project_file、mcp_studio_write_project_file、mcp_studio_delete_project_file、mcp_studio_move_project_file、mcp_studio_run_command；自带的 edit_file、write_file、run_command 不能直接操作本项目）",
        ),
        _ => None,
    };
    let after_refusal = if provider == GEMINI {
        "写入结果是 canceled by the user 或 [object Object] 时，表示 Studio 没有保存这个文件，原因用户能看到。"
    } else {
        ""
    };
    match access {
        TurnAccess::ReadOnly => "[FILE_ACCESS=read_only] 本轮不能修改文件或运行命令。需要改动时，给出改好后的完整代码和文件路径，不要声称已经修改。".to_string(),
        TurnAccess::AskFirst if tools.is_some() => format!(
            "[FILE_ACCESS=ask_first] 本轮可以编辑、新建、删除、移动当前项目里的文件，也可以通过 run_command 在沙箱内运行构建/测试命令；每次操作都会先交给用户批准。请直接使用 {} 完成操作，用户会看到差异或命令并决定。不要只贴代码让用户自己改。{after_refusal}申请被拒绝后不要换一种方式重试，说明没有执行即可。",
            tools.unwrap_or_default()
        ),
        TurnAccess::AskFirst => "[FILE_ACCESS=ask_first] 本轮可以编辑、删除、移动当前项目里的文件，也可以运行命令；每次操作都会先交给用户批准。请直接用 apply_patch 修改，用户会看到差异并决定；没有 apply_patch 时，用 require_escalated 申请运行命令。不要因为沙箱只读就放弃，也不要只贴代码让用户自己改。申请被拒绝后不要换一种方式重试，说明没有执行即可。".to_string(),
        TurnAccess::WorkspaceWrite { root, .. } if tools.is_some() => format!(
            "[FILE_ACCESS=workspace_write] 本轮可以直接编辑、新建、删除、移动 {} 里的文件，也可以通过 run_command 在沙箱内运行构建、测试和常规开发命令；范围以外、.git、以及 .husky/.githooks/.envrc/.mcp.json 受保护不能自动修改，命令禁止访问外网。请直接使用 {} 完成改动并验证测试。{after_refusal}操作被拒绝时如实说明。",
            root.display(),
            tools.unwrap_or_default()
        ),
        TurnAccess::WorkspaceWrite { root, .. } => format!(
            "[FILE_ACCESS=workspace_write] 本轮可以直接编辑、删除、移动 {} 里的文件并运行构建/测试命令，范围以外和 .git 不能写入，不能联网。请直接修改，优先用 apply_patch。操作被沙箱拒绝时如实说明。",
            root.display()
        ),
    }
}

const RUN_BY_GIT: &str = "run_by_git";
const RUNS_AS_SETTINGS: &str = "runs_as_settings";
const IN_SUBMODULE: &str = "submodule_not_checked";
const IGNORED_UNDOABLE: &str = "ignored_undoable";
const IGNORED_LOST: &str = "ignored_lost";
const IGNORED_ADDED: &str = "ignored_added";
const IGNORED_UNCHECKED: &str = "ignored_unchecked";
const IGNORED_BY_GIT: &str = "ignored_by_git";
const OTHER_REPOSITORY: &str = "other_repository";
const UNDO_UNKNOWN: &str = "undo_unknown";
const NEW_LINE_ENDS: &str = "new_line_ends";
const REPOSITORY_CHANGED: &str = "repository_changed";
const NOTED: [(&str, &str); 8] = [
    (
        IGNORED_UNDOABLE,
        "本轮改了不归这个项目的 Git 管的文件（被忽略，或在嵌套的仓库里）。用本轮的检查点可以撤回；重启 Studio 后就不能再撤回了。",
    ),
    (
        IGNORED_LOST,
        "本轮改了不归这个项目的 Git 管的文件（被忽略，或在嵌套的仓库里），检查点撤不回。",
    ),
    (
        IGNORED_ADDED,
        "本轮新建了不归这个项目的 Git 管的文件（被忽略，或在嵌套的仓库里）。撤回时不会删除它们。",
    ),
    (
        IGNORED_UNCHECKED,
        "不归这个项目的 Git 管的文件太多，没有检查完。没有列出的文件也可能被改了。",
    ),
    (
        REPOSITORY_CHANGED,
        "这个文件夹的 Git 仓库和之前记录的不一样，Studio 已停止读取改动，撤回也先暂停。请到“Diff/审查”里查看并确认。",
    ),
    (
        RUN_BY_GIT,
        "本轮改了会被 Git 当作脚本或配置执行的文件。在终端里运行 Git 之前，请先看清内容。",
    ),
    (
        RUNS_AS_SETTINGS,
        "本轮改了会被当作设置或命令执行的文件。请先看清内容，再打开对应的程序。",
    ),
    (
        IN_SUBMODULE,
        "这些是子模块。Studio 没有检查里面的文件有没有改动，检查点也撤不回。",
    ),
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct ChangeNote {
    path: String,
    code: &'static str,
}

impl ChangeNote {
    fn refusal(&self) -> Option<&'static str> {
        Some(match self.code {
            // Decision A2: normal git-ignored files are allowed in Auto mode and backed up in memory via `ignored_watch`.
            NEW_LINE_ENDS | IGNORED_BY_GIT => return None,
            UNDO_UNKNOWN => "Git 没有正常回答，不能确认检查点能撤回这个文件，自动模式下不能修改。需要时请用户改用逐次审阅模式。",
            RUN_BY_GIT => "这个文件会被 Git 当作脚本或配置执行，自动模式下不能修改。需要时请用户改用逐次审阅模式。",
            RUNS_AS_SETTINGS => "这个文件（.husky / .githooks / .envrc / .mcp.json）会被当作钩子或命令设置执行，自动模式下不能修改。需要时请用户改用逐次审阅模式。",
            _ => "这个文件在项目里的另一个 Git 仓库中，检查点撤不回，自动模式下不能修改。需要时请用户改用逐次审阅模式。",
        })
    }
}

struct Checked {
    tool: &'static str,
    summary: String,
    notes: Vec<ChangeNote>,
    needs_confirmation: bool,
}

struct Blocked {
    code: String,
    say: String,
}

impl Blocked {
    fn other(code: &str) -> Self {
        Self {
            code: code.to_string(),
            say: NOT_APPROVED.to_string(),
        }
    }
}

// OS-INVARIANT: the Mac file system ignores letter case, also for letters such as the long s, so names are folded before they are compared.
fn has_part(path: &Path, names: &[&str]) -> bool {
    path.components().any(|c| match c {
        Component::Normal(n) => n
            .to_str()
            .is_some_and(|n| names.contains(&n.to_uppercase().to_lowercase().as_str())),
        _ => false,
    })
}

// OS-INVARIANT: the project's Git records a repository inside it as one entry, never the files in it, so a checkpoint cannot bring those back.
fn in_other_repository(root: &Path, real: &Path) -> bool {
    real.ancestors()
        .skip(1)
        .take_while(|dir| *dir != root && dir.starts_with(root))
        .any(|dir| dir.join(".git").symlink_metadata().is_ok())
}

fn in_repository(root: &Path) -> bool {
    root.ancestors()
        .any(|dir| dir.join(".git").symlink_metadata().is_ok())
}

// Security invariant: the name a change was asked for and the place it leads to are both looked at, because a linked folder can carry an innocent name.
fn runs_later(places: &[&Path], tops: &[&Path], git_runs: &GitRunFiles) -> Option<&'static str> {
    // RATIONALE: only a repository inside the project can have its `.git` files on the list; those are the settings and hooks of that repository.
    if places
        .iter()
        .any(|place| git_runs.holds(place) || has_part(place, &[".git"]))
    {
        return Some(RUN_BY_GIT);
    }
    places
        .iter()
        .filter_map(|place| tops.iter().find_map(|top| place.strip_prefix(top).ok()))
        .any(|inside| {
            has_part(inside, &SETTINGS_FOLDERS)
                || inside
                    .file_name()
                    .is_some_and(|n| has_part(Path::new(n), &SETTINGS_FILES))
        })
        .then_some(RUNS_AS_SETTINGS)
}

// Security invariant: only exit code 1 means "not ignored"; when Git fails inside a repository nobody knows whether the change could be undone.
fn not_undoable(ws_root: &Path, root: &Path, real: &Path) -> Option<&'static str> {
    if in_other_repository(root, real) {
        return Some(OTHER_REPOSITORY);
    }
    let answer = git(ws_root, &["check-ignore", "-q", "--"])
        .arg(real)
        .status();
    match answer.ok().and_then(|s| s.code()) {
        Some(0) => Some(IGNORED_BY_GIT),
        Some(1) => None,
        _ => in_repository(root).then_some(UNDO_UNKNOWN),
    }
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct WorkspaceChange {
    pub access: &'static str,
    pub changed_files: Option<Vec<String>>,
    pub checkpoint_id: Option<String>,
    pub notes: Vec<ChangeNote>,
}

impl WorkspaceChange {
    // RATIONALE: the vendor's own sandbox saves these files without asking Studio, so the record of the turn is the first place the person can learn of them.
    pub(crate) fn steps(&self, now_ms: u64) -> Vec<ActivityStep> {
        NOTED
            .iter()
            .filter_map(|(code, say)| {
                let files: Vec<ActivityFileChange> = self
                    .notes
                    .iter()
                    .filter(|note| note.code == *code && !note.path.is_empty())
                    .map(|note| ActivityFileChange {
                        path: note.path.clone(),
                        change: "noted".to_string(),
                        added: 0,
                        removed: 0,
                    })
                    .collect();
                let said = self.notes.iter().any(|note| note.code == *code);
                said.then(|| ActivityStep {
                    step_id: format!("change-note-{code}"),
                    kind: ActivityKind::Tool,
                    status: ActivityStatus::Completed,
                    title: "Studio".to_string(),
                    detail: Some(say.to_string()),
                    files,
                    started_at_ms: now_ms,
                    duration_ms: None,
                })
            })
            .collect()
    }
}

struct Baseline {
    checkpoint_id: String,
    tree_oid: String,
    untracked: UntrackedSnapshot,
}

// CONCURRENCY: all that the last check before a write needs, so the thread that saves files can run it while the turn itself waits for the vendor program.
#[derive(Clone)]
struct Rules {
    state: Arc<StudioAppState>,
    workspace_id: String,
    thread_id: String,
    message_id: String,
    ws_root: PathBuf,
    access: TurnAccess,
    cancelled: Arc<AtomicBool>,
    arena_copy: bool,
}

impl Rules {
    fn stopped(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
            || self.state.estop.is_engaged()
            || self.state.shutting_down.load(Ordering::SeqCst)
    }

    // CONCURRENCY: the mode is read from the store each time, because the person can switch it while a request waits.
    fn mode_still_allows(&self) -> bool {
        if self.arena_copy {
            return matches!(self.access, TurnAccess::WorkspaceWrite { .. });
        }
        let mode = self.state.kernel_store.lock().ok().and_then(|s| {
            let thread = s.get_thread(&self.workspace_id, &self.thread_id);
            PermissionMode::parse(&thread.ok().flatten()?.permission_mode)
        });
        matches!(
            (&self.access, mode),
            (
                TurnAccess::AskFirst,
                Some(PermissionMode::Ask | PermissionMode::Auto)
            ) | (
                TurnAccess::WorkspaceWrite { .. },
                Some(PermissionMode::Auto)
            )
        )
    }

    fn may_go_on(&self) -> Result<(), String> {
        if self.stopped() {
            return Err("本轮已经停止，没有修改。".to_string());
        }
        if !self.mode_still_allows() {
            return Err("权限模式已经改变，这次写入已作废。".to_string());
        }
        Ok(())
    }

    fn check(&self, proposal: &WriteProposal) -> Result<Checked, String> {
        self.may_go_on()?;
        let checked = self.screen(proposal).and_then(|checked| {
            let automatic = matches!(self.access, TurnAccess::WorkspaceWrite { .. });
            let stops = |note: &ChangeNote| {
                Some(Blocked {
                    code: format!("{}:{}", note.code, note.path),
                    say: note.refusal()?.to_string(),
                })
            };
            let blocked = checked.notes.iter().filter(|_| automatic).find_map(stops);
            blocked.map_or(Ok(checked), Err)
        });
        checked.map_err(|blocked| {
            self.state.emit_push_in_lane(
                OutboxLane::Audit,
                "model_write_blocked",
                json!({
                    "message_id": self.message_id,
                    "workspace_id": self.workspace_id,
                    "thread_id": self.thread_id,
                    "reason": blocked.code
                }),
            );
            blocked.say
        })
    }

    fn notes_on(&self, changed: Option<&[String]>, ignored: Option<&Outcome>) -> Vec<ChangeNote> {
        let root = resolve_path(&self.ws_root, true).unwrap_or_else(|_| self.ws_root.clone());
        let git_runs = GitRunFiles::read(&self.ws_root).unwrap_or_default();
        let note = |path: &String, code| ChangeNote {
            path: path.clone(),
            code,
        };
        let mut notes: Vec<ChangeNote> = changed
            .unwrap_or_default()
            .iter()
            .chain(ignored.into_iter().flat_map(Outcome::paths))
            .filter_map(|path| {
                let target = self.ws_root.join(path);
                let real = resolve_path(&target, true).unwrap_or_else(|_| target.clone());
                let tops = [self.ws_root.as_path(), root.as_path()];
                Some(note(path, runs_later(&[&target, &real], &tops, &git_runs)?))
            })
            .collect();
        if repo_identity::doubt(&self.ws_root).is_some() {
            notes.push(note(&".git".to_string(), REPOSITORY_CHANGED));
        }
        if let Some(outcome) = ignored {
            for (paths, code) in [
                (&outcome.undoable, IGNORED_UNDOABLE),
                (&outcome.lost, IGNORED_LOST),
                (&outcome.added, IGNORED_ADDED),
            ] {
                notes.extend(in_short(paths).iter().map(|p| note(p, code)));
            }
        }
        if ignored.is_some_and(|outcome| outcome.complete) {
            return notes;
        }
        if ignored.is_some() {
            notes.push(note(&String::new(), IGNORED_UNCHECKED));
        }
        notes.extend(
            submodule_paths(&self.ws_root)
                .iter()
                .map(|p| note(p, IN_SUBMODULE)),
        );
        notes
    }

    fn screen(&self, proposal: &WriteProposal) -> Result<Checked, Blocked> {
        let arena_boundary;
        let freeze;
        let project;
        let boundary = if self.arena_copy {
            arena_boundary = FreezeBoundary::acquire(&self.ws_root, "arena-copy")
                .map_err(|e| Blocked::other(&format!("{e:?}")))?;
            &arena_boundary
        } else {
            freeze = self
                .state
                .active_freeze
                .lock()
                .map_err(|_| Blocked::other("freeze_lock_poisoned"))?
                .as_ref()
                .map(|a| a.boundary.clone());
            project = self
                .state
                .workspace_boundary(&self.ws_root)
                .map_err(|e| Blocked::other(&format!("{e:?}")))?;
            freeze.as_ref().unwrap_or(&project)
        };
        match proposal {
            WriteProposal::Files { changes } => {
                let mut notes = Vec::new();
                let git_runs = GitRunFiles::read(&self.ws_root);
                for change in changes {
                    self.screen_file(change, boundary, git_runs.as_ref(), &mut notes)?;
                }
                let names: Vec<&str> = changes
                    .iter()
                    .map(|c| {
                        Path::new(&c.path)
                            .strip_prefix(&self.ws_root)
                            .ok()
                            .and_then(Path::to_str)
                            .unwrap_or(&c.path)
                    })
                    .collect();
                Ok(Checked {
                    tool: FILE_CHANGE,
                    summary: format!("修改 {} 个文件：{}", names.len(), names.join("、")),
                    notes,
                    needs_confirmation: false,
                })
            }
            WriteProposal::Command { command, cwd, .. } => {
                let cwd_path = if cwd.trim().is_empty() {
                    self.ws_root.clone()
                } else {
                    let p = Path::new(cwd);
                    if p.is_absolute() {
                        p.to_path_buf()
                    } else {
                        self.ws_root.join(p)
                    }
                };
                let resolved_cwd = resolve_path(&cwd_path, true).map_err(|_| Blocked {
                    code: format!("outside_boundary_cwd:{cwd}"),
                    say: "命令工作目录不在允许的项目范围内，没有执行。".to_string(),
                })?;
                if !resolved_cwd.starts_with(boundary.boundary_physical()) {
                    return Err(Blocked {
                        code: format!("outside_boundary_cwd:{cwd}"),
                        say: "命令工作目录不在允许的项目范围内，没有执行。".to_string(),
                    });
                }
                let script = shell_script(command);
                let report = evaluate_bash_command(
                    script.as_deref().unwrap_or(command),
                    &resolved_cwd,
                    Some(boundary),
                    ExecutionMode::Interactive,
                    GuardAvailability::Available,
                );
                if report.decision == GuardDecision::Deny || report.polarity == SafetyPolarity::High
                {
                    return Err(Blocked::other(&format!(
                        "blocked_by_bash_guard:{}",
                        report.reasons.join("; ")
                    )));
                }
                let needs_confirmation = report.decision != GuardDecision::Allow;
                let summary = if needs_confirmation {
                    format!("运行需要确认的命令：{command}")
                } else {
                    format!("在沙箱内运行命令：{command}")
                };
                Ok(Checked {
                    tool: "model_command",
                    summary,
                    notes: Vec::new(),
                    needs_confirmation,
                })
            }
        }
    }

    fn screen_file(
        &self,
        change: &FileChangeProposal,
        boundary: &FreezeBoundary,
        git_runs: Option<&GitRunFiles>,
        notes: &mut Vec<ChangeNote>,
    ) -> Result<(), Blocked> {
        let unlinks = change.kind == "delete" || change.move_path.is_some();
        let targets = [
            Some((&change.path, unlinks)),
            change.move_path.as_ref().map(|p| (p, false)),
        ];
        let root = resolve_path(&self.ws_root, true).unwrap_or_else(|_| self.ws_root.clone());
        let nothing = GitRunFiles::default();
        for (raw, unlink) in targets.into_iter().flatten() {
            let target = self.ws_root.join(raw);
            // Security invariant: a linked folder can carry an innocent name, so the place it leads to is checked as well.
            let real = resolve_path(&target, true).unwrap_or_else(|_| target.clone());
            if [&target, &real].iter().any(|p| has_part(p, &[".git"])) {
                return Err(Blocked {
                    code: format!("git_metadata_is_protected:{raw}"),
                    say: ".git 里的文件不能由模型修改。".to_string(),
                });
            }
            boundary
                .verify_write_target(&target, unlink)
                .map_err(|_| Blocked {
                    code: format!("outside_boundary:{raw}"),
                    say: "这个路径不在允许修改的范围里，没有修改。".to_string(),
                })?;
            let tops = [self.ws_root.as_path(), root.as_path()];
            let found = git_runs.unwrap_or(&nothing);
            let later = runs_later(&[&target, &real], &tops, found);
            let unrecorded = not_undoable(&self.ws_root, &root, &real)
                .or_else(|| (git_runs.is_none() && in_repository(&root)).then_some(UNDO_UNKNOWN));
            let line_ends = change.new_line_ends.then_some(NEW_LINE_ENDS);
            notes.extend(
                [later, unrecorded, line_ends]
                    .into_iter()
                    .flatten()
                    .map(|code| ChangeNote {
                        path: raw.clone(),
                        code,
                    }),
            );
        }
        Ok(())
    }
}

#[derive(Default)]
struct WriteBookkeeping {
    baseline: Option<Baseline>,
    watch: Option<Watch>,
    wrote: bool,
}

pub(crate) struct TurnWriteSession {
    host: Option<crate::host_access::Access>,
    rules: Rules,
    bot_id: String,
    bookkeeping: Arc<Mutex<WriteBookkeeping>>,
    desktop_task: Option<DesktopTaskHandler>,
    hyperdive_status: Option<HyperDiveStatusHandler>,
    hyperdive_stop: Option<HyperDiveStopHandler>,
    blocked_loopback_ports: Vec<u16>,
}

impl TurnWriteSession {
    pub(crate) fn with_host_access(mut self, host: Option<crate::host_access::Access>) -> Self {
        self.host = host;
        self
    }
    pub(crate) fn disable_host_access(&mut self) {
        self.host = None;
    }

    pub(crate) fn begin(
        state: &Arc<StudioAppState>,
        scope: (&str, &str),
        bot_id: &str,
        message_id: &str,
        ws_root: PathBuf,
        access: TurnAccess,
        cancelled: Arc<AtomicBool>,
    ) -> Self {
        let session = Self {
            host: None,
            rules: Rules {
                state: Arc::clone(state),
                workspace_id: scope.0.to_string(),
                thread_id: scope.1.to_string(),
                message_id: message_id.to_string(),
                ws_root,
                access,
                cancelled,
                arena_copy: false,
            },
            bot_id: bot_id.to_string(),
            bookkeeping: Arc::new(Mutex::new(WriteBookkeeping::default())),
            desktop_task: None,
            hyperdive_status: None,
            hyperdive_stop: None,
            blocked_loopback_ports: Vec::new(),
        };
        if matches!(session.rules.access, TurnAccess::WorkspaceWrite { .. }) {
            prepare_write_locked(&session.rules, &session.bookkeeping);
        }
        session
    }

    /// Creates a `WorkspaceWrite` session scoped strictly to an isolated Arena workspace copy
    /// without mutating the main workspace checkpoint ledger or requiring the main thread to be in Auto mode.
    pub(crate) fn for_arena_copy(
        state: &Arc<StudioAppState>,
        scope: (&str, &str),
        bot_id: &str,
        message_id: &str,
        copy_root: PathBuf,
        cancelled: Arc<AtomicBool>,
    ) -> Self {
        let access = TurnAccess::WorkspaceWrite {
            root: copy_root.clone(),
            allow_temp_dir: true,
        };
        Self {
            host: None,
            rules: Rules {
                state: Arc::clone(state),
                workspace_id: scope.0.to_string(),
                thread_id: scope.1.to_string(),
                message_id: message_id.to_string(),
                ws_root: copy_root,
                access,
                cancelled,
                arena_copy: true,
            },
            bot_id: bot_id.to_string(),
            bookkeeping: Arc::new(Mutex::new(WriteBookkeeping::default())),
            desktop_task: None,
            hyperdive_status: None,
            hyperdive_stop: None,
            blocked_loopback_ports: Vec::new(),
        }
    }

    /// Installs the optional `desktop_task` handler exposed via `StudioTools` MCP when non-ReadOnly.
    #[allow(dead_code)]
    pub(crate) fn with_desktop_task(mut self, handler: Option<DesktopTaskHandler>) -> Self {
        self.desktop_task = handler;
        self
    }

    /// Installs the read-only `hyperdive_status` handler exposed via `StudioTools` MCP.
    #[allow(dead_code)]
    pub(crate) fn with_hyperdive_status(mut self, handler: Option<HyperDiveStatusHandler>) -> Self {
        self.hyperdive_status = handler;
        self
    }

    /// Installs the HyperDive-only `hyperdive_stop` handler exposed via `StudioTools` MCP.
    #[allow(dead_code)]
    pub(crate) fn with_hyperdive_stop(mut self, handler: Option<HyperDiveStopHandler>) -> Self {
        self.hyperdive_stop = handler;
        self
    }

    /// Adds loopback ports (such as Studio server / preview ports) blocked inside `run_command` Seatbelt profiles.
    #[allow(dead_code)]
    pub(crate) fn with_blocked_loopback_ports(mut self, ports: Vec<u16>) -> Self {
        self.blocked_loopback_ports = ports;
        self
    }

    pub(crate) fn access(&self) -> TurnAccess {
        self.rules.access.clone()
    }

    pub(crate) fn finish(self) -> WorkspaceChange {
        let access = access_label(&self.rules.access);
        let (wrote, mut baseline, mut watch) = {
            let mut bk = self
                .bookkeeping
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            (bk.wrote, bk.baseline.take(), bk.watch.take())
        };
        if !wrote || self.rules.arena_copy {
            return WorkspaceChange {
                access,
                changed_files: Some(Vec::new()),
                checkpoint_id: None,
                notes: Vec::new(),
            };
        }
        let changed_files = baseline
            .as_ref()
            .and_then(|b| changed_paths_since(&self.rules.ws_root, &b.tree_oid, &b.untracked).ok());
        let mut checkpoint_id = baseline.take().map(|b| b.checkpoint_id);
        let watched = watch.take().and_then(|w| w.finish(&self.rules.ws_root));
        let (mut ignored, backup) = watched.unzip();
        if let (None, Some(outcome)) = (&checkpoint_id, &mut ignored) {
            outcome.cannot_undo();
        }
        let only_named = ignored.as_ref().is_none_or(Outcome::nothing_to_keep);
        if changed_files.as_ref().is_some_and(Vec::is_empty) && only_named {
            if let Some(id) = checkpoint_id.take() {
                if let Ok(mut ledger) = self.rules.state.checkpoint_ledger.lock() {
                    ledger.discard_checkpoint(&id);
                }
            }
        } else {
            // RATIONALE: C08 seals the checkpoint with the end-of-turn workspace so undo can tell this turn's edits from later ones; a failed seal leaves it unsealed, which undo treats as "cannot tell".
            if let Some(id) = checkpoint_id.as_ref() {
                if let Ok(mut ledger) = self.rules.state.checkpoint_ledger.lock() {
                    let _ = ledger.seal_checkpoint(&self.rules.ws_root, id);
                }
            }
            if let (Some(id), Some(outcome), Some(backup)) = (&checkpoint_id, &ignored, backup) {
                let existing = self.rules.state.checkpoint_ledger.lock().map_or_else(
                    |_| BTreeSet::from([id.clone()]),
                    |l| {
                        l.list_checkpoints()
                            .into_iter()
                            .map(|c| c.checkpoint_id)
                            .collect()
                    },
                );
                let backups = &self.rules.state.ignored_backups;
                backups.keep(id, &existing, outcome, backup);
            }
            let handle = checkpoint_id.as_ref().and_then(|id| {
                let ledger = self.rules.state.checkpoint_ledger.lock().ok()?;
                ledger
                    .list_checkpoints()
                    .into_iter()
                    .find(|c| c.checkpoint_id == *id)
            });
            if let Some(cp) = handle {
                self.rules
                    .state
                    .emit_push("git_checkpoint_created", json!(cp));
            }
            self.rules.state.emit_push(
                "git_file_changed",
                json!({"op": "model_turn", "paths": changed_files}),
            );
        }
        let notes = self
            .rules
            .notes_on(changed_files.as_deref(), ignored.as_ref());
        WorkspaceChange {
            access,
            changed_files,
            checkpoint_id,
            notes,
        }
    }
}

fn prepare_write_locked(rules: &Rules, bookkeeping: &Arc<Mutex<WriteBookkeeping>>) {
    let mut bk = bookkeeping.lock().unwrap_or_else(PoisonError::into_inner);
    bk.wrote = true;
    if rules.arena_copy {
        return;
    }
    if bk.watch.is_none() {
        bk.watch = Watch::start(&rules.ws_root);
    }
    if bk.baseline.is_some() {
        return;
    }
    let dialogue_seq = rules
        .state
        .kernel_store
        .lock()
        .ok()
        .and_then(|s| {
            s.latest_message_seq(&rules.workspace_id, &rules.thread_id)
                .ok()
        })
        .unwrap_or(0);
    let Ok(untracked) = snapshot_untracked(&rules.ws_root) else {
        return;
    };
    let checkpoint_id = format!("cp-{}-{}", now_epoch_ms(), rules.message_id);
    let captured = rules.state.checkpoint_ledger.lock().ok().and_then(|mut l| {
        l.capture_scoped_checkpoint(
            &rules.ws_root,
            checkpoint_id.clone(),
            dialogue_seq,
            checkpoint_scope_key(&rules.workspace_id, &rules.thread_id),
        )
        .ok()
    });
    bk.baseline = captured.map(|cp| Baseline {
        checkpoint_id,
        tree_oid: cp.tree_oid,
        untracked,
    });
}

fn wait_for_human_for(
    rules: &Rules,
    bot_id: &str,
    tool: &str,
    summary: &str,
    payload: &str,
) -> bool {
    let now = now_epoch_ms();
    let seq = rules.state.seq_counter.fetch_add(1, Ordering::SeqCst);
    let ticket = StudioApprovalBroker::create_ticket(
        format!("apr-{seq}-{now}"),
        rules.workspace_id.clone(),
        rules.thread_id.clone(),
        bot_id.to_string(),
        tool,
        summary,
        payload,
        Some(MAX_APPROVAL_TTL_MS),
        now,
    );
    let stored = rules.state.kernel_store.lock().is_ok_and(|mut s| {
        s.insert_approval_ticket(&approval_ticket_to_stored(&ticket))
            .is_ok()
    });
    if !stored {
        return false;
    }
    rules.state.emit_push_in_lane(
        OutboxLane::Control,
        "approval_requested",
        json!({"approval": ticket}),
    );
    loop {
        if rules.stopped() {
            close_ticket_for(rules, &ticket.approval_id, "rejected", "turn_stopped");
            return false;
        }
        let current = rules
            .state
            .kernel_store
            .lock()
            .ok()
            .and_then(|s| s.get_approval_ticket(&ticket.approval_id).ok().flatten())
            .map(|raw| stored_to_approval_ticket(raw, now_epoch_ms()));
        match current.map(|t| t.status) {
            Some(ApprovalTicketStatus::Pending) => std::thread::sleep(POLL),
            Some(ApprovalTicketStatus::ApprovedOnce) => {
                return consume_approval_ticket(
                    &rules.state,
                    (&rules.workspace_id, &rules.thread_id),
                    tool,
                    payload,
                    &ticket.approval_id,
                )
                .is_ok();
            }
            Some(ApprovalTicketStatus::Expired) => {
                close_ticket_for(rules, &ticket.approval_id, "expired", "ttl_expired");
                return false;
            }
            _ => return false,
        }
    }
}

fn close_ticket_for(rules: &Rules, approval_id: &str, status: &str, reason: &str) {
    let closed = rules.state.kernel_store.lock().ok().and_then(|mut s| {
        let now = now_epoch_ms();
        s.update_approval_ticket_status(approval_id, "pending", status, now, Some(reason))
            .ok()?;
        let raw = s.get_approval_ticket(approval_id).ok().flatten()?;
        Some(stored_to_approval_ticket(raw, now))
    });
    if let Some(ticket) = closed {
        rules.state.emit_push_in_lane(
            OutboxLane::Control,
            "approval_updated",
            json!({"approval": ticket}),
        );
    }
}

fn authorize_proposal(
    rules: &Rules,
    bot_id: &str,
    bookkeeping: &Arc<Mutex<WriteBookkeeping>>,
    proposal: &WriteProposal,
    sandboxed_command: bool,
) -> Result<(), String> {
    let checked = rules.check(proposal)?;
    // Security invariant: an automatic turn skips only the question to the user;
    // FreezeBoundary, `.git`, `.husky`/`.githooks`/`.envrc`/`.mcp.json`, and BashGuard checks still apply to every operation.
    if matches!(rules.access, TurnAccess::WorkspaceWrite { .. }) {
        let auto_ok =
            checked.tool == FILE_CHANGE || (sandboxed_command && !checked.needs_confirmation);
        if auto_ok {
            prepare_write_locked(rules, bookkeeping);
            return Ok(());
        }
        if !sandboxed_command || rules.arena_copy {
            return Err(NOT_APPROVED.to_string());
        }
    }
    let payload = serde_json::to_value(proposal)
        .map(|mut shown| {
            shown["notes"] = json!(checked.notes);
            shown.to_string()
        })
        .map_err(|_| NOT_APPROVED.to_string())?;
    if !wait_for_human_for(rules, bot_id, checked.tool, &checked.summary, &payload) {
        return Err(NOT_APPROVED.to_string());
    }
    rules.may_go_on()?;
    prepare_write_locked(rules, bookkeeping);
    Ok(())
}

// RATIONALE: grants are checked at approval and at dispatch. No grant survives a
// changed setting, a different project or an explicitly frozen workspace.
fn host_valid(r: &Rules, a: &crate::host_access::Access) -> Result<(), String> {
    r.may_go_on()?;
    if r.arena_copy
        || r.access == TurnAccess::ReadOnly
        || r.state.active_scope() != (r.workspace_id.clone(), r.thread_id.clone())
        || !r.state.active_freeze.lock().is_ok_and(|g| g.is_none())
        || !r.state.host_policy.lock().is_ok_and(|p| p.valid(a))
    {
        return Err("本机授权范围已变化，请重新发起。".into());
    }
    Ok(())
}
fn host_check(
    r: &Rules,
    a: &crate::host_access::Access,
    proposal: &WriteProposal,
) -> Result<(), String> {
    host_valid(r, a)?;
    match proposal {
        WriteProposal::Command { command, cwd, .. } => {
            let base = std::fs::canonicalize(cwd).map_err(|_| "工作目录不可用。".to_string())?;
            let script = shell_script(command);
            let guard = evaluate_bash_command(
                script.as_deref().unwrap_or(command),
                &base,
                None,
                ExecutionMode::Interactive,
                GuardAvailability::Available,
            );
            if guard.decision == GuardDecision::Deny || guard.polarity == SafetyPolarity::High {
                return Err("本机命令被安全守卫拦截。".into());
            }
        }
        WriteProposal::Files { changes } => {
            if changes.is_empty() {
                return Err(NOT_APPROVED.into());
            }
            for c in changes {
                for raw in std::iter::once(&c.path).chain(c.move_path.iter()) {
                    let path = Path::new(raw);
                    if !path.is_absolute()
                        || path.starts_with(&r.state.data_dir)
                        || path.components().any(|p| matches!(p, Component::ParentDir))
                        || std::env::var_os("HOME").is_none_or(|h| {
                            studio_glacier::tier1_sandbox::protected_host_path(path, Path::new(&h))
                        })
                        || path.symlink_metadata().is_ok_and(|m| !m.is_file())
                        || !path
                            .parent()
                            .is_some_and(|p| std::fs::canonicalize(p).is_ok_and(|v| v == p))
                    {
                        return Err("不能授权这个文件位置。".into());
                    }
                }
            }
        }
    }
    Ok(())
}

fn host_authorization(
    r: &Rules,
    bot: &str,
    book: &Arc<Mutex<WriteBookkeeping>>,
    a: &crate::host_access::Access,
    proposal: &WriteProposal,
) -> Result<Recheck, String> {
    host_check(r, a, proposal)?;
    let key = a.key(proposal);
    let skip = r
        .state
        .host_policy
        .lock()
        .is_ok_and(|p| p.allows(a, key.as_deref()));
    if !skip {
        let (tool, what) = match proposal {
            WriteProposal::Files { .. } => {
                (FILE_CHANGE, "更改项目外文件。项目检查点无法撤销该操作。")
            }
            WriteProposal::Command { .. } => (
                "model_command",
                "允许此命令访问本机项目外文件或网络。请核对完整命令和工作目录。",
            ),
        };
        let scope = if key.is_some() {
            "批准后记住此项目、角色和具体操作，下次自动批准。"
        } else {
            "仅批准本次。"
        };
        let mut value = json!(proposal);
        value["remember_host_scope"] = json!(key.is_some());
        if let WriteProposal::Command { cwd, .. } = proposal {
            value["reason"] = serde_json::Value::Null;
            value["host_cwd"] = json!(cwd);
        }
        if !wait_for_human_for(r, bot, tool, &format!("{what}{scope}"), &value.to_string()) {
            return Err(NOT_APPROVED.into());
        }
        host_check(r, a, proposal)?;
        r.state
            .host_policy
            .lock()
            .map_err(|_| NOT_APPROVED.to_owned())?
            .remember(a, key)?;
    }
    prepare_write_locked(r, book);
    let expected = proposal.clone();
    let rules = r.clone();
    let access = a.clone();
    Ok(Box::new(move |actual| {
        if actual != &expected {
            return Err(NOT_APPROVED.into());
        }
        host_check(&rules, &access, actual)
    }))
}

impl WriteDesk for TurnWriteSession {
    fn host_authorizer(&self) -> Option<studio_gateway::live_adapters::HostAuthorizer> {
        let a = self.host.clone()?;
        let rules = self.rules.clone();
        let bot = self.bot_id.clone();
        let book = Arc::clone(&self.bookkeeping);
        Some(Arc::new(move |proposal| {
            host_authorization(&rules, &bot, &book, &a, proposal)
        }))
    }
    fn host_full(&self) -> bool {
        self.host
            .as_ref()
            .is_some_and(|a| a.mode == crate::host_access::Mode::Full)
    }

    fn approve(&mut self, proposal: &WriteProposal) -> Result<(), String> {
        if let Some(a) = &self.host {
            let external = match proposal {
                WriteProposal::Command { .. } => true,
                WriteProposal::Files { changes } => changes.iter().any(|c| {
                    std::iter::once(&c.path).chain(c.move_path.iter()).any(|p| {
                        Path::new(p).is_absolute() && !Path::new(p).starts_with(&self.rules.ws_root)
                    })
                }),
            };
            if external {
                let check =
                    host_authorization(&self.rules, &self.bot_id, &self.bookkeeping, a, proposal)?;
                return check(proposal);
            }
            if self.host_full() {
                self.rules.check(proposal)?;
                host_valid(&self.rules, a)?;
                prepare_write_locked(&self.rules, &self.bookkeeping);
                return Ok(());
            }
        }
        authorize_proposal(
            &self.rules,
            &self.bot_id,
            &self.bookkeeping,
            proposal,
            false,
        )
    }

    fn recheck(&self) -> Recheck {
        let rules = self.rules.clone();
        let full = self
            .host
            .clone()
            .filter(|a| a.mode == crate::host_access::Mode::Full);
        Box::new(move |proposal| {
            if let Some(a) = &full {
                host_valid(&rules, a)?;
            }
            rules.check(proposal).map(|_| ())
        })
    }

    fn still_allowed(&mut self, proposal: &WriteProposal) -> Result<(), String> {
        self.rules.check(proposal).map(|_| ())
    }

    fn tool_authorizer(&self) -> Option<ToolAuthorizer> {
        let rules = self.rules.clone();
        let bot_id = self.bot_id.clone();
        let bookkeeping = Arc::clone(&self.bookkeeping);
        let full = self
            .host
            .clone()
            .filter(|a| a.mode == crate::host_access::Mode::Full);
        Some(Arc::new(move |proposal| {
            if let Some(a) = full.as_ref() {
                rules.check(proposal)?;
                host_valid(&rules, a)?;
                prepare_write_locked(&rules, &bookkeeping);
                return Ok(());
            }
            authorize_proposal(&rules, &bot_id, &bookkeeping, proposal, true)
        }))
    }

    fn desktop_task_handler(&self) -> Option<DesktopTaskHandler> {
        self.desktop_task.clone()
    }

    fn hyperdive_status_handler(&self) -> Option<HyperDiveStatusHandler> {
        self.hyperdive_status.clone()
    }

    fn hyperdive_stop_handler(&self) -> Option<HyperDiveStopHandler> {
        self.hyperdive_stop.clone()
    }

    fn blocked_loopback_ports(&self) -> Vec<u16> {
        self.blocked_loopback_ports.clone()
    }
}

fn shell_script(command: &str) -> Option<String> {
    let mut words = split_words(command)?;
    let shell = Path::new(words.first()?).file_name()?.to_str()?;
    let wraps = words.len() == 3
        && matches!(shell, "sh" | "bash" | "zsh")
        && matches!(words[1].as_str(), "-c" | "-lc");
    if wraps {
        words.pop()
    } else {
        None
    }
}

pub(crate) fn split_words(raw: &str) -> Option<Vec<String>> {
    let mut words = Vec::new();
    let mut word: Option<String> = None;
    let mut chars = raw.chars();
    while let Some(c) = chars.next() {
        match c {
            '\'' => {
                let w = word.get_or_insert_with(String::new);
                loop {
                    match chars.next()? {
                        '\'' => break,
                        other => w.push(other),
                    }
                }
            }
            '"' => {
                let w = word.get_or_insert_with(String::new);
                loop {
                    match chars.next()? {
                        '"' => break,
                        '\\' => match chars.next()? {
                            escaped @ ('"' | '\\' | '$' | '`') => w.push(escaped),
                            other => {
                                w.push('\\');
                                w.push(other);
                            }
                        },
                        other => w.push(other),
                    }
                }
            }
            '\\' => word.get_or_insert_with(String::new).push(chars.next()?),
            c if c.is_whitespace() => words.extend(word.take()),
            other => word.get_or_insert_with(String::new).push(other),
        }
    }
    words.extend(word);
    Some(words)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn access(edit: impl FnOnce(&mut AccessInput<'static>)) -> TurnAccess {
        let mut input = AccessInput {
            gate: ExecutionModeGate::WorkspaceWrite,
            read_only_forced: false,
            blind: false,
            unattended: false,
            mode: PermissionMode::Auto,
            provider: "codex_app_server",
        };
        edit(&mut input);
        decide_access(&input, Path::new("/p"), None)
    }

    #[test]
    fn contract_turn_access_positive_follows_the_thread_mode() {
        assert_eq!(
            access(|i| i.mode = PermissionMode::Ask),
            TurnAccess::AskFirst
        );
        assert_eq!(
            access(|_| {}),
            TurnAccess::WorkspaceWrite {
                root: PathBuf::from("/p"),
                allow_temp_dir: true
            }
        );
        assert_eq!(
            access(|i| {
                i.provider = CLAUDE;
                i.mode = PermissionMode::Ask;
            }),
            TurnAccess::AskFirst
        );
        for provider in [CLAUDE, GEMINI, ANTIGRAVITY] {
            assert_eq!(access(|i| i.provider = provider), access(|_| {}));
        }
        let frozen = std::env::temp_dir();
        let boundary = FreezeBoundary::acquire(&frozen, "owner").unwrap();
        let input = AccessInput {
            gate: ExecutionModeGate::WorkspaceWrite,
            read_only_forced: false,
            blind: false,
            unattended: true,
            mode: PermissionMode::Auto,
            provider: "codex_app_server",
        };
        assert_eq!(
            decide_access(&input, Path::new("/p"), Some(&boundary)),
            TurnAccess::WorkspaceWrite {
                root: boundary.boundary_physical().to_path_buf(),
                allow_temp_dir: false
            }
        );
    }

    #[test]
    fn contract_turn_access_negative_every_missing_grant_stays_read_only() {
        let denied = [
            access(|i| i.mode = PermissionMode::Plan),
            access(|i| i.gate = ExecutionModeGate::PlanReadOnly),
            access(|i| i.read_only_forced = true),
            access(|i| i.blind = true),
            access(|i| {
                i.provider = GEMINI;
                i.blind = true;
            }),
            access(|i| {
                i.provider = ANTIGRAVITY;
                i.blind = true;
            }),
            access(|i| {
                i.provider = ANTIGRAVITY;
                i.mode = PermissionMode::Plan;
            }),
            access(|i| i.provider = "someone_new"),
            access(|i| {
                i.mode = PermissionMode::Ask;
                i.unattended = true;
            }),
        ];
        for got in denied {
            assert_eq!(got, TurnAccess::ReadOnly);
        }
    }

    #[test]
    fn contract_turn_access_positive_unwraps_the_shell_codex_reports() {
        assert_eq!(
            shell_script(r#"/bin/zsh -lc "sed -i '' 's/a/b/' \"x y.txt\"""#).as_deref(),
            Some(r#"sed -i '' 's/a/b/' "x y.txt""#)
        );
        assert_eq!(
            shell_script("bash -c 'sudo id'").as_deref(),
            Some("sudo id")
        );
    }

    #[test]
    fn contract_turn_access_negative_leaves_other_commands_whole() {
        for raw in ["sudo id", "zsh -lc 'open", "zsh -lc a b", "python3 -c 'x'"] {
            assert_eq!(shell_script(raw), None, "{raw}");
        }
    }

    #[test]
    fn contract_turn_access_a2_relaxes_normal_config_and_ignored_while_guarding_hooks_and_envrc() {
        let root = Path::new("/ws");
        let empty = GitRunFiles::default();

        // Normal workspace config folders/files are editable in Auto mode (Decision A2).
        for allowed in [
            "/ws/.vscode/tasks.json",
            "/ws/.agents/skills/demo/SKILL.md",
            "/ws/Cargo.toml",
            "/ws/package.json",
        ] {
            let p = Path::new(allowed);
            assert_eq!(
                runs_later(&[p], &[root], &empty),
                None,
                "Decision A2 should allow normal workspace config {allowed}"
            );
        }

        // Hook dirs, unsandboxed .claude settings, .envrc, .mcp.json, and .git remain strictly guarded.
        for guarded in [
            ("/ws/.husky/pre-commit", RUNS_AS_SETTINGS),
            ("/ws/.githooks/post-merge", RUNS_AS_SETTINGS),
            ("/ws/.claude/settings.json", RUNS_AS_SETTINGS),
            ("/ws/.envrc", RUNS_AS_SETTINGS),
            ("/ws/.mcp.json", RUNS_AS_SETTINGS),
            ("/ws/.HUSKY/pre-push", RUNS_AS_SETTINGS),
            ("/ws/.git/config", RUN_BY_GIT),
        ] {
            let p = Path::new(guarded.0);
            assert_eq!(
                runs_later(&[p], &[root], &empty),
                Some(guarded.1),
                "guarded path must remain protected: {}",
                guarded.0
            );
        }

        // Ignored files are no longer refused in Auto mode (backed up in memory via Watch + ChangeNote).
        let ignored_note = ChangeNote {
            path: ".env".to_string(),
            code: IGNORED_BY_GIT,
        };
        assert_eq!(ignored_note.refusal(), None);

        for refused_code in [RUNS_AS_SETTINGS, RUN_BY_GIT, OTHER_REPOSITORY, UNDO_UNKNOWN] {
            let note = ChangeNote {
                path: "x".to_string(),
                code: refused_code,
            };
            assert!(
                note.refusal().is_some(),
                "{refused_code} must still refuse Auto writes"
            );
        }
    }

    #[test]
    fn contract_turn_access_prompts_advertise_studio_tools_for_all_vendors() {
        let auto = TurnAccess::WorkspaceWrite {
            root: PathBuf::from("/ws"),
            allow_temp_dir: true,
        };
        for mode in [&TurnAccess::AskFirst, &auto] {
            let claude = access_prompt(mode, CLAUDE);
            assert!(claude.contains("Edit 或 Write") && !claude.contains("apply_patch"));
            assert!(claude.contains("mcp__studio__delete_project_file"));
            assert!(claude.contains("mcp__studio__move_project_file"));
            assert!(claude.contains("mcp__studio__run_command"));

            let gemini = access_prompt(mode, GEMINI);
            assert!(gemini.contains("replace 或 write_file"));
            assert!(gemini.contains("studio_delete_project_file"));
            assert!(gemini.contains("studio_move_project_file"));
            assert!(gemini.contains("studio_run_command"));

            let agy = access_prompt(mode, ANTIGRAVITY);
            assert!(agy.contains("mcp_studio_write_project_file"));
            assert!(agy.contains("mcp_studio_delete_project_file"));
            assert!(agy.contains("mcp_studio_move_project_file"));
            assert!(agy.contains("mcp_studio_run_command"));
        }
    }
}
