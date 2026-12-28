export type LumicoreMode = "idle" | "happy" | "working";

export interface LumicoreSpec {
  shape: number;
  color: string;
  phase: number;
}

export const LUMICORE_SHAPES = [
  { key: "orb", label: "润石" },
  { key: "cube", label: "润方" },
  { key: "capsule", label: "智舱" },
  { key: "torus", label: "环核" },
  { key: "dome", label: "穹顶" },
  { key: "prism", label: "棱芯" },
  { key: "crystal", label: "八面体" },
  { key: "helix", label: "双核" },
  { key: "wedge", label: "飞翼" },
  { key: "halo", label: "冠核" }
] as const;

export function resolveLumicoreSpec(
  botId: string,
  appearance?: { shape?: string; accent_color?: string } | null
): LumicoreSpec {
  let hash = 0;
  for (const ch of botId) hash = (hash * 31 + ch.charCodeAt(0)) >>> 0;
  const known = LUMICORE_SHAPES.findIndex((s) => s.key === appearance?.shape);
  const color = appearance?.accent_color ?? "";
  return {
    shape: known >= 0 ? known : hash % LUMICORE_SHAPES.length,
    color: /^#[0-9a-fA-F]{6}$/.test(color) ? color : "#2563EB",
    phase: (hash % 628) / 100
  };
}

type Vec2 = [number, number];
type Vec3 = [number, number, number];
type ProjPt = [number, number, number, number];

interface ShellBase {
  id: number;
  visorOffset: Vec2;
  visorHalf: Vec2;
  frontZ: number;
  visor3d: Vec3[];
  backRing3d: Vec3[];
}

type ShellGeometry =
  | (ShellBase & { kind: "ellipsoid"; center: Vec3; radii: Vec3 })
  | (ShellBase & { kind: "convex"; pts: Vec3[] })
  | (ShellBase & { kind: "dualEllipsoid"; centerL: Vec3; centerR: Vec3; radii: Vec3; ptsC: Vec3[] })
  | (ShellBase & { kind: "torus"; ringPts: Vec3[]; ringThickness: number; podPts: Vec3[] })
  | (ShellBase & { kind: "haloEllipsoid"; center: Vec3; radii: Vec3; ringPts: Vec3[]; ringThickness: number });

type DistributiveOmit<T, K extends PropertyKey> = T extends unknown ? Omit<T, K> : never;
type RawShellSpec = DistributiveOmit<ShellGeometry, "visor3d" | "backRing3d">;

function roundedRectRing(hw: number, hh: number, r: number, segPerCorner: number): Vec2[] {
  const pts: Vec2[] = [];
  const rad = Math.min(r, hw, hh);
  const ix = hw - rad;
  const iy = hh - rad;
  const corners: Array<[number, number, number]> = [
    [ix, iy, 0],
    [-ix, iy, Math.PI * 0.5],
    [-ix, -iy, Math.PI],
    [ix, -iy, Math.PI * 1.5],
  ];
  for (let c = 0; c < 4; c++) {
    const [cx, cy, a0] = corners[c];
    for (let i = 0; i <= segPerCorner; i++) {
      const a = a0 + (i / segPerCorner) * (Math.PI * 0.5);
      pts.push([cx + Math.cos(a) * rad, cy + Math.sin(a) * rad]);
    }
  }
  return pts;
}

function roundedPolyRing(vertices: Vec2[], cornerRad: number, segPerCorner: number): Vec2[] {
  const pts: Vec2[] = [];
  const n = vertices.length;
  for (let i = 0; i < n; i++) {
    const prev = vertices[(i - 1 + n) % n];
    const cur = vertices[i];
    const next = vertices[(i + 1) % n];
    let dx1 = prev[0] - cur[0];
    let dy1 = prev[1] - cur[1];
    let dx2 = next[0] - cur[0];
    let dy2 = next[1] - cur[1];
    const l1 = Math.hypot(dx1, dy1) || 1;
    const l2 = Math.hypot(dx2, dy2) || 1;
    dx1 /= l1;
    dy1 /= l1;
    dx2 /= l2;
    dy2 /= l2;
    const r1x = cur[0] + dx1 * cornerRad;
    const r1y = cur[1] + dy1 * cornerRad;
    const r2x = cur[0] + dx2 * cornerRad;
    const r2y = cur[1] + dy2 * cornerRad;
    for (let s = 0; s <= segPerCorner; s++) {
      const t = s / segPerCorner;
      const omt = 1 - t;
      pts.push([
        omt * omt * r1x + 2 * omt * t * cur[0] + t * t * r2x,
        omt * omt * r1y + 2 * omt * t * cur[1] + t * t * r2y,
      ]);
    }
  }
  return pts;
}

