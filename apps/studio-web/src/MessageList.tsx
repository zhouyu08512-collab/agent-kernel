import { ChatFind } from "./ChatFindBar";
import React, { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import type { ReplyCitationDraft } from "./Composer";
import { Icon } from "./icons";
import { MessageItem, TurnContext } from "./MessageItem";
import { isDirect } from "./railThreads.ts";
import { describeError, StudioState } from "./store";
import { TurnModel } from "./turnSettings";
import { useText } from "./usePrefs.ts";

const STICK_PX = 80;
const EAGER_TAIL = 8;

type ScrollMode =
  | { kind: "follow_latest" }
  | { kind: "reading_history" }
  | { kind: "anchor_locked"; anchorEl: HTMLElement; prevViewportTop: number };

function HistoryDots({
  entries,
  current,
  onPick
}: {
  entries: Array<{ id: string; text: string }>;
  current: string | null;
  onPick: (id: string) => void;
}): React.ReactElement | null {
  const { t } = useText();
  const navRef = useRef<HTMLElement>(null);
  useLayoutEffect(() => {
    const nav = navRef.current;
    const dot = nav?.querySelector<HTMLElement>("[aria-current]");
    if (nav && dot) nav.scrollTop = dot.offsetTop - (nav.clientHeight - dot.offsetHeight) / 2;
  }, [current, entries.length]);
  if (entries.length < 2) return null;
  return (
    <nav ref={navRef} className="history-dots" aria-label={t("按提问跳转")}>
      {entries.map((entry) => (
        <button
          key={entry.id}
          type="button"
          aria-label={t("跳到：{text}", { text: entry.text })}
          aria-current={entry.id === current || undefined}
          onClick={() => onPick(entry.id)}
        >
          <span className="history-dot-label" aria-hidden="true">
            {entry.text}
          </span>
        </button>
      ))}
    </nav>
  );
}

export function MessageList({
  state,
  model,
  selectedBot,
  onReplyQuote,
  onQuickReplyOption,
  onOpenAccounts,
  onQuickConnectLocal
}: {
  state: StudioState;
  model: TurnModel;
  selectedBot: string;
  onReplyQuote?: (citation: ReplyCitationDraft) => void;
  onQuickReplyOption?: (text: string, citation: ReplyCitationDraft) => void;
  onOpenAccounts?: () => void;
  onQuickConnectLocal?: () => Promise<{ connected: number; discovered: number }>;
}): React.ReactElement {
  const { t, botName } = useText();
  const thread = state.threads.find((item) => item.thread_id === state.activeThreadId);
  const direct = isDirect(thread);
  const owner = state.roster.find((bot) => bot.id === thread?.active_bot_id);
  const paneRef = useRef<HTMLDivElement>(null);
  const innerRef = useRef<HTMLDivElement>(null);
  // Phase J6 3-state scroll machine: guarantees pixel-locked downward expand (|afterTop - beforeTop| <= 1px).
  const scrollModeRef = useRef<ScrollMode>({ kind: "follow_latest" });
  const programmaticScrollRef = useRef(false);
  const seen = useRef({ top: 0, height: 0 });
  const turn = useRef<TurnContext>({ model, selectedBot });
  turn.current = { model, selectedBot };
  const [atBottom, setAtBottom] = useState(true);
  const [current, setCurrent] = useState<string | null>(null);
  const [connectingLocal, setConnectingLocal] = useState(false);
  const [connectNote, setConnectNote] = useState<{ text: string; isError: boolean } | null>(null);

  const applyLockedAnchor = useCallback(() => {
    const pane = paneRef.current;
    const mode = scrollModeRef.current;
    if (!pane || mode.kind !== "anchor_locked") return;
    if (!mode.anchorEl.isConnected) {
      scrollModeRef.current = { kind: "reading_history" };
      return;
    }
    const delta = mode.anchorEl.getBoundingClientRect().top - mode.prevViewportTop;
    if (Math.abs(delta) > 0.25) {
      programmaticScrollRef.current = true;
      pane.scrollTop += delta;
      seen.current = { top: pane.scrollTop, height: pane.scrollHeight };
      requestAnimationFrame(() => {
        programmaticScrollRef.current = false;
      });
    }
    const near = pane.scrollHeight - pane.scrollTop - pane.clientHeight < STICK_PX;
    setAtBottom(near);
  }, []);

  const onAnchorBeforeToggle = useCallback(
    (anchorEl: HTMLElement) => {
      const existing = scrollModeRef.current;
      // Preserve the original viewport top captured on pointerdown/keydown so onToggle locks to that exact pixel.
      const prevViewportTop =
        existing.kind === "anchor_locked" && existing.anchorEl === anchorEl
          ? existing.prevViewportTop
          : anchorEl.getBoundingClientRect().top;
      scrollModeRef.current = { kind: "anchor_locked", anchorEl, prevViewportTop };
      applyLockedAnchor();
      requestAnimationFrame(applyLockedAnchor);
    },
    [applyLockedAnchor]
  );

  const handleQuickConnect = async () => {
    if (!onQuickConnectLocal || connectingLocal) return;
    setConnectingLocal(true);
    setConnectNote(null);
    try {
      const res = await onQuickConnectLocal();
      if (res.connected > 0) {
        setConnectNote({
          text: t("已接入 {count} 个本机账号，现在可以直接开始对话。", { count: res.connected }),
          isError: false
        });
      } else {
        setConnectNote({
          text: t("未检测到已登录的本机账号，请前往设置登录或添加自定义 API。"),
          isError: false
        });
      }
    } catch (err) {
      setConnectNote({
        text: t("检测本机账号失败：{reason}", { reason: describeError(err) }),
        isError: true
      });
    } finally {
      setConnectingLocal(false);
    }
  };

  const looks = useMemo(() => new Map(state.roster.map((b) => [b.id, b.appearance])), [state.roster]);
  const prompts = useMemo(
    () =>
      state.messages
        .filter((m) => m.role === "user")
        .map((m) => ({ id: m.message_id, text: m.content.slice(0, 40) || t("空消息") })),
    [state.messages]
  );

  const toLatest = () => {
    const pane = paneRef.current;
    scrollModeRef.current = { kind: "follow_latest" };
    setAtBottom(true);
    if (!pane) return;
    programmaticScrollRef.current = true;
    pane.scrollTop = pane.scrollHeight;
    seen.current = { top: pane.scrollTop, height: pane.scrollHeight };
    requestAnimationFrame(() => {
      programmaticScrollRef.current = false;
    });
  };

  const lastPrompt = prompts[prompts.length - 1]?.id ?? null;
  useLayoutEffect(toLatest, [state.activeThreadId, lastPrompt]);

  useEffect(() => {
    const pane = paneRef.current;
    const inner = innerRef.current;
    if (!pane || !inner) return;
    const observer = new ResizeObserver(() => {
      const mode = scrollModeRef.current;
      if (mode.kind === "anchor_locked") {
        applyLockedAnchor();
      } else if (mode.kind === "follow_latest") {
        programmaticScrollRef.current = true;
        pane.scrollTop = pane.scrollHeight;
        seen.current = { top: pane.scrollTop, height: pane.scrollHeight };
        requestAnimationFrame(() => {
          programmaticScrollRef.current = false;
        });
      } else {
        seen.current = { top: pane.scrollTop, height: pane.scrollHeight };
      }
    });
    observer.observe(inner);
    observer.observe(pane);
    return () => observer.disconnect();
  }, [applyLockedAnchor]);

  const releaseAnchorOnManualScroll = () => {
    if (scrollModeRef.current.kind === "anchor_locked") {
      const pane = paneRef.current;
      const near = pane ? pane.scrollHeight - pane.scrollTop - pane.clientHeight < STICK_PX : false;
      scrollModeRef.current = near ? { kind: "follow_latest" } : { kind: "reading_history" };
    }
  };

  const onScroll = () => {
    const pane = paneRef.current;
    if (!pane) return;
    if (programmaticScrollRef.current) return;
    const near = pane.scrollHeight - pane.scrollTop - pane.clientHeight < STICK_PX;
    if (scrollModeRef.current.kind !== "anchor_locked") {
      if (near) scrollModeRef.current = { kind: "follow_latest" };
      else if (pane.scrollTop < seen.current.top && pane.scrollHeight === seen.current.height) {
        scrollModeRef.current = { kind: "reading_history" };
      }
    }
    seen.current = { top: pane.scrollTop, height: pane.scrollHeight };
    setAtBottom(near && scrollModeRef.current.kind === "follow_latest");
    const line = pane.getBoundingClientRect().top + STICK_PX;
    let passed: string | null = prompts[0]?.id ?? null;
    for (const prompt of prompts) {
      const top = document.getElementById(`msg-${prompt.id}`)?.getBoundingClientRect().top;
      if (top === undefined || top > line) break;
      passed = prompt.id;
    }
    setCurrent(passed);
  };

  const jumpTo = (id: string) => {
    scrollModeRef.current = { kind: "reading_history" };
    setAtBottom(false);
    document.getElementById(`msg-${id}`)?.scrollIntoView({ block: "start" });
  };

  const paused = state.queueRecoveryOnStartup.paused_after_crash.length;
  const eagerFrom = state.messages.length - EAGER_TAIL;

  return (
    <div className="messages-wrap">
      <ChatFind
        paneRef={paneRef}
        threadId={state.activeThreadId}
        onJump={() => {
          scrollModeRef.current = { kind: "reading_history" };
          setAtBottom(false);
        }}
      />
      <div
        ref={paneRef}
        className="messages-pane"
        tabIndex={0}
        role="region"
        aria-label={t("对话记录")}
        onWheel={releaseAnchorOnManualScroll}
        onTouchMove={releaseAnchorOnManualScroll}
        onKeyDown={(e) => {
          if (["PageUp", "PageDown", "Home", "End", "ArrowUp", "ArrowDown"].includes(e.key)) {
            releaseAnchorOnManualScroll();
          }
        }}
        onScroll={onScroll}
      >
        <div ref={innerRef} className="messages-inner">
          {paused > 0 && (
            <div className="notice-card" role="alert">
              <strong>{t("检测到 {count} 条崩溃前已认领队列项（已暂停，零自动重跑模型）", { count: paused })}</strong>
              <span className="note">{t("请在下方队列栏手动点击「立即发送」或「取消」。")}</span>
            </div>
          )}
          {state.messages.length === 0 ? (
            <div className="empty-stage">
              {!state.loading && state.accounts.length === 0 ? (
                <section className="onboarding-hero" aria-labelledby="onboarding-hero-title">
                  <div className="onboarding-hero-mark" aria-hidden="true">
                    <Icon name="sparkle" size={20} />
                  </div>
                  <h2 id="onboarding-hero-title">{t("接入你的第一个模型账号")}</h2>
                  <p>
                    {t("自动检测本机已登录的 Codex、Claude Code、Gemini 或 Antigravity 账号，一键接入后即可直接开始协作。")}
                  </p>
                  <div className="onboarding-hero-actions">
                    {onQuickConnectLocal && (
                      <button
                        type="button"
                        className="btn btn-primary"
                        disabled={connectingLocal || state.estopEngaged}
                        onClick={() => void handleQuickConnect()}
                      >
                        <Icon name="zap" size={14} />
                        <span>{connectingLocal ? t("正在检测并接入…") : t("一键检测并接入本机已登录账号")}</span>
                      </button>
                    )}
                    {onOpenAccounts && (
                      <button type="button" className="btn" onClick={onOpenAccounts}>
                        <Icon name="settings" size={14} />
                        <span>{t("前往账号与 API 设置")}</span>
                      </button>
                    )}
                  </div>
                  {connectNote && (
                    <p className={connectNote.isError ? "note note-danger" : "note"} role="status">
                      {connectNote.text}
                    </p>
                  )}
                </section>
              ) : (
                <>
                  <h2>{direct && owner ? t("{name} · 一对一对话", { name: botName(owner) }) : t("项目共享协作室")}</h2>
                  <p>
                    {direct
                      ? t("在这里和这个角色直接沟通细节；右侧可以看产物和代码改动。")
                      : t("用大白话说出目标，由搭档安排；也可以输入 @ 点名角色，或在左侧「项目中心」管理规则、任务、计划、文档、设计、技能与记忆。")}
                  </p>
                </>
              )}
            </div>
          ) : (
            state.messages.map((msg, index) => (
              <MessageItem
                key={msg.message_id}
                msg={msg}
                appearance={looks.get(msg.bot_id)}
                eager={index >= eagerFrom}
                isLatestAssistant={index === state.messages.length - 1 && msg.role !== "user"}
                estopEngaged={state.estopEngaged}
                turn={turn}
                onAnchorBeforeToggle={onAnchorBeforeToggle}
                onReplyQuote={onReplyQuote}
                onQuickReplyOption={onQuickReplyOption}
              />
            ))
          )}
        </div>
      </div>
      <HistoryDots entries={prompts} current={current ?? lastPrompt} onPick={jumpTo} />
      {!atBottom && (
        <button
          type="button"
          className="jump-latest"
          onClick={toLatest}
          onFocus={() => undefined}
        >
          <Icon name="arrowDown" size={14} />
          {t("回到最新")}
        </button>
      )}
    </div>
  );
}
