import { useCallback, useEffect, useState } from "react";
import { Command, Moon, Sun, Terminal } from "lucide-react";
import { ChatStage } from "./components/ChatStage";
import {
  AddRepoDialog,
  BotEditorDialog,
  CommandPaletteDialog,
  SideNoteDialog,
} from "./components/Modals";
import { RightRail, type RightTab } from "./components/RightRail";
import { SharedContextView } from "./components/SharedContextView";
import { Sidebar, type NavTarget } from "./components/Sidebar";
import type {
  A2uiSurfacePayload,
  ChatMessage,
  DiffFileEntry,
  PendingQueueItem,
  QuotaSnapshot,
  RoleBot,
  StudioContextSummary,
  StudioRunState,
  WorkspaceFilesPayload,
} from "./lib/api";
import { studioApi } from "./lib/api";
import { t, type Lang } from "./lib/i18n";
import {
  getRenderedScheme,
  subscribeColorSchemeSync,
  toggleColorScheme,
} from "./lib/theme";

const EMPTY_RUN: StudioRunState = {
  running: false,
  thread_id: "team",
  active_bot_id: null,
  active_bot_name: null,
  status_line: "",
  started_at: null,
};

export function App() {
  const [lang, setLang] = useState<Lang>("zh");
  const [advanced, setAdvanced] = useState<boolean>(false);
  const [, setThemeTick] = useState(0);

  const [activeRepo, setActiveRepo] = useState<string>("");
  const [projects, setProjects] = useState<string[]>([]);
  const [bots, setBots] = useState<RoleBot[]>([]);
  const [snapshots, setSnapshots] = useState<QuotaSnapshot[]>([]);
  const [contextSummary, setContextSummary] = useState<StudioContextSummary | null>(null);
  const [wsFiles, setWsFiles] = useState<WorkspaceFilesPayload | null>(null);
  const [diffFiles, setDiffFiles] = useState<DiffFileEntry[]>([]);
  const [expandedDiffPath, setExpandedDiffPath] = useState<string | null>(null);
  const [a2uiSurface, setA2uiSurface] = useState<A2uiSurfacePayload | null>(null);
  const [activeTaskId, setActiveTaskId] = useState<string | null>(null);

  const [nav, setNav] = useState<NavTarget>({ kind: "chat", threadId: "team" });
  const [messages, setMessages] = useState<ChatMessage[]>([]);
  const [queueItems, setQueueItems] = useState<PendingQueueItem[]>([]);
  const [runState, setRunState] = useState<StudioRunState>(EMPTY_RUN);
  const [draftText, setDraftText] = useState("");

  const [rightTab, setRightTab] = useState<RightTab>("preview");
  const [selectedPreviewFile, setSelectedPreviewFile] = useState<string>("");

  const [addRepoOpen, setAddRepoOpen] = useState(false);
  const [botModalOpen, setBotModalOpen] = useState(false);
  const [editingBot, setEditingBot] = useState<RoleBot | null>(null);
  const [cmdOpen, setCmdOpen] = useState(false);
  const [sideNoteOpen, setSideNoteOpen] = useState(false);

  const currentThreadId = nav.kind === "chat" ? nav.threadId : "team";

  const refreshMetadata = useCallback(async () => {
    try {
      const [botsData, ctxData, filesData, diffData, a2uiData, stateData] =
        await Promise.all([
          studioApi.getBots(),
          studioApi.getContextSummary(),
          studioApi.getFiles(),
          studioApi.getDiff().catch(() => ({ base_ref: "HEAD", read_only: true, files: [] })),
          studioApi.getA2uiSurface().catch(() => null),
          studioApi.getState().catch(() => ({ live_state: null })),
        ]);
      setActiveRepo(botsData.active_repo);
      setProjects(botsData.projects);
      setBots(botsData.bots);
      setSnapshots(botsData.snapshots);
      setContextSummary(ctxData);
      setWsFiles(filesData);
      setDiffFiles(diffData.files);
      setA2uiSurface(a2uiData);
      setActiveTaskId(stateData.live_state?.task_id ?? null);
      if (!selectedPreviewFile && filesData.preview_html_files.length > 0) {
        setSelectedPreviewFile(filesData.preview_html_files[0]);
      }
    } catch {
      // Transient fetch error while server restarts; SSE & interval retry cleanly
    }
  }, [selectedPreviewFile]);

  const refreshThread = useCallback(async () => {
    try {
      const [chatData, queueData] = await Promise.all([
        studioApi.getChat(currentThreadId),
        studioApi.getQueue(currentThreadId),
      ]);
      setMessages(chatData.messages);
      setRunState(chatData.run_state);
      setQueueItems(queueData.items);
    } catch {
      // ignore transient poll errors
    }
  }, [currentThreadId]);

  const refreshAll = useCallback(() => {
    void refreshMetadata();
    void refreshThread();
  }, [refreshMetadata, refreshThread]);

  useEffect(() => {
    refreshAll();
  }, [refreshAll]);

  // Live SSE stream subscription with graceful reconnect + light fallback polling
  useEffect(() => {
    let es: EventSource | null = null;
    try {
      es = new EventSource("/api/events/stream");
      es.addEventListener("snapshot", () => {
        void refreshThread();
      });
      es.addEventListener("delta", () => {
        void refreshAll();
      });
    } catch {
      // Fallback handled by interval below
    }
    const fast = setInterval(() => void refreshThread(), 2000);
    const slow = setInterval(() => void refreshMetadata(), 7000);
    return () => {
      es?.close();
      clearInterval(fast);
      clearInterval(slow);
    };
  }, [refreshAll, refreshMetadata, refreshThread]);

  useEffect(() => {
    return subscribeColorSchemeSync(() => setThemeTick((v) => v + 1));
  }, []);

  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "k") {
        e.preventDefault();
        if (e.shiftKey) {
          setSideNoteOpen(true);
        } else {
          setCmdOpen(true);
        }
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, []);

  const activeBot =
    nav.kind === "chat" && nav.botId
      ? bots.find((b) => b.id === nav.botId) ?? null
      : null;

  const handleSelectNav = (next: NavTarget) => {
    setNav(next);
    if (next.kind === "chat") {
      if (next.botId === "designer") setRightTab("preview");
      else if (next.botId === "engineer" || next.botId === "critic") {
        setRightTab("diff");
      }
    }
  };

  const handleControlAction = async (action: string) => {
    if (!activeTaskId) return;
    await studioApi.sendControl(activeTaskId, action);
    refreshAll();
  };

  const renderedScheme = getRenderedScheme();

  return (
    <div className="flex h-screen w-screen flex-col overflow-hidden bg-app text-ink">
      {/* Top Bar: Simple / Advanced switch does NOT rearrange layout */}
      <div className="flex h-11 shrink-0 items-center justify-between border-b border-edge bg-panel px-3">
        <div className="flex items-center gap-2.5">
          <span className="flex h-6 w-6 items-center justify-center rounded-md bg-ink text-[11px] font-bold text-app">
            AK
          </span>
          <span className="text-[13.5px] font-semibold text-ink">
            {t(lang, "brand")}
          </span>
        </div>

        <div className="flex items-center gap-1.5">
          <div className="inline-flex rounded-lg border border-hairline bg-card p-0.5 text-[12px]">
            <button
              type="button"
              aria-pressed={!advanced}
              onClick={() => setAdvanced(false)}
              className={`cursor-pointer rounded-md px-2.5 py-0.5 ${
                !advanced
                  ? "bg-control font-medium text-ink"
                  : "text-ink-secondary hover:text-ink"
              }`}
            >
              {t(lang, "simple")}
            </button>
            <button
              type="button"
              aria-pressed={advanced}
              onClick={() => setAdvanced(true)}
              className={`cursor-pointer rounded-md px-2.5 py-0.5 ${
                advanced
                  ? "bg-control font-medium text-ink"
                  : "text-ink-secondary hover:text-ink"
              }`}
            >
              {t(lang, "advanced")}
            </button>
          </div>

          <button
            type="button"
            onClick={() => setCmdOpen(true)}
            title="⌘K"
            className="inline-flex h-7 cursor-pointer items-center gap-1 rounded-lg border border-hairline bg-card px-2 text-[11.5px] text-ink-secondary hover:bg-raised-hover hover:text-ink"
          >
            <Command className="h-3 w-3" />
            <span>⌘K</span>
          </button>

          <button
            type="button"
            onClick={() => {
              toggleColorScheme();
              setThemeTick((v) => v + 1);
            }}
            title="Toggle theme"
            className="flex h-7 w-7 cursor-pointer items-center justify-center rounded-lg border border-hairline bg-card text-ink-secondary hover:bg-raised-hover hover:text-ink"
          >
            {renderedScheme === "dark" ? (
              <Sun className="h-3.5 w-3.5" />
            ) : (
              <Moon className="h-3.5 w-3.5" />
            )}
          </button>

          <button
            type="button"
            onClick={() => setLang((l) => (l === "zh" ? "en" : "zh"))}
            className="h-7 cursor-pointer rounded-lg border border-hairline bg-card px-2 text-[11.5px] font-medium text-ink-secondary hover:bg-raised-hover hover:text-ink"
          >
            {lang === "zh" ? "EN" : "中文"}
          </button>

          {advanced && (
            <a
              href="/console"
              className="inline-flex h-7 items-center gap-1 rounded-lg border border-hairline bg-card px-2 text-[11.5px] text-ink-secondary hover:bg-raised-hover hover:text-ink"
            >
              <Terminal className="h-3 w-3" />
              <span>{t(lang, "legacyConsole")}</span>
            </a>
          )}
        </div>
      </div>

      {/* Calm 3-Pane Workspace */}
      <div className="flex min-h-0 flex-1 overflow-hidden">
        <Sidebar
          lang={lang}
          advanced={advanced}
          activeRepo={activeRepo}
          projects={projects}
          bots={bots}
          snapshots={snapshots}
          runState={runState}
          contextSummary={contextSummary}
          nav={nav}
          onSelectNav={handleSelectNav}
          onSwitchRepo={async (r) => {
            await studioApi.switchRepo(r);
            setSelectedPreviewFile("");
            refreshAll();
          }}
          onOpenAddRepo={() => setAddRepoOpen(true)}
          onOpenBotModal={(b) => {
            setEditingBot(b ?? null);
            setBotModalOpen(true);
          }}
        />

        {nav.kind === "chat" ? (
          <ChatStage
            lang={lang}
            advanced={advanced}
            threadId={nav.threadId}
            activeBot={activeBot}
            bots={bots}
            messages={messages}
            queueItems={queueItems}
            runState={runState}
            a2uiSurface={a2uiSurface}
            draftText={draftText}
            onDraftChange={setDraftText}
            onRefreshAll={refreshAll}
            onOpenPreviewFile={(path) => {
              setSelectedPreviewFile(path);
              setRightTab("preview");
            }}
            onOpenDiffFile={(path) => {
              setExpandedDiffPath(path);
              setRightTab("diff");
            }}
            onOpenSideNote={() => setSideNoteOpen(true)}
            onControlAction={handleControlAction}
          />
        ) : (
          <SharedContextView
            lang={lang}
            pillar={nav.pillar}
            summary={contextSummary}
            wsFiles={wsFiles}
            onOpenPreviewFile={(path) => {
              setSelectedPreviewFile(path);
              setRightTab("preview");
            }}
            onRefreshAll={refreshAll}
          />
        )}

        <RightRail
          lang={lang}
          advanced={advanced}
          activeTab={rightTab}
          onSelectTab={setRightTab}
          selectedPreviewFile={selectedPreviewFile}
          onSelectPreviewFile={setSelectedPreviewFile}
          wsFiles={wsFiles}
          diffFiles={diffFiles}
          expandedDiffPath={expandedDiffPath}
          onExpandDiffPath={setExpandedDiffPath}
          snapshots={snapshots}
          activeBot={activeBot}
          contextSummary={contextSummary}
          a2uiSurface={a2uiSurface}
          onAnnotateLineToComposer={async (annotation, enqueueImmediately) => {
            if (enqueueImmediately && runState.running) {
              await studioApi.queueAction({
                action: "enqueue",
                thread_id: currentThreadId,
                text: annotation,
              });
              refreshAll();
            } else {
              setDraftText((prev) => (prev ? `${prev}\n${annotation}` : annotation));
              if (nav.kind !== "chat") {
                setNav({ kind: "chat", threadId: "team" });
              }
            }
          }}
          onControlAction={handleControlAction}
          onRefresh={refreshAll}
        />
      </div>

      {/* Native <dialog> Modals */}
      <AddRepoDialog
        open={addRepoOpen}
        lang={lang}
        onClose={() => setAddRepoOpen(false)}
        onSwitchRepo={async (r) => {
          await studioApi.switchRepo(r);
          setSelectedPreviewFile("");
          refreshAll();
        }}
      />

      <BotEditorDialog
        open={botModalOpen}
        lang={lang}
        editingBot={editingBot}
        onClose={() => setBotModalOpen(false)}
        onSaved={refreshMetadata}
      />

      <CommandPaletteDialog
        open={cmdOpen}
        lang={lang}
        bots={bots}
        onClose={() => setCmdOpen(false)}
        onSelectNav={handleSelectNav}
        onToggleMode={() => setAdvanced((v) => !v)}
        onToggleTheme={() => {
          toggleColorScheme();
          setThemeTick((v) => v + 1);
        }}
      />

      <SideNoteDialog
        open={sideNoteOpen}
        lang={lang}
        onClose={() => setSideNoteOpen(false)}
        onCopyToComposer={(text) => {
          setDraftText((prev) => (prev ? `${prev}\n${text}` : text));
          if (nav.kind !== "chat") {
            setNav({ kind: "chat", threadId: "team" });
          }
        }}
      />
    </div>
  );
}
export default App;
