import React, { useEffect, useState } from "react";
import { describeError, studioStore } from "./store";
import { useText } from "./usePrefs.ts";
import { SteadyButton } from "./SteadyButton.tsx";

const DOUBTS = ["git_repository_changed", "git_repository_unknown"];

export const isRepositoryDoubt = (err: unknown): boolean => err instanceof Error && DOUBTS.includes(err.message);

interface RepositoryView {
  state: "known" | "changed" | "unknown";
  recorded: boolean;
  before: string | null;
  now: string | null;
  programs: { name: string; runs: string; by_studio: boolean }[];
  ticket: string;
}

// RATIONALE: accepting a repository lets its settings start programs, so every one of them is listed before the button, and the server refuses the click when anything changed after it was shown.
export function RepositoryNotice({ onDone }: { onDone: () => Promise<void> }): React.ReactElement {
  const { t } = useText();
  const [view, setView] = useState<RepositoryView | null>(null);
  const [busy, setBusy] = useState(false);
  const [problem, setProblem] = useState("");

  const look = async () => {
    try {
      const next = await studioStore.api<RepositoryView>("/api/git/repository");
      setView(next);
      return next.state === "known";
    } catch (err) {
      setView(null);
      setProblem(describeError(err));
      return false;
    }
  };

  useEffect(() => {
    void look();
  }, []);

  const act = async (action: () => Promise<boolean>) => {
    setBusy(true);
    setProblem("");
    try {
      if (await action()) await onDone();
    } catch (err) {
      setProblem(describeError(err));
      await look();
    } finally {
      setBusy(false);
    }
  };

  const confirm = () =>
    act(async () => {
      await studioStore.api("/api/git/repository/confirm", {
        method: "POST",
        body: JSON.stringify({ ticket: view?.ticket })
      });
      return true;
    });

  return (
    <div className="repository-notice" role="group" aria-label={t("需要确认 Git 仓库")}>
      <h3 className="section-heading section-heading-tight">{t("需要确认 Git 仓库")}</h3>
      {view && (
        <>
          <p className="diff-hint">
            {view.state === "unknown"
              ? t("Studio 的仓库记录读不出来或存不进去，不能确认这个文件夹的 Git 仓库有没有变，所以先停止读取改动，检查点和撤回也暂停。")
              : t("这个文件夹的 Git 仓库和之前记录的不一样，所以 Studio 先停止读取改动，检查点和撤回也暂停。重新克隆、恢复备份、移动项目或在终端里新建仓库后都会这样。")}
          </p>
          <dl className="repository-places">
            {view.recorded && (
              <>
                <dt>{t("之前的仓库")}</dt>
                <dd>{view.before ? <code>{view.before}</code> : t("没有仓库")}</dd>
              </>
            )}
            <dt>{t("现在的仓库")}</dt>
            <dd>{view.now ? <code>{view.now}</code> : t("没有仓库")}</dd>
          </dl>
          {view.programs.length === 0 ? (
            <p className="diff-hint">{t("现在的仓库没有设置会运行的程序。")}</p>
          ) : (
            <>
              <p className="diff-hint">
                {t("现在的仓库设置了下面这些程序。标着“Studio 会运行”的，读取、保存或撤回文件时就会运行；其余的在你自己用 Git 时才运行。有不认识的就先不要确认。")}
              </p>
              <ul className="memory-list" role="list">
                {view.programs.map((program, at) => (
                  <li key={`${at}-${program.name}`} className="memory-item">
                    <div className="memory-item-head">
                      <code>{program.name}</code>
                      {program.by_studio && <span className="badge warn">{t("Studio 会运行")}</span>}
                    </div>
                    {program.runs ? (
                      <code className="repository-command">{program.runs}</code>
                    ) : (
                      <span className="diff-hint">{t("内容可能含有密码，没有显示。")}</span>
                    )}
                  </li>
                ))}
              </ul>
            </>
          )}
        </>
      )}
      {problem && (
        <p className="note note-small" role="alert">
          {problem}
        </p>
      )}
      <div className="diff-actions">
        {view && view.state !== "known" && (
          <SteadyButton type="button" className="btn btn-primary" disabled={busy} onClick={() => void confirm()}>
            {view.now ? t("确认使用现在的仓库") : t("确认现在没有仓库")}
          </SteadyButton>
        )}
        <SteadyButton type="button" className="btn" disabled={busy} onClick={() => void act(look)}>
          {t("重新检查")}
        </SteadyButton>
      </div>
    </div>
  );
}
