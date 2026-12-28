import assert from "node:assert/strict";
import { afterEach, beforeEach, mock, test } from "node:test";
import { SpeechSegmenter } from "../src/voiceSegmenter.ts";
import { VoiceConversation } from "../src/voiceConversation.ts";

const settle = async () => {
  for (let i = 0; i < 20; i++) await Promise.resolve();
};

beforeEach(() => mock.timers.enable({ apis: ["setTimeout"] }));
afterEach(() => mock.timers.reset());

function setup({ realSegmenter = false, continuous = true, micError, replies = {}, pendingApproval = false } = {}) {
  const world = {
    scope: { workspaceId: "A", threadId: "a1" },
    estop: false,
    calls: [],
    sent: [],
    drafts: [],
    interrupts: 0,
    micOpen: false,
    gen: 7,
    sendError: null,
    events: null,
    mic: null,
    held: []
  };
  const deps = {
    windowId: "w1",
    api: (path, body) => {
      world.calls.push({ path, body });
      if (path === "/api/voice/session") return Promise.resolve({ session_gen: world.gen });
      const reply = replies[path]?.(body, world);
      return reply instanceof Error ? Promise.reject(reply) : Promise.resolve(reply);
    },
    openMicrophone: async (mic) => {
      if (micError) throw micError;
      world.micOpen = true;
      world.mic = mic;
    },
    closeMicrophone: () => (world.micOpen = false),
    createSegmenter: (events, newId) => {
      world.events = events;
      if (realSegmenter) return new SpeechSegmenter(events, newId);
      return {
        push: () => {},
        setPlaybackActive: () => {},
        currentSpeech: () => Int16Array.of(1, 2, 3),
        finishNow: () => world.onFinish?.(),
        discard: () => (world.discarded = true)
      };
    },
    encodePcm: (pcm) => `pcm${pcm.length}`,
    scope: () => world.scope,
    estopEngaged: () => world.estop,
    hasPendingApproval: () => pendingApproval,
    interruptPlayback: () => world.interrupts++,
    holdPlayback: () => (world.serenaHeld = true),
    releasePlayback: () => (world.serenaHeld = false),
    send: async (text, scope, channel) => {
      if (world.sendError) throw world.sendError;
      world.sent.push({ text, scope });
      world.lastChannel = channel;
    },
    keepAsDraft: (text) => world.drafts.push(text),
    onFinalSettled: () => {},
    faultText: (code) => `<${code}>`
  };
  const conversation = new VoiceConversation(deps, continuous);
  const say = (captureId) => {
    world.events.onSpeechStart(captureId);
    world.events.onSealed({ captureId, pcm: Int16Array.of(1), duringPlayback: false });
  };
  const posts = (path) => world.calls.filter((c) => c.path === path).map((c) => c.body);
  return { conversation, world, say, posts, state: () => conversation.getSnapshot() };
}

const heard = (text, allowed = true, reason = null) => ({ asr: { text }, submit: { allowed, reason } });
const deferred = () => {
  let resolve;
  const promise = new Promise((r) => (resolve = r));
  return { promise, resolve };
};

test("sentences are sent hands-free, in order, bound to where they were spoken", async () => {
  const { conversation, world, say, posts, state } = setup({
    replies: { "/api/voice/transcribe": (body) => heard(`text of ${body.capture_id}`) }
  });
  await conversation.start();
  assert.equal(state().phase, "listening");
  say("s1");
  say("s2");
  await settle();
  assert.deepEqual(world.sent.map((s) => s.text), ["text of s1", "text of s2"]);
  assert.equal(world.micOpen, true);
  assert.deepEqual(posts("/api/voice/transcribe")[0].binding, {
    workspace_id: "A",
    thread_id: "a1",
    window_id: "w1",
    session_gen: 7
  });
  await conversation.stop();
  assert.deepEqual(posts("/api/voice/session").map((b) => b.mode), ["continuous", "off"]);
});

