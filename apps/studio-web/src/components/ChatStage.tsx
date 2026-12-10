import React, { useEffect, useLayoutEffect, useRef, useState } from "react";
import {
  ArrowUp,
  Edit3,
  MessageSquarePlus,
  MoreHorizontal,
  PanelRight,
  RotateCcw,
  Trash2,
  X,
  Zap,
} from "lucide-react";
import type {
  A2uiSurfacePayload,
  ChatMessage,
  DiscoveredModelGroup,
  PendingQueueItem,
  QuotaSnapshot,
  RoleBot,
  StudioContextSummary,
  StudioRunState,
  WorkspaceFilesPayload,
} from "../lib/api";
import { getBootConfig, studioApi } from "../lib/api";
import type { Lang } from "../lib/i18n";
import { t } from "../lib/i18n";
import { A2uiCardRenderer } from "./A2uiCardRenderer";
import { BotAvatar, TeamRoomAvatar } from "./BotAvatar";
import { ComposerToolbar } from "./ComposerPopovers";
import { MarkdownView } from "./MarkdownView";
import type { BusyBehaviorPref, SendKeyPref } from "./SettingsDialog";
import type { NavTarget } from "./Sidebar";

function readFileAsDataUrl(file: File): Promise<string> {
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => {
      if (typeof reader.result === "string") {
        resolve(reader.result);
      } else {
        reject(new Error("Failed to read file as data URL"));
      }
    };
    reader.onerror = () => reject(reader.error ?? new Error("FileReader error"));
    reader.readAsDataURL(file);
  });
}

function normalizeUploadFilename(file: File, index: number): string {
  const rawName = (file.name || "").trim();
  if (rawName && rawName !== "image.png") {
    return rawName;
  }
  const mime = (file.type || "").toLowerCase();
  const ext =
    mime === "image/jpeg" || mime === "image/jpg"
      ? "jpg"
      : mime === "image/webp"
        ? "webp"
        : mime === "image/gif"
          ? "gif"
          : mime === "image/svg+xml"
            ? "svg"
            : "png";
  return `pasted-${Date.now()}-${index}.${ext}`;
}

function extractClipboardImages(dt: DataTransfer | null): File[] {
  if (!dt) return [];
  const fromItems: File[] = [];
  for (const item of Array.from(dt.items ?? [])) {
    if (item.kind === "file" && item.type.startsWith("image/")) {
      const f = item.getAsFile();
      if (f) fromItems.push(f);
    }
  }
  if (fromItems.length > 0) {
    return fromItems;
  }
  return Array.from(dt.files ?? []).filter(
    (f) =>
      f.type.startsWith("image/") ||
      /\.(png|jpe?g|webp|gif|bmp|svg)$/i.test(f.name),
  );
}

interface ChatStageProps {
  lang: Lang;
  advanced: boolean;
  threadId: string;
  activeBot: RoleBot | null;
  bots: RoleBot[];
  messages: ChatMessage[];
  queueItems: PendingQueueItem[];
  runState: StudioRunState;
  a2uiSurface: A2uiSurfacePayload | null;
  snapshots: QuotaSnapshot[];
  models: DiscoveredModelGroup[];
  contextSummary: StudioContextSummary | null;
  wsFiles: WorkspaceFilesPayload | null;
  sendKey: SendKeyPref;
  busyBehavior: BusyBehaviorPref;
  draftText: string;
  rightOpen: boolean;
  onToggleRight: () => void;
  onDraftChange: (val: string) => void;
  onSelectNav: (nav: NavTarget) => void;
  onOpenSettings: () => void;
  onRefreshAll: () => void;
  onOpenPreviewFile: (path: string) => void;
  onOpenDiffFile: (path: string) => void;
  onOpenSideNote: () => void;
  onControlAction: (action: string) => void;
}

