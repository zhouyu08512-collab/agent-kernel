import { useCallback, useEffect, useId, useMemo, useRef, useState } from "react";
import {
  Activity,
  Bot,
  Briefcase,
  Check,
  Code2,
  Copy,
  Cpu,
  FolderGit2,
  Gauge,
  Keyboard,
  Palette,
  Pause,
  Play,
  Plus,
  RefreshCw,
  RotateCcw,
  Search,
  SlidersHorizontal,
  Sparkles,
  Square,
  X,
} from "lucide-react";
import type {
  KernelStatePayload,
  QuotaSnapshot,
  RoleBot,
} from "../lib/api";
import { formatHealth, studioApi } from "../lib/api";
import type { Lang } from "../lib/i18n";
import { t } from "../lib/i18n";
import type { ColorSchemePref } from "../lib/theme";
import { BotAvatar } from "./BotAvatar";

export type SettingsSection =
  | "general"
  | "appearance"
  | "models"
  | "execution"
  | "evolution"
  | "shortcuts";

export type SendKeyPref = "enter" | "mod-enter";
export type BusyBehaviorPref = "queue" | "steer";

interface SettingsDialogProps {
  open: boolean;
  lang: Lang;
  schemePref: ColorSchemePref;
  advanced: boolean;
  sendKey: SendKeyPref;
  busyBehavior: BusyBehaviorPref;
  activeRepo: string;
  projects: string[];
  bots: RoleBot[];
  snapshots: QuotaSnapshot[];
  onClose: () => void;
  onChangeLang: (lang: Lang) => void;
  onChangeScheme: (pref: ColorSchemePref) => void;
  onChangeAdvanced: (adv: boolean) => void;
  onChangeSendKey: (pref: SendKeyPref) => void;
  onChangeBusyBehavior: (pref: BusyBehaviorPref) => void;
  onSwitchRepo: (repo: string) => Promise<void>;
  onOpenAddRepo: () => void;
  onEditBot: (bot: RoleBot) => void;
  onResetLayout: () => void;
  onControlAction: (action: string) => Promise<void>;
  onRefreshAll: () => void;
}

function formatResetShort(iso: string | null | undefined, lang: Lang): string | null {
  if (!iso) return null;
  const target = Date.parse(iso);
  if (!Number.isFinite(target)) return null;
  const diffMs = target - Date.now();
  if (diffMs <= 0) return lang === "zh" ? "即将重置" : "Resetting soon";
  const mins = Math.floor(diffMs / 60_000);
  const days = Math.floor(mins / 1440);
  const hrs = Math.floor((mins % 1440) / 60);
  const remMins = mins % 60;
  if (days > 0) {
    return lang === "zh" ? `${days}天 ${hrs}小时后重置` : `Resets in ${days}d ${hrs}h`;
  }
  if (hrs > 0) {
    return lang === "zh" ? `${hrs}小时 ${remMins}分钟后重置` : `Resets in ${hrs}h ${remMins}m`;
  }
  return lang === "zh" ? `${Math.max(1, remMins)}分钟后重置` : `Resets in ${Math.max(1, remMins)}m`;
}

function SettingsRing({ pct }: { pct: number }) {
  const clamped = Math.max(0, Math.min(100, Math.round(pct)));
  const r = 8;
  const c = 2 * Math.PI * r;
  const offset = c * (1 - clamped / 100);
  const stroke =
    clamped >= 30
      ? "var(--ak-success)"
      : clamped > 0
        ? "var(--ak-warning)"
        : "var(--ak-hairline)";
  return (
    <svg width="20" height="20" viewBox="0 0 20 20" aria-hidden="true" className="shrink-0 -rotate-90">
      <circle cx="10" cy="10" r={r} fill="none" stroke="var(--ak-hairline)" strokeWidth="2.4" />
      {clamped > 0 && (
        <circle
          cx="10"
          cy="10"
          r={r}
          fill="none"
          stroke={stroke}
          strokeWidth="2.4"
          strokeLinecap="round"
          strokeDasharray={c}
          strokeDashoffset={offset}
        />
      )}
    </svg>
  );
}

