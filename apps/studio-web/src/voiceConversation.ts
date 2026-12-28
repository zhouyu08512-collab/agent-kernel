import { voiceStage } from "./localOperations.ts";
import type { SealedSegment, SegmenterEvents, SpeechSegmenter } from "./voiceSegmenter.ts";
import { say } from "./say.ts";

const PREVIEW_STEP_BYTES = 8000;
const NOTICE_MS = 6000;

export type TurnChannel = "text" | "voice";

export interface VoiceScope {
  workspaceId: string;
  threadId: string;
}

export interface VoiceNotice {
  text: string;
  isError: boolean;
}

export interface ConversationState {
  phase: "idle" | "starting" | "listening" | "finishing";
  continuous: boolean;
  speaking: boolean;
  recognizing: number;
  preview: string;
  notice: VoiceNotice | null;
  failedCapture: string | null;
}

export interface MicrophoneHandlers {
  onSamples: (samples: Float32Array) => void;
  onLost: () => void;
}

export interface ConversationDeps {
  windowId: string;
  api: <T>(path: string, body: unknown, signal?: AbortSignal) => Promise<T>;
  openMicrophone: (handlers: MicrophoneHandlers) => Promise<void>;
  closeMicrophone: () => void;
  createSegmenter: (events: SegmenterEvents, newId: () => string) => SpeechSegmenter;
  encodePcm: (pcm: Int16Array) => string;
  scope: () => VoiceScope;
  estopEngaged: () => boolean;
  hasPendingApproval: () => boolean;
  interruptPlayback: () => void;
  holdPlayback: () => void;
  releasePlayback: () => void;
  send: (text: string, scope: VoiceScope, channel: TurnChannel) => Promise<void>;
  keepAsDraft: (text: string) => void;
  onFinalSettled: () => void;
  faultText: (code: string) => string;
}

interface Session {
  gen: number;
}

interface Binding extends VoiceScope {
  session: Session;
}

interface FinalReply {
  asr: { text: string };
  submit: { allowed: boolean; reason: string | null };
}

const NOT_ACCEPTED = new Set([
  "estop_engaged",
  "loop_paused",
  "loop_stopped",
  "root_budget_exhausted",
  "turn_in_progress",
  "scope_mismatch",
  "HTTP 409",
  "Failed to fetch",
  "Load failed"
]);

const VOICE_UNUSABLE = new Set([
  "missing_local_voice_asset_no_cloud_fallback",
  "voice_engine_unavailable",
  "voice_engine_spawn_failed"
]);

function errorCode(err: unknown): string {
  return err instanceof Error ? err.message : String(err);
}

function micErrorText(err: unknown): string {
  switch (err instanceof Error ? err.name : "") {
    case "NotFoundError":
    case "OverconstrainedError":
      return say("没有找到麦克风。请连接后再试。");
    case "NotAllowedError":
    case "SecurityError":
      return say("没有麦克风权限。请在系统设置的“隐私与安全性”中允许。");
    case "NotReadableError":
    case "AbortError":
      return say("麦克风正被其他程序占用，或已断开。");
    default:
      return say("麦克风没有打开：{reason}", { reason: errorCode(err) });
  }
}

export class VoiceConversation {
  private readonly deps: ConversationDeps;
  private state: ConversationState;
  private readonly listeners = new Set<() => void>();
  private readonly levelListeners = new Set<(cells: number) => void>();
  private segmenter: SpeechSegmenter | null = null;
  private session: Session | null = null;
  private attempt = 0;
  private claiming = false;
  private capture = new AbortController();
  private spokenIn: VoiceScope | null = null;
  private speakingId: string | null = null;
  private previewedBytes = 0;
  private previewBusy = false;
  private previewsOffFor: string | null = null;
  private finals: Promise<void> = Promise.resolve();
  private noticeTimer: ReturnType<typeof setTimeout> | undefined;

  constructor(deps: ConversationDeps, continuous: boolean) {
    this.deps = deps;
    this.state = {
      phase: "idle",
      continuous,
      speaking: false,
      recognizing: 0,
      preview: "",
      notice: null,
      failedCapture: null
    };
  }

  subscribe = (listener: () => void): (() => void) => {
    this.listeners.add(listener);
    return () => this.listeners.delete(listener);
  };

  getSnapshot = (): ConversationState => this.state;