export function ChatStage({
  lang,
  advanced,
  threadId,
  activeBot,
  bots,
  messages,
  queueItems,
  runState,
  a2uiSurface,
  snapshots,
  models,
  contextSummary,
  wsFiles,
  sendKey,
  busyBehavior,
  draftText,
  rightOpen,
  onToggleRight,
  onDraftChange,
  onSelectNav,
  onOpenSettings,
  onRefreshAll,
  onOpenPreviewFile,
  onOpenDiffFile,
  onOpenSideNote,
  onControlAction,
}: ChatStageProps) {
  const [attachments, setAttachments] = useState<string[]>([]);
  const [attachmentThumbs, setAttachmentThumbs] = useState<Record<string, string>>({});
  const [editingQueueId, setEditingQueueId] = useState<string | null>(null);
  const [editingQueueText, setEditingQueueText] = useState("");
  const [menuOpen, setMenuOpen] = useState(false);
  const [toast, setToast] = useState<string | null>(null);
  const lastBusyEnterRef = useRef<{ time: number; itemId?: string; text?: string } | null>(null);
  const bottomRef = useRef<HTMLDivElement>(null);
  const fileInputRef = useRef<HTMLInputElement>(null);
  const textareaRef = useRef<HTMLTextAreaElement | null>(null);
  const { previewOrigin } = getBootConfig();

  useLayoutEffect(() => {
    const el = textareaRef.current;
    if (!el) return;
    el.style.height = "auto";
    const maxHeight = 260;
    const nextHeight = Math.max(40, Math.min(el.scrollHeight, maxHeight));
    el.style.height = `${nextHeight}px`;
    el.style.overflowY = el.scrollHeight > maxHeight ? "auto" : "hidden";
  }, [draftText]);

  useEffect(() => {
    bottomRef.current?.scrollIntoView({ behavior: "auto" });
  }, [messages.length, threadId]);

  const showNotice = (msg: string) => {
    setToast(msg);
    setTimeout(() => setToast(null), 2600);
  };

  const handleUploadFiles = async (files: FileList | File[]) => {
    const list = Array.from(files);
    for (let idx = 0; idx < list.length; idx++) {
      const file = list[idx];
      try {
        const dataUrl = await readFileAsDataUrl(file);
        const filename = normalizeUploadFilename(file, idx);
        const res = await studioApi.uploadAttachment(filename, dataUrl);
        setAttachments((prev) => [...prev, res.path]);
        if (
          file.type.startsWith("image/") ||
          /\.(png|jpe?g|webp|gif|svg|bmp)$/i.test(filename)
        ) {
          setAttachmentThumbs((prev) => ({ ...prev, [res.path]: dataUrl }));
        }
      } catch (e) {
        showNotice(String(e));
      }
    }
  };

  const handleSendOrQueue = async (forceSteer = false) => {
    const trimmed = draftText.trim();
    if (!trimmed && attachments.length === 0) return;

    if (forceSteer && runState.running) {
      try {
        const res = await studioApi.steerTurn({
          thread_id: threadId,
          text: trimmed,
        });
        showNotice(`Steer: ${res.outcome}`);
        if (res.outcome !== "refused") {
          onDraftChange("");
        }
        onRefreshAll();
      } catch (e) {
        showNotice(String(e));
      }
      return;
    }

    if (runState.running) {
      try {
        const res = (await studioApi.queueAction({
          action: "enqueue",
          thread_id: threadId,
          text: trimmed,
          attachments,
        })) as { item?: PendingQueueItem };
        lastBusyEnterRef.current = {
          time: Date.now(),
          itemId: res.item?.id,
          text: trimmed,
        };
        onDraftChange("");
        setAttachments([]);
        setAttachmentThumbs({});
        onRefreshAll();
      } catch (e) {
        showNotice(String(e));
      }
      return;
    }

    try {
      await studioApi.sendChat(threadId, trimmed, attachments);
      onDraftChange("");
      setAttachments([]);
      setAttachmentThumbs({});
      onRefreshAll();
    } catch (e) {
      showNotice(String(e));
    }
  };

  const handleComposerKeyDown = async (e: React.KeyboardEvent<HTMLTextAreaElement>) => {
    if (e.nativeEvent.isComposing || e.keyCode === 229) {
      return;
    }
    const shouldSubmit =
      sendKey === "mod-enter"
        ? e.key === "Enter" && (e.metaKey || e.ctrlKey)
        : e.key === "Enter" && !e.shiftKey && !e.metaKey && !e.ctrlKey;

    if (shouldSubmit) {
      e.preventDefault();
      const prev = lastBusyEnterRef.current;
      if (
        runState.running &&
        !draftText.trim() &&
        prev &&
        Date.now() - prev.time < 650 &&
        prev.itemId
      ) {
        lastBusyEnterRef.current = null;
        try {
          const res = await studioApi.steerTurn({
            thread_id: threadId,
            item_id: prev.itemId,
            text: prev.text ?? "",
          });
          showNotice(`Steer: ${res.outcome}`);
          onRefreshAll();
        } catch (err) {
          showNotice(String(err));
        }
        return;
      }
      await handleSendOrQueue(runState.running && busyBehavior === "steer");
    }
  };

  const insertSnippet = (snippet: string) => {
    onDraftChange(draftText ? `${draftText}${draftText.endsWith(" ") ? "" : " "}${snippet}` : snippet);
    textareaRef.current?.focus();
  };

  const handleSelectRoute = async (
    slotId: string | null,
    model: string | null,
    effort: string | null,
  ) => {
    try {
      if (activeBot) {
        await studioApi.saveBot({
          ...activeBot,
          preferred_slot: slotId,
          model,
          reasoning_effort: effort,
        });
      } else {
        for (const b of bots) {
          await studioApi.saveBot({
            ...b,
            preferred_slot: slotId,
            model,
            reasoning_effort: effort,
          });
        }
      }
      onRefreshAll();
      showNotice(
        model
          ? `${lang === "zh" ? "已切换模型:" : "Model:"} ${model}${
              effort ? ` (${effort})` : ""
            }`
          : slotId
            ? `${lang === "zh" ? "已切换路由:" : "Slot:"} ${slotId}`
            : lang === "zh"
              ? "已切换为自动智能路由"
              : "Switched to Auto Router",
      );
    } catch (err) {
      showNotice(String(err));
    }
  };

  const hasBlockingGate = Boolean(
    a2uiSurface?.some((msg) => {
      const val = (
        msg.updateDataModel as
          | { value?: { task?: { pendingGate?: string } } }
          | undefined
      )?.value;
      const gate = val?.task?.pendingGate;
      return gate && gate !== "none";
    }),
  );

  const headerTitle = activeBot ? activeBot.name : `# ${t(lang, "teamRoom")}`;
  const headerSub = activeBot ? activeBot.tagline : "PM · Design · Eng · Critic";

  return (
    <div
      className="flex h-full min-h-0 flex-1 flex-col bg-app"
      onDragOver={(e) => e.preventDefault()}
      onDrop={(e) => {
        e.preventDefault();
        if (e.dataTransfer.files?.length) {
          void handleUploadFiles(e.dataTransfer.files);
        }
      }}
    >
      {/* Calm 52px Chat Header — No cluttered topbars */}
      <header className="relative flex h-[52px] shrink-0 select-none items-center justify-between border-b border-edge px-5">
        <div className="flex min-w-0 items-center gap-2.5">
          {activeBot ? (
            <BotAvatar botId={activeBot.id} avatar={activeBot.avatar} size="md" />
          ) : (
            <TeamRoomAvatar size="md" />
          )}
          <div className="min-w-0">
            <div className="truncate text-[14.5px] font-semibold text-ink">
              {headerTitle}
            </div>
            <div className="truncate text-[11.5px] text-ink-tertiary">{headerSub}</div>
          </div>
        </div>

        <div className="flex items-center gap-1">
          <button
            type="button"
            onClick={() => setMenuOpen((o) => !o)}
            aria-label="More conversation actions"
            className="flex h-8 w-8 cursor-pointer items-center justify-center rounded-full text-ink-secondary hover:bg-ink/[0.06] hover:text-ink"
          >
            <MoreHorizontal className="h-4 w-4" />
          </button>

          <button
            type="button"
            onClick={onToggleRight}
            aria-pressed={rightOpen}
            title={t(lang, "toggleRightRail")}
            className={`flex h-8 w-8 cursor-pointer items-center justify-center rounded-full ${
              rightOpen
                ? "bg-control text-ink"
                : "text-ink-secondary hover:bg-ink/[0.06] hover:text-ink"
            }`}
          >
            <PanelRight className="h-4 w-4" />
          </button>

          {menuOpen && (
            <div className="absolute right-4 top-12 z-30 w-44 rounded-xl border border-hairline bg-composer p-1.5 shadow-lg">
              <button
                type="button"
                onClick={() => {
                  setMenuOpen(false);
                  onOpenSideNote();
                }}
                className="flex w-full cursor-pointer items-center gap-2 rounded-lg px-2.5 py-1.5 text-left text-[12.5px] text-ink hover:bg-ink/[0.06]"
              >
                <MessageSquarePlus className="h-3.5 w-3.5 text-ink-secondary" />
                <span>{t(lang, "sideNote")} (⌘⇧K)</span>
              </button>
              <button
                type="button"
                onClick={() => {
                  setMenuOpen(false);
                  void studioApi.clearChat(threadId).then(() => onRefreshAll());
                }}
                className="flex w-full cursor-pointer items-center gap-2 rounded-lg px-2.5 py-1.5 text-left text-[12.5px] text-danger hover:bg-ink/[0.06]"
              >
                <Trash2 className="h-3.5 w-3.5" />
                <span>{t(lang, "clearChat")}</span>
              </button>
            </div>
          )}
        </div>
      </header>

      {/* Main Editorial Stream */}
      <div className="flex-1 overflow-y-auto px-5 py-6">
        <div className="mx-auto max-w-[760px] space-y-5">
          {messages.length === 0 && (
            <div className="mx-auto mt-14 max-w-md text-center">
              <div className="text-[16px] font-semibold text-ink">
                {t(lang, "emptyChatTitle")}
              </div>
              <p className="mt-1.5 text-[13.5px] leading-6 text-ink-secondary">
                {t(lang, "emptyChatBody")}
              </p>
            </div>
          )}

          {messages.map((msg) => {
            const isUser = msg.role === "user";
            return (
              <div
                key={msg.id}
                className={`stream-row flex flex-col ${isUser ? "items-end" : "items-start"}`}
              >
                {isUser ? (
                  <div className="max-w-[80%] rounded-[18px] bg-user-bubble px-4 py-2.5 text-[14px] text-user-ink">
                    <MarkdownView content={msg.text} inverted showTaskSummary={false} />
                    {msg.attachments.length > 0 && (
                      <div className="mt-2 flex flex-wrap gap-2">
                        {msg.attachments.map((att) => (
                          <button
                            key={att}
                            type="button"
                            onClick={() => onOpenPreviewFile(att)}
                            className="cursor-pointer overflow-hidden rounded-lg border border-white/20"
                          >
                            <img
                              src={`${previewOrigin}/${att}`}
                              alt={att}
                              className="h-20 w-28 object-cover"
                            />
                          </button>
                        ))}
                      </div>
                    )}
                  </div>
                ) : (
                  <div className="w-full max-w-[92%] space-y-1.5">
                    <div className="flex items-center gap-2 text-[12.5px]">
                      <BotAvatar
                        botId={msg.bot_id ?? "assistant"}
                        avatar={msg.bot_avatar}
                        size="xs"
                      />
                      <span className="font-semibold text-ink">{msg.bot_name}</span>
                      {advanced && msg.model_used && (
                        <span className="font-mono text-[11px] text-ink-tertiary">
                          {msg.slot_used} · {msg.model_used}
                          {msg.effort_used ? ` (${msg.effort_used})` : ""}
                        </span>
                      )}
                      {advanced && msg.tokens != null && (
                        <span className="font-mono text-[11px] tabular-nums text-ink-tertiary">
                          {msg.tokens.toLocaleString()}t
                        </span>
                      )}
                    </div>

                    <div className="text-[14px] text-ink">
                      <MarkdownView content={msg.text} />
                    </div>

                    {(msg.changed_files.length > 0 || msg.checkpoint_sha) && (
                      <div className="flex flex-wrap items-center gap-1.5 pt-1">
                        {msg.changed_files.map((f) => {
                          const isHtml = /\.(html?|svg|png|jpe?g|webp|gif)$/i.test(f);
                          return (
                            <button
                              key={f}
                              type="button"
                              onClick={() =>
                                isHtml ? onOpenPreviewFile(f) : onOpenDiffFile(f)
                              }
                              className="cursor-pointer rounded-full bg-card px-2.5 py-0.5 font-mono text-[11px] text-accent-text hover:bg-raised-hover"
                            >
                              {f}
                            </button>
                          );
                        })}
                        {msg.checkpoint_sha && (
                          <button
                            type="button"
                            onClick={async () => {
                              if (!msg.checkpoint_sha) return;
                              const res = await studioApi.undoCheckpoint(msg.checkpoint_sha);
                              showNotice(`Restored ${res.restored.slice(0, 7)}`);
                              onRefreshAll();
                            }}
                            className="inline-flex cursor-pointer items-center gap-1 rounded-full bg-card px-2.5 py-0.5 text-[11px] text-ink-secondary hover:bg-raised-hover hover:text-ink"
                          >
                            <RotateCcw className="h-3 w-3" />
                            <span>{t(lang, "undoCheckpoint")}</span>
                          </button>
                        )}
                      </div>
                    )}
                  </div>
                )}
              </div>
            );
          })}

          {/* Show A2UI gate card inline ONLY when there is a real blocking pendingGate */}
          {hasBlockingGate && a2uiSurface && (
            <div className="stream-row pt-1">
              <A2uiCardRenderer
                messages={a2uiSurface}
                onControlAction={onControlAction}
              />
            </div>
          )}
          <div ref={bottomRef} />
        </div>
      </div>

      {/* Subtle status / toast bar */}
      {(runState.running || toast) && (
        <div className="mx-auto mb-1 w-full max-w-[760px] px-5 text-[12px] text-accent-text">
          {toast ?? (runState.status_line || t(lang, "working"))}
        </div>
      )}

      {/* Pending Queue strip */}
      {queueItems.length > 0 && (
        <div className="mx-auto mb-2 w-full max-w-[760px] px-5">
          <div className="rounded-xl border border-hairline bg-panel p-2.5 space-y-1.5">
            <div className="text-[11px] font-medium text-ink-tertiary">
              {t(lang, "pendingQueue")} ({queueItems.length})
            </div>
            {queueItems.map((item) => (
              <div
                key={item.id}
                className="flex items-center gap-2 rounded-lg bg-composer px-2.5 py-1.5 text-[12.5px]"
              >
                {editingQueueId === item.id ? (
                  <>
                    <input
                      value={editingQueueText}
                      onChange={(e) => setEditingQueueText(e.target.value)}
                      className="min-w-0 flex-1 rounded border border-hairline bg-inset px-2 py-1 text-[12px]"
                    />
                    <button
                      type="button"
                      onClick={async () => {
                        await studioApi.queueAction({
                          action: "edit",
                          thread_id: threadId,
                          item_id: item.id,
                          text: editingQueueText,
                        });
                        setEditingQueueId(null);
                        onRefreshAll();
                      }}
                      className="cursor-pointer rounded-full bg-ink px-2.5 py-0.5 text-[11px] text-app"
                    >
                      {t(lang, "save")}
                    </button>
                  </>
                ) : (
                  <>
                    <span className="min-w-0 flex-1 truncate text-ink">
                      {item.text}
                    </span>
                    {runState.running && (
                      <button
                        type="button"
                        onClick={async () => {
                          const res = await studioApi.steerTurn({
                            thread_id: threadId,
                            item_id: item.id,
                            text: item.text,
                          });
                          showNotice(`Steer: ${res.outcome}`);
                          onRefreshAll();
                        }}
                        className="inline-flex cursor-pointer items-center gap-1 rounded-full bg-accent/15 px-2.5 py-0.5 text-[11px] font-medium text-accent-text hover:bg-accent/25"
                      >
                        <Zap className="h-3 w-3" />
                        <span>Steer</span>
                      </button>
                    )}
                    <button
                      type="button"
                      aria-label="Edit queued message"
                      onClick={() => {
                        setEditingQueueId(item.id);
                        setEditingQueueText(item.text);
                      }}
                      className="cursor-pointer p-1 text-ink-tertiary hover:text-ink"
                    >
                      <Edit3 className="h-3.5 w-3.5" />
                    </button>
                    <button
                      type="button"
                      aria-label="Delete queued message"
                      onClick={async () => {
                        await studioApi.queueAction({
                          action: "delete",
                          thread_id: threadId,
                          item_id: item.id,
                        });
                        onRefreshAll();
                      }}
                      className="cursor-pointer p-1 text-ink-tertiary hover:text-danger"
                    >
                      <X className="h-3.5 w-3.5" />
                    </button>
                  </>
                )}
              </div>
            ))}
          </div>
        </div>
      )}

      {/* Floating Antigravity-style Composer */}
      <div className="shrink-0 px-5 pb-4 pt-1">
        <div className="mx-auto max-w-[760px]">
          <div
            onPaste={(e) => {
              const images = extractClipboardImages(e.clipboardData);
              if (images.length > 0) {
                e.preventDefault();
                void handleUploadFiles(images);
              }
            }}
            className="composer-elevation flex flex-col gap-2 rounded-[20px] border border-hairline bg-composer px-4 pt-3 pb-2.5"
          >
            {attachments.length > 0 && (
              <div className="flex select-none flex-wrap gap-2 pb-1">
                {attachments.map((att) => {
                  const name = att.split("/").pop() || att;
                  const isImg = /\.(png|jpe?g|webp|gif|svg|bmp)$/i.test(att);
                  const thumbSrc =
                    attachmentThumbs[att] ?? `${previewOrigin}/${att}`;
                  const removeAttachment = () => {
                    setAttachments((prev) => prev.filter((a) => a !== att));
                    setAttachmentThumbs((prev) => {
                      const next = { ...prev };
                      delete next[att];
                      return next;
                    });
                  };
                  if (isImg) {
                    return (
                      <div
                        key={att}
                        className="group relative h-14 w-14 shrink-0 overflow-hidden rounded-xl border border-hairline bg-inset"
                        title={name}
                      >
                        <img
                          src={thumbSrc}
                          alt={name}
                          className="h-full w-full object-cover"
                        />
                        <button
                          type="button"
                          onClick={removeAttachment}
                          aria-label={`Remove ${name}`}
                          className="absolute right-0.5 top-0.5 flex h-4 w-4 cursor-pointer items-center justify-center rounded-full bg-ink/80 text-app opacity-90 hover:bg-danger hover:text-white"
                        >
                          <X className="h-2.5 w-2.5" />
                        </button>
                      </div>
                    );
                  }
                  return (
                    <span
                      key={att}
                      className="inline-flex items-center gap-1 rounded-full border border-hairline bg-panel px-2.5 py-0.5 font-mono text-[11px] text-ink"
                    >
                      {name}
                      <button
                        type="button"
                        onClick={removeAttachment}
                        className="cursor-pointer text-ink-tertiary hover:text-danger"
                      >
                        <X className="h-3 w-3" />
                      </button>
                    </span>
                  );
                })}
              </div>
            )}

            <input
              ref={fileInputRef}
              type="file"
              accept="image/*,.pdf,.md,.txt"
              multiple
              hidden
              onChange={(e) => {
                if (e.target.files) {
                  void handleUploadFiles(e.target.files);
                }
              }}
            />
            <textarea
              ref={textareaRef}
              value={draftText}
              onChange={(e) => onDraftChange(e.target.value)}
              onKeyDown={(e) => void handleComposerKeyDown(e)}
              rows={1}
              placeholder={t(lang, "composerPlaceholder")}
              className="composer-textarea min-h-[40px] w-full resize-none bg-transparent text-[14px] leading-[1.6] text-ink placeholder:text-ink-tertiary focus:outline-none focus-visible:outline-none"
            />
            <div className="flex select-none items-center justify-between gap-2">
              <div className="flex min-w-0 items-center gap-2">
                <ComposerToolbar
                  lang={lang}
                  activeBot={activeBot}
                  bots={bots}
                  snapshots={snapshots}
                  models={models}
                  contextSummary={contextSummary}
                  wsFiles={wsFiles}
                  onOpenFilePicker={() => fileInputRef.current?.click()}
                  onInsertText={insertSnippet}
                  onOpenSideNote={onOpenSideNote}
                  onSelectNav={onSelectNav}
                  onSelectRoute={(slot, model, eff) =>
                    void handleSelectRoute(slot, model, eff)
                  }
                  onOpenSettings={onOpenSettings}
                  onRefreshMetadata={onRefreshAll}
                />
                {runState.running && (
                  <span className="hidden truncate text-[11px] text-ink-tertiary sm:inline">
                    {t(lang, "steerHint")}
                  </span>
                )}
              </div>
              <div className="flex items-center gap-2">
                {runState.running && draftText.trim() && (
                  <button
                    type="button"
                    onClick={() => void handleSendOrQueue(true)}
                    className="inline-flex h-8 shrink-0 cursor-pointer items-center gap-1 rounded-full border border-accent/40 bg-accent/15 px-3 text-[12px] font-medium text-accent-text hover:bg-accent/25"
                  >
                    <Zap className="h-3.5 w-3.5" />
                    <span>Steer</span>
                  </button>
                )}
                <button
                  type="button"
                  onClick={() => void handleSendOrQueue(false)}
                  disabled={!draftText.trim() && attachments.length === 0}
                  aria-label={runState.running ? t(lang, "queueSend") : t(lang, "send")}
                  className="flex h-8 w-8 shrink-0 cursor-pointer items-center justify-center rounded-full bg-ink text-app disabled:cursor-default disabled:opacity-25 hover:opacity-90"
                >
                  <ArrowUp className="h-4 w-4" />
                </button>
              </div>
            </div>
          </div>
        </div>
      </div>
    </div>
  );
}
