export interface StudioBootConfig {
  previewOrigin: string;
  token: string;
}

declare global {
  interface Window {
    __AK_STUDIO?: StudioBootConfig;
  }
}

export function getBootConfig(): StudioBootConfig {
  return (
    window.__AK_STUDIO ?? {
      previewOrigin: `${window.location.protocol}//${window.location.hostname}:17421`,
      token: "",
    }
  );
}

export interface RoleBot {
  id: string;
  name: string;
  avatar: string;
  tagline: string;
  persona_prompt: string;
  subtask_kind: string;
  preferred_slot: string | null;
  model: string | null;
  reasoning_effort: string | null;
  avoid_same_vendor_as: string | null;
  can_delegate: boolean;
  built_in: boolean;
}

export interface ChatMessage {
  id: string;
  thread_id: string;
  role: "user" | "assistant" | "system";
  bot_id: string | null;
  bot_name: string;
  bot_avatar: string;
  text: string;
  attachments: string[];
  slot_used: string | null;
  model_used: string | null;
  effort_used: string | null;
  tokens: number | null;
  checkpoint_sha: string | null;
  changed_files: string[];
  created_at: string;
}

export interface StudioRunState {
  running: boolean;
  thread_id: string;
  active_bot_id: string | null;
  active_bot_name: string | null;
  status_line: string;
  started_at: string | null;
}

export interface QuotaSnapshot {
  slot: { slot_id: string; vendor: string; model?: string | null };
  headroom_pct: number;
  effective_health: string | { health?: string; [key: string]: unknown };
  live_quota?: {
    primary_remaining_pct: number | null;
    primary_resets_at?: string | null;
    secondary_remaining_pct: number | null;
    secondary_resets_at?: string | null;
    raw_note?: string | null;
    source?: string;
    synced_at?: string | null;
  } | null;
}

export function formatHealth(
  h: QuotaSnapshot["effective_health"],
): string {
  if (typeof h === "string") return h;
  if (h && typeof h === "object" && typeof h.health === "string") {
    return h.health;
  }
  return "unknown";
}

export interface WorkspaceFilesPayload {
  preview_html_files: string[];
  doc_files: string[];
  upload_files: string[];
  recent_changed: string[];
}

export interface StudioContextSummary {
  initialized: boolean;
  plans: string[];
  docs: string[];
  designs: string[];
  tasks: string[];
  skills: Array<{
    id: string;
    slug: string;
    title: string;
    status: "staged" | "active" | "disabled";
    rel_path: string;
  }>;
  memories_count: number;
}

export interface AssignmentRecord {
  id: string;
  root_id: string;
  parent_id: string | null;
  depth: number;
  origin: string;
  requester_bot_id: string | null;
  assignee_bot_id: string;
  thread_id: string;
  mode: "work" | "consult" | "notify";
  status:
    | "queued"
    | "running"
    | "waiting"
    | "needs_input"
    | "paused"
    | "completed"
    | "failed"
    | "cancelled";
  title: string;
  brief: string;
  waiting_on_bot_id: string | null;
  result_summary: string | null;
  created_at: string;
  updated_at: string;
}

export interface PendingQueueItem {
  id: string;
  thread_id: string;
  text: string;
  attachments: string[];
  position: number;
  created_at: string;
}

export interface MemoryEntry {
  id: string | null;
  date: string;
  source: string;
  text: string;
  until: string | null;
  expired: boolean;
}

export interface MemoryJournalRecord {
  entry_id: string;
  timestamp: string;
  actor: string;
  action: string;
  target_rel_path: string;
  summary: string;
  undone: boolean;
}

export interface TopicSummary {
  slug: string;
  rel_path: string;
  title: string;
  description: string;
  aliases: string[];
}

export interface TopicHit {
  slug: string;
  title: string;
  score: number;
  snippet: string;
}

export interface SkillRecord {
  id: string;
  slug: string;
  title: string;
  version: string;
  status: "staged" | "active" | "disabled";
  applies_to: string[];
  requires_tools: string[];
  secret_free: boolean;
  body: string;
  rel_path: string;
}

