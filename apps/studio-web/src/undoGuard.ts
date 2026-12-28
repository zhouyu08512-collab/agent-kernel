import type { Message } from "./i18n.ts";

export interface KeptFile {
  path: string;
  reason: string;
  current_oid: string;
  checkpoint_oid: string;
}

export interface UndoReceipt {
  restored_files: number;
  removed_files?: number;
  kept_files?: KeptFile[];
  guarded?: boolean;
}

// RATIONALE: each reason says plainly why the file was left alone; edits made by someone else while the turn was running are counted as the model's, and the note says so instead of guessing.
export const KEPT_REASON: Record<string, Message> = {
  edited_after_model: "模型改过，之后又被改过",
  not_changed_by_model: "不是模型改的",
  changed_during_undo: "回滚过程中被改过",
  no_record: "没有完整记录，分不清是谁改的",
  not_recorded: "文件太大，没有记录，保留"
};

export const KEPT_NOTE: Message =
  "以下文件没有回滚，保持现在的内容。回合进行中你同时改的文件会被算作模型改的，这一点分不清。需要的话可以逐个回滚。";

export function canRestore(file: KeptFile): boolean {
  return file.reason !== "not_recorded";
}
