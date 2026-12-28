import assert from "node:assert/strict";
import { test } from "node:test";
import { Resampler, SAMPLE_RATE, SpeechSegmenter } from "../src/voiceSegmenter.ts";

let seed = 1;
const random = () => ((seed = (seed * 48271) % 2147483647) / 2147483647) * 2 - 1;
const amplitude = (db) => 10 ** (db / 20) * Math.sqrt(3);
const noise = (ms, db) => Float32Array.from({ length: (ms * SAMPLE_RATE) / 1000 }, () => random() * amplitude(db));
const speech = (ms, db = -25) =>
  noise(ms, db).map((v, i) => v * (0.15 + 0.85 * Math.abs(Math.sin((i / SAMPLE_RATE) * Math.PI * 4))));
const tone = (hz, rate, seconds) =>
  Float32Array.from({ length: rate * seconds }, (_, i) => Math.sin((2 * Math.PI * hz * i) / rate) * 0.5);
const rms = (x) => Math.sqrt(x.reduce((sum, v) => sum + v * v, 0) / x.length);

function listen() {
  const log = [];
  const sealed = [];
  let next = 0;
  const segmenter = new SpeechSegmenter(
    {
      onSpeechSuspected: () => log.push("suspected"),
      onSuspicionCleared: () => log.push("cleared"),
      onSpeechStart: (id) => log.push(`start ${id}`),
      onSpeechGrew: () => {},
      onSealed: (segment) => {
        log.push(`sealed ${segment.captureId}`);
        sealed.push(segment);
      },
      onDiscarded: (id) => log.push(`discarded ${id}`),
      onLevel: (cells) => assert.ok(cells >= 0 && cells <= 6)
    },
    () => `c${++next}`
  );
  return { segmenter, log, sealed, hear: (...parts) => parts.forEach((part) => segmenter.push(part)) };
}

const ms = (pcm) => (pcm.length / SAMPLE_RATE) * 1000;

test("a pause seals the sentence, keeps its first sound and moves on to a new capture", () => {
  const { log, sealed, hear } = listen();
  hear(noise(3000, -62), speech(1500), noise(1200, -62), speech(800), noise(1200, -62));
  assert.deepEqual(log, ["start c1", "sealed c1", "start c2", "sealed c2"]);
  const lead = sealed[0].pcm.findIndex((v) => Math.abs(v) > 1000);
  assert.ok(lead > 0.85 * SAMPLE_RATE && lead < 1.25 * SAMPLE_RATE, `lead-in ${lead}`);
  assert.ok(ms(sealed[0].pcm) > 2600 && ms(sealed[0].pcm) < 3100, `length ${ms(sealed[0].pcm)}`);
});

test("a short breath does not split a sentence", () => {
  const { log, hear } = listen();
  hear(noise(1000, -62), speech(700), noise(700, -62), speech(700), noise(1100, -62));
  assert.deepEqual(log, ["start c1", "sealed c1"]);
});

test("clicks, silence and steady noise never become sentences", () => {
  for (const sound of [
    [noise(5000, -65)],
    [noise(1000, -62), noise(40, -12), noise(2000, -62)],
    [noise(1000, -62), noise(12000, -35), noise(1000, -62)]
  ]) {
    const { sealed, hear } = listen();
    hear(...sound);
    assert.equal(sealed.length, 0);
  }
});

test("speech still ends when a fan starts during it", () => {
  const { sealed, hear } = listen();
  hear(noise(1000, -62), speech(1500, -18), noise(2500, -38));
  assert.equal(sealed.length, 1);
});

test("Serena in the room needs a louder and longer voice and marks the overlap", () => {
  const quiet = listen();
  quiet.segmenter.setPlaybackActive(true);
  quiet.hear(noise(1000, -62), speech(160, -25), noise(1500, -62));
  assert.equal(quiet.sealed.length, 0);

  const loud = listen();
  loud.segmenter.setPlaybackActive(true);
  loud.hear(noise(1000, -62), speech(1200, -18), noise(1200, -62));
  assert.equal(loud.sealed[0].duringPlayback, true);
  loud.segmenter.setPlaybackActive(false);
  loud.hear(noise(1000, -62), speech(1200), noise(1200, -62));
  assert.equal(loud.sealed[1].duringPlayback, false);
});

test("a voice over Serena is suspected within 100 ms and confirmed within 300 ms", () => {
  const { segmenter, log, hear } = listen();
  segmenter.setPlaybackActive(true);
  hear(noise(1000, -62), noise(100, -18));
  assert.deepEqual(log, ["suspected"]);
  hear(noise(200, -18));
  assert.deepEqual(log, ["suspected", "start c1"]);
});

test("a false alarm resumes Serena, and after two she is no longer paused", () => {
  const { segmenter, log, hear } = listen();
  segmenter.setPlaybackActive(true);
  const bump = () => hear(noise(100, -18), noise(1000, -62));
  hear(noise(1000, -62));
  bump();
  bump();
  bump();
  assert.deepEqual(log, ["suspected", "cleared", "suspected", "cleared"]);
  segmenter.setPlaybackActive(false);
  hear(noise(1000, -62));
  segmenter.setPlaybackActive(true);
  hear(noise(100, -18));
  segmenter.discard();
  assert.deepEqual(log.slice(4), ["suspected", "cleared"]);
  hear(noise(1000, -62), noise(100, -18));
  segmenter.finishNow();
  assert.deepEqual(log.slice(6), ["suspected", "cleared"]);
});

test("without Serena nothing is suspected first", () => {
  const { log, hear } = listen();
  hear(noise(1000, -62), noise(60, -18), noise(1000, -62), speech(900), noise(1200, -62));
  assert.deepEqual(log, ["start c1", "sealed c1"]);
});

test("ending early sends what was said, discarding drops it", () => {
  const ended = listen();
  ended.hear(noise(1000, -62), speech(900));
  ended.segmenter.finishNow();
  assert.equal(ended.sealed.length, 1);
  const dropped = listen();
  dropped.hear(noise(1000, -62), speech(900));
  dropped.segmenter.discard();
  dropped.hear(noise(3000, -62));
  assert.equal(dropped.sealed.length, 0);
});

test("a very long monologue is cut at one minute without losing audio", () => {
  const { sealed, hear } = listen();
  hear(noise(1000, -62), speech(70000), noise(1200, -62));
  assert.equal(sealed.length, 2);
  assert.ok(Math.abs(ms(sealed[0].pcm) + ms(sealed[1].pcm) - 71300) < 300);
});

test("resampling keeps the voice band, rejects aliases and works in chunks", () => {
  for (const rate of [48000, 44100, 24000]) {
    const convert = (signal) => {
      const resampler = new Resampler(rate);
      const out = [];
      for (let i = 0; i < signal.length; i += 1024) out.push(...resampler.push(signal.subarray(i, i + 1024)));
      return Float32Array.from(out);
    };
    const voice = convert(tone(1000, rate, 1));
    assert.ok(Math.abs(voice.length - SAMPLE_RATE) < 60, `${rate}: ${voice.length}`);
    assert.ok(Math.abs(rms(voice.subarray(500)) - 0.3535) < 0.01, `${rate}: ${rms(voice)}`);
    assert.ok(rms(convert(tone(11000, rate, 1)).subarray(500)) < 0.005, `${rate} alias`);
  }
  const passthrough = Float32Array.of(0.1, 0.2);
  assert.equal(new Resampler(SAMPLE_RATE).push(passthrough), passthrough);
});