export interface DiffFileEntry {
  path: string;
  additions: number;
  deletions: number;
  hunk: string;
}

export interface KernelLiveSubtask {
  id: string;
  kind: string;
  status: string;
  slot_id?: string | null;
  tokens?: number | null;
  model?: string | null;
  reasoning_effort?: string | null;
}

export interface KernelLiveState {
  task_id: string;
  mode?: string;
  stage?: string;
  goal?: string;
  delivery_ref?: string | null;
  verdict?: string | null;
  score?: number | null;
  subtasks?: KernelLiveSubtask[];
}

export interface EvolutionProposalItem {
  id: string;
  friction_code: string;
  occurrences: number;
  total_wasted_ms?: number;
  priority: string;
  title_en: string;
  title_zh: string;
  root_cause_hypothesis?: string;
  recommended_fix: string;
  suggested_regression_test?: string;
  suggested_swarm_goal?: string;
}

export interface KernelStatePayload {
  active_repo?: string;
  projects?: string[];
  live_state?: KernelLiveState | null;
  recent_events?: unknown[];
  snapshots?: QuotaSnapshot[];
  pending_gates?: unknown[];
  evolution_proposals?: EvolutionProposalItem[];
  preview_origin?: string;
  control_origin?: string;
}

export interface ModelEffortVariant {
  effort: string;
  label: string;
  cli_model: string;
}

export interface DiscoveredModelGroup {
  slot_id: string;
  vendor: string;
  family: string;
  model_id: string;
  display_name: string;
  efforts: ModelEffortVariant[];
}

export type A2uiSurfacePayload = Array<Record<string, unknown>>;

async function apiGet<T>(path: string): Promise<T> {
  const res = await fetch(path, { cache: "no-store" });
  if (!res.ok) {
    throw new Error(await res.text());
  }
  return res.json() as Promise<T>;
}

async function apiGetText(path: string): Promise<string> {
  const res = await fetch(path, { cache: "no-store" });
  if (!res.ok) {
    throw new Error(await res.text());
  }
  return res.text();
}

async function apiPost<T>(path: string, body: unknown): Promise<T> {
  const { token } = getBootConfig();
  const res = await fetch(path, {
    method: "POST",
    headers: {
      "Content-Type": "application/json",
      "X-Kernel-Control-Token": token,
    },
    body: JSON.stringify(body),
  });
  if (!res.ok) {
    const errText = await res.text();
    throw new Error(errText || `HTTP ${res.status}`);
  }
  return res.json() as Promise<T>;
}

