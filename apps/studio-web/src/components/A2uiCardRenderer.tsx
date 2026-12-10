import React from "react";
import type { A2uiSurfacePayload } from "../lib/api";

interface A2uiComponentSpec {
  id: string;
  component: string;
  children?: string[];
  title?: string;
  text?: unknown;
  label?: unknown;
  value?: unknown;
  max?: number;
  href?: unknown;
  action?: { type?: string; controlAction?: string };
}

function resolvePointer(data: unknown, pointer: string): unknown {
  const parts = pointer
    .split("/")
    .filter(Boolean);
  let cur: unknown = data;
  for (const part of parts) {
    if (cur && typeof cur === "object" && part in (cur as Record<string, unknown>)) {
      cur = (cur as Record<string, unknown>)[part];
    } else {
      return undefined;
    }
  }
  return cur;
}

function resolveVal(raw: unknown, dataModel: Record<string, unknown>): unknown {
  if (raw && typeof raw === "object" && "@path" in (raw as Record<string, unknown>)) {
    const p = (raw as { "@path": string })["@path"];
    return resolvePointer(dataModel, p);
  }
  return raw;
}

/**
 * Strict allowlisted A2UI v1.0 card renderer (15% dynamic agent card layer).
 * Rejects arbitrary HTML/script injection and renders only safe declarative controls.
 */
export function A2uiCardRenderer({
  messages,
  onControlAction,
}: {
  messages: A2uiSurfacePayload | null;
  onControlAction: (action: string) => void;
}) {
  if (!messages || !Array.isArray(messages) || messages.length === 0) {
    return null;
  }

  let components: A2uiComponentSpec[] = [];
  let dataModel: Record<string, unknown> = {};

  for (const msg of messages) {
    if (msg.updateComponents && typeof msg.updateComponents === "object") {
      const uc = msg.updateComponents as { components?: A2uiComponentSpec[] };
      if (Array.isArray(uc.components)) {
        components = uc.components;
      }
    }
    if (msg.updateDataModel && typeof msg.updateDataModel === "object") {
      const ud = msg.updateDataModel as { value?: Record<string, unknown> };
      if (ud.value && typeof ud.value === "object") {
        dataModel = ud.value;
      }
    }
  }

  const byId = new Map<string, A2uiComponentSpec>();
  for (const c of components) {
    byId.set(c.id, c);
  }

  const renderNode = (id: string, depth = 0): React.ReactNode => {
    if (depth > 8) return null;
    const node = byId.get(id);
    if (!node) return null;

    switch (node.component) {
      case "Column":
        return (
          <div key={id} className="flex flex-col gap-2.5">
            {node.children?.map((cid) => renderNode(cid, depth + 1))}
          </div>
        );
      case "Row":
        return (
          <div key={id} className="flex flex-wrap items-center gap-2">
            {node.children?.map((cid) => renderNode(cid, depth + 1))}
          </div>
        );
      case "Card":
        return (
          <div
            key={id}
            className="rounded-xl border border-hairline bg-card p-3 shadow-xs"
          >
            {node.title && (
              <div className="mb-1.5 text-[12px] font-medium text-ink-secondary">
                {node.title}
              </div>
            )}
            <div className="space-y-1.5">
              {node.children?.map((cid) => renderNode(cid, depth + 1))}
            </div>
          </div>
        );
      case "Text": {
        const text = String(resolveVal(node.text, dataModel) ?? "");
        return (
          <div key={id} className="text-[13px] text-ink">
            {text}
          </div>
        );
      }
      case "Badge": {
        const label = String(resolveVal(node.label, dataModel) ?? "");
        return (
          <span
            key={id}
            className="inline-block rounded-full bg-control px-2.5 py-0.5 font-mono text-[11px] text-ink-secondary"
          >
            {label}
          </span>
        );
      }
      case "Progress": {
        const num = Number(resolveVal(node.value, dataModel) ?? 0);
        const max = node.max ?? 100;
        const pct = Math.max(0, Math.min(100, (num / max) * 100));
        return (
          <div key={id} className="space-y-1">
            <div className="h-2 w-full overflow-hidden rounded-full bg-inset">
              <div
                className="h-full rounded-full bg-accent"
                style={{ width: `${pct}%` }}
              />
            </div>
            <div className="text-right font-mono text-[11px] tabular-nums text-ink-tertiary">
              {num}%
            </div>
          </div>
        );
      }
      case "Button": {
        const label = String(resolveVal(node.label, dataModel) ?? id);
        const ctrl = node.action?.controlAction;
        const isDanger = ctrl === "reject_gate" || ctrl === "cancel";
        const isApprove = ctrl === "approve_gate" || ctrl === "accept_current";
        const toneClass = isApprove
          ? "border-success/50 bg-success/15 text-ink hover:bg-success/25"
          : isDanger
            ? "border-danger/50 bg-danger/15 text-danger hover:bg-danger/25"
            : "border-hairline bg-control text-ink hover:bg-raised-hover";
        return (
          <button
            key={id}
            type="button"
            onClick={() => ctrl && onControlAction(ctrl)}
            className={`cursor-pointer rounded-lg border px-3 py-1.5 text-[12px] font-medium ${toneClass}`}
          >
            {label}
          </button>
        );
      }
      case "Link": {
        const label = String(resolveVal(node.label, dataModel) ?? "Open");
        const href = String(resolveVal(node.href, dataModel) ?? "");
        if (!href.startsWith("http://127.0.0.1:") && !href.startsWith("http://localhost:")) {
          return null;
        }
        return (
          <a
            key={id}
            href={href}
            target="_blank"
            rel="noopener noreferrer"
            className="inline-flex items-center rounded-lg border border-hairline bg-raised px-3 py-1.5 text-[12px] font-medium text-accent-text hover:bg-raised-hover"
          >
            {label}
          </a>
        );
      }
      case "Divider":
        return <hr key={id} className="border-hairline" />;
      default:
        return null;
    }
  };

  if (!byId.has("root")) return null;
  return <div className="w-full">{renderNode("root")}</div>;
}