function buildExtrudedCloud(ring2d: Vec2[], zLayers: number[], radiusScales: number[]): Vec3[] {
  const cloud: Vec3[] = [];
  for (let l = 0; l < zLayers.length; l++) {
    const z = zLayers[l];
    const sc = radiusScales[l];
    for (let i = 0; i < ring2d.length; i++) {
      cloud.push([ring2d[i][0] * sc, ring2d[i][1] * sc, z]);
    }
  }
  return cloud;
}

const SHELLS: ShellGeometry[] = (() => {
  const zBevel = [-0.31, -0.24, -0.14, 0.0, 0.14, 0.24, 0.31];
  const sBevel = [0.72, 0.86, 0.96, 1.0, 0.96, 0.86, 0.72];

  const domeRing: Vec2[] = [];
  for (let i = 0; i <= 24; i++) {
    const a = (i / 24) * Math.PI;
    domeRing.push([Math.cos(a) * 0.59, Math.sin(a) * 0.57 + 0.08]);
  }
  domeRing.push([-0.59, -0.34], [-0.48, -0.51], [0.48, -0.51], [0.59, -0.34]);

  const torusRing: Vec3[] = [];
  for (let i = 0; i < 64; i++) {
    const a = (i / 64) * Math.PI * 2;
    torusRing.push([Math.cos(a) * 0.62, Math.sin(a) * 0.62, 0]);
  }

  const octaVerts: Vec2[] = [];
  for (let i = 0; i < 8; i++) {
    const a = (i * Math.PI) / 4 + Math.PI / 8;
    octaVerts.push([Math.cos(a) * 0.66, Math.sin(a) * 0.66]);
  }

  const haloRing: Vec3[] = [];
  for (let i = 0; i < 56; i++) {
    const a = (i / 56) * Math.PI * 2;
    haloRing.push([Math.cos(a) * 0.38, 0.55 + Math.sin(a) * 0.1, Math.sin(a) * 0.36]);
  }

  const raw: RawShellSpec[] = [
    {
      id: 0,
      kind: "ellipsoid",
      center: [0, 0, 0],
      radii: [0.68, 0.59, 0.5],
      visorOffset: [0, 0],
      visorHalf: [0.35, 0.21],
      frontZ: 0.48,
    },
    {
      id: 1,
      kind: "convex",
      visorOffset: [0, 0],
      visorHalf: [0.34, 0.21],
      frontZ: 0.42,
      pts: buildExtrudedCloud(
        roundedRectRing(0.62, 0.59, 0.27, 8),
        [-0.36, -0.28, -0.17, 0, 0.17, 0.28, 0.36],
        [0.72, 0.87, 0.96, 1.0, 0.96, 0.87, 0.72],
      ),
    },
    {
      id: 2,
      kind: "convex",
      visorOffset: [0, 0],
      visorHalf: [0.36, 0.21],
      frontZ: 0.41,
      pts: buildExtrudedCloud(
        roundedRectRing(0.73, 0.49, 0.49, 10),
        [-0.35, -0.26, -0.15, 0, 0.15, 0.26, 0.35],
        [0.73, 0.87, 0.96, 1.0, 0.96, 0.87, 0.73],
      ),
    },
    {
      id: 3,
      kind: "torus",
      visorOffset: [0, 0],
      visorHalf: [0.33, 0.2],
      frontZ: 0.26,
      ringPts: torusRing,
      ringThickness: 0.26,
      podPts: buildExtrudedCloud(
        roundedRectRing(0.36, 0.24, 0.24, 8),
        [-0.21, -0.12, 0, 0.12, 0.21],
        [0.79, 0.94, 1.0, 0.94, 0.79],
      ),
    },
    {
      id: 4,
      kind: "convex",
      visorOffset: [0, 0.03],
      visorHalf: [0.34, 0.2],
      frontZ: 0.4,
      pts: buildExtrudedCloud(
        roundedPolyRing(domeRing, 0.08, 3),
        [-0.35, -0.26, -0.15, 0, 0.15, 0.26, 0.35],
        [0.74, 0.88, 0.96, 1.0, 0.96, 0.88, 0.74],
      ),
    },
    {
      id: 5,
      kind: "convex",
      visorOffset: [0, -0.1],
      visorHalf: [0.31, 0.19],
      frontZ: 0.36,
      pts: buildExtrudedCloud(
        roundedPolyRing([[0.0, 0.66], [-0.64, -0.46], [0.64, -0.46]], 0.22, 8),
        zBevel,
        sBevel,
      ),
    },
    {
      id: 6,
      kind: "convex",
      visorOffset: [0, 0],
      visorHalf: [0.33, 0.2],
      frontZ: 0.38,
      pts: buildExtrudedCloud(roundedPolyRing(octaVerts, 0.11, 5), zBevel, sBevel),
    },
    {
      id: 7,
      kind: "dualEllipsoid",
      centerL: [-0.24, 0, 0],
      centerR: [0.24, 0, 0],
      radii: [0.45, 0.46, 0.41],
      ptsC: buildExtrudedCloud(
        roundedRectRing(0.28, 0.35, 0.08, 4),
        [-0.26, -0.14, 0, 0.14, 0.26],
        [0.8, 0.93, 1.0, 0.93, 0.8],
      ),
      visorOffset: [0, 0],
      visorHalf: [0.35, 0.2],
      frontZ: 0.4,
    },
    {
      id: 8,
      kind: "convex",
      visorOffset: [0, 0.02],
      visorHalf: [0.34, 0.2],
      frontZ: 0.38,
      pts: buildExtrudedCloud(
        roundedPolyRing([[-0.65, 0.48], [-0.5, -0.46], [0.5, -0.46], [0.65, 0.48]], 0.16, 6),
        zBevel,
        sBevel,
      ),
    },
    {
      id: 9,
      kind: "haloEllipsoid",
      center: [0, -0.14, 0],
      radii: [0.57, 0.54, 0.48],
      ringPts: haloRing,
      ringThickness: 0.12,
      visorOffset: [0, -0.14],
      visorHalf: [0.32, 0.19],
      frontZ: 0.45,
    },
  ];

  return raw.map((item) => {
    const [vx, vy] = item.visorOffset;
    const [hw, hh] = item.visorHalf;
    const visor3d: Vec3[] = roundedRectRing(hw, hh, hh, 6).map(([x, y]) => [
      x + vx,
      y + vy,
      item.frontZ,
    ]);
    const backRing3d: Vec3[] = [];
    for (let i = 0; i < 28; i++) {
      const a = (i / 28) * Math.PI * 2;
      backRing3d.push([Math.cos(a) * 0.2 + vx, Math.sin(a) * 0.2 + vy, -item.frontZ]);
    }
    return { ...item, visor3d, backRing3d } as ShellGeometry;
  });
})();

