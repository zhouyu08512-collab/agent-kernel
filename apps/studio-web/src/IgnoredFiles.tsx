import React from "react";
import type { Message } from "./i18n.ts";
import { joinText, say } from "./say.ts";
import { useText } from "./usePrefs.ts";

const SHOWN = 10;

export interface IgnoredResult {
  restored: string[];
  kept: { path: string; reason: string }[];
}

const REASON: Record<string, Message> = {
  changed_after_turn: "之后又改过",
  folder_changed: "所在的文件夹变了",
  write_failed: "写入失败",
  no_backup: "没有备份"
};

const names = (paths: string[]): string =>
  joinText(paths.slice(0, SHOWN), "、") + (paths.length > SHOWN ? say(" 等 {count} 个", { count: paths.length }) : "");

export function ignoredText(result: IgnoredResult): string[] {
  const said: string[] = [];
  if (result.restored.length > 0) said.push(say("不归 Git 管的文件也恢复了：{names}", { names: names(result.restored) }));
  if (result.kept.length > 0) {
    const why = result.kept.map(({ path, reason }) => {
      const text = REASON[reason];
      return text ? say("{path}（{reason}）", { path, reason: say(text) }) : path;
    });
    said.push(say("这些不归 Git 管的文件没有恢复：{names}", { names: names(why) }));
  }
  return said;
}

// RATIONALE: the copies live in memory only, so after a restart the same files move from the first line to the second.
export function IgnoredFiles({ undoable, lost }: { undoable: string[]; lost: string[] }): React.ReactElement {
  const { t } = useText();
  return (
    <>
      {undoable.length > 0 && (
        <p className="diff-hint">
          {t("不归 Git 管的文件，回滚时一起恢复：{names}。重启 Studio 后不能再恢复。", { names: names(undoable) })}
        </p>
      )}
      {lost.length > 0 && (
        <p className="diff-hint">{t("不归 Git 管的文件，撤不回：{names}。", { names: names(lost) })}</p>
      )}
    </>
  );
}
