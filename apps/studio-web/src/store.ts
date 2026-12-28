import { actionHeader } from "./localOperations.ts";
import { isLocalLoopbackHost, nextUniqueSlotId } from "./accountHelpers.ts";
import { PushOrder, stopsSpeech } from "./pushOrder.ts";
import type { ReplyEvent } from "./serenaSpeaker.ts";
import { say, sayBotName, sayIfKnown, sayThreadTitle } from "./say.ts";
import { notifyAutoReview } from "./autoReview.ts";
import { StreamDeltaBatcher } from "./streamBatcher.ts";


export interface BotAppearance3D {
  shape: string;
  accent_color: string;
}

export interface BotProfile {
  id: string;
  display_name: string;
  is_builtin: boolean;
  can_delegate: boolean;
  can_self_approve: boolean;
  can_override_verifier: boolean;
  appearance?: BotAppearance3D | null;
  system_instructions?: string;
  bound_provider?: string | null;
  bound_account_slot?: string | null;
  bound_model_id?: string | null;
  bound_effort?: string | null;
  allowed_tools?: string[];
  writes_files?: boolean;
}

export interface McpConfirmation {
  name: string;
  ticket: string;
  tool: string;
  code: string;
  arguments_redacted: string;
  arguments_truncated: boolean;
  expires_at_ms: number;
  workspace_id: string;
  workspace_root: string | null;
}

export interface ApprovalTicket {
  approval_id: string;
  workspace_id: string;
  thread_id: string;
  bot_id: string;
  tool_name: string;
  summary: string;
  payload_json: string;
  payload_sha256: string;
  status: "pending" | "approved_once" | "consumed" | "rejected" | "expired";
  created_at_ms: number;
  expires_at_ms: number;
  decided_at_ms: number | null;
  decision_reason: string | null;
}

export interface GovernedSkill {
  skill_id: string;
  title: string;
  applies_to: string[];
  requires_tools: string[];
  body: string;
  body_sha256: string;
  referenced_in_index: boolean;
  status: "staged" | "disabled" | "enabled" | "rejected";
  source_path: string | null;
  approved_body_sha256: string | null;
  created_at_ms: number;
  updated_at_ms: number;
}

export interface GovernedMethodPack {
  pack: MethodPackV1;
  body_sha256: string;
  is_builtin: boolean;
  status: "staged" | "disabled" | "enabled" | "rejected";
  approved_body_sha256: string | null;
  created_at_ms: number;
  updated_at_ms: number;
}

export interface ContextBillReport {
  always_on_utf8_bytes: number;
  always_on_estimated_tokens: number;
  assembled_utf8_bytes: number;
  max_always_on_utf8_bytes: number;
  max_always_on_tokens: number;
  max_assembled_utf8_bytes: number;
  skill_count: number;
  violations: string[];
  passed: boolean;
}

export interface PartnerAssistSelection {
  recommend_workflow: boolean;
  convert_to_professional_spec: boolean;
  guided_clarification: boolean;
  execute_verbatim: boolean;
}

export interface MethodPackV1 {
  schema_version: number;
  id: string;
  domain: string;
  version: string;
  license: string;
  provenance: {
    source_name: string;
    url_or_ref: string;
    verified_at: string;
  };
  applicability_conditions: string[];
  terminology_map: Array<{
    layperson_phrase: string;
    domain_term: string;
    plain_explanation: string;
  }>;
  decisive_questions: Array<{
    question: string;
    impact: string;
    default_if_skipped: string;
  }>;
  workflow_steps: string[];
  pitfalls_counterexamples: string[];
  verification_checks: string[];
  requires_user_approval_before_side_effect: boolean;
}

export interface HabitPreference {
  key: string;
  value: string;
  enabled: boolean;
}

export interface RejectedProposalRecord {
  proposal_key: string;
  reason: string;
  rejected_at_ms: number;
}

export interface UserDecisionRecord {
  decision_id: string;
  revision: number;
  summary: string;
  active: boolean;
  invalidated_by_revision: number | null;
}

export interface ExecutionApprovalRecord {
  approval_id: string;
  scope: string;
  single_use: boolean;
  bound_decision_revision: number;
  status: "active" | "consumed" | "invalidated_by_pivot" | "revoked";
  created_at_ms: number;
  invalidated_by_revision: number | null;
  consumed_at_ms: number | null;
}

export interface PartnerStateSnapshot {
  roster: BotProfile[];
  suggestions_muted: boolean;
  personalization_enabled: boolean;
  habits: Record<string, HabitPreference>;
  rejected_proposals: Record<string, RejectedProposalRecord>;
  decisions: Record<string, UserDecisionRecord>;
  decision_revision: number;
  active_plan_revision: number;
  approvals: Record<string, ExecutionApprovalRecord>;
}

export interface WorkspaceItem {
  workspace_id: string;
  root_path: string;
  display_name: string;
  created_at_ms: number;
  updated_at_ms: number;
}

export interface ThreadItem {
  thread_id: string;
  workspace_id: string;
  channel_kind: string;
  title: string;
  active_bot_id: string;
  has_explicit_owner?: boolean;
  write_granted_json: string;
  group_mode?: string;
  permission_mode?: "plan" | "ask" | "auto";
  bot_hops_total?: number;
  pair_hops_json?: string;
  pinned: boolean;
  archived: boolean;
  forked_from_thread_id: string | null;
  forked_from_message_id: string | null;
  created_at_ms: number;
  updated_at_ms: number;
}

export interface HandoffProposal {
  from_role: string;
  to_role: string;
  to_display_name: string;
  to_writes_files: boolean;
  reason: string;
  status: string;
}

export interface ThreadQueueItem {
  queue_id: string;
  workspace_id: string;
  thread_id: string;
  claim_token: string;
  prompt: string;
  bot_id: string;
  target_bot_ids: string[];
  channel: string;
  provider: string;
  model_id: string;
  status: string;
  dispatched_message_id: string | null;
  created_at_ms: number;
}

export interface QueueRecoveryReport {
  completed_from_history: string[];
  paused_after_crash: string[];
  pending_queued: number;
}

export interface SideNoteResult {
  ok: boolean;
  readonly: boolean;
  persisted: boolean;
  context_messages: number;
  answer: string;
}

export interface StudioMessage {
  seq: number;
  message_id: string;
  workspace_id?: string;
  thread_id?: string;
  role: string;
  bot_id: string;
  bot_name: string;
  content: string;
  channel: string;
  model_requested: string;
  model_confirmed: string | null;
  effort_requested?: string;
  effort_confirmed?: string | null;
  receipt_confirmation: string;
  route_source?: string;
  execution_mode?: string;
  read_only_forced?: boolean;
  reply_to_message_id?: string | null;
  question_id?: string | null;
  quoted_question_snapshot?: string | null;
  selected_choice?: string | null;
  bot_source?: string | null;
  handoff?: HandoffProposal | null;
  assist_summary: Record<string, unknown> | null;
  activity_steps?: ActivityStep[];
  provider?: string | null;
  account_label?: string | null;
  attachments?: AttachmentView[];
  latency_ms: number;
  created_at_ms: number;
}

export interface AttachmentView {
  attachment_id: string;
  name: string;
  mime: string;
  size: number;
  kind: "image" | "file";
}

export interface ActivityFileChange {
  path: string;
  change: string;
  added: number;
  removed: number;
}

export interface ActivityStep {
  step_id: string;
  kind: "thinking" | "command" | "read" | "file_change" | "search" | "tool" | "permission";
  status: "running" | "completed" | "failed" | "declined" | "interrupted";
  title: string;
  detail: string | null;
  files: ActivityFileChange[];
  started_at_ms: number;
  duration_ms: number | null;
}

export type LoopReminder = "token_growth" | "cache_expired" | "long_turn";

export interface LoopHalt {
  level: "paused" | "stopped";
  reason: string;
  detail: string;
  at_ms: number;
  checkpoint_id: string | null;
}

export interface LoopCheckpointInfo {
  checkpoint_id: string;
  source_thread_id: string;
  target_thread_id: string | null;
  consumed: boolean;
  created_at_ms: number;
  trust: "current" | "verify_first" | "invalid";
  trust_reason: string;
}

export interface LoopView {
  threadId: string;
  halt: LoopHalt | null;
  contextTokens: number;
  checkpoint: LoopCheckpointInfo | null;
  reminders: LoopReminder[];
  coldWakeMultiplier: number;
}

export interface DiscoveredCli {
  protocol: string;
  binary_path: string | null;
  available: boolean;
}

export interface OfficialCliInventory {
  codex: DiscoveredCli;
  agy_acp: DiscoveredCli;
  claude: DiscoveredCli;
  gemini: DiscoveredCli;
}

export interface ExternalVoiceAssets {
  python_bin: string;
  asr_daemon_script: string | null;
  tts_daemon_script: string | null;
  serena_anchor_wav: string | null;
  hf_cache_has_qwen3_asr: boolean;
  hf_cache_has_qwen3_tts: boolean;
  strict_offline_sandbox_available: boolean;
}

export type VoiceMode = "off" | "dictation" | "continuous";
export type VoiceEngineName = "asr" | "tts";

export interface VoiceEngineView {
  phase: "cold" | "starting" | "protocol_ready" | "model_loaded" | "failed";
  device: "gpu_metal" | "cpu_fallback" | null;
  reason: string | null;
}

export interface VoiceView {
  mode: VoiceMode;
  windowId: string;
  anchor: { verified: boolean; rejection: string | null } | null;
  engines: Record<VoiceEngineName, VoiceEngineView>;
  cpuFallback: { captureId: string; reason: string; estimateMs: number } | null;
}

const COLD_VOICE_ENGINE: VoiceEngineView = { phase: "cold", device: null, reason: null };

export interface MemoryItem {
  item_id: string;
  repo_id: string;
  kind: string;
  entity_key: string;
  body: string;
  source_ref: string;
}

export interface HyperDiveSessionState {
  running: boolean;
  socket_path: string;
  isolated_process: boolean;
  daemon_status: Record<string, unknown> | null;
}

export interface HyperDiveSessionLeaseView {
  lease_id?: string;
  workspace_id?: string;
  thread_id?: string;
  granted_estop_epoch?: number;
  granted_at_ms?: number;
  active: boolean;
}

export interface StoredIntentItem {
  intent: {
    action_id: string;
    task_id: string;
    lease_epoch: number;
    permission: string;
    expires_at_ms: number;
  };
  state: string;
  note: string | null;
}

export interface WorkspaceFreezeStatus {
  active: boolean;
  boundary_dir: string | null;
  acquired_at_ms: number | null;
}

export interface EgressStatus {
  ok: boolean;
  chain_valid: boolean;
  verified_count?: number;
  error?: string;
  seq?: number;
}

export interface DiscoveredModelEntry {
  model_id: string;
  display_name: string;
  supported_efforts: string[];
  default_effort?: string | null;
  effort_model_ids?: Record<string, string>;
}

export interface ModelFields {
  provider: string;
  model_id: string;
  account_slot?: string;
  effort?: string;
  follow_bot_binding: boolean;
}

export interface CustomApiProfileView {
  slot_id: string;
  dialect: string;
  endpoint_url: string;
  target_host: string;
  model_id: string;
}

export interface AccountSlotView {
  slot_id: string;
  label: string;
  vendor: string;
  provider_key: string;
  protocol: string;
  profile_dir: string;
  use_default_host_home: boolean;
  custom_api?: CustomApiProfileView | null;
  has_api_key: boolean;
  key_file_mode: string | null;
  isolation_env_keys: string[];
  codex_config_file_store_verified: boolean;
  isolated_keychain_ready?: boolean;
  login_modes: string[];
  can_check_login: boolean;
  can_query_quota: boolean;
  discovered_models: DiscoveredModelEntry[];
  last_models_refreshed_ms: number | null;
  created_at_ms: number;
}

export interface AccountLoginView {
  slot_id: string;
  mode: string;
  phase: "starting" | "waiting" | "checking" | "succeeded" | "failed" | "cancelled" | "timed_out";
  reason: string | null;
  exit_code: number | null;
  url: string | null;
  device_code: string | null;
  account_email?: string | null;
  auth_method?: string | null;
  started_at_ms: number;
  deadline_ms: number;
  ended_at_ms: number | null;
}

export interface AccountLoginCheck {
  signed_in: boolean | null;
  reason: string | null;
  checked_at_ms: number;
  account_email?: string | null;
  auth_method?: string | null;
}

export interface DiscoveredLocalAccount {
  vendor: string;
  installed: boolean;
  binary_name: string;
  can_check_login: boolean;
  signed_in: boolean | null;
  account_email?: string | null;
  auth_method?: string | null;
  reason?: string | null;
  already_connected_slot_id: string | null;
  suggested_slot_id: string;
  suggested_label: string;
}

export interface QuotaPoolBucketView {
  pool_id: string;
  pool_label: string;
  remaining_percent: number | null;
  reset_epoch_ms: number | null;
  source: string;
  observed_at_ms: number | null;
  estimated_tokens_used: number;
  exhausted: boolean;
}

export interface QuotaAccountNode {
  slot_id: string;
  label: string;
  vendor: string;
  availability: string;
  identity_bound: boolean;
  refresh_in_flight: boolean;
  last_healthy_refresh_ms: number | null;
  last_failed_refresh_ms: number | null;
  last_refresh_error: string | null;
  pools: QuotaPoolBucketView[];
}

export interface QuotaVendorGroup {
  vendor: string;
  display_name: string;
  accounts: QuotaAccountNode[];
}

export interface OrdinaryChatUsageStats {
  total_turns: number;
  total_input_tokens: number;
  total_output_tokens: number;
  total_units: number;
}

export interface QuotaHierarchySnapshot {
  schema_version: number;
  sync_chat_blocking_ms: number;
  healthy_ttl_ms: number;
  failed_backoff_ms: number;
  vendors: QuotaVendorGroup[];
  ordinary_chat_usage: OrdinaryChatUsageStats;
}

export interface DesktopPendingConfirmationOption {
  choice: string;
  literal: string;
}

export interface DesktopPendingConfirmation {
  pending_id: string;
  project_id: string;
  thread_id: string;
  client_window_id: string;
  intent_digest: string;
  target_app: string;
  user_words: string;
  risk?: string;
  risk_reason?: string | null;
  options: DesktopPendingConfirmationOption[];
  expires_in_ms: number;
}

export interface HyperDiveSettingsView {
  hotkey: string;
  model_speed: "fast" | "balanced" | "accurate";
  mouse_speed: "slow" | "normal" | "fast";
  custom_instructions: string;
  type_while_working: boolean;
  safety_policy: "confirm_high_risk" | "confirm_every_task" | "session_lease";
  default_execution_mode: "pure_vision" | "assisted_native" | "browser_enhanced";
  multi_color_cursor: boolean;
  max_concurrent_sessions: number;
  updated_at_ms: number;
}

export const DEFAULT_HYPERDIVE_SETTINGS: HyperDiveSettingsView = {
  hotkey: "Option+Space",
  model_speed: "balanced",
  mouse_speed: "normal",
  custom_instructions: "",
  type_while_working: true,
  safety_policy: "confirm_high_risk",
  default_execution_mode: "pure_vision",
  multi_color_cursor: true,
  max_concurrent_sessions: 1,
  updated_at_ms: 0
};

