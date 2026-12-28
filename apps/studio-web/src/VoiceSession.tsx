import { diveReplies } from "./diveSpeech.ts";
import {activeDive,diveFence,diveWindow,sendDiveGoal,useDiveSession} from "./DiveSession";
import React, { useEffect, useRef, useState, useSyncExternalStore } from "react";
import { CustomSelect } from "./CustomSelect";
import type { Message } from "./i18n.ts";
import { studioStore, StudioState, VoiceEngineView, VoiceView } from "./store";
import { int16ToBase64, localMicrophone, serenaPlayer } from "./voiceAudio";
import { ConversationState, TurnChannel, VoiceConversation, VoiceScope } from "./voiceConversation.ts";
import { readVoiceSpeed, VOICE_SPEEDS, type VoiceSpeed, writeVoiceSpeed } from "./voicePreferences.ts";
import { CapsuleLink } from "./capsuleLink.ts";
import { LEVEL_CELLS, SpeechSegmenter } from "./voiceSegmenter.ts";
import { Icon } from "./icons";
import { say } from "./say.ts";
import { Switch } from "./settingsKit";
import { usePrefs, useText } from "./usePrefs.ts";

const CONTINUOUS_KEY = "studio.voice.continuous";
const WINDOW_KEY = "studio.voice.window";

const FAULT_TEXT: Partial<Record<string, Message>> = {
  missing_local_voice_asset_no_cloud_fallback: "缺少本地语音模型或脚本。为保护隐私，不会改用云端。",
  serena_anchor_rejected: "Serena 声纹文件缺失或被改动，已拒绝启动。请恢复原文件。",
  voice_engine_spawn_failed: "语音进程没有启动成功。",
  voice_engine_unavailable: "本地语音环境不完整，进程无法启动。",
  voice_timeout_protocol: "语音进程没有及时响应。",
  voice_timeout_model_load: "语音模型加载超时。",
  voice_timeout_first_inference: "首次处理超时。",
  voice_timeout_steady_inference: "处理超时。",
  voice_timeout_tts_total: "这句话的合成时间过长，已停止。",
  voice_device_out_of_memory: "显卡内存不足。",
  voice_device_metal_error: "显卡出错。",
  voice_engine_crashed: "语音进程意外退出。",
  voice_engine_rejected_request: "语音模型无法处理这段内容。",
  voice_protocol_violation: "语音进程返回了无法识别的数据。",
  voice_request_cancelled: "已取消。",
  voice_replay_ring_busy: "正在处理的录音太多，请稍后再试。",
  estop_engaged: "当前无法使用语音。",
  audio_too_short: "录音太短。",
  audio_too_long: "录音太长，请分段说。",
  capture_not_retained: "这段录音已不在内存中，请重新说一遍。",
  capture_in_flight: "这段录音正在识别。",
  loop_paused: "这个话题已暂停。",
  loop_stopped: "这个话题已停止，需要手动恢复。",
  root_budget_exhausted: "这个任务的预算已用完。",
  turn_in_progress: "上一轮还没有结束。",
  scope_mismatch: "当前话题已变化。",
  "HTTP 409": "当前话题暂时不能接收。",
  "Failed to fetch": "连接不上本机服务。",
  "Load failed": "连接不上本机服务。"
};

export function voiceFaultText(code: string): string {
  const text = FAULT_TEXT[code];
  return text ? say(text) : code;
}

export function anchorSummary(anchor: VoiceView["anchor"]): string {
  if (!anchor) return "-";
  if (anchor.verified) return say("已核验（24 kHz）");
  return anchor.rejection === "missing" ? say("缺失") : say("与原版不一致，已拒绝使用");
}

function isLoading(engine: VoiceEngineView): boolean {
  return engine.phase === "starting" || engine.phase === "protocol_ready";
}

