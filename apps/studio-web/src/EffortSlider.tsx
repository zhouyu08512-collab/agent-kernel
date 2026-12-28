import React, { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { Message } from "./i18n.ts";
import { pickDefaultEffort } from "./modelPickerHelpers.ts";
import type { Prefs } from "./prefs.ts";
type EffortPalette = Prefs["effortPalette"];
import { say } from "./say.ts";
import { motionReduced } from "./theme.ts";
import { ReasoningEffort } from "./turnSettings";
import { usePrefs, useText } from "./usePrefs.ts";

export const EFFORTS: ReadonlyArray<{ value: ReasoningEffort; label: Message }> = [
  { value: "low", label: "低" },
  { value: "medium", label: "中" },
  { value: "high", label: "高" },
  { value: "xhigh", label: "超高" },
  { value: "max", label: "最大" },
  { value: "ultra", label: "极致" }
];

export function effortLabel(value: string | null | undefined): string {
  return EFFORTS.find((e) => e.value === value)?.label ?? value ?? say("未确认");
}

export function allowedEfforts(supported: string[] | undefined): ReasoningEffort[] {
  const known = EFFORTS.map((e) => e.value).filter((v) => supported?.includes(v));
  return known.length > 0 ? known : EFFORTS.map((e) => e.value);
}

interface EffortPaletteSpec {
  id: EffortPalette;
  cLeft: [number, number, number];
  cMid: [number, number, number];
  cRight: [number, number, number];
  cGlow: [number, number, number];
  cStar: [number, number, number];
  fbStops: [string, string, string];
}

const PALETTES: readonly EffortPaletteSpec[] = [
  {
    id: "obsidian-mono",
    cLeft: [0.07, 0.09, 0.13],
    cMid: [0.18, 0.22, 0.3],
    cRight: [0.34, 0.41, 0.52],
    cGlow: [0.68, 0.76, 0.88],
    cStar: [0.97, 0.99, 1.0],
    fbStops: ["#121721", "#2E384D", "#576885"]
  },
  {
    id: "cosmos-violet",
    cLeft: [0.08, 0.05, 0.3],
    cMid: [0.24, 0.14, 0.56],
    cRight: [0.47, 0.27, 0.78],
    cGlow: [0.7, 0.48, 0.99],
    cStar: [0.98, 0.95, 1.0],
    fbStops: ["#150D4C", "#3D238E", "#7845C7"]
  },
  {
    id: "solar-amber",
    cLeft: [0.19, 0.08, 0.03],
    cMid: [0.48, 0.21, 0.05],
    cRight: [0.76, 0.42, 0.1],
    cGlow: [0.99, 0.74, 0.3],
    cStar: [1.0, 0.97, 0.88],
    fbStops: ["#301408", "#7A350D", "#C26B19"]
  }
];

function paletteSpecFor(id: EffortPalette): EffortPaletteSpec {
  return PALETTES.find((p) => p.id === id) ?? PALETTES[0];
}

const TIER_SPEEDS = [0.18, 0.55, 1.25, 2.35, 3.6];

function clamp01(v: number): number {
  return Math.max(0, Math.min(1, v));
}

function speedForNorm(norm: number): number {
  const scaled = clamp01(norm) * (TIER_SPEEDS.length - 1);
  const i0 = Math.min(TIER_SPEEDS.length - 2, Math.floor(scaled));
  return TIER_SPEEDS[i0] + (TIER_SPEEDS[i0 + 1] - TIER_SPEEDS[i0]) * (scaled - i0);
}

function easeOutCubic(t: number): number {
  const inv = 1 - clamp01(t);
  return 1 - inv * inv * inv;
}

function applySoftMagnetic(raw: number, count: number): number {
  if (count <= 1) return 1;
  const step = 1 / (count - 1);
  const nearest = Math.round(raw / step) * step;
  return clamp01(raw - (raw - nearest) * 0.18);
}

function progressToIndex(p: number, count: number): number {
  if (count <= 1) return 0;
  return Math.round(clamp01(p) * (count - 1));
}

function indexToProgress(idx: number, count: number): number {
  if (count <= 1) return 1;
  return clamp01(idx / (count - 1));
}

const VERT_SRC = `
  attribute vec2 a_pos;
  varying vec2 v_uv;
  void main() {
    v_uv = a_pos * 0.5 + 0.5;
    gl_Position = vec4(a_pos, 0.0, 1.0);
  }
`;

const FRAG_SRC_M3 = `
  precision highp float;
  varying vec2 v_uv;

  uniform vec2  u_res;
  uniform float u_phase;
  uniform float u_raw_time;
  uniform float u_fill_ratio;
  uniform float u_depth;
  uniform vec3  u_c_left;
  uniform vec3  u_c_mid;
  uniform vec3  u_c_right;
  uniform vec3  u_c_glow;
  uniform vec3  u_c_star;

  float hash21(vec2 p) {
    p = fract(p * vec2(123.34, 456.21));
    p += dot(p, p + 45.32);
    return fract(p.x * p.y);
  }

  float noise2d(vec2 p) {
    vec2 i = floor(p);
    vec2 f = fract(p);
    vec2 u = f * f * (3.0 - 2.0 * f);
    float a = hash21(i);
    float b = hash21(i + vec2(1.0, 0.0));
    float c = hash21(i + vec2(0.0, 1.0));
    float d = hash21(i + vec2(1.0, 1.0));
    return mix(mix(a, b, u.x), mix(c, d, u.x), u.y);
  }

  float fbm(vec2 p) {
    float v = 0.0;
    float amp = 0.5;
    mat2 rot = mat2(0.80, -0.60, 0.60, 0.80);
    for (int i = 0; i < 4; i++) {
      v += amp * noise2d(p);
      p = rot * p * 2.04 + vec2(1.7, 9.2);
      amp *= 0.5;
    }
    return v;
  }

  float cosmosStarLayer(
    vec2 px,
    vec2 gridSize,
    float seed,
    float phaseShiftPx,
    float brightnessBoost,
    float flareAmt
  ) {
    vec2 p = (px + vec2(-phaseShiftPx, 0.0)) / gridSize;
    vec2 id = floor(p);
    vec2 gv = fract(p) - 0.5;

    float r1 = hash21(id + seed);
    float r2 = hash21(id * 1.7 + seed + 19.3);
    float r3 = hash21(id * 2.3 + seed + 51.7);

    if (r1 < 0.57) return 0.0;

    vec2 offset = vec2(r2 - 0.5, r3 - 0.5) * 0.72;
    vec2 delta = (gv - offset) * gridSize;
    float dist = length(delta);

    float sizeSelector = pow(hash21(id + seed + 91.1), 4.2);
    float coreRadius = mix(0.46, 1.38, sizeSelector);

    float core = smoothstep(coreRadius + 0.48, max(0.04, coreRadius * 0.16), dist);
    float halo = exp(-dist * dist / (coreRadius * coreRadius * 6.4)) * (0.11 + 0.22 * sizeSelector);

    float flare = 0.0;
    if (flareAmt > 0.01 && sizeSelector > 0.52) {
      float armH = exp(-abs(delta.y) * 2.6) * exp(-abs(delta.x) * 0.65);
      float armV = exp(-abs(delta.x) * 2.6) * exp(-abs(delta.y) * 0.65);
      flare = (armH + armV) * 0.42 * flareAmt * ((sizeSelector - 0.52) / 0.48);
    }

    float twinkle = 0.76 + 0.24 * sin(u_raw_time * (1.8 + r2 * 3.2) + r1 * 6.2831);
    return (core + halo + flare) * twinkle * brightnessBoost;
  }

  vec3 renderM3Parallax(vec2 px, vec2 uv) {
    vec2 q = vec2(uv.x * 3.8, uv.y * 1.40);
    float adv = -u_phase * 0.13;
    float n1 = fbm(q + vec2(adv, 0.0));
    float n2 = fbm(q * 1.75 + vec2(n1 * 0.90 + adv * 0.5, 2.7));
    float nFine = fbm(q * 3.2 - vec2(adv * 0.6, n2 * 0.5));

    float xClamped = clamp(uv.x * 1.04, 0.0, 1.0);
    float depthTone = smoothstep(0.0, 1.0, u_depth);
    vec3 mutedLeft = u_c_left * 0.74;
    vec3 mutedMid = mix(u_c_left, u_c_mid, 0.55);
    vec3 mutedRight = mix(u_c_mid, u_c_right, 0.45);

    vec3 cL = mix(mutedLeft, u_c_left, depthTone);
    vec3 cM = mix(mutedMid, u_c_mid, depthTone);
    vec3 cR = mix(mutedRight, u_c_right, depthTone);

    vec3 midTone = mix(cL, cM, smoothstep(0.05, 0.58, xClamped));
    vec3 base = mix(midTone, cR, smoothstep(0.42, 1.0, xClamped));

    float nebMask = smoothstep(0.32, 0.84, n2 * 0.72 + nFine * 0.28);
    float nebStrength = mix(0.16, 0.62, depthTone);
    vec3 col = mix(base, u_c_glow, nebMask * nebStrength);

    float bandHeight = mix(3.8, 2.7, depthTone);
    float centerBand = exp(-pow((uv.y - 0.52 + (n1 - 0.5) * 0.24) * bandHeight, 2.0));
    col += u_c_glow * (0.06 + 0.24 * depthTone) * centerBand;

    float vignetteDepth = smoothstep(0.18, 0.78, n1);
    col *= mix(0.92, 0.82, depthTone) + mix(0.10, 0.26, depthTone) * vignetteDepth;

    float farLayer  = cosmosStarLayer(px, vec2(10.0, 10.0), 47.3, u_phase * 6.0,  0.42 + 0.30 * u_depth, 0.0);
    float midMask   = smoothstep(0.15, 0.55, u_depth);
    float midLayer  = cosmosStarLayer(px, vec2(14.5, 13.5), 29.5, u_phase * 14.0, 0.85 * midMask, 0.0);
    float nearMask  = smoothstep(0.42, 0.92, u_depth);
    float flareAmt  = smoothstep(0.62, 1.00, u_depth);
    float nearLayer = cosmosStarLayer(px, vec2(21.0, 17.5), 11.7, u_phase * 25.0, 1.05 * nearMask, flareAmt);

    col += u_c_star * (farLayer * 0.68 + midLayer * 0.85 + nearLayer * 1.05);
    return col;
  }

  void main() {
    vec2 px = v_uv * u_res;
    float r = u_res.y * 0.5;

    vec2 center = u_res * 0.5;
    vec2 halfBox = vec2(u_res.x * 0.5 - r, 0.0);
    vec2 dVec = abs(px - center) - halfBox;
    float capsuleDist = length(max(dVec, 0.0)) - r;
    float capsuleAlpha = 1.0 - smoothstep(-0.75, 0.75, capsuleDist);

    float fillX = u_fill_ratio * u_res.x;
    float fillAlpha = 1.0 - smoothstep(fillX - 1.5, fillX + 1.5, px.x);

    float alpha = capsuleAlpha * fillAlpha;
    if (alpha <= 0.002) {
      discard;
    }

    vec3 col = renderM3Parallax(px, v_uv);

    float rimTop = smoothstep(3.4, 0.0, px.y) * (0.11 + 0.06 * u_depth);
    float rimBot = smoothstep(u_res.y - 3.0, u_res.y, px.y) * 0.11;
    col += vec3(1.0) * rimTop;
    col -= u_c_left * 0.28 * rimBot;

    float nearThumb = exp(-pow(max(0.0, fillX - px.x) / (11.0 + 7.0 * u_depth), 2.0)) * (0.06 + 0.24 * u_depth);
    col += mix(u_c_glow, u_c_star, 0.45) * nearThumb;

    gl_FragColor = vec4(col * alpha, alpha);
  }
`;

interface SliderCanvasRenderer {
  mode: "webgl" | "2d";
  draw: (
    cssW: number,
    cssH: number,
    dpr: number,
    phase: number,
    rawTimeSec: number,
    fillRatio: number,
    depthNorm: number,
    pal: EffortPaletteSpec
  ) => void;
  destroy: () => void;
}

function compileWebGLShader(gl: WebGLRenderingContext, type: number, source: string): WebGLShader | null {
  const sh = gl.createShader(type);
  if (!sh) return null;
  gl.shaderSource(sh, source);
  gl.compileShader(sh);
  if (!gl.getShaderParameter(sh, gl.COMPILE_STATUS)) {
    gl.deleteShader(sh);
    return null;
  }
  return sh;
}

function createM3WebGLRenderer(canvas: HTMLCanvasElement): SliderCanvasRenderer | null {
  const gl = canvas.getContext("webgl", {
    alpha: true,
    antialias: true,
    premultipliedAlpha: true,
    powerPreference: "high-performance"
  });
  if (!gl) return null;

  const vs = compileWebGLShader(gl, gl.VERTEX_SHADER, VERT_SRC);
  const fs = compileWebGLShader(gl, gl.FRAGMENT_SHADER, FRAG_SRC_M3);
  if (!vs || !fs) {
    if (vs) gl.deleteShader(vs);
    if (fs) gl.deleteShader(fs);
    return null;
  }

  const prog = gl.createProgram();
  if (!prog) {
    gl.deleteShader(vs);
    gl.deleteShader(fs);
    return null;
  }
  gl.attachShader(prog, vs);
  gl.attachShader(prog, fs);
  gl.linkProgram(prog);
  if (!gl.getProgramParameter(prog, gl.LINK_STATUS)) {
    gl.deleteProgram(prog);
    gl.deleteShader(vs);
    gl.deleteShader(fs);
    return null;
  }

  const buf = gl.createBuffer();
  gl.bindBuffer(gl.ARRAY_BUFFER, buf);
  gl.bufferData(gl.ARRAY_BUFFER, new Float32Array([-1, -1, 1, -1, -1, 1, 1, 1]), gl.STATIC_DRAW);

  const aPos = gl.getAttribLocation(prog, "a_pos");
  const uRes = gl.getUniformLocation(prog, "u_res");
  const uPhase = gl.getUniformLocation(prog, "u_phase");
  const uRawTime = gl.getUniformLocation(prog, "u_raw_time");
  const uFillRatio = gl.getUniformLocation(prog, "u_fill_ratio");
  const uDepth = gl.getUniformLocation(prog, "u_depth");
  const uCLeft = gl.getUniformLocation(prog, "u_c_left");
  const uCMid = gl.getUniformLocation(prog, "u_c_mid");
  const uCRight = gl.getUniformLocation(prog, "u_c_right");
  const uCGlow = gl.getUniformLocation(prog, "u_c_glow");
  const uCStar = gl.getUniformLocation(prog, "u_c_star");
  const bindShaderProgram = gl.useProgram.bind(gl);

  return {
    mode: "webgl",
    draw(cssW, cssH, dpr, phase, rawTimeSec, fillRatio, depthNorm, pal) {
      const pw = Math.max(1, Math.round(cssW * dpr));
      const ph = Math.max(1, Math.round(cssH * dpr));
      if (canvas.width !== pw || canvas.height !== ph) {
        canvas.width = pw;
        canvas.height = ph;
      }
      gl.viewport(0, 0, pw, ph);
      gl.clearColor(0, 0, 0, 0);
      gl.clear(gl.COLOR_BUFFER_BIT);
      gl.enable(gl.BLEND);
      gl.blendFunc(gl.ONE, gl.ONE_MINUS_SRC_ALPHA);

      bindShaderProgram(prog);
      gl.bindBuffer(gl.ARRAY_BUFFER, buf);
      gl.enableVertexAttribArray(aPos);
      gl.vertexAttribPointer(aPos, 2, gl.FLOAT, false, 0, 0);

      gl.uniform2f(uRes, cssW, cssH);
      gl.uniform1f(uPhase, phase);
      gl.uniform1f(uRawTime, rawTimeSec);
      gl.uniform1f(uFillRatio, fillRatio);
      gl.uniform1f(uDepth, depthNorm);
      gl.uniform3fv(uCLeft, pal.cLeft);
      gl.uniform3fv(uCMid, pal.cMid);
      gl.uniform3fv(uCRight, pal.cRight);
      gl.uniform3fv(uCGlow, pal.cGlow);
      gl.uniform3fv(uCStar, pal.cStar);

      gl.drawArrays(gl.TRIANGLE_STRIP, 0, 4);
    },
    destroy() {
      gl.deleteBuffer(buf);
      gl.deleteProgram(prog);
      gl.deleteShader(vs);
      gl.deleteShader(fs);
    }
  };
}

function createM3Fallback2DRenderer(canvas: HTMLCanvasElement): SliderCanvasRenderer {
  const ctx = canvas.getContext("2d");
  const stars = Array.from({ length: 30 }, (_, i) => ({
    x: ((i * 73 + 19) % 100) / 100,
    y: (((i * 41 + 7) % 82) + 9) / 100,
    r: i % 9 === 0 ? 1.35 : i % 3 === 0 ? 0.85 : 0.52,
    a: 0.42 + ((i * 17) % 52) / 100,
    layer: i % 3,
    sp: i % 3 === 0 ? 0.25 : i % 3 === 1 ? 0.55 : 1.0
  }));

  return {
    mode: "2d",
    draw(cssW, cssH, dpr, phase, _rawTimeSec, fillRatio, depthNorm, pal) {
      if (!ctx) return;
      const pw = Math.max(1, Math.round(cssW * dpr));
      const ph = Math.max(1, Math.round(cssH * dpr));
      if (canvas.width !== pw || canvas.height !== ph) {
        canvas.width = pw;
        canvas.height = ph;
      }
      ctx.save();
      ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
      ctx.clearRect(0, 0, cssW, cssH);

      const fillW = fillRatio * cssW;
      if (fillW > 2) {
        ctx.beginPath();
        ctx.roundRect(0, 0, Math.min(cssW, Math.max(cssH, fillW)), cssH, 999);
        ctx.clip();

        const grad = ctx.createLinearGradient(0, 0, Math.max(cssH, fillW), 0);
        grad.addColorStop(0, pal.fbStops[0]);
        grad.addColorStop(0.55, pal.fbStops[1]);
        grad.addColorStop(1, pal.fbStops[2]);
        ctx.fillStyle = grad;
        ctx.fillRect(0, 0, fillW, cssH);

        for (const s of stars) {
          const layerVis =
            s.layer === 0
              ? 1
              : s.layer === 1
                ? clamp01((depthNorm - 0.15) / 0.4)
                : clamp01((depthNorm - 0.42) / 0.5);
          if (layerVis <= 0.02) continue;
          const sx = ((((s.x - phase * 0.07 * s.sp) % 1) + 1) % 1) * cssW;
          if (sx > fillW) continue;
          ctx.fillStyle = `rgba(255,255,255,${(s.a * layerVis).toFixed(2)})`;
          ctx.beginPath();
          ctx.arc(sx, s.y * cssH, s.r, 0, Math.PI * 2);
          ctx.fill();
        }
      }
      ctx.restore();
    },
    destroy() {}
  };
}

export function EffortKineticSlider({
  value,
  supported,
  defaultEffort,
  onChange
}: {
  value: ReasoningEffort;
  supported?: string[];
  defaultEffort?: string | null;
  onChange: (value: ReasoningEffort) => void;
}): React.ReactElement {
  const { t, known } = useText();
  const { effortPalette } = usePrefs();
  const allowed = useMemo(() => allowedEfforts(supported), [supported]);
  const defaultKey = useMemo(() => pickDefaultEffort(supported, defaultEffort), [supported, defaultEffort]);
  const activeIdx = Math.max(0, allowed.indexOf(value));
  const initialProgress = indexToProgress(activeIdx, allowed.length);

  const railRef = useRef<HTMLDivElement>(null);
  const trackRef = useRef<HTMLDivElement>(null);
  const thumbRef = useRef<HTMLDivElement>(null);
  const canvasRef = useRef<HTMLCanvasElement>(null);
  const onChangeRef = useRef(onChange);
  onChangeRef.current = onChange;

  const paletteSpec = useMemo(() => paletteSpecFor(effortPalette), [effortPalette]);
  const paletteSpecRef = useRef(paletteSpec);
  paletteSpecRef.current = paletteSpec;

  const [dragging, setDragging] = useState(false);
  const [liveIdx, setLiveIdx] = useState(activeIdx);
  const [renderMode, setRenderMode] = useState<"webgl" | "2d">("webgl");

  const dragStateRef = useRef({
    isDragging: false,
    visualProgress: initialProgress,
    targetProgress: initialProgress,
    lastCrossedIdx: activeIdx,
    settleRafId: 0,
    simPhase: 0.8,
    smoothSpeed: speedForNorm(initialProgress)
  });

  const paintThumbDom = useCallback(() => {
    const track = trackRef.current;
    const thumb = thumbRef.current;
    if (!track || !thumb) return;
    const ds = dragStateRef.current;
    const p = clamp01(ds.visualProgress);
    const curIdx = ds.isDragging ? progressToIndex(p, allowed.length) : progressToIndex(ds.targetProgress, allowed.length);
    if (ds.lastCrossedIdx !== curIdx) {
      ds.lastCrossedIdx = curIdx;
      setLiveIdx(curIdx);
    }
    const w = track.getBoundingClientRect().width || 248;
    const thumbSize = 32;
    const x = p * Math.max(0, w - thumbSize);
    thumb.style.transform = `translate3d(${x.toFixed(2)}px, 0, 0)`;
  }, [allowed.length]);

  const animateToDetent = useCallback(
    (targetIdx: number, emitChange: boolean) => {
      const ds = dragStateRef.current;
      if (ds.settleRafId) {
        cancelAnimationFrame(ds.settleRafId);
        ds.settleRafId = 0;
      }
      const clampedIdx = Math.max(0, Math.min(Math.max(0, allowed.length - 1), targetIdx));
      const targetP = indexToProgress(clampedIdx, allowed.length);
      const fromP = ds.visualProgress;
      ds.targetProgress = targetP;
      ds.lastCrossedIdx = clampedIdx;
      setLiveIdx(clampedIdx);

      if (emitChange && allowed[clampedIdx]) {
        onChangeRef.current(allowed[clampedIdx]);
      }

      if (Math.abs(targetP - fromP) < 0.001) {
        ds.visualProgress = targetP;
        paintThumbDom();
        return;
      }

      const startTs = performance.now();
      const duration = 110;
      const step = (now: number) => {
        const elapsed = clamp01((now - startTs) / duration);
        ds.visualProgress = fromP + (targetP - fromP) * easeOutCubic(elapsed);
        paintThumbDom();
        if (elapsed < 1 && !ds.isDragging) {
          ds.settleRafId = requestAnimationFrame(step);
        } else {
          ds.visualProgress = targetP;
          ds.settleRafId = 0;
          paintThumbDom();
        }
      };
      ds.settleRafId = requestAnimationFrame(step);
    },
    [allowed, paintThumbDom]
  );

  useEffect(() => {
    const ds = dragStateRef.current;
    if (ds.isDragging) return;
    const nextP = indexToProgress(activeIdx, allowed.length);
    ds.targetProgress = nextP;
    ds.lastCrossedIdx = activeIdx;
    setLiveIdx(activeIdx);
    if (Math.abs(ds.visualProgress - nextP) > 0.002) {
      animateToDetent(activeIdx, false);
    } else {
      ds.visualProgress = nextP;
      paintThumbDom();
    }
  }, [activeIdx, allowed.length, animateToDetent, paintThumbDom]);

  useEffect(() => {
    const canvas = canvasRef.current;
    if (!canvas) return;
    const renderer = createM3WebGLRenderer(canvas) ?? createM3Fallback2DRenderer(canvas);
    setRenderMode(renderer.mode);

    let rafId = 0;
    let lastTs = performance.now();

    const renderFrame = (nowMs: number) => {
      const dt = Math.min(0.05, Math.max(0, (nowMs - lastTs) * 0.001));
      lastTs = nowMs;
      const track = trackRef.current;
      const ds = dragStateRef.current;
      const p = clamp01(ds.visualProgress);
      const reduced = motionReduced();

      const targetSpd = speedForNorm(p);
      ds.smoothSpeed += (targetSpd - ds.smoothSpeed) * (1 - Math.exp(-dt * 12));
      if (!reduced) ds.simPhase += dt * ds.smoothSpeed;

      if (track) {
        const rect = track.getBoundingClientRect();
        const w = rect.width || 248;
        const h = rect.height || 28;
        const dpr = Math.min(window.devicePixelRatio || 1, 2);
        const thumbSize = 32;
        const thumbCenterPx = p * Math.max(0, w - thumbSize) + thumbSize * 0.5;
        const fillRatio = Math.min(1, (thumbCenterPx + 4) / Math.max(1, w));
        renderer.draw(w, h, dpr, ds.simPhase, reduced ? 1.2 : nowMs * 0.001, fillRatio, p, paletteSpecRef.current);
      }

      rafId = requestAnimationFrame(renderFrame);
    };

    paintThumbDom();
    rafId = requestAnimationFrame(renderFrame);
    return () => {
      if (rafId) cancelAnimationFrame(rafId);
      if (dragStateRef.current.settleRafId) cancelAnimationFrame(dragStateRef.current.settleRafId);
      renderer.destroy();
    };
  }, [paintThumbDom]);

  const clientXToMagneticProgress = (clientX: number): number => {
    const track = trackRef.current;
    if (!track) return 0;
    const rect = track.getBoundingClientRect();
    const thumbSize = 32;
    const usable = Math.max(1, rect.width - thumbSize);
    const raw = clamp01((clientX - rect.left - thumbSize * 0.5) / usable);
    return applySoftMagnetic(raw, allowed.length);
  };

  const singleOnly = allowed.length <= 1;
  const displayIdx = Math.min(allowed.length - 1, Math.max(0, liveIdx));
  const currentEffort = allowed[displayIdx];
  const progress = indexToProgress(displayIdx, allowed.length);

  return (
    <div className="effort-slider" style={{ "--effort": progress } as React.CSSProperties}>
      <div
        ref={railRef}
        className="effort-kinetic-rail"
        role="slider"
        tabIndex={singleOnly ? -1 : 0}
        data-dragging={dragging || undefined}
        data-single={singleOnly || undefined}
        aria-label={t("思考深度")}
        aria-valuemin={0}
        aria-valuemax={Math.max(0, allowed.length - 1)}
        aria-valuenow={displayIdx}
        aria-valuetext={known(effortLabel(currentEffort))}
        onPointerDown={(e) => {
          if (singleOnly) return;
          if (e.button !== 0 && e.pointerType === "mouse") return;
          const ds = dragStateRef.current;
          if (ds.settleRafId) {
            cancelAnimationFrame(ds.settleRafId);
            ds.settleRafId = 0;
          }
          ds.isDragging = true;
          setDragging(true);
          try {
            railRef.current?.setPointerCapture(e.pointerId);
          } catch {
            // RATIONALE: synthetic pointer events in automated smokes may lack an active pointerId.
          }
          const p = clientXToMagneticProgress(e.clientX);
          ds.visualProgress = p;
          ds.targetProgress = p;
          paintThumbDom();
          railRef.current?.focus({ preventScroll: true });
        }}
        onPointerMove={(e) => {
          const ds = dragStateRef.current;
          if (!ds.isDragging) return;
          const p = clientXToMagneticProgress(e.clientX);
          ds.visualProgress = p;
          ds.targetProgress = p;
          paintThumbDom();
        }}
        onPointerUp={(e) => {
          const ds = dragStateRef.current;
          if (!ds.isDragging) return;
          ds.isDragging = false;
          setDragging(false);
          try {
            if (railRef.current?.hasPointerCapture(e.pointerId)) {
              railRef.current.releasePointerCapture(e.pointerId);
            }
          } catch {
            // RATIONALE: synthetic pointer events in automated smokes may lack an active pointerId.
          }
          animateToDetent(progressToIndex(ds.visualProgress, allowed.length), true);
        }}
        onPointerCancel={() => {
          const ds = dragStateRef.current;
          if (!ds.isDragging) return;
          ds.isDragging = false;
          setDragging(false);
          animateToDetent(progressToIndex(ds.visualProgress, allowed.length), true);
        }}
        onKeyDown={(e) => {
          if (singleOnly) return;
          let nextIdx = liveIdx;
          if (e.key === "ArrowRight" || e.key === "ArrowUp") nextIdx = Math.min(allowed.length - 1, liveIdx + 1);
          else if (e.key === "ArrowLeft" || e.key === "ArrowDown") nextIdx = Math.max(0, liveIdx - 1);
          else if (e.key === "Home") nextIdx = 0;
          else if (e.key === "End") nextIdx = allowed.length - 1;
          else return;
          e.preventDefault();
          animateToDetent(nextIdx, true);
        }}
      >
        <div ref={trackRef} className="effort-track">
          <i aria-hidden="true" className="effort-track-fill" />
          <canvas
            ref={canvasRef}
            className="effort-canvas"
            data-effort-palette={effortPalette}
            data-render-mode={renderMode}
          />
        </div>
        <div ref={thumbRef} className="effort-thumb" data-testid="effort-slider-thumb" />
      </div>

      <div className="effort-ticks">
        {allowed.map((effortKey, idx) => {
          const active = idx === displayIdx;
          const isDefault = effortKey === defaultKey && allowed.length > 1;
          return (
            <button
              key={effortKey}
              type="button"
              className="effort-tick-btn"
              data-on={active}
              title={isDefault ? t("{label}（默认）", { label: known(effortLabel(effortKey)) }) : known(effortLabel(effortKey))}
              onClick={() => {
                dragStateRef.current.isDragging = false;
                setDragging(false);
                animateToDetent(idx, true);
              }}
            >
              <span>{known(effortLabel(effortKey))}</span>
              {isDefault && <i className="effort-default-dot" aria-hidden="true" />}
            </button>
          );
        })}
      </div>
    </div>
  );
}