export interface StudioState {
  connected: boolean;
  loading: boolean;
  error: string | null;
  northStarMission: string;
  productVerdict: string;
  releaseAuth: string;
  workspaceRoot: string;
  repoId: string;
  estopEngaged: boolean;
  estopEpoch: number;
  currentLeaseEpoch: number;
  recoveredOnStartup: string[];
  unresolvedIntents: StoredIntentItem[];
  workspaceFreeze: WorkspaceFreezeStatus;
  egressStatus: EgressStatus | null;
  roster: BotProfile[];
  knownTools: string[];
  teamDefaultBot: string;
  billingPolicy: string;
  partnerState: PartnerStateSnapshot;
  methodPacks: MethodPackV1[];
  approvals: ApprovalTicket[];
  mcpConfirmations: McpConfirmation[];
  governedSkills: GovernedSkill[];
  governedMethodPacks: GovernedMethodPack[];
  contextBill: ContextBillReport | null;
  officialClis: OfficialCliInventory | null;
  accounts: AccountSlotView[];
  accountLogins: Record<string, AccountLoginView>;
  accountLoginChecks: Record<string, AccountLoginCheck>;
  quotaHierarchy: QuotaHierarchySnapshot | null;
  passiveCliInvocations: number;
  voiceAssets: ExternalVoiceAssets | null;
  voice: VoiceView;
  hyperdiveBinAvailable: boolean;
  hyperdiveHalted: boolean;
  hyperdiveSettings: HyperDiveSettingsView;
  hyperdiveSession: HyperDiveSessionState;
  hyperdiveSessionLease: HyperDiveSessionLeaseView | null;
  pendingDesktopConfirmation: DesktopPendingConfirmation | null;
  workspaces: WorkspaceItem[];
  threads: ThreadItem[];
  activeWorkspaceId: string;
  activeThreadId: string;
  activeTurnEpoch: number;
  turnBusy: boolean;
  threadQueue: ThreadQueueItem[];
  queueRecoveryOnStartup: QueueRecoveryReport;
  messages: StudioMessage[];
  latestSeq: number;
  memoryItems: MemoryItem[];
  mcpProposalRevision: number;
  projectCenterRevision: number;
  arenaRevision: number;
  projectCenterLastPath: string;
  projectCenterLastSha: string;
  efficiencyRevision: number;
  politeAnnouncement: string;
  assertiveAnnouncement: string;
  workspaceProblem: string;
  diffRevision: number;
  browserRevision: number;
  loop: LoopView | null;
}

declare global {
  interface Window {
    __STUDIO_SESSION__?: { token?: string; apiBase?: string };
  }
}

function resolveSession(): { token: string; apiBase: string } {
  const injected = window.__STUDIO_SESSION__;
  let token = injected?.token ?? "";
  if (!token && window.location.hash.startsWith("#token=")) {
    token = decodeURIComponent(window.location.hash.slice("#token=".length));
    try {
      window.history.replaceState(null, "", window.location.pathname + window.location.search);
    } catch (_e) {}
  }
  const apiBase = injected?.apiBase ?? window.location.origin;
  return { token, apiBase };
}

export function haltSummary(halt: LoopHalt): string {
  switch (halt.reason) {
    case "repeated_failure":
      return say("同一个错误连续出现了两次，已先暂停，避免继续消耗额度。换一个模型后可以直接重发。");
    case "no_progress":
      return say("连续两轮得到相同结果，没有新进展，已先暂停。");
    default:
      return `${halt.detail}。`;
  }
}

function upsertStep(steps: ActivityStep[], step: ActivityStep): ActivityStep[] {
  return steps.some((s) => s.step_id === step.step_id)
    ? steps.map((s) => (s.step_id === step.step_id ? step : s))
    : [...steps, step];
}

