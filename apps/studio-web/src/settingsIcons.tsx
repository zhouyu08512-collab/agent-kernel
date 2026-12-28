import React from "react";
import { Icon, type IconName } from "./icons";
import type { PageId } from "./settingsIndex.ts";

export const PAGE_ICONS: Readonly<Record<PageId, IconName>> = {
  general: "settings",
  appearance: "palette",
  shortcuts: "keyboard",
  accounts: "user",
  usage: "gauge",
  models: "wrench",
  bots: "bot",
  projects: "folder",
  hyperdive: "desktop",
  tasks: "activity",
  diagnostics: "sparkle"
};

// RATIONALE: the vendor marks are the ones the original studio draws, so both apps show the same sign for one vendor.
export function VendorMark({ vendor, size = 16 }: { vendor: string; size?: number }): React.ReactElement {
  if (!["codex", "claude", "gemini", "antigravity"].includes(vendor)) return <Icon name="code" size={size} />;
  return (
    <svg className="set-vendor" data-vendor={vendor} viewBox="0 0 16 16" width={size} height={size} aria-hidden="true" focusable="false">
      {vendor === "claude" && (
        <path
          d="M8 1.8v12.4M1.8 8h12.4M3.6 3.6l8.8 8.8M12.4 3.6l-8.8 8.8"
          fill="none"
          stroke="currentColor"
          strokeWidth="1.55"
          strokeLinecap="round"
        />
      )}
      {vendor === "gemini" && (
        <path
          d="M8 1.4C8.4 5.2 10.8 7.6 14.6 8C10.8 8.4 8.4 10.8 8 14.6C7.6 10.8 5.2 8.4 1.4 8C5.2 7.6 7.6 5.2 8 1.4Z"
          fill="currentColor"
        />
      )}
      {vendor === "codex" && (
        <g fill="none" stroke="currentColor" strokeWidth="1.35">
          <path d="M8 1.6l5.5 3.2v6.4L8 14.4l-5.5-3.2V4.8z" strokeLinejoin="round" />
          <circle cx="8" cy="8" r="2.2" />
        </g>
      )}
      {vendor === "antigravity" && (
        <>
          <circle cx="8" cy="8" r="5.5" fill="none" stroke="currentColor" strokeWidth="1.25" strokeOpacity="0.45" />
          <path d="M8 2.8L11.8 11.8L8 9.8L4.2 11.8L8 2.8Z" fill="currentColor" />
        </>
      )}
    </svg>
  );
}