function engineSummary(voice: VoiceView): string {
  const { asr, tts } = voice.engines;
  if (voice.cpuFallback) {
    const seconds = Math.max(1, Math.ceil(voice.cpuFallback.estimateMs / 1000));
    return say("{reason}这句话已保留，正在改用 CPU 识别，约需 {seconds} 秒。", { reason: voiceFaultText(voice.cpuFallback.reason), seconds });
  }
  if (isLoading(asr)) return say("正在加载听写模型…");
  if (isLoading(tts)) return say("正在加载 Serena 语音…");
  if (voice.mode !== "continuous") return "";
  if (asr.phase === "failed") return say("听写不可用：{reason}", { reason: voiceFaultText(asr.reason ?? "") });
  if (tts.phase === "failed") return say("Serena 不可用：{reason}", { reason: voiceFaultText(tts.reason ?? "") });
  if (asr.phase !== "model_loaded" || tts.phase !== "model_loaded") return "";
  return asr.device === "cpu_fallback" ? say("语音已就绪（听写暂用 CPU，较慢）") : say("语音已就绪");
}

export interface VoiceHandlers {
  send: (text: string, scope: VoiceScope, channel: TurnChannel) => Promise<void>;
  keepAsDraft: (text: string) => void;
  interruptPlayback: () => void;
}

export const windowId = `win-${crypto.randomUUID()}`;
let handlers: VoiceHandlers | null = null;

function activeScope(): VoiceScope {
  const { activeWorkspaceId, activeThreadId } = studioStore.getSnapshot();
  return { workspaceId: activeWorkspaceId, threadId: activeThreadId };
}

// A late microphone claim must not reopen a session after End. Keep only
// owner changes ordered, leaving all transcription and playback independent.
let modeRequest = Promise.resolve();
function post<T>(path: string, body: unknown, signal?: AbortSignal): Promise<T> {
  const mode = path === "/api/voice/session";
  const request = () => studioStore.api<T>(path, {
    method: "POST", body: JSON.stringify(body), signal, keepalive: mode
  });
  if (!mode) return request();
  const result = modeRequest.then(request);
  modeRequest = result.then(() => undefined, () => undefined);
  return result;
}

function hasPendingApproval(): boolean {
  const { approvals, activeThreadId } = studioStore.getSnapshot();
  return approvals.some(
    (a) => a.status === "pending" && a.thread_id === activeThreadId && a.expires_at_ms > Date.now()
  );
}

const conversation = new VoiceConversation(
  {
    windowId,
    api: post,
    openMicrophone: (mic) => localMicrophone.open(mic),
    closeMicrophone: () => localMicrophone.close(),
    createSegmenter: (events, newId) => new SpeechSegmenter(events, newId),
    encodePcm: int16ToBase64,
    scope: activeScope,
    estopEngaged: () => studioStore.getSnapshot().estopEngaged,
    hasPendingApproval,
    interruptPlayback: () => handlers?.interruptPlayback(),
    holdPlayback: () => serenaPlayer.hold(),
    releasePlayback: () => serenaPlayer.release(),
    send: async (text, scope, channel) => handlers?.send(text, scope, channel),
    keepAsDraft: (text) => handlers?.keepAsDraft(text),
    onFinalSettled: () => studioStore.finishVoiceCapture(),
    faultText: voiceFaultText
  },
  localStorage.getItem(CONTINUOUS_KEY) !== "off"
);

function releaseVoiceSession(owner: string): void {
  void post("/api/voice/session", { mode: "off", window_id: owner }).catch(() => undefined);
}

export function onUserTalking(listener: (talking: boolean) => void): () => void {
  return onContinuousVoiceChange(() => {
    const { speaking, recognizing } = localVoice().getSnapshot();
    listener(speaking || recognizing > 0);
  });
}

export function isContinuousVoiceActive(): boolean {
  const { phase, continuous } = localVoice().getSnapshot();
  return phase !== "idle" && continuous;
}

export function onContinuousVoiceChange(listener: () => void): () => void {
  const chat = conversation.subscribe(listener);
  const desktop = diveVoice.subscribe(listener);
  return () => { chat(); desktop(); };
}