const ERROR_TEXT: Record<string, string> = {
  bot_account_missing: "这个 Bot 绑定的账号已经不在了，消息没有发出，也没有换用别的账号。请到设置里给它重新选一个账号。",
  concurrent_edit_detected: "文件在你查看之后又被修改，操作没有执行，新内容保持原样。",
  blocked_by_bash_guard: "这条命令风险过高，已被安全守卫拒绝。",
  pty_session_workspace_mismatch: "这个终端属于另一个项目，操作没有执行。",
  lane_has_uncommitted_work: "工作树里还有未提交的内容，没有回收。请先提交或移走。",
  lane_path_overlap: "计划改动的范围与另一个工作树重叠，没有新建。",
  lane_already_exists: "同名的工作树或分支已存在，请换个名称。",
  lane_not_found: "找不到这个由本应用创建的工作树。",
  lane_id_format: "名称只能用小写字母、数字和连字符，最多 40 个字符。",
  planned_path_outside_project: "计划改动的路径必须在项目内。",
  planned_paths_required: "请填写计划改动的文件或目录。",
  lane_is_active_workspace: "当前正打开这个工作树，请先切换到其他项目再回收。",
  worktree_locked: "这个工作树已被 Git 锁定，没有回收。",
  operation_in_progress: "工作树里有未完成的合并或变基，没有回收。",
  workspace_is_not_repo_root: "当前项目不是 Git 仓库的根目录，暂不支持新建工作树。",
  no_commit_yet: "仓库还没有任何提交，无法新建工作树。",
  unmerged_paths: "仓库里有未解决的合并冲突，请先处理。",
  submodules: "仓库包含子模块，暂不支持新建工作树。",
  submodules_in_lane: "工作树里有子模块，Studio 查不到里面有没有未提交的内容，所以没有回收。确认不需要后，请在终端用 git worktree remove 回收。",
  git_failed: "Git 执行失败，没有改动任何文件。",
  git_bare_repository: "这个文件夹里直接放着 Git 的内部文件（HEAD、config、objects）。它可能是伪造的仓库，里面的设置会让 Git 执行别的程序，所以 Studio 没有在这里运行 Git。",
  git_repository_changed: "这个文件夹的 Git 仓库和之前记录的不一样，Studio 已停止读取。请在“Diff/审查”里查看并确认。",
  git_repository_unknown: "Studio 的仓库记录读不出来或存不进去，所以没有运行 Git。请在“Diff/审查”里查看并确认。",
  git_repository_changed_again: "仓库刚刚又变了，请重新看一遍再确认。",
  git_repository_not_saved: "没能保存这次确认。请检查 Studio 数据文件夹的剩余空间和权限，再试一次。",
  git_timed_out: "Git 一直没有完成，已经停止。可能是 .git/config 里配置的过滤程序卡住了，请检查后重试。",
  pty_session_not_found: "终端会话已不存在，请新建终端。",
  nothing_to_change: "没有需要处理的改动。",
  foreign_git_lock_present: "Git 正被其他程序使用，请稍后重试。",
  checkpoint_record_corrupt: "这个检查点的记录已损坏，为安全起见没有回滚任何内容。",
  checkpoint_objects_missing: "这个检查点的快照在仓库里找不到了（可能被清理或换了仓库），没有回滚任何内容。",
  checkpoint_not_persisted: "回滚前没能把进度存到磁盘，为防止崩溃后说不清状态，这次没有回滚。请稍后重试。",
  checkpoint_undo_interrupted: "这个检查点上次回滚中途中断，不会再次执行。请在检查点列表里查看可能写了一半的文件。",
  checkpoint_repo_mismatch: "这个检查点属于另一个仓库或已移动的目录，没有回滚任何内容。",
  changed_since_listed: "文件在列出之后又被修改，没有覆盖。请刷新后再确认。",
  unsafe_restore_target: "这个文件不能安全地恢复（路径不安全，或回滚前它可能不在版本管理里），没有改动。",
  unknown_checkpoint: "找不到这个检查点，或这个文件不在可恢复的列表里。",
  stale_checkpoint_already_consumed: "这个检查点已经用过了，不能再次回滚。",
  dialogue_rollback_failed: "对话没能回滚，所以文件一个都没动。请稍后重试。",
  git_undo_failed: "回滚没有完成，Git 返回了错误。",
  checkpoint_scope_mismatch: "这个检查点不属于当前话题。",
  freeze_boundary_violation: "该文件在已冻结的编辑边界之外，操作没有执行。",
  permission_mode_plan_readonly: "当前是 Plan 只读模式，操作没有执行。",
  filesystem_without_atomic_swap: "项目所在的磁盘不支持安全替换，操作没有执行。",
  estop_engaged: "当前操作已被阻止。",
  hyperdive_daemon_not_running: "HyperDive 未开启。请先点击左下角 HyperDive 图标打开开关，再让模型操作桌面应用。",
  no_model_configured: "还没有可用的账号或模型。请先在「设置 → 账号与 API」接入账号或配置本地/自定义 API。",
  provider_unsupported: "不支持的模型通道。请先在输入框下方选择已接入的账号或自定义 API。",
  side_note_needs_model: "还没有可用的模型。请先在输入框下方选一个账号和模型，再问一次。",
  side_note_timed_out: "模型 3 分钟内没有回答，已停止。请再试一次，或换一个模型。",
  side_note_failed: "模型没有给出回答。请检查账号是否已登录、额度是否够用，再试一次。",
  schedule_not_ready: "没有可用的排行榜数据，无法自动选模型。",
  invalid_api_key: "密钥里有不能用的字符，请重新复制一次。",
  schedule_write_failed: "没能保存调度设置。请检查磁盘空间后再试。",
  ranking_no_key: "请先填写排行榜密钥。",
  ranking_key_rejected: "排行榜网站不接受这个密钥。请检查后重新填写。",
  ranking_rate_limited: "今天的免费查询次数用完了，明天会自动再试。原有数据不变。",
  ranking_fetch_failed: "没能连上排行榜网站。原有数据不变，请稍后再试。",
  ranking_fetch_timeout: "排行榜网站没有及时回应。原有数据不变，请稍后再试。",
  ranking_response_too_large: "排行榜网站返回的数据过大，没有使用。原有数据不变。",
  ranking_bad_response: "读不懂排行榜网站返回的数据，没有使用。原有数据不变。",
  ranking_empty: "排行榜网站没有返回模型。原有数据不变。",
  ranking_key_changed: "更新期间密钥变了，这次结果没有使用。请再更新一次。",
  browser_missing: "没有找到 Chrome，无法打开隔离浏览器。",
  browser_already_running: "已经有一个隔离浏览器在运行，请先关闭它。",
  browser_not_running: "浏览器已经关闭，请重新打开。",
  browser_token_invalid: "这个操作权限已失效，请关闭浏览器后重新打开。",
  browser_scope_violation: "当前权限不允许这个操作。",
  browser_other_thread: "浏览器正由另一个话题使用，操作没有执行。",
  browser_system_dialog: "检测到系统密码弹窗，浏览器已关闭。处理完弹窗后可以重新打开。",
  browser_url_rejected: "只能打开 http 或 https 网址，且网址里不能带账号密码。",
  browser_action_rejected: "这个元素不支持该操作，或没有找到对应的选项。",
  browser_human_required: "这里涉及密码、验证码或支付信息，请点“由我来操作”亲自填写。",
  browser_navigation_failed: "网页打不开，请检查网址或网络。",
  browser_tab_gone: "网页窗口已关闭，请关闭浏览器后重新打开。",
  browser_human_in_control: "浏览器正由你操作，交还后才能继续。",
  browser_snapshot_stale: "页面已经变化，请刷新画面后再操作。",
  browser_element_disabled: "这个元素目前不可用。",
  browser_element_unreachable: "这个元素被遮挡或不可见，没有点击。",
  browser_timeout: "网页长时间没有响应，操作可能没有完成，请刷新画面确认。",
  browser_failed: "浏览器操作失败，请刷新画面确认后重试。",
  provider_does_not_accept_images: "当前模型通道不支持图片。请换用 Codex、Claude 或 Antigravity，或移除图片。",
  upstream_does_not_accept_images: "当前模型通道不支持图片。请换一个模型，或移除图片。",
  file_attachments_not_supported_yet: "目前只能发送图片，请移除其他文件。",
  too_many_attachments: "一条消息最多带 10 个附件。",
  attachment_not_found: "图片已不在本机，请重新添加。",
  attachment_too_large: "超过 10MB 上限。",
  strict_wait_quota_exhausted: "这个账号的额度已用完。请换一个账号，或等额度恢复。厂商没给恢复时间时，10 分钟后可以再试。",
  account_slot_not_found: "找不到所选的账号，请重新选择。",
  root_budget_exhausted: "这个任务的预算已用完。",
  egress_blocked: "内容里疑似含有密钥，已阻止发送。请删除后重试。",
  loop_paused: "本会话已暂停，请先在循环控制里处理。",
  loop_stopped: "本会话已停止，请先在循环控制里处理。",
  message_not_found: "这条消息已不存在，请刷新话题。",
  scope_mismatch: "当前话题已切换，操作没有执行。",
  preview_unavailable: "预览端口没有启动，请重启应用。",
  preview_file_not_found: "文件不存在，或不允许预览（隐藏文件和密钥文件不会显示）。",
  preview_file_is_binary: "这是二进制文件，没有源码可看。",
  same_vendor_review_not_heterogeneous: "审查方和作者是同一家，请换另一家的模型。",
  reviewer_model_vendor_unknown: "从型号名看不出审查模型是哪一家的，没有审查。请换一个型号，或改用厂商自己的通道。",
  reviewer_provider_not_official: "这个通道不能用来盲审。",
  no_head_commit: "项目还没有提交，没有可审查的内容。",
  head_too_large_for_full_review: "当前提交太大，一次审不完，没有给出结论。",
  too_many_review_batches: "当前提交太大，一次审不完，没有给出结论。",
  reviewer_unavailable: "审查模型没有回应，没有给出结论。请检查登录或额度，或换一个模型。",
  queue_item_not_claimable: "这条消息已发出或已取消。",
  proposal_not_found: "这条写入请求已不存在，请刷新。",
  proposal_already_decided: "这条写入请求已经处理过了。",
  proposal_workspace_mismatch: "这条写入属于另一个项目，请切换到对应项目后再处理。",
  proposal_repo_mismatch: "项目的记忆仓已变化，这条写入不能再批准，请拒绝。",
  memory_repo_read_only: "本项目记忆是只读，不能写入。请先把信任改为可读写。",
  memory_repo_access_denied: "本项目记忆信任为拒绝，不能写入。",
  memory_body_contains_secret: "内容里疑似含有密钥，已拒绝写入。",
  memory_write_failed: "写入记忆失败，请稍后重试。",
  memory_conflicts_with_veto: "这条写入的主题已被你设为否决项，不能写入或批准。",
  path_read_only: "这个文件在项目中心里只读。",
  path_not_allowed: "项目中心不能修改这个位置。",
  invalid_path: "文件路径不合法。",
  symlink_forbidden: "路径里有符号链接，为安全起见已拒绝。",
  file_too_large: "文件超过大小上限（文本 512KB，图片 5MB）。",
  not_utf8_text: "这不是 UTF-8 文本，不能在这里编辑。",
  file_not_found: "文件已不存在，请刷新。",
  rules_changed_reload: "规则文件刚被改过，请重新阅读后再确认信任。",
  backup_failed: "备份被覆盖的版本失败，没有保存。",
  write_failed: "写入文件失败，没有保存。",
  wal_rejected: "操作没有通过执行日志检查，没有保存。",
  project_center_failed: "项目中心出错，请稍后重试。",
  too_many_plan_files: "同一分钟内的计划文件太多，请稍后再存。",
  arena_task_length: "请写任务，最多 20000 字。",
  arena_task_contaminated: "任务里含有评分结果或比赛证据的路径，会影响公平，请去掉。",
  arena_contestant_count: "参赛者要有 2 到 4 位。",
  arena_needs_official_model: "参赛者和裁判只能用 Codex、Claude、Gemini 或 Antigravity，并填写模型。",
  arena_judge_is_contestant: "裁判不能用参赛的账号或模型，请换一位。",
  arena_already_running: "这个项目已经有一场比赛在进行，请等它结束或先停止。",
  arena_not_running: "这场比赛已经结束了。",
  arena_still_running: "比赛还没结束。",
  arena_not_found: "找不到这场比赛的记录。",
  arena_other_workspace: "这场比赛属于另一个项目，请先切换过去。",
  arena_patch_missing: "这份改动不在了，或者文件被改过，不能采用。",
  arena_patch_conflict: "你的项目从比赛开始后改到了同一处，没有采用，文件没有变化。",
  arena_already_applied: "已经采用过一份，请先撤销，再换另一份。",
  arena_nothing_applied: "这场比赛没有采用过改动。",
  arena_undo_conflict: "采用之后你又改到了同一处，不能自动撤销，文件没有变化。",
  arena_copy_failed: "没有建成项目副本。",
  arena_failed: "竞技场出错，请重试。",
  checkpoint_failed: "没有建成检查点，所以没有改动你的项目。",
  model_unavailable: "模型没有成功回复，具体原因见完整回复。",
  timed_out: "超过了限定时间。",
  no_changes: "没有改动任何文件。",
  no_files_in_answer: "回复里没有按格式写出文件，不算交卷。",
  answer_cut_off: "回复没有写完就断了，不算交卷。",
  file_path_missing: "回复里有文件没写路径，不算交卷。",
  file_written_twice: "回复里同一个文件写了两次，不算交卷。",
  file_path_refused: "回复里的文件路径不在项目内，已拒绝。",
  link_or_nested_repo_change: "改动里有符号链接或嵌套仓库，已拒绝。",
  patch_failed: "没有整理出改动。",
  evidence_write_failed: "证据没有存下来，请检查磁盘空间。",
  hyperdive_binary_missing: "没有找到 HyperDive 程序。",
  target_app_required: "请先选择要操作的应用。",
  target_app_not_running: "目标应用没有打开，没有动鼠标和键盘。请先打开它。",
  activate_failed: "没能把目标应用切到最前面，没有动鼠标和键盘。请检查“辅助功能”权限。",
  target_app_not_in_front: "没能把目标应用切到最前面，为避免点错窗口，没有执行。",
  division_by_zero: "这个算式除以了零，没有执行。",
  no_drawable_canvas: "备忘录里没有能画图的画布，没有执行，也不会用表情或粘贴代替。",
  unsaved_changes_present: "应用里还有没保存的改动，没有执行。请先保存。",
  saved_state_unknown: "读不到应用有没有保存，为避免丢失内容，没有执行。",
  dialog_open: "应用里还开着弹窗，没有执行。请先处理弹窗。",
  desktop_task_running: "上一个桌面任务还在进行，请等它结束。",
  pending_expired: "超过 60 秒没有确认，已失效，操作没有执行。",
  pending_already_used: "这次确认已经用过，没有重复执行。",
  pending_cancelled: "这次操作已取消，没有执行。",
  pending_stale_estop: "操作已中断，这次确认已失效。请重新发起。",
  pending_scope_mismatch: "项目或话题已经切换，操作没有执行。请重新发起。",
  pending_window_mismatch: "请在发起操作的那个窗口里确认。",
  pending_not_found: "这次确认已不存在，操作没有执行。请重新发起。",
  hyperdive_task_failed: "操作没有完成。",
  focus_lost: "最前面的窗口换了，操作已停下，没有看其他窗口的画面。",
  no_progress_screen_unchanged: "画面连续几轮没有变化，操作已停下。",
  decision_older_than_screen_limit: "模型想了超过 24 秒，画面可能已经变了，所以没有照做。可以换一个更快的模型。",
  max_rounds_reached: "轮数用完了还没做完，操作已停下。",
  emergency_stop_active: "当前操作已中断。",
  no_verified_operation_evidence: "模型说做完了，但没有一步操作让画面发生变化，不算完成。",
  invalid_web_url: "网址不对，请填 http:// 或 https:// 开头的完整网址。",
  web_window_unavailable: "没有找到桌面版程序，打不开网页窗口。",
  web_window_start_failed: "网页窗口没有打开。",
  web_window_closed: "网页窗口被关掉了，操作已停下。",
  web_window_identity_mismatch: "打开的窗口不是 Studio 的网页窗口，没有执行。",
  web_page_load_timeout: "网页 20 秒没有加载完，没有执行。",
  evidence_inconsistent: "操作做完了，但操作记录前后对不上，结果不可信，请自己检查。",
  goal_too_long: "任务描述太长，请缩短一些。",
  missing_input_monitoring_access: "缺少“输入监控”权限，没法在你操作时让出键鼠，所以没有执行。请在系统设置里打开后重试。",
  input_watch_lost: "监听你的鼠标和键盘时中断了，操作已停下。",
  voice_in_use: "语音正在使用，请先结束语音对话或朗读，再开始自检。",
  invalid_slot_id: "账号 ID 只能用字母、数字、下划线和连字符，最多 64 个字符。",
  duplicate_slot_id: "这个账号 ID 已经用过了，请换一个。",
  invalid_custom_api_profile: "自定义 API 的信息不正确。请检查接口地址、主机和密钥。",
  egress_host_not_allowlisted: "接口地址的主机和「允许访问的主机」不一致。",
  official_cli_missing: "本机没有找到对应的命令行工具，请先安装。",
  login_already_running: "这个账号正在登录，请先完成或取消。",
  login_not_running: "这个账号没有正在进行的登录。",
  account_closing: "这个账号正在删除。",
  login_needs_terminal: "这个账号只能在终端里登录，请获取登录命令。",
  login_url_not_ready: "登录网址已失效，请重新登录。",
  login_url_open_failed: "没有打开浏览器。请复制登录网址，自己在浏览器里打开。",
  login_status_unclear: "官方命令没有给出明确结果。",
  could_not_start: "命令行工具没有启动成功，请确认它能正常运行。",
  keychain_unavailable: "这个账号的独立钥匙串打不开，没有启动命令行工具。",
  server_shutting_down: "应用正在退出，操作没有执行。",
  vendor_query_unsupported: "这个厂商没有可以直接查询的命令。",
  quota_query_refused_by_vendor: "没有查到余量，官方命令行工具拒绝了查询。请先检查登录状态。",
  quota_query_failed: "没有查到余量，官方命令行工具没有给出结果。请先检查登录状态。",
  quota_query_timed_out: "没有查到余量，官方命令行工具 30 秒内没有回答。",
  quota_answer_unrecognised: "没有查到余量，官方命令行工具返回的格式无法识别，可能是版本变了。",
  quota_not_reported: "官方命令行工具没有提供这个账号的余量。",
  acp_sandbox_unavailable: "只读沙箱没能启动，所以没有运行这个模型通道，也没有改成不受限制地运行。请重启 Studio 再试，或换用 Codex、Claude。",
  acp_sandbox_refused_to_start: "只读沙箱没能启动，所以没有运行这个模型通道，也没有改成不受限制地运行。请重启 Studio 再试，或换用 Codex、Claude。",
  acp_sandbox_unsupported_launcher: "这个模型的启动程序是脚本包装，只读沙箱管不住它，所以没有运行。请用官方方式重新安装 Antigravity 或 Gemini 后再试。",
  acp_sandbox_unsafe_path: "项目或配置目录的路径里有只读沙箱处理不了的字符，所以没有运行。请改名后再试。",
  acp_sandbox_prepare_failed: "只读沙箱需要的目录没有准备好，所以没有运行。请检查磁盘空间和用户目录的权限后再试。",
  acp_sandbox_blocked_startup: "这个模型启动时要运行别的命令，被只读沙箱拦下了，会话没有打开。请检查项目和用户的 .gemini/settings.json，去掉 tools.discoveryCommand 之类的启动命令后再试。",
  acp_write_tools_unavailable: "Studio 代为保存文件的本机服务没能启动，所以没有运行这个模型。请重启 Studio 再试，或换用 Codex、Claude。",
  acp_model_switch_refused: "厂商程序没有接受切换到所选模型的请求，所以这条消息没有发送，也没有改用别的模型。请在设置里刷新这个账号的模型列表，重新选一个模型后再试。",
  acp_sign_in_needed: "这个模型没有登录，或登录已失效。Antigravity 可以在设置的账号页登录，Gemini 请在终端运行一次 gemini 完成登录，然后再试。存在系统钥匙串里的 Gemini API key 在只读沙箱里用不了，请改用 Google 账号登录。",
  model_list_timeout: "等了一分钟，厂商程序没有回应，已停止查询。原来的模型列表没有变，请稍后再试。",
  model_refresh_running: "这个账号正在查询模型列表，请等它结束。",
  model_discovery_probe_failed: "没有取到模型列表。请确认这个账号已登录。",
  model_discovery_unsupported_by_cli: "这个命令行工具不提供模型列表。",
  custom_api_key_missing: "还没有填写 API 密钥，无法自动获取模型列表。",
  custom_api_key_rejected: "API 密钥被拒绝，没有取到模型列表。请检查密钥是否正确。",
  custom_api_rate_limited: "API 请求过于频繁，暂时没有取到模型列表，请稍后重试。",
  custom_api_models_http_error: "请求 API 模型列表接口失败，请检查接口地址与网络。",
  custom_api_models_bad_response: "API 返回的模型列表格式无法识别，或当前没有可用模型。",
  bot_already_exists: "同名的 Bot ID 已存在，请换一个。",
  invalid_role_id: "Bot ID 只能用小写字母、数字、下划线和短横线。",
  bot_not_found: "找不到这个 Bot，它可能已被删除。",
  invalid_bot_display_name: "请填写 Bot 的显示名称。",
  bot_instructions_too_large: "专属指令太长，请缩短后再保存。",
  folder_missing: "找不到这个文件夹，请重新选择。",
  folder_not_a_directory: "选中的不是文件夹。",
  refused_workspace_path: "这个位置不能当作项目，例如系统目录、个人主目录或快捷链接。请选一个普通的项目文件夹。",
  refused_workspace_path_canonical: "这个位置不能当作项目，例如系统目录、个人主目录或快捷链接。请选一个普通的项目文件夹。",
  workspace_register_failed: "登记项目时出错，请重试。",
  workspace_switch_failed: "项目已添加，但没能切换过去，请在左侧手动选择。",
  workspace_dir_missing: "找不到这个文件夹，请检查路径。",
  unsafe_workspace_path:
    "这个文件夹不能作为项目。请使用完整路径，且不要选系统目录、用户主目录、iCloud 或快捷方式。",
  hyperdive_binary_not_configured: "没有找到 HyperDive 程序，无法自检。",
  hyperdive_check_failed: "HyperDive 自检没有完成。",
  "Failed to fetch": "连接不上本机服务。",
  "Load failed": "连接不上本机服务。",
  efficiency_trial_conflict: "同一任务、条件和轮次已经有一条内容不同的记录，没有覆盖。",
  efficiency_trial_already_confirmed: "这条记录已经确认过，不能再改。",
  efficiency_field_conflict: "这一项已经有数据，不能改成别的值。",
  efficiency_trial_not_found: "找不到这条记录，请刷新。",
  efficiency_confirm_needs_outcome: "请选择一个结果再确认。",
  efficiency_step_name_required: "“AK 去掉某步骤”要写明去掉的是哪一步。",
  efficiency_task_id_required: "请填写任务编号。",
  efficiency_invalid_interval: "操作时间区间不合法。",
  efficiency_too_many_intervals: "操作时间区间太多。",
  efficiency_note_too_long: "备注太长。",
  efficiency_simulated_and_real_mixed: "模拟和真实数据不能混在一起统计。",
  efficiency_store_failed: "效率账本读写失败，请稍后重试。",
  efficiency_passed_needs_confirm: "真实项目的“验收通过”只能在“待你确认”里由你确认，请先登记为未验证。",
  efficiency_data_corrupt: "效率账本里有记录读不出来，为了不让分母变小，暂停统计。请导出数据库排查。",
  efficiency_model_id_too_long: "模型名太长，最多 200 字。",
  desktop_permissions_probe_unsupported: "检测功能还没接入（需要新版 HyperDive），这次没有检测，“实测可用”没有更新。",
  desktop_permissions_probe_timeout: "检测超过 5 秒没有结果，已停止。",
  desktop_permissions_spawn_failed: "HyperDive 没能启动，无法读取权限状态。",
  desktop_permissions_doctor_unreadable: "HyperDive 返回的权限信息读不出来。",
  desktop_permissions_unknown_item: "没有这个权限项。",
  desktop_permissions_open_failed: "系统设置没有打开，请手动打开“隐私与安全性”。",
  desktop_permissions_macos_only: "只有 macOS 上才有这些权限设置。",
  desktop_permissions_failed: "权限状态读取失败，请稍后重试。"
};

export function describeError(err: unknown): string {
  const raw = err instanceof Error ? err.message : String(err);
  return sayIfKnown(ERROR_TEXT[raw] ?? ERROR_TEXT[raw.split(":")[0]] ?? raw);
}

export type PtyPush =
  | { kind: "output"; session_id: string; seq: number; text: string }
  | { kind: "exit"; session_id: string }
  | { kind: "lagged" };

