export const PREVIEWABLE = /\.(html?|svg|png|jpe?g|gif|webp|avif|mp4|mov|webm|mp3|wav|m4a|pdf|md|markdown)$/i;

export interface PreviewRequest {
  path: string;
  seq: number;
}

let pending: PreviewRequest | null = null;
let handled = 0;
let seq = 0;
const listeners = new Set<() => void>();

// Security invariant: only relative workspace paths reach the preview port; parent hops, absolute paths, anchors and schemes are refused here as well as by the server.
export function previewablePath(href: string): string | null {
  const clean = href.trim().replace(/[?#].*$/, "").replace(/^(\.\/)+/, "");
  if (!clean || clean.startsWith("/") || clean.startsWith("\\") || /^[a-z][a-z\d+.-]*:/i.test(clean)) return null;
  let decoded: string;
  try {
    decoded = decodeURIComponent(clean);
  } catch (_e) {
    return null;
  }
  if (decoded.split(/[/\\]/).some((part) => part === "..")) return null;
  return PREVIEWABLE.test(decoded) ? decoded : null;
}

export function requestPreview(path: string): void {
  pending = { path, seq: ++seq };
  for (const l of listeners) l();
}

export function subscribePreview(l: () => void): () => void {
  listeners.add(l);
  return () => listeners.delete(l);
}

export function previewSnapshot(): PreviewRequest | null {
  return pending;
}

// RATIONALE: the panel may mount after the click (rail was closed), so the request stays pending until one panel takes it exactly once.
export function takePreview(): string | null {
  if (!pending || pending.seq <= handled) return null;
  handled = pending.seq;
  return pending.path;
}

export function hasPendingPreview(): boolean {
  return !!pending && pending.seq > handled;
}
