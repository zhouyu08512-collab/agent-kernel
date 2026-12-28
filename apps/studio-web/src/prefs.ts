export const ACCENTS = ["ink", "blue", "green", "violet", "orange"] as const;
export const AVATAR_SIZES = [24, 28, 32] as const;

export const THEME_PRESETS = ["grok-build", "codex-paper"] as const;
export const EFFORT_PALETTES = ["obsidian-mono", "cosmos-violet", "solar-amber"] as const;
export const UI_FONTS = ["system", "inter", "mono"] as const;
export const CONTENT_FONTS = ["same", "sans", "mono"] as const;
export const MOTION_CHOICES = ["system", "on", "off"] as const;
export const FONT_WEIGHTS = ["regular", "medium"] as const;
export const FONT_SIZES = {
  uiFontSize: { min: 12, max: 18, step: 1 },
  contentFontSize: { min: 12, max: 20, step: 0.5 },
  codeFontSize: { min: 11, max: 16, step: 0.5 }
} as const;

export interface Prefs {
  lang: "zh" | "en";
  sendKey: "enter" | "mod_enter";
  busyAction: "queue" | "steer";
  rightRail: boolean;
  accent: (typeof ACCENTS)[number];
  avatarSize: (typeof AVATAR_SIZES)[number];
  themePreset: (typeof THEME_PRESETS)[number];
  effortPalette: (typeof EFFORT_PALETTES)[number];
  bgLight: string;
  bgDark: string;
  inkLight: string;
  inkDark: string;
  uiFont: (typeof UI_FONTS)[number];
  uiFontSize: number;
  contentFontSize: number;
  codeFontSize: number;
  reduceMotion: (typeof MOTION_CHOICES)[number];
  fontWeight: (typeof FONT_WEIGHTS)[number];
  contentFont: (typeof CONTENT_FONTS)[number];
}

export const DEFAULT_PREFS: Prefs = {
  lang: "zh",
  sendKey: "enter",
  busyAction: "queue",
  rightRail: true,
  accent: "ink",
  avatarSize: 28,
  themePreset: "grok-build",
  effortPalette: "obsidian-mono",
  bgLight: "",
  bgDark: "",
  inkLight: "",
  inkDark: "",
  uiFont: "system",
  uiFontSize: 13,
  contentFontSize: 14,
  codeFontSize: 13,
  reduceMotion: "system",
  fontWeight: "regular",
  contentFont: "same"
};

export type FontSizeKey = keyof typeof FONT_SIZES;
type ColorKey = "bgLight" | "bgDark" | "inkLight" | "inkDark";
type ListedKey = Exclude<keyof Prefs, FontSizeKey | ColorKey>;

const ALLOWED: { [K in ListedKey]: ReadonlyArray<Prefs[K]> } = {
  lang: ["zh", "en"],
  sendKey: ["enter", "mod_enter"],
  busyAction: ["queue", "steer"],
  rightRail: [true, false],
  accent: ACCENTS,
  avatarSize: AVATAR_SIZES,
  themePreset: THEME_PRESETS,
  effortPalette: EFFORT_PALETTES,
  uiFont: UI_FONTS,
  reduceMotion: MOTION_CHOICES,
  fontWeight: FONT_WEIGHTS,
  contentFont: CONTENT_FONTS
};

export function isFontSize(key: FontSizeKey, value: unknown): value is number {
  const { min, max, step } = FONT_SIZES[key];
  return typeof value === "number" && value >= min && value <= max && Number.isInteger((value - min) / step);
}

export function parsePrefs(raw: string | null): Prefs {
  let stored: unknown = null;
  try {
    stored = JSON.parse(raw ?? "null");
  } catch (_e) {}
  if (typeof stored !== "object" || stored === null) return DEFAULT_PREFS;
  const saved = stored as Record<string, unknown>;
  const pick = <K extends ListedKey>(key: K): Prefs[K] =>
    ALLOWED[key].find((value) => value === saved[key]) ?? DEFAULT_PREFS[key];
  const size = (key: FontSizeKey): number => {
    const value = saved[key];
    return isFontSize(key, value) ? value : DEFAULT_PREFS[key];
  };
  const color = (key: ColorKey): string => {
    const value = saved[key];
    return typeof value === "string" && /^#[0-9a-f]{6}$/i.test(value) ? value.toLowerCase() : DEFAULT_PREFS[key];
  };
  return {
    lang: pick("lang"),
    sendKey: pick("sendKey"),
    busyAction: pick("busyAction"),
    rightRail: pick("rightRail"),
    accent: pick("accent"),
    avatarSize: pick("avatarSize"),
    themePreset: pick("themePreset"),
    effortPalette: pick("effortPalette"),
    bgLight: color("bgLight"),
    bgDark: color("bgDark"),
    inkLight: color("inkLight"),
    inkDark: color("inkDark"),
    uiFont: pick("uiFont"),
    uiFontSize: size("uiFontSize"),
    contentFontSize: size("contentFontSize"),
    codeFontSize: size("codeFontSize"),
    reduceMotion: pick("reduceMotion"),
    fontWeight: pick("fontWeight"),
    contentFont: pick("contentFont")
  };
}

interface KeyPress {
  key: string;
  metaKey: boolean;
  ctrlKey: boolean;
  shiftKey: boolean;
  altKey: boolean;
}

export function wantsSend(press: KeyPress, sendKey: Prefs["sendKey"]): boolean {
  if (press.key !== "Enter") return false;
  return sendKey === "enter" ? !press.shiftKey : press.metaKey || press.ctrlKey;
}

export const SHORTCUTS = [
  { action: "settings", key: ",", shift: false, label: "打开或关闭设置" },
  { action: "leftRail", key: "b", shift: false, label: "显示或隐藏左侧栏" },
  { action: "rightRail", key: "\\", shift: false, label: "显示或隐藏右侧工具栏" },
  { action: "palette", key: "k", shift: false, label: "打开命令面板" },
  { action: "sideNote", key: "k", shift: true, label: "旁路追问（不写入对话）" },
  { action: "find", key: "f", shift: false, label: "在当前话题中查找" }
] as const;

export type ShortcutAction = (typeof SHORTCUTS)[number]["action"];

export function matchShortcut(press: KeyPress, mac: boolean): ShortcutAction | null {
  const modOnly = mac ? press.metaKey && !press.ctrlKey : press.ctrlKey && !press.metaKey;
  if (!modOnly || press.altKey) return null;
  const key = press.key.toLowerCase();
  return SHORTCUTS.find((s) => s.key === key && s.shift === press.shiftKey)?.action ?? null;
}
