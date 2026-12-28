import assert from "node:assert/strict";
import { afterEach, beforeEach, mock, test } from "node:test";
import { CapsuleLink } from "../src/capsuleLink.ts";

beforeEach(() => mock.timers.enable({ apis: ["setTimeout"] }));
afterEach(() => mock.timers.reset());

const IDLE = { phase: "idle", continuous: true, speaking: false, recognizing: 0, preview: "", notice: null, failedCapture: null };

function setup() {
  const world = { state: IDLE, waiting: false, lang: "zh", sockets: [], calls: [], onState: null, onLevel: null };
  const watch = (slot) => (listener) => {
    world[slot] = listener;
    return () => (world[slot] = null);
  };
  const link = new CapsuleLink({
    connect: () => {
      const socket = { readyState: 0, sent: [], send: (raw) => socket.sent.push(JSON.parse(raw)), close: () => (socket.closed = true) };
      world.sockets.push(socket);
      return socket;
    },
    voice: {
      subscribe: watch("onState"),
      subscribeLevel: watch("onLevel"),
      getSnapshot: () => world.state,
      start: async () => {
        world.calls.push("start");
        change({ notice: null });
        if (!world.stuck) change({ phase: "starting" });
      },
      stop: async () => {
        world.calls.push("stop");
        change({ phase: "idle" });
      },
      submitText: (text) => world.calls.push(`submit:${text}`)
    },
    describe: (state) => `状态:${state.phase}`,
    isWaiting: () => world.waiting,
    language: () => world.lang
  });
  const opened = () => {
    const socket = world.sockets.at(-1);
    socket.readyState = 1;
    socket.onopen();
    return socket;
  };
  const change = (patch) => {
    world.state = { ...world.state, ...patch };
    world.onState?.();
  };
  const order = (socket, message) => socket.onmessage({ data: JSON.stringify(message) });
  return { link, world, opened, change, order };
}

test("reports the voice state on connect and on every change, once each", () => {
  const { link, opened, change, world } = setup();
  link.open();
  link.open();
  assert.equal(world.sockets.length, 1);
  change({ phase: "starting" });
  const socket = opened();
  assert.deepEqual(socket.sent, [
    { type: "state", phase: "starting", caption: "", status: "状态:starting", error: false, waiting: false, lang: "zh" }
  ]);
  change({ phase: "listening", preview: "帮我看看" });
  change({});
  world.onLevel(4);
  assert.deepEqual(socket.sent.slice(1), [
    { type: "state", phase: "listening", caption: "帮我看看", status: "状态:listening", error: false, waiting: false, lang: "zh" },
    { type: "level", cells: 4 }
  ]);
});

test("passes notices on while idle, and says when a confirmation is waiting", () => {
  const { link, opened, change, world } = setup();
  link.open();
  const socket = opened();
  assert.deepEqual(socket.sent[0], { type: "state", phase: "idle", caption: "", status: "", error: false, waiting: false, lang: "zh" });
  change({ preview: "旧字幕", notice: { text: "没有找到麦克风。", isError: true } });
  assert.deepEqual(socket.sent.at(-1), {
    type: "state", phase: "idle", caption: "", status: "没有找到麦克风。", error: true, waiting: false, lang: "zh"
  });
  world.waiting = true;
  link.report();
  assert.equal(socket.sent.at(-1).waiting, true);
});

test("does what the capsule asks and acknowledges text before sending it", () => {
  const { link, opened, order, world } = setup();
  link.open();
  const socket = opened();
  order(socket, { type: "mic", on: true });
  order(socket, { type: "mic", on: false });
  order(socket, { type: "say", id: "a", text: "确认执行" });
  assert.deepEqual(world.calls, ["start", "stop", "submit:确认执行"]);
  assert.deepEqual(socket.sent.at(-1), { type: "said", id: "a" });
  const before = [...world.calls];
  order(socket, { type: "say", id: "b" });
  order(socket, { type: "approve", id: "c" });
  assert.deepEqual(world.calls, before);
});

test("reconnects after a drop and repeats the current state", () => {
  const { link, opened, world } = setup();
  link.open();
  const first = opened();
  first.readyState = 3;
  first.onclose();
  world.onLevel(3);
  mock.timers.tick(1000);
  assert.equal(world.sockets.length, 2);
  assert.equal(opened().sent.length, 1);
});

test("closing stops everything, including a pending reconnect and late commands", () => {
  const { link, opened, order, world } = setup();
  link.open();
  const first = opened();
  first.onclose();
  link.close();
  mock.timers.tick(5000);
  assert.equal(world.sockets.length, 1);
  assert.equal(world.onState, null);

  link.open();
  const second = opened();
  link.close();
  assert.equal(second.closed, true);
  order(second, { type: "mic", on: true });
  second.onclose();
  mock.timers.tick(5000);
  assert.deepEqual(world.calls, []);
  assert.equal(world.sockets.length, 2);
});

test("hiding or closing HyperDive only closes a microphone the capsule opened", () => {
  const { link, opened, order, change, world } = setup();
  link.open();
  const socket = opened();
  change({ phase: "listening" });
  order(socket, { type: "mic", on: true });
  order(socket, { type: "hide" });
  assert.deepEqual(world.calls, [], "a microphone opened in the window stays");

  change({ phase: "idle", notice: { text: "旧提示", isError: false } });
  order(socket, { type: "mic", on: true });
  change({ phase: "listening" });
  order(socket, { type: "hide" });
  assert.deepEqual(world.calls, ["start", "stop"]);

  order(socket, { type: "mic", on: true });
  change({ phase: "idle" });
  change({ phase: "listening" });
  order(socket, { type: "hide" });
  assert.deepEqual(world.calls, ["start", "stop", "start"], "ownership ends with that round");

  change({ phase: "idle" });
  order(socket, { type: "mic", on: true });
  link.close();
  assert.deepEqual(world.calls.slice(3), ["start", "stop"], "turning HyperDive off closes it");
});

test("reports the language, so the capsule follows a switch without a voice change", () => {
  const { link, opened, world } = setup();
  link.open();
  const socket = opened();
  world.lang = "en";
  link.report();
  link.report();
  assert.deepEqual(socket.sent.map((message) => message.lang), ["zh", "en"]);
});