  subscribeLevel = (listener: (cells: number) => void): (() => void) => {
    this.levelListeners.add(listener);
    return () => this.levelListeners.delete(listener);
  };

  async start(continuous = this.state.continuous): Promise<void> {
    if (this.state.phase !== "idle" || this.deps.estopEngaged()) return;
    const attempt = ++this.attempt;
    this.dismissNotice();
    this.commit({ phase: "starting", continuous, failedCapture: null });
    this.deps.interruptPlayback();
    try {
      await this.deps.openMicrophone({
        onSamples: (samples) => this.segmenter?.push(samples),
        onLost: () => this.loseMicrophone()
      });
    } catch (err) {
      if (attempt === this.attempt) {
        this.commit({ phase: "idle" });
        this.showNotice(micErrorText(err), true, true);
      }
      return;
    }
    if (attempt !== this.attempt) return;
    try {
      this.claiming = true;
      const reply = await this.requestMode(this.state.continuous ? "continuous" : "dictation");
      if (attempt !== this.attempt) return;
      this.claiming = false;
      this.session = { gen: reply.session_gen };
    } catch (err) {
      if (attempt === this.attempt) {
        this.silence();
        this.showNotice(this.deps.faultText(errorCode(err)), true);
      }
      return;
    }
    this.segmenter = this.deps.createSegmenter(this.segmenterEvents(), () => `mic-${crypto.randomUUID()}`);
    this.commit({ phase: "listening" });
  }

  async stop(): Promise<void> {
    if (this.state.phase !== "listening" && this.state.phase !== "starting") return;
    this.attempt++;
    this.deps.closeMicrophone();
    this.segmenter?.finishNow();
    this.segmenter = null;
    this.setLevel(0);
    const waiting = this.state.recognizing > 0;
    this.commit({ phase: waiting ? "finishing" : "idle", speaking: false });
    if (!waiting) await this.leaveSession();
  }

  async setContinuous(continuous: boolean): Promise<void> {
    this.commit({ continuous });
    if (this.state.phase !== "listening" || !this.session) return;
    const session = this.session;
    try {
      session.gen = (await this.requestMode(continuous ? "continuous" : "dictation")).session_gen;
    } catch (err) {
      this.showNotice(this.deps.faultText(errorCode(err)), true);
    }
  }

  setPlaybackActive(active: boolean): void {
    this.segmenter?.setPlaybackActive(active);
  }

  scopeChanged(): void {
    const lostSpeech = this.state.speaking || this.state.recognizing > 0;
    this.segmenter?.discard();
    this.speakingId = null;
    this.dismissNotice();
    this.commit({ speaking: false, preview: "", failedCapture: null });
    if (lostSpeech) this.showNotice(say("已切换话题，刚才那句话没有发送。"), false, true);
  }

  // Explicit End must discard unfinished speech. stop() still finalizes a dictation.
  cancel(): void {
    if (this.state.phase !== "idle") this.deps.interruptPlayback();
    this.silence();
    this.dismissNotice();
    this.commit({ failedCapture: null });
  }

  emergencyStop(): void {
    this.cancel();
  }

  sessionTaken(mode: string, windowId: string): void {
    if (this.state.phase === "idle" || !this.session || windowId === this.deps.windowId) return;
    this.silence();
    this.showNotice(
      mode === "off" ? say("语音已关闭。") : say("另一个窗口正在使用语音，这里已停止聆听。"),
      false,
      true
    );
  }

  async retryFailed(): Promise<void> {
    const captureId = this.state.failedCapture;
    if (!captureId) return;
    const scope = this.deps.scope();
    const { signal } = this.capture;
    this.dismissNotice();
    this.commit({ failedCapture: null, recognizing: this.state.recognizing + 1 });
    try {
      const reply = await this.deps.api<FinalReply>("/api/voice/transcribe", {
        replay_capture_id: captureId
      }, signal);
      if (signal.aborted || !this.isCurrentScope(scope)) return;
      if (reply.asr.text) {
        this.deps.keepAsDraft(reply.asr.text);
        this.showNotice(say("已识别并放入输入框，请确认后发送。"), false, true);
      } else {
        this.showNotice(say("这段录音里没有听到内容。"), false, true);
      }
    } catch (err) {
      if (!signal.aborted && this.isCurrentScope(scope)) this.reportFailure(captureId, errorCode(err));
    } finally {
      if (!signal.aborted) this.settleFinal();
    }
  }