class StudioCowStore {
  private state: StudioState = {
    connected: false,
    loading: true,
    error: null,
    northStarMission:
      "让每个人都能以尽可能少的资源，借助人类共同积累的智慧和持续进步的 AI，把自己的想法变成现实，并始终拥有决定自己未来的权利。",
    productVerdict: "UNVERIFIED",
    releaseAuth: "CONDITIONS_NOT_MET",
    workspaceRoot: "",
    repoId: "",
    estopEngaged: false,
    estopEpoch: 1,
    currentLeaseEpoch: 1,
    recoveredOnStartup: [],
    unresolvedIntents: [],
    workspaceFreeze: {
      active: false,
      boundary_dir: null,
      acquired_at_ms: null
    },
    egressStatus: null,
    roster: [],
    knownTools: [],
    teamDefaultBot: "partner",
    billingPolicy: "subscription_only",
    partnerState: {
      roster: [],
      suggestions_muted: false,
      personalization_enabled: true,
      habits: {},
      rejected_proposals: {},
      decisions: {},
      decision_revision: 0,
      active_plan_revision: 0,
      approvals: {}
    },
    methodPacks: [],
    approvals: [],
    mcpConfirmations: [],
    governedSkills: [],
    governedMethodPacks: [],
    contextBill: null,
    officialClis: null,
    accounts: [],
    accountLogins: {},
    accountLoginChecks: {},
    quotaHierarchy: null,
    passiveCliInvocations: 0,
    voiceAssets: null,
    voice: {
      mode: "off",
      windowId: "",
      anchor: null,
      engines: { asr: COLD_VOICE_ENGINE, tts: COLD_VOICE_ENGINE },
      cpuFallback: null
    },
    hyperdiveBinAvailable: false,
    hyperdiveHalted: false,
    hyperdiveSettings: DEFAULT_HYPERDIVE_SETTINGS,
    hyperdiveSession: {
      running: false,
      socket_path: "",
      isolated_process: true,
      daemon_status: null
    },
    hyperdiveSessionLease: null,
    pendingDesktopConfirmation: null,
    workspaces: [],
    threads: [],
    activeWorkspaceId: "",
    activeThreadId: "",
    activeTurnEpoch: 1,
    turnBusy: false,
    threadQueue: [],
    queueRecoveryOnStartup: {
      completed_from_history: [],
      paused_after_crash: [],
      pending_queued: 0
    },
    messages: [],
    latestSeq: 0,
    memoryItems: [],
    mcpProposalRevision: 0,
    projectCenterRevision: 0,
    arenaRevision: 0,
    projectCenterLastPath: "",
    projectCenterLastSha: "",
    efficiencyRevision: 0,
    politeAnnouncement: "",
    assertiveAnnouncement: "",
    workspaceProblem: "",
    diffRevision: 0,
    browserRevision: 0,
    loop: null
  };

  private waitingApprovals = new Map<
    string,
    { run: () => Promise<void>; cancel: (reason: string) => void }
  >();
  private listeners = new Set<() => void>();
  private ptyListeners = new Set<(event: PtyPush) => void>();
  private readonly replyListeners = new Set<(event: ReplyEvent) => void>();
  private readonly modelRefreshInFlight = new Map<string, Promise<number>>();
  private readonly streamBatcher = new StreamDeltaBatcher({
    onFlush: (deltas, latestSeq) => this.flushStreamDeltas(deltas, latestSeq)
  });
  private ws: WebSocket | null = null;
  private reconnectTimer: number | null = null;
  private pendingDesktopTimer: number | null = null;
  private readonly session = resolveSession();

  getSnapshot = (): StudioState => this.state;

  subscribe = (listener: () => void): (() => void) => {
    this.listeners.add(listener);
    return () => this.listeners.delete(listener);
  };

  subscribePty = (listener: (event: PtyPush) => void): (() => void) => {
    this.ptyListeners.add(listener);
    return () => this.ptyListeners.delete(listener);
  };

  private emitPty(event: PtyPush): void {
    for (const l of this.ptyListeners) {
      l(event);
    }
  }

  onReply(listener: (event: ReplyEvent) => void): () => void {
    this.replyListeners.add(listener);
    return () => this.replyListeners.delete(listener);
  }

  private emitReply(event: ReplyEvent): void {
    for (const listener of this.replyListeners) listener(event);
  }

  private inActiveScope(payload: Record<string, unknown>): boolean {
    return (
      payload.workspace_id === this.state.activeWorkspaceId && payload.thread_id === this.state.activeThreadId
    );
  }

  // RATIONALE: components announce through the single app-wide polite region instead of adding their own live regions.
  announcePolite(text: string): void {
    this.commit({ politeAnnouncement: text });
  }

  private flushStreamDeltas(deltas: ReadonlyMap<string, string>, latestSeq: number): void {
    if (deltas.size === 0) {
      if (latestSeq > this.state.latestSeq) this.commit({ latestSeq });
      return;
    }
    const nextMessages = this.state.messages.map((m) => {
      const chunk = deltas.get(m.message_id);
      return chunk ? { ...m, content: m.content + chunk } : m;
    });
    this.commit({
      messages: nextMessages,
      latestSeq: Math.max(this.state.latestSeq, latestSeq)
    });
  }

  private commit(patch: Partial<StudioState>): void {
    this.state = { ...this.state, ...patch };
    for (const l of this.listeners) {
      l();
    }
  }

  private headers(): Record<string, string> {
    const h: Record<string, string> = { "Content-Type": "application/json" };
    const action = actionHeader();
    if (action) h["X-Studio-Action"] = action;
    if (this.session.token) {
      h.Authorization = `Bearer ${this.session.token}`;
    }
    return h;
  }

  async api<T>(path: string, init?: RequestInit): Promise<T> {
    const resp = await fetch(`${this.session.apiBase}${path}`, {
      ...init,
      headers: { ...this.headers(), ...(init?.headers ?? {}) }
    });
    if (!resp.ok) {
      const fault = (await resp.json().catch(() => ({}))) as { error?: string };
      throw new Error(fault.error ?? `HTTP ${resp.status}`);
    }
    return (await resp.json()) as T;
  }

  async apiResult<T>(path: string, init?: RequestInit): Promise<{ ok: boolean; status: number; body: T & { error?: string } }> {
    const resp = await fetch(`${this.session.apiBase}${path}`, {
      ...init,
      headers: { ...this.headers(), ...(init?.headers ?? {}) }
    });
    const body = (await resp.json().catch(() => ({}))) as T & { error?: string };
    return { ok: resp.ok, status: resp.status, body };
  }

  async saveAsPlan(content: string): Promise<string> {
    const d = new Date();
    const pad = (n: number) => String(n).padStart(2, "0");
    const stem = `.studio/plans/plan-${d.getFullYear()}${pad(d.getMonth() + 1)}${pad(d.getDate())}-${pad(d.getHours())}${pad(d.getMinutes())}`;
    for (let i = 1; i <= 50; i++) {
      const path = i === 1 ? `${stem}.md` : `${stem}-${i}.md`;
      const res = await this.apiResult<{ error?: string }>("/api/project-center/file", {
        method: "POST",
        body: JSON.stringify({ path, content, base_sha256: "" })
      });
      if (res.ok) return path;
      if (res.body.error !== "concurrent_edit_detected") throw new Error(res.body.error ?? `HTTP ${res.status}`);
    }
    throw new Error("too_many_plan_files");
  }

  async fetchBlob(path: string): Promise<Blob> {
    const resp = await fetch(`${this.session.apiBase}${path}`, { headers: this.headers() });
    if (!resp.ok) throw new Error(`HTTP ${resp.status}`);
    return resp.blob();
  }

  async postForLines(path: string, body: unknown, signal: AbortSignal, onLine: (line: unknown) => void): Promise<void> {
    const resp = await fetch(`${this.session.apiBase}${path}`, {
      method: "POST",
      headers: this.headers(),
      body: JSON.stringify(body),
      signal
    });
    if (!resp.ok || !resp.body) {
      const { error } = (await resp.json().catch(() => ({}))) as { error?: string };
      throw new Error(error ?? `HTTP ${resp.status}`);
    }
    const reader = resp.body.getReader();
    const decoder = new TextDecoder();
    let unfinished = "";
    for (;;) {
      const { done, value } = await reader.read();
      if (done) return;
      const lines = (unfinished + decoder.decode(value, { stream: true })).split("\n");
      unfinished = lines.pop() ?? "";
      for (const line of lines) onLine(JSON.parse(line));
    }
  }

  async gatedPost<T>(
    path: string,
    body: Record<string, unknown>,
    onWaiting?: () => void
  ): Promise<T> {
    const post = (payload: Record<string, unknown>) =>
      this.api<T & { status?: string; approval?: ApprovalTicket }>(path, {
        method: "POST",
        body: JSON.stringify(payload)
      });
    const first = await post(body);
    if (first.status !== "approval_required" || !first.approval) {
      return first;
    }
    const approvalId = first.approval.approval_id;
    onWaiting?.();
    return new Promise<T>((resolve, reject) => {
      this.waitingApprovals.set(approvalId, {
        run: () => post({ ...body, approval_id: approvalId }).then(resolve, reject),
        cancel: (reason) => reject(new Error(reason))
      });
      void this.refreshApprovals();
    });
  }

  private settleWaitingApprovals(tickets: ApprovalTicket[]): void {
    for (const ticket of tickets) {
      const waiting = this.waitingApprovals.get(ticket.approval_id);
      if (waiting && (ticket.status === "rejected" || ticket.status === "expired")) {
        this.waitingApprovals.delete(ticket.approval_id);
        waiting.cancel(
          ticket.status === "rejected" ? say("你已拒绝，操作没有执行。") : say("审批已过期，操作没有执行。")
        );
      }
    }
  }

  async bootstrap(): Promise<void> {
    try {
      const boot = await this.api<{
        north_star_mission: string;
        product_verdict: string;
        release_auth: string;
        workspace_root: string;
        repo_id: string;
        estop_engaged: boolean;
        estop_epoch: number;
        current_lease_epoch?: number;
        recovered_on_startup?: string[];
        unresolved_intents?: StoredIntentItem[];
        workspace_freeze?: WorkspaceFreezeStatus;
        roster: BotProfile[];
        known_tools?: string[];
        team_default_bot?: string;
        billing_policy?: string;
        partner_state?: PartnerStateSnapshot;
        method_packs?: MethodPackV1[];
        approvals?: ApprovalTicket[];
        governed_skills?: GovernedSkill[];
        governed_method_packs?: GovernedMethodPack[];
        context_bill?: ContextBillReport;
        official_clis: OfficialCliInventory;
        accounts?: AccountSlotView[];
        passive_cli_invocations?: number;
        voice_assets: ExternalVoiceAssets;
        hyperdive_bin_available: boolean;
        hyperdive_halted?: boolean;
        hyperdive_settings?: HyperDiveSettingsView;
        active_workspace_id?: string;
        active_thread_id?: string;
        active_turn_epoch?: number;
        turn_busy?: boolean;
        workspaces?: WorkspaceItem[];
        threads?: ThreadItem[];
        thread_queue?: ThreadQueueItem[];
        queue_recovery_on_startup?: QueueRecoveryReport;
        messages: StudioMessage[];
        latest_seq: number;
      }>("/api/bootstrap");

      this.streamBatcher.discard();
      this.commit({
        loading: false,
        error: null,
        northStarMission: boot.north_star_mission,
        productVerdict: boot.product_verdict,
        releaseAuth: boot.release_auth,
        workspaceRoot: boot.workspace_root,
        repoId: boot.repo_id,
        estopEngaged: boot.estop_engaged,
        estopEpoch: boot.estop_epoch,
        currentLeaseEpoch: boot.current_lease_epoch ?? 1,
        recoveredOnStartup: boot.recovered_on_startup ?? [],
        unresolvedIntents: boot.unresolved_intents ?? [],
        workspaceFreeze: boot.workspace_freeze ?? {
          active: false,
          boundary_dir: null,
          acquired_at_ms: null
        },
        roster: boot.roster,
        knownTools: boot.known_tools ?? [],
        teamDefaultBot: boot.team_default_bot ?? "partner",
        billingPolicy: boot.billing_policy ?? "subscription_only",
        partnerState: boot.partner_state ?? this.state.partnerState,
        methodPacks: boot.method_packs ?? this.state.methodPacks,
        approvals: boot.approvals ?? [],
        governedSkills: boot.governed_skills ?? [],
        governedMethodPacks: boot.governed_method_packs ?? [],
        contextBill: boot.context_bill ?? null,
        officialClis: boot.official_clis,
        accounts: boot.accounts ?? [],
        passiveCliInvocations: boot.passive_cli_invocations ?? 0,
        voiceAssets: boot.voice_assets,
        hyperdiveBinAvailable: boot.hyperdive_bin_available,
        hyperdiveHalted: Boolean(boot.hyperdive_halted),
        hyperdiveSettings: boot.hyperdive_settings ?? DEFAULT_HYPERDIVE_SETTINGS,
        activeWorkspaceId: boot.active_workspace_id ?? "",
        activeThreadId: boot.active_thread_id ?? "",
        activeTurnEpoch: boot.active_turn_epoch ?? 1,
        turnBusy: boot.turn_busy ?? false,
        workspaces: boot.workspaces ?? [],
        threads: boot.threads ?? [],
        threadQueue: boot.thread_queue ?? [],
        queueRecoveryOnStartup: boot.queue_recovery_on_startup ?? {
          completed_from_history: [],
          paused_after_crash: [],
          pending_queued: 0
        },
        messages: boot.messages,
        latestSeq: boot.latest_seq
      });
      void this.refreshLoop();
      void this.refreshVoice();
      await this.refreshMemory("");
      await this.refreshQuota();
      await this.refreshHyperdiveStatus();
      this.connectWs();
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      this.commit({
        loading: false,
        error: msg,
        assertiveAnnouncement: say("连接内核失败：{reason}", { reason: msg })
      });
    }
  }

  openSocket(path: string, params: Record<string, string>): WebSocket {
    const url = new URL(this.session.apiBase);
    url.protocol = url.protocol === "https:" ? "wss:" : "ws:";
    url.pathname = path;
    for (const [key, value] of Object.entries(params)) url.searchParams.set(key, value);
    if (this.session.token) url.searchParams.set("token", this.session.token);
    return new WebSocket(url);
  }

  private readonly pushOrder = new PushOrder();

