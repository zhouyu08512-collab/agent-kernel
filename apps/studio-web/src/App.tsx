import { useCallback, useEffect, useRef, useState } from "react";
import { ChatStage } from "./components/ChatStage";
import {
  AddRepoDialog,
  BotEditorDialog,
  CommandPaletteDialog,
  SideNoteDialog,
} from "./components/Modals";
import { RightRail, type RightTab } from "./components/RightRail";
import {
  SettingsDialog,
  type BusyBehaviorPref,
  type SendKeyPref,
} from "./components/SettingsDialog";
import { SharedContextView } from "./components/SharedContextView";
import { Sidebar, type NavTarget } from "./components/Sidebar";
import type {
  A2uiSurfacePayload,
  ChatMessage,
  DiffFileEntry,
  DiscoveredModelGroup,
  PendingQueueItem,
  QuotaSnapshot,
  RoleBot,
  StudioContextSummary,
  StudioRunState,
  WorkspaceFilesPayload,
} from "./lib/api";
import { studioApi } from "./lib/api";
import type { Lang } from "./lib/i18n";
import {
  getMetaContent,
  setColorSchemePref,
  subscribeColorSchemeSync,
  type ColorSchemePref,
} from "./lib/theme";

const EMPTY_RUN: StudioRunState = {
  running: false,
  thread_id: "team",
  active_bot_id: null,
  active_bot_name: null,
  status_line: "",
  started_at: null,
};

function readNumberPref(key: string, fallback: number, min: number, max: number): number {
  try {
    const raw = localStorage.getItem(key);
    if (!raw) return fallback;
    const n = Number(raw);
    if (Number.isFinite(n)) return Math.max(min, Math.min(max, n));
  } catch {
    // ignore storage failures
  }
  return fallback;
}

