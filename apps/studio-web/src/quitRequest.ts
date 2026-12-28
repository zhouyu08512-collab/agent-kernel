import type { Message } from "./i18n.ts";

// RATIONALE: pure rules behind the quit prompt, so they are unit-tested: anything that cannot be confirmed idle counts as busy, unsent text counts as busy, and waiting has a hard limit.
export const READINESS_TIMEOUT_MS = 4_000;
export const POLL_MS = 2_000;
export const WAIT_CAP_MS = 600_000;

export type ShellQuit = { type: "request" | "cancel"; id: number };

export function parseShellQuit(detail: unknown): ShellQuit | null {
  const d = detail as { type?: unknown; id?: unknown } | null;
  if (!d || typeof d.id !== "number" || !Number.isSafeInteger(d.id)) return null;
  if (d.type === "quit_request") return { type: "request", id: d.id };
  if (d.type === "quit_cancel") return { type: "cancel", id: d.id };
  return null;
}

export function busyKinds(readiness: unknown, draft: string): string[] {
  const r = readiness as { ok?: unknown; busy?: unknown } | null;
  let kinds: string[];
  if (!r || r.ok !== true || !Array.isArray(r.busy)) kinds = ["unknown"];
  else kinds = r.busy.map((b) => (b && typeof (b as { kind?: unknown }).kind === "string" ? String((b as { kind: string }).kind) : "unknown"));
  if (draft.trim()) kinds.push("draft");
  return kinds;
}

export type WaitStep = "keep_waiting" | "quit_now" | "give_up";

export function waitStep(startedAt: number, now: number, busy: string[]): WaitStep {
  if (busy.length === 0) return "quit_now";
  if (now - startedAt >= WAIT_CAP_MS) return "give_up";
  return "keep_waiting";
}

const LABELS: Record<string, Message> = {
  reply: "有一条回复正在生成",
  desktop_task: "有一个桌面任务正在执行",
  approval: "有审批卡在等你决定",
  terminal: "内置终端里有程序正在运行",
  voice: "语音对话正在进行",
  arena: "竞技场正在运行",
  auto_review: "自动审查正在运行",
  draft: "输入框里有还没发出的文字，退出后不会保留",
};

export function busyLabel(kind: string): Message {
  return LABELS[kind] ?? "无法确认是否有任务在进行";
}

export function withTimeout<T>(p: Promise<T>, ms: number): Promise<T | null> {
  return new Promise((resolve) => {
    const timer = setTimeout(() => resolve(null), ms);
    p.then(
      (v) => {
        clearTimeout(timer);
        resolve(v);
      },
      () => {
        clearTimeout(timer);
        resolve(null);
      },
    );
  });
}

export function postQuit(message: { type: "quit_answer"; id: number; accept: boolean; reason?: string } | { type: "quit_wait"; id: number }): void {
  const w = window as unknown as { ipc?: { postMessage: (m: string) => void } };
  w.ipc?.postMessage(JSON.stringify(message));
}
