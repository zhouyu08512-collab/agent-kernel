import type { ThreadItem } from "./store.ts";

export interface ThreadBranch {
  main: ThreadItem | null;
  children: ThreadItem[];
}

function branch(threads: ThreadItem[]): ThreadBranch {
  if (threads.length === 0) return { main: null, children: [] };
  const main = threads.reduce((first, thread) => (thread.created_at_ms < first.created_at_ms ? thread : first));
  const children = threads
    .filter((thread) => thread !== main)
    .sort((a, b) => Number(b.pinned) - Number(a.pinned) || b.updated_at_ms - a.updated_at_ms);
  return { main, children };
}

export function isDirect(thread: ThreadItem | undefined): boolean {
  return thread?.channel_kind === "direct";
}

// RATIONALE: a direct thread always belongs to one bot; when that bot is gone its threads stay reachable under the team room instead of disappearing.
export function groupThreads(
  threads: readonly ThreadItem[],
  botIds: readonly string[]
): { team: ThreadBranch; bots: Record<string, ThreadBranch> } {
  const known = new Set(botIds);
  const direct = threads.filter((thread) => isDirect(thread) && known.has(thread.active_bot_id));
  const orphans = threads.filter((thread) => isDirect(thread) && !known.has(thread.active_bot_id));
  const team = branch(threads.filter((thread) => !isDirect(thread)));
  return {
    team: { main: team.main, children: [...team.children, ...orphans] },
    bots: Object.fromEntries(botIds.map((id) => [id, branch(direct.filter((thread) => thread.active_bot_id === id))]))
  };
}