function convexHull2D(points: ProjPt[]): ProjPt[] {
  const pts = points.slice().sort((a, b) => (a[0] !== b[0] ? a[0] - b[0] : a[1] - b[1]));
  const n = pts.length;
  if (n <= 2) return pts;
  const cross = (o: ProjPt, a: ProjPt, b: ProjPt) =>
    (a[0] - o[0]) * (b[1] - o[1]) - (a[1] - o[1]) * (b[0] - o[0]);
  const lower: ProjPt[] = [];
  for (let i = 0; i < n; i++) {
    while (lower.length >= 2 && cross(lower[lower.length - 2], lower[lower.length - 1], pts[i]) <= 0) {
      lower.pop();
    }
    lower.push(pts[i]);
  }
  const upper: ProjPt[] = [];
  for (let i = n - 1; i >= 0; i--) {
    while (upper.length >= 2 && cross(upper[upper.length - 2], upper[upper.length - 1], pts[i]) <= 0) {
      upper.pop();
    }
    upper.push(pts[i]);
  }
  lower.pop();
  upper.pop();
  return lower.concat(upper);
}

function traceSmoothClosedPath(ctx: CanvasRenderingContext2D, poly: ProjPt[]): void {
  const n = poly.length;
  if (n < 3) return;
  const mx0 = (poly[n - 1][0] + poly[0][0]) * 0.5;
  const my0 = (poly[n - 1][1] + poly[0][1]) * 0.5;
  ctx.beginPath();
  ctx.moveTo(mx0, my0);
  for (let i = 0; i < n; i++) {
    const p = poly[i];
    const next = poly[(i + 1) % n];
    ctx.quadraticCurveTo(p[0], p[1], (p[0] + next[0]) * 0.5, (p[1] + next[1]) * 0.5);
  }
  ctx.closePath();
}

