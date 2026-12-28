import React, { useEffect, useEffectEvent } from "react";
import type { HubPillar } from "./hub.ts";
import { DocsPage, RulesPage } from "./HubFiles.tsx";
import { SkillsPage } from "./HubSkills.tsx";
import { TasksPage } from "./HubTasks.tsx";
import { MemoryPanel } from "./MemoryPanel";
import "./projectCenter.css";
import { refreshOverview, useProjectOverview } from "./projectOverview.ts";
import type { StudioState } from "./store";
import { useText } from "./usePrefs.ts";

export function useHubCounts(state: StudioState): Partial<Record<HubPillar, number>> {
  return useProjectOverview(state).overview?.counts ?? {};
}

export function ProjectHub({
  state,
  pillar,
  onBack,
  onAssign
}: {
  state: StudioState;
  pillar: HubPillar;
  onBack: () => void;
  onAssign?: (text: string, botId: string) => Promise<void>;
}): React.ReactElement {
  const { t } = useText();
  const { overview, error } = useProjectOverview(state);
  const onEscape = useEffectEvent((e: KeyboardEvent) => {
    if (e.key !== "Escape" || e.defaultPrevented || e.isComposing) return;
    const at = e.target instanceof HTMLElement ? e.target : null;
    if (at?.closest("input, textarea, [contenteditable]") || document.querySelector("dialog[open], .pop-panel, .select-menu")) return;
    onBack();
  });
  useEffect(() => {
    window.addEventListener("keydown", onEscape);
    return () => window.removeEventListener("keydown", onEscape);
  }, []);
  const files = {
    workspaceId: state.activeWorkspaceId,
    revision: state.projectCenterRevision,
    estop: state.estopEngaged,
    onChanged: refreshOverview
  };
  return (
    <div className="hub-page" data-pillar={pillar}>
      <div className="hub-col" key={`${pillar}-${state.activeWorkspaceId}`}>
        {error && <p role="alert" className="pc-error">{error}</p>}
        {pillar === "rules" && <RulesPage {...files} rules={overview?.rules ?? null} />}
        {pillar === "tasks" && <TasksPage state={state} onBack={onBack} onAssign={onAssign} />}
        {pillar === "plans" && <DocsPage {...files} pillar="plans" name={t("计划")} onBack={onBack} />}
        {pillar === "docs" && <DocsPage {...files} pillar="docs" name={t("文档")} onBack={onBack} />}
        {pillar === "design" && <DocsPage {...files} pillar="design" name={t("设计")} onBack={onBack} />}
        {pillar === "skills" && <SkillsPage state={state} />}
        {pillar === "memory" && <MemoryPanel estopEngaged={state.estopEngaged} />}
      </div>
    </div>
  );
}
