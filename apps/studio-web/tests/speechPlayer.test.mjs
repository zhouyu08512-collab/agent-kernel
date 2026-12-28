import assert from "node:assert/strict";
import { test } from "node:test";
import { SpeechPlayer } from "../src/speechPlayer.ts";

const RATE = 24000;

class FakeContext {
  currentTime = 0;
  state = "suspended";
  destination = {};
  sources = [];
  resume = async () => void (this.state = "running");
  suspend = async () => void (this.state = "suspended");
  createBuffer = (_channels, length, rate) => ({ duration: length / rate, copyToChannel: () => {} });
  createBufferSource() {
    const source = {
      connect: () => {},
      disconnect: () => {},
      start: (at) => {
        source.from = at;
        source.to = at + source.buffer.duration;
      },
      stop: () => (source.stopped = true)
    };
    this.sources.push(source);
    return source;
  }
  advance(seconds) {
    if (this.state !== "running") return;
    this.currentTime += seconds;
    for (const source of this.sources) {
      if (source.ended || source.stopped || source.to > this.currentTime) continue;
      source.ended = true;
      source.onended?.();
    }
  }
}

const sound = (seconds) => ({
  sample_rate: RATE,
  pcm_f32_b64: Buffer.from(new Float32Array(Math.round(seconds * RATE)).fill(0.1).buffer).toString("base64")
});

function setup() {
  const context = new FakeContext();
  const player = new SpeechPlayer(() => context);
  const changes = [];
  player.onChange((playing) => changes.push(playing));
  const near = (actual, expected) => assert.ok(Math.abs(actual - expected) < 1e-9, `${actual} != ${expected}`);
  return { context, player, changes, near };
}

test("speech starts 240 ms ahead and every chunk follows without a gap", () => {
  const { context, player, changes, near } = setup();
  player.play(1, sound(0.4), false);
  near(context.sources[0].from, 0.24);
  near(player.secondsAhead(), 0.64);
  context.advance(0.3);
  player.play(1, sound(0.65), true);
  player.play(2, sound(0.4), false);
  near(context.sources[1].from, context.sources[0].to);
  near(context.sources[2].from, context.sources[1].to);
  assert.equal(player.underruns, 0);
  context.advance(2);
  assert.equal(player.secondsAhead(), 0);
  assert.deepEqual(changes, [true, false]);
  assert.equal(context.state, "suspended");
});

test("falling behind is counted and buffers more, a fresh reply goes back to 240 ms", () => {
  const { context, player, near } = setup();
  const lateBy = (continuing) => {
    context.advance(5);
    const now = context.currentTime;
    player.play(1, sound(0.4), continuing);
    return context.sources.at(-1).from - now;
  };
  near(lateBy(false), 0.24);
  near(lateBy(true), 0.48);
  near(lateBy(true), 0.96);
  near(lateBy(true), 0.96);
  assert.equal(player.underruns, 3);
  near(lateBy(false), 0.24);
  assert.equal(player.underruns, 3);
});

test("holding pauses mid-word and continues where it stopped; stopping forgets everything", () => {
  const { context, player, near } = setup();
  player.hold();
  assert.equal(context.sources.length, 0);
  player.play(1, sound(1), false);
  context.advance(0.5);
  player.hold();
  assert.equal(context.state, "suspended");
  player.play(1, sound(1), true);
  assert.equal(context.state, "suspended");
  assert.ok(player.isPlaying());
  player.release();
  assert.equal(context.state, "running");
  assert.equal(player.underruns, 0);

  player.hold();
  player.stop();
  assert.ok(context.sources.every((s) => s.stopped) && !player.isPlaying());
  assert.equal(context.state, "suspended");
  player.play(2, sound(1), false);
  assert.equal(context.state, "running");
  near(context.sources.at(-1).from, context.currentTime + 0.24);
});

test("dropping a sentence keeps the ones before it", () => {
  const { context, player, near } = setup();
  player.play(1, sound(1), false);
  player.play(2, sound(1), true);
  player.play(2, sound(1), true);
  player.drop(2);
  assert.deepEqual(context.sources.map((s) => Boolean(s.stopped)), [false, true, true]);
  player.play(2, sound(1), true);
  near(context.sources.at(-1).from, context.sources[0].to);
  assert.equal(player.underruns, 0);
});

test("unlocking opens the output once and lets it rest", async () => {
  const { context, player } = setup();
  let opened = 0;
  const locked = new SpeechPlayer(() => (opened++, context));
  locked.unlock();
  locked.unlock();
  await Promise.resolve();
  await Promise.resolve();
  assert.equal(opened, 1);
  assert.equal(context.state, "suspended");
  player.play(1, { sample_rate: RATE, pcm_f32_b64: "" }, false);
  assert.ok(!player.isPlaying());
});

test("GainNode volume updates live and playbackRate scales gapless chunk scheduling", () => {
  const gainNode = {
    gain: { value: 1 },
    connectedTo: null,
    connect(dest) {
      this.connectedTo = dest;
    }
  };
  const context = new FakeContext();
  context.createGain = () => gainNode;
  const origCreateSource = context.createBufferSource.bind(context);
  context.createBufferSource = () => {
    const src = origCreateSource();
    src.playbackRate = { value: 1 };
    src.connectedTo = null;
    src.connect = (node) => {
      src.connectedTo = node;
    };
    const origStart = src.start;
    src.start = (at) => {
      origStart(at);
      src.to = at + src.buffer.duration / src.playbackRate.value;
    };
    return src;
  };

  const player = new SpeechPlayer(() => context, { volume: 0.65, playbackRate: 1.3 });
  assert.equal(player.getVolume(), 0.65);
  assert.equal(player.getPlaybackRate(), 1.3);

  player.play(1, sound(1.3), false);
  assert.equal(gainNode.connectedTo, context.destination);
  assert.equal(gainNode.gain.value, 0.65);
  assert.equal(context.sources[0].connectedTo, gainNode);
  assert.equal(context.sources[0].playbackRate.value, 1.3);
  // 1.3s audio at 1.3x plays in 1.0s, so next chunk starts at 0.24 + 1.0 = 1.24s without gap.
  player.play(1, sound(0.65), true);
  assert.ok(Math.abs(context.sources[1].from - 1.24) < 1e-9, `${context.sources[1].from}`);

  // Live volume adjustment updates GainNode immediately and clamps out-of-range values.
  player.setVolume(0.25);
  assert.equal(gainNode.gain.value, 0.25);
  player.setVolume(5);
  assert.equal(gainNode.gain.value, 1);
  player.setVolume(-2);
  assert.equal(gainNode.gain.value, 0);

  // PlaybackRate clamps cleanly.
  player.setPlaybackRate(0.9);
  assert.equal(player.getPlaybackRate(), 0.9);
  player.setPlaybackRate(10);
  assert.equal(player.getPlaybackRate(), 2);
});