export const studioApi = {
  getBots: () =>
    apiGet<{
      active_repo: string;
      projects: string[];
      bots: RoleBot[];
      snapshots: QuotaSnapshot[];
    }>("/api/studio/bots"),
  getModels: () =>
    apiGet<{
      models: DiscoveredModelGroup[];
    }>("/api/studio/models"),
  saveBot: (bot: RoleBot) => apiPost<{ bots: RoleBot[] }>("/api/studio/bots", bot),
  deleteBot: (id: string) =>
    apiPost<{ bots: RoleBot[] }>("/api/studio/bots/delete", { id }),

  getChat: (threadId: string) =>
    apiGet<{
      thread_id: string;
      messages: ChatMessage[];
      run_state: StudioRunState;
    }>(`/api/studio/chat?thread_id=${encodeURIComponent(threadId)}`),
  sendChat: (threadId: string, text: string, attachments: string[]) =>
    apiPost<{ accepted: boolean; message: ChatMessage }>("/api/studio/chat", {
      thread_id: threadId,
      text,
      attachments,
    }),
  clearChat: (threadId: string) =>
    apiPost<{ cleared: boolean }>("/api/studio/chat/clear", {
      thread_id: threadId,
      text: "",
    }),

  uploadAttachment: (filename: string, dataBase64: string) =>
    apiPost<{ path: string }>("/api/studio/upload", {
      filename,
      data_base64: dataBase64,
    }),
  undoCheckpoint: (checkpointSha: string) =>
    apiPost<{ restored: string }>("/api/studio/undo", {
      checkpoint_sha: checkpointSha,
    }),

  getFiles: () => apiGet<WorkspaceFilesPayload>("/api/studio/files"),
  readFile: (relPath: string) =>
    apiGet<{ path: string; content: string }>(
      `/api/studio/file?path=${encodeURIComponent(relPath)}`,
    ),
  getContextSummary: () => apiGet<StudioContextSummary>("/api/studio/context"),
  getDiff: () =>
    apiGet<{ base_ref: string; read_only: boolean; files: DiffFileEntry[] }>(
      "/api/diff",
    ),

  getAssignments: () =>
    apiGet<{ assignments: AssignmentRecord[] }>("/api/studio/assignments"),
  createAssignment: (payload: {
    assignee_bot_id: string;
    title: string;
    brief: string;
    mode?: "work" | "consult" | "notify";
  }) => apiPost<unknown>("/api/studio/assignments", payload),
  transitionAssignment: (payload: {
    id: string;
    action: "admit" | "transition" | "wake";
    status?: string;
    detail?: string;
  }) => apiPost<unknown>("/api/studio/assignments/transition", payload),

  getQueue: (threadId: string) =>
    apiGet<{ thread_id: string; turn_active: boolean; items: PendingQueueItem[] }>(
      `/api/studio/queue?thread_id=${encodeURIComponent(threadId)}`,
    ),
  queueAction: (payload: {
    action: "enqueue" | "edit" | "delete" | "reorder";
    thread_id: string;
    item_id?: string;
    text?: string;
    attachments?: string[];
    ordered_ids?: string[];
  }) => apiPost<unknown>("/api/studio/queue", payload),
  steerTurn: (payload: {
    thread_id: string;
    item_id?: string;
    text: string;
  }) =>
    apiPost<{ outcome: "steered" | "refused" | "indeterminate"; reason?: string }>(
      "/api/studio/steer",
      payload,
    ),

  getMemories: (q = "") =>
    apiGet<{
      recall: {
        live_entries: MemoryEntry[];
        topic_index: TopicSummary[];
        matched_topics: TopicHit[];
      };
      journal: MemoryJournalRecord[];
    }>(`/api/studio/memories?q=${encodeURIComponent(q)}`),
  appendMemory: (text: string, untilDate?: string) =>
    apiPost<{ entry: MemoryEntry; journal: MemoryJournalRecord }>(
      "/api/studio/memories",
      {
        action: "append",
        actor: "human",
        source: "studio",
        text,
        until_date: untilDate || null,
      },
    ),
  tidyMemories: () =>
    apiPost<{ archived: number }>("/api/studio/memories", {
      action: "tidy",
      actor: "human",
    }),
  undoMemory: (entryId: string) =>
    apiPost<{ undone: MemoryJournalRecord }>("/api/studio/memories/undo", {
      entry_id: entryId,
    }),

  getSkills: () => apiGet<{ skills: SkillRecord[] }>("/api/studio/skills"),
  importSkill: (rawMarkdown: string, sourceLabel: string) =>
    apiPost<{ skill: SkillRecord }>("/api/studio/skills/import", {
      raw_markdown: rawMarkdown,
      source_label: sourceLabel,
    }),
  setSkillStatus: (slugOrId: string, status: "active" | "disabled" | "deny") =>
    apiPost<unknown>("/api/studio/skills/status", {
      slug_or_id: slugOrId,
      status,
    }),
  exportSanitizedTeam: () => apiGetText("/api/studio/skills/export"),

  switchRepo: (repo: string) =>
    apiPost<{ switched: boolean; active_repo: string }>("/api/switch_repo", {
      repo,
    }),
  getA2uiSurface: () => apiGet<A2uiSurfacePayload>("/api/a2ui/surface"),
  getState: () => apiGet<KernelStatePayload>("/api/state"),
  sendControl: (taskId: string, action: string, note?: string) =>
    apiPost<{ accepted: boolean }>("/api/control", {
      task_id: taskId,
      action,
      note: note ?? null,
    }),
};
