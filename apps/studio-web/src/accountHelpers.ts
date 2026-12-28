export const SLOT_ID_PATTERN = /^[A-Za-z0-9_-]{1,64}$/;

export interface CustomApiPreset {
  dialect: "openai_compat" | "anthropic" | "gemini_api";
  endpoint_url: string;
  target_host: string;
  model_id: string;
}

export const CUSTOM_API_PRESETS: Record<CustomApiPreset["dialect"], CustomApiPreset> = {
  openai_compat: {
    dialect: "openai_compat",
    endpoint_url: "https://api.openai.com/v1/chat/completions",
    target_host: "api.openai.com",
    model_id: "gpt-5.4"
  },
  anthropic: {
    dialect: "anthropic",
    endpoint_url: "https://api.anthropic.com/v1/messages",
    target_host: "api.anthropic.com",
    model_id: "claude-sonnet-4-5"
  },
  gemini_api: {
    dialect: "gemini_api",
    endpoint_url: "https://generativelanguage.googleapis.com/v1beta/models",
    target_host: "generativelanguage.googleapis.com",
    model_id: "gemini-2.5-pro"
  }
};

export function nextUniqueSlotId(
  vendor: string,
  existing: ReadonlyArray<{ slot_id: string }>,
  hostDefault = false
): string {
  const used = new Set(existing.map((a) => a.slot_id.toLowerCase()));
  const prefix =
    vendor === "custom_api"
      ? "custom-api"
      : vendor === "antigravity"
        ? "antigravity"
        : vendor === "claude"
          ? "claude"
          : vendor === "gemini"
            ? "gemini"
            : "codex";
  if (hostDefault && vendor !== "custom_api") {
    const base = `${prefix}-local`;
    if (!used.has(base)) return base;
    for (let i = 2; i < 100; i += 1) {
      const candidate = `${base}-${i}`;
      if (!used.has(candidate)) return candidate;
    }
  }
  const stem = vendor === "custom_api" ? "custom-api-" : `${prefix}-account`;
  for (let i = 1; i < 100; i += 1) {
    const candidate = `${stem}${i}`;
    if (!used.has(candidate)) return candidate;
  }
  return `${prefix}-${Date.now().toString().slice(-4)}`;
}

export function isLocalLoopbackHost(host: string | null | undefined): boolean {
  const normalized = (host ?? "").trim().toLowerCase();
  return normalized === "127.0.0.1" || normalized === "localhost" || normalized === "::1";
}

export function extractHostFromHttpsUrl(raw: string): string | null {
  const trimmed = raw.trim();
  if (!trimmed.toLowerCase().startsWith("https://")) return null;
  try {
    const parsed = new URL(trimmed);
    if (parsed.protocol !== "https:" || parsed.username || parsed.password || !parsed.hostname) {
      return null;
    }
    return parsed.hostname.toLowerCase();
  } catch {
    return null;
  }
}

export function extractHostFromApiUrl(raw: string): string | null {
  const trimmed = raw.trim();
  const lower = trimmed.toLowerCase();
  if (!lower.startsWith("https://") && !lower.startsWith("http://")) return null;
  try {
    const parsed = new URL(trimmed);
    if (parsed.username || parsed.password || !parsed.hostname) return null;
    const host = parsed.hostname.replace(/^\[|\]$/g, "").toLowerCase();
    if (parsed.protocol === "http:" && !isLocalLoopbackHost(host)) return null;
    return host;
  } catch {
    return null;
  }
}
