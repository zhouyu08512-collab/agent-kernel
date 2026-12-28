import type { SpeechChunk } from "./speechPlayer.ts";
import { say } from "./say.ts";

export type ReplyEvent =
  | { kind: "user_message" }
  | { kind: "sentence"; messageId: string; text: string }
  | { kind: "discarded"; messageId: string }
  | { kind: "cancelled" };

export type ReadingEvent =
  | { type: "sentence" }
  | ({ type: "chunk" } & SpeechChunk)
  | { type: "restart" }
  | { type: "done" }
  | { type: "error"; error: string };

export interface ReadingRequest {
  text: string;
  request_id: string;
  message_id: string;
  window_id: string;
  opening: boolean;
  synthesize_audio: true;
  stream: true;
}

export interface SpeakerDeps {
  windowId: string;
  read: (request: ReadingRequest, signal: AbortSignal, onEvent: (event: ReadingEvent) => void) => Promise<void>;
  cancel: (requestId: string) => void;
  yieldToFocusedWindow: () => Promise<void>;
  player: {
    play: (sentence: number, chunk: SpeechChunk, continuing: boolean) => void;
    drop: (sentence: number) => void;
    stop: () => void;
    isPlaying: () => boolean;
    secondsAhead: () => number;
  };
  faultText: (code: string) => string;
}

export interface SpeakerState {
  speaking: boolean;
  statusText: string;
}

interface Sentence {
  messageId: string;
  text: string;
}

const GIVE_UP_AFTER_FAILURES = 2;
const THIN_BUFFER_SECS = 1;
const STOPPED_ELSEWHERE = new Set(["spoken_elsewhere", "voice_request_cancelled", "estop_engaged"]);
const NOTHING_TO_SAY: SpeakerState = { speaking: false, statusText: "" };

export class SerenaSpeaker {
  private readonly deps: SpeakerDeps;
  private windowId: string;
  private readonly listeners = new Set<() => void>();
  private state = NOTHING_TO_SAY;
  private enabled = false;
  private userTalking = false;
  private silenced = false;
  private queue: Sentence[] = [];
  private messageId = "";
  private epoch = 0;
  private reading: AbortController | null = null;
  private sentences = 0;
  private failures = 0;
  private problem = "";

  constructor(deps: SpeakerDeps) {
    this.deps = deps;
    this.windowId = deps.windowId;
  }

  // The server only accepts TTS from the window which holds voice capture.
  setWindow(windowId: string): void {
    if (windowId === this.windowId) return;
    this.reset();
    this.windowId = windowId;
  }

  subscribe = (listener: () => void): (() => void) => {
    this.listeners.add(listener);
    return () => this.listeners.delete(listener);
  };

  getSnapshot = (): SpeakerState => this.state;

  setEnabled(enabled: boolean): void {
    this.enabled = enabled;
    if (!enabled) this.reset();
  }

  setUserTalking(talking: boolean): void {
    if (this.userTalking === talking) return;
    this.userTalking = talking;
    this.readNext();
  }

  handle(event: ReplyEvent): void {
    if (event.kind === "sentence") {
      if (!this.enabled || this.silenced) return;
      this.queue.push({ messageId: event.messageId, text: event.text });
      this.readNext();
    } else if (event.kind === "user_message") {
      this.reset();
    } else if (event.kind === "cancelled") {
      this.interrupt();
    } else if ([this.messageId, ...this.queue.map((s) => s.messageId)].includes(event.messageId)) {
      this.silence();
    }
  }

  interrupt(): void {
    this.silenced ||= this.messageId !== "";
    this.silence();
  }

  reset(): void {
    this.silence();
    this.silenced = false;
    this.messageId = "";
    this.failures = 0;
    this.problem = "";
    this.refresh();
  }

  refresh(): void {
    const speaking = this.reading !== null || this.deps.player.isPlaying();
    let statusText = this.problem;
    if (speaking) statusText = this.deps.player.isPlaying() ? say("Serena 正在朗读") : say("Serena 正在准备…");
    if (speaking === this.state.speaking && statusText === this.state.statusText) return;
    this.state = { speaking, statusText };
    for (const listener of this.listeners) listener();
  }

  private silence(): void {
    const interrupted = this.reading;
    const requestId = this.requestId();
    this.epoch++;
    this.queue = [];
    this.reading = null;
    this.deps.player.stop();
    if (interrupted) {
      interrupted.abort();
      this.deps.cancel(requestId);
    }
    this.refresh();
  }

  private requestId(): string {
    return `${this.windowId}:${this.epoch}`;
  }

  private readNext(): void {
    if (this.reading || this.userTalking || this.queue.length === 0) return;
    this.reading = new AbortController();
    void this.readQueue(this.epoch, this.reading.signal);
    this.refresh();
  }

  private async readQueue(epoch: number, signal: AbortSignal): Promise<void> {
    let continuing = false;
    while (this.queue.length > 0) {
      const next = this.queue[0];
      if (next.messageId !== this.messageId) await this.deps.yieldToFocusedWindow();
      if (epoch !== this.epoch) return;
      this.queue.shift();
      this.messageId = next.messageId;
      const failure = await this.read(next, continuing, signal);
      if (epoch !== this.epoch) return;
      if (failure && !this.survives(failure)) return;
      if (!failure) this.failures = 0;
      continuing = this.queue.length > 0;
    }
    this.reading = null;
    this.refresh();
  }

  private async read(
    { messageId, text }: Sentence,
    backToBack: boolean,
    signal: AbortSignal
  ): Promise<string> {
    const epoch = this.epoch;
    const sentence = ++this.sentences;
    let continuing = backToBack;
    let outcome = "voice_protocol_violation";
    const onEvent = (event: ReadingEvent) => {
      if (epoch !== this.epoch) return;
      if (event.type === "chunk") {
        this.deps.player.play(sentence, event, continuing);
        continuing = true;
      } else if (event.type === "restart") {
        this.deps.player.drop(sentence);
      } else if (event.type === "done") {
        outcome = "";
      } else if (event.type === "error") {
        outcome = event.error;
      }
    };
    const request: ReadingRequest = {
      text,
      request_id: this.requestId(),
      message_id: messageId,
      window_id: this.windowId,
      opening: this.deps.player.secondsAhead() < THIN_BUFFER_SECS,
      synthesize_audio: true,
      stream: true
    };
    try {
      await this.deps.read(request, signal, onEvent);
      return outcome;
    } catch (err) {
      return err instanceof Error ? err.message : String(err);
    }
  }

  private survives(failure: string): boolean {
    if (STOPPED_ELSEWHERE.has(failure)) {
      this.interrupt();
      return false;
    }
    this.failures++;
    const reason = this.deps.faultText(failure);
    this.problem = say("有一句没有读出来：{reason}", { reason });
    if (this.failures < GIVE_UP_AFTER_FAILURES) return true;
    this.problem = say("已停止朗读：{reason}", { reason });
    this.interrupt();
    return false;
  }
}
