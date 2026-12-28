import { useEffect, useSyncExternalStore } from "react";
import type { HubPillar } from "./hub.ts";
import { describeError, type StudioState, studioStore } from "./store";

export interface RulesInfo {
  repo_trusted: boolean;
  rules_trusted: boolean;
  changed_since_trust: boolean;
  injected: boolean;
  sha256: string;
  line_count: number;
  total_chars: number;
  char_limit: number;
  truncated: boolean;
  skipped: { path: string; reason: string }[];
  over_limit: string[];
}

export interface ProjectOverview {
  workspace_id: string;
  counts: Record<HubPillar, number>;
  rules: RulesInfo | null;
}

interface Shared {
  overview: ProjectOverview | null;
  error: string | null;
}

const SETTLE_MS = 80;
let shared: Shared = { overview: null, error: null };
let timer = 0;
let turn = 0;
const listeners = new Set<() => void>();

function publish(next: Shared): void {
  shared = next;
  for (const notify of listeners) notify();
}

function subscribe(notify: () => void): () => void {
  listeners.add(notify);
  return () => listeners.delete(notify);
}

async function load(): Promise<void> {
  const mine = ++turn;
  try {
    const overview = await studioStore.api<ProjectOverview>("/api/project-center/overview");
    if (mine === turn) publish({ overview, error: null });
  } catch (err) {
    if (mine === turn) publish({ ...shared, error: describeError(err) });
  }
}

// RATIONALE: the left rail and the open page both need these numbers, and one change in the project often arrives as several events; waiting a moment turns all of that into one request.
export function refreshOverview(): void {
  window.clearTimeout(timer);
  timer = window.setTimeout(() => void load(), SETTLE_MS);
}

export function useProjectOverview(state: StudioState): Shared {
  const now = useSyncExternalStore(subscribe, () => shared);
  const { activeWorkspaceId, projectCenterRevision, memoryItems, threadQueue, governedSkills } = state;
  useEffect(() => {
    if (activeWorkspaceId) refreshOverview();
  }, [activeWorkspaceId, projectCenterRevision, memoryItems, threadQueue, governedSkills]);
  // CONCURRENCY: right after switching projects the last answer still belongs to the previous one, and its numbers must not be shown here.
  return now.overview && now.overview.workspace_id !== activeWorkspaceId ? { overview: null, error: null } : now;
}