function makeTransform(
  yaw: number,
  pitch: number,
  roll: number,
  scale: number,
  cx: number,
  cy: number,
  sizePx: number,
) {
  const cyaw = Math.cos(yaw);
  const syaw = Math.sin(yaw);
  const cp = Math.cos(pitch);
  const sp = Math.sin(pitch);
  const cr = Math.cos(roll);
  const sr = Math.sin(roll);
  const unit = sizePx * 0.5 * scale;
  const camD = 3.6;

  const m00 = cyaw * cr - syaw * sp * sr;
  const m01 = -cp * sr;
  const m02 = syaw * cr + cyaw * sp * sr;

  const m10 = -(cyaw * sr + syaw * sp * cr);
  const m11 = -(cp * cr);
  const m12 = -(syaw * sr - cyaw * sp * cr);

  const m20 = -syaw * cp;
  const m21 = sp;
  const m22 = cyaw * cp;

  return {
    projPoint(x: number, y: number, z: number): ProjPt {
      const x3 = m00 * x + m01 * y + m02 * z;
      const syRel = m10 * x + m11 * y + m12 * z;
      const z2 = m20 * x + m21 * y + m22 * z;
      const persp = camD / (camD - z2);
      return [cx + x3 * unit * persp, cy + syRel * unit * persp, z2, persp];
    },
    traceEllipsoid(ctx: CanvasRenderingContext2D, center: Vec3, radii: Vec3): void {
      const [sx, sy, _z, persp] = this.projPoint(center[0], center[1], center[2]);
      const [rx, ry, rz] = radii;
      const a00 = m00 * rx;
      const a01 = m01 * ry;
      const a02 = m02 * rz;
      const a10 = m10 * rx;
      const a11 = m11 * ry;
      const a12 = m12 * rz;
      const a = a00 * a00 + a01 * a01 + a02 * a02;
      const b = a00 * a10 + a01 * a11 + a02 * a12;
      const c = a10 * a10 + a11 * a11 + a12 * a12;
      const avg = 0.5 * (a + c);
      const disc = Math.sqrt(Math.max(0, 0.25 * (a - c) * (a - c) + b * b));
      const r1 = Math.sqrt(Math.max(0, avg + disc)) * unit * persp;
      const r2 = Math.sqrt(Math.max(0, avg - disc)) * unit * persp;
      const theta = 0.5 * Math.atan2(2 * b, a - c);
      ctx.beginPath();
      ctx.ellipse(sx, sy, r1, r2, theta, 0, Math.PI * 2);
    },
    frontNormalZ(): number {
      return cyaw * cp;
    },
  };
}

function hexLum(hex: string): number {
  const clean = hex.replace("#", "");
  const n = parseInt(clean, 16);
  const r = ((n >> 16) & 255) / 255;
  const g = ((n >> 8) & 255) / 255;
  const b = (n & 255) / 255;
  return r * 0.299 + g * 0.587 + b * 0.114;
}

function isStudioDarkMode(): boolean {
  if (typeof document === "undefined") return false;
  const meta = document.querySelector('meta[name="color-scheme"]')?.getAttribute("content");
  if (meta === "dark") return true;
  if (meta === "light") return false;
  return typeof window !== "undefined" && window.matchMedia("(prefers-color-scheme: dark)").matches;
}

function strokeRingSegments(
  ctx: CanvasRenderingContext2D,
  ringPts3d: Vec3[],
  tr: ReturnType<typeof makeTransform>,
  widthPx: number,
  color: string,
  zCondition: (zMid: number) => boolean,
): void {
  const n = ringPts3d.length;
  const proj = ringPts3d.map(([x, y, z]) => tr.projPoint(x, y, z));
  ctx.strokeStyle = color;
  ctx.lineCap = "round";
  ctx.lineJoin = "round";
  for (let i = 0; i < n; i++) {
    const p0 = proj[i];
    const p1 = proj[(i + 1) % n];
    const zMid = (p0[2] + p1[2]) * 0.5;
    if (!zCondition(zMid)) continue;
    const perspAvg = (p0[3] + p1[3]) * 0.5;
    ctx.lineWidth = Math.max(1.2, widthPx * perspAvg);
    ctx.beginPath();
    ctx.moveTo(p0[0], p0[1]);
    ctx.lineTo(p1[0], p1[1]);
    ctx.stroke();
  }
}

export interface DrawOpts {
  shape: number;
  color: string;
  yaw: number;
  pitch: number;
  roll: number;
  blink: number;
  scale: number;
  happy: boolean;
  pulse: number;
  lookX: number;
  lookY: number;
}