export function useVoiceConversation(state: StudioState, current: VoiceHandlers): void {
  handlers = current;
  const scopeKey = `${state.activeWorkspaceId}/${state.activeThreadId}`;
  const lastScope = useRef(scopeKey);

  useEffect(() => {
    const previous = sessionStorage.getItem(WINDOW_KEY);
    sessionStorage.setItem(WINDOW_KEY, windowId);
    if (previous && previous !== windowId) releaseVoiceSession(previous);
    const leave = () => {
      if (conversation.getSnapshot().phase !== "idle") conversation.cancel();
      if (diveVoice.getSnapshot().phase !== "idle") diveVoice.cancel();
    };
    window.addEventListener("pagehide", leave);
    const unsubscribe = serenaPlayer.onChange((active) => localVoice().setPlaybackActive(active));
    return () => {
      window.removeEventListener("pagehide", leave);
      unsubscribe();
    };
  }, []);

  useEffect(() => {
    if (lastScope.current === scopeKey) return;
    lastScope.current = scopeKey;
    conversation.scopeChanged();
  }, [scopeKey]);

  useEffect(() => {
    if (state.estopEngaged) conversation.emergencyStop();
  }, [state.estopEngaged]);

  useEffect(() => {
    conversation.sessionTaken(state.voice.mode, state.voice.windowId);
  }, [state.voice.mode, state.voice.windowId]);
}

// Exclusive capture owner. A HyperDive utterance cannot enter chat drafts or chat dispatch.
let diveCaptureEpoch=0;
const diveVoice = new VoiceConversation({
  windowId:diveWindow,api:post,
  openMicrophone:(mic)=>localMicrophone.open(mic),
  closeMicrophone:()=>localMicrophone.close(),
  createSegmenter:(events,id)=>new SpeechSegmenter(events,id),
  encodePcm:int16ToBase64,
  scope:()=>{
    const state=studioStore.getSnapshot();
    const workspaceId=state.activeWorkspaceId;
    return {workspaceId,threadId:activeDive(workspaceId),diveFence:diveFence(state),captureEpoch:diveCaptureEpoch};
  },
  estopEngaged:()=>{const v=studioStore.getSnapshot();return v.estopEngaged||v.hyperdiveHalted||!v.hyperdiveSession.running;},
  hasPendingApproval:()=>Boolean(studioStore.getSnapshot().pendingDesktopConfirmation),
  interruptPlayback:()=>{diveReplies.interrupt();handlers?.interruptPlayback();},
  holdPlayback:()=>serenaPlayer.hold(),
  releasePlayback:()=>serenaPlayer.release(),
  send:async(text,scope,channel)=>{
    const v=studioStore.getSnapshot();
    const stamp=scope as VoiceScope & {diveFence?:string;captureEpoch?:number};
    if(stamp.captureEpoch===diveCaptureEpoch && stamp.diveFence && stamp.diveFence===diveFence(v)) {
      sendDiveGoal(text,scope.workspaceId,scope.threadId,false,channel==="voice"?diveReplies.begin():undefined);
    }
  },
  keepAsDraft:()=>{}, onFinalSettled:()=>studioStore.finishVoiceCapture(),faultText:voiceFaultText
},true);

function localVoice(): VoiceConversation {
  return diveVoice.getSnapshot().phase !== "idle" ? diveVoice : conversation;
}

export function localVoiceWindow(): string {
  return localVoice() === diveVoice ? diveWindow : windowId;
}

function startVoice(target: VoiceConversation, continuous: boolean): Promise<void> {
  const previous = localVoice();
  if (previous !== target && previous.getSnapshot().phase !== "idle") previous.cancel();
  return target.start(continuous);
}

let diveListening = false;
diveVoice.subscribe(() => {
  const active = diveVoice.getSnapshot().phase !== "idle";
  if (diveListening && !active) {
    diveCaptureEpoch++;
    diveReplies.end();
  }
  diveListening = active;
});

const capsuleLink = new CapsuleLink({
  connect: () => studioStore.openSocket("/api/capsule/link", { role: "window" }),
  voice: {
    getSnapshot: diveVoice.getSnapshot,
    subscribe: diveVoice.subscribe,
    subscribeLevel: diveVoice.subscribeLevel,
    start: () => startVoice(diveVoice, true),
    stop: async () => diveVoice.cancel(),
    submitText: (text) => diveVoice.submitText(text)
  },
  describe: liveText,
  isWaiting: ()=>Boolean(studioStore.getSnapshot().pendingDesktopConfirmation),
  language: () => (document.documentElement.lang === "en" ? "en" : "zh")
});

