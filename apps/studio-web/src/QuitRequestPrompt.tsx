import { useEffect, useRef, useState } from "react";
import "./quitPrompt.css";
import { busyKinds, busyLabel, parseShellQuit, POLL_MS, postQuit, READINESS_TIMEOUT_MS, WAIT_CAP_MS, waitStep, withTimeout } from "./quitRequest.ts";
import { studioStore } from "./store";
import { useText } from "./usePrefs.ts";

type View = { id: number; busy: string[]; waitingSince: number | null };

// RATIONALE: shown only when an installer asks the shell to quit. Idle quits at once; anything busy (or unknown) asks first; "quit when done" keeps checking, waits for new tasks too, and gives up after the limit. A withdrawn request removes the prompt and the app keeps running.
export function QuitRequestPrompt({ draft }: { draft: string }) {
  const { t } = useText();
  const [view, setView] = useState<View | null>(null);
  const draftRef = useRef(draft);
  draftRef.current = draft;
  const viewRef = useRef<View | null>(null);
  viewRef.current = view;
  const openId = useRef<number | null>(null);
  const dialogRef = useRef<HTMLDialogElement>(null);
  const cancelRef = useRef<HTMLButtonElement>(null);

  const check = async (): Promise<string[]> => {
    const r = await withTimeout(studioStore.api<unknown>("/api/shell/quit-readiness"), READINESS_TIMEOUT_MS);
    return busyKinds(r, draftRef.current);
  };

  useEffect(() => {
    const onShell = (e: Event) => {
      const q = parseShellQuit((e as CustomEvent).detail);
      if (!q) return;
      if (q.type === "cancel") {
        if (openId.current === q.id) openId.current = null;
        if (viewRef.current?.id === q.id) setView(null);
        return;
      }
      openId.current = q.id;
      void check().then((busy) => {
        // CONCURRENCY: the installer may have stopped while the server was being asked; a withdrawn request shows nothing.
        if (openId.current !== q.id) return;
        if (busy.length === 0) postQuit({ type: "quit_answer", id: q.id, accept: true });
        else setView({ id: q.id, busy, waitingSince: null });
      });
    };
    window.addEventListener("studio-shell", onShell);
    return () => window.removeEventListener("studio-shell", onShell);
  }, []);

  useEffect(() => {
    if (!view || view.waitingSince === null) return;
    const since = view.waitingSince;
    const id = view.id;
    const timer = setInterval(() => {
      void check().then((busy) => {
        if (viewRef.current?.id !== id) return;
        const step = waitStep(since, Date.now(), busy);
        if (step === "quit_now") {
          postQuit({ type: "quit_answer", id, accept: true });
          setView(null);
        } else if (step === "give_up") {
          postQuit({ type: "quit_answer", id, accept: false, reason: "wait_cap" });
          setView(null);
        } else {
          setView((v) => (v && v.id === id ? { ...v, busy } : v));
        }
      });
    }, POLL_MS);
    return () => clearInterval(timer);
  }, [view?.id, view?.waitingSince]);

  const shown = view !== null;
  useEffect(() => {
    if (!shown) return;
    // RATIONALE: a modal dialog sits above any other open dialog; the safe choice has the focus.
    dialogRef.current?.showModal();
    cancelRef.current?.focus();
  }, [shown]);

  if (!view) return null;
  const answer = (accept: boolean, reason?: string) => {
    postQuit({ type: "quit_answer", id: view.id, accept, reason });
    setView(null);
  };
  const waitUntilDone = () => {
    postQuit({ type: "quit_wait", id: view.id });
    setView({ ...view, waitingSince: Date.now() });
    cancelRef.current?.focus();
  };
  return (
    <dialog
      ref={dialogRef}
      className="quit-prompt"
      aria-labelledby="quit-prompt-title"
      onCancel={(e) => {
        e.preventDefault();
        answer(false, "user");
      }}
    >
      <div className="dialog-inner">
        <h1 id="quit-prompt-title">{t("安装器想退出 AK Studio Next 来完成更新")}</h1>
        <div>
          <p>{t("退出会结束下面这些：")}</p>
          <ul>
            {[...new Set(view.busy.map(busyLabel))].map((label) => (
              <li key={label}>{t(label)}</li>
            ))}
          </ul>
        </div>
        {view.waitingSince !== null && (
          <p role="status">
            {t("正在等这些完成，完成后自动退出（最多 {minutes} 分钟）。", { minutes: WAIT_CAP_MS / 60_000 })} {t("期间出现的新任务也会等它完成。")}
          </p>
        )}
        <div className="dialog-actions">
          {view.waitingSince === null && (
            <button type="button" className="btn" onClick={waitUntilDone}>
              {t("完成后再退出")}
            </button>
          )}
          <button type="button" className="btn" onClick={() => answer(true)}>
            {t("现在退出")}
          </button>
          <button type="button" className="btn btn-primary" ref={cancelRef} onClick={() => answer(false, "user")}>
            {t("取消安装")}
          </button>
        </div>
      </div>
    </dialog>
  );
}
