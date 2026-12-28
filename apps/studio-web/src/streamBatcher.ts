export const STREAM_BATCH_INTERVAL_MS = 32;

export interface StreamBatcherOptions {
  intervalMs?: number;
  now?: () => number;
  scheduleFrame?: (cb: () => void) => number;
  cancelFrame?: (id: number) => void;
  scheduleTimeout?: (cb: () => void, ms: number) => ReturnType<typeof setTimeout>;
  clearScheduledTimeout?: (id: ReturnType<typeof setTimeout>) => void;
  onFlush: (deltas: ReadonlyMap<string, string>, latestSeq: number) => void;
}

/**
 * Coalesces rapid `chat_stream_delta` chunks into at most one React store commit
 * every 32ms via requestAnimationFrame, while supporting synchronous immediate
 * flush on terminal events (`chat_message`, `chat_done`, `chat_error`, `chat_cancelled`).
 */
export class StreamDeltaBatcher {
  private readonly intervalMs: number;
  private readonly now: () => number;
  private readonly scheduleFrame: (cb: () => void) => number;
  private readonly cancelFrame: (id: number) => void;
  private readonly scheduleTimeout: (cb: () => void, ms: number) => ReturnType<typeof setTimeout>;
  private readonly clearScheduledTimeout: (id: ReturnType<typeof setTimeout>) => void;
  private readonly onFlush: (deltas: ReadonlyMap<string, string>, latestSeq: number) => void;

  private pending = new Map<string, string>();
  private latestSeq = 0;
  private hasSeq = false;
  private lastFlushAt = -Infinity;
  private timerId: ReturnType<typeof setTimeout> | null = null;
  private frameId: number | null = null;

  constructor(options: StreamBatcherOptions) {
    this.intervalMs = options.intervalMs ?? STREAM_BATCH_INTERVAL_MS;
    this.now = options.now ?? (() => (typeof performance !== "undefined" ? performance.now() : Date.now()));
    this.scheduleFrame =
      options.scheduleFrame ??
      ((cb) => (typeof requestAnimationFrame === "function" ? requestAnimationFrame(cb) : Number(setTimeout(cb, 0))));
    this.cancelFrame =
      options.cancelFrame ??
      ((id) => {
        if (typeof cancelAnimationFrame === "function") cancelAnimationFrame(id);
        else clearTimeout(id);
      });
    this.scheduleTimeout = options.scheduleTimeout ?? ((cb, ms) => setTimeout(cb, ms));
    this.clearScheduledTimeout = options.clearScheduledTimeout ?? ((id) => clearTimeout(id));
    this.onFlush = options.onFlush;
  }

  hasPending(): boolean {
    return this.pending.size > 0 || this.hasSeq;
  }

  append(messageId: string, delta: string, seq: number): void {
    if (messageId) {
      this.pending.set(messageId, (this.pending.get(messageId) ?? "") + delta);
    }
    if (!this.hasSeq || seq > this.latestSeq) {
      this.latestSeq = seq;
      this.hasSeq = true;
    }
    this.ensureScheduled();
  }

  flushNow(): void {
    this.cancelScheduled();
    if (!this.hasPending()) return;
    const batch = this.pending;
    const seq = this.latestSeq;
    this.pending = new Map<string, string>();
    this.hasSeq = false;
    this.lastFlushAt = this.now();
    this.onFlush(batch, seq);
  }

  discard(messageId?: string): void {
    if (messageId === undefined) {
      this.cancelScheduled();
      this.pending.clear();
      this.hasSeq = false;
      return;
    }
    this.pending.delete(messageId);
    if (!this.hasPending()) this.cancelScheduled();
  }

  private ensureScheduled(): void {
    if (this.timerId !== null || this.frameId !== null) return;
    const elapsed = this.now() - this.lastFlushAt;
    const delay = this.intervalMs - elapsed;
    if (delay <= 0) {
      this.frameId = this.scheduleFrame(() => {
        this.frameId = null;
        this.flushNow();
      });
    } else {
      this.timerId = this.scheduleTimeout(() => {
        this.timerId = null;
        this.frameId = this.scheduleFrame(() => {
          this.frameId = null;
          this.flushNow();
        });
      }, Math.ceil(delay));
    }
  }

  private cancelScheduled(): void {
    if (this.timerId !== null) {
      this.clearScheduledTimeout(this.timerId);
      this.timerId = null;
    }
    if (this.frameId !== null) {
      this.cancelFrame(this.frameId);
      this.frameId = null;
    }
  }
}
