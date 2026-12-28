import type { Prefs } from "./prefs.ts";
import type { ConversationState } from "./voiceConversation.ts";

const RETRY_MS = 1000;

export type CapsuleSocket = Pick<
  WebSocket,
  "readyState" | "onopen" | "onmessage" | "onclose" | "send" | "close"
>;

export interface CapsuleVoice {
  subscribe: (listener: () => void) => () => void;
  subscribeLevel: (listener: (cells: number) => void) => () => void;
  getSnapshot: () => ConversationState;
  start: () => Promise<void>;
  stop: () => Promise<void>;
  submitText: (text: string) => void;
}

export interface CapsuleDeps {
  connect: () => CapsuleSocket;
  voice: CapsuleVoice;
  describe: (state: ConversationState) => string;
  isWaiting: () => boolean;
  language: () => Prefs["lang"];
}

const OPEN = 1;

export class CapsuleLink {
  private readonly deps: CapsuleDeps;
  private socket: CapsuleSocket | null = null;
  private stopWatching: (() => void)[] = [];
  private retry: ReturnType<typeof setTimeout> | undefined;
  private lastState = "";
  private wanted = false;
  private openedMicrophone = false;

  constructor(deps: CapsuleDeps) {
    this.deps = deps;
  }

  open(): void {
    if (this.wanted) return;
    this.wanted = true;
    const { voice } = this.deps;
    this.stopWatching = [
      voice.subscribe(() => this.report()),
      voice.subscribeLevel((cells) => this.send({ type: "level", cells }))
    ];
    this.connect();
  }

  close(): void {
    this.wanted = false;
    this.closeOwnMicrophone();
    clearTimeout(this.retry);
    for (const stop of this.stopWatching) stop();
    this.stopWatching = [];
    const socket = this.socket;
    this.socket = null;
    socket?.close();
  }

  focused(): void {
    this.send({ type: "focus" });
  }

  report(): void {
    const state = this.deps.voice.getSnapshot();
    const talking = state.phase !== "idle";
    if (!talking) this.openedMicrophone = false;
    const next = JSON.stringify({
      type: "state",
      phase: state.phase,
      caption: talking ? state.preview : "",
      status: state.notice?.text ?? (talking ? this.deps.describe(state) : ""),
      error: state.notice?.isError ?? false,
      waiting: this.deps.isWaiting(),
      lang: this.deps.language()
    });
    if (next === this.lastState || this.socket?.readyState !== OPEN) return;
    this.lastState = next;
    this.socket.send(next);
  }

  private connect(): void {
    const socket = this.deps.connect();
    this.socket = socket;
    socket.onopen = () => {
      this.lastState = "";
      this.report();
    };
    socket.onmessage = (event) => {
      if (this.socket === socket) this.obey(String(event.data));
    };
    socket.onclose = () => {
      if (this.socket !== socket) return;
      this.socket = null;
      this.retry = setTimeout(() => this.connect(), RETRY_MS);
    };
  }

  private obey(raw: string): void {
    const command = JSON.parse(raw) as { type: string; on?: boolean; id?: string; text?: string };
    const { voice } = this.deps;
    if (command.type === "mic" && command.on) {
      if (voice.getSnapshot().phase !== "idle") return;
      void voice.start();
      this.openedMicrophone = voice.getSnapshot().phase !== "idle";
    } else if (command.type === "mic") {
      void voice.stop();
    } else if (command.type === "hide") {
      this.closeOwnMicrophone();
    } else if (command.type === "say" && command.id && command.text) {
      this.send({ type: "said", id: command.id });
      voice.submitText(command.text);
    }
  }

  private closeOwnMicrophone(): void {
    if (this.openedMicrophone) void this.deps.voice.stop();
    this.openedMicrophone = false;
  }

  private send(message: Record<string, unknown>): void {
    if (this.socket?.readyState === OPEN) this.socket.send(JSON.stringify(message));
  }
}