test("quiet frames skip previews, speech resumes and the original end boundary submits once", async () => {
  const { conversation, world, posts } = setup({
    realSegmenter: true,
    replies: {
      "/api/voice/partial": () => ({ skipped: false, text: "预览" }),
      "/api/voice/transcribe": () => heard("完整语句")
    }
  });
  await conversation.start();
  const feed = async (frames, voiced) => {
    for (let i = 0; i < frames; ++i) {
      world.mic.onSamples(new Float32Array(320).fill(voiced ? (i % 2 ? 0.08 : 0.02) : 0));
      await settle();
    }
  };
  const previews = () => posts("/api/voice/partial").length;
  await feed(32, true);
  const first = previews();
  assert.ok(first > 0);
  await feed(31, false);
  assert.equal(previews(), first);
  await feed(24, true);
  const resumed = previews();
  assert.ok(resumed > first);
  await feed(49, false);
  assert.equal(previews(), resumed);
  assert.equal(posts("/api/voice/transcribe").length, 0);
  assert.equal(world.sent.length, 0);
  await feed(1, false);
  assert.equal(previews(), resumed);
  assert.equal(posts("/api/voice/transcribe").length, 1);
  assert.equal(posts("/api/voice/transcribe")[0].pcm_base64, "pcm32640");
  assert.deepEqual(world.sent.map((item) => item.text), ["完整语句"]);
  await conversation.stop();
});

test("previews are shown, never sent, and pause while a final is pending", async () => {
  const final = deferred();
  const { conversation, world, posts, state } = setup({
    replies: {
      "/api/voice/partial": () => ({ skipped: false, text: "帮我" }),
      "/api/voice/transcribe": () => final.promise
    }
  });
  await conversation.start();
  world.events.onSpeechStart("s1");
  world.events.onSpeechGrew("s1", 32000);
  world.events.onSpeechGrew("s1", 39999);
  assert.equal(posts("/api/voice/partial").length, 0);
  world.events.onSpeechGrew("s1", 40000);
  await settle();
  assert.equal(state().preview, "帮我");
  assert.deepEqual([world.sent, world.drafts], [[], []]);

  world.events.onSealed({ captureId: "s1", pcm: Int16Array.of(1), duringPlayback: false });
  world.events.onSpeechStart("s2");
  world.events.onSpeechGrew("s2", 32000);
  world.events.onSpeechGrew("s2", 64000);
  await settle();
  assert.equal(posts("/api/voice/partial").length, 1);
  final.resolve(heard("帮我查天气"));
  await settle();
  assert.equal(world.sent.length, 1);
});

test("a failed sentence keeps listening, is never resent, and can be retried by hand", async () => {
  const { conversation, world, say, posts, state } = setup({
    replies: {
      "/api/voice/transcribe": (body) => {
        if (body.replay_capture_id) return heard("第一句", false, "manual_replay");
        return body.capture_id === "s1" ? new Error("voice_timeout_steady_inference") : heard("第二句");
      }
    }
  });
  await conversation.start();
  say("s1");
  await settle();
  assert.equal(state().phase, "listening");
  assert.equal(state().failedCapture, "s1");
  await conversation.retryFailed();
  assert.deepEqual([world.sent, world.drafts], [[], ["第一句"]]);
  say("s2");
  await settle();
  assert.deepEqual(world.sent.map((s) => s.text), ["第二句"]);
  assert.equal(posts("/api/voice/transcribe").filter((b) => b.capture_id === "s1").length, 1);
});

test("a failure stops listening only when it cannot recover or a confirmation is waiting", async () => {
  for (const [code, pendingApproval] of [
    ["missing_local_voice_asset_no_cloud_fallback", false],
    ["voice_timeout_steady_inference", true]
  ]) {
    const { conversation, world, say, state } = setup({
      pendingApproval,
      replies: { "/api/voice/transcribe": () => new Error(code) }
    });
    await conversation.start();
    say("s1");
    await settle();
    assert.equal(state().phase, "idle", code);
    assert.equal(world.micOpen, false);
  }
});

test("switching topic drops speech, previews and late results", async () => {
  const final = deferred();
  const preview = deferred();
  const { conversation, world, state } = setup({
    replies: { "/api/voice/transcribe": () => final.promise, "/api/voice/partial": () => preview.promise }
  });
  await conversation.start();
  world.events.onSpeechStart("s1");
  world.events.onSpeechGrew("s1", 32000);
  world.events.onSpeechGrew("s1", 48000);
  world.events.onSealed({ captureId: "s1", pcm: Int16Array.of(1), duringPlayback: false });
  await settle();
  world.scope = { workspaceId: "B", threadId: "b1" };
  conversation.scopeChanged();
  assert.equal(world.discarded, true);
  assert.match(state().notice.text, /没有发送/);
  final.resolve(heard("只属于 A 的话"));
  preview.resolve({ skipped: false, text: "只属于 A" });
  await settle();
  assert.deepEqual([world.sent, world.drafts, state().preview], [[], [], ""]);
  assert.equal(state().phase, "listening");
});