  private connectWs(): void {
    if (this.ws && this.ws.readyState <= WebSocket.OPEN) {
      return;
    }
    const socket = this.openSocket("/ws", { last_seq: String(this.state.latestSeq) });
    this.ws = socket;
    socket.onopen = () => {
      this.commit({ connected: true, politeAnnouncement: say("实时事件通道已连接") });
      this.emitPty({ kind: "lagged" });
    };
    socket.onmessage = (event) => {
      try {
        const push = JSON.parse(String(event.data)) as {
          seq: number;
          event_type: string;
          payload: Record<string, unknown>;
          channel?: string;
          event?: PtyPush;
          preempt?: boolean;
        };
        if (push.channel === "pty" && push.event) {
          this.emitPty(push.event);
          return;
        }
        const position = this.pushOrder.admit(push, this.state.latestSeq);
        if (position === null) return;
        if (stopsSpeech(push, this.inActiveScope(push.payload))) this.pushOrder.halt(push.seq);
        const silenced = this.pushOrder.isHalted(push.seq);
        push.seq = position;
        if (push.event_type === "chat_stream_start") {
          this.streamBatcher.flushNow();
          const evWs = push.payload.workspace_id ? String(push.payload.workspace_id) : "";
          const evThr = push.payload.thread_id ? String(push.payload.thread_id) : "";
          if (
            (evWs && this.state.activeWorkspaceId && evWs !== this.state.activeWorkspaceId) ||
            (evThr && this.state.activeThreadId && evThr !== this.state.activeThreadId)
          ) {
            this.commit({ latestSeq: push.seq });
            return;
          }
          const messageId = String(push.payload.message_id ?? "");
          if (messageId && !this.state.messages.some((m) => m.message_id === messageId)) {
            const placeholder: StudioMessage = {
              seq: push.seq,
              message_id: messageId,
              workspace_id: evWs || this.state.activeWorkspaceId,
              thread_id: evThr || this.state.activeThreadId,
              role: "assistant",
              bot_id: String(push.payload.bot_id ?? "partner"),
              bot_name: String(push.payload.bot_name ?? "搭档"),
              content: "",
              channel: String(push.payload.channel ?? "text"),
              model_requested: String(push.payload.model_requested ?? ""),
              model_confirmed: null,
              receipt_confirmation: "streaming",
              assist_summary: null,
              latency_ms: 0,
              created_at_ms: Date.now()
            };
            this.commit({
              messages: [...this.state.messages, placeholder],
              turnBusy: true,
              latestSeq: push.seq
            });
          } else {
            this.commit({ latestSeq: push.seq, turnBusy: true });
          }
        } else if (push.event_type === "chat_stream_delta") {
          const evWs = push.payload.workspace_id ? String(push.payload.workspace_id) : "";
          const evThr = push.payload.thread_id ? String(push.payload.thread_id) : "";
          if (
            (evWs && this.state.activeWorkspaceId && evWs !== this.state.activeWorkspaceId) ||
            (evThr && this.state.activeThreadId && evThr !== this.state.activeThreadId)
          ) {
            this.commit({ latestSeq: push.seq });
            return;
          }
          const messageId = String(push.payload.message_id ?? "");
          const delta = String(push.payload.delta ?? "");
          this.streamBatcher.append(messageId, delta, push.seq);
        } else if (push.event_type === "chat_done" || push.event_type === "chat_error") {
          this.streamBatcher.flushNow();
          this.commit({ turnBusy: false, latestSeq: push.seq });
        } else if (push.event_type === "activity_step") {
          this.streamBatcher.flushNow();
          const messageId = String(push.payload.message_id ?? "");
          const step = push.payload.step as ActivityStep;
          this.commit({
            messages: this.state.messages.map((m) =>
              m.message_id === messageId
                ? { ...m, activity_steps: upsertStep(m.activity_steps ?? [], step) }
                : m
            ),
            latestSeq: push.seq,
            ...(step.kind === "file_change" && step.status === "completed"
              ? { diffRevision: this.state.diffRevision + 1 }
              : {})
          });
        } else if (push.event_type === "auto_review_status") {
          notifyAutoReview();
          this.commit({ latestSeq: push.seq });
        } else if (push.event_type === "loop_signal") {
          const inScope =
            push.payload.workspace_id === this.state.activeWorkspaceId &&
            push.payload.thread_id === this.state.activeThreadId;
          const halt = push.payload.halt as LoopHalt | null;
          this.commit({
            latestSeq: push.seq,
            ...(inScope && halt
              ? { turnBusy: false, assertiveAnnouncement: haltSummary(halt) }
              : {})
          });
          if (inScope) {
            void this.refreshLoop(push.payload.reminders as LoopReminder[]);
          }
        } else if (push.event_type === "voice_engine_state") {
          this.commit({ latestSeq: push.seq, voice: nextVoiceView(this.state.voice, push.payload) });
        } else if (push.event_type === "voice_sentence_ready") {
          this.commit({ latestSeq: push.seq });
          if (!silenced && push.payload.auto_speak && this.inActiveScope(push.payload)) {
            this.emitReply({
              kind: "sentence",
              messageId: String(push.payload.message_id),
              text: String(push.payload.sentence)
            });
          }
        } else if (push.event_type === "chat_message") {
          this.streamBatcher.flushNow();
          const msg = push.payload as unknown as StudioMessage;
          if (
            (msg.workspace_id && this.state.activeWorkspaceId && msg.workspace_id !== this.state.activeWorkspaceId) ||
            (msg.thread_id && this.state.activeThreadId && msg.thread_id !== this.state.activeThreadId)
          ) {
            this.commit({ latestSeq: push.seq });
            return;
          }
          const idx = this.state.messages.findIndex((m) => m.message_id === msg.message_id);
          const nextMessages =
            idx >= 0
              ? this.state.messages.map((m, i) => (i === idx ? msg : m))
              : [...this.state.messages, msg];
          this.commit({
            messages: nextMessages,
            turnBusy: msg.role === "assistant" ? false : this.state.turnBusy,
            latestSeq: push.seq,
            politeAnnouncement: msg.role === "assistant" ? say("{botName}已回复", { botName: sayBotName(msg.bot_id, msg.bot_name) }) : ""
          });
          if (msg.role === "user") this.emitReply({ kind: "user_message" });
        } else if (push.event_type === "arena_updated") {
          this.commit({ latestSeq: push.seq, arenaRevision: this.state.arenaRevision + 1 });
        } else if (push.event_type === "efficiency_updated") {
          this.commit({ latestSeq: push.seq, efficiencyRevision: this.state.efficiencyRevision + 1 });
        } else if (push.event_type === "project_center_changed") {
          this.commit({
            latestSeq: push.seq,
            projectCenterRevision: this.state.projectCenterRevision + 1,
            projectCenterLastPath: typeof push.payload.path === "string" ? push.payload.path : "",
            projectCenterLastSha: typeof push.payload.sha256 === "string" ? push.payload.sha256 : ""
          });
        } else if (push.event_type === "mcp_memory_proposal" || push.event_type === "mcp_memory_proposal_decided") {
          this.commit({
            latestSeq: push.seq,
            mcpProposalRevision: this.state.mcpProposalRevision + 1,
            politeAnnouncement: push.event_type === "mcp_memory_proposal" ? say("外部工具提交了一条待你确认的记忆写入") : ""
          });
        } else if (push.event_type === "memory_updated") {
          const erased = push.payload.action === "unsay" ? 1 : 0;
          this.commit({ latestSeq: push.seq, mcpProposalRevision: this.state.mcpProposalRevision + erased });
          void this.refreshMemory("");
        } else if (push.event_type === "hyperdive_state") {
          const hd = push.payload as unknown as HyperDiveSessionState;
          this.commit({
            hyperdiveSession: hd,
            ...(hd.running ? { hyperdiveHalted: false } : {}),
            latestSeq: push.seq,
            politeAnnouncement: hd.running ? say("HyperDive 独立守护已启动") : say("HyperDive 守护已关闭")
          });
        } else if (push.event_type === "hyperdive_halted") {
          const halted = Boolean(push.payload.halted);
          this.commit({
            hyperdiveHalted: halted,
            ...(halted ? { hyperdiveSessionLease: null, pendingDesktopConfirmation: null } : {}),
            latestSeq: push.seq,
            politeAnnouncement: halted ? say("HyperDive 桌面任务已停止，普通对话不受影响") : say("HyperDive 已就绪")
          });
        } else if (push.event_type === "hyperdive_settings_updated") {
          const settings = push.payload.settings as HyperDiveSettingsView | undefined;
          this.commit({
            ...(settings ? { hyperdiveSettings: settings } : {}),
            latestSeq: push.seq
          });
        } else if (push.event_type === "desktop_session_lease") {
          const action = String(push.payload.action ?? "");
          const payloadWs = String(
            push.payload.workspace_id ??
              (push.payload.lease as HyperDiveSessionLeaseView | null | undefined)?.workspace_id ??
              ""
          );
          const payloadThr = String(
            push.payload.thread_id ??
              (push.payload.lease as HyperDiveSessionLeaseView | null | undefined)?.thread_id ??
              ""
          );
          const matchesActive =
            (!payloadWs || payloadWs === this.state.activeWorkspaceId) &&
            (!payloadThr || payloadThr === this.state.activeThreadId);
          if (matchesActive) {
            const nextLease =
              action === "revoked"
                ? null
                : ((push.payload.lease as HyperDiveSessionLeaseView | null | undefined) ??
                  this.state.hyperdiveSessionLease);
            this.commit({
              hyperdiveSessionLease: nextLease,
              latestSeq: push.seq
            });
          } else {
            this.commit({ latestSeq: push.seq });
          }
        } else if (push.event_type === "desktop_pending_confirmation") {
          const pending = (push.payload.pending as DesktopPendingConfirmation | undefined) ?? null;
          this.schedulePendingDesktopExpiry(pending);
          this.commit({
            pendingDesktopConfirmation: pending,
            latestSeq: push.seq,
            politeAnnouncement:
              pending &&
              pending.project_id === this.state.activeWorkspaceId &&
              pending.thread_id === this.state.activeThreadId
                ? pending.risk === "high_risk"
                  ? say("高危桌面操作待你点击确认")
                  : say("桌面操作待你确认")
                : this.state.politeAnnouncement
          });
        } else if (push.event_type === "git_checkpoint_created") {
          this.commit({
            latestSeq: push.seq,
            diffRevision: this.state.diffRevision + 1,
            politeAnnouncement: say("已创建隔离 Git 检查点")
          });
        } else if (push.event_type === "git_checkpoint_undone") {
          this.commit({
            latestSeq: push.seq,
            diffRevision: this.state.diffRevision + 1,
            politeAnnouncement: say("已先回滚对话并恢复跟踪文件")
          });
          void this.bootstrap();
        } else if (
          push.event_type === "git_file_changed" ||
          push.event_type === "git_annotations_changed" ||
          push.event_type === "workspace_file_mutated"
        ) {
          this.commit({ latestSeq: push.seq, diffRevision: this.state.diffRevision + 1 });
        } else if (push.event_type === "browser_changed") {
          this.commit({ latestSeq: push.seq, browserRevision: this.state.browserRevision + 1 });
        } else if (push.event_type === "hyperdive_visual_task") {
          this.commit({
            latestSeq: push.seq,
            politeAnnouncement: say("HyperDive 视觉任务已返回结果")
          });
        } else if (push.event_type === "kernel_unresolved_updated") {
          this.commit({
            latestSeq: push.seq,
            assertiveAnnouncement: say("检测到崩溃恢复未决动作，需人工核对处置，绝不自动重放")
          });
          void this.refreshUnresolvedIntents();
        } else if (push.event_type === "workspace_freeze_state") {
          const freeze = push.payload as unknown as WorkspaceFreezeStatus;
          this.commit({
            workspaceFreeze: freeze,
            latestSeq: push.seq,
            politeAnnouncement: freeze.active ? say("工作区编辑边界已冻结") : say("工作区编辑边界已解除")
          });
        } else if (push.event_type === "mcp_confirmation_requested") {
          const request = push.payload as unknown as McpConfirmation;
          this.commit({
            latestSeq: push.seq,
            mcpConfirmations: [
              ...this.state.mcpConfirmations.filter((c) => c.expires_at_ms > Date.now()),
              request
            ],
            assertiveAnnouncement: say("外部工具 {tool} 请求执行，等待你确认", { tool: request.tool })
          });
        } else if (push.event_type === "mcp_upstream_revoked") {
          this.commit({
            latestSeq: push.seq,
            mcpConfirmations: this.state.mcpConfirmations.filter((c) => c.name !== push.payload.name)
          });
        } else if (push.event_type === "control_stop") {
          this.streamBatcher.flushNow();
          this.commit({
            turnBusy: false,
            latestSeq: push.seq,
            politeAnnouncement: say("已通过控制泳道抢占停止当前运行")
          });
        } else if (push.event_type === "chat_cancelled") {
          this.streamBatcher.flushNow();
          this.commit({
            turnBusy: false,
            activeTurnEpoch: Number(push.payload.turn_epoch ?? this.state.activeTurnEpoch),
            latestSeq: push.seq,
            politeAnnouncement: say("已中止生成（{finalState}）", { finalState: String(push.payload.final_state ?? "cancelled") })
          });
          if (this.inActiveScope(push.payload)) this.emitReply({ kind: "cancelled" });
        } else if (push.event_type === "chat_turn_discarded") {
          const discardedId = String(push.payload.message_id ?? "");
          this.streamBatcher.discard(discardedId);
          this.commit({
            messages: this.state.messages.filter(
              (m) => !(m.message_id === discardedId && m.receipt_confirmation === "streaming")
            ),
            turnBusy: false,
            latestSeq: push.seq
          });
          this.emitReply({ kind: "discarded", messageId: discardedId });
        } else if (push.event_type === "scope_switched") {
          this.streamBatcher.discard();
          this.commit({
            latestSeq: push.seq,
            turnBusy: false,
            activeTurnEpoch: Number(push.payload.turn_epoch ?? this.state.activeTurnEpoch)
          });
          void this.refreshScopeLists();
        } else if (push.event_type === "thread_updated") {
          this.commit({ latestSeq: push.seq });
          void this.refreshThreads();
        } else if (push.event_type === "routing_default_updated") {
          const nextDef = String(push.payload.team_default_bot ?? "partner");
          this.commit({ teamDefaultBot: nextDef, latestSeq: push.seq });
        } else if (push.event_type === "gateway_policy_updated") {
          const nextPol = String(push.payload.billing_policy ?? "subscription_only");
          this.commit({ billingPolicy: nextPol, latestSeq: push.seq });
        } else if (push.event_type === "accounts_updated") {
          this.commit({ latestSeq: push.seq });
          const action = String(push.payload.action ?? "");
          const phase = String(push.payload.phase ?? "");
          const slotId = String(push.payload.slot_id ?? "");
          void this.refreshAccounts().then(() => {
            if (action === "login" && phase === "succeeded" && slotId) {
              void this.autoFetchAccountModels(slotId);
            }
          });
          void this.refreshQuota();
        } else if (push.event_type === "quota_updated") {
          this.commit({ latestSeq: push.seq });
          void this.refreshQuota();
        } else if (push.event_type === "partner_state_updated") {
          const ps = push.payload.partner_state as PartnerStateSnapshot | undefined;
          this.commit({
            ...(ps ? { partnerState: ps, roster: ps.roster } : {}),
            latestSeq: push.seq
          });
        } else if (push.event_type === "bots_updated") {
          const bots = push.payload.bots as BotProfile[] | undefined;
          this.commit({
            ...(bots ? { roster: bots } : {}),
            latestSeq: push.seq
          });
        } else if (
          push.event_type === "approval_requested" ||
          push.event_type === "approval_updated"
        ) {
          this.commit({
            latestSeq: push.seq,
            ...(push.event_type === "approval_requested"
              ? { assertiveAnnouncement: say("收到工具执行审批请求，请人工选择允许本次或拒绝") }
              : {})
          });
          void this.refreshApprovals();
        } else if (push.event_type === "skills_updated") {
          const skills = push.payload.skills as GovernedSkill[] | undefined;
          this.commit({
            ...(skills ? { governedSkills: skills } : {}),
            latestSeq: push.seq
          });
          void this.refreshSkills();
        } else if (push.event_type === "method_packs_updated") {
          const packs = push.payload.method_packs as GovernedMethodPack[] | undefined;
          this.commit({
            ...(packs ? { governedMethodPacks: packs } : {}),
            latestSeq: push.seq
          });
        } else if (push.event_type === "handoff_proposed") {
          this.commit({
            latestSeq: push.seq,
            politeAnnouncement: say("收到角色交接建议，需你手动确认后才会执行")
          });
        } else if (push.event_type === "thread_queue_updated") {
          this.commit({ latestSeq: push.seq });
          void this.refreshQueue();
        } else if (push.event_type === "queue_recovery_paused") {
          const paused = (push.payload.paused_after_crash as string[] | undefined) ?? [];
          const completed = (push.payload.completed_from_history as string[] | undefined) ?? [];
          this.commit({
            latestSeq: push.seq,
            queueRecoveryOnStartup: {
              ...this.state.queueRecoveryOnStartup,
              paused_after_crash: paused,
              completed_from_history: completed
            },
            assertiveAnnouncement: say("检测到崩溃前已认领的队列项，已暂停且绝不自动重跑模型")
          });
          void this.refreshQueue();
        } else {
          this.commit({ latestSeq: push.seq });
        }
      } catch (_e) {}
    };
    socket.onclose = () => {
      this.streamBatcher.flushNow();
      this.commit({ connected: false });
      if (this.reconnectTimer !== null) {
        window.clearTimeout(this.reconnectTimer);
      }
      this.reconnectTimer = window.setTimeout(() => this.connectWs(), 2000);
    };
  }

