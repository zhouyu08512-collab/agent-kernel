import assert from "node:assert/strict";
import { test } from "node:test";
import { SerenaSpeaker } from "../src/serenaSpeaker.ts";

const settle = async () => {
  for (let i = 0; i < 30; i++) await Promise.resolve();
};
const chunk = { type: "chunk", sample_rate: 24000, pcm_f32_b64: "" };

function setup({ enabled = true, yieldToFocusedWindow = async () => {} } = {}) {
  const world = { requests: [], cancelled: [], played: [], dropped: [], stops: 0, playing: false, ahead: 0 };
  const speaker = new SerenaSpeaker({
    windowId: "w1",
    read: (request, signal, emit) =>
      new Promise((resolve, reject) => {
        const finish = (event) => {
          emit(event);
          resolve();
        };
        world.requests.push({ ...request, signal, emit, reject, done: () => finish({ type: "done" }), finish });
      }),
    cancel: (requestId) => world.cancelled.push(requestId),
    yieldToFocusedWindow,
    player: {
      play: (sentence, _chunk, continuing) => {
        world.playing = true;
        world.played.push([sentence, continuing]);
      },
      drop: (sentence) => world.dropped.push(sentence),
      stop: () => {
        world.stops++;
        world.playing = false;
      },
      isPlaying: () => world.playing,
      secondsAhead: () => world.ahead
    },
    faultText: (code) => `<${code}>`
  });
  speaker.setEnabled(enabled);
  const say = async (messageId, ...texts) => {
    for (const text of texts) speaker.handle({ kind: "sentence", messageId, text });
    await settle();
  };
  const last = () => world.requests.at(-1);
  const finishLast = async (event = { type: "done" }) => {
    last().finish(event);
    await settle();
  };
  return { speaker, world, say, last, finishLast, texts: () => world.requests.map((r) => r.text) };
}

test("every sentence is read once, in order, one request at a time", async () => {
  const { speaker, world, say, last, finishLast, texts } = setup();
  await say("m1", "一", "二");
  assert.deepEqual(texts(), ["一"]);
  assert.equal(speaker.getSnapshot().statusText, "Serena 正在准备…");
  last().emit(chunk);
  last().emit(chunk);
  speaker.refresh();
  assert.deepEqual(speaker.getSnapshot(), { speaking: true, statusText: "Serena 正在朗读" });
  await finishLast();
  last().emit(chunk);
  await say("m2", "三");
  await finishLast();
  last().emit(chunk);
  await finishLast();
  await say("m2", "四");
  last().emit(chunk);
  assert.deepEqual(texts(), ["一", "二", "三", "四"]);
  assert.deepEqual(world.requests.map((r) => r.message_id), ["m1", "m1", "m2", "m2"]);
  assert.deepEqual(world.played, [[1, false], [1, true], [2, true], [3, true], [4, false]]);
  assert.ok(world.requests.every((r) => r.window_id === "w1" && r.stream && r.synthesize_audio));
  await finishLast();
  world.playing = false;
  speaker.refresh();
  assert.deepEqual(speaker.getSnapshot(), { speaking: false, statusText: "" });
});

test("short first chunks are requested whenever little audio is in hand", async () => {
  const { world, say, finishLast } = setup();
  await say("m1", "一", "二", "三");
  world.ahead = 0.9;
  await finishLast();
  world.ahead = 1.4;
  await finishLast();
  assert.deepEqual(world.requests.map((r) => r.opening), [true, true, false]);
});

test("interrupting silences the rest of this turn, late audio included, until the user speaks again", async () => {
  const { speaker, world, say, last, texts } = setup();
  await say("m1", "一", "二");
  const first = last();
  first.emit(chunk);
  speaker.interrupt();
  assert.deepEqual(world.cancelled, [first.request_id]);
  assert.ok(first.signal.aborted && !world.playing);
  first.emit(chunk);
  first.done();
  await say("m1", "三");
  await say("other-role", "四");
  assert.deepEqual(texts(), ["一"]);
  assert.equal(world.played.length, 1);
  assert.deepEqual(speaker.getSnapshot(), { speaking: false, statusText: "" });

  speaker.handle({ kind: "user_message" });
  await say("m2", "新回复");
  assert.deepEqual(texts(), ["一", "新回复"]);
  assert.notEqual(last().request_id, first.request_id);
});

