import React, { RefObject, useCallback, useEffect, useId, useRef, useState, useSyncExternalStore } from "react";
import {
  chatFindSnapshot,
  closeChatFind,
  countLabel,
  isChatFindOpen,
  locate,
  MAX_MATCHES,
  matchOffsets,
  restoreIndex,
  stepIndex,
  subscribeChatFind
} from "./chatFind";
import { Icon } from "./icons";
import { studioStore } from "./store";
import "./chatFind.css";
import { useText } from "./usePrefs.ts";

const ALL = "chat-find";
const CURRENT = "chat-find-current";
const REBUILD_MS = 200;
const TYPE_MS = 120;

interface Match {
  key: string;
  range: Range;
}

type HighlightCtor = new (...ranges: Range[]) => { priority: number };
type Registry = { set: (name: string, h: unknown) => void; delete: (name: string) => boolean };

function registry(): { reg: Registry; Ctor: HighlightCtor } | null {
  const reg = (CSS as unknown as { highlights?: Registry }).highlights;
  const Ctor = (globalThis as unknown as { Highlight?: HighlightCtor }).Highlight;
  return reg && Ctor ? { reg, Ctor } : null;
}

// RATIONALE: only message bodies are searched; buttons, the assistant header and collapsed or hidden sections are skipped so "复制" on every message never counts as a hit.
function searchable(node: Node): boolean {
  const el = node.parentElement;
  if (!el) return false;
  if (el.closest("button, [hidden], [aria-hidden='true'], .message-actions")) return false;
  const closed = el.closest("details:not([open])");
  return !closed || !!el.closest("summary");
}

function collect(root: HTMLElement, query: string): { matches: Match[]; capped: boolean } {
  const matches: Match[] = [];
  let capped = false;
  for (const article of root.querySelectorAll<HTMLElement>("article.message")) {
    const id = article.id;
    let n = 0;
    for (const body of article.querySelectorAll<HTMLElement>(".message-text, .markdown")) {
      const walker = document.createTreeWalker(body, NodeFilter.SHOW_TEXT, {
        acceptNode: (t) => (searchable(t) ? NodeFilter.FILTER_ACCEPT : NodeFilter.FILTER_REJECT)
      });
      const nodes: Text[] = [];
      for (let t = walker.nextNode(); t; t = walker.nextNode()) nodes.push(t as Text);
      const text = nodes.map((t) => t.data).join("");
      const q = query.trim();
      for (const start of matchOffsets(text, q, MAX_MATCHES - matches.length)) {
        const at = locate(
          nodes.map((t) => t.data.length),
          start,
          q.length
        );
        if (!at) continue;
        const range = new Range();
        range.setStart(nodes[at.startNode], at.startOffset);
        range.setEnd(nodes[at.endNode], at.endOffset);
        matches.push({ key: `${id}#${n++}`, range });
      }
      if (matches.length >= MAX_MATCHES) {
        capped = true;
        return { matches, capped };
      }
    }
  }
  return { matches, capped };
}

