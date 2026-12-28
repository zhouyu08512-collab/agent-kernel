export interface TerminalApiResponse {
  ok: boolean;
  status: number;
  body?: { error?: string };
}

export interface TerminalInputDeps {
  post: (path: string, body: Record<string, unknown>) => Promise<TerminalApiResponse>;
  onError?: (reason: string) => void;
}

/**
 * Sends raw human keystrokes from xterm.js directly to `/api/pty/raw-input` in FIFO order.
 * If the backend has not yet exposed `/api/pty/raw-input` (HTTP 404), degrades gracefully
 * to line-buffered `/api/pty/write` plus `/api/pty/interrupt` for Ctrl+C.
 */
export class TerminalInputSender {
  private readonly deps: TerminalInputDeps;
  private rawUnsupported = false;
  private fallbackBuffer = "";
  private chain: Promise<void> = Promise.resolve();

  constructor(deps: TerminalInputDeps) {
    this.deps = deps;
  }

  resetSession(): void {
    this.fallbackBuffer = "";
  }

  send(sessionId: string, data: string): Promise<void> {
    if (!sessionId || !data) return Promise.resolve();
    this.chain = this.chain.then(() => this.dispatch(sessionId, data));
    return this.chain;
  }

  private async dispatch(sessionId: string, data: string): Promise<void> {
    if (!this.rawUnsupported) {
      try {
        const res = await this.deps.post("/api/pty/raw-input", { session_id: sessionId, data });
        if (res.ok) return;
        if (res.status !== 404) {
          this.deps.onError?.(res.body?.error ?? `HTTP ${res.status}`);
          return;
        }
        this.rawUnsupported = true;
      } catch (err) {
        this.deps.onError?.(err instanceof Error ? err.message : String(err));
        return;
      }
    }
    await this.dispatchFallback(sessionId, data);
  }

  private async dispatchFallback(sessionId: string, data: string): Promise<void> {
    for (const ch of data) {
      if (ch === "\x03") {
        this.fallbackBuffer = "";
        const res = await this.deps.post("/api/pty/interrupt", { session_id: sessionId });
        if (!res.ok) this.deps.onError?.(res.body?.error ?? `HTTP ${res.status}`);
      } else if (ch === "\r" || ch === "\n") {
        const line = this.fallbackBuffer.trim();
        this.fallbackBuffer = "";
        if (!line) continue;
        const res = await this.deps.post("/api/pty/write", { session_id: sessionId, command: line });
        if (!res.ok) this.deps.onError?.(res.body?.error ?? `HTTP ${res.status}`);
      } else if (ch === "\x7f" || ch === "\b") {
        this.fallbackBuffer = this.fallbackBuffer.slice(0, -1);
      } else if (ch >= " " || ch === "\t") {
        this.fallbackBuffer += ch;
      }
    }
  }
}
