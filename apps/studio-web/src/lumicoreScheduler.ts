import { type DrawOpts, type LumicoreMode, type LumicoreSpec, renderLumicoreCanvas } from "./lumicore.ts";
import { motionReduced, watchDark, watchMotion } from "./theme.ts";

export interface Mascot {
  canvas: HTMLCanvasElement;
  size: number;
  spec: LumicoreSpec;
  mode: LumicoreMode;
  interactive: boolean;
  visible: boolean;
  dragging: boolean;
  dragYaw: number;
  dragPitch: number;
  dragEndMs: number;
  gazeX: number;
  gazeY: number;
  centerX: number;
  centerY: number;
  rectAtMs: number;
}

const GAZE_IDLE_MS = 2600;
const RECENTER_DELAY_MS = 1800;
const RECT_REFRESH_MS = 220;
const SETTLED = 0.002;

const mascots = new Set<Mascot>();
const pointer = { x: 0, y: 0, movedAtMs: Number.NEGATIVE_INFINITY };
let frame: number | null = null;
let previousMs = 0;
let energy = 0;
let bound = false;

export function createMascot(
  canvas: HTMLCanvasElement,
  size: number,
  spec: LumicoreSpec,
  mode: LumicoreMode,
  interactive: boolean
): Mascot {
  return {
    canvas,
    size,
    spec,
    mode,
    interactive,
    visible: true,
    dragging: false,
    dragYaw: 0,
    dragPitch: 0,
    dragEndMs: 0,
    gazeX: 0,
    gazeY: 0,
    centerX: 0,
    centerY: 0,
    rectAtMs: Number.NEGATIVE_INFINITY
  };
}

export function isActive(mascot: Mascot, nowMs: number, pointerMovedAtMs: number): boolean {
  if (!mascot.visible) return false;
  return (
    mascot.mode === "working" ||
    mascot.dragging ||
    mascot.dragYaw !== 0 ||
    mascot.dragPitch !== 0 ||
    nowMs - pointerMovedAtMs <= GAZE_IDLE_MS
  );
}

export function easeEnergy(current: number, active: boolean, deltaSec: number): number {
  const target = active ? 1 : 0;
  const next = current + (target - current) * (1 - Math.exp(-deltaSec * 5));
  return Math.abs(target - next) < SETTLED ? target : next;
}

export function mascotPose(mascot: Mascot, timeSec: number, level: number): DrawOpts {
  const { phase } = mascot.spec;
  const hero = mascot.interactive || mascot.size >= 64;
  const wave = (speed: number) => Math.sin(timeSec * speed + phase) * level;
  let yaw = 0.14 * (1 - level) + wave(1.15) * 0.12 + mascot.gazeX * (hero ? 0.36 : 0.32);
  let pitch = -0.05 * (1 - level) + wave(0.95) * 0.07 + mascot.gazeY * (hero ? 0.24 : 0.22);
  let roll = 0.02 * (1 - level) + wave(0.78) * 0.035;
  let scale = 0.98 + wave(1.7) * 0.015;
  let pulse = 0;
  if (mascot.mode === "working") {
    yaw += wave(3) * 0.25;
    pitch += wave(4.2) * 0.12;
    roll += wave(2.3) * 0.075;
    scale = 0.98 + wave(4.8) * 0.028;
    pulse = 0.5 + 0.5 * wave(6);
  } else if (mascot.mode === "happy") {
    scale *= 1.05;
    pitch -= 0.05;
  }
  const cycle = (timeSec + phase * 0.71) % 4.1;
  const blink = cycle > 3.93 ? 1 - 0.88 * Math.sin(((cycle - 3.93) / 0.17) * Math.PI) * level : 1;
  return {
    shape: mascot.spec.shape,
    color: mascot.spec.color,
    yaw: yaw + mascot.dragYaw,
    pitch: pitch + mascot.dragPitch,
    roll,
    blink,
    scale,
    happy: mascot.mode === "happy",
    pulse,
    lookX: mascot.gazeX,
    lookY: -mascot.gazeY
  };
}