export function ChatFind({
  paneRef,
  threadId,
  onJump
}: {
  paneRef: RefObject<HTMLDivElement | null>;
  threadId: string;
  onJump: () => void;
}): React.ReactElement | null {
  const { t } = useText();
  const snap = useSyncExternalStore(subscribeChatFind, chatFindSnapshot);
  const shown = isChatFindOpen(snap);
  const inputId = useId();
  const inputRef = useRef<HTMLInputElement>(null);
  const returnTo = useRef<HTMLElement | null>(null);
  const matches = useRef<Match[]>([]);
  const currentKey = useRef<string | null>(null);
  const [query, setQuery] = useState("");
  const [total, setTotal] = useState(0);
  const [capped, setCapped] = useState(false);
  const [current, setCurrent] = useState(-1);

  const paint = useCallback((index: number) => {
    const r = registry();
    if (!r) return;
    const all = matches.current;
    r.reg.set(ALL, new r.Ctor(...all.map((m) => m.range)));
    const cur = all[index];
    if (cur) {
      const h = new r.Ctor(cur.range);
      h.priority = 1;
      r.reg.set(CURRENT, h);
    } else r.reg.delete(CURRENT);
  }, []);

  const clear = useCallback(() => {
    const r = registry();
    r?.reg.delete(ALL);
    r?.reg.delete(CURRENT);
    matches.current = [];
  }, []);

  // RATIONALE: rebuilding never scrolls and keeps the current match by key, so a streaming reply can grow underneath without moving or dropping the highlight.
  const rebuild = useCallback(
    (q: string) => {
      const root = paneRef.current;
      if (!root || !q.trim()) {
        clear();
        setTotal(0);
        setCapped(false);
        setCurrent(-1);
        currentKey.current = null;
        return;
      }
      const found = collect(root, q);
      matches.current = found.matches;
      const idx = restoreIndex(
        found.matches.map((m) => m.key),
        currentKey.current
      );
      currentKey.current = idx >= 0 ? found.matches[idx].key : null;
      setTotal(found.matches.length);
      setCapped(found.capped);
      setCurrent(idx);
      paint(idx);
    },
    [paneRef, clear, paint]
  );

  const go = (dir: 1 | -1) => {
    const all = matches.current;
    const idx = stepIndex(current, all.length, dir);
    if (idx < 0) return;
    currentKey.current = all[idx].key;
    setCurrent(idx);
    paint(idx);
    onJump();
    const el = all[idx].range.startContainer.parentElement;
    el?.scrollIntoView({ block: "center", inline: "nearest" });
    if (!registry()) {
      const sel = window.getSelection();
      sel?.removeAllRanges();
      sel?.addRange(all[idx].range);
      inputRef.current?.focus();
    }
    studioStore.announcePolite(t("第 {index} 处，共 {count} 处", { index: idx + 1, count: all.length }));
  };

  useEffect(() => {
    if (!shown) return;
    if (!returnTo.current) {
      const active = document.activeElement;
      returnTo.current = active instanceof HTMLElement && active !== document.body ? active : null;
    }
    inputRef.current?.focus();
    inputRef.current?.select();
  }, [shown, snap]);

  useEffect(() => {
    if (!shown) return;
    const t = setTimeout(() => {
      currentKey.current = null;
      rebuild(query);
    }, TYPE_MS);
    return () => clearTimeout(t);
  }, [shown, query, threadId, rebuild]);

  useEffect(() => {
    const root = paneRef.current;
    if (!shown || !root) return;
    let timer: ReturnType<typeof setTimeout> | null = null;
    const observer = new MutationObserver(() => {
      if (timer) return;
      timer = setTimeout(() => {
        timer = null;
        rebuild(query);
      }, REBUILD_MS);
    });
    observer.observe(root, { subtree: true, childList: true, characterData: true, attributes: true, attributeFilter: ["open", "hidden"] });
    return () => {
      observer.disconnect();
      if (timer) clearTimeout(timer);
    };
  }, [shown, query, paneRef, rebuild]);

  useEffect(() => {
    if (!shown || !query.trim()) return;
    const found = capped ? t("找到 {total} 处以上", { total }) : t("找到 {total} 处", { total });
    const timer = setTimeout(() => studioStore.announcePolite(total === 0 ? t("没有找到") : found), 600);
    return () => clearTimeout(timer);
  }, [shown, query, total, capped, t]);

  useEffect(() => {
    if (!shown) clear();
    return clear;
  }, [shown, clear]);

  const close = () => {
    closeChatFind();
    const back = returnTo.current;
    returnTo.current = null;
    if (back && back.isConnected) back.focus();
    else paneRef.current?.focus();
  };

  if (!shown) return null;
  return (
    <div
      className="chat-find"
      role="search"
      aria-label={t("在当前话题中查找")}
      onKeyDown={(e) => {
        if (e.key === "Escape" && e.target !== inputRef.current) {
          e.preventDefault();
          close();
        }
      }}
    >
      <label htmlFor={inputId} className="visually-hidden">
        {t("在当前话题中查找")}
      </label>
      <input
        id={inputId}
        ref={inputRef}
        className="chat-find-input"
        type="text"
        enterKeyHint="search"
        placeholder={t("在当前话题中查找")}
        autoComplete="off"
        spellCheck={false}
        value={query}
        onChange={(e) => setQuery(e.target.value)}
        onKeyDown={(e) => {
          if (e.nativeEvent.isComposing) return;
          if (e.key === "Escape") {
            e.preventDefault();
            close();
          } else if (e.key === "Enter") {
            e.preventDefault();
            go(e.shiftKey ? -1 : 1);
          }
        }}
      />
      <span className="chat-find-count">{query.trim() ? countLabel(current, total, capped) : ""}</span>
      <button type="button" className="btn-mini chat-find-btn" aria-label={t("上一处")} title={t("上一处（Shift Enter）")} disabled={total === 0} onClick={() => go(-1)}>
        <Icon name="arrowUp" size={14} />
      </button>
      <button type="button" className="btn-mini chat-find-btn" aria-label={t("下一处")} title={t("下一处（Enter）")} disabled={total === 0} onClick={() => go(1)}>
        <Icon name="arrowDown" size={14} />
      </button>
      <button type="button" className="btn-mini chat-find-btn" aria-label={t("关闭查找")} title={t("关闭（Esc）")} onClick={close}>
        <Icon name="close" size={14} />
      </button>
    </div>
  );
}
