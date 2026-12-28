import React, { useEffect, useId, useLayoutEffect, useRef, useState } from "react";
import { CustomSelect } from "./CustomSelect";
import { Icon } from "./icons";
import { useMediaQuery } from "./layout";
import type { SerenaPlayback } from "./SerenaPlayback";
import { AccountsPage, UsageActions, UsagePage } from "./settingsAccounts";
import { AppearancePage, GeneralPage, ShortcutsPage } from "./settingsApp";
import { PAGE_ICONS } from "./settingsIcons";
import { type PageId, searchSettings, type SectionId, SETTINGS_PAGES, type SettingsHit } from "./settingsIndex.ts";
import { BotsPage, ModelsPage, ProjectsPage } from "./settingsModels";
import { HyperdiveSettingsPage } from "./settingsHyperdive";
import { DiagnosticsPage, TasksPage } from "./settingsRuntime";
import type { StudioState } from "./store";
import type { TurnSettings } from "./turnSettings";
import { useText } from "./usePrefs.ts";

const GROUPS = [...new Set(SETTINGS_PAGES.map((page) => page.group))];

const STEP: Record<string, (at: number) => number> = {
  ArrowDown: (at) => (at + 1) % SETTINGS_PAGES.length,
  ArrowUp: (at) => (at - 1 + SETTINGS_PAGES.length) % SETTINGS_PAGES.length,
  Home: () => 0,
  End: () => SETTINGS_PAGES.length - 1
};