function paint(mascot: Mascot, timeSec: number, level: number): void {
  renderLumicoreCanvas(mascot.canvas, mascot.size, mascotPose(mascot, timeSec, level));
}

function advance(mascot: Mascot, nowMs: number, deltaSec: number): boolean {
  if (nowMs - mascot.rectAtMs >= RECT_REFRESH_MS) {
    const rect = mascot.canvas.getBoundingClientRect();
    mascot.centerX = rect.left + rect.width / 2;
    mascot.centerY = rect.top + rect.height / 2;
    mascot.rectAtMs = nowMs;
  }
  const tracking = nowMs - pointer.movedAtMs <= GAZE_IDLE_MS;
  const targetX = tracking ? Math.tanh((pointer.x - mascot.centerX) / 210) : 0;
  const targetY = tracking ? Math.tanh((pointer.y - mascot.centerY) / 170) : 0;
  const ease = 1 - Math.exp(-deltaSec * 12);
  mascot.gazeX += (targetX - mascot.gazeX) * ease;
  mascot.gazeY += (targetY - mascot.gazeY) * ease;
  if (!tracking && Math.hypot(mascot.gazeX, mascot.gazeY) < SETTLED) {
    mascot.gazeX = 0;
    mascot.gazeY = 0;
  }
  if (!mascot.dragging && nowMs - mascot.dragEndMs >= RECENTER_DELAY_MS) {
    const spring = Math.exp(-deltaSec * 5.2);
    mascot.dragYaw = Math.abs(mascot.dragYaw * spring) < SETTLED ? 0 : mascot.dragYaw * spring;
    mascot.dragPitch = Math.abs(mascot.dragPitch * spring) < SETTLED ? 0 : mascot.dragPitch * spring;
  }
  return mascot.gazeX === 0 && mascot.gazeY === 0;
}

function tick(nowMs: number): void {
  frame = null;
  if (document.hidden) return;
  if (motionReduced()) return wakeMascots();
  const deltaSec = Math.min(0.05, Math.max(0.001, (nowMs - previousMs) / 1000));
  previousMs = nowMs;
  const shown = [...mascots].filter((m) => m.visible);
  const active = shown.some((m) => isActive(m, nowMs, pointer.movedAtMs));
  energy = easeEnergy(energy, active, deltaSec);
  let settled = true;
  for (const mascot of shown) {
    settled = advance(mascot, nowMs, deltaSec) && settled;
    paint(mascot, nowMs / 1000, energy);
  }
  if (active || energy > 0 || !settled) frame = requestAnimationFrame(tick);
}

export function wakeMascots(): void {
  if (mascots.size === 0 || document.hidden) return;
  if (motionReduced()) {
    for (const mascot of mascots) if (mascot.visible) paint(mascot, 0, 0);
    return;
  }
  if (frame !== null) return;
  previousMs = performance.now();
  frame = requestAnimationFrame(tick);
}

function bindOnce(): void {
  if (bound) return;
  bound = true;
  window.addEventListener(
    "pointermove",
    (e) => {
      if (motionReduced()) return;
      pointer.x = e.clientX;
      pointer.y = e.clientY;
      pointer.movedAtMs = performance.now();
      wakeMascots();
    },
    { passive: true }
  );
  document.addEventListener("visibilitychange", wakeMascots);
  watchDark(wakeMascots);
  watchMotion(wakeMascots);
}

const watched = new WeakMap<Element, Mascot>();
let viewport: IntersectionObserver | null = null;

export function registerMascot(mascot: Mascot): () => void {
  bindOnce();
  viewport ??= new IntersectionObserver((entries) => {
    for (const entry of entries) {
      const seen = watched.get(entry.target);
      if (seen) seen.visible = entry.isIntersecting;
    }
    wakeMascots();
  });
  watched.set(mascot.canvas, mascot);
  viewport.observe(mascot.canvas);
  mascots.add(mascot);
  wakeMascots();
  return () => {
    viewport?.unobserve(mascot.canvas);
    watched.delete(mascot.canvas);
    mascots.delete(mascot);
    if (mascots.size === 0 && frame !== null) {
      cancelAnimationFrame(frame);
      frame = null;
    }
  };
}