test("held speech is not sent; an echo is explained, noise stays silent", async () => {
  const answers = { noise: heard("", false, "no_speech"), um: heard("嗯。", false, "filler_only"), echo: heard("你好", false, "playback_echo") };
  const { conversation, world, say, state } = setup({
    replies: { "/api/voice/transcribe": (body) => answers[body.capture_id] }
  });
  await conversation.start();
  say("noise");
  say("um");
  await settle();
  assert.equal(state().notice, null);
  say("echo");
  await settle();
  assert.match(state().notice.text, /回声/);
  assert.deepEqual([world.sent, world.drafts], [[], []]);
});

test("words that could not be sent go to the draft; accepted ones are not duplicated", async () => {
  const { conversation, world, say, state } = setup({
    replies: { "/api/voice/transcribe": () => heard("别丢了") }
  });
  await conversation.start();
  world.sendError = new Error("loop_paused");
  say("s1");
  await settle();
  assert.deepEqual(world.drafts, ["别丢了"]);
  assert.match(state().notice.text, /没有发送/);
  world.sendError = new Error("scope_mismatch");
  say("s2");
  await settle();
  assert.equal(world.drafts.length, 2);
  assert.match(state().notice.text, /没有发送/);
  world.sendError = new Error("provider_failed");
  say("s3");
  await settle();
  assert.equal(world.drafts.length, 2);
  assert.match(state().notice.text, /已发送/);
});

test("a missing microphone never loads a model and its notice clears after six seconds", async () => {
  const micError = Object.assign(new Error("no device"), { name: "NotFoundError" });
  const { conversation, posts, state } = setup({ micError });
  await conversation.start();
  assert.match(state().notice.text, /没有找到麦克风/);
  assert.equal(posts("/api/voice/session").length, 0);
  mock.timers.tick(5999);
  assert.ok(state().notice);
  mock.timers.tick(1);
  assert.equal(state().notice, null);

  await conversation.start();
  conversation.dismissNotice();
  assert.equal(state().notice, null);
  await conversation.start();
  conversation.scopeChanged();
  assert.equal(state().notice, null);
});

test("one-sentence mode closes the microphone and leaves after the result", async () => {
  const { conversation, world, say, posts, state } = setup({
    continuous: false,
    replies: { "/api/voice/transcribe": () => heard("就这一句") }
  });
  await conversation.start();
  say("s1");
  assert.equal(world.micOpen, false);
  assert.equal(state().phase, "finishing");
  await settle();
  assert.equal(world.sent.length, 1);
  assert.equal(state().phase, "idle");
  assert.deepEqual(posts("/api/voice/session").map((b) => b.mode), ["dictation", "off"]);
});

test("a mode chosen at the start holds although a listener puts the preference back while idle", async () => {
  const { conversation, posts, state } = setup();
  conversation.subscribe(() => {
    if (state().phase === "idle" && !state().continuous) void conversation.setContinuous(true);
  });
  await conversation.start(false);
  assert.deepEqual([state().phase, state().continuous], ["listening", false]);
  assert.equal(posts("/api/voice/session").at(-1).mode, "dictation");
  await conversation.stop();
  await settle();
  assert.deepEqual([state().phase, state().continuous], ["idle", true]);
});

test("ending mid-sentence still sends what was said before the session closes", async () => {
  const { conversation, world, posts } = setup({
    replies: { "/api/voice/transcribe": () => heard("说到一半") }
  });
  await conversation.start();
  world.events.onSpeechStart("s1");
  world.onFinish = () => world.events.onSealed({ captureId: "s1", pcm: Int16Array.of(1), duringPlayback: false });
  await conversation.stop();
  await settle();
  assert.equal(world.sent.length, 1);
  assert.equal(world.calls.at(-1).body.mode, "off");
  assert.equal(posts("/api/voice/transcribe").length, 1);
});

test("emergency stop, takeover by another window and a lost microphone all stop listening", async () => {
  const final = deferred();
  const stopped = setup({ replies: { "/api/voice/transcribe": () => final.promise } });
  await stopped.conversation.start();
  stopped.say("s1");
  stopped.world.estop = true;
  stopped.conversation.emergencyStop();
  final.resolve(heard("不该发出"));
  await settle();
  assert.deepEqual([stopped.world.micOpen, stopped.world.sent, stopped.world.drafts], [false, [], []]);
  await stopped.conversation.start();
  assert.equal(stopped.state().phase, "idle");

  const taken = setup();
  await taken.conversation.start();
  taken.conversation.sessionTaken("continuous", "w1");
  assert.equal(taken.state().phase, "listening");
  taken.conversation.sessionTaken("continuous", "w2");
  assert.equal(taken.world.micOpen, false);
  assert.match(taken.state().notice.text, /另一个窗口/);

  const lost = setup();
  await lost.conversation.start();
  lost.world.mic.onLost();
  assert.equal(lost.state().phase, "idle");
  assert.match(lost.state().notice.text, /断开/);
});

