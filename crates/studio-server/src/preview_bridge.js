(() => {
  const studio = "__CONTROL_ORIGIN__";
  if (window.parent === window) return;
  const tell = (message) => window.parent.postMessage({ source: "studio-preview", ...message }, studio);
  const show = (value) => {
    if (typeof value === "string") return value;
    if (value instanceof Error) return value.stack || String(value);
    try {
      return JSON.stringify(value) ?? String(value);
    } catch {
      return String(value);
    }
  };
  for (const level of ["log", "info", "warn", "error"]) {
    const original = console[level].bind(console);
    console[level] = (...args) => {
      tell({ type: "console", level, text: args.map(show).join(" ").slice(0, 2000) });
      original(...args);
    };
  }
  addEventListener("error", (e) => {
    const failed = e.target !== window && (e.target.src || e.target.href);
    tell({ type: "console", level: "error", text: failed ? `没有加载：${failed}` : String(e.message).slice(0, 2000) });
  }, true);
  addEventListener("unhandledrejection", (e) => tell({ type: "console", level: "error", text: show(e.reason).slice(0, 2000) }));
  addEventListener("securitypolicyviolation", (e) =>
    tell({ type: "console", level: "warn", text: `预览里不能联网，已拦截：${e.blockedURI || e.violatedDirective}` })
  );

  const selectorOf = (element) => {
    const parts = [];
    for (let el = element; el && el !== document.documentElement; el = el.parentElement) {
      if (el.id) {
        parts.unshift(`#${CSS.escape(el.id)}`);
        break;
      }
      const same = [...(el.parentElement?.children ?? [])].filter((s) => s.localName === el.localName);
      parts.unshift(same.length > 1 ? `${el.localName}:nth-of-type(${same.indexOf(el) + 1})` : el.localName);
    }
    return parts.join(" > ");
  };
  let marker = null;
  const point = (e) => {
    const r = e.target.getBoundingClientRect();
    Object.assign(marker.style, { left: `${r.x}px`, top: `${r.y}px`, width: `${r.width}px`, height: `${r.height}px` });
  };
  const pick = (e) => {
    e.preventDefault();
    e.stopImmediatePropagation();
    const text = (e.target.innerText ?? "").trim().replace(/\s+/g, " ").slice(0, 120);
    tell({ type: "picked", selector: selectorOf(e.target).slice(0, 400), text });
    setPicking(false);
  };
  const setPicking = (on) => {
    if (on === Boolean(marker)) return;
    const act = on ? addEventListener : removeEventListener;
    act("pointermove", point, true);
    act("click", pick, true);
    if (on) {
      marker = document.createElement("div");
      marker.style.cssText = "position:fixed;z-index:2147483647;pointer-events:none;outline:2px solid #2563eb;background:rgb(37 99 235/.12)";
      document.documentElement.append(marker);
    } else {
      marker.remove();
      marker = null;
    }
  };
  addEventListener("message", (e) => {
    if (e.origin === studio && e.source === window.parent && e.data?.type === "studio-pick") setPicking(Boolean(e.data.on));
  });
  addEventListener("DOMContentLoaded", () => tell({ type: "ready", title: document.title.slice(0, 200) }));
})();
