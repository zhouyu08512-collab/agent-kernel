// RATIONALE: the desktop shell and the web app talk through two narrow channels: window.ipc.postMessage (web -> shell, three message types) and a "studio-shell" CustomEvent (shell -> web).
export type ShellShortcut = "settings" | "toggle_sidebar" | "toggle_panel" | "find";
export type NotifyKind = "task_done" | "needs_approval";

export interface ShellHandlers {
  onShortcut?: (action: ShellShortcut) => void;
  onFolderAdded?: (workspaceId: string, path: string) => void;
  onFolderRefused?: (reason: string) => void;
}

interface Ipc {
  postMessage: (message: string) => void;
}

function ipc(): Ipc | null {
  const w = window as unknown as { ipc?: Ipc };
  return w.ipc && typeof w.ipc.postMessage === "function" ? w.ipc : null;
}

export function inDesktopShell(): boolean {
  return ipc() !== null;
}

export function requestPickFolder(): boolean {
  const i = ipc();
  if (!i) return false;
  i.postMessage(JSON.stringify({ type: "pick_folder" }));
  return true;
}

export const LONG_TASK_MS = 30_000;

export interface NotifyInput {
  approvals: number;
  turnBusy: boolean;
  now: number;
}

export interface NotifyMemo {
  approvals: number;
  turnBusy: boolean;
  busySince: number | null;
}

// RATIONALE: pure transition so it is unit-tested; a new approval always notifies, a turn notifies only when it ran at least 30 s, and the shell still drops it while the window is focused.
export function notifyTransition(prev: NotifyMemo, next: NotifyInput): { memo: NotifyMemo; kinds: NotifyKind[] } {
  const kinds: NotifyKind[] = [];
  if (next.approvals > prev.approvals) kinds.push("needs_approval");
  let busySince = prev.busySince;
  if (next.turnBusy && !prev.turnBusy) busySince = next.now;
  if (!next.turnBusy && prev.turnBusy) {
    if (busySince !== null && next.now - busySince >= LONG_TASK_MS) kinds.push("task_done");
    busySince = null;
  }
  return { memo: { approvals: next.approvals, turnBusy: next.turnBusy, busySince }, kinds };
}

export function installDesktopBridge(
  store: { subscribe: (l: () => void) => () => void; getSnapshot: () => { approvals: unknown[]; turnBusy: boolean } },
  handlers: ShellHandlers = {},
): () => void {
  const onShell = (e: Event) => {
    const d = (e as CustomEvent).detail as Record<string, unknown> | null;
    if (!d || typeof d.type !== "string") return;
    if (d.type === "shortcut" && typeof d.action === "string") handlers.onShortcut?.(d.action as ShellShortcut);
    else if (d.type === "folder_added" && typeof d.workspace_id === "string") handlers.onFolderAdded?.(d.workspace_id, String(d.path ?? ""));
    else if (d.type === "folder_refused") handlers.onFolderRefused?.(String(d.reason ?? ""));
  };
  window.addEventListener("studio-shell", onShell);
  const s0 = store.getSnapshot();
  let memo: NotifyMemo = { approvals: s0.approvals.length, turnBusy: s0.turnBusy, busySince: s0.turnBusy ? Date.now() : null };
  const unsub = store.subscribe(() => {
    const s = store.getSnapshot();
    const r = notifyTransition(memo, { approvals: s.approvals.length, turnBusy: s.turnBusy, now: Date.now() });
    memo = r.memo;
    const i = ipc();
    if (!i) return;
    for (const kind of r.kinds) i.postMessage(JSON.stringify({ type: "notify", kind }));
  });
  return () => {
    window.removeEventListener("studio-shell", onShell);
    unsub();
  };
}