test("interrupting after the last sentence was synthesized still silences what follows", async () => {
  const { speaker, world, say, finishLast, texts } = setup();
  await say("m1", "一");
  await finishLast();
  speaker.interrupt();
  assert.deepEqual(world.cancelled, []);
  await say("m1", "二");
  assert.deepEqual(texts(), ["一"]);
});

test("a new user message, a discarded reply, cancelling and switching off all stop the reading", async () => {
  const stops = {
    message: (speaker) => speaker.handle({ kind: "user_message" }),
    discarded: (speaker) => speaker.handle({ kind: "discarded", messageId: "m1" }),
    queued: (speaker) => speaker.handle({ kind: "discarded", messageId: "m2" }),
    cancelled: (speaker) => speaker.handle({ kind: "cancelled" }),
    off: (speaker) => speaker.setEnabled(false),
    topic: (speaker) => speaker.reset()
  };
  for (const [name, stop] of Object.entries(stops)) {
    const { speaker, say, last, texts } = setup();
    await say("m1", "一");
    await say("m2", "二");
    stop(speaker);
    last().done();
    await settle();
    assert.deepEqual(texts(), ["一"], name);
    assert.ok(last().signal.aborted, name);
  }
  const { speaker, say, last, texts } = setup();
  await say("m1", "一", "二");
  speaker.handle({ kind: "discarded", messageId: "someone-else" });
  last().done();
  await settle();
  assert.deepEqual(texts(), ["一", "二"]);
});

test("Serena waits while the user is talking and goes on if nothing was said", async () => {
  const { speaker, say, texts } = setup();
  speaker.setUserTalking(true);
  speaker.interrupt();
  await say("m1", "一");
  assert.deepEqual(texts(), []);
  speaker.setUserTalking(false);
  await settle();
  assert.deepEqual(texts(), ["一"]);
});

test("one failed sentence is skipped, two in a row stop the reading with a reason", async () => {
  const { speaker, say, last, finishLast, texts } = setup();
  await say("m1", "一", "二", "三", "四", "五");
  await finishLast({ type: "error", error: "crash" });
  await finishLast();
  last().reject(new Error("offline"));
  await settle();
  assert.deepEqual(texts(), ["一", "二", "三", "四"]);
  last().finish({ type: "sentence" });
  await settle();
  assert.equal(speaker.getSnapshot().statusText, "已停止朗读：<voice_protocol_violation>");
  await say("m1", "六");
  assert.equal(texts().length, 4);
  speaker.handle({ kind: "user_message" });
  assert.equal(speaker.getSnapshot().statusText, "");
});

test("a restarted sentence drops the audio it already queued", async () => {
  const { world, say, last } = setup();
  await say("m1", "一");
  last().emit(chunk);
  last().emit({ type: "restart" });
  last().emit(chunk);
  assert.deepEqual(world.dropped, [1]);
  assert.equal(world.played.length, 2);
});

test("a reply read by another window stays silent here without an error", async () => {
  const { speaker, say, last, texts } = setup();
  await say("m1", "一", "二");
  last().reject(new Error("spoken_elsewhere"));
  await settle();
  await say("m1", "三");
  assert.deepEqual(texts(), ["一"]);
  assert.deepEqual(speaker.getSnapshot(), { speaking: false, statusText: "" });
});

test("nothing is requested while switched off or after a stop during the head start", async () => {
  const off = setup({ enabled: false });
  await off.say("m1", "一");
  assert.deepEqual(off.texts(), []);

  let letGo;
  const waiting = setup({ yieldToFocusedWindow: () => new Promise((resolve) => (letGo = resolve)) });
  await waiting.say("m1", "一");
  waiting.speaker.handle({ kind: "user_message" });
  letGo();
  await settle();
  assert.deepEqual(waiting.texts(), []);
});

test("desktop playback uses the capture owner and cannot leak stale audio across owners", async () => {
  const { speaker, world, say, last } = setup();
  speaker.setWindow("hd-a");
  await say("desktop-1", "只读回执");
  const request = last();
  assert.equal(request.window_id, "hd-a");
  assert.match(request.request_id, /^hd-a:/);
  speaker.setWindow("w1");
  assert.ok(request.signal.aborted);
  assert.deepEqual(world.cancelled, [request.request_id]);
  request.emit(chunk);
  assert.deepEqual(world.played, []);
  await say("chat-1", "下一轮");
  assert.equal(last().window_id, "w1");
});
