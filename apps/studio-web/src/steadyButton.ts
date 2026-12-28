// Approval buttons must never be hit by accident because they slid under the pointer:
// a card appeared, grew, or a new card was inserted above it. Freezing layout cannot
// cover every cause (composer growth, panels loading, window resize), so instead every
// guarded button remembers when it last appeared or moved; a pointer click within
// STEADY_MS of that is held back once, with a visible hint, and the next click works.
// Keyboard and assistive-technology activation (click.detail === 0) is never held.

export const STEADY_MS = 450;
// RATIONALE: sampling every frame kept the CPU busy whenever a settings page or diff panel was open. 100ms is enough because holdClick re-reads the position at the click itself, so a move right before a click is still caught.
export const SAMPLE_MS = 100;

type Rect = { x: number; y: number; w: number; h: number };
interface Tracked {
  rect: Rect | null;
  movedAt: number;
}

const tracked = new Map<HTMLElement, Tracked>();
let timer: ReturnType<typeof setInterval> | null = null;

const now = () => (typeof performance !== "undefined" ? performance.now() : Date.now());

function read(el: HTMLElement): Rect {
  const r = el.getBoundingClientRect();
  return { x: Math.round(r.x), y: Math.round(r.y), w: Math.round(r.width), h: Math.round(r.height) };
}

function sample(): void {
  const t = now();
  for (const [el, s] of tracked) {
    const r = read(el);
    if (!s.rect || r.x !== s.rect.x || r.y !== s.rect.y || r.w !== s.rect.w || r.h !== s.rect.h) {
      s.movedAt = t;
      s.rect = r;
    }
  }
}

export function track(el: HTMLElement): () => void {
  tracked.set(el, { rect: null, movedAt: now() });
  if (timer === null && typeof setInterval !== "undefined") timer = setInterval(sample, SAMPLE_MS);
  return () => {
    tracked.delete(el);
    if (tracked.size === 0 && timer !== null) {
      clearInterval(timer);
      timer = null;
    }
  };
}

// Pure decision so it can be unit tested without a DOM.
export function shouldHold(detail: number, movedAt: number, at: number, steadyMs = STEADY_MS): boolean {
  if (detail === 0) return false;
  return at - movedAt < steadyMs;
}

// Returns true when the click must be held back. Re-reads the rect first so a move that
// happened after the last sample is still caught.
export function holdClick(el: HTMLElement, detail: number): boolean {
  const s = tracked.get(el);
  if (!s) return false;
  const r = read(el);
  const t = now();
  if (s.rect && (r.x !== s.rect.x || r.y !== s.rect.y || r.w !== s.rect.w || r.h !== s.rect.h)) {
    s.movedAt = t;
    s.rect = r;
  }
  return shouldHold(detail, s.movedAt, t);
}
