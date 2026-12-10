import React from "react";
import {
  BookOpen,
  CheckSquare,
  Compass,
  FolderOpen,
  Hash,
  Layers,
  Plus,
  Settings2,
  Sparkles,
  Zap,
} from "lucide-react";
import type { QuotaSnapshot, RoleBot, StudioContextSummary, StudioRunState } from "../lib/api";
import type { Lang } from "../lib/i18n";
import { t } from "../lib/i18n";

export type SharedContextPillar =
  | "plans"
  | "docs"
  | "designs"
  | "tasks"
  | "skills"
  | "memories";

export type NavTarget =
  | { kind: "chat"; threadId: string; botId?: string }
  | { kind: "context"; pillar: SharedContextPillar };

interface SidebarProps {
  lang: Lang;
  advanced: boolean;
  activeRepo: string;
  projects: string[];
  bots: RoleBot[];
  snapshots: QuotaSnapshot[];
  runState: StudioRunState;
  contextSummary: StudioContextSummary | null;
  nav: NavTarget;
  onSelectNav: (nav: NavTarget) => void;
  onSwitchRepo: (repo: string) => void;
  onOpenAddRepo: () => void;
  onOpenBotModal: (bot?: RoleBot) => void;
}

export function Sidebar({
  lang,
  advanced,
  activeRepo,
  projects,
  bots,
  snapshots,
  runState,
  contextSummary,
  nav,
  onSelectNav,
  onSwitchRepo,
  onOpenAddRepo,
  onOpenBotModal,
}: SidebarProps) {
  const pillars: Array<{
    id: SharedContextPillar;
    label: string;
    icon: React.ReactNode;
    meta?: number;
  }> = [
    {
      id: "plans",
      label: t(lang, "plans"),
      icon: <Compass className="h-4 w-4 text-ink-secondary" />,
      meta: contextSummary?.plans.length,
    },
    {
      id: "docs",
      label: t(lang, "docs"),
      icon: <BookOpen className="h-4 w-4 text-ink-secondary" />,
      meta: contextSummary?.docs.length,
    },
    {
      id: "designs",
      label: t(lang, "designs"),
      icon: <Layers className="h-4 w-4 text-ink-secondary" />,
      meta: contextSummary?.designs.length,
    },
    {
      id: "tasks",
      label: t(lang, "tasks"),
      icon: <CheckSquare className="h-4 w-4 text-ink-secondary" />,
      meta: contextSummary?.tasks.length,
    },
    {
      id: "skills",
      label: t(lang, "skills"),
      icon: <Zap className="h-4 w-4 text-ink-secondary" />,
      meta: contextSummary?.skills.length,
    },
    {
      id: "memories",
      label: t(lang, "memories"),
      icon: <Sparkles className="h-4 w-4 text-ink-secondary" />,
      meta: contextSummary?.memories_count,
    },
  ];

  const shortName = (p: string) => p.split("/").filter(Boolean).pop() || p;

  return (
    <aside className="flex h-full min-h-0 w-[264px] shrink-0 flex-col border-r border-edge bg-panel">
      {/* Project switcher */}
      <div className="flex items-center gap-1.5 border-b border-edge p-3">
        <select
          aria-label={t(lang, "openFolder")}
          value={activeRepo}
          onChange={(e) => onSwitchRepo(e.target.value)}
          className="h-8 min-w-0 flex-1 rounded-lg border border-hairline bg-raised px-2.5 text-[13px] font-medium text-ink"
        >
          {projects.map((p) => (
            <option key={p} value={p}>
              {shortName(p)}
            </option>
          ))}
        </select>
        <button
          type="button"
          title={t(lang, "openFolder")}
          onClick={onOpenAddRepo}
          className="flex h-8 w-8 shrink-0 cursor-pointer items-center justify-center rounded-lg border border-hairline bg-raised text-ink-secondary hover:bg-raised-hover hover:text-ink"
        >
          <FolderOpen className="h-4 w-4" />
        </button>
      </div>

      <div className="flex-1 space-y-4 overflow-y-auto px-2.5 py-3">
        {/* Channels */}
        <section>
          <div className="px-2 pb-1 text-[12px] font-medium text-ink-tertiary">
            {t(lang, "channels")}
          </div>
          <button
            type="button"
            onClick={() => onSelectNav({ kind: "chat", threadId: "team" })}
            className={`flex w-full cursor-pointer items-center gap-2.5 rounded-xl px-2.5 py-2 text-left text-[13.5px] ${
              nav.kind === "chat" && nav.threadId === "team"
                ? "bg-raised font-medium text-ink shadow-xs"
                : "text-ink-secondary hover:bg-ink/[0.06] hover:text-ink"
            }`}
          >
            <span className="flex h-7 w-7 items-center justify-center rounded-full bg-control text-ink">
              <Hash className="h-3.5 w-3.5" />
            </span>
            <span className="min-w-0 flex-1 truncate">{t(lang, "teamRoom")}</span>
            {runState.running && runState.thread_id === "team" && (
              <span
                className="h-2 w-2 rounded-full bg-accent"
                title={t(lang, "working")}
              />
            )}
          </button>
        </section>

        {/* Coordinators */}
        <section>
          <div className="flex items-center justify-between px-2 pb-1">
            <span className="text-[12px] font-medium text-ink-tertiary">
              {t(lang, "coordinators")}
            </span>
            <button
              type="button"
              onClick={() => onOpenBotModal(undefined)}
              title={t(lang, "newBot")}
              className="flex h-6 w-6 cursor-pointer items-center justify-center rounded-md text-ink-secondary hover:bg-ink/[0.06] hover:text-ink"
            >
              <Plus className="h-3.5 w-3.5" />
            </button>
          </div>
          <div className="space-y-0.5">
            {bots.map((bot) => {
              const tid = `bot-${bot.id}`;
              const active = nav.kind === "chat" && nav.threadId === tid;
              const isWorking =
                runState.running &&
                (runState.active_bot_id === bot.id || runState.thread_id === tid);

              return (
                <div
                  key={bot.id}
                  className={`group flex items-center gap-2 rounded-xl px-2 py-1.5 ${
                    active ? "bg-raised shadow-xs" : "hover:bg-ink/[0.06]"
                  }`}
                >
                  <button
                    type="button"
                    onClick={() =>
                      onSelectNav({ kind: "chat", threadId: tid, botId: bot.id })
                    }
                    className="flex min-w-0 flex-1 cursor-pointer items-center gap-2.5 text-left"
                  >
                    <span className="flex h-7 w-7 shrink-0 items-center justify-center rounded-full bg-control text-[15px]">
                      {bot.avatar}
                    </span>
                    <div className="min-w-0 flex-1">
                      <div className="truncate text-[13.5px] font-medium text-ink">
                        {bot.name}
                      </div>
                      <div className="truncate text-[11.5px] text-ink-tertiary">
                        {advanced && bot.preferred_slot
                          ? `${bot.preferred_slot}${bot.model ? ` · ${bot.model}` : ""}`
                          : bot.tagline}
                      </div>
                    </div>
                    {isWorking && (
                      <span
                        className="h-2 w-2 shrink-0 rounded-full bg-accent"
                        title={t(lang, "working")}
                      />
                    )}
                  </button>
                  <button
                    type="button"
                    aria-label={`${bot.name} settings`}
                    onClick={() => onOpenBotModal(bot)}
                    className="flex h-6 w-6 shrink-0 cursor-pointer items-center justify-center rounded-md text-ink-tertiary opacity-0 group-focus-within:opacity-100 group-hover:opacity-100 touch:opacity-100 hover:bg-control hover:text-ink"
                  >
                    <Settings2 className="h-3.5 w-3.5" />
                  </button>
                </div>
              );
            })}
          </div>
        </section>

        {/* 6-Pillar Shared Context */}
        <section>
          <div className="px-2 pb-1 text-[12px] font-medium text-ink-tertiary">
            {t(lang, "sharedContext")}
          </div>
          <div className="space-y-0.5">
            {pillars.map((p) => {
              const active = nav.kind === "context" && nav.pillar === p.id;
              return (
                <button
                  key={p.id}
                  type="button"
                  onClick={() => onSelectNav({ kind: "context", pillar: p.id })}
                  className={`flex w-full cursor-pointer items-center gap-2.5 rounded-xl px-2.5 py-1.5 text-left text-[13px] ${
                    active
                      ? "bg-raised font-medium text-ink shadow-xs"
                      : "text-ink-secondary hover:bg-ink/[0.06] hover:text-ink"
                  }`}
                >
                  {p.icon}
                  <span className="min-w-0 flex-1 truncate">{p.label}</span>
                  {advanced && typeof p.meta === "number" && (
                    <span className="font-mono text-[11px] tabular-nums text-ink-tertiary">
                      {p.meta}
                    </span>
                  )}
                </button>
              );
            })}
          </div>
        </section>
      </div>

      {/* Live Quota Footer (Advanced reveals full details) */}
      {snapshots.length > 0 && (
        <div className="border-t border-edge p-3">
          <div className="mb-1.5 text-[11.5px] font-medium text-ink-tertiary">
            {t(lang, "quota")}
          </div>
          <div className="space-y-2">
            {snapshots.map((s) => {
              const p5h = s.live_quota?.primary_remaining_pct ?? s.headroom_pct;
              const pw = s.live_quota?.secondary_remaining_pct;
              const barColor =
                p5h < 15 ? "bg-danger" : p5h < 35 ? "bg-warning" : "bg-success";
              return (
                <div key={s.slot.slot_id} className="space-y-1">
                  <div className="flex items-center justify-between text-[11.5px]">
                    <span className="truncate font-medium text-ink-secondary">
                      {s.slot.slot_id}
                    </span>
                    <span className="font-mono tabular-nums text-ink-tertiary">
                      5h {p5h}%{pw != null ? ` · W ${pw}%` : ""}
                    </span>
                  </div>
                  <div className="h-1.5 w-full overflow-hidden rounded-full bg-inset">
                    <div
                      className={`h-full rounded-full ${barColor}`}
                      style={{ width: `${Math.max(4, Math.min(100, p5h))}%` }}
                    />
                  </div>
                </div>
              );
            })}
          </div>
        </div>
      )}
    </aside>
  );
}