  async sendMessage(params: {
    text: string;
    bot_id: string;
    channel: string;
    provider: string;
    model_id: string;
    assist: PartnerAssistSelection;
  }): Promise<void> {
    await this.api("/api/chat/send", {
      method: "POST",
      body: JSON.stringify(params)
    });
  }

  async refreshMemory(query: string): Promise<void> {
    const qs = query.trim() ? `?q=${encodeURIComponent(query.trim())}` : "";
    const res = await this.api<{ items: MemoryItem[] }>(`/api/memory/search${qs}`);
    this.commit({ memoryItems: res.items ?? [] });
  }

  async addMemory(itemId: string, entityKey: string, body: string, kind: string): Promise<void> {
    await this.api("/api/memory/add", {
      method: "POST",
      body: JSON.stringify({ item_id: itemId, entity_key: entityKey, body, kind })
    });
    this.commit({ politeAnnouncement: say("已写入记忆 {itemId}", { itemId }) });
    await this.refreshMemory("");
  }

  async unsayMemory(itemId: string): Promise<void> {
    await this.api("/api/memory/unsay", {
      method: "POST",
      body: JSON.stringify({ item_id: itemId, reason: "user_ui_unsay" })
    });
    this.commit({ politeAnnouncement: say("已物理删除记忆 {itemId}", { itemId }) });
    await this.refreshMemory("");
  }

  async refreshHyperdiveStatus(): Promise<void> {
    try {
      const res = await this.api<{ session: HyperDiveSessionState }>("/api/hyperdive/status");
      if (res.session) {
        this.commit({ hyperdiveSession: res.session });
      }
    } catch (_e) {}
  }

  async startHyperdive(): Promise<HyperDiveSessionState> {
    const res = await this.api<{ session: HyperDiveSessionState }>("/api/hyperdive/start", {
      headers: {"x-hyperdive-intent":"user-enable"},
      method: "POST"
    });
    this.commit({ hyperdiveSession: res.session, hyperdiveHalted: false });
    return res.session;
  }

  async stopHyperdive(): Promise<HyperDiveSessionState> {
    const res = await this.api<{ session: HyperDiveSessionState }>("/api/hyperdive/stop", {
      method: "POST"
    });
    this.commit({ hyperdiveSession: res.session, hyperdiveHalted: false });
    return res.session;
  }

  async haltHyperdive(reason = "ui_hyperdive_halt", sessionId?: string): Promise<void> {
    await this.api("/api/hyperdive/halt", {
      method: "POST",
      body: JSON.stringify({ reason, session_id: sessionId ?? null })
    });
    this.commit({
      hyperdiveHalted: true,
      hyperdiveSessionLease: null,
      pendingDesktopConfirmation: null
    });
  }

  async resumeHyperdive(): Promise<void> {
    await this.api("/api/hyperdive/resume", { method: "POST" });
    this.commit({ hyperdiveHalted: false });
  }

  async refreshHyperdiveSettings(): Promise<HyperDiveSettingsView> {
    const res = await this.api<{ settings: HyperDiveSettingsView }>("/api/hyperdive/settings");
    if (res.settings) {
      this.commit({ hyperdiveSettings: res.settings });
      return res.settings;
    }
    return this.state.hyperdiveSettings;
  }

  async saveHyperdiveSettings(patch: Partial<HyperDiveSettingsView>): Promise<HyperDiveSettingsView> {
    const res = await this.api<{ settings: HyperDiveSettingsView }>("/api/hyperdive/settings", {
      method: "POST",
      body: JSON.stringify(patch)
    });
    if (res.settings) {
      this.commit({ hyperdiveSettings: res.settings });
      return res.settings;
    }
    return this.state.hyperdiveSettings;
  }

  async clearHyperdiveMemory(): Promise<void> {
    await this.api("/api/hyperdive/memory/clear", { method: "POST" });
    this.commit({ politeAnnouncement: say("已清空 HyperDive 任务记忆") });
  }

  async refreshHyperdiveSessionLease(sessionId: string): Promise<HyperDiveSessionLeaseView | null> {
    const params = new URLSearchParams();
    if (this.state.activeWorkspaceId) params.set("workspace_id", this.state.activeWorkspaceId);
    if (sessionId) params.set("thread_id", sessionId);
    const qs = params.toString();
    const res = await this.apiResult<{ lease?: HyperDiveSessionLeaseView | null; active?: boolean }>(
      `/api/hyperdive/session-lease${qs ? `?${qs}` : ""}`
    );
    if (!res.ok) return this.state.hyperdiveSessionLease;
    const lease =
      res.body.lease !== undefined
        ? res.body.lease
        : typeof res.body.active === "boolean"
          ? { active: res.body.active }
          : null;
    this.commit({ hyperdiveSessionLease: lease });
    return lease;
  }

  async setHyperdiveSessionLease(active: boolean, sessionId: string): Promise<HyperDiveSessionLeaseView | null> {
    const res = await this.api<{ lease?: HyperDiveSessionLeaseView | null; active?: boolean }>(
      "/api/hyperdive/session-lease",
      {
        method: "POST",
        body: JSON.stringify({
          active,
          workspace_id: this.state.activeWorkspaceId,
          thread_id: sessionId
        })
      }
    );
    const lease =
      res.lease !== undefined
        ? res.lease
        : {
            active: typeof res.active === "boolean" ? res.active : active,
            workspace_id: this.state.activeWorkspaceId,
            thread_id: sessionId,
            granted_estop_epoch: this.state.estopEpoch
          };
    this.commit({ hyperdiveSessionLease: lease });
    return lease;
  }

  private schedulePendingDesktopExpiry(pending: DesktopPendingConfirmation | null): void {
    if (this.pendingDesktopTimer !== null) {
      window.clearTimeout(this.pendingDesktopTimer);
      this.pendingDesktopTimer = null;
    }
    if (!pending) return;
    const ttl = Math.max(1000, Number(pending.expires_in_ms || 60_000));
    const pendingId = pending.pending_id;
    this.pendingDesktopTimer = window.setTimeout(() => {
      this.pendingDesktopTimer = null;
      if (this.state.pendingDesktopConfirmation?.pending_id === pendingId) {
        this.commit({
          pendingDesktopConfirmation: null,
          politeAnnouncement: say("桌面操作确认已过期")
        });
      }
    }, ttl);
  }

  async confirmDesktopPending(choice: string): Promise<void> {
    const task = this.state.pendingDesktopConfirmation;
    if (!task) return;
    this.schedulePendingDesktopExpiry(null);
    this.commit({ pendingDesktopConfirmation: null });
    try {
      const res = await this.api<{ pending?: DesktopPendingConfirmation | null }>(
        `/api/hyperdive/pending/${encodeURIComponent(task.pending_id)}/confirm`,
        {
          method: "POST",
          body: JSON.stringify({
            project_id: task.project_id,
            thread_id: task.thread_id,
            client_window_id: task.client_window_id,
            intent_digest: task.intent_digest,
            choice
          })
        }
      );
      if (res.pending) {
        this.schedulePendingDesktopExpiry(res.pending);
        this.commit({ pendingDesktopConfirmation: res.pending });
      }
    } catch (err) {
      this.commit({
        assertiveAnnouncement: `${say("桌面操作确认失败")}：${describeError(err)}`
      });
    }
  }

  async cancelDesktopPending(): Promise<void> {
    const task = this.state.pendingDesktopConfirmation;
    if (!task) return;
    this.schedulePendingDesktopExpiry(null);
    this.commit({ pendingDesktopConfirmation: null });
    try {
      await this.api(`/api/hyperdive/pending/${encodeURIComponent(task.pending_id)}/cancel`, {
        method: "POST",
        body: JSON.stringify({
          project_id: task.project_id,
          thread_id: task.thread_id
        })
      });
    } catch (err) {
      this.commit({
        assertiveAnnouncement: `${say("取消桌面操作失败")}：${describeError(err)}`
      });
    }
  }

  async refreshUnresolvedIntents(): Promise<void> {
    try {
      const res = await this.api<{
        current_lease_epoch: number;
        recovered_on_startup: string[];
        intents: StoredIntentItem[];
      }>("/api/kernel/unresolved");
      this.commit({
        currentLeaseEpoch: res.current_lease_epoch,
        recoveredOnStartup: res.recovered_on_startup ?? [],
        unresolvedIntents: res.intents ?? []
      });
    } catch (_e) {}
  }

  async resolveUnresolvedIntent(
    actionId: string,
    resolution: "verified" | "failed" | "unresolved",
    reason: string
  ): Promise<void> {
    const res = await this.api<{ remaining_intents: StoredIntentItem[] }>(
      "/api/kernel/unresolved/resolve",
      {
        method: "POST",
        body: JSON.stringify({ action_id: actionId, resolution, reason })
      }
    );
    this.commit({
      unresolvedIntents: res.remaining_intents ?? [],
      politeAnnouncement: say("已人工处置动作 {actionId}（{resolution}）", { actionId, resolution })
    });
  }

  async freezeWorkspace(boundaryDir?: string): Promise<string> {
    const res = await this.api<{ freeze: WorkspaceFreezeStatus; owner_token: string }>(
      "/api/workspace/freeze",
      {
        method: "POST",
        body: JSON.stringify(boundaryDir?.trim() ? { boundary_dir: boundaryDir.trim() } : {})
      }
    );
    this.commit({
      workspaceFreeze: res.freeze,
      politeAnnouncement: say("已冻结工作区编辑边界")
    });
    return res.owner_token;
  }

  async unfreezeWorkspace(ownerToken: string): Promise<void> {
    const res = await this.api<{ freeze: WorkspaceFreezeStatus }>("/api/workspace/unfreeze", {
      method: "POST",
      body: JSON.stringify({ owner_token: ownerToken })
    });
    this.commit({
      workspaceFreeze: res.freeze,
      politeAnnouncement: say("已解除工作区编辑边界冻结")
    });
  }

  async refreshEgressStatus(): Promise<void> {
    try {
      const resp = await fetch(`${this.session.apiBase}/api/kernel/egress`, {
        headers: this.headers()
      });
      const data = (await resp.json()) as EgressStatus;
      this.commit({ egressStatus: data });
    } catch (_e) {}
  }

  async refreshScopeLists(): Promise<void> {
    try {
      const wsRes = await this.api<{
        active_workspace_id: string;
        active_thread_id: string;
        workspaces: WorkspaceItem[];
      }>("/api/workspaces");
      this.commit({
        activeWorkspaceId: wsRes.active_workspace_id,
        activeThreadId: wsRes.active_thread_id,
        workspaces: wsRes.workspaces
      });
      await Promise.all([
        this.refreshThreads(),
        this.refreshQueue(),
        this.refreshApprovals(),
        this.refreshSkills()
      ]);
    } catch (_e) {}
  }

  async refreshLoop(reminders?: LoopReminder[]): Promise<void> {
    const threadId = this.state.activeThreadId;
    if (!threadId) {
      return;
    }
    try {
      const res = await this.api<{
        loop: { halt: LoopHalt | null; context_tokens: number };
        checkpoint: LoopCheckpointInfo | null;
        limits: { cold_wake_cost_multiplier: number };
      }>(`/api/threads/${encodeURIComponent(threadId)}/loop`);
      if (threadId !== this.state.activeThreadId) {
        return;
      }
      const previous = this.state.loop?.threadId === threadId ? this.state.loop.reminders : [];
      this.commit({
        loop: {
          threadId,
          halt: res.loop.halt,
          contextTokens: res.loop.context_tokens,
          checkpoint: res.checkpoint,
          reminders: reminders ?? previous,
          coldWakeMultiplier: res.limits.cold_wake_cost_multiplier
        }
      });
    } catch (_e) {}
  }

  dismissLoopReminders(): void {
    if (this.state.loop) {
      this.commit({ loop: { ...this.state.loop, reminders: [] } });
    }
  }

  async refreshVoice(): Promise<void> {
    const res = await this.api<{
      mode: VoiceMode;
      window_id: string;
      anchor: { verified: boolean; rejection: string | null };
      engines: Record<
        VoiceEngineName,
        { phase: VoiceEngineView["phase"]; device: VoiceEngineView["device"]; last_fault: string | null }
      >;
    }>("/api/voice/status");
    const view = (name: VoiceEngineName): VoiceEngineView => ({
      phase: res.engines[name].phase,
      device: res.engines[name].device,
      reason: res.engines[name].last_fault?.split(":")[0] ?? null
    });
    this.commit({
      voice: {
        ...this.state.voice,
        mode: res.mode,
        windowId: res.window_id,
        anchor: res.anchor,
        engines: { asr: view("asr"), tts: view("tts") }
      }
    });
  }

  finishVoiceCapture(): void {
    this.commit({ voice: { ...this.state.voice, cpuFallback: null } });
  }

  async resumeLoop(): Promise<void> {
    const threadId = this.state.activeThreadId;
    await this.api(`/api/threads/${encodeURIComponent(threadId)}/loop/resume`, { method: "POST" });
    this.commit({ politeAnnouncement: say("已继续本话题") });
    await this.refreshLoop([]);
  }

  async rotateThread(): Promise<void> {
    const threadId = this.state.activeThreadId;
    const res = await this.api<{ thread: ThreadItem }>(
      `/api/threads/${encodeURIComponent(threadId)}/rotate`,
      { method: "POST", body: "{}" }
    );
    await this.selectThread(res.thread.thread_id);
    this.commit({ politeAnnouncement: say("已保存交接记录并新开话题") });
  }

  async loadHandoffMarkdown(): Promise<string> {
    const threadId = this.state.activeThreadId;
    const res = await this.api<{ markdown: string }>(
      `/api/threads/${encodeURIComponent(threadId)}/checkpoint`
    );
    return res.markdown;
  }

  async refreshThreads(): Promise<void> {
    try {
      const res = await this.api<{ threads: ThreadItem[]; active_thread_id: string }>(
        "/api/threads"
      );
      this.commit({ threads: res.threads ?? [], activeThreadId: res.active_thread_id });
    } catch (_e) {}
  }

  async refreshQueue(): Promise<void> {
    try {
      const res = await this.api<{ items: ThreadQueueItem[] }>("/api/chat/queue");
      this.commit({ threadQueue: res.items ?? [] });
    } catch (_e) {}
  }

  async registerWorkspace(rootPath: string, displayName?: string): Promise<void> {
    await this.api("/api/workspaces", {
      method: "POST",
      body: JSON.stringify({ root_path: rootPath, display_name: displayName })
    });
    await this.refreshScopeLists();
    this.commit({ politeAnnouncement: say("已登记工作区") });
  }

