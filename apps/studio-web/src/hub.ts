import type { Message } from "./i18n.ts";
import type { IconName } from "./icons.tsx";

export type HubPillar = "rules" | "tasks" | "plans" | "docs" | "design" | "skills" | "memory";

export const HUB_PILLARS: ReadonlyArray<{ id: HubPillar; label: Message; icon: IconName }> = [
  { id: "rules", label: "规则", icon: "shield" },
  { id: "tasks", label: "任务", icon: "checkSquare" },
  { id: "plans", label: "计划", icon: "layers" },
  { id: "docs", label: "文档", icon: "fileText" },
  { id: "design", label: "设计", icon: "palette" },
  { id: "skills", label: "技能", icon: "zap" },
  { id: "memory", label: "记忆", icon: "brain" }
];

export type StudioView = { kind: "chat" } | { kind: "hub"; pillar: HubPillar };

export type RailTab = "preview" | "diff" | "desktop" | "terminal" | "browser" | "env" | "partner";
export const PRIMARY_RAIL_TABS: readonly RailTab[] = ["preview", "diff"];