test("starting to speak interrupts Serena", async () => {
  const { conversation, world } = setup();
  await conversation.start();
  const before = world.interrupts;
  world.events.onSpeechStart("s1");
  assert.equal(world.interrupts, before + 1);
});

test("Serena is paused as soon as a voice is suspected and resumes when it was nothing", async () => {
  const { conversation, world } = setup();
  await conversation.start();
  const interruptsAtStart = world.interrupts;
  world.events.onSpeechSuspected();
  assert.equal(world.serenaHeld, true);
  world.events.onSuspicionCleared();
  assert.equal(world.serenaHeld, false);
  assert.equal(world.interrupts, interruptsAtStart);
  world.events.onSpeechSuspected();
  world.events.onSpeechStart("c1");
  assert.equal(world.interrupts, interruptsAtStart + 1);
  conversation.emergencyStop();
  assert.equal(world.discarded, true);
});

test("text from the capsule goes to the current topic as typed text, and comes back as a draft when refused", async () => {
  const { conversation, world, state } = setup();
  conversation.submitText("好的");
  await settle();
  assert.deepEqual(world.sent, [{ text: "好的", scope: { workspaceId: "A", threadId: "a1" } }]);
  assert.equal(world.lastChannel, "text");
  assert.equal(state().phase, "idle");

  world.sendError = new Error("estop_engaged");
  conversation.submitText("再来一句");
  await settle();
  assert.deepEqual(world.drafts, ["再来一句"]);
  assert.match(state().notice.text, /没有发送/);
});

test("explicit End discards the open sentence without flushing, then accepts a manual restart", async () => {
  const { conversation, world, posts, state } = setup();
  await conversation.start();
  world.events.onSpeechStart("unfinished");
  world.onFinish = () => assert.fail("End must not finish and submit this sentence");
  const before = world.interrupts;
  conversation.cancel();
  assert.equal(state().phase, "idle");
  assert.equal(world.micOpen, false);
  assert.equal(world.discarded, true);
  assert.ok(world.interrupts > before);
  assert.equal(posts("/api/voice/transcribe").length, 0);
  assert.deepEqual(posts("/api/voice/session").map((b) => b.mode), ["continuous", "off"]);
  await settle();
  assert.equal(state().phase, "idle");
  await conversation.start();
  assert.equal(state().phase, "listening");
  conversation.cancel();
});

test("End discards late finals and queued speech without blocking or decrementing a new recording", async () => {
  const first = deferred();
  const second = deferred();
  const { conversation, say, state, world, posts } = setup({
    replies: { "/api/voice/transcribe": (body) => body.capture_id === "old" ? first.promise : second.promise }
  });
  await conversation.start();
  say("old");
  say("queued");
  await settle();
  conversation.cancel();
  assert.equal(state().recognizing, 0);
  await conversation.start();
  say("new");
  await settle();
  assert.deepEqual(posts("/api/voice/transcribe").map((b) => b.capture_id), ["old", "new"]);
  first.resolve(heard("不要发出这句"));
  await settle();
  assert.deepEqual(world.sent, []);
  assert.equal(state().recognizing, 1);
  second.resolve(heard("只发新一轮"));
  await settle();
  assert.deepEqual(world.sent.map((turn) => turn.text), ["只发新一轮"]);
  assert.equal(state().recognizing, 0);
  conversation.cancel();
});

test("End while starting releases a pending owner and an idle controller cannot close someone else's mic", async () => {
  const { conversation, state, world, posts } = setup();
  world.micOpen = true;
  conversation.emergencyStop();
  assert.equal(world.micOpen, true);
  const starting = conversation.start();
  await Promise.resolve();
  assert.equal(state().phase, "starting");
  conversation.cancel();
  await starting;
  assert.equal(state().phase, "idle");
  assert.equal(world.micOpen, false);
  assert.deepEqual(posts("/api/voice/session").map((b) => b.mode), ["continuous", "off"]);
});

test("End during dictation finishing rejects the pending transcript", async () => {
  const final = deferred();
  const { conversation, world, state, say } = setup({
    continuous: false, replies: { "/api/voice/transcribe": () => final.promise }
  });
  await conversation.start();
  say("old");
  await settle();
  assert.equal(state().phase, "finishing");
  conversation.cancel();
  final.resolve(heard("旧话"));
  await settle();
  assert.equal(state().phase, "idle");
  assert.deepEqual(world.sent, []);
  assert.deepEqual(world.drafts, []);
});