function drawVisorAndEyes(
  ctx: CanvasRenderingContext2D,
  sh: ShellGeometry,
  tr: ReturnType<typeof makeTransform>,
  opts: DrawOpts,
  sizePx: number,
  skipVisorFill: boolean,
): void {
  if (tr.frontNormalZ() <= 0.04) return;

  const visorProj = sh.visor3d.map(([x, y, z]) => tr.projPoint(x, y, z));
  traceSmoothClosedPath(ctx, visorProj);
  if (!skipVisorFill) {
    ctx.fillStyle = "#111318";
    ctx.fill();
  }

  ctx.save();
  ctx.clip();

  const [vx, vy] = sh.visorOffset;
  const fz = sh.frontZ;
  const lookShiftX = opts.lookX * 0.115;
  const lookShiftY = opts.lookY * 0.072;
  const eyeColor =
    opts.pulse > 0.05
      ? Math.sin(opts.pulse * Math.PI * 0.5) > 0.4
        ? "#7DD3FC"
        : "#FFFFFF"
      : "#FFFFFF";

  const gap = sh.id === 3 ? 0.115 : 0.135;
  const rx = (sh.id === 3 ? 0.042 : 0.048) * (1 + opts.pulse * 0.14);
  const ry = Math.max(0.012, 0.082 * opts.blink);

  ctx.fillStyle = eyeColor;
  ctx.strokeStyle = eyeColor;
  ctx.lineCap = "round";
  ctx.lineJoin = "round";

  for (let s = -1; s <= 1; s += 2) {
    const ex = vx + s * gap + lookShiftX;
    const ey = vy + lookShiftY;
    if (opts.happy) {
      const arcPts: ProjPt[] = [];
      const radX = rx * 1.45;
      const radY = 0.075;
      for (let k = 0; k <= 10; k++) {
        const a = (k / 10) * Math.PI;
        arcPts.push(tr.projPoint(ex + Math.cos(a) * radX, ey - 0.02 + Math.sin(a) * radY, fz));
      }
      ctx.lineWidth = Math.max(1.5, sizePx * 0.025 * (arcPts[5]?.[3] ?? 1));
      ctx.beginPath();
      ctx.moveTo(arcPts[0][0], arcPts[0][1]);
      for (let k = 1; k < arcPts.length; k++) {
        ctx.lineTo(arcPts[k][0], arcPts[k][1]);
      }
      ctx.stroke();
    } else {
      const eyePts = roundedRectRing(rx, ry, rx, 5).map(([px, py]) =>
        tr.projPoint(ex + px, ey + py, fz),
      );
      traceSmoothClosedPath(ctx, eyePts);
      ctx.fill();
    }
  }

  ctx.restore();
}

function drawBackEmblem(
  ctx: CanvasRenderingContext2D,
  sh: ShellGeometry,
  tr: ReturnType<typeof makeTransform>,
  sizePx: number,
  strokeColor: string,
): void {
  if (tr.frontNormalZ() >= -0.08 || sh.id === 3) return;
  const pts = sh.backRing3d.map(([x, y, z]) => tr.projPoint(x, y, z));
  traceSmoothClosedPath(ctx, pts);
  ctx.strokeStyle = strokeColor;
  ctx.lineWidth = Math.max(1.2, sizePx * 0.018);
  ctx.stroke();
}