export function SettingsDialog({
  state,
  settings,
  serena,
  page,
  botId,
  onPage,
  onResetRails,
  onClose
}: {
  state: StudioState;
  settings: TurnSettings;
  serena: SerenaPlayback;
  page: PageId;
  // RATIONALE: opens the Bot page on this bot, or on an empty form for "new".
  botId?: string | "new";
  onPage: (page: PageId) => void;
  onResetRails: () => void;
  onClose: () => void;
}): React.ReactElement {
  const { t } = useText();
  const id = useId();
  const dialogRef = useRef<HTMLDialogElement>(null);
  const bodyRef = useRef<HTMLDivElement>(null);
  const tabsRef = useRef<HTMLDivElement>(null);
  const [query, setQuery] = useState("");
  const [target, setTarget] = useState<{ section: SectionId } | null>(null);
  const [wantedBot, setWantedBot] = useState(botId);
  const narrow = useMediaQuery("(max-width: 760px)");
  const current = SETTINGS_PAGES.find((p) => p.id === page) ?? SETTINGS_PAGES[0];
  const searching = query.trim() !== "";
  const hits = searchSettings(query);
  const waiting = state.approvals.filter((a) => a.status === "pending").length + state.mcpConfirmations.length;

  const counts: Partial<Record<PageId, number>> = { accounts: state.accounts.length, bots: state.roster.length };

  useEffect(() => {
    const dialog = dialogRef.current;
    if (dialog && !dialog.open) dialog.showModal();
  }, []);

  useLayoutEffect(() => {
    setWantedBot(botId);
    if (botId) onPage("bots");
  }, [botId]);

  useLayoutEffect(() => {
    if (!target) bodyRef.current?.scrollTo(0, 0);
  }, [page, target]);

  useLayoutEffect(() => {
    if (!target) return;
    document.getElementById(`set-${target.section}`)?.scrollIntoView({ block: "start" });
    document.getElementById(`set-${target.section}-title`)?.focus({ preventScroll: true });
  }, [target]);

  const open = (next: PageId) => {
    setWantedBot(undefined);
    setTarget(null);
    setQuery("");
    onPage(next);
  };

  const jump = (hit: SettingsHit) => {
    setWantedBot(undefined);
    setQuery("");
    onPage(hit.page);
    setTarget({ section: hit.section });
  };

  const onTabKey = (e: React.KeyboardEvent) => {
    const step = STEP[e.key];
    if (!step) return;
    e.preventDefault();
    const next = SETTINGS_PAGES[step(SETTINGS_PAGES.indexOf(current))];
    open(next.id);
    tabsRef.current?.querySelector<HTMLElement>(`[data-page="${next.id}"]`)?.focus();
  };

  return (
    <dialog
      ref={dialogRef}
      className="settings"
      aria-label={t("设置")}
      onClose={(e) => e.target === e.currentTarget && onClose()}
      onCancel={(e) => {
        if (e.target !== e.currentTarget || !searching) return;
        e.preventDefault();
        setQuery("");
      }}
    >
      <aside className="settings-nav">
        <button type="button" className="settings-back" onClick={() => dialogRef.current?.close()}>
          <Icon name="arrowLeft" />
          {t("返回应用")}
        </button>
        {waiting > 0 && (
          <button type="button" className="settings-waiting" onClick={() => dialogRef.current?.close()}>
            {t("有 {count} 项操作等你批准", { count: waiting })}
          </button>
        )}
        <label className="settings-search-box">
          <Icon name="search" size={14} />
          <input
            type="search"
            className="settings-search"
            aria-label={t("搜索设置")}
            placeholder={t("搜索设置")}
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            onKeyDown={(e) => {
              if (e.nativeEvent.isComposing || e.keyCode === 229) return;
              if (e.key === "Escape" && query !== "") {
                e.preventDefault();
                setQuery("");
              }
              if (e.key === "Enter" && hits.length > 0) {
                e.preventDefault();
                jump(hits[0]);
              }
            }}
          />
        </label>
        {searching ? (
          <div className="settings-hits">
            <p className="note" role="status">
              {hits.length > 0 ? t("找到 {count} 项", { count: hits.length }) : t("没有找到，换个词试试。")}
            </p>
            <ul>
              {hits.map((hit) => (
                <li key={hit.section}>
                  <button type="button" className="settings-hit" onClick={() => jump(hit)}>
                    <span>{t(hit.sectionTitle)}</span>
                    <span className="note">{t(hit.pageTitle)}</span>
                  </button>
                </li>
              ))}
            </ul>
          </div>
        ) : narrow ? (
          <CustomSelect
            ariaLabel={t("设置分类")}
            value={current.id}
            onChange={open}
            options={SETTINGS_PAGES.map((p) => ({ value: p.id as PageId, label: t(p.title), hint: t(p.group) }))}
          />
        ) : (
          <div
            ref={tabsRef}
            role="tablist"
            aria-orientation="vertical"
            aria-label={t("设置分类")}
            className="settings-tabs"
            onKeyDown={onTabKey}
          >
            {GROUPS.map((group) => (
              <div key={group} role="presentation" className="settings-tab-group">
                <span className="settings-group-title" aria-hidden="true">
                  {t(group)}
                </span>
                {SETTINGS_PAGES.filter((p) => p.group === group).map((p) => (
                  <button
                    key={p.id}
                    id={`${id}-tab-${p.id}`}
                    type="button"
                    role="tab"
                    className="settings-tab"
                    data-page={p.id}
                    aria-selected={p.id === current.id}
                    aria-controls={`${id}-panel`}
                    tabIndex={p.id === current.id ? 0 : -1}
                    onClick={() => open(p.id)}
                  >
                    <Icon name={PAGE_ICONS[p.id]} />
                    <span>{t(p.title)}</span>
                    {counts[p.id] !== undefined && <span className="settings-tab-count">{counts[p.id]}</span>}
                  </button>
                ))}
              </div>
            ))}
          </div>
        )}
        <p className="settings-foot">Agent Kernel Studio</p>
      </aside>
      <div ref={bodyRef} className="settings-body">
        <div
          key={current.id}
          id={`${id}-panel`}
          className="settings-page"
          role={narrow ? "region" : "tabpanel"}
          aria-label={t(current.title)}
        >
          <header className="settings-head">
            <div>
              <h1>{t(current.title)}</h1>
              <p className="note">{t(current.about)}</p>
            </div>
            {current.id === "usage" && <UsageActions state={state} onManage={() => open("accounts")} />}
          </header>
          {current.id === "general" && <GeneralPage serena={serena} estopEngaged={state.estopEngaged} />}
          {current.id === "appearance" && (
            <AppearancePage sampleBot={state.roster[0]} target={target} onResetRails={onResetRails} />
          )}
          {current.id === "shortcuts" && <ShortcutsPage />}
          {current.id === "accounts" && <AccountsPage state={state} target={target} />}
          {current.id === "usage" && <UsagePage state={state} />}
          {current.id === "models" && <ModelsPage state={state} settings={settings} />}
          {current.id === "bots" && <BotsPage key={wantedBot ?? ""} state={state} initial={wantedBot} />}
          {current.id === "projects" && <ProjectsPage state={state} />}
          {current.id === "hyperdive" && <HyperdiveSettingsPage state={state} />}
          {current.id === "tasks" && <TasksPage state={state} />}
          {current.id === "diagnostics" && <DiagnosticsPage state={state} />}
        </div>
      </div>
    </dialog>
  );
}
