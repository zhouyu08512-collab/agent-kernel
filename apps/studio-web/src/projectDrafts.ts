// RATIONALE: drafts live outside the editor component (and in sessionStorage) so switching file, pillar or closing the dialog never loses unsaved text.
export interface ProjectDraft {
  draft: string;
  base: string;
  conflict: { currentSha: string; current: string | null } | null;
}

const KEY = "studio.projectCenter.drafts.v1";
let cache: Record<string, ProjectDraft> | null = null;
let version = 0;
const listeners = new Set<() => void>();

function all(): Record<string, ProjectDraft> {
  if (cache) return cache;
  try {
    cache = JSON.parse(sessionStorage.getItem(KEY) ?? "{}") as Record<string, ProjectDraft>;
  } catch {
    cache = {};
  }
  return cache;
}

function persist(): void {
  try {
    sessionStorage.setItem(KEY, JSON.stringify(all()));
  } catch {
    // RATIONALE: storage may be full or disabled; the in-memory copy still survives for this page.
  }
  version += 1;
  for (const l of listeners) l();
}

export function draftKey(workspaceId: string, path: string): string {
  return `${workspaceId}|${path}`;
}

export function getDraft(key: string): ProjectDraft | null {
  return all()[key] ?? null;
}

export function putDraft(key: string, d: ProjectDraft): void {
  all()[key] = d;
  persist();
}

export function clearDraft(key: string): void {
  if (!(key in all())) return;
  delete all()[key];
  persist();
}

export function draftPaths(workspaceId: string): string[] {
  const prefix = `${workspaceId}|`;
  return Object.keys(all())
    .filter((k) => k.startsWith(prefix))
    .map((k) => k.slice(prefix.length));
}

export function subscribeDrafts(l: () => void): () => void {
  listeners.add(l);
  return () => listeners.delete(l);
}

export function draftsVersion(): number {
  return version;
}