  submitText(text: string): void {
    void this.sendOrKeep(text, this.deps.scope(), "text");
  }

  dismissNotice(): void {
    clearTimeout(this.noticeTimer);
    if (this.state.notice) this.commit({ notice: null });
  }

  private segmenterEvents(): SegmenterEvents {
    return {
      onSpeechSuspected: () => this.deps.holdPlayback(),
      onSuspicionCleared: () => this.deps.releasePlayback(),
      onSpeechStart: (captureId) => {
        this.speakingId = captureId;
        this.spokenIn = this.deps.scope();
        this.previewedBytes = 0;
        this.deps.interruptPlayback();
        this.commit({ speaking: true, preview: "" });
      },
      onSpeechGrew: (captureId, bytes) => this.previewWhenGrown(captureId, bytes),
      onSealed: (segment) => this.queueFinal(segment),
      onDiscarded: () => {
        this.speakingId = null;
        this.commit({ speaking: false, preview: "" });
      },
      onLevel: (cells) => this.setLevel(cells)
    };
  }

  private previewWhenGrown(captureId: string, bytes: number): void {
    if (this.previewedBytes === 0) this.previewedBytes = bytes;
    if (
      this.previewBusy ||
      this.state.recognizing > 0 ||
      this.previewsOffFor === captureId ||
      bytes - this.previewedBytes < PREVIEW_STEP_BYTES
    ) {
      return;
    }
    this.previewedBytes = bytes;
    const binding = this.bindingForSpeech();
    const pcm = this.segmenter?.currentSpeech();
    if (!binding || !pcm) return;
    this.previewBusy = true;
    const { signal } = this.capture;
    void this.deps
      .api<{ skipped: boolean; text: string }>("/api/voice/partial", this.captureBody(captureId, pcm, binding), signal)
      .then((reply) => {
        if (this.speakingId === captureId && reply.text && this.isCurrent(binding)) {
          this.commit({ preview: reply.text });
        }
      })
      .catch(() => {
        if (!signal.aborted) this.previewsOffFor = captureId;
      })
      .finally(() => {
        if (!signal.aborted) this.previewBusy = false;
      });
  }

  private queueFinal(segment: SealedSegment): void {
    this.speakingId = null;
    const binding = this.bindingForSpeech();
    if (!binding) {
      this.commit({ speaking: false, preview: "" });
      return;
    }
    this.commit({ speaking: false, recognizing: this.state.recognizing + 1 });
    voiceStage("speech_end");
    const { signal } = this.capture;
    this.finals = this.finals.then(() => this.recognize(segment, binding, signal));
    if (!this.state.continuous) void this.stop();
  }

  private async recognize(segment: SealedSegment, binding: Binding, signal: AbortSignal): Promise<void> {
    try {
      if (!this.isCurrent(binding)) return;
      voiceStage("transcribing");
      const reply = await this.deps.api<FinalReply>("/api/voice/transcribe", {
        ...this.captureBody(segment.captureId, segment.pcm, binding),
        during_playback: segment.duringPlayback
      }, signal);
      if (!this.isCurrent(binding)) return;
      voiceStage("recognized");
      if (reply.submit.allowed) {
        this.commit({ failedCapture: null });
        void this.sendOrKeep(reply.asr.text, binding, "voice");
      } else {
        this.explainHold(reply.submit.reason, reply.asr.text);
      }
    } catch (err) {
      if (this.isCurrent(binding)) this.reportFailure(segment.captureId, errorCode(err));
    } finally {
      if (!signal.aborted) this.settleFinal();
    }
  }

  private settleFinal(): void {
    const recognizing = this.state.recognizing - 1;
    this.commit({ recognizing, ...(this.state.speaking ? {} : { preview: "" }) });
    this.deps.onFinalSettled();
    if (recognizing === 0 && this.state.phase === "finishing") {
      this.commit({ phase: "idle" });
      void this.leaveSession();
    }
  }

