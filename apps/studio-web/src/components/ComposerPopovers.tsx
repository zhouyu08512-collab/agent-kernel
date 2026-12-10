import { useEffect, useId, useRef, useState } from "react";
import {
  AtSign,
  Check,
  ChevronDown,
  ChevronRight,
  Compass,
  FileText,
  Gauge,
  MessageSquarePlus,
  Paperclip,
  Plus,
  RefreshCw,
  Settings,
  Sparkles,
  Zap,
} from "lucide-react";
import type {
  DiscoveredModelGroup,
  ModelEffortVariant,
  QuotaSnapshot,
  RoleBot,
  StudioContextSummary,
  WorkspaceFilesPayload,
} from "../lib/api";
import type { Lang } from "../lib/i18n";
import { t } from "../lib/i18n";
import { BotAvatar } from "./BotAvatar";
import type { NavTarget, SharedContextPillar } from "./Sidebar";

interface ComposerToolbarProps {
  lang: Lang;
  activeBot: RoleBot | null;
  bots: RoleBot[];
  snapshots: QuotaSnapshot[];
  models: DiscoveredModelGroup[];
  contextSummary: StudioContextSummary | null;
  wsFiles: WorkspaceFilesPayload | null;
  onOpenFilePicker: () => void;
  onInsertText: (snippet: string) => void;
  onOpenSideNote: () => void;
  onSelectNav: (nav: NavTarget) => void;
  onSelectRoute: (
    slotId: string | null,
    model: string | null,
    effort: string | null,
  ) => void;
  onOpenSettings: () => void;
  onRefreshMetadata: () => void;
}

function FamilyIcon({ family }: { family: string }) {
  if (family === "claude") {
    return (
      <svg width="15" height="15" viewBox="0 0 16 16" aria-hidden="true" className="shrink-0 text-[#d97757]">
        <g stroke="currentColor" strokeWidth="1.5" strokeLinecap="round">
          <line x1="8" y1="1.8" x2="8" y2="14.2" />
          <line x1="1.8" y1="8" x2="14.2" y2="8" />
          <line x1="3.6" y1="3.6" x2="12.4" y2="12.4" />
          <line x1="12.4" y1="3.6" x2="3.6" y2="12.4" />
        </g>
      </svg>
    );
  }
  if (family === "openai") {
    return (
      <svg width="15" height="15" viewBox="0 0 16 16" aria-hidden="true" className="shrink-0 text-ink">
        <circle cx="8" cy="8" r="5.6" fill="none" stroke="currentColor" strokeWidth="1.4" strokeDasharray="3.2 1.8" />
        <circle cx="8" cy="8" r="2.1" fill="none" stroke="currentColor" strokeWidth="1.3" />
      </svg>
    );
  }
  return <Sparkles className="h-3.5 w-3.5 shrink-0 text-[#3b82f6]" />;
}

function pickDefaultVariant(group: DiscoveredModelGroup): ModelEffortVariant {
  return (
    group.efforts.find((v) => v.effort === "high") ??
    group.efforts.find((v) => v.effort === "medium") ??
    group.efforts[0] ?? {
      effort: "default",
      label: "Default",
      cli_model: group.model_id,
    }
  );
}

function formatResetCountdown(iso: string | null | undefined, lang: Lang): string | null {
  if (!iso) return null;
  const target = Date.parse(iso);
  if (!Number.isFinite(target)) return null;
  const diffMs = target - Date.now();
  if (diffMs <= 0) {
    return lang === "zh" ? "即将重置" : "Resetting soon";
  }
  const totalMins = Math.floor(diffMs / 60_000);
  const days = Math.floor(totalMins / (60 * 24));
  const hours = Math.floor((totalMins % (60 * 24)) / 60);
  const mins = totalMins % 60;
  if (days > 0) {
    return lang === "zh" ? `${days}天 ${hours}小时后重置` : `Resets in ${days}d ${hours}h`;
  }
  if (hours > 0) {
    return lang === "zh" ? `${hours}小时 ${mins}分钟后重置` : `Resets in ${hours}h ${mins}m`;
  }
  return lang === "zh" ? `${Math.max(1, mins)}分钟后重置` : `Resets in ${Math.max(1, mins)}m`;
}