export function useCapsuleLink({ hyperdiveSession, hyperdiveHalted, estopEngaged, activeWorkspaceId, pendingDesktopConfirmation,voice }: StudioState): void {
  const { running } = hyperdiveSession;
  const { lang } = usePrefs();

  useEffect(() => {
    if (!running) return;
    const open = () => capsuleLink.open();
    const close = () => capsuleLink.close();
    const focused = () => capsuleLink.focused();
    open();
    window.addEventListener("focus", focused);
    window.addEventListener("pagehide", close);
    window.addEventListener("pageshow", open);
    return () => {
      window.removeEventListener("focus", focused);
      window.removeEventListener("pagehide", close);
      window.removeEventListener("pageshow", open);
      close();
    };
  }, [running]);

  useEffect(() => capsuleLink.report(), [pendingDesktopConfirmation, activeWorkspaceId, lang]);
  const selectedDive=useDiveSession(activeWorkspaceId);
  useEffect(()=>{
    let stamp=diveFence(studioStore.getSnapshot());
    const changed=()=>{
      const next=diveFence(studioStore.getSnapshot());
      if(next===stamp) return;
      stamp=next;
      diveCaptureEpoch++;
      diveReplies.end();
      if (localVoice() === diveVoice) handlers?.interruptPlayback();
      diveVoice.scopeChanged();
    };
    const unsubscribe=studioStore.subscribe(changed);
    window.addEventListener("storage",changed);
    window.addEventListener("dive-profile-change",changed);
    return ()=>{
      unsubscribe();
      window.removeEventListener("storage",changed);
      window.removeEventListener("dive-profile-change",changed);
      diveCaptureEpoch++;
    };
  },[activeWorkspaceId,selectedDive]);
  useEffect(()=>{if(!running||hyperdiveHalted||estopEngaged)diveVoice.emergencyStop();},[running,hyperdiveHalted,estopEngaged]);
  useEffect(()=>{diveVoice.sessionTaken(voice.mode,voice.windowId);},[voice.mode,voice.windowId]);
}

function useConversation(): ConversationState {
  return useSyncExternalStore(onContinuousVoiceChange, () => localVoice().getSnapshot());
}

const BUTTON_TEXT: Record<"starting" | "finishing", Message> = {
  starting: "正在打开…",
  finishing: "正在识别…"
};

const prefersContinuous = () => localStorage.getItem(CONTINUOUS_KEY) !== "off";

// RATIONALE: the two buttons pick a way of talking for this once; the capsule and its shortcut keep following the setting.
conversation.subscribe(() => {
  const { phase, continuous } = conversation.getSnapshot();
  if (phase === "idle" && continuous !== prefersContinuous()) void conversation.setContinuous(prefersContinuous());
});

export function VoiceButtons({ disabled }: { disabled: boolean }): React.ReactElement {
  const { t } = useText();
  const { phase, continuous } = useConversation();
  const listening = phase === "listening";
  const changing = phase === "starting" || phase === "finishing";
  const button = (mode: "dictation" | "conversation") => {
    const mine = continuous === (mode === "conversation");
    const active = listening && mine;
    const name = mode === "conversation" ? t("连续语音对话") : t("听写，说完放进对话");
    const label = active ? t("结束语音") : changing && mine ? t(BUTTON_TEXT[phase as "starting" | "finishing"]) : name;
    return (
      <button
        type="button"
        className={mode === "conversation" ? "voice-btn" : "icon-btn"}
        data-voice={mode}
        data-active={active}
        aria-label={label}
        title={label}
        aria-pressed={active}
        disabled={!active && (disabled || changing || listening)}
        onClick={() => active ? localVoice().cancel() : void startVoice(conversation, mode === "conversation")}
      >
        <Icon name={active ? "stop" : mode === "conversation" ? "wave" : "mic"} />
      </button>
    );
  };
  return (
    <>
      {button("dictation")}
      {button("conversation")}
    </>
  );
}

function LevelMeter(): React.ReactElement {
  const { t } = useText();
  const [cells, setCells] = useState(0);
  const owner = localVoice();
  useEffect(() => owner.subscribeLevel(setCells), [owner]);
  return (
    <span className="voice-level" role="img" aria-label={t("麦克风音量")}>
      {Array.from({ length: LEVEL_CELLS }, (_, i) => (
        <i key={i} data-on={i < cells} />
      ))}
    </span>
  );
}

function liveText({ phase, speaking, recognizing }: ConversationState): string {
  if (phase === "starting") return say("正在打开麦克风…");
  if (phase === "finishing") return say("正在识别最后一句…");
  if (speaking) return say("正在听你说…");
  if (recognizing > 0) return say("正在识别刚才那句，可以继续说。");
  return say("正在听，直接说话即可。");
}

