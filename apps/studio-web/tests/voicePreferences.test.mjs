import assert from "node:assert/strict";
import { test } from "node:test";
import {
  clampVoiceVolume,
  normalizeVoiceSpeed,
  readMicDeviceId,
  readVoiceSpeed,
  readVoiceVolume,
  resolveAutoSpeak,
  VOICE_SPEEDS,
  writeMicDeviceId,
  writeVoiceSpeed,
  writeVoiceVolume
} from "../src/voicePreferences.ts";

function fakeStorage() {
  const map = new Map();
  return {
    getItem: (key) => (map.has(key) ? map.get(key) : null),
    setItem: (key, value) => void map.set(key, String(value))
  };
}

test("continuous voice mode and voice channel default to auto_speak=true unless explicitly muted", () => {
  // Continuous voice active with text auto-speak off still speaks by default.
  assert.equal(
    resolveAutoSpeak({
      channel: "voice",
      voiceContinuousActive: true,
      textAutoSpeak: false,
      voiceMuted: false
    }),
    true
  );
  // Voice channel turn speaks even if local continuous state already transitioned.
  assert.equal(
    resolveAutoSpeak({
      channel: "voice",
      voiceContinuousActive: false,
      textAutoSpeak: false,
      voiceMuted: false
    }),
    true
  );
  // Explicit Mute in the voice bar silences voice replies.
  assert.equal(
    resolveAutoSpeak({
      channel: "voice",
      voiceContinuousActive: true,
      textAutoSpeak: true,
      voiceMuted: true
    }),
    false
  );
  // Plain text mode respects textAutoSpeak toggle.
  assert.equal(
    resolveAutoSpeak({
      channel: "text",
      voiceContinuousActive: false,
      textAutoSpeak: false,
      voiceMuted: false
    }),
    false
  );
  assert.equal(
    resolveAutoSpeak({
      channel: "text",
      voiceContinuousActive: false,
      textAutoSpeak: true,
      voiceMuted: true
    }),
    true
  );
});

test("voice volume, speed, and microphone device ID persist and clamp safely", () => {
  const storage = fakeStorage();
  assert.equal(readVoiceVolume(storage), 1);
  assert.equal(readVoiceSpeed(storage), 1.0);
  assert.equal(readMicDeviceId(storage), "");
  assert.deepEqual([...VOICE_SPEEDS], [0.9, 1.0, 1.15, 1.3]);

  assert.equal(writeVoiceVolume(storage, 0.75), 0.75);
  assert.equal(readVoiceVolume(storage), 0.75);
  assert.equal(clampVoiceVolume(2.5), 1);
  assert.equal(clampVoiceVolume(-1), 0);
  assert.equal(clampVoiceVolume(Number.NaN), 1);

  assert.equal(writeVoiceSpeed(storage, 1.15), 1.15);
  assert.equal(readVoiceSpeed(storage), 1.15);
  assert.equal(normalizeVoiceSpeed(1.28), 1.3);
  assert.equal(normalizeVoiceSpeed(0.5), 0.9);
  assert.equal(normalizeVoiceSpeed(Number.NaN), 1.0);

  assert.equal(writeMicDeviceId(storage, "  usb-mic-1  "), "usb-mic-1");
  assert.equal(readMicDeviceId(storage), "usb-mic-1");
});