function formatSlotSubtitle(snap: QuotaSnapshot): string {
  const note = snap.live_quota?.raw_note?.trim();
  if (note) {
    if (note.startsWith("group=")) {
      return note.slice("group=".length);
    }
    if (note.includes("limit_id=")) {
      return note
        .replace(/limit_id=/g, "")
        .replace(/,\s*plan=/g, " · ")
        .trim();
    }
    return note;
  }
  return snap.slot.model || snap.slot.vendor;
}

function CircularQuotaRing({ pct }: { pct: number }) {
  const clamped = Math.max(0, Math.min(100, Math.round(pct)));
  const r = 7;
  const c = 2 * Math.PI * r;
  const offset = c * (1 - clamped / 100);
  const strokeColor =
    clamped >= 30
      ? "var(--ak-success)"
      : clamped > 0
        ? "var(--ak-warning)"
        : "var(--ak-hairline)";

  return (
    <svg
      width="18"
      height="18"
      viewBox="0 0 18 18"
      aria-hidden="true"
      className="shrink-0 -rotate-90"
    >
      <circle cx="9" cy="9" r={r} fill="none" stroke="var(--ak-hairline)" strokeWidth="2.2" />
      {clamped > 0 && (
        <circle
          cx="9"
          cy="9"
          r={r}
          fill="none"
          stroke={strokeColor}
          strokeWidth="2.2"
          strokeLinecap="round"
          strokeDasharray={c}
          strokeDashoffset={offset}
        />
      )}
    </svg>
  );
}

function usePopoverFallbackPosition(
  triggerRef: React.RefObject<HTMLButtonElement | null>,
  popoverRef: React.RefObject<HTMLDivElement | null>,
  onOpenReset?: () => void,
) {
  useEffect(() => {
    const pop = popoverRef.current;
    if (!pop) return;

    const handleToggle = (ev: Event) => {
      const te = ev as ToggleEvent;
      if (te.newState === "open") {
        onOpenReset?.();
        const supportsAnchor =
          typeof CSS !== "undefined" && CSS.supports("position-area: block-start");
        if (!supportsAnchor && triggerRef.current) {
          requestAnimationFrame(() => {
            const tr = triggerRef.current?.getBoundingClientRect();
            const pr = pop.getBoundingClientRect();
            if (!tr) return;
            const top = Math.max(12, tr.top - pr.height - 8);
            const left = Math.max(
              12,
              Math.min(tr.left, window.innerWidth - pr.width - 12),
            );
            pop.style.top = `${top}px`;
            pop.style.left = `${left}px`;
          });
        }
      }
    };

    pop.addEventListener("toggle", handleToggle);
    return () => pop.removeEventListener("toggle", handleToggle);
  }, [triggerRef, popoverRef, onOpenReset]);
}