  async openAddedFolder(workspaceId: string): Promise<void> {
    try {
      await this.refreshScopeLists();
      await this.switchWorkspace(workspaceId);
      this.commit({ workspaceProblem: "" });
    } catch (_e) {
      this.reportFolderRefused("workspace_switch_failed");
    }
  }

  reportFolderRefused(reason: string): void {
    const why = describeError(reason);
    const text = reason === "workspace_switch_failed" ? why : say("没有添加这个文件夹：{why}", { why });
    this.commit({ workspaceProblem: text, assertiveAnnouncement: text });
  }

  clearWorkspaceProblem(): void {
    this.commit({ workspaceProblem: "" });
  }

  async switchWorkspace(workspaceId: string): Promise<void> {
    const res = await this.api<{
      workspace: WorkspaceItem;
      repo_id: string;
      active_workspace_id: string;
      active_thread_id: string;
      active_turn_epoch: number;
      threads: ThreadItem[];
      messages: StudioMessage[];
      thread_queue: ThreadQueueItem[];
    }>("/api/workspaces/switch", {
      method: "POST",
      body: JSON.stringify({ workspace_id: workspaceId })
    });
    this.streamBatcher.discard();
    this.commit({
      workspaceRoot: res.workspace.root_path,
      repoId: res.repo_id,
      memoryItems: [],
      hyperdiveSessionLease: null,
      pendingDesktopConfirmation: null,
      activeWorkspaceId: res.active_workspace_id,
      activeThreadId: res.active_thread_id,
      activeTurnEpoch: res.active_turn_epoch,
      turnBusy: false,
      threads: res.threads ?? [],
      messages: res.messages ?? [],
      threadQueue: res.thread_queue ?? [],
      politeAnnouncement: say("已切换工作区")
    });
    void this.refreshLoop();
  }

  async createThread(title?: string, directBotId?: string): Promise<string> {
    const res = await this.api<{ thread: ThreadItem; active_turn_epoch: number | null }>(
      "/api/threads",
      {
        method: "POST",
        body: JSON.stringify({
          title,
          select: true,
          ...(directBotId ? { channel_kind: "direct", active_bot_id: directBotId } : {})
        })
      }
    );
    await this.selectThread(res.thread.thread_id);
    await this.refreshThreads();
    return res.thread.thread_id;
  }

  async selectThread(threadId: string): Promise<void> {
    const res = await this.api<{
      active_workspace_id: string;
      active_thread_id: string;
      active_turn_epoch: number;
      messages: StudioMessage[];
      thread_queue: ThreadQueueItem[];
    }>(`/api/threads/${encodeURIComponent(threadId)}/select`, { method: "POST" });
    this.streamBatcher.discard();
    this.commit({
      activeWorkspaceId: res.active_workspace_id,
      activeThreadId: res.active_thread_id,
      activeTurnEpoch: res.active_turn_epoch,
      hyperdiveSessionLease: null,
      pendingDesktopConfirmation: null,
      turnBusy: false,
      messages: res.messages ?? [],
      threadQueue: res.thread_queue ?? [],
      politeAnnouncement: say("已切换话题")
    });
    void this.refreshLoop();
    await this.refreshThreads();
  }

  async updateThread(
    threadId: string,
    patch: { title?: string; pinned?: boolean; archived?: boolean }
  ): Promise<void> {
    await this.api(`/api/threads/${encodeURIComponent(threadId)}/update`, {
      method: "POST",
      body: JSON.stringify(patch)
    });
    await this.refreshThreads();
  }

  async deleteThread(threadId: string): Promise<void> {
    const res = await this.api<{ active_thread_id: string }>(
      `/api/threads/${encodeURIComponent(threadId)}`,
      { method: "DELETE" }
    );
    await this.selectThread(res.active_thread_id);
  }

  async forkThread(messageId: string): Promise<void> {
    const res = await this.api<{ thread: ThreadItem; messages: StudioMessage[] }>(
      `/api/threads/${encodeURIComponent(this.state.activeThreadId)}/fork`,
      {
        method: "POST",
        body: JSON.stringify({ message_id: messageId, select: true })
      }
    );
    this.commit({
      activeThreadId: res.thread.thread_id,
      messages: res.messages ?? [],
      politeAnnouncement: say("已分叉新话题：{title}", { title: sayThreadTitle(res.thread.title) })
    });
    await this.refreshThreads();
  }

  async editMessage(
    messageId: string,
    body: ModelFields & { text: string; bot_id: string; assist: PartnerAssistSelection }
  ): Promise<void> {
    await this.api(
      `/api/threads/${encodeURIComponent(this.state.activeThreadId)}/messages/${encodeURIComponent(messageId)}/edit`,
      { method: "POST", body: JSON.stringify(body) }
    );
    await this.selectThread(this.state.activeThreadId);
  }

  async regenerateMessage(messageId: string, model: ModelFields, assist: PartnerAssistSelection): Promise<void> {
    await this.api(
      `/api/threads/${encodeURIComponent(this.state.activeThreadId)}/messages/${encodeURIComponent(messageId)}/regenerate`,
      { method: "POST", body: JSON.stringify({ ...model, assist }) }
    );
    await this.selectThread(this.state.activeThreadId);
  }

  async askSideNote(
    question: string,
    provider: string,
    modelId: string,
    accountSlot?: string,
    effort?: string
  ): Promise<SideNoteResult> {
    return this.api<SideNoteResult>("/api/chat/side-note", {
      method: "POST",
      body: JSON.stringify({
        question,
        workspace_id: this.state.activeWorkspaceId,
        thread_id: this.state.activeThreadId,
        provider,
        model_id: modelId,
        account_slot: accountSlot || undefined,
        effort: effort || undefined
      })
    });
  }

  async cancelActiveTurn(): Promise<void> {
    // CONCURRENCY: name the reply being stopped, so a second click never stops the next one.
    const streaming = this.state.messages.findLast((m) => m.receipt_confirmation === "streaming");
    const res = await this.api<{ final_state: string; turn_epoch: number }>("/api/chat/cancel", {
      method: "POST",
      body: JSON.stringify({
        workspace_id: this.state.activeWorkspaceId,
        thread_id: this.state.activeThreadId,
        request_id: streaming?.message_id
      })
    });
    this.commit({
      turnBusy: false,
      activeTurnEpoch: res.turn_epoch,
      politeAnnouncement: say("已中止当前生成（{finalState}）", { finalState: res.final_state })
    });
  }

  async enqueueMessage(params: ModelFields & {
    text: string;
    bot_id: string;
    target_bot_ids: string[];
    channel: string;
    assist: PartnerAssistSelection;
    auto_speak?: boolean;
    attachments?: string[];
  }): Promise<void> {
    const added = await this.api<{ item: ThreadQueueItem; idle: boolean }>("/api/chat/queue", {
      method: "POST",
      body: JSON.stringify({
        ...params,
        workspace_id: this.state.activeWorkspaceId,
        thread_id: this.state.activeThreadId
      })
    });
    if (added.idle) {
      // CONCURRENCY: the reply ended while this message was on its way, so nothing is left that would send it. It runs in the background; if it is refused it stays in the queue bar.
      void this.dispatchQueueItem(added.item.queue_id).catch(() => this.refreshQueue());
      return;
    }
    await this.refreshQueue();
    this.commit({ politeAnnouncement: say("已加入持久化待发队列") });
  }

  async cancelQueueItem(queueId: string): Promise<void> {
    await this.api(`/api/chat/queue/${encodeURIComponent(queueId)}`, { method: "DELETE" });
    await this.refreshQueue();
  }

  async dispatchQueueItem(queueId: string): Promise<void> {
    await this.api(`/api/chat/queue/${encodeURIComponent(queueId)}/dispatch`, { method: "POST" });
    await this.refreshQueue();
  }

  async steerActiveTurn(params: ModelFields & {
    text: string;
    bot_id: string;
    target_bot_ids?: string[];
    channel: string;
    assist: PartnerAssistSelection;
    auto_speak?: boolean;
    attachments?: string[];
  }): Promise<void> {
    await this.api("/api/chat/steer", {
      method: "POST",
      body: JSON.stringify({
        ...params,
        workspace_id: this.state.activeWorkspaceId,
        thread_id: this.state.activeThreadId
      })
    });
    this.commit({ politeAnnouncement: say("已插话，旧回复已停下") });
  }

  async setTeamDefaultBot(roleId: string): Promise<void> {
    const res = await this.api<{ team_default_bot: string }>("/api/routing/team-default", {
      method: "POST",
      body: JSON.stringify({ role_id: roleId })
    });
    this.commit({
      teamDefaultBot: res.team_default_bot,
      politeAnnouncement: say("已将默认只读负责人更新为 {teamDefaultBot}", { teamDefaultBot: res.team_default_bot })
    });
  }

  async setBillingPolicy(policy: string): Promise<void> {
    const res = await this.api<{ billing_policy: string }>("/api/gateway/policy", {
      method: "POST",
      body: JSON.stringify({ billing_policy: policy })
    });
    this.commit({
      billingPolicy: res.billing_policy,
      politeAnnouncement: say("已更新全局费用策略：{billingPolicy}", { billingPolicy: res.billing_policy })
    });
  }

  async setThreadGroupMode(threadId: string, groupMode: string): Promise<void> {
    await this.api(`/api/threads/${encodeURIComponent(threadId)}/group-mode`, {
      method: "POST",
      body: JSON.stringify({ group_mode: groupMode })
    });
    await this.refreshThreads();
    this.commit({ politeAnnouncement: say("已切换群聊协作模式：{groupMode}", { groupMode }) });
  }

  async confirmHandoff(messageId: string, model: ModelFields, assist: PartnerAssistSelection): Promise<void> {
    await this.api(`/api/threads/${encodeURIComponent(this.state.activeThreadId)}/handoff/confirm`, {
      method: "POST",
      body: JSON.stringify({ message_id: messageId, ...model, assist })
    });
    await this.selectThread(this.state.activeThreadId);
    this.commit({ politeAnnouncement: say("已确认交接并由目标角色继续") });
  }

  async dismissHandoff(messageId: string): Promise<void> {
    await this.api(`/api/threads/${encodeURIComponent(this.state.activeThreadId)}/handoff/dismiss`, {
      method: "POST",
      body: JSON.stringify({ message_id: messageId })
    });
    await this.selectThread(this.state.activeThreadId);
    this.commit({ politeAnnouncement: say("已留在当前负责人") });
  }

  async sendGroupTurn(params: ModelFields & {
    text: string;
    group_mode: string;
    target_bot_ids?: string[];
    channel: string;
    assist: PartnerAssistSelection;
    auto_speak?: boolean;
    workspace_id?: string;
    thread_id?: string;
    attachments?: string[];
  }): Promise<void> {
    await this.api("/api/chat/group-turn", {
      method: "POST",
      body: JSON.stringify(params)
    });
    await this.refreshThreads();
  }

  async refreshAccounts(): Promise<void> {
    const res = await this.api<{
      accounts: AccountSlotView[];
      logins: Record<string, AccountLoginView>;
      login_checks: Record<string, AccountLoginCheck>;
      external_cli_invocations: number;
    }>("/api/accounts");
    this.commit({
      accounts: res.accounts ?? [],
      accountLogins: res.logins ?? {},
      accountLoginChecks: res.login_checks ?? {},
      passiveCliInvocations: res.external_cli_invocations ?? 0
    });
  }

  async createAccount(payload: {
    slot_id: string;
    label: string;
    vendor: string;
    use_default_host_home?: boolean;
    dialect?: string;
    endpoint_url?: string;
    target_host?: string;
    model_id?: string;
    api_key?: string;
  }): Promise<AccountSlotView> {
    const res = await this.api<{ account: AccountSlotView }>("/api/accounts", {
      method: "POST",
      body: JSON.stringify(payload)
    });
    await this.refreshAccounts();
    this.commit({ politeAnnouncement: say("已创建隔离账号槽 {slotId}", { slotId: res.account.slot_id }) });
    return res.account;
  }

  async updateAccount(
    slotId: string,
    payload: {
      label?: string;
      dialect?: string;
      endpoint_url?: string;
      target_host?: string;
      model_id?: string;
      api_key?: string;
    }
  ): Promise<AccountSlotView> {
    const res = await this.api<{ account: AccountSlotView }>(`/api/accounts/${encodeURIComponent(slotId)}/update`, {
      method: "POST",
      body: JSON.stringify(payload)
    });
    await this.refreshAccounts();
    return res.account;
  }

  async discoverLocalAccounts(): Promise<{ checked_at_ms: number; discovered: DiscoveredLocalAccount[] }> {
    const res = await this.api<{ checked_at_ms: number; discovered: DiscoveredLocalAccount[] }>(
      "/api/accounts/discover-local",
      { method: "POST" }
    );
    await this.refreshAccounts();
    return { checked_at_ms: res.checked_at_ms, discovered: res.discovered ?? [] };
  }

  async quickConnectLocalAccounts(): Promise<{ connected: number; discovered: number }> {
    const res = await this.discoverLocalAccounts();
    const ready = res.discovered.filter((d) => d.installed && d.signed_in === true && !d.already_connected_slot_id);
    const seenSlots = [...this.state.accounts];
    let connected = 0;
    for (const item of ready) {
      const slotId = nextUniqueSlotId(item.vendor, seenSlots, true);
      const created = await this.createAccount({
        slot_id: slotId,
        label: item.suggested_label || item.vendor,
        vendor: item.vendor,
        use_default_host_home: true
      });
      seenSlots.push(created);
      if (created.can_check_login) {
        await this.checkAccountLogin(created.slot_id).catch(() => undefined);
      }
      await this.autoFetchAccountModels(created.slot_id);
      connected += 1;
    }
    return { connected, discovered: res.discovered.length };
  }

  async deleteAccount(slotId: string): Promise<void> {
    await this.api(`/api/accounts/${encodeURIComponent(slotId)}`, { method: "DELETE" });
    await this.refreshAccounts();
    this.commit({ politeAnnouncement: say("已删除账号槽 {slotId}", { slotId }) });
  }

  async planAccountLogin(slotId: string, mode: string): Promise<string> {
    const res = await this.api<{ outcome: { plan: { shell_hint: string } } }>(
      `/api/accounts/${encodeURIComponent(slotId)}/login`,
      { method: "POST", body: JSON.stringify({ mode, launch: false }) }
    );
    return res.outcome.plan.shell_hint;
  }

  private async accountLogin(slotId: string, step: string, method: string, body?: object): Promise<void> {
    await this.api(`/api/accounts/${encodeURIComponent(slotId)}/login${step}`, {
      method,
      ...(body && { body: JSON.stringify(body) })
    });
    await this.refreshAccounts();
  }

  startAccountLogin(slotId: string, mode: string): Promise<void> {
    return this.accountLogin(slotId, "", "POST", { mode, launch: true });
  }

  cancelAccountLogin(slotId: string): Promise<void> {
    return this.accountLogin(slotId, "", "DELETE");
  }

  openAccountLogin(slotId: string): Promise<void> {
    return this.accountLogin(slotId, "/open", "POST");
  }

