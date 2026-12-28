import { useEffect, useRef, useState, useSyncExternalStore } from "react";
import { diveReplies } from "./diveSpeech.ts";
import { diveWindow } from "./DiveSession";
import { ReadingEvent, SerenaSpeaker } from "./serenaSpeaker.ts";
import { studioStore, StudioState } from "./store";
import { serenaPlayer } from "./voiceAudio";
import type { TurnChannel } from "./voiceConversation.ts";
import { resolveAutoSpeak } from "./voicePreferences.ts";
import {
  isContinuousVoiceActive,
  localVoiceWindow,
  onContinuousVoiceChange,
  onUserTalking,
  voiceFaultText,
  windowId
} from "./VoiceSession";

const AUTO_SPEAK_KEY = "studio.voice.autoSpeak";
const FOCUSED_WINDOW_HEAD_START_MS = 300;

export interface SerenaPlayback {
  autoSpeak: boolean;
  setAutoSpeak: (enabled: boolean) => void;
  effectiveAutoSpeak: boolean;
  voiceMuted: boolean;
  toggleVoiceSpeak: () => void;
  shouldSpeakForChannel: (channel: TurnChannel) => boolean;
  speaking: boolean;
  statusText: string;
  interrupt: () => void;
}

const speaker = new SerenaSpeaker({
  windowId,
  read: (request, signal, onEvent) =>
    studioStore.postForLines("/api/voice/tts", request, signal, (line) => onEvent(line as ReadingEvent)),
  cancel: (requestId) => {
    const body = JSON.stringify({ request_id: requestId });
    void studioStore.api("/api/voice/barge-in", { method: "POST", body }).catch(() => undefined);
  },
  yieldToFocusedWindow: async () => {
    if (!document.hasFocus()) await new Promise((resolve) => setTimeout(resolve, FOCUSED_WINDOW_HEAD_START_MS));
  },
  player: serenaPlayer,
  faultText: voiceFaultText
});

function canPlaySound(): boolean {
  return navigator.userActivation?.hasBeenActive ?? true;
}

export function useSerenaPlayback(state: StudioState): SerenaPlayback {
  const [autoSpeak, storeAutoSpeak] = useState(() => localStorage.getItem(AUTO_SPEAK_KEY) === "on");
  const [voiceMuted, setVoiceMuted] = useState(false);
  const voiceContinuousActive = useSyncExternalStore(onContinuousVoiceChange, isContinuousVoiceActive);
  const wasContinuousRef = useRef(voiceContinuousActive);
  const { speaking, statusText } = useSyncExternalStore(speaker.subscribe, speaker.getSnapshot);
  const scopeKey = `${state.activeWorkspaceId}/${state.activeThreadId}`;
  const lastScope = useRef(scopeKey);

  // RATIONALE: entering a fresh continuous voice session always defaults to speaking replies unless the user clicks Mute in the voice bar.
  useEffect(() => {
    const wasContinuous = wasContinuousRef.current;
    wasContinuousRef.current = voiceContinuousActive;
    if (!wasContinuous && voiceContinuousActive) {
      setVoiceMuted(false);
      serenaPlayer.unlock();
    }
  }, [voiceContinuousActive]);

  const effectiveAutoSpeak = resolveAutoSpeak({
    voiceContinuousActive,
    textAutoSpeak: autoSpeak,
    voiceMuted
  });

  useEffect(() => {
    const bindWindow = () => speaker.setWindow(localVoiceWindow());
    bindWindow();
    const stopListening = [
      onContinuousVoiceChange(bindWindow),
      studioStore.onReply((event) => {
        if (localVoiceWindow() !== windowId) return;
        if (event.kind !== "sentence" || canPlaySound()) speaker.handle(event);
      }),
      diveReplies.subscribe((text) => {
        const state = studioStore.getSnapshot();
        if (localVoiceWindow() !== diveWindow || !state.hyperdiveSession.running ||
            state.estopEngaged || state.hyperdiveHalted) return;
        speaker.handle({ kind: "user_message" });
        speaker.handle({ kind: "sentence", text, messageId: "hd-reply-" + crypto.randomUUID() });
      }),
      serenaPlayer.onChange(() => speaker.refresh()),
      onUserTalking((talking) => speaker.setUserTalking(talking))
    ];
    return () => stopListening.forEach((stop) => stop());
  }, []);

  useEffect(() => {
    speaker.setEnabled(effectiveAutoSpeak);
    if (!effectiveAutoSpeak) return;
    const unlock = () => serenaPlayer.unlock();
    window.addEventListener("pointerdown", unlock);
    window.addEventListener("keydown", unlock);
    return () => {
      window.removeEventListener("pointerdown", unlock);
      window.removeEventListener("keydown", unlock);
    };
  }, [effectiveAutoSpeak]);

  useEffect(() => {
    if (lastScope.current === scopeKey) return;
    lastScope.current = scopeKey;
    if (localVoiceWindow() === windowId) speaker.reset();
  }, [scopeKey]);

  useEffect(() => {
    if (state.estopEngaged) speaker.interrupt();
  }, [state.estopEngaged]);

  const setAutoSpeak = (enabled: boolean) => {
    localStorage.setItem(AUTO_SPEAK_KEY, enabled ? "on" : "off");
    storeAutoSpeak(enabled);
    if (enabled) serenaPlayer.unlock();
    else if (!voiceContinuousActive) speaker.interrupt();
  };

  const toggleVoiceSpeak = () => {
    if (voiceContinuousActive) {
      const nextMuted = !voiceMuted;
      setVoiceMuted(nextMuted);
      if (nextMuted) {
        diveReplies.interrupt();
        speaker.interrupt();
      }
      else serenaPlayer.unlock();
      return;
    }
    setAutoSpeak(!autoSpeak);
  };

  const shouldSpeakForChannel = (channel: TurnChannel): boolean =>
    resolveAutoSpeak({
      channel,
      voiceContinuousActive,
      textAutoSpeak: autoSpeak,
      voiceMuted
    });

  return {
    autoSpeak,
    setAutoSpeak,
    effectiveAutoSpeak,
    voiceMuted,
    toggleVoiceSpeak,
    shouldSpeakForChannel,
    speaking,
    statusText,
    interrupt: () => {
      diveReplies.interrupt();
      speaker.interrupt();
    }
  };
}
