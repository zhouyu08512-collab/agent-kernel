import React, { useEffect, useRef, useState, useSyncExternalStore } from "react";
import { AutoReviewCard } from "./AutoReviewCard";
import { BrowserPanel } from "./BrowserPanel";
import { DiffPanel, EngineerOutcome } from "./DiffPanel";
import { EnvPanel } from "./EnvPanel";
import { PRIMARY_RAIL_TABS, type RailTab } from "./hub.ts";
import { HyperdivePanel } from "./HyperdivePanel";
import type { Message } from "./i18n.ts";
import { Icon, IconButton, type IconName } from "./icons";
import { PartnerPanel } from "./PartnerPanel";
import { PopPanel } from "./PopPanel";
import { type ConsoleLine, PreviewPanel } from "./PreviewPanel";
import { hasPendingPreview, previewSnapshot, subscribePreview } from "./previewRequest";
import { ReviewCheckCard } from "./ReviewCheckCard";
import { ReviewRunCard } from "./ReviewRunCard";
import "./rightRail.css";
import { StudioState } from "./store";
import { TerminalPanel } from "./TerminalPanel";
import { useText } from "./usePrefs.ts";
import { WorktreePanel } from "./WorktreePanel";

const TABS: Record<RailTab, { label: Message; icon: IconName }> = {
  preview: { label: "实时预览", icon: "play" },
  diff: { label: "改动与 Diff", icon: "code" },
  desktop: { label: "桌面任务", icon: "desktop" },
  terminal: { label: "终端", icon: "terminal" },
  browser: { label: "浏览器", icon: "globe" },
  env: { label: "Git 与签名", icon: "fork" },
  partner: { label: "搭档", icon: "sparkle" }
};

const MORE_TABS = (Object.keys(TABS) as RailTab[]).filter((id) => !PRIMARY_RAIL_TABS.includes(id));

function MoreTools({ tab, onTab }: { tab: RailTab; onTab: (tab: RailTab) => void }): React.ReactElement {
  const { t } = useText();
  const triggerRef = useRef<HTMLButtonElement>(null);
  const [open, setOpen] = useState(false);
  return (
    <>
      <button
        ref={triggerRef}
        id="rail-more"
        type="button"
        className="icon-btn"
        aria-label={t("更多工具")}
        title={t("更多工具")}
        aria-haspopup="dialog"
        aria-expanded={open}
        onClick={() => setOpen(!open)}
      >
        <Icon name="more" />
      </button>
      {open && (
        <PopPanel triggerRef={triggerRef} label={t("更多工具")} width={196} height={220} onClose={() => setOpen(false)}>
          {MORE_TABS.map((id) => (
            <button
              key={id}
              type="button"
              className="menu-row"
              data-rail-tab={id}
              aria-current={id === tab}
              onClick={() => {
                setOpen(false);
                onTab(id);
              }}
            >
              <Icon name={TABS[id].icon} />
              <span className="menu-row-label">{t(TABS[id].label)}</span>
              {id === tab && <Icon name="check" size={14} />}
            </button>
          ))}
        </PopPanel>
      )}
    </>
  );
}

function ConsoleLog({ lines }: { lines: readonly ConsoleLine[] }): React.ReactElement {
  const { t } = useText();
  return (
    <details className="rr-console">
      <summary>
        <Icon name="terminal" size={14} />
        <span>{t("控制台日志（{count}）", { count: lines.length })}</span>
        <Icon name="chevronDown" size={14} />
      </summary>
      {lines.length === 0 ? (
        <p className="note">{t("没有日志。")}</p>
      ) : (
        <ul className="preview-console">
          {lines.map((line) => (
            <li key={line.id} data-level={line.level}>
              {line.text}
            </li>
          ))}
        </ul>
      )}
    </details>
  );
}

