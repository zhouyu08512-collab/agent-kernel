import React, { useState } from "react";
import { canRestore, KEPT_NOTE, KEPT_REASON, KeptFile } from "./undoGuard.ts";
import { describeError, studioStore } from "./store";
import { useText } from "./usePrefs.ts";
import { SteadyButton } from "./SteadyButton.tsx";

export function UndoKeptList({
  checkpointId,
  files,
  waiting,
  disabled
}: {
  checkpointId: string;
  files: KeptFile[];
  waiting: () => void;
  disabled: boolean;
}): React.ReactElement | null {
  const { t, known } = useText();
  const [done, setDone] = useState<Record<string, string>>({});
  const [busy, setBusy] = useState<string | null>(null);
  if (files.length === 0) return null;

  const restore = async (file: KeptFile) => {
    setBusy(file.path);
    try {
      await studioStore.gatedPost(
        "/api/git/undo/restore-file",
        { checkpoint_id: checkpointId, path: file.path, expected_current_oid: file.current_oid },
        waiting
      );
      setDone((d) => ({ ...d, [file.path]: t("已回滚") }));
    } catch (err) {
      setDone((d) => ({ ...d, [file.path]: t("没有回滚：{reason}", { reason: describeError(err) }) }));
    } finally {
      setBusy(null);
    }
  };

  return (
    <div className="undo-kept" role="group" aria-label={t("没有回滚的文件")}>
      <p className="note">{known(KEPT_NOTE)}</p>
      <ul className="memory-list" role="list">
        {files.map((file) => (
          <li key={file.path} className="memory-item">
            <div className="memory-item-head">
              <code className="undo-kept-path">{file.path}</code>
              <span className="badge warn">{KEPT_REASON[file.reason] ? known(KEPT_REASON[file.reason]) : file.reason}</span>
            </div>
            {done[file.path] ? (
              <p className="note note-small" role="status">
                {done[file.path]}
              </p>
            ) : (
              canRestore(file) && (
                <SteadyButton
                  type="button"
                  className="btn-mini"
                  disabled={disabled || busy !== null}
                  onClick={() => void restore(file)}
                >
                  {busy === file.path ? t("正在回滚") : t("也回滚这个文件")}
                </SteadyButton>
              )
            )}
          </li>
        ))}
      </ul>
    </div>
  );
}