export function VoiceLive(): React.ReactElement | null {
  return null;
}

export function ContinuousVoiceToggle({ disabled }: { disabled: boolean }): React.ReactElement {
  const { t } = useText();
  const { continuous } = useSyncExternalStore(conversation.subscribe, conversation.getSnapshot);
  return (
    <Switch
      label={t("连续语音（说完自动发送，然后继续听）")}
      checked={continuous}
      onChange={(enabled) => {
        if (disabled) return;
        localStorage.setItem(CONTINUOUS_KEY, enabled ? "on" : "off");
        void conversation.setContinuous(enabled);
      }}
    />
  );
}

function formatVoiceTimer(seconds: number): string {
  const safe = Math.max(0, Math.floor(seconds));
  const mins = Math.floor(safe / 60);
  const secs = safe % 60;
  return `${mins}:${String(secs).padStart(2, "0")}`;
}

export function VoiceFloatingBar({
  voice,
  speakEnabled,
  onToggleSpeak,
  estopEngaged
}: {
  voice: VoiceView;
  speakEnabled: boolean;
  onToggleSpeak: () => void;
  onStopReading: (() => void) | null;
  estopEngaged: boolean;
}): React.ReactElement | null {
  const { t } = useText();
  const live = useConversation();
  const micMuted = useSyncExternalStore(localMicrophone.subscribe, () => localMicrophone.isMuted());
  const active = live.phase !== "idle";
  const owner = localVoice();
  const [elapsedSec, setElapsedSec] = useState(0);
  const [drawerOpen, setDrawerOpen] = useState(false);
  const [speed, setSpeed] = useState<VoiceSpeed>(() => readVoiceSpeed(localStorage));

  useEffect(() => {
    if (!active) {
      setElapsedSec(0);
      setDrawerOpen(false);
      return;
    }
    const started = Date.now();
    setElapsedSec(0);
    const id = window.setInterval(() => {
      setElapsedSec(Math.floor((Date.now() - started) / 1000));
    }, 1000);
    return () => window.clearInterval(id);
  }, [active, owner]);

  // Keep speed synced if adjusted from Settings -> General while active.
  useEffect(() => {
    if (!active) return;
    setSpeed(readVoiceSpeed(localStorage));
    const onStorage = (e: StorageEvent) => {
      if (e.key === "studio.voice.speed") setSpeed(readVoiceSpeed(localStorage));
    };
    window.addEventListener("storage", onStorage);
    return () => window.removeEventListener("storage", onStorage);
  }, [active]);

  // Antigravity voice shortcuts: ⌥M mute mic, ⌥⇧M mute speaker (only while voice bar is active).
  useEffect(() => {
    if (!active) return;
    const onKey = (e: KeyboardEvent) => {
      if (!e.altKey || e.metaKey || e.ctrlKey) return;
      if (e.code !== "KeyM") return;
      e.preventDefault();
      if (e.shiftKey) onToggleSpeak();
      else localMicrophone.setMuted(!localMicrophone.isMuted());
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [active, onToggleSpeak]);

  if (!active) return null;

  const summary = engineSummary(voice);
  const statusLine = micMuted ? t("麦克风已静音（会话保持中）") : live.preview || liveText(live);

  const endVoice = () => {
    if (owner !== localVoice()) return;
    owner.cancel();
  };

  return (
    <div className="voice-floating-wrap" data-testid="voice-floating-bar">
      {drawerOpen && (
        <div className="voice-floating-drawer" role="region" aria-label={t("实时语音转写")}>
          <div className="voice-floating-drawer-row">
            <LevelMeter />
            <span className="voice-live-state">{statusLine}</span>
          </div>
          {summary && <p className="note">{summary}</p>}
          {live.notice && (
            <p className={live.notice.isError ? "note note-danger" : "note"}>{live.notice.text}</p>
          )}
          {live.failedCapture && owner === conversation && (
            <button
              type="button"
              className="btn-mini"
              disabled={estopEngaged}
              onClick={() => void conversation.retryFailed()}
            >
              {t("重试这段录音")}
            </button>
          )}
        </div>
      )}
      <div className="voice-floating-bar" role="toolbar" aria-label={t("语音控制栏")}>
        <div className="voice-floating-lead">
          <span className="voice-wave-blue" data-speaking={live.speaking && !micMuted} aria-hidden="true">
            <i />
            <i />
            <i />
          </span>
          <span className="voice-floating-title">{t("语音")}</span>
          <span className="voice-timer" aria-label={t("语音通话时长")}>
            {formatVoiceTimer(elapsedSec)}
          </span>
        </div>

        <div className="voice-floating-controls">
          <button
            type="button"
            className="voice-icon-pill"
            data-muted={micMuted}
            data-tone="mic"
            aria-pressed={micMuted}
            aria-label={micMuted ? t("取消静音麦克风（⌥M）") : t("静音麦克风（⌥M）")}
            title={micMuted ? t("取消静音麦克风（⌥M）") : t("静音麦克风（⌥M）")}
            onClick={() => localMicrophone.setMuted(!micMuted)}
          >
            <Icon name={micMuted ? "micOff" : "mic"} size={14} />
          </button>

          <button
            type="button"
            className="voice-icon-pill"
            data-muted={!speakEnabled}
            data-tone="speaker"
            aria-pressed={!speakEnabled}
            aria-label={speakEnabled ? t("静音播报（⌥⇧M）") : t("开启播报（⌥⇧M）")}
            title={speakEnabled ? t("静音播报（⌥⇧M）") : t("开启播报（⌥⇧M）")}
            onClick={onToggleSpeak}
          >
            <Icon name={speakEnabled ? "volume" : "volumeOff"} size={14} />
          </button>

          <div className="voice-speed-select-wrap" title={t("播报语速")}>
            <CustomSelect
              id="voice-floating-speed"
              ariaLabel={t("播报语速")}
              value={String(speed)}
              menuWidth={96}
              lead={<Icon name="gauge" size={13} />}
              options={VOICE_SPEEDS.map((rate) => ({ value: String(rate), label: `${rate}x` }))}
              onChange={(val) => {
                const next = Number(val) as VoiceSpeed;
                setSpeed(next);
                serenaPlayer.setPlaybackRate(writeVoiceSpeed(localStorage, next));
              }}
            />
          </div>

          <button
            type="button"
            className="voice-icon-pill"
            aria-expanded={drawerOpen}
            aria-label={drawerOpen ? t("收起实时转写") : t("展开实时转写")}
            title={drawerOpen ? t("收起实时转写") : t("展开实时转写")}
            onClick={() => setDrawerOpen((v) => !v)}
          >
            <Icon name={drawerOpen ? "chevronDown" : "arrowUp"} size={13} />
          </button>

          <span className="voice-floating-sep" aria-hidden="true" />

          <button
            type="button"
            className="voice-end-pill"
            aria-label={t("结束语音")}
            title={t("结束语音")}
            onClick={endVoice}
          >
            <Icon name="close" size={13} />
            <span>{t("结束")}</span>
          </button>
        </div>
      </div>
    </div>
  );
}

export function VoiceSession({
  voice,
  estopEngaged
}: {
  voice: VoiceView;
  statusText?: string;
  speakEnabled?: boolean;
  onToggleSpeak?: () => void;
  onStopReading?: (() => void) | null;
  estopEngaged: boolean;
}): React.ReactElement | null {
  const { t } = useText();
  const { phase, notice, failedCapture } = useConversation();
  const active = phase !== "idle";
  // When floating voice bar is active, notices render inside its collapsible drawer;
  // when silent and error-free, render NOTHING (zero persistent bar, zero duplicate Serena strip).
  if (active || (!notice && !failedCapture)) return null;
  return (
    <div className="voice-bar" role="status">
      {notice && (
        <span className={`voice-notice ${notice.isError ? "voice-error" : ""}`}>
          <span>{notice.text}</span>
          <button
            type="button"
            className="voice-dismiss"
            aria-label={t("关闭提示")}
            onClick={() => conversation.dismissNotice()}
          >
            ×
          </button>
        </span>
      )}
      {failedCapture && (
        <button
          type="button"
          className="btn-mini"
          disabled={estopEngaged}
          onClick={() => void conversation.retryFailed()}
        >
          {t("重试这段录音")}
        </button>
      )}
    </div>
  );
}
