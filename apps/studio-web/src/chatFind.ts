import { say } from "./say.ts";

// RATIONALE: the open/closed state lives outside React so the ⌘F shortcut, the desktop shell's ⌘F and the bar itself share one switch without prop drilling.
let open = false;
let version = 0;
const listeners = new Set<() => void>();

function publish(next: boolean): void {
  if (open === next) {
    version += 1;
  }
  open = next;
  version += 1;
  for (const l of listeners) l();
}

export function openChatFind(): void {
  publish(true);
}

export function closeChatFind(): void {
  if (open) publish(false);
}

export function subscribeChatFind(l: () => void): () => void {
  listeners.add(l);
  return () => listeners.delete(l);
}

export function chatFindSnapshot(): string {
  return `${open ? 1 : 0}:${version}`;
}

export function isChatFindOpen(snapshot: string): boolean {
  return snapshot.startsWith("1:");
}

// RATIONALE: folding keeps a 1:1 character mapping (a char whose lowercase changes length stays as is), so match offsets in the folded text are valid offsets in the DOM text.
export function fold(text: string): string {
  let out = "";
  for (const ch of text) {
    const low = ch.toLowerCase();
    out += low.length === ch.length ? low : ch;
  }
  return out;
}

export const MAX_MATCHES = 2000;

export function matchOffsets(haystack: string, needle: string, limit = MAX_MATCHES): number[] {
  const q = fold(needle.trim());
  if (!q) return [];
  const h = fold(haystack);
  const out: number[] = [];
  let i = h.indexOf(q);
  while (i !== -1 && out.length < limit) {
    out.push(i);
    i = h.indexOf(q, i + q.length);
  }
  return out;
}

export interface Located {
  startNode: number;
  startOffset: number;
  endNode: number;
  endOffset: number;
}

// RATIONALE: a match may span several text nodes (bold inside a word, inline code), so offsets in the joined text are mapped back to (node, offset) pairs.
export function locate(lengths: readonly number[], start: number, length: number): Located | null {
  const end = start + length;
  let acc = 0;
  let s: [number, number] | null = null;
  for (let i = 0; i < lengths.length; i++) {
    const next = acc + lengths[i];
    if (!s && start < next) s = [i, start - acc];
    if (s && end <= next) return { startNode: s[0], startOffset: s[1], endNode: i, endOffset: end - acc };
    acc = next;
  }
  return null;
}

export function stepIndex(current: number, total: number, dir: 1 | -1): number {
  if (total === 0) return -1;
  if (current < 0) return dir === 1 ? 0 : total - 1;
  return (current + dir + total) % total;
}

// RATIONALE: while a reply streams the matches are rebuilt, and the current one is found again by (message, n-th match in it) so the highlight never jumps away.
export function restoreIndex(keys: readonly string[], previous: string | null): number {
  if (keys.length === 0) return -1;
  if (previous === null) return -1;
  const at = keys.indexOf(previous);
  if (at !== -1) return at;
  const [msg] = previous.split("#");
  const sameMsg = keys.findIndex((k) => k.startsWith(`${msg}#`));
  return sameMsg !== -1 ? sameMsg : 0;
}

export function countLabel(current: number, total: number, capped: boolean): string {
  if (total === 0) return say("无结果");
  const t = capped ? `${total}+` : String(total);
  return current < 0 ? say("共 {total} 处", { total: t }) : `${current + 1}/${t}`;
}
