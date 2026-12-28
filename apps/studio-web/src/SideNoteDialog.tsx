import React, { RefObject, useId, useState } from "react";
import { LIGHT_DISMISS, useLightDismissDialog } from "./dialogs";
import { describeError, studioStore } from "./store";
import { TurnSettings } from "./turnSettings";
import { useText } from "./usePrefs.ts";

export function SideNoteDialog({
  dialogRef,
  settings
}: {
  dialogRef: RefObject<HTMLDialogElement | null>;
  settings: TurnSettings;
}): React.ReactElement {
  const { t, known } = useText();
  const { provider, modelId, accountSlot, effort: reasoningEffort } = settings;
  useLightDismissDialog(dialogRef);
  const sideNoteTitleId = useId();
  const [sideNoteQuestion, setSideNoteQuestion] = useState("");
  const [sideNoteAnswer, setSideNoteAnswer] = useState<string | null>(null);
  const [sideNoteBusy, setSideNoteBusy] = useState(false);

  const handleSideNoteSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!sideNoteQuestion.trim() || sideNoteBusy) return;
    setSideNoteBusy(true);
    try {
      const res = await studioStore.askSideNote(
        sideNoteQuestion.trim(),
        provider,
        modelId,
        accountSlot || undefined,
        reasoningEffort
      );
      setSideNoteAnswer(res.answer);
    } catch (err) {
      setSideNoteAnswer(t("只读旁路追问失败：{reason}", { reason: known(describeError(err)) }));
    } finally {
      setSideNoteBusy(false);
    }
  };
  const handleSideNoteKeyDown = (e: React.KeyboardEvent<HTMLInputElement>) => {
    if (e.key === "Enter") {
      e.preventDefault();
      if (e.nativeEvent.isComposing || e.keyCode === 229) {
        return;
      }
      e.currentTarget.form?.requestSubmit();
    }
  };
  return (
<dialog
        ref={dialogRef}
        aria-labelledby={sideNoteTitleId}
        {...LIGHT_DISMISS}
      >
        <div className="dialog-inner">
          <h1 id={sideNoteTitleId}>{t("只读旁路追问（⌘⇧K）")}</h1>
          <p className="note">
            {t("模型会参考当前话题最近的对话来回答。问题和回答都不写进对话。")}
          </p>
          <form onSubmit={handleSideNoteSubmit} className="field-group">
            <label htmlFor="sidenote-input">{t("临时问题")}</label>
            <input
              id="sidenote-input"
              type="text"
              value={sideNoteQuestion}
              onChange={(e) => setSideNoteQuestion(e.target.value)}
              onKeyDown={handleSideNoteKeyDown}
              placeholder={t("输入想临时确认的问题...")}
              autoFocus
            />
            <button type="submit" className="btn btn-primary" disabled={sideNoteBusy}>
              {sideNoteBusy ? t("查询中...") : t("发送旁路追问")}
            </button>
          </form>
          {sideNoteAnswer && (
            <pre className="json-pre">{sideNoteAnswer}</pre>
          )}
          <form method="dialog" className="dialog-actions">
            <button type="submit" value="close" className="btn">
              {t("关闭")}
            </button>
          </form>
        </div>
      </dialog>
  );
}