export function RightRail({
  state,
  tab,
  onTab,
  canEditFiles,
  onSendToEngineer,
  onAnnotate,
  onNeedWidth
}: {
  state: StudioState;
  tab: RailTab;
  onTab: (tab: RailTab) => void;
  canEditFiles: boolean;
  onSendToEngineer: (text: string) => Promise<EngineerOutcome>;
  onAnnotate: (text: string) => void;
  onNeedWidth: (wide: boolean) => void;
}): React.ReactElement {
  const { t } = useText();
  const [lines, setLines] = useState<ConsoleLine[]>([]);
  const [changed, setChanged] = useState(0);
  const tabRefs = useRef<Partial<Record<RailTab, HTMLButtonElement | null>>>({});
  const shown = PRIMARY_RAIL_TABS.includes(tab) ? PRIMARY_RAIL_TABS : [...PRIMARY_RAIL_TABS, tab];

  const request = useSyncExternalStore(subscribePreview, previewSnapshot);
  const seen = useRef(hasPendingPreview() ? 0 : (request?.seq ?? 0));
  useEffect(() => {
    if (!request || request.seq === seen.current) return;
    seen.current = request.seq;
    onTab("preview");
  }, [request, onTab]);

  const onKeyDown = (e: React.KeyboardEvent) => {
    const at = shown.indexOf(tab);
    const next = { ArrowRight: at + 1, ArrowLeft: at - 1, Home: 0, End: shown.length - 1 }[e.key];
    if (next === undefined) return;
    e.preventDefault();
    const id = shown[(next + shown.length) % shown.length];
    onTab(id);
    tabRefs.current[id]?.focus();
  };

  const panel = (id: RailTab, children: React.ReactNode, className = "rr-panel") => (
    <div role="tabpanel" className={className} aria-labelledby={`inspector-tab-${id}`} hidden={tab !== id}>
      {children}
    </div>
  );
  const thread = state.threads.find((item) => item.thread_id === state.activeThreadId);

  return (
    <aside className="right-rail rr" aria-label={t("工作台检视面板")}>
      <div className="rr-head">
        <div className="rr-tabs" role="tablist" aria-label={t("检视工具标签")} data-extra={shown.length > PRIMARY_RAIL_TABS.length} onKeyDown={onKeyDown}>
          {shown.map((id) => (
            <button
              key={id}
              ref={(el) => {
                tabRefs.current[id] = el;
              }}
              id={`inspector-tab-${id}`}
              type="button"
              role="tab"
              className="rr-tab"
              aria-label={t(TABS[id].label)}
              aria-selected={tab === id}
              tabIndex={tab === id ? 0 : -1}
              title={t(TABS[id].label)}
              onClick={() => onTab(id)}
            >
              <Icon name={TABS[id].icon} size={14} />
              <span className="rr-tab-label">{t(TABS[id].label)}</span>
              {id === "diff" && changed > 0 && <span className="hub-count">{changed}</span>}
            </button>
          ))}
        </div>
        {!PRIMARY_RAIL_TABS.includes(tab) && (
          <IconButton icon="close" label={t("关闭{name}，回到预览", { name: t(TABS[tab].label) })} onClick={() => onTab("preview")} />
        )}
        <span className="rr-space" />
        <MoreTools tab={tab} onTab={onTab} />
      </div>

      <div className="rr-body">
        {panel(
          "preview",
          <PreviewPanel
            key={state.activeWorkspaceId}
            active={tab === "preview"}
            workspaceId={state.activeWorkspaceId}
            revision={state.diffRevision}
            onAnnotate={onAnnotate}
            onConsole={setLines}
          />,
          "rr-panel rr-preview"
        )}
        {panel(
          "diff",
          <div className="tabpanel-inner">
            <DiffPanel
              active={tab === "diff"}
              workspaceId={state.activeWorkspaceId}
              threadId={state.activeThreadId}
              revision={state.diffRevision}
              estopEngaged={state.estopEngaged}
              canEdit={canEditFiles && thread?.permission_mode !== "plan"}
              onSendToEngineer={onSendToEngineer}
              onNeedWidth={onNeedWidth}
              onCount={setChanged}
            />
            <WorktreePanel active={tab === "diff"} workspaceId={state.activeWorkspaceId} revision={state.diffRevision} estopEngaged={state.estopEngaged} />
            <AutoReviewCard key={`auto-${state.activeWorkspaceId}`} state={state} active={tab === "diff"} />
            <ReviewRunCard key={state.activeWorkspaceId} state={state} active={tab === "diff"} />
            <ReviewCheckCard />
          </div>
        )}
        {panel("desktop", <HyperdivePanel active={tab === "desktop"} state={state} />)}
        {panel(
          "terminal",
          <div className="tabpanel-inner">
            <TerminalPanel active={tab === "terminal"} workspaceId={state.activeWorkspaceId} estopEngaged={state.estopEngaged} />
          </div>
        )}
        {panel(
          "browser",
          <div className="tabpanel-inner">
            <BrowserPanel active={tab === "browser"} threadId={state.activeThreadId} revision={state.browserRevision} estopEngaged={state.estopEngaged} />
          </div>
        )}
        {panel("env", <EnvPanel active={tab === "env"} state={state} />)}
        {panel("partner", <PartnerPanel state={state} />)}
      </div>

      {PRIMARY_RAIL_TABS.includes(tab) && <ConsoleLog lines={lines} />}
    </aside>
  );
}