export function renderLumicoreCanvas(
  canvas: HTMLCanvasElement,
  cssSize: number,
  opts: DrawOpts,
): void {
  const ctx = canvas.getContext("2d");
  if (!ctx) return;

  const dpr = Math.min(typeof window !== "undefined" ? window.devicePixelRatio || 1 : 1, 2);
  const need = Math.max(1, Math.round(cssSize * dpr));
  if (canvas.width !== need || canvas.height !== need) {
    canvas.width = need;
    canvas.height = need;
  }

  ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
  ctx.clearRect(0, 0, cssSize, cssSize);

  const sh = SHELLS[opts.shape] ?? SHELLS[0];
  const tr = makeTransform(
    opts.yaw,
    opts.pitch,
    opts.roll,
    opts.scale,
    cssSize * 0.5,
    cssSize * 0.5,
    cssSize,
  );

  const dark = isStudioDarkMode();
  const lum = hexLum(opts.color);
  let hairline: string | null = null;
  if (lum > 0.76 && !dark) {
    hairline = "rgba(0,0,0,0.16)";
  } else if (lum < 0.22 && dark) {
    hairline = "rgba(255,255,255,0.22)";
  }

  const fillSmoothHull = (pts3d: Vec3[], fillColor: string, outlineColor: string | null) => {
    const hull = convexHull2D(pts3d.map(([x, y, z]) => tr.projPoint(x, y, z)));
    traceSmoothClosedPath(ctx, hull);
    if (outlineColor) {
      ctx.strokeStyle = outlineColor;
      ctx.lineWidth = 1.4;
      ctx.lineJoin = "round";
      ctx.stroke();
    }
    ctx.fillStyle = fillColor;
    ctx.fill();
  };

  if (sh.kind === "ellipsoid") {
    tr.traceEllipsoid(ctx, sh.center, sh.radii);
    if (hairline) {
      ctx.strokeStyle = hairline;
      ctx.lineWidth = 1.4;
      ctx.stroke();
    }
    ctx.fillStyle = opts.color;
    ctx.fill();
    drawBackEmblem(ctx, sh, tr, cssSize, "rgba(0,0,0,0.12)");
    drawVisorAndEyes(ctx, sh, tr, opts, cssSize, false);
  } else if (sh.kind === "convex") {
    fillSmoothHull(sh.pts, opts.color, hairline);
    drawBackEmblem(ctx, sh, tr, cssSize, "rgba(0,0,0,0.12)");
    drawVisorAndEyes(ctx, sh, tr, opts, cssSize, false);
  } else if (sh.kind === "dualEllipsoid") {
    const hC = convexHull2D(sh.ptsC.map(([x, y, z]) => tr.projPoint(x, y, z)));
    if (hairline) {
      ctx.strokeStyle = hairline;
      ctx.lineWidth = 1.6;
      ctx.lineJoin = "round";
      tr.traceEllipsoid(ctx, sh.centerL, sh.radii);
      ctx.stroke();
      traceSmoothClosedPath(ctx, hC);
      ctx.stroke();
      tr.traceEllipsoid(ctx, sh.centerR, sh.radii);
      ctx.stroke();
    }
    ctx.fillStyle = opts.color;
    tr.traceEllipsoid(ctx, sh.centerL, sh.radii);
    ctx.fill();
    traceSmoothClosedPath(ctx, hC);
    ctx.fill();
    tr.traceEllipsoid(ctx, sh.centerR, sh.radii);
    ctx.fill();
    drawBackEmblem(ctx, sh, tr, cssSize, "rgba(0,0,0,0.12)");
    drawVisorAndEyes(ctx, sh, tr, opts, cssSize, false);
  } else if (sh.kind === "torus") {
    const ringPx = cssSize * 0.45 * opts.scale * sh.ringThickness;
    if (hairline) {
      strokeRingSegments(ctx, sh.ringPts, tr, ringPx + 1.6, hairline, (z) => z < 0.02);
    }
    strokeRingSegments(ctx, sh.ringPts, tr, ringPx, opts.color, (z) => z < 0.02);

    fillSmoothHull(sh.podPts, "#111318", null);
    drawVisorAndEyes(ctx, sh, tr, opts, cssSize, true);

    if (hairline) {
      strokeRingSegments(ctx, sh.ringPts, tr, ringPx + 1.6, hairline, (z) => z >= -0.02);
    }
    strokeRingSegments(ctx, sh.ringPts, tr, ringPx, opts.color, (z) => z >= -0.02);
  } else if (sh.kind === "haloEllipsoid") {
    const ringPx = cssSize * 0.45 * opts.scale * sh.ringThickness;
    if (hairline) {
      strokeRingSegments(ctx, sh.ringPts, tr, ringPx + 1.4, hairline, (z) => z < 0.0);
    }
    strokeRingSegments(ctx, sh.ringPts, tr, ringPx, opts.color, (z) => z < 0.0);

    tr.traceEllipsoid(ctx, sh.center, sh.radii);
    if (hairline) {
      ctx.strokeStyle = hairline;
      ctx.lineWidth = 1.4;
      ctx.stroke();
    }
    ctx.fillStyle = opts.color;
    ctx.fill();
    drawBackEmblem(ctx, sh, tr, cssSize, "rgba(0,0,0,0.12)");
    drawVisorAndEyes(ctx, sh, tr, opts, cssSize, false);

    if (hairline) {
      strokeRingSegments(ctx, sh.ringPts, tr, ringPx + 1.4, hairline, (z) => z >= -0.02);
    }
    strokeRingSegments(ctx, sh.ringPts, tr, ringPx, opts.color, (z) => z >= -0.02);
  }
}
