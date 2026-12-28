import assert from "node:assert/strict";
import test from "node:test";
import { dragRail, MIN_STAGE, RAIL_LIMITS, resolveRails } from "../src/layout.ts";

test("K preserves a usable left rail even when J had saved 200px", () => {
  assert.equal(RAIL_LIMITS.left.min, 240);
  assert.equal(RAIL_LIMITS.left.initial, 280);
  assert.equal(RAIL_LIMITS.left.max, 400);
  assert.equal(RAIL_LIMITS.right.min, 260);
  assert.equal(RAIL_LIMITS.right.initial, 360);
  assert.equal(MIN_STAGE, 260);

  const wide = resolveRails({ left: 200, right: 1300, rightRatio: null }, 2000, {
    leftDocked: true,
    rightDocked: true
  });
  assert.equal(wide.left, 240);
  assert.equal(wide.right, 1300);
  assert.equal(wide.stage, 460);
  assert.equal(wide.rightMax, 2000 - 240 - 260);
});

test("dragging right handle past MIN_STAGE smoothly compresses left rail down to 240px", () => {
  const dragged = dragRail("right", 1500, 1920, { left: 280, right: 360 }, { leftDocked: true, rightDocked: true });
  assert.equal(dragged.left, 240);
  assert.equal(dragged.right, 1920 - 240 - 260);
  assert.ok(dragged.rightRatio !== null && dragged.rightRatio > 0.84);
});

test("dragging left handle past MIN_STAGE smoothly compresses right rail down to 260px", () => {
  const dragged = dragRail("left", 280, 1200, { left: 200, right: 700 }, { leftDocked: true, rightDocked: true });
  assert.equal(dragged.left, 280);
  assert.equal(dragged.right, 1200 - 280 - 260);
});

test("window resize scales right pane proportionally and never crushes stage below MIN_STAGE", () => {
  const dragged = dragRail("right", 1200, 1920, { left: 240, right: 360 }, { leftDocked: true, rightDocked: true });
  const shrunk = resolveRails(dragged, 1160, { leftDocked: true, rightDocked: true });
  assert.ok(shrunk.left >= 240);
  assert.ok(shrunk.right >= 260);
  assert.ok(shrunk.stage >= 260);
  assert.equal(shrunk.left + shrunk.right + shrunk.stage, 1160);

  const restored = resolveRails(dragged, 1920, { leftDocked: true, rightDocked: true });
  assert.ok(Math.abs(restored.right - 1200) <= 2);
});

test("tight viewport shrinks both rails proportionally above their minimums without losing stage", () => {
  const tight = resolveRails({ left: 270, right: 660, rightRatio: null }, 1120, {
    leftDocked: true,
    rightDocked: true
  });
  assert.ok(tight.left >= 240 && tight.left < 270);
  assert.ok(tight.right >= 260 && tight.right < 660);
  assert.equal(tight.stage, 260);
});

test("every supported dock combination leaves usable controls and consumes the viewport", () => {
  for (const width of [320, 390, 760, 761, 820, 1100, 1101, 1280, 1440, 2560]) {
    for (const left of [168, 200, 280, 399]) {
      const leftDocked = width > 760, rightDocked = width > 1100;
      const pane = resolveRails({ left, right: 1300, rightRatio: 0.84 }, width, {leftDocked, rightDocked});
      assert.ok(pane.left >= 240 && pane.stage >= MIN_STAGE);
      assert.equal(pane.stage + (leftDocked ? pane.left : 0) + (rightDocked ? pane.right : 0), width);
    }
  }
});