export function SettingsDialog({
  open,
  lang,
  schemePref,
  advanced,
  sendKey,
  busyBehavior,
  activeRepo,
  projects,
  bots,
  snapshots,
  onClose,
  onChangeLang,
  onChangeScheme,
  onChangeAdvanced,
  onChangeSendKey,
  onChangeBusyBehavior,
  onSwitchRepo,
  onOpenAddRepo,
  onEditBot,
  onResetLayout,
  onControlAction,
  onRefreshAll,
}: SettingsDialogProps) {
  const dialogRef = useRef<HTMLDialogElement>(null);
  const titleId = useId();
  const [section, setSection] = useState<SettingsSection>("general");
  const [search, setSearch] = useState("");
  const [kernelState, setKernelState] = useState<KernelStatePayload | null>(null);
  const [loadingState, setLoadingState] = useState(false);
  const [copiedId, setCopiedId] = useState<string | null>(null);
  const [layoutNotice, setLayoutNotice] = useState(false);

  const loadKernelState = useCallback(async () => {
    setLoadingState(true);
    try {
      const data = await studioApi.getState();
      setKernelState(data);
    } catch {
      // ignore offline transient error
    } finally {
      setLoadingState(false);
    }
  }, []);

  useEffect(() => {
    const el = dialogRef.current;
    if (!el) return;
    if (open && !el.open) {
      el.returnValue = "";
      el.showModal();
      void loadKernelState();
    } else if (!open && el.open) {
      el.close();
    }
  }, [open, loadKernelState]);

  useEffect(() => {
    const el = dialogRef.current;
    if (!el) return;
    const handleClose = () => {
      el.returnValue = "";
      onClose();
    };
    el.addEventListener("close", handleClose);
    return () => el.removeEventListener("close", handleClose);
  }, [onClose]);

  const categories = useMemo(
    () =>
      [
        {
          id: "general" as const,
          label: t(lang, "settingsGeneral"),
          icon: <SlidersHorizontal className="h-4 w-4 shrink-0" />,
          keywords: "general language input queue steer enter send layout",
        },
        {
          id: "appearance" as const,
          label: t(lang, "settingsAppearance"),
          icon: <Palette className="h-4 w-4 shrink-0" />,
          keywords: "appearance theme daylight midnight dark light system split layout",
        },
        {
          id: "models" as const,
          label: t(lang, "settingsModelsUsage"),
          icon: <Gauge className="h-4 w-4 shrink-0" />,
          keywords: "models quota usage 5h weekly antigravity codex slots routing bots",
        },
        {
          id: "execution" as const,
          label: t(lang, "settingsExecution"),
          icon: <Activity className="h-4 w-4 shrink-0" />,
          keywords: "execution task swarm subtasks pause resume cancel live state",
        },
        {
          id: "evolution" as const,
          label: t(lang, "settingsEvolution"),
          icon: <Sparkles className="h-4 w-4 shrink-0" />,
          keywords: "evolution proposals doctor blackbox diagnostics telemetry cli",
        },
        {
          id: "shortcuts" as const,
          label: t(lang, "settingsShortcuts"),
          icon: <Keyboard className="h-4 w-4 shrink-0" />,
          keywords: "shortcuts keyboard paste screenshot command palette side note",
        },
      ] as const,
    [lang],
  );

  const q = search.trim().toLowerCase();
  const visibleCategories = q
    ? categories.filter(
        (c) => c.label.toLowerCase().includes(q) || c.keywords.includes(q),
      )
    : categories;

  const currentMeta =
    categories.find((c) => c.id === section) ?? categories[0];

  const copyCommand = (id: string, cmd: string) => {
    void navigator.clipboard?.writeText(cmd);
    setCopiedId(id);
    setTimeout(() => setCopiedId(null), 1500);
  };

  const liveTask = kernelState?.live_state ?? null;
  const evoProposals = kernelState?.evolution_proposals ?? [];
  const shortName = (p: string) => p.split("/").filter(Boolean).pop() || p;

  return (
    <dialog
      ref={dialogRef}
      aria-labelledby={titleId}
      className="ak-settings-dialog"
      {...({ closedby: "any" } as Record<string, string>)}
      onClick={(e) => {
        if (e.target === dialogRef.current) {
          dialogRef.current?.close();
        }
      }}
    >
      <div className="flex h-full min-h-0 flex-col md:flex-row">
        {/* Left Navigation Column (Antigravity / Codex style) */}
        <aside className="flex w-full shrink-0 select-none flex-col border-b border-edge bg-panel p-3 md:w-[236px] md:border-b-0 md:border-r">
          <div className="mb-2.5 flex items-center justify-between px-1.5">
            <span className="text-[12px] font-semibold text-ink-secondary">
              {t(lang, "settings")}
            </span>
          </div>

          <label className="mb-3 flex items-center gap-2 rounded-xl border border-hairline bg-composer px-2.5 py-1.5 text-[12.5px]">
            <Search className="h-3.5 w-3.5 shrink-0 text-ink-tertiary" />
            <input
              value={search}
              onChange={(e) => setSearch(e.target.value)}
              placeholder={t(lang, "searchSettings")}
              className="min-w-0 flex-1 bg-transparent text-ink placeholder:text-ink-tertiary focus:outline-none"
            />
          </label>

          <div className="min-h-0 flex-1 space-y-4 overflow-y-auto pr-0.5">
            <div className="space-y-0.5">
              {visibleCategories.map((cat) => {
                const active = section === cat.id;
                return (
                  <button
                    key={cat.id}
                    type="button"
                    onClick={() => setSection(cat.id)}
                    className={`flex w-full cursor-pointer items-center gap-2.5 rounded-xl px-2.5 py-2 text-left text-[13px] transition-colors ${
                      active
                        ? "bg-raised font-semibold text-ink"
                        : "text-ink-secondary hover:bg-ink/[0.06] hover:text-ink"
                    }`}
                  >
                    <span className={active ? "text-ink" : "text-ink-tertiary"}>
                      {cat.icon}
                    </span>
                    <span className="min-w-0 flex-1 truncate">{cat.label}</span>
                  </button>
                );
              })}
            </div>

            {/* Projects section just like Antigravity left rail */}
            <div className="space-y-1 border-t border-edge pt-3">
              <div className="flex items-center justify-between px-2 text-[11px] font-medium text-ink-tertiary">
                <span>{t(lang, "settingsProjects")}</span>
                <button
                  type="button"
                  onClick={() => {
                    dialogRef.current?.close();
                    onOpenAddRepo();
                  }}
                  title={t(lang, "openFolder")}
                  className="flex h-5 w-5 cursor-pointer items-center justify-center rounded text-ink-tertiary hover:bg-ink/[0.06] hover:text-ink"
                >
                  <Plus className="h-3.5 w-3.5" />
                </button>
              </div>
              {projects.map((proj) => {
                const active = proj === activeRepo;
                return (
                  <button
                    key={proj}
                    type="button"
                    onClick={() => void onSwitchRepo(proj).then(() => void loadKernelState())}
                    title={proj}
                    className={`flex w-full cursor-pointer items-center gap-2 rounded-xl px-2.5 py-1.5 text-left text-[12.5px] ${
                      active
                        ? "bg-raised font-medium text-ink"
                        : "text-ink-secondary hover:bg-ink/[0.06] hover:text-ink"
                    }`}
                  >
                    <FolderGit2 className="h-3.5 w-3.5 shrink-0 text-ink-tertiary" />
                    <span className="min-w-0 flex-1 truncate">{shortName(proj)}</span>
                    {active && <Check className="h-3 w-3 shrink-0 text-accent-text" />}
                  </button>
                );
              })}
            </div>
          </div>
        </aside>

        {/* Right Detail Content Column */}
        <section className="flex min-h-0 min-w-0 flex-1 flex-col bg-composer">
          <header className="flex shrink-0 select-none items-center justify-between border-b border-edge px-6 py-4">
            <h1 id={titleId} className="m-0 text-[18px] font-semibold text-ink">
              {currentMeta.label}
            </h1>
            <button
              type="button"
              aria-label="Close settings"
              onClick={() => dialogRef.current?.close()}
              className="flex h-8 w-8 cursor-pointer items-center justify-center rounded-full text-ink-secondary hover:bg-raised-hover hover:text-ink"
            >
              <X className="h-4 w-4" />
            </button>
          </header>

          <div className="min-h-0 flex-1 space-y-6 overflow-y-auto px-6 py-5">
            {section === "general" && (
              <>
                {/* Interface Layout 2-Card Picker (Antigravity style) */}
                <div className="space-y-2.5">
                  <div className="text-[13px] font-semibold text-ink">
                    {t(lang, "interfaceLayout")}
                  </div>
                  <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
                    <button
                      type="button"
                      onClick={() => onChangeAdvanced(false)}
                      className={`flex cursor-pointer flex-col items-start gap-2 rounded-2xl border p-4 text-left transition-colors ${
                        !advanced
                          ? "border-accent bg-accent/8"
                          : "border-hairline bg-panel/60 hover:bg-panel"
                      }`}
                    >
                      <Briefcase className="h-4 w-4 text-ink-secondary" />
                      <div className="text-[13.5px] font-semibold text-ink">
                        {t(lang, "focusModeTitle")}
                      </div>
                      <p className="m-0 text-[12px] leading-5 text-ink-secondary">
                        {t(lang, "focusModeDesc")}
                      </p>
                    </button>

                    <button
                      type="button"
                      onClick={() => onChangeAdvanced(true)}
                      className={`flex cursor-pointer flex-col items-start gap-2 rounded-2xl border p-4 text-left transition-colors ${
                        advanced
                          ? "border-accent bg-accent/8"
                          : "border-hairline bg-panel/60 hover:bg-panel"
                      }`}
                    >
                      <Code2 className="h-4 w-4 text-ink-secondary" />
                      <div className="text-[13.5px] font-semibold text-ink">
                        {t(lang, "engineeringModeTitle")}
                      </div>
                      <p className="m-0 text-[12px] leading-5 text-ink-secondary">
                        {t(lang, "engineeringModeDesc")}
                      </p>
                    </button>
                  </div>
                </div>

                {/* Input Box Settings */}
                <div className="space-y-2.5">
                  <div className="text-[13px] font-semibold text-ink">
                    {t(lang, "inputBox")}
                  </div>
                  <div className="divide-y divide-edge rounded-2xl border border-hairline bg-panel/50">
                    <div className="flex flex-wrap items-center justify-between gap-3 px-4 py-3">
                      <span className="text-[13px] text-ink">
                        {t(lang, "queuedMessages")}
                      </span>
                      <div className="inline-flex rounded-xl border border-hairline bg-composer p-0.5 text-[12px]">
                        <button
                          type="button"
                          aria-pressed={busyBehavior === "queue"}
                          onClick={() => onChangeBusyBehavior("queue")}
                          className={`cursor-pointer rounded-lg px-3 py-1 ${
                            busyBehavior === "queue"
                              ? "bg-ink font-medium text-app"
                              : "text-ink-secondary hover:text-ink"
                          }`}
                        >
                          {t(lang, "queuedQueue")}
                        </button>
                        <button
                          type="button"
                          aria-pressed={busyBehavior === "steer"}
                          onClick={() => onChangeBusyBehavior("steer")}
                          className={`cursor-pointer rounded-lg px-3 py-1 ${
                            busyBehavior === "steer"
                              ? "bg-ink font-medium text-app"
                              : "text-ink-secondary hover:text-ink"
                          }`}
                        >
                          {t(lang, "queuedSteer")}
                        </button>
                      </div>
                    </div>

                    <div className="flex flex-wrap items-center justify-between gap-3 px-4 py-3">
                      <span className="text-[13px] text-ink">
                        {t(lang, "sendKeyLabel")}
                      </span>
                      <div className="inline-flex rounded-xl border border-hairline bg-composer p-0.5 text-[12px]">
                        <button
                          type="button"
                          aria-pressed={sendKey === "enter"}
                          onClick={() => onChangeSendKey("enter")}
                          className={`cursor-pointer rounded-lg px-3 py-1 ${
                            sendKey === "enter"
                              ? "bg-ink font-medium text-app"
                              : "text-ink-secondary hover:text-ink"
                          }`}
                        >
                          {t(lang, "sendKeyEnter")}
                        </button>
                        <button
                          type="button"
                          aria-pressed={sendKey === "mod-enter"}
                          onClick={() => onChangeSendKey("mod-enter")}
                          className={`cursor-pointer rounded-lg px-3 py-1 ${
                            sendKey === "mod-enter"
                              ? "bg-ink font-medium text-app"
                              : "text-ink-secondary hover:text-ink"
                          }`}
                        >
                          {t(lang, "sendKeyModEnter")}
                        </button>
                      </div>
                    </div>

                    <div className="flex flex-wrap items-center justify-between gap-3 px-4 py-3">
                      <span className="text-[13px] text-ink">Language / 语言</span>
                      <div className="inline-flex rounded-xl border border-hairline bg-composer p-0.5 text-[12px]">
                        <button
                          type="button"
                          aria-pressed={lang === "zh"}
                          onClick={() => onChangeLang("zh")}
                          className={`cursor-pointer rounded-lg px-3 py-1 ${
                            lang === "zh"
                              ? "bg-ink font-medium text-app"
                              : "text-ink-secondary hover:text-ink"
                          }`}
                        >
                          中文
                        </button>
                        <button
                          type="button"
                          aria-pressed={lang === "en"}
                          onClick={() => onChangeLang("en")}
                          className={`cursor-pointer rounded-lg px-3 py-1 ${
                            lang === "en"
                              ? "bg-ink font-medium text-app"
                              : "text-ink-secondary hover:text-ink"
                          }`}
                        >
                          English
                        </button>
                      </div>
                    </div>
                  </div>
                </div>
              </>
            )}

            {section === "appearance" && (
              <div className="space-y-5">
                <div className="space-y-2.5">
                  <div className="text-[13px] font-semibold text-ink">Theme</div>
                  <div className="grid grid-cols-1 gap-3 sm:grid-cols-3">
                    {(
                      [
                        {
                          val: "light dark" as const,
                          label: t(lang, "themeSystem"),
                          preview: "linear-gradient(135deg, #fcfcfc 50%, #121212 50%)",
                        },
                        {
                          val: "light" as const,
                          label: t(lang, "themeLight"),
                          preview: "#fcfcfc",
                        },
                        {
                          val: "dark" as const,
                          label: t(lang, "themeDark"),
                          preview: "#121212",
                        },
                      ] as const
                    ).map((opt) => {
                      const active = schemePref === opt.val;
                      return (
                        <button
                          key={opt.val}
                          type="button"
                          aria-pressed={active}
                          onClick={() => onChangeScheme(opt.val)}
                          className={`flex cursor-pointer flex-col gap-2.5 rounded-2xl border p-3.5 text-left transition-colors ${
                            active
                              ? "border-accent bg-accent/8"
                              : "border-hairline bg-panel/60 hover:bg-panel"
                          }`}
                        >
                          <div
                            className="h-12 w-full rounded-xl border border-hairline"
                            style={{ background: opt.preview }}
                          />
                          <div className="flex items-center justify-between text-[13px] font-medium text-ink">
                            <span>{opt.label}</span>
                            {active && <Check className="h-3.5 w-3.5 text-accent-text" />}
                          </div>
                        </button>
                      );
                    })}
                  </div>
                </div>

                <div className="flex items-center justify-between rounded-2xl border border-hairline bg-panel/50 px-4 py-3">
                  <div>
                    <div className="text-[13px] font-medium text-ink">
                      {t(lang, "resetLayout")}
                    </div>
                    {layoutNotice && (
                      <div className="text-[11.5px] text-success">
                        {t(lang, "resetLayoutDone")}
                      </div>
                    )}
                  </div>
                  <button
                    type="button"
                    onClick={() => {
                      onResetLayout();
                      setLayoutNotice(true);
                      setTimeout(() => setLayoutNotice(false), 2000);
                    }}
                    className="inline-flex cursor-pointer items-center gap-1.5 rounded-xl border border-hairline bg-composer px-3 py-1.5 text-[12px] font-medium text-ink hover:bg-raised-hover"
                  >
                    <RotateCcw className="h-3.5 w-3.5" />
                    <span>Reset</span>
                  </button>
                </div>
              </div>
            )}

            {section === "models" && (
              <div className="space-y-6">
                <div className="space-y-2.5">
                  <div className="flex items-center justify-between">
                    <div className="text-[13px] font-semibold text-ink">
                      {t(lang, "quota")}
                    </div>
                    <button
                      type="button"
                      onClick={() => {
                        onRefreshAll();
                        void loadKernelState();
                      }}
                      className="inline-flex cursor-pointer items-center gap-1 rounded-lg border border-hairline bg-panel px-2.5 py-1 text-[11.5px] text-ink-secondary hover:text-ink"
                    >
                      <RefreshCw className="h-3 w-3" />
                      <span>{t(lang, "refresh")}</span>
                    </button>
                  </div>

                  {snapshots.length === 0 ? (
                    <div className="rounded-2xl border border-hairline bg-panel/50 p-4 text-[12.5px] text-ink-tertiary">
                      {t(lang, "noQuotaData")}
                    </div>
                  ) : (
                    <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
                      {snapshots.map((s) => {
                        const p5h =
                          s.live_quota?.primary_remaining_pct ?? s.headroom_pct;
                        const pw =
                          s.live_quota?.secondary_remaining_pct ?? s.headroom_pct;
                        const r5h = formatResetShort(
                          s.live_quota?.primary_resets_at,
                          lang,
                        );
                        const rWeek = formatResetShort(
                          s.live_quota?.secondary_resets_at,
                          lang,
                        );
                        return (
                          <div
                            key={s.slot.slot_id}
                            className="space-y-3 rounded-2xl border border-hairline bg-panel/60 p-4"
                          >
                            <div className="flex items-center justify-between gap-2">
                              <div className="flex items-center gap-2 font-semibold text-[13.5px] text-ink">
                                <Cpu className="h-4 w-4 text-ink-tertiary" />
                                <span>{s.slot.slot_id}</span>
                              </div>
                              <span className="rounded-full bg-composer px-2 py-0.5 font-mono text-[10.5px] text-success">
                                {formatHealth(s.effective_health)}
                              </span>
                            </div>

                            <div className="flex items-center justify-between gap-2">
                              <div>
                                <div className="text-[12.5px] text-ink-secondary">
                                  {t(lang, "weeklyLimit")}
                                </div>
                                {rWeek && (
                                  <div className="text-[11px] text-ink-tertiary">
                                    {rWeek}
                                  </div>
                                )}
                              </div>
                              <div className="flex items-center gap-2">
                                <span className="font-mono text-[12.5px] font-medium tabular-nums text-ink">
                                  {pw}% {t(lang, "leftPct")}
                                </span>
                                <SettingsRing pct={pw} />
                              </div>
                            </div>

                            <div className="flex items-center justify-between gap-2">
                              <div>
                                <div className="text-[12.5px] text-ink-secondary">
                                  {t(lang, "fiveHourLimit")}
                                </div>
                                {r5h && (
                                  <div className="text-[11px] text-ink-tertiary">
                                    {r5h}
                                  </div>
                                )}
                              </div>
                              <div className="flex items-center gap-2">
                                <span className="font-mono text-[12.5px] font-medium tabular-nums text-ink">
                                  {p5h}% {t(lang, "leftPct")}
                                </span>
                                <SettingsRing pct={p5h} />
                              </div>
                            </div>
                          </div>
                        );
                      })}
                    </div>
                  )}
                </div>

                {/* Coordinator Routing Table */}
                <div className="space-y-2.5">
                  <div className="text-[13px] font-semibold text-ink">
                    {t(lang, "coordinatorRouting")}
                  </div>
                  <div className="divide-y divide-edge rounded-2xl border border-hairline bg-panel/50">
                    {bots.map((b) => (
                      <div
                        key={b.id}
                        className="flex flex-wrap items-center justify-between gap-3 px-4 py-2.5"
                      >
                        <div className="flex min-w-0 items-center gap-2.5">
                          <BotAvatar botId={b.id} avatar={b.avatar} size="md" />
                          <div className="min-w-0">
                            <div className="truncate text-[13px] font-medium text-ink">
                              {b.name}{" "}
                              <span className="font-mono text-[11px] text-ink-tertiary">
                                @{b.id}
                              </span>
                            </div>
                            <div className="truncate font-mono text-[11px] text-ink-secondary">
                              {b.preferred_slot ?? "auto"}
                              {b.model ? ` · ${b.model}` : ""}
                              {b.reasoning_effort ? ` · ${b.reasoning_effort}` : ""}
                            </div>
                          </div>
                        </div>
                        <button
                          type="button"
                          onClick={() => {
                            dialogRef.current?.close();
                            onEditBot(b);
                          }}
                          className="inline-flex cursor-pointer items-center gap-1 rounded-lg border border-hairline bg-composer px-2.5 py-1 text-[11.5px] font-medium text-ink hover:bg-raised-hover"
                        >
                          <Bot className="h-3 w-3" />
                          <span>{t(lang, "editBot")}</span>
                        </button>
                      </div>
                    ))}
                  </div>
                </div>
              </div>
            )}

            {section === "execution" && (
              <div className="space-y-5">
                <div className="flex items-center justify-between">
                  <div className="text-[13px] font-semibold text-ink">
                    {t(lang, "activeTask")}
                  </div>
                  <button
                    type="button"
                    onClick={() => void loadKernelState()}
                    className="inline-flex cursor-pointer items-center gap-1 rounded-lg border border-hairline bg-panel px-2.5 py-1 text-[11.5px] text-ink-secondary hover:text-ink"
                  >
                    <RefreshCw className={`h-3 w-3 ${loadingState ? "animate-spin" : ""}`} />
                    <span>{t(lang, "refresh")}</span>
                  </button>
                </div>

                {!liveTask ? (
                  <div className="rounded-2xl border border-hairline bg-panel/50 p-5 text-[13px] text-ink-tertiary">
                    {t(lang, "noActiveTask")}
                  </div>
                ) : (
                  <>
                    <div className="space-y-3 rounded-2xl border border-hairline bg-panel/60 p-4">
                      <div className="flex flex-wrap items-center justify-between gap-2">
                        <div className="flex flex-wrap items-center gap-2">
                          <span className="font-mono text-[13px] font-semibold text-ink">
                            {liveTask.task_id}
                          </span>
                          {liveTask.stage && (
                            <span className="rounded-full border border-hairline bg-composer px-2 py-0.5 font-mono text-[11px] text-accent-text">
                              {liveTask.stage}
                            </span>
                          )}
                          {typeof liveTask.score === "number" && (
                            <span className="rounded-full bg-success/12 px-2 py-0.5 font-mono text-[11px] font-medium text-success">
                              score {liveTask.score.toFixed(2)}
                            </span>
                          )}
                        </div>

                        <div className="flex items-center gap-1.5">
                          <button
                            type="button"
                            onClick={() => void onControlAction("pause").then(() => void loadKernelState())}
                            className="inline-flex cursor-pointer items-center gap-1 rounded-lg border border-hairline bg-composer px-2.5 py-1 text-[11.5px] text-ink hover:bg-raised-hover"
                          >
                            <Pause className="h-3 w-3" />
                            <span>{t(lang, "pauseTask")}</span>
                          </button>
                          <button
                            type="button"
                            onClick={() => void onControlAction("resume").then(() => void loadKernelState())}
                            className="inline-flex cursor-pointer items-center gap-1 rounded-lg border border-hairline bg-composer px-2.5 py-1 text-[11.5px] text-ink hover:bg-raised-hover"
                          >
                            <Play className="h-3 w-3" />
                            <span>{t(lang, "resumeTask")}</span>
                          </button>
                          <button
                            type="button"
                            onClick={() => void onControlAction("cancel").then(() => void loadKernelState())}
                            className="inline-flex cursor-pointer items-center gap-1 rounded-lg border border-danger/35 bg-danger/10 px-2.5 py-1 text-[11.5px] text-danger hover:bg-danger/20"
                          >
                            <Square className="h-3 w-3" />
                            <span>{t(lang, "cancelTask")}</span>
                          </button>
                        </div>
                      </div>

                      {liveTask.goal && (
                        <p className="m-0 text-[12.5px] leading-6 text-ink-secondary">
                          {liveTask.goal}
                        </p>
                      )}

                      {liveTask.delivery_ref && (
                        <div className="font-mono text-[11.5px] text-ink-tertiary">
                          delivery_ref: <span className="text-ink">{liveTask.delivery_ref}</span>
                        </div>
                      )}
                    </div>

                    {liveTask.subtasks && liveTask.subtasks.length > 0 && (
                      <div className="space-y-2">
                        <div className="text-[13px] font-semibold text-ink">
                          {t(lang, "subtasksTitle")}
                        </div>
                        <div className="overflow-x-auto rounded-2xl border border-hairline bg-panel/40">
                          <table className="w-full border-collapse text-left text-[12px]">
                            <thead>
                              <tr className="border-b border-hairline bg-panel text-ink-secondary">
                                <th className="px-3.5 py-2 font-semibold">Slice</th>
                                <th className="px-3.5 py-2 font-semibold">Kind</th>
                                <th className="px-3.5 py-2 font-semibold">Slot</th>
                                <th className="px-3.5 py-2 font-semibold">Tokens</th>
                                <th className="px-3.5 py-2 font-semibold">Status</th>
                              </tr>
                            </thead>
                            <tbody>
                              {liveTask.subtasks.map((st) => (
                                <tr key={st.id} className="border-b border-edge last:border-b-0">
                                  <td className="px-3.5 py-2 font-mono font-medium text-ink">
                                    {st.id}
                                  </td>
                                  <td className="px-3.5 py-2 font-mono text-ink-secondary">
                                    {st.kind}
                                  </td>
                                  <td className="px-3.5 py-2 font-mono text-ink-secondary">
                                    {st.slot_id ?? "-"}
                                  </td>
                                  <td className="px-3.5 py-2 font-mono tabular-nums text-ink-secondary">
                                    {typeof st.tokens === "number" ? st.tokens.toLocaleString() : "-"}
                                  </td>
                                  <td className="px-3.5 py-2">
                                    <span className="rounded-full bg-composer px-2 py-0.5 font-mono text-[10.5px] text-ink">
                                      {st.status}
                                    </span>
                                  </td>
                                </tr>
                              ))}
                            </tbody>
                          </table>
                        </div>
                      </div>
                    )}
                  </>
                )}
              </div>
            )}

            {section === "evolution" && (
              <div className="space-y-6">
                <div className="space-y-2.5">
                  <div className="text-[13px] font-semibold text-ink">
                    {t(lang, "evolutionTitle")}
                  </div>
                  {evoProposals.length === 0 ? (
                    <div className="rounded-2xl border border-hairline bg-panel/50 p-4 text-[12.5px] text-ink-tertiary">
                      {t(lang, "evolutionEmpty")}
                    </div>
                  ) : (
                    <div className="space-y-2.5">
                      {evoProposals.map((p) => (
                        <div
                          key={p.id}
                          className="space-y-2 rounded-2xl border border-hairline bg-panel/60 p-4"
                        >
                          <div className="flex flex-wrap items-center justify-between gap-2">
                            <span className="text-[13px] font-semibold text-ink">
                              [{p.priority}] {lang === "zh" ? p.title_zh : p.title_en}
                            </span>
                            <span className="rounded-full border border-hairline bg-composer px-2 py-0.5 font-mono text-[10.5px] text-ink-secondary">
                              {p.friction_code} · ×{p.occurrences}
                            </span>
                          </div>
                          <p className="m-0 text-[12px] leading-5 text-ink-secondary">
                            {p.recommended_fix}
                          </p>
                        </div>
                      ))}
                    </div>
                  )}
                </div>

                {/* CLI / Environment Diagnostics Card (Replaces Legacy Console) */}
                <div className="space-y-2.5">
                  <div className="text-[13px] font-semibold text-ink">
                    {t(lang, "diagnosticsTitle")}
                  </div>
                  <div className="space-y-2.5 rounded-2xl border border-hairline bg-panel/60 p-4 text-[12px]">
                    <div className="flex items-center justify-between gap-2">
                      <span className="text-ink-secondary">Active Repo</span>
                      <span className="truncate font-mono text-ink">{activeRepo}</span>
                    </div>
                    {kernelState?.preview_origin && (
                      <div className="flex items-center justify-between gap-2">
                        <span className="text-ink-secondary">Preview Origin (CSP)</span>
                        <span className="font-mono text-ink">{kernelState.preview_origin}</span>
                      </div>
                    )}
                    {[
                      {
                        id: "doctor",
                        cmd: `agent-kernel doctor --repo "${activeRepo}" --fix`,
                      },
                      {
                        id: "evolve",
                        cmd: `agent-kernel evolve-propose --repo "${activeRepo}"`,
                      },
                    ].map((row) => (
                      <div
                        key={row.id}
                        className="flex items-center justify-between gap-2 rounded-xl border border-edge bg-composer px-3 py-2 font-mono text-[11.5px] text-ink"
                      >
                        <span className="min-w-0 flex-1 truncate">{row.cmd}</span>
                        <button
                          type="button"
                          onClick={() => copyCommand(row.id, row.cmd)}
                          className="inline-flex shrink-0 cursor-pointer items-center gap-1 rounded-md px-2 py-0.5 text-[11px] text-ink-secondary hover:bg-raised-hover hover:text-ink"
                        >
                          {copiedId === row.id ? (
                            <Check className="h-3 w-3 text-success" />
                          ) : (
                            <Copy className="h-3 w-3" />
                          )}
                          <span>{copiedId === row.id ? t(lang, "copied") : t(lang, "copyCmd")}</span>
                        </button>
                      </div>
                    ))}
                  </div>
                </div>
              </div>
            )}

            {section === "shortcuts" && (
              <div className="divide-y divide-edge rounded-2xl border border-hairline bg-panel/50 text-[13px]">
                {[
                  { action: t(lang, "commandPalette"), keys: "⌘ K" },
                  { action: t(lang, "sideNote"), keys: "⌘ ⇧ K" },
                  {
                    action: t(lang, "sendKeyLabel"),
                    keys: sendKey === "mod-enter" ? "⌘ / Ctrl + Enter" : "Enter",
                  },
                  { action: "New line in composer", keys: "Shift + Enter" },
                  { action: "Paste screenshot / files", keys: "⌘ V / Drag & Drop" },
                  { action: "Dismiss modal / popover", keys: "Esc / Click outside" },
                ].map((item) => (
                  <div
                    key={item.action}
                    className="flex items-center justify-between px-4 py-3"
                  >
                    <span className="text-ink">{item.action}</span>
                    <kbd className="rounded-lg border border-hairline bg-composer px-2 py-0.5 font-mono text-[11.5px] text-ink-secondary">
                      {item.keys}
                    </kbd>
                  </div>
                ))}
              </div>
            )}
          </div>
        </section>
      </div>
    </dialog>
  );
}