export function ComposerToolbar({
  lang,
  activeBot,
  bots,
  snapshots,
  models,
  contextSummary,
  wsFiles,
  onOpenFilePicker,
  onInsertText,
  onOpenSideNote,
  onSelectNav,
  onSelectRoute,
  onOpenSettings,
  onRefreshMetadata,
}: ComposerToolbarProps) {
  const addId = useId();
  const modelId = useId();

  const addTriggerRef = useRef<HTMLButtonElement | null>(null);
  const addPopoverRef = useRef<HTMLDivElement | null>(null);
  const modelTriggerRef = useRef<HTMLButtonElement | null>(null);
  const modelPopoverRef = useRef<HTMLDivElement | null>(null);

  const [addSub, setAddSub] = useState<"docs" | "mentions" | "skills" | "context" | null>(
    null,
  );
  const [modelSub, setModelSub] = useState<
    { kind: "effort"; key: string; group: DiscoveredModelGroup } | { kind: "usage" } | null
  >(null);

  usePopoverFallbackPosition(addTriggerRef, addPopoverRef, () => setAddSub(null));
  usePopoverFallbackPosition(modelTriggerRef, modelPopoverRef, () => {
    setModelSub(null);
    onRefreshMetadata();
  });

  const hideAdd = () => {
    setAddSub(null);
    addPopoverRef.current?.hidePopover?.();
  };
  const hideModel = () => {
    setModelSub(null);
    modelPopoverRef.current?.hidePopover?.();
  };

  // Resolve current slot + concrete model + effort
  const uniformValue = <K extends "preferred_slot" | "model" | "reasoning_effort">(
    key: K,
  ): string | null => {
    if (activeBot) return activeBot[key];
    if (bots.length === 0) return null;
    const vals = bots.map((b) => b[key] ?? "");
    return new Set(vals).size === 1 && vals[0] !== "" ? vals[0] : null;
  };

  const selectedSlot = uniformValue("preferred_slot");
  const selectedModel = uniformValue("model");
  const selectedEffort = uniformValue("reasoning_effort");

  const isGroupSelected = (g: DiscoveredModelGroup): boolean => {
    if (!selectedModel) return false;
    if (selectedSlot && g.slot_id !== selectedSlot) return false;
    return (
      g.model_id === selectedModel ||
      g.efforts.some((e) => e.cli_model === selectedModel)
    );
  };

  const matchedGroup = selectedModel ? models.find(isGroupSelected) ?? null : null;

  const triggerLabel = (() => {
    if (matchedGroup) {
      const matchedVar = matchedGroup.efforts.find(
        (v) =>
          v.cli_model === selectedModel &&
          (!selectedEffort || v.effort === selectedEffort),
      );
      const effLbl =
        matchedVar && matchedVar.effort !== "default"
          ? matchedVar.label
          : selectedEffort
            ? selectedEffort.charAt(0).toUpperCase() + selectedEffort.slice(1)
            : null;
      return effLbl ? `${matchedGroup.display_name} · ${effLbl}` : matchedGroup.display_name;
    }
    if (selectedModel) {
      return selectedEffort ? `${selectedModel} · ${selectedEffort}` : selectedModel;
    }
    if (selectedSlot) {
      return selectedEffort ? `${selectedSlot} · ${selectedEffort}` : selectedSlot;
    }
    return activeBot ? `${activeBot.name} · Auto` : "Orchestrator · Auto";
  })();

  const minHeadroom =
    snapshots.length > 0 ? Math.min(...snapshots.map((s) => s.headroom_pct)) : 100;

  const docQuickList = [
    ...(wsFiles?.doc_files ?? []),
    ...(wsFiles?.preview_html_files ?? []).filter(
      (f) => f !== "apps/studio-web/dist/index.html",
    ),
  ].slice(0, 14);

  const skillsList = contextSummary?.skills ?? [];

  const contextPillars: Array<{ id: SharedContextPillar; label: string; count?: number }> = [
    { id: "plans", label: t(lang, "plans"), count: contextSummary?.plans.length },
    { id: "docs", label: t(lang, "docs"), count: contextSummary?.docs.length },
    { id: "designs", label: t(lang, "designs"), count: contextSummary?.designs.length },
    { id: "tasks", label: t(lang, "tasks"), count: contextSummary?.tasks.length },
    { id: "skills", label: t(lang, "skills"), count: contextSummary?.skills.length },
    { id: "memories", label: t(lang, "memories"), count: contextSummary?.memories_count },
  ];

  // Group discovered models by slot snapshot so section order stays aligned with quotas
  const slotSections = snapshots.map((snap) => ({
    snap,
    items: models.filter((m) => m.slot_id === snap.slot.slot_id),
  }));

  return (
    <div className="flex min-w-0 select-none items-center gap-1.5">
      {/* 1. (+) Add Context Trigger & Viewport-Aware Popover */}
      <button
        ref={addTriggerRef}
        type="button"
        popoverTarget={addId}
        title={t(lang, "addContext")}
        aria-label={t(lang, "addContext")}
        className="flex h-7 w-7 shrink-0 cursor-pointer items-center justify-center rounded-full border border-hairline bg-panel text-ink-secondary transition-colors hover:bg-raised-hover hover:text-ink"
      >
        <Plus className="h-3.5 w-3.5" />
      </button>

      <div ref={addPopoverRef} id={addId} popover="auto" className="ak-composer-popover">
        <div
          onMouseLeave={() => setAddSub(null)}
          className="flex flex-col-reverse gap-2 sm:flex-row sm:items-end"
        >
          {/* Primary Add Context Card */}
          <div className="w-[228px] rounded-2xl border border-hairline bg-composer p-1.5 shadow-[0_14px_38px_-12px_rgb(0_0_0/0.22)]">
            <div className="px-2.5 py-1 text-[11px] font-medium text-ink-tertiary">
              {t(lang, "addContext")}
            </div>

            <button
              type="button"
              onMouseEnter={() => setAddSub(null)}
              onClick={() => {
                hideAdd();
                onOpenFilePicker();
              }}
              className="flex w-full cursor-pointer items-center gap-2.5 rounded-xl px-2.5 py-1.5 text-left text-[13px] text-ink hover:bg-raised-hover"
            >
              <Paperclip className="h-3.5 w-3.5 shrink-0 text-ink-secondary" />
              <span className="min-w-0 flex-1 truncate">{t(lang, "uploadFiles")}</span>
            </button>

            <button
              type="button"
              onMouseEnter={() => setAddSub("docs")}
              onClick={() => setAddSub("docs")}
              className={`flex w-full cursor-pointer items-center gap-2.5 rounded-xl px-2.5 py-1.5 text-left text-[13px] text-ink hover:bg-raised-hover ${
                addSub === "docs" ? "bg-raised" : ""
              }`}
            >
              <FileText className="h-3.5 w-3.5 shrink-0 text-ink-secondary" />
              <span className="min-w-0 flex-1 truncate">{t(lang, "workspaceDocs")}</span>
              <ChevronRight className="h-3.5 w-3.5 shrink-0 text-ink-tertiary" />
            </button>

            <button
              type="button"
              onMouseEnter={() => setAddSub("mentions")}
              onClick={() => setAddSub("mentions")}
              className={`flex w-full cursor-pointer items-center gap-2.5 rounded-xl px-2.5 py-1.5 text-left text-[13px] text-ink hover:bg-raised-hover ${
                addSub === "mentions" ? "bg-raised" : ""
              }`}
            >
              <AtSign className="h-3.5 w-3.5 shrink-0 text-ink-secondary" />
              <span className="min-w-0 flex-1 truncate">{t(lang, "mentions")}</span>
              <ChevronRight className="h-3.5 w-3.5 shrink-0 text-ink-tertiary" />
            </button>

            <button
              type="button"
              onMouseEnter={() => setAddSub("skills")}
              onClick={() => setAddSub("skills")}
              className={`flex w-full cursor-pointer items-center gap-2.5 rounded-xl px-2.5 py-1.5 text-left text-[13px] text-ink hover:bg-raised-hover ${
                addSub === "skills" ? "bg-raised" : ""
              }`}
            >
              <Zap className="h-3.5 w-3.5 shrink-0 text-ink-secondary" />
              <span className="min-w-0 flex-1 truncate">{t(lang, "skills")}</span>
              {skillsList.length > 0 && (
                <span className="rounded-full bg-panel px-1.5 py-0.5 font-mono text-[10px] text-ink-tertiary">
                  {skillsList.length}
                </span>
              )}
              <ChevronRight className="h-3.5 w-3.5 shrink-0 text-ink-tertiary" />
            </button>

            <hr aria-hidden="true" className="my-1 border-edge" />

            <button
              type="button"
              onMouseEnter={() => setAddSub(null)}
              onClick={() => {
                hideAdd();
                onOpenSideNote();
              }}
              className="flex w-full cursor-pointer items-center gap-2.5 rounded-xl px-2.5 py-1.5 text-left text-[13px] text-ink hover:bg-raised-hover"
            >
              <MessageSquarePlus className="h-3.5 w-3.5 shrink-0 text-ink-secondary" />
              <span className="min-w-0 flex-1 truncate">{t(lang, "sideNote")}</span>
              <span className="font-mono text-[10.5px] text-ink-tertiary">⌘⇧K</span>
            </button>

            <button
              type="button"
              onMouseEnter={() => setAddSub("context")}
              onClick={() => setAddSub("context")}
              className={`flex w-full cursor-pointer items-center gap-2.5 rounded-xl px-2.5 py-1.5 text-left text-[13px] text-ink hover:bg-raised-hover ${
                addSub === "context" ? "bg-raised" : ""
              }`}
            >
              <Compass className="h-3.5 w-3.5 shrink-0 text-ink-secondary" />
              <span className="min-w-0 flex-1 truncate">{t(lang, "sharedContext")}</span>
              <ChevronRight className="h-3.5 w-3.5 shrink-0 text-ink-tertiary" />
            </button>
          </div>

          {/* Side Flyout Panel for Docs / Mentions / Skills / Shared Context */}
          {addSub && (
            <div className="max-h-[300px] w-[260px] overflow-y-auto rounded-2xl border border-hairline bg-composer p-1.5 shadow-[0_14px_38px_-12px_rgb(0_0_0/0.22)]">
              {addSub === "docs" && (
                <>
                  <div className="px-2.5 py-1 text-[11px] font-medium text-ink-tertiary">
                    {t(lang, "workspaceDocs")}
                  </div>
                  {docQuickList.length === 0 ? (
                    <div className="px-2.5 py-3 text-[12px] text-ink-tertiary">
                      {t(lang, "noDocsYet")}
                    </div>
                  ) : (
                    docQuickList.map((rel) => {
                      const tag = "[" + "file:" + rel + "] ";
                      return (
                        <button
                          key={rel}
                          type="button"
                          onClick={() => {
                            onInsertText(tag);
                            hideAdd();
                          }}
                          title={rel}
                          className="flex w-full cursor-pointer items-center gap-2 rounded-xl px-2.5 py-1.5 text-left font-mono text-[11.5px] text-ink hover:bg-raised-hover"
                        >
                          <FileText className="h-3.5 w-3.5 shrink-0 text-ink-tertiary" />
                          <span className="min-w-0 flex-1 truncate">{rel}</span>
                        </button>
                      );
                    })
                  )}
                </>
              )}

              {addSub === "mentions" && (
                <>
                  <div className="px-2.5 py-1 text-[11px] font-medium text-ink-tertiary">
                    {t(lang, "mentions")}
                  </div>
                  {bots.map((b) => (
                    <button
                      key={b.id}
                      type="button"
                      onClick={() => {
                        onInsertText(`@${b.id} `);
                        hideAdd();
                      }}
                      className="flex w-full cursor-pointer items-center gap-2.5 rounded-xl px-2.5 py-1.5 text-left hover:bg-raised-hover"
                    >
                      <BotAvatar botId={b.id} avatar={b.avatar} size="sm" />
                      <div className="min-w-0 flex-1">
                        <div className="truncate text-[12.5px] font-medium text-ink">
                          {b.name}
                        </div>
                        <div className="truncate font-mono text-[11px] text-ink-tertiary">
                          @{b.id}
                        </div>
                      </div>
                    </button>
                  ))}
                </>
              )}

              {addSub === "skills" && (
                <>
                  <div className="px-2.5 py-1 text-[11px] font-medium text-ink-tertiary">
                    {t(lang, "skills")}
                  </div>
                  {skillsList.length === 0 ? (
                    <div className="px-2.5 py-2 text-[12px] text-ink-tertiary">
                      {t(lang, "noSkillsYet")}
                    </div>
                  ) : (
                    skillsList.map((sk) => (
                      <button
                        key={sk.id}
                        type="button"
                        onClick={() => {
                          onInsertText(`/skill:${sk.slug} `);
                          hideAdd();
                        }}
                        className="flex w-full cursor-pointer items-center justify-between gap-2 rounded-xl px-2.5 py-1.5 text-left hover:bg-raised-hover"
                      >
                        <div className="min-w-0">
                          <div className="truncate text-[12.5px] font-medium text-ink">
                            {sk.title}
                          </div>
                          <div className="truncate font-mono text-[11px] text-ink-tertiary">
                            /{sk.slug}
                          </div>
                        </div>
                        <span
                          className={`shrink-0 rounded-full px-1.5 py-0.5 text-[10px] ${
                            sk.status === "active"
                              ? "bg-success/15 text-success"
                              : "bg-panel text-ink-tertiary"
                          }`}
                        >
                          {sk.status}
                        </span>
                      </button>
                    ))
                  )}
                  <hr aria-hidden="true" className="my-1 border-edge" />
                  <button
                    type="button"
                    onClick={() => {
                      hideAdd();
                      onSelectNav({ kind: "context", pillar: "skills" });
                    }}
                    className="flex w-full cursor-pointer items-center justify-between rounded-xl px-2.5 py-1.5 text-left text-[12.5px] font-medium text-accent-text hover:bg-raised-hover"
                  >
                    <span>{t(lang, "manageSkills")}</span>
                    <ChevronRight className="h-3.5 w-3.5" />
                  </button>
                </>
              )}

              {addSub === "context" && (
                <>
                  <div className="px-2.5 py-1 text-[11px] font-medium text-ink-tertiary">
                    {t(lang, "sharedContext")}
                  </div>
                  {contextPillars.map((p) => (
                    <button
                      key={p.id}
                      type="button"
                      onClick={() => {
                        hideAdd();
                        onSelectNav({ kind: "context", pillar: p.id });
                      }}
                      className="flex w-full cursor-pointer items-center justify-between gap-2 rounded-xl px-2.5 py-1.5 text-left text-[12.5px] text-ink hover:bg-raised-hover"
                    >
                      <span>{p.label}</span>
                      {typeof p.count === "number" && (
                        <span className="font-mono text-[11px] text-ink-tertiary">
                          {p.count}
                        </span>
                      )}
                    </button>
                  ))}
                </>
              )}
            </div>
          )}
        </div>
      </div>

      {/* 2. Concrete Model Picker & Live Usage Trigger & Popover */}
      <button
        ref={modelTriggerRef}
        type="button"
        popoverTarget={modelId}
        className="inline-flex h-7 min-w-0 cursor-pointer items-center gap-1.5 rounded-full px-2.5 text-[12.5px] font-medium text-ink-secondary transition-colors hover:bg-ink/[0.06] hover:text-ink"
      >
        <FamilyIcon family={matchedGroup?.family ?? "gemini"} />
        <span className="truncate">{triggerLabel}</span>
        {minHeadroom < 15 && (
          <span
            className="h-1.5 w-1.5 shrink-0 rounded-full bg-warning"
            title={`${minHeadroom}%`}
          />
        )}
        <ChevronDown className="h-3.5 w-3.5 shrink-0 text-ink-tertiary" />
      </button>

      <div ref={modelPopoverRef} id={modelId} popover="auto" className="ak-composer-popover">
        <div
          onMouseLeave={() => setModelSub(null)}
          className="flex flex-col-reverse gap-2 sm:flex-row sm:items-end"
        >
          {/* Main Concrete Models Card */}
          <div className="max-h-[420px] w-[292px] overflow-y-auto rounded-2xl border border-hairline bg-composer p-1.5 shadow-[0_14px_38px_-12px_rgb(0_0_0/0.22)]">
            <div className="px-2.5 py-1 text-[11px] font-medium text-ink-tertiary">
              Model
            </div>

            {/* Auto Router clears any hovered sub-card immediately */}
            <button
              type="button"
              onMouseEnter={() => setModelSub(null)}
              onClick={() => {
                onSelectRoute(null, null, null);
                hideModel();
              }}
              className="flex w-full cursor-pointer items-center justify-between gap-2 rounded-xl px-2.5 py-1.5 text-left text-[13px] text-ink hover:bg-raised-hover"
            >
              <span className="flex min-w-0 items-center gap-2">
                <Sparkles className="h-3.5 w-3.5 shrink-0 text-accent-text" />
                <span className="truncate font-medium">{t(lang, "autoRouter")}</span>
              </span>
              {!selectedSlot && !selectedModel && (
                <Check className="h-3.5 w-3.5 shrink-0 text-ink" />
              )}
            </button>

            {slotSections.map(({ snap, items }) => {
              const sid = snap.slot.slot_id;
              const pct5h = snap.live_quota?.primary_remaining_pct ?? snap.headroom_pct;
              return (
                <div key={sid} className="mt-1.5">
                  <div className="flex items-center justify-between px-2.5 py-1 text-[10.5px] font-medium text-ink-tertiary">
                    <span>{sid}</span>
                    <span className="font-mono tabular-nums">{pct5h}%</span>
                  </div>

                  {items.length === 0 ? (
                    <button
                      type="button"
                      onMouseEnter={() => setModelSub(null)}
                      onClick={() => {
                        onSelectRoute(sid, null, null);
                        hideModel();
                      }}
                      className="flex w-full cursor-pointer items-center justify-between gap-2 rounded-xl px-2.5 py-1.5 text-left text-[12.5px] text-ink hover:bg-raised-hover"
                    >
                      <span className="truncate">{sid} (Default)</span>
                      {selectedSlot === sid && !selectedModel && (
                        <Check className="h-3.5 w-3.5 text-ink" />
                      )}
                    </button>
                  ) : (
                    items.map((g) => {
                      const key = `${g.slot_id}:${g.model_id}`;
                      const selected = isGroupSelected(g);
                      const hasEfforts = g.efforts.length > 1;
                      const hovered =
                        modelSub?.kind === "effort" && modelSub.key === key;
                      const activeEffLabel = selected
                        ? g.efforts.find(
                            (v) =>
                              v.cli_model === selectedModel &&
                              (!selectedEffort || v.effort === selectedEffort),
                          )?.label ??
                          (selectedEffort
                            ? selectedEffort.charAt(0).toUpperCase() +
                              selectedEffort.slice(1)
                            : null)
                        : null;

                      return (
                        <button
                          key={key}
                          type="button"
                          onMouseEnter={() =>
                            hasEfforts
                              ? setModelSub({ kind: "effort", key, group: g })
                              : setModelSub(null)
                          }
                          onClick={() => {
                            const v = pickDefaultVariant(g);
                            onSelectRoute(
                              g.slot_id,
                              v.cli_model,
                              v.effort === "default" ? null : v.effort,
                            );
                            hideModel();
                          }}
                          className={`flex w-full cursor-pointer items-center justify-between gap-2 rounded-xl px-2.5 py-1.5 text-left hover:bg-raised-hover ${
                            hovered ? "bg-raised" : ""
                          }`}
                        >
                          <span className="flex min-w-0 items-center gap-2">
                            <FamilyIcon family={g.family} />
                            <span className="truncate text-[13px] font-medium text-ink">
                              {g.display_name}
                            </span>
                            {activeEffLabel && activeEffLabel !== "Default" && (
                              <span className="shrink-0 text-[11.5px] text-ink-tertiary">
                                {activeEffLabel}
                              </span>
                            )}
                          </span>
                          <span className="flex shrink-0 items-center gap-1">
                            {selected && <Check className="h-3.5 w-3.5 text-ink" />}
                            {hasEfforts && (
                              <ChevronRight className="h-3.5 w-3.5 text-ink-tertiary" />
                            )}
                          </span>
                        </button>
                      );
                    })
                  )}
                </div>
              );
            })}

            <hr aria-hidden="true" className="my-1.5 border-edge" />

            <button
              type="button"
              onMouseEnter={() => setModelSub({ kind: "usage" })}
              onClick={() => setModelSub({ kind: "usage" })}
              className={`flex w-full cursor-pointer items-center justify-between gap-2 rounded-xl px-2.5 py-1.5 text-left text-[13px] text-ink hover:bg-raised-hover ${
                modelSub?.kind === "usage" ? "bg-raised" : ""
              }`}
            >
              <span className="flex items-center gap-2">
                <Gauge className="h-3.5 w-3.5 shrink-0 text-ink-secondary" />
                <span>{t(lang, "viewUsage")}</span>
              </span>
              <ChevronRight className="h-3.5 w-3.5 shrink-0 text-ink-tertiary" />
            </button>
          </div>

          {/* Side Flyout: Model Thinking Effort */}
          {modelSub?.kind === "effort" && (
            <div className="w-[184px] rounded-2xl border border-hairline bg-composer p-1.5 shadow-[0_14px_38px_-12px_rgb(0_0_0/0.22)]">
              <div className="px-2.5 py-1 text-[11px] font-medium text-ink-tertiary">
                {t(lang, "thinkingEffort")}
              </div>
              {modelSub.group.efforts.map((opt) => {
                const active =
                  isGroupSelected(modelSub.group) &&
                  opt.cli_model === selectedModel &&
                  (!selectedEffort || opt.effort === selectedEffort);
                return (
                  <button
                    key={`${opt.cli_model}:${opt.effort}`}
                    type="button"
                    onClick={() => {
                      onSelectRoute(
                        modelSub.group.slot_id,
                        opt.cli_model,
                        opt.effort === "default" ? null : opt.effort,
                      );
                      hideModel();
                    }}
                    className="flex w-full cursor-pointer items-center justify-between rounded-xl px-2.5 py-1.5 text-left text-[13px] text-ink hover:bg-raised-hover"
                  >
                    <span>{opt.label}</span>
                    {active && <Check className="h-3.5 w-3.5 text-ink" />}
                  </button>
                );
              })}
            </div>
          )}

          {/* Side Flyout: Live Usage Rings */}
          {modelSub?.kind === "usage" && (
            <div className="w-[296px] rounded-2xl border border-hairline bg-composer p-3.5 shadow-[0_14px_38px_-12px_rgb(0_0_0/0.22)]">
              <div className="mb-3 flex items-center justify-between">
                <span className="text-[12px] font-semibold text-ink-secondary">
                  {t(lang, "usageTitle")}
                </span>
                <button
                  type="button"
                  onClick={onRefreshMetadata}
                  title={t(lang, "refresh")}
                  className="flex h-6 w-6 cursor-pointer items-center justify-center rounded-md text-ink-tertiary hover:bg-raised-hover hover:text-ink"
                >
                  <RefreshCw className="h-3 w-3" />
                </button>
              </div>

              {snapshots.length === 0 ? (
                <div className="py-3 text-[12px] text-ink-tertiary">
                  {t(lang, "noQuotaData")}
                </div>
              ) : (
                <div className="space-y-4">
                  {snapshots.map((snap) => {
                    const p5h =
                      snap.live_quota?.primary_remaining_pct ?? snap.headroom_pct;
                    const pWeek =
                      snap.live_quota?.secondary_remaining_pct ?? snap.headroom_pct;
                    const r5h = formatResetCountdown(
                      snap.live_quota?.primary_resets_at,
                      lang,
                    );
                    const rWeek = formatResetCountdown(
                      snap.live_quota?.secondary_resets_at,
                      lang,
                    );
                    return (
                      <div key={snap.slot.slot_id} className="space-y-2">
                        <div className="text-[13px] font-semibold text-ink">
                          {snap.slot.slot_id}
                          <span className="ml-1.5 text-[11.5px] font-normal text-ink-tertiary">
                            {formatSlotSubtitle(snap)}
                          </span>
                        </div>

                        <div className="flex items-center justify-between gap-2">
                          <div className="min-w-0">
                            <div className="text-[12px] text-ink-secondary">
                              {t(lang, "weeklyLimit")}
                            </div>
                            {rWeek && (
                              <div className="text-[11px] text-ink-tertiary">{rWeek}</div>
                            )}
                          </div>
                          <div className="flex shrink-0 items-center gap-2">
                            <span
                              className={`font-mono text-[12px] font-medium tabular-nums ${
                                pWeek === 0 ? "text-warning" : "text-ink"
                              }`}
                            >
                              {pWeek}% {t(lang, "leftPct")}
                            </span>
                            <CircularQuotaRing pct={pWeek} />
                          </div>
                        </div>

                        <div className="flex items-center justify-between gap-2">
                          <div className="min-w-0">
                            <div className="text-[12px] text-ink-secondary">
                              {t(lang, "fiveHourLimit")}
                            </div>
                            {r5h && (
                              <div className="text-[11px] text-ink-tertiary">{r5h}</div>
                            )}
                          </div>
                          <div className="flex shrink-0 items-center gap-2">
                            <span
                              className={`font-mono text-[12px] font-medium tabular-nums ${
                                p5h === 0 ? "text-warning" : "text-ink"
                              }`}
                            >
                              {p5h}% {t(lang, "leftPct")}
                            </span>
                            <CircularQuotaRing pct={p5h} />
                          </div>
                        </div>
                      </div>
                    );
                  })}
                </div>
              )}

              <hr aria-hidden="true" className="my-3 border-edge" />

              <button
                type="button"
                onClick={() => {
                  hideModel();
                  onOpenSettings();
                }}
                className="flex w-full cursor-pointer items-center justify-between rounded-xl px-2 py-1.5 text-[12px] font-medium text-ink-secondary hover:bg-raised-hover hover:text-ink"
              >
                <span className="flex items-center gap-1.5">
                  <Settings className="h-3.5 w-3.5" />
                  <span>{t(lang, "openSettings")}</span>
                </span>
                <ChevronRight className="h-3.5 w-3.5" />
              </button>
            </div>
          )}
        </div>
      </div>
    </div>
  );
}
