export type ColorSchemePref = "light" | "dark" | "light dark";

function getSystemScheme(): "light" | "dark" {
  if (typeof window === "undefined" || !window.matchMedia) return "dark";
  return window.matchMedia("(prefers-color-scheme: dark)").matches ? "dark" : "light";
}

export function getMetaContent(): ColorSchemePref {
  const meta = document.querySelector('meta[name="color-scheme"]');
  const val = meta?.getAttribute("content");
  if (val === "light" || val === "dark") return val;
  return "light dark";
}

export function getRenderedScheme(): "light" | "dark" {
  const cur = getMetaContent();
  return cur === "light dark" ? getSystemScheme() : cur;
}

export function applyColorSchemeMeta(pref: ColorSchemePref) {
  const meta = document.querySelector('meta[name="color-scheme"]');
  if (meta) {
    meta.setAttribute("content", pref);
  }
}

/**
 * Sets explicit preference ("light", "dark", or "light dark" for System).
 * Following `dark-mode-toggle`: "light dark" removes the stored override instead of pinning it.
 */
export function setColorSchemePref(pref: ColorSchemePref): ColorSchemePref {
  try {
    if (pref === "light dark") {
      localStorage.removeItem("color-scheme");
    } else {
      localStorage.setItem("color-scheme", pref);
    }
  } catch {
    // ignore storage errors
  }
  applyColorSchemeMeta(pref);
  return pref;
}

/**
 * Two-state theme toggle compliant with modern-web-guidance `dark-mode-toggle`:
 * Divergence is checked strictly at storage time; returning to the system preference
 * removes the stored override instead of pinning it.
 */
export function toggleColorScheme(): ColorSchemePref {
  const rendered = getRenderedScheme();
  const target: "light" | "dark" = rendered === "dark" ? "light" : "dark";
  const system = getSystemScheme();
  let nextMeta: ColorSchemePref;
  try {
    if (target === system) {
      localStorage.removeItem("color-scheme");
      nextMeta = "light dark";
    } else {
      localStorage.setItem("color-scheme", target);
      nextMeta = target;
    }
  } catch {
    nextMeta = target;
  }
  applyColorSchemeMeta(nextMeta);
  return nextMeta;
}

export function subscribeColorSchemeSync(onChange: () => void): () => void {
  const onStorage = (e: StorageEvent) => {
    if (e.key === "color-scheme") {
      applyColorSchemeMeta(
        e.newValue === "light" || e.newValue === "dark" ? e.newValue : "light dark",
      );
      onChange();
    }
  };
  const mq = window.matchMedia?.("(prefers-color-scheme: dark)");
  const onMedia = () => onChange();
  window.addEventListener("storage", onStorage);
  mq?.addEventListener?.("change", onMedia);
  return () => {
    window.removeEventListener("storage", onStorage);
    mq?.removeEventListener?.("change", onMedia);
  };
}