export function App() {
  const [lang, setLang] = useState<Lang>("zh");
  const [advanced, setAdvanced] = useState<boolean>(false);
  const [schemePref, setSchemePref] = useState<ColorSchemePref>(() => getMetaContent());
  const [sendKey, setSendKey] = useState<SendKeyPref>(() => {
    try {
      return localStorage.getItem("ak-send-key") === "mod-enter" ? "mod-enter" : "enter";
    } catch {
      return "enter";
    }
  });
  const [busyBehavior, setBusyBehavior] = useState<BusyBehaviorPref>(() => {
    try {
      return localStorage.getItem("ak-busy-behavior") === "steer" ? "steer" : "queue";
    } catch {
      return "queue";
    }
  });

  const [sidebarWidth, setSidebarWidth] = useState<number>(() =>
    readNumberPref("ak-sidebar-width", 248, 200, 360),
  );
  const [rightWidth, setRightWidth] = useState<number>(() =>
    readNumberPref("ak-right-width", 420, 280, 720),
  );
  const [rightOpen, setRightOpen] = useState<boolean>(true);
  const [draggingHandle, setDraggingHandle] = useState<"left" | "right" | null>(null);
  const dragStartRef = useRef<{ x: number; w: number } | null>(null);

  const [activeRepo, setActiveRepo] = useState<string>("");
  const [projects, setProjects] = useState<string[]>([]);
  const [bots, setBots] = useState<RoleBot[]>([]);
  const [snapshots, setSnapshots] = useState<QuotaSnapshot[]>([]);
  const [models, setModels] = useState<DiscoveredModelGroup[]>([]);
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
  const [settingsOpen, setSettingsOpen] = useState(false);

  const currentThreadId = nav.kind === "chat" ? nav.threadId : "team";

  const refreshMetadata = useCallback(async () => {
    try {
      const [botsData, modelsData, ctxData, filesData, diffData, a2uiData, stateData] =
        await Promise.all([
          studioApi.getBots(),
          studioApi.getModels().catch(() => ({ models: [] as DiscoveredModelGroup[] })),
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
      setModels(modelsData.models);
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
    return subscribeColorSchemeSync(() => setSchemePref(getMetaContent()));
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

  // Split-pane drag handling
  useEffect(() => {
    if (!draggingHandle) {
      document.documentElement.classList.remove("is-resizing");
      return;
    }
    document.documentElement.classList.add("is-resizing");
    window.getSelection()?.removeAllRanges();
    const onMove = (e: PointerEvent) => {
      const st = dragStartRef.current;
      if (!st) return;
      window.getSelection()?.removeAllRanges();
      const dx = e.clientX - st.x;
      if (draggingHandle === "left") {
        const next = Math.max(200, Math.min(360, st.w + dx));
        setSidebarWidth(next);
        try {
          localStorage.setItem("ak-sidebar-width", String(next));
        } catch {
          // ignore
        }
      } else {
        const maxRight = Math.max(360, window.innerWidth - sidebarWidth - 360);
        const next = Math.max(280, Math.min(maxRight, st.w - dx));
        setRightWidth(next);
        try {
          localStorage.setItem("ak-right-width", String(next));
        } catch {
          // ignore
        }
      }
    };
    const onUp = () => {
      document.documentElement.classList.remove("is-resizing");
      setDraggingHandle(null);
      dragStartRef.current = null;
    };
    window.addEventListener("pointermove", onMove);
    window.addEventListener("pointerup", onUp);
    window.addEventListener("pointercancel", onUp);
    window.addEventListener("blur", onUp);
    return () => {
      document.documentElement.classList.remove("is-resizing");
      window.removeEventListener("pointermove", onMove);
      window.removeEventListener("pointerup", onUp);
      window.removeEventListener("pointercancel", onUp);
      window.removeEventListener("blur", onUp);
    };
  }, [draggingHandle, sidebarWidth]);

  const activeBot =
    nav.kind === "chat" && nav.botId
      ? bots.find((b) => b.id === nav.botId) ?? null
      : null;

  const handleSelectNav = (next: NavTarget) => {
    setNav(next);
    if (next.kind === "chat") {
      if (next.botId === "designer") {
        setRightTab("preview");
        setRightOpen(true);
      } else if (next.botId === "engineer" || next.botId === "critic") {
        setRightTab("diff");
        setRightOpen(true);
      }
    }
  };

  const handleControlAction = async (action: string) => {
    if (!activeTaskId) return;
    await studioApi.sendControl(activeTaskId, action);
    refreshAll();
  };

  return (
    <div className="flex h-screen w-screen overflow-hidden bg-app text-ink">
      <Sidebar
        width={sidebarWidth}
        lang={lang}
        advanced={advanced}
        activeRepo={activeRepo}
        projects={projects}
        bots={bots}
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
        onOpenSettings={() => setSettingsOpen(true)}
        onOpenCommandPalette={() => setCmdOpen(true)}
      />

      {/* Full-viewport drag shield prevents iframes/text from stealing focus or selection */}
      {draggingHandle !== null && (
        <div className="fixed inset-0 z-50 cursor-col-resize select-none" />
      )}

      {/* Left / Center Resize Splitter */}
      <div
        role="separator"
        aria-orientation="vertical"
        aria-label="Resize sidebar"
        data-dragging={draggingHandle === "left"}
        onMouseDown={(e) => {
          e.preventDefault();
          window.getSelection()?.removeAllRanges();
        }}
        onPointerDown={(e) => {
          e.preventDefault();
          window.getSelection()?.removeAllRanges();
          try {
            e.currentTarget.setPointerCapture?.(e.pointerId);
          } catch {
            // ignore unsupported pointer capture
          }
          dragStartRef.current = { x: e.clientX, w: sidebarWidth };
          setDraggingHandle("left");
        }}
        className="resize-handle"
      />

      <main className="flex h-full min-w-[360px] flex-1 flex-col overflow-hidden">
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
            snapshots={snapshots}
            models={models}
            contextSummary={contextSummary}
            wsFiles={wsFiles}
            sendKey={sendKey}
            busyBehavior={busyBehavior}
            draftText={draftText}
            rightOpen={rightOpen}
            onToggleRight={() => setRightOpen((v) => !v)}
            onDraftChange={setDraftText}
            onSelectNav={handleSelectNav}
            onOpenSettings={() => setSettingsOpen(true)}
            onRefreshAll={refreshAll}
            onOpenPreviewFile={(path) => {
              setSelectedPreviewFile(path);
              setRightTab("preview");
              setRightOpen(true);
            }}
            onOpenDiffFile={(path) => {
              setExpandedDiffPath(path);
              setRightTab("diff");
              setRightOpen(true);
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
            rightOpen={rightOpen}
            onToggleRight={() => setRightOpen((v) => !v)}
            onOpenPreviewFile={(path) => {
              setSelectedPreviewFile(path);
              setRightTab("preview");
              setRightOpen(true);
            }}
            onRefreshAll={refreshAll}
          />
        )}
      </main>

      {rightOpen && (
        <>
          {/* Center / Right Resize Splitter */}
          <div
            role="separator"
            aria-orientation="vertical"
            aria-label="Resize workspace rail"
            data-dragging={draggingHandle === "right"}
            onMouseDown={(e) => {
              e.preventDefault();
              window.getSelection()?.removeAllRanges();
            }}
            onPointerDown={(e) => {
              e.preventDefault();
              window.getSelection()?.removeAllRanges();
              try {
                e.currentTarget.setPointerCapture?.(e.pointerId);
              } catch {
                // ignore unsupported pointer capture
              }
              dragStartRef.current = { x: e.clientX, w: rightWidth };
              setDraggingHandle("right");
            }}
            className="resize-handle"
          />

          <RightRail
            width={rightWidth}
            isDragging={draggingHandle !== null}
            lang={lang}
            activeTab={rightTab}
            onSelectTab={setRightTab}
            selectedPreviewFile={selectedPreviewFile}
            onSelectPreviewFile={setSelectedPreviewFile}
            wsFiles={wsFiles}
            diffFiles={diffFiles}
            expandedDiffPath={expandedDiffPath}
            onExpandDiffPath={setExpandedDiffPath}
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
            onRefresh={refreshAll}
          />
        </>
      )}

      {/* Native <dialog> Modals */}
      <SettingsDialog
        open={settingsOpen}
        lang={lang}
        schemePref={schemePref}
        advanced={advanced}
        sendKey={sendKey}
        busyBehavior={busyBehavior}
        activeRepo={activeRepo}
        projects={projects}
        bots={bots}
        snapshots={snapshots}
        onClose={() => setSettingsOpen(false)}
        onChangeLang={setLang}
        onChangeScheme={(pref) => setSchemePref(setColorSchemePref(pref))}
        onChangeAdvanced={setAdvanced}
        onChangeSendKey={(pref) => {
          setSendKey(pref);
          try {
            localStorage.setItem("ak-send-key", pref);
          } catch {
            // ignore
          }
        }}
        onChangeBusyBehavior={(pref) => {
          setBusyBehavior(pref);
          try {
            localStorage.setItem("ak-busy-behavior", pref);
          } catch {
            // ignore
          }
        }}
        onSwitchRepo={async (r) => {
          await studioApi.switchRepo(r);
          setSelectedPreviewFile("");
          refreshAll();
        }}
        onOpenAddRepo={() => setAddRepoOpen(true)}
        onEditBot={(b) => {
          setEditingBot(b);
          setBotModalOpen(true);
        }}
        onResetLayout={() => {
          setSidebarWidth(248);
          setRightWidth(420);
          setRightOpen(true);
          try {
            localStorage.removeItem("ak-sidebar-width");
            localStorage.removeItem("ak-right-width");
          } catch {
            // ignore
          }
        }}
        onControlAction={handleControlAction}
        onRefreshAll={refreshAll}
      />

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
        onOpenSettings={() => setSettingsOpen(true)}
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
