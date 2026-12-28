import { useCallback, useEffect, useRef, useState } from "react";
import { FitAddon } from "@xterm/addon-fit";
import { Terminal } from "@xterm/xterm";
import "@xterm/xterm/css/xterm.css";
import { describeError, studioStore } from "./store";
import type { Message } from "./i18n.ts";
import { say } from "./say.ts";
import { TerminalInputSender } from "./terminalInput.ts";
import { useText } from "./usePrefs.ts";

interface PtySession {
  session_id: string;
  alive: boolean;
}

interface Props {
  active: boolean;
  workspaceId: string;
  estopEngaged: boolean;
}

export function TerminalPanel({ active, workspaceId, estopEngaged }: Props) {
  const { t } = useText();
  const hostRef = useRef<HTMLDivElement>(null);
  const termRef = useRef<Terminal | null>(null);
  const fitRef = useRef<FitAddon | null>(null);
  const sessionRef = useRef<string | null>(null);
  const aliveRef = useRef(false);
  const estopRef = useRef(estopEngaged);
  estopRef.current = estopEngaged;
  const senderRef = useRef<TerminalInputSender | null>(null);
  const seqRef = useRef(0);
  const refilling = useRef(false);
  const refillAgain = useRef(false);
  const [sessionId, setSessionId] = useState<string | null>(null);
  const [alive, setAlive] = useState(false);
  const [command, setCommand] = useState("");
  const [waiting, setWaiting] = useState(false);
  const [message, setMessage] = useState("");

  const refill = useCallback(async () => {
    if (refilling.current) {
      refillAgain.current = true;
      return;
    }
    refilling.current = true;
    try {
      do {
        refillAgain.current = false;
        const sid = sessionRef.current;
        if (!sid) return;
        const res = await studioStore.api<{
          chunks: { seq: number; text: string }[];
          alive: boolean;
        }>(`/api/pty/read?session_id=${encodeURIComponent(sid)}&after_seq=${seqRef.current}`);
        if (sessionRef.current !== sid) {
          refillAgain.current = true;
          continue;
        }
        if (seqRef.current > 0 && (res.chunks[0]?.seq ?? 0) > seqRef.current + 1) {
          termRef.current?.write(`\r\n\x1b[33m[${say("输出过快，中间一段已丢弃")}]\x1b[0m\r\n`);
        }
        for (const chunk of res.chunks) {
          if (chunk.seq > seqRef.current) {
            seqRef.current = chunk.seq;
            termRef.current?.write(chunk.text);
          }
        }
        setAlive(res.alive);
        aliveRef.current = res.alive;
      } while (refillAgain.current);
    } catch (err) {
      setMessage(say("读取终端输出失败：{reason}", { reason: describeError(err) }));
    } finally {
      refilling.current = false;
    }
  }, []);

  const syncSize = useCallback(() => {
    const term = termRef.current;
    if (!term || !hostRef.current?.clientWidth) return;
    fitRef.current?.fit();
    const sid = sessionRef.current;
    if (!sid) return;
    void studioStore
      .api("/api/pty/resize", {
        method: "POST",
        body: JSON.stringify({ session_id: sid, cols: term.cols, rows: term.rows })
      })
      .catch(() => undefined);
  }, []);

  const attach = useCallback(
    (session: PtySession | null) => {
      sessionRef.current = session?.session_id ?? null;
      aliveRef.current = session?.alive ?? false;
      senderRef.current?.resetSession();
      seqRef.current = 0;
      termRef.current?.reset();
      setSessionId(session?.session_id ?? null);
      setAlive(session?.alive ?? false);
      if (session) {
        syncSize();
        void refill();
      }
    },
    [refill, syncSize]
  );

  useEffect(() => {
    const host = hostRef.current;
    if (!host) return;
    const term = new Terminal({
      disableStdin: false,
      convertEol: false,
      cursorBlink: true,
      fontSize: 12,
      fontFamily: "ui-monospace, SFMono-Regular, Menlo, monospace",
      scrollback: 5000,
      screenReaderMode: true,
      theme: { background: "#0d1117", foreground: "#e6edf3" }
    });
    const sender = new TerminalInputSender({
      post: (path, body) =>
        studioStore.apiResult(path, {
          method: "POST",
          body: JSON.stringify(body)
        }),
      onError: (reason) => setMessage(say("终端输入失败：{reason}", { reason: describeError(new Error(reason)) }))
    });
    senderRef.current = sender;
    const fit = new FitAddon();
    term.loadAddon(fit);
    term.open(host);
    const dataDisposable = term.onData((data) => {
      const sid = sessionRef.current;
      if (!sid || !aliveRef.current || estopRef.current) return;
      void sender.send(sid, data);
    });
    termRef.current = term;
    fitRef.current = fit;
    let timer = 0;
    const observer = new ResizeObserver(() => {
      window.clearTimeout(timer);
      timer = window.setTimeout(syncSize, 120);
    });
    observer.observe(host);
    return () => {
      window.clearTimeout(timer);
      observer.disconnect();
      dataDisposable.dispose();
      senderRef.current = null;
      termRef.current = null;
      fitRef.current = null;
      term.dispose();
    };
  }, [syncSize]);

  useEffect(
    () =>
      studioStore.subscribePty((event) => {
        if (event.kind === "lagged") {
          void refill();
          return;
        }
        if (event.session_id !== sessionRef.current) return;
        if (event.kind === "exit") {
          aliveRef.current = false;
          setAlive(false);
          void refill();
        } else if (event.seq === seqRef.current + 1 && !refilling.current) {
          seqRef.current = event.seq;
          termRef.current?.write(event.text);
        } else if (event.seq > seqRef.current) {
          void refill();
        }
      }),
    [refill]
  );

  useEffect(() => {
    if (!workspaceId) return;
    let stale = false;
    attach(null);
    setCommand("");
    setMessage("");
    studioStore
      .api<{ sessions: PtySession[] }>("/api/pty/sessions")
      .then((res) => {
        if (stale || sessionRef.current) return;
        attach(res.sessions.find((s) => s.alive) ?? null);
      })
      .catch((err) => {
        if (!stale) setMessage(say("读取终端会话失败：{reason}", { reason: describeError(err) }));
      });
    return () => {
      stale = true;
    };
  }, [workspaceId, attach]);

  useEffect(() => {
    if (active) syncSize();
  }, [active, syncSize]);

  const spawn = async () => {
    setMessage("");
    try {
      const res = await studioStore.api<{ session: PtySession }>("/api/pty/spawn", {
        method: "POST",
        body: JSON.stringify({ interactive: true })
      });
      attach(res.session);
    } catch (err) {
      setMessage(t("新建终端失败：{reason}", { reason: describeError(err) }));
    }
  };

  const run = async (e: React.FormEvent) => {
    e.preventDefault();
    const sid = sessionRef.current;
    const text = command.trim();
    if (!sid || !text || waiting) return;
    setMessage("");
    setWaiting(true);
    try {
      await studioStore.api("/api/pty/raw-input", {
        method: "POST",
        body: JSON.stringify({ session_id: sid, data: `${text}\n` })
      });
      if (sessionRef.current === sid) {
        setCommand("");
        setMessage("");
      }
    } catch (err) {
      if (sessionRef.current === sid) setMessage(t("命令没有执行：{reason}", { reason: describeError(err) }));
    } finally {
      setWaiting(false);
    }
  };

  const post = async (path: string, failed: Message) => {
    const sid = sessionRef.current;
    if (!sid) return false;
    try {
      await studioStore.api(path, { method: "POST", body: JSON.stringify({ session_id: sid }) });
      return true;
    } catch (err) {
      setMessage(t(failed, { reason: describeError(err) }));
      return false;
    }
  };

  return (
    <div className="inspector-card">
      <h2 className="section-heading">{t("终端")}</h2>
      <div className="terminal-actions">
        {sessionId && alive ? (
          <button
            type="button"
            className="btn"
            onClick={() => void post("/api/pty/interrupt", "中断失败：{reason}")}
          >
            {t("中断（Ctrl+C）")}
          </button>
        ) : null}
        {sessionId ? (
          <button
            type="button"
            className="btn btn-danger"
            onClick={() =>
              void post("/api/pty/close", "关闭失败：{reason}").then((ok) => {
                if (ok) attach(null);
              })
            }
          >
            {t("关闭会话")}
          </button>
        ) : (
          <button
            type="button"
            className="btn btn-primary"
            onClick={() => void spawn()}
            disabled={estopEngaged || !workspaceId}
          >
            {t("新建终端")}
          </button>
        )}
        <span className="terminal-state" role="status">
          {!sessionId ? t("没有打开的终端") : alive ? t("实时输出中") : t("进程已退出")}
        </span>
      </div>
      <div ref={hostRef} className="terminal-screen" role="region" aria-label={t("终端输出")} />
      {sessionId && alive && (
        <form onSubmit={run} className="field-group">
          <label htmlFor="pty-cmd-input">{t("可直接点击上方终端输入，或在这里发送单行命令")}</label>
          <input
            id="pty-cmd-input"
            type="text"
            autoComplete="off"
            spellCheck={false}
            value={command}
            onChange={(e) => setCommand(e.target.value)}
            readOnly={waiting}
            placeholder={t("例如：pwd 或 git status")}
          />
          <button type="submit" className="btn" disabled={waiting || estopEngaged}>
            {waiting ? t("处理中") : t("执行")}
          </button>
        </form>
      )}
      {message && (
        <p role="alert" className="terminal-message">
          {message}
        </p>
      )}
    </div>
  );
}
