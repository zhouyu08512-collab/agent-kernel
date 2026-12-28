// RATIONALE: the recorder lives at module level, outside any dialog, so the human can close the ledger and work in the chat while their real input keeps being timed for one bound trial.
export interface Interval {
  start_ms: number;
  end_ms: number;
}

export interface RecorderSnapshot {
  targetId: string | null;
  targetLabel: string;
  activeMs: number;
  finished: Readonly<Record<string, Interval[]>>;
}

export const IDLE_GAP_MS = 60_000;
export const TAIL_MS = 5_000;

let intervals: Interval[] = [];
let snapshot: RecorderSnapshot = { targetId: null, targetLabel: "", activeMs: 0, finished: {} };
const listeners = new Set<() => void>();
let clock: () => number = () => Date.now();

function publish(next: Partial<RecorderSnapshot>): void {
  snapshot = { ...snapshot, ...next };
  for (const l of listeners) l();
}

function total(list: Interval[]): number {
  return list.reduce((s, i) => s + (i.end_ms - i.start_ms), 0);
}

// RATIONALE: only real input (keys, clicks, scrolls) opens or extends an interval; a gap over a minute starts a new one, so idle time and model run time never count as human time.
export function noteActivity(): void {
  if (snapshot.targetId === null) return;
  const now = clock();
  const last = intervals[intervals.length - 1];
  if (last && now - (last.end_ms - TAIL_MS) <= IDLE_GAP_MS) last.end_ms = Math.max(last.end_ms, now + TAIL_MS);
  else intervals.push({ start_ms: now, end_ms: now + TAIL_MS });
  publish({ activeMs: total(intervals) });
}

const OPTS = { capture: true, passive: true } as const;
const EVENTS = ["keydown", "pointerdown", "wheel"] as const;

function attach(on: boolean): void {
  if (typeof window === "undefined") return;
  for (const e of EVENTS) {
    if (on) window.addEventListener(e, noteActivity, OPTS);
    else window.removeEventListener(e, noteActivity, OPTS);
  }
}

// RATIONALE: one trial at a time; starting a second while one runs is refused so the same human second is never billed twice.
export function startRecording(id: string, label: string): boolean {
  if (snapshot.targetId !== null) return snapshot.targetId === id;
  intervals = [];
  attach(true);
  publish({ targetId: id, targetLabel: label, activeMs: 0 });
  return true;
}

// RATIONALE: the trailing grace period is cut at the moment of stopping, so the last interval never extends into the future.
export function stopRecording(): Interval[] {
  if (snapshot.targetId === null) return [];
  const now = clock();
  const out = intervals
    .map((i) => ({ start_ms: i.start_ms, end_ms: Math.min(i.end_ms, now) }))
    .filter((i) => i.end_ms > i.start_ms);
  const id = snapshot.targetId;
  attach(false);
  intervals = [];
  publish({ targetId: null, targetLabel: "", activeMs: 0, finished: { ...snapshot.finished, [id]: out } });
  return out;
}

export function takeFinished(id: string): void {
  if (!(id in snapshot.finished)) return;
  const next = { ...snapshot.finished };
  delete next[id];
  publish({ finished: next });
}

export function subscribeRecorder(l: () => void): () => void {
  listeners.add(l);
  return () => listeners.delete(l);
}

export function getRecorderSnapshot(): RecorderSnapshot {
  return snapshot;
}

export function __setRecorderClockForTests(fn: () => number): void {
  clock = fn;
}

export function __resetRecorderForTests(): void {
  attach(false);
  intervals = [];
  snapshot = { targetId: null, targetLabel: "", activeMs: 0, finished: {} };
}

export function intervalsMs(list: Interval[]): number {
  return total(list);
}
