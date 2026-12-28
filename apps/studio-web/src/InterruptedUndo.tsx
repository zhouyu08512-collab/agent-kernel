import React, { useState } from "react";
import { describeError, studioStore } from "./store";
import { useText } from "./usePrefs.ts";
import { SteadyButton } from "./SteadyButton.tsx";

// RATIONALE: thousands of rows would bury the explanation; the rest are reachable with the git command shown below.
const SHOWN = 30;

export interface InterruptedInfo {
  dialogue_state: "rolled_back" | "maybe";
  files: { path: string; current_oid: string }[];
  pre_undo_ref: string;
}

// RATIONALE: an interrupted undo is never resumed; the user gets each listed file back to its pre-undo content one by one (same "still unchanged since listed" check as the kept-file restore), or by hand with the shown git command.
export function InterruptedUndo({
  checkpointId,
  info,
  waiting,
  disabled
}: {
  checkpointId: string;
  info: InterruptedInfo;
  waiting: () => void;
  disabled: boolean;
}): React.ReactElement {
  const { t } = useText();
  const [done, setDone] = useState<Record<string, string>>({});
  const [busy, setBusy] = useState<string | null>(null);
  const restore = async (path: string, current: string) => {
    setBusy(path);
    try {
      await studioStore.gatedPost(
        "/api/git/undo/restore-file",
        { checkpoint_id: checkpointId, path, expected_current_oid: current, source: "pre_undo" },
        waiting
      );
      setDone((d) => ({ ...d, [path]: t("已恢复到回滚前") }));
    } catch (err) {
      setDone((d) => ({ ...d, [path]: t("没有恢复：{reason}", { reason: describeError(err) }) }));
    } finally {
      setBusy(null);
    }
  };
  return (
    <div className="undo-kept" role="group" aria-label={t("回滚中断")}>
      <p className="diff-hint">
        {info.dialogue_state === "rolled_back"
          ? t(info.pre_undo_ref ? "上次回滚中途中断：对话已回滚，下列文件可能只写了一半。不会自动重试。" : "上次回滚中途中断：对话已回滚。不会自动重试。")
          : t(info.pre_undo_ref ? "上次回滚中途中断：对话可能已回滚，也可能没有；下列文件可能只写了一半。不会自动重试。" : "上次回滚中途中断：对话可能已回滚，也可能没有。不会自动重试。")}
      </p>
      {info.files.length > 0 && (
        <ul className="memory-list" role="list">
          {info.files.slice(0, SHOWN).map((f) => (
            <li key={f.path} className="memory-item">
              <div className="memory-item-head">
                <code className="undo-kept-path">{f.path}</code>
              </div>
              {done[f.path] ? (
                <p className="note note-small" role="status">
                  {done[f.path]}
                </p>
              ) : (
                info.pre_undo_ref && (
                  <SteadyButton
                    type="button"
                    className="btn-mini"
                    disabled={disabled || busy !== null}
                    onClick={() => void restore(f.path, f.current_oid)}
                  >
                    {busy === f.path ? t("正在恢复") : t("恢复到回滚前")}
                  </SteadyButton>
                )
              )}
            </li>
          ))}
        </ul>
      )}
      {info.files.length > SHOWN && (
        <p className="diff-hint">{t("还有 {count} 个文件没有列出。", { count: info.files.length - SHOWN })}</p>
      )}
      {info.pre_undo_ref ? (
        <p className="diff-hint">
          {t("也可以在项目目录里手动取回：")}
          <code className="undo-kept-path">{`git restore --source=${info.pre_undo_ref} -- ${t("<文件>")}`}</code>
        </p>
      ) : (
        <p className="diff-hint">{t("这个检查点和更早的一个属于同一次回滚，文件和取回方法列在那个检查点下。")}</p>
      )}
    </div>
  );
}