  private async sendOrKeep(text: string, scope: VoiceScope, channel: TurnChannel): Promise<void> {
    try {
      if (channel === "voice") voiceStage("submitted");
      await this.deps.send(text, scope, channel);
    } catch (err) {
      const code = errorCode(err);
      if (!this.isCurrentScope(scope)) return;
      if (NOT_ACCEPTED.has(code)) {
        this.deps.keepAsDraft(text);
        this.showNotice(say("没有发送：{reason}文字已放入输入框。", { reason: this.deps.faultText(code) }), true);
      } else {
        this.showNotice(say("已发送，但回复没有完成：{reason}", { reason: this.deps.faultText(code) }), true);
      }
    }
  }

  private explainHold(reason: string | null, text: string): void {
    if (reason === "playback_echo") {
      this.showNotice(say("听起来像 Serena 的回声，没有发送：「{text}」", { text }), false, true);
    } else if (!this.state.continuous) {
      this.showNotice(say("没有听到内容。"), false, true);
    }
  }

  private reportFailure(captureId: string, code: string): void {
    if (code === "voice_scope_changed") {
      this.showNotice(say("话题或窗口已变化，刚才那句话没有发送。"), false, true);
      return;
    }
    const canRetry = code.startsWith("voice_") || code.startsWith("missing_");
    this.commit({ failedCapture: canRetry ? captureId : null });
    const failure = say("没有识别成功：{reason}", { reason: this.deps.faultText(code) });
    const mustPause = VOICE_UNUSABLE.has(code) || this.deps.hasPendingApproval();
    if (mustPause && this.state.phase === "listening") {
      this.silence();
      const why = this.deps.hasPendingApproval() ? say("有操作在等你确认，") : "";
      this.showNotice(say("{failure}{why}已停止聆听。", { failure, why }), true);
    } else {
      this.showNotice(failure, true);
    }
  }

  private loseMicrophone(): void {
    if (this.state.phase !== "listening") return;
    void this.stop();
    this.showNotice(say("麦克风已断开。请重新连接后再试。"), true, true);
  }

  private silence(): void {
    this.attempt++;
    // The idle controller shares the physical microphone with the active controller.
    if (this.state.phase === "starting" || this.state.phase === "listening") this.deps.closeMicrophone();
    this.capture.abort();
    this.capture = new AbortController();
    this.finals = Promise.resolve();
    this.previewBusy = false;
    this.spokenIn = null;
    if (this.state.recognizing) this.deps.onFinalSettled();
    this.segmenter?.discard();
    this.segmenter = null;
    this.speakingId = null;
    this.setLevel(0);
    void this.leaveSession();
    this.commit({ phase: "idle", speaking: false, recognizing: 0, preview: "" });
  }

  private async leaveSession(): Promise<void> {
    if (!this.session && !this.claiming) return;
    this.claiming = false;
    this.session = null;
    await this.requestMode("off").catch(() => undefined);
  }

  private requestMode(mode: string): Promise<{ session_gen: number }> {
    return this.deps.api("/api/voice/session", { mode, window_id: this.deps.windowId });
  }

  private bindingForSpeech(): Binding | null {
    return this.session && this.spokenIn ? { ...this.spokenIn, session: this.session } : null;
  }

  private captureBody(captureId: string, pcm: Int16Array, binding: Binding): Record<string, unknown> {
    return {
      capture_id: captureId,
      pcm_base64: this.deps.encodePcm(pcm),
      sample_rate: 16000,
      language: "Chinese",
      binding: {
        workspace_id: binding.workspaceId,
        thread_id: binding.threadId,
        window_id: this.deps.windowId,
        session_gen: binding.session.gen
      }
    };
  }

  private isCurrent(binding: Binding): boolean {
    return (
      this.session === binding.session && this.isCurrentScope(binding) && !this.deps.estopEngaged()
    );
  }

  private isCurrentScope(scope: VoiceScope): boolean {
    const now = this.deps.scope();
    return now.workspaceId === scope.workspaceId && now.threadId === scope.threadId;
  }

  private showNotice(text: string, isError: boolean, transient = false): void {
    clearTimeout(this.noticeTimer);
    this.commit({ notice: { text, isError } });
    if (transient) this.noticeTimer = setTimeout(() => this.commit({ notice: null }), NOTICE_MS);
  }

  private setLevel(cells: number): void {
    for (const listener of this.levelListeners) listener(cells);
  }

  private commit(patch: Partial<ConversationState>): void {
    this.state = { ...this.state, ...patch };
    for (const listener of this.listeners) listener();
  }
}
