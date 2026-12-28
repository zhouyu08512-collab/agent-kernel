import type { TurnChannel } from "./voiceConversation.ts";

export const VOICE_SPEEDS = [0.9, 1.0, 1.15, 1.3] as const;
export type VoiceSpeed = (typeof VOICE_SPEEDS)[number];

export const VOICE_VOLUME_KEY = "studio.voice.volume";
export const VOICE_SPEED_KEY = "studio.voice.speed";
export const VOICE_MIC_DEVICE_KEY = "studio.voice.micDeviceId";

export interface StorageLike {
  getItem(key: string): string | null;
  setItem(key: string, value: string): void;
}

export function clampVoiceVolume(value: number): number {
  if (!Number.isFinite(value)) return 1;
  return Math.max(0, Math.min(1, value));
}

export function normalizeVoiceSpeed(value: number): VoiceSpeed {
  if (!Number.isFinite(value)) return 1.0;
  let best: VoiceSpeed = 1.0;
  let bestDiff = Infinity;
  for (const speed of VOICE_SPEEDS) {
    const diff = Math.abs(speed - value);
    if (diff < bestDiff) {
      bestDiff = diff;
      best = speed;
    }
  }
  return best;
}

export function readVoiceVolume(storage?: StorageLike | null): number {
  if (!storage) return 1;
  const raw = storage.getItem(VOICE_VOLUME_KEY);
  if (raw === null || raw.trim() === "") return 1;
  return clampVoiceVolume(Number(raw));
}

export function writeVoiceVolume(storage: StorageLike | null | undefined, volume: number): number {
  const clamped = clampVoiceVolume(volume);
  storage?.setItem(VOICE_VOLUME_KEY, clamped.toFixed(2));
  return clamped;
}

export function readVoiceSpeed(storage?: StorageLike | null): VoiceSpeed {
  if (!storage) return 1.0;
  const raw = storage.getItem(VOICE_SPEED_KEY);
  if (raw === null || raw.trim() === "") return 1.0;
  return normalizeVoiceSpeed(Number(raw));
}

export function writeVoiceSpeed(storage: StorageLike | null | undefined, speed: number): VoiceSpeed {
  const normalized = normalizeVoiceSpeed(speed);
  storage?.setItem(VOICE_SPEED_KEY, String(normalized));
  return normalized;
}

export function readMicDeviceId(storage?: StorageLike | null): string {
  return storage?.getItem(VOICE_MIC_DEVICE_KEY)?.trim() ?? "";
}

export function writeMicDeviceId(storage: StorageLike | null | undefined, deviceId: string): string {
  const clean = deviceId.trim();
  storage?.setItem(VOICE_MIC_DEVICE_KEY, clean);
  return clean;
}

/**
 * Resolves whether replies should be spoken aloud.
 * In continuous voice mode or for any turn sent over `channel === "voice"`,
 * speaking defaults to `true` unless the user explicitly clicked Mute in the voice bar.
 */
export function resolveAutoSpeak(params: {
  channel?: TurnChannel;
  voiceContinuousActive: boolean;
  textAutoSpeak: boolean;
  voiceMuted: boolean;
}): boolean {
  if (params.channel === "voice" || params.voiceContinuousActive) {
    return !params.voiceMuted;
  }
  return params.textAutoSpeak;
}
