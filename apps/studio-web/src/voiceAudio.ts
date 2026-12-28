import captureWorkletUrl from "./captureWorklet.js?url&no-inline";
import { SpeechPlayer } from "./speechPlayer.ts";
import type { MicrophoneHandlers } from "./voiceConversation.ts";
import {
  readMicDeviceId,
  readVoiceSpeed,
  readVoiceVolume,
  writeMicDeviceId
} from "./voicePreferences.ts";
import { Resampler } from "./voiceSegmenter.ts";
import { say } from "./say.ts";

export function int16ToBase64(samples: Int16Array): string {
  const bytes = new Uint8Array(samples.buffer, samples.byteOffset, samples.byteLength);
  let binary = "";
  for (let i = 0; i < bytes.length; i += 0x8000) {
    const slice = bytes.subarray(i, Math.min(i + 0x8000, bytes.length));
    binary += String.fromCharCode(...slice);
  }
  return btoa(binary);
}

export interface AudioInputDevice {
  deviceId: string;
  label: string;
}

export async function listAudioInputDevices(): Promise<AudioInputDevice[]> {
  if (!navigator.mediaDevices?.enumerateDevices) return [];
  try {
    const devices = await navigator.mediaDevices.enumerateDevices();
    let unnamed = 0;
    return devices
      .filter((d) => d.kind === "audioinput")
      .map((d) => ({
        deviceId: d.deviceId,
        label: d.label.trim() || say("麦克风 {index}", { index: ++unnamed })
      }));
  } catch {
    return [];
  }
}

interface OpenMicrophone {
  stream: MediaStream;
  context: AudioContext;
}

export class LocalMicrophone {
  private microphone: OpenMicrophone | null = null;
  private activeHandlers: MicrophoneHandlers | null = null;
  private openAttempt = 0;
  private deviceId = readMicDeviceId(typeof localStorage !== "undefined" ? localStorage : null);
  private muted = false;
  private readonly listeners = new Set<() => void>();

  subscribe = (listener: () => void): (() => void) => {
    this.listeners.add(listener);
    return () => this.listeners.delete(listener);
  };

  isMuted(): boolean {
    return this.muted;
  }

  getDeviceId(): string {
    return this.deviceId;
  }

  setMuted(muted: boolean): void {
    if (this.muted === muted) return;
    this.muted = muted;
    if (this.microphone) {
      for (const track of this.microphone.stream.getAudioTracks()) {
        track.enabled = !muted;
      }
    }
    this.notify();
  }

  async setDeviceId(deviceId: string): Promise<void> {
    const next = writeMicDeviceId(typeof localStorage !== "undefined" ? localStorage : null, deviceId);
    if (next === this.deviceId) return;
    this.deviceId = next;
    this.notify();
    if (this.microphone && this.activeHandlers) {
      await this.open(this.activeHandlers);
    }
  }

  async open(handlers: MicrophoneHandlers): Promise<void> {
    if (!navigator.mediaDevices?.getUserMedia) {
      throw new Error(say("当前窗口不支持录音"));
    }
    this.close();
    this.activeHandlers = handlers;
    const attempt = this.openAttempt;
    const audioConstraints: MediaTrackConstraints = {
      echoCancellation: true,
      noiseSuppression: true,
      autoGainControl: true,
      ...(this.deviceId ? { deviceId: { ideal: this.deviceId } } : {})
    };
    const stream = await navigator.mediaDevices.getUserMedia({ audio: audioConstraints });
    if (attempt !== this.openAttempt) {
      for (const track of stream.getTracks()) track.stop();
      return;
    }
    for (const track of stream.getAudioTracks()) {
      track.enabled = !this.muted;
    }
    let context: AudioContext;
    try {
      context = new AudioContext();
    } catch (err) {
      for (const track of stream.getTracks()) track.stop();
      throw err;
    }
    const opened: OpenMicrophone = { stream, context };
    // End must release live tracks even while the audio worklet is still loading.
    this.microphone = opened;
    try {
      await context.audioWorklet.addModule(captureWorkletUrl);
      if (this.microphone !== opened) return;
      await context.resume();
      if (this.microphone !== opened) return;
    } catch (err) {
      if (this.microphone === opened) this.close();
      throw err;
    }
    const resampler = new Resampler(context.sampleRate);
    const capture = new AudioWorkletNode(context, "studio-capture");
    capture.port.onmessage = (ev: MessageEvent<Float32Array>) => {
      if (this.microphone !== opened) return;
      const samples = resampler.push(ev.data);
      if (this.muted) {
        if (samples.length > 0) handlers.onSamples(new Float32Array(samples.length));
        return;
      }
      handlers.onSamples(samples);
    };
    const muted = new GainNode(context, { gain: 0 });
    context.createMediaStreamSource(stream).connect(capture).connect(muted).connect(context.destination);
    stream.getAudioTracks()[0]?.addEventListener("ended", () => {
      if (this.microphone === opened) handlers.onLost();
    });
  }

  close(): void {
    this.openAttempt++;
    this.activeHandlers = null;
    if (this.microphone) releaseMicrophone(this.microphone);
    this.microphone = null;
  }

  private notify(): void {
    for (const listener of this.listeners) listener();
  }
}

function releaseMicrophone({ stream, context }: OpenMicrophone): void {
  for (const track of stream.getTracks()) track.stop();
  void context.close();
}

const storage = typeof localStorage !== "undefined" ? localStorage : null;
export const localMicrophone = new LocalMicrophone();
export const serenaPlayer = new SpeechPlayer(() => new AudioContext(), {
  volume: readVoiceVolume(storage),
  playbackRate: readVoiceSpeed(storage)
});