  async checkAccountLogin(slotId: string): Promise<void> {
    await this.accountLogin(slotId, "/check", "POST");
    const acc = this.state.accounts.find((a) => a.slot_id === slotId);
    const check = this.state.accountLoginChecks[slotId];
    if (acc && check?.signed_in === true && acc.discovered_models.length === 0 && acc.last_models_refreshed_ms === null) {
      void this.autoFetchAccountModels(slotId);
    }
  }

  fetchAccountModelsShared(slotId: string): Promise<number> {
    if (!slotId) return Promise.reject(new Error("account_slot_not_found"));
    const existing = this.modelRefreshInFlight.get(slotId);
    if (existing) return existing;
    const acc = this.state.accounts.find((a) => a.slot_id === slotId);
    if (!acc) return Promise.reject(new Error("account_slot_not_found"));
    if (acc.vendor === "custom_api" && !acc.has_api_key && !isLocalLoopbackHost(acc.custom_api?.target_host)) {
      return Promise.reject(new Error("custom_api_key_missing"));
    }
    const work = this.refreshAccountModels(slotId).finally(() => {
      this.modelRefreshInFlight.delete(slotId);
    });
    this.modelRefreshInFlight.set(slotId, work);
    return work;
  }

  async autoFetchAccountModels(slotId: string): Promise<number | null> {
    if (!slotId) return null;
    const acc = this.state.accounts.find((a) => a.slot_id === slotId);
    if (!acc) return null;
    if (acc.vendor === "custom_api" && !acc.has_api_key && !isLocalLoopbackHost(acc.custom_api?.target_host)) {
      return null;
    }
    try {
      return await this.fetchAccountModelsShared(slotId);
    } catch {
      return null;
    }
  }

  async refreshAccountModels(slotId: string): Promise<number> {
    const res = await this.api<{ models: DiscoveredModelEntry[] }>(
      `/api/accounts/${encodeURIComponent(slotId)}/refresh-models`,
      { method: "POST" }
    );
    await this.refreshAccounts();
    return (res.models ?? []).length;
  }

  async refreshQuota(): Promise<void> {
    try {
      const res = await this.api<{ quota: QuotaHierarchySnapshot }>("/api/quota");
      this.commit({ quotaHierarchy: res.quota });
    } catch {
      return;
    }
  }

  async refreshAccountQuota(slotId: string): Promise<void> {
    await this.api("/api/quota/refresh", {
      method: "POST",
      body: JSON.stringify({ slot_id: slotId, force: true })
    });
    await this.refreshQuota();
  }

  async refreshPartnerState(): Promise<void> {
    const res = await this.api<{
      partner_state: PartnerStateSnapshot;
      method_packs: MethodPackV1[];
    }>("/api/partner/state");
    this.commit({
      partnerState: res.partner_state,
      roster: res.partner_state.roster,
      methodPacks: res.method_packs
    });
  }

  async searchMethodPacks(query: string): Promise<MethodPackV1[]> {
    const qs = query.trim() ? `?q=${encodeURIComponent(query.trim())}` : "";
    const res = await this.api<{ packs: MethodPackV1[] }>(`/api/partner/method-packs${qs}`);
    this.commit({ methodPacks: res.packs ?? [] });
    return res.packs ?? [];
  }

  async updatePartnerPreferences(patch: {
    suggestions_muted?: boolean;
    personalization_enabled?: boolean;
    upsert_habit?: { key: string; value: string };
    delete_habit?: string;
  }): Promise<void> {
    const res = await this.api<{ partner_state: PartnerStateSnapshot }>(
      "/api/partner/preferences",
      {
        method: "POST",
        body: JSON.stringify(patch)
      }
    );
    this.commit({
      partnerState: res.partner_state,
      politeAnnouncement: say("已保存搭档偏好设置")
    });
  }

  async rejectPartnerProposal(proposalKey: string, reason = "user_declined"): Promise<void> {
    const res = await this.api<{ partner_state: PartnerStateSnapshot }>(
      "/api/partner/proposals/reject",
      {
        method: "POST",
        body: JSON.stringify({ proposal_key: proposalKey, reason })
      }
    );
    this.commit({
      partnerState: res.partner_state,
      politeAnnouncement: say("已拒绝并永久静音建议 {proposalKey}", { proposalKey })
    });
  }

  async recordPartnerDecision(decisionId: string, summary: string): Promise<void> {
    const res = await this.api<{ partner_state: PartnerStateSnapshot }>(
      "/api/partner/decisions",
      {
        method: "POST",
        body: JSON.stringify({ decision_id: decisionId, summary })
      }
    );
    this.commit({
      partnerState: res.partner_state,
      politeAnnouncement: say("已记录版本化决定 {decisionId}", { decisionId })
    });
  }

  async pivotPartnerDecision(
    oldDecisionId: string,
    newDecisionId: string,
    newSummary: string
  ): Promise<string[]> {
    const res = await this.api<{
      partner_state: PartnerStateSnapshot;
      invalidated_approval_ids: string[];
    }>("/api/partner/decisions/pivot", {
      method: "POST",
      body: JSON.stringify({
        old_decision_id: oldDecisionId,
        new_decision_id: newDecisionId,
        new_summary: newSummary
      })
    });
    this.commit({
      partnerState: res.partner_state,
      politeAnnouncement: say("已改向至 {newDecisionId}，级联作废 {count} 条旧审批", { newDecisionId, count: res.invalidated_approval_ids.length })
    });
    return res.invalidated_approval_ids ?? [];
  }

  async grantPartnerApproval(approvalId: string, scope: string): Promise<void> {
    const res = await this.api<{ partner_state: PartnerStateSnapshot }>(
      "/api/partner/approvals/grant",
      {
        method: "POST",
        body: JSON.stringify({ actor_role: "human", approval_id: approvalId, scope })
      }
    );
    this.commit({
      partnerState: res.partner_state,
      politeAnnouncement: say("已授出单次审批 {approvalId}（{scope}）", { approvalId, scope })
    });
  }

  async consumePartnerApproval(approvalId: string, scope: string): Promise<void> {
    const res = await this.api<{ partner_state: PartnerStateSnapshot }>(
      "/api/partner/approvals/consume",
      {
        method: "POST",
        body: JSON.stringify({ approval_id: approvalId, scope })
      }
    );
    this.commit({
      partnerState: res.partner_state,
      politeAnnouncement: say("已消费单次审批 {approvalId}", { approvalId })
    });
  }

  async createBot(payload: {
    id: string;
    display_name: string;
    appearance?: BotAppearance3D;
    system_instructions: string;
    bound_provider?: string | null;
    bound_account_slot?: string | null;
    bound_model_id?: string | null;
    bound_effort?: string | null;
    allowed_tools: string[];
    writes_files: boolean;
  }): Promise<void> {
    const res = await this.api<{ bots: BotProfile[] }>("/api/bots", {
      method: "POST",
      body: JSON.stringify({
        ...payload,
        can_self_approve: false,
        can_override_verifier: false
      })
    });
    this.commit({
      roster: res.bots,
      politeAnnouncement: say("已创建自定义 Bot {displayName}", { displayName: payload.display_name })
    });
  }

  async updateBot(payload: {
    id: string;
    display_name: string;
    appearance?: BotAppearance3D;
    system_instructions: string;
    bound_provider?: string | null;
    bound_account_slot?: string | null;
    bound_model_id?: string | null;
    bound_effort?: string | null;
    allowed_tools: string[];
    writes_files: boolean;
  }): Promise<void> {
    const res = await this.api<{ bots: BotProfile[] }>(
      `/api/bots/${encodeURIComponent(payload.id)}`,
      {
        method: "PUT",
        body: JSON.stringify({
          ...payload,
          can_self_approve: false,
          can_override_verifier: false
        })
      }
    );
    this.commit({
      roster: res.bots,
      politeAnnouncement: say("已更新 Bot {displayName}", { displayName: payload.display_name })
    });
  }

  async deleteBot(botId: string): Promise<void> {
    const res = await this.api<{ bots: BotProfile[] }>(
      `/api/bots/${encodeURIComponent(botId)}`,
      { method: "DELETE" }
    );
    this.commit({
      roster: res.bots,
      politeAnnouncement: say("已删除自定义 Bot {botId}", { botId })
    });
  }

  async setThreadPermissionMode(
    threadId: string,
    permissionMode: "plan" | "ask" | "auto"
  ): Promise<void> {
    const res = await this.api<{ thread: ThreadItem }>(
      `/api/threads/${encodeURIComponent(threadId)}/permission-mode`,
      {
        method: "POST",
        body: JSON.stringify({ permission_mode: permissionMode })
      }
    );
    this.commit({
      threads: this.state.threads.map((t) =>
        t.thread_id === threadId ? { ...t, permission_mode: res.thread.permission_mode } : t
      ),
      politeAnnouncement: say("已切换执行权限为 {permissionMode}", { permissionMode })
    });
  }

  // A wrong code voids the ticket on the server, so declining also sends one.
  async answerMcpConfirmation(request: McpConfirmation, allow: boolean): Promise<void> {
    const code = allow ? request.code : "declined";
    const response = await this.api("/api/mcp/upstreams/confirm", {
      method: "POST",
      body: JSON.stringify({ name: request.name, ticket: request.ticket, code })
    }).then(
      () => null,
      (err: unknown) => (err instanceof Error ? err.message : String(err))
    );
    this.commit({
      mcpConfirmations: this.state.mcpConfirmations.filter((c) => c.ticket !== request.ticket),
      assertiveAnnouncement: allow ? (response ? say("外部工具未执行：{response}", { response }) : say("外部工具已执行")) : say("已拒绝外部工具请求")
    });
  }

  async refreshApprovals(): Promise<void> {
    try {
      const res = await this.api<{ approvals: ApprovalTicket[] }>("/api/approvals");
      this.commit({ approvals: res.approvals ?? [] });
      this.settleWaitingApprovals(res.approvals ?? []);
    } catch (_e) {}
  }

  async allowApprovalOnce(approvalId: string): Promise<void> {
    await this.api(`/api/approvals/${encodeURIComponent(approvalId)}/allow_once`, {
      method: "POST",
      body: JSON.stringify({
        actor_role: "human",
        workspace_id: this.state.activeWorkspaceId,
        thread_id: this.state.activeThreadId
      })
    });
    await this.refreshApprovals();
    this.commit({ politeAnnouncement: say("已允许本次执行（{approvalId}）", { approvalId }) });
    const waiting = this.waitingApprovals.get(approvalId);
    if (waiting) {
      this.waitingApprovals.delete(approvalId);
      await waiting.run();
    }
  }

  async rejectApproval(approvalId: string, reason = "user_rejected"): Promise<void> {
    await this.api(`/api/approvals/${encodeURIComponent(approvalId)}/reject`, {
      method: "POST",
      body: JSON.stringify({
        actor_role: "human",
        workspace_id: this.state.activeWorkspaceId,
        thread_id: this.state.activeThreadId,
        reason
      })
    });
    await this.refreshApprovals();
    this.commit({ politeAnnouncement: say("已拒绝执行请求（{approvalId}），零文件写入", { approvalId }) });
  }

  async refreshSkills(): Promise<void> {
    try {
      const [skRes, mpRes] = await Promise.all([
        this.api<{ skills: GovernedSkill[]; context_bill: ContextBillReport }>("/api/skills"),
        this.api<{ method_packs: GovernedMethodPack[] }>("/api/method-packs/governed")
      ]);
      this.commit({
        governedSkills: skRes.skills ?? [],
        contextBill: skRes.context_bill ?? null,
        governedMethodPacks: mpRes.method_packs ?? []
      });
    } catch (_e) {}
  }

  async stageSkill(payload: {
    skill_id: string;
    title: string;
    applies_to: string[];
    requires_tools: string[];
    body: string;
    referenced_in_index: boolean;
  }): Promise<void> {
    await this.api("/api/skills/stage", {
      method: "POST",
      body: JSON.stringify(payload)
    });
    await this.refreshSkills();
    this.commit({ politeAnnouncement: say("已暂存技能 {skillId}，等待全文审批", { skillId: payload.skill_id }) });
  }

  async approveSkill(skillId: string, confirmedBodySha256: string): Promise<void> {
    await this.api(`/api/skills/${encodeURIComponent(skillId)}/approve`, {
      method: "POST",
      body: JSON.stringify({
        actor_role: "human",
        confirmed_body_sha256: confirmedBodySha256
      })
    });
    await this.refreshSkills();
    this.commit({ politeAnnouncement: say("已批准并启用技能 {skillId}", { skillId }) });
  }

  async disableSkill(skillId: string, rejected = false): Promise<void> {
    await this.api(`/api/skills/${encodeURIComponent(skillId)}/disable`, {
      method: "POST",
      body: JSON.stringify({ rejected })
    });
    await this.refreshSkills();
    this.commit({ politeAnnouncement: say(rejected ? "已拒绝技能 {skillId}" : "已停用技能 {skillId}", { skillId }) });
  }

  async stageMethodPack(pack: MethodPackV1): Promise<void> {
    await this.api("/api/method-packs/stage", {
      method: "POST",
      body: JSON.stringify(pack)
    });
    await this.refreshSkills();
    this.commit({ politeAnnouncement: say("已暂存方法包 {id}，等待全文审批", { id: pack.id }) });
  }

  async approveMethodPack(packId: string, confirmedBodySha256: string): Promise<void> {
    await this.api(`/api/method-packs/${encodeURIComponent(packId)}/approve`, {
      method: "POST",
      body: JSON.stringify({
        actor_role: "human",
        confirmed_body_sha256: confirmedBodySha256
      })
    });
    await this.refreshSkills();
    const mpRes = await this.api<{ packs: MethodPackV1[] }>("/api/partner/method-packs?q=");
    this.commit({
      methodPacks: mpRes.packs ?? this.state.methodPacks,
      politeAnnouncement: say("已批准并启用方法包 {packId}", { packId })
    });
  }

  async disableMethodPack(packId: string): Promise<void> {
    await this.api(`/api/method-packs/${encodeURIComponent(packId)}/disable`, {
      method: "POST"
    });
    await this.refreshSkills();
    const mpRes = await this.api<{ packs: MethodPackV1[] }>("/api/partner/method-packs?q=");
    this.commit({
      methodPacks: mpRes.packs ?? this.state.methodPacks,
      politeAnnouncement: say("已停用方法包 {packId}", { packId })
    });
  }
}

function nextVoiceView(current: VoiceView, payload: Record<string, unknown>): VoiceView {
  if (payload.mode) {
    return { ...current, mode: payload.mode as VoiceMode, windowId: String(payload.window_id ?? "") };
  }
  const reason = (payload.reason as string | null) ?? null;
  const next: VoiceView = {
    ...current,
    engines: {
      ...current.engines,
      [payload.engine as VoiceEngineName]: {
        phase: payload.phase as VoiceEngineView["phase"],
        device: (payload.device as VoiceEngineView["device"]) ?? null,
        reason
      }
    }
  };
  if (payload.capture_id && reason) {
    next.cpuFallback = {
      captureId: String(payload.capture_id),
      reason,
      estimateMs: Number(payload.estimate_ms ?? 0)
    };
  }
  return next;
}

export const studioStore = new StudioCowStore();
