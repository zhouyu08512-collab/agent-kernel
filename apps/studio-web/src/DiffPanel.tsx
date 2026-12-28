import React, { useEffect, useId, useMemo, useRef, useState } from "react";
import type { Message } from "./i18n.ts";
import { DiffLine, pairLines, parseDiff } from "./diffModel";
import { describeError, studioStore } from "./store";
import { joinText, say } from "./say.ts";
import { useText } from "./usePrefs.ts";
import { IgnoredFiles, IgnoredResult, ignoredText } from "./IgnoredFiles.tsx";
import { isRepositoryDoubt, RepositoryNotice } from "./RepositoryNotice.tsx";
import { InterruptedUndo, InterruptedInfo } from "./InterruptedUndo.tsx";
import { UndoKeptList } from "./UndoKeptList";
import type { KeptFile, UndoReceipt } from "./undoGuard.ts";
import { SteadyButton } from "./SteadyButton.tsx";

interface BlobRef {
  mode: string;
  oid: string;
}

interface FileVersion {
  path: string;
  branch: string;
  commit: string;
  head: BlobRef | null;
  index: BlobRef | null;
  worktree: BlobRef | null;
}

interface DiffFile {
  path: string;
  added: number;
  removed: number;
  diff_text: string;
  version: FileVersion | null;
  unsupported: string | null;
}

interface Checkpoint {
  checkpoint_id: string;
  tree_oid: string;
  dialogue_seq_at_capture: number;
  consumed: boolean;
  durable?: boolean;
  undo_state?: string;
  pending_paths?: string[];
  interrupted?: InterruptedInfo;
  ignored?: { undoable: string[]; lost: string[] };
}

interface DiffPayload {
  branch: string;
  head: string;
  files: DiffFile[];
  untracked_files: string[];
  checkpoints: Checkpoint[];
  submodules: string[];
}

interface Annotation {
  annotation_id: string;
  path: string;
  note: string;
  status: "open" | "sent" | "resolved";
  line_text: string | null;
  original_line: number | null;
  anchor: { state: "current" | "moved"; line: number } | { state: "anchor_missing" };
}

export interface WorkspaceChange {
  access: "read_only" | "ask_first" | "workspace_write";
  changed_files: string[] | null;
  checkpoint_id: string | null;
  notes: { path: string; code: string }[];
}

export interface EngineerOutcome {
  answered: boolean;
  change: WorkspaceChange | null;
}

type FileOp = "stage" | "unstage" | "revert";

const OP_DONE: Record<FileOp, Message> = {
  stage: "已暂存 {path}",
  unstage: "已取消暂存 {path}",
  revert: "已撤回 {path}"
};

const UNSUPPORTED_LABEL: Partial<Record<string, Message>> = {
  unmerged_path: "文件有未解决的合并冲突，请先处理冲突。",
  not_a_regular_file: "这不是普通文件，不能单独暂存或撤回。",
  unreadable: "无法读取该文件的版本信息。"
};

const STATUS_LABEL: Record<Annotation["status"], Message> = {
  open: "待处理",
  sent: "工程师已处理",
  resolved: "已解决"
};

const CHANGE_NOTE: [string, Message][] = [
  ["ignored_undoable", "{files} 不归这个项目的 Git 管，用本轮的检查点可以撤回；重启 Studio 后就不能再撤回了。"],
  ["ignored_lost", "{files} 不归这个项目的 Git 管，检查点撤不回。"],
  ["ignored_added", "{files} 是新建的，不归这个项目的 Git 管，撤回时不会删除。"],
  ["ignored_unchecked", "不归 Git 管的文件太多，没有检查完，没有列出的文件也可能被改了。"],
  ["run_by_git", "{files} 会被 Git 当作脚本或配置执行，在终端里运行 Git 之前请先看清内容。"],
  ["runs_as_settings", "{files} 会被当作设置或命令执行，请先看清内容。"],
  ["submodule_not_checked", "子模块 {files} 里面没有检查。"],
  ["repository_changed", "这个文件夹的 Git 仓库和之前记录的不一样，Studio 已停止读取改动，请在上方确认。"]
];

const IGNORED_CHANGE = ["ignored_undoable", "ignored_lost", "ignored_added"];

function outcomeText(answered: boolean, change: WorkspaceChange | null): string {
  const notes = CHANGE_NOTE.flatMap(([code, message]) => {
    const files = (change?.notes ?? []).filter((note) => note.code === code).map((note) => note.path);
    return files.length > 0 ? [say(message, { files: joinText(files, "、") })] : [];
  });
  return [changeText(answered, change), ...notes].join(" ");
}

function changeText(answered: boolean, change: WorkspaceChange | null): string {
  const files = change?.changed_files;
  if (files && files.length > 0) {
    const shown = joinText(files.slice(0, 3), "、") + (files.length > 3 ? say(" 等") : "");
    const undo = change?.checkpoint_id ? say("不满意可以用下方的检查点撤销。") : "";
    const failed = answered ? "" : say("工程师没有正常结束，");
    return say("{failed}本轮有 {count} 个文件被改动：{shown}。{undo}", { failed, count: files.length, shown, undo });
  }
  if (files && change?.notes?.some((note) => IGNORED_CHANGE.includes(note.code))) {
    return say(answered ? "工程师已回复，只改了不归 Git 管的文件。" : "工程师没有正常结束，只改了不归 Git 管的文件。");
  }
  if (change && files === null) return say("工程师已回复，但无法统计改动，请自行核对文件。");
  if (!answered) return say("工程师没有成功回复，批注仍保留为待处理。原因见对话区。");
  return change && change.access !== "read_only"
    ? say("工程师已回复，但没有改动文件，批注仍保留为待处理。原因见对话区。")
    : say("工程师已给出改法，请在对话区查看。文件没有被改动。");
}

const sameBlob = (a: BlobRef | null, b: BlobRef | null) =>
  a?.oid === b?.oid && a?.mode === b?.mode;

function SplitCell({ cell, onPickLine }: { cell: DiffLine | undefined; onPickLine?: (line: number) => void }) {
  const { t } = useText();
  return (
    <div className={`diff-line diff-line-${cell?.kind ?? "none"}`}>
      {cell && onPickLine && cell.line !== null ? (
        <button
          type="button"
          className="diff-gutter"
          tabIndex={-1}
          aria-label={t("批注第 {line} 行", { line: cell.line })}
          onClick={() => onPickLine(cell.line as number)}
        >
          {cell.line}
        </button>
      ) : (
        <span className="diff-gutter">{cell ? (cell.line ?? cell.oldLine) : null}</span>
      )}
      <span>{cell?.text.slice(1) || " "}</span>
    </div>
  );
}

function DiffCode({
  file,
  split,
  onPickLine
}: {
  file: DiffFile;
  split: boolean;
  onPickLine: (line: number) => void;
}) {
  const { t } = useText();
  const lines = useMemo(() => parseDiff(file.diff_text), [file.diff_text]);
  const rows = useMemo(() => (split ? pairLines(lines) : []), [lines, split]);
  if (split && rows.length > 0) {
    return (
      <div className="diff-code diff-split" role="region" tabIndex={0} aria-label={t("{path} 的改动，左边是原来的，右边是现在的", { path: file.path })}>
        {rows.map((row, idx) =>
          row.full ? (
            <div key={idx} className="diff-line diff-line-hunk diff-split-full">
              {row.full.text}
            </div>
          ) : (
            <React.Fragment key={idx}>
              <SplitCell cell={row.left} />
              <SplitCell cell={row.right} onPickLine={onPickLine} />
            </React.Fragment>
          )
        )}
      </div>
    );
  }
  return (
    <pre className="diff-code" tabIndex={0} aria-label={t("{path} 的改动", { path: file.path })}>
      {lines.map((l, idx) => (
        <div key={idx} className={`diff-line diff-line-${l.kind}`}>
          {l.line === null ? (
            <span className="diff-gutter" />
          ) : (
            <button
              type="button"
              className="diff-gutter"
              tabIndex={-1}
              aria-label={t("批注第 {line} 行", { line: l.line })}
              onClick={() => onPickLine(l.line as number)}
            >
              {l.line}
            </button>
          )}
          <span>{l.text || " "}</span>
        </div>
      ))}
    </pre>
  );
}

function DiffFileItem({
  file,
  busy,
  split,
  onOp,
  onAnnotate,
  onToggle
}: {
  file: DiffFile;
  busy: boolean;
  split: boolean;
  onOp: (op: FileOp, file: DiffFile) => void;
  onAnnotate: (file: DiffFile, line: number, note: string) => Promise<boolean>;
  onToggle: () => void;
}) {
  const { t } = useText();
  const [line, setLine] = useState("");
  const [note, setNote] = useState("");
  const [open, setOpen] = useState(false);
  const noteRef = useRef<HTMLInputElement>(null);
  const fieldId = useId();
  const v = file.version;
  const staged = v !== null && !sameBlob(v.index, v.head);
  const unstaged = v !== null && !sameBlob(v.worktree, v.index);
  const annotatable = v?.worktree && v.worktree.mode !== "120000";

  const submit = async (e: React.FormEvent) => {
    e.preventDefault();
    if (await onAnnotate(file, Number(line), note)) {
      setNote("");
      setLine("");
    }
  };

  return (
    <details
      className="diff-item"
      onToggle={(e) => {
        setOpen(e.currentTarget.open);
        onToggle();
      }}
    >
      <summary className="diff-summary">
        <span className="diff-path" title={file.path}>
          {file.path}
        </span>
        {staged && <span className="badge ok">{unstaged ? t("部分已暂存") : t("已暂存")}</span>}
        <span className="badge ok">+{file.added}</span>
        <span className="badge danger">-{file.removed}</span>
      </summary>
      {open && (
        <div className="diff-content">
          {file.unsupported ? (
            <p className="diff-hint">
              {t(UNSUPPORTED_LABEL[file.unsupported] ?? "不能单独操作：{unsupported}", { unsupported: file.unsupported })}
            </p>
          ) : (
            <div className="diff-actions">
              {unstaged && (
                <button type="button" className="btn-mini" disabled={busy} onClick={() => onOp("stage", file)}>
                  {t("暂存")}
                </button>
              )}
              {staged && (
                <button type="button" className="btn-mini" disabled={busy} onClick={() => onOp("unstage", file)}>
                  {t("取消暂存")}
                </button>
              )}
              {unstaged && v?.index && (
                <button type="button" className="btn-mini" disabled={busy} onClick={() => onOp("revert", file)}>
                  {staged ? t("撤回到暂存版本") : t("撤回改动")}
                </button>
              )}
            </div>
          )}
          <DiffCode
            file={file}
            split={split}
            onPickLine={(picked) => {
              setLine(String(picked));
              noteRef.current?.focus();
            }}
          />
          {annotatable && (
            <form className="diff-note-form" onSubmit={submit}>
              <label htmlFor={`${fieldId}-line`}>{t("行号")}</label>
              <input
                id={`${fieldId}-line`}
                type="number"
                min={1}
                required
                value={line}
                onChange={(e) => setLine(e.target.value)}
              />
              <label htmlFor={`${fieldId}-note`}>{t("批注")}</label>
              <input
                id={`${fieldId}-note`}
                ref={noteRef}
                type="text"
                required
                maxLength={2000}
                value={note}
                onChange={(e) => setNote(e.target.value)}
              />
              <button type="submit" className="btn-mini">
                {t("添加批注")}
              </button>
            </form>
          )}
        </div>
      )}
    </details>
  );
}

export function DiffPanel({
  active,
  workspaceId,
  threadId,
  revision,
  estopEngaged,
  canEdit,
  onSendToEngineer,
  onNeedWidth,
  onCount
}: {
  active: boolean;
  workspaceId: string;
  threadId: string;
  revision: number;
  estopEngaged: boolean;
  canEdit: boolean;
  onSendToEngineer: (text: string) => Promise<EngineerOutcome>;
  onNeedWidth: (wide: boolean) => void;
  onCount: (changedFiles: number) => void;
}): React.ReactElement {
  const { t } = useText();
  const [diff, setDiff] = useState<DiffPayload | null>(null);
  const [annotations, setAnnotations] = useState<Annotation[]>([]);
  const [prompt, setPrompt] = useState("");
  const [message, setMessage] = useState("");
  const [busy, setBusy] = useState(false);
  const [sending, setSending] = useState(false);
  const [allOpen, setAllOpen] = useState(false);
  const [split, setSplit] = useState(false);
  const listRef = useRef<HTMLElement>(null);
  const loadSeq = useRef(0);
  const [doubted, setDoubted] = useState(false);
  const titleId = useId();

  const load = async () => {
    const seq = ++loadSeq.current;
    try {
      const [nextDiff, notes] = await Promise.all([
        studioStore.api<DiffPayload>("/api/git/diff"),
        studioStore.api<{ annotations: Annotation[]; prompt: string }>("/api/git/annotations")
      ]);
      if (seq !== loadSeq.current) return;
      setDiff(nextDiff);
      setAnnotations(notes.annotations);
      setPrompt(notes.prompt);
      setDoubted(false);
    } catch (err) {
      if (seq !== loadSeq.current) return;
      const doubt = isRepositoryDoubt(err);
      setDoubted(doubt);
      if (doubt) setDiff(null);
      else setMessage(t("读取改动失败：{reason}", { reason: describeError(err) }));
    }
  };

  useEffect(() => {
    loadSeq.current++;
    setDiff(null);
    setAnnotations([]);
    setPrompt("");
    setMessage("");
    setDoubted(false);
  }, [workspaceId]);

  useEffect(() => {
    if (active) void load();
  }, [active, revision, workspaceId, threadId]);

  const changed = diff ? diff.files.length + diff.untracked_files.length : 0;
  useEffect(() => {
    onCount(changed);
  }, [changed, onCount]);

  const items = () =>
    Array.from(listRef.current?.querySelectorAll<HTMLDetailsElement>(":scope > details") ?? []);

  const syncAllOpen = () => {
    const all = items();
    setAllOpen(all.length > 0 && all.every((d) => d.open));
  };

  const toggleSplit = () => {
    setSplit(!split);
    onNeedWidth(!split);
  };

  const toggleAll = () => {
    for (const d of items()) d.open = !allOpen;
    setAllOpen(!allOpen);
  };

  const run = async (action: () => Promise<string>) => {
    setBusy(true);
    try {
      setMessage(await action());
    } catch (err) {
      setMessage(describeError(err));
    } finally {
      // RATIONALE: buttons stay off until the list is fresh, so a checkpoint that was just used never looks usable.
      try {
        await load();
      } finally {
        setBusy(false);
      }
    }
  };

  const waiting = () => setMessage(t("等待你在对话区允许本次操作。"));
  const [undoKept, setUndoKept] = useState<{ checkpointId: string; files: KeptFile[] } | null>(null);

  const runFileOp = (op: FileOp, path: string, version: FileVersion | null) =>
    run(async () => {
      const res = await studioStore.gatedPost<{ receipt: { recovery_path: string | null } }>(
        `/api/git/file/${op}`,
        { path, version },
        waiting
      );
      const kept = res.receipt.recovery_path;
      return kept ? t("已撤回 {path}。撤回前的内容保存在 {kept}", { path, kept }) : t(OP_DONE[op], { path });
    });

  const annotate = async (file: DiffFile, line: number, note: string): Promise<boolean> => {
    try {
      await studioStore.api("/api/git/annotations", {
        method: "POST",
        body: JSON.stringify({
          path: file.path,
          line,
          note,
          worktree_oid: file.version?.worktree?.oid ?? ""
        })
      });
      setMessage(t("已在 {path} 第 {line} 行添加批注", { path: file.path, line }));
      return true;
    } catch (err) {
      setMessage(t("添加批注失败：{reason}", { reason: describeError(err) }));
      return false;
    } finally {
      await load();
    }
  };

  const setStatus = async (ids: string[], status: Annotation["status"]) => {
    await studioStore.api("/api/git/annotations/status", {
      method: "POST",
      body: JSON.stringify({ annotation_ids: ids, status })
    });
  };

  const sendToEngineer = async () => {
    const ids = annotations
      .filter((a) => a.status === "open" && a.anchor.state !== "anchor_missing")
      .map((a) => a.annotation_id);
    setSending(true);
    setMessage(
      canEdit ? t("工程师正在处理。需要你批准的修改会出现在对话区。") : t("正在请工程师给出改法。")
    );
    try {
      const { answered, change } = await onSendToEngineer(
        t("请先读取相关文件，再{task}，不要改动批注以外的内容：\n{prompt}", { task: canEdit ? t("按下面每条批注修改文件") : t("针对下面每条批注给出改好后的完整代码"), prompt })
      );
      const changed = change?.changed_files ?? null;
      const edited = changed !== null && changed.length > 0;
      if (answered && (edited || !canEdit)) {
        await setStatus(ids, "sent");
      }
      setMessage(outcomeText(answered, change));
    } catch (err) {
      setMessage(t("发送失败：{reason}", { reason: describeError(err) }));
    } finally {
      setSending(false);
      await load();
    }
  };

  return (
    <>
      <section ref={listRef} className="inspector-card diff-accordion" aria-labelledby={titleId}>
        <div className="memory-item-head">
          <h2 id={titleId} className="section-heading section-heading-tight">
            {t("工作区改动")}
            {diff && (
              <span className="heading-literal">
                （{diff.branch}@{diff.head.slice(0, 7)}）
              </span>
            )}
          </h2>
          <div className="diff-actions">
            <button type="button" className="btn-mini" onClick={() => void load()}>
              {t("刷新")}
            </button>
            {diff && diff.files.length > 0 && (
              <>
                <button type="button" className="btn-mini" aria-pressed={split} onClick={toggleSplit}>
                  {t("左右对照")}
                </button>
                <button type="button" className="btn-mini" aria-expanded={allOpen} onClick={toggleAll}>
                  {allOpen ? t("全部收起") : t("全部展开")}
                </button>
              </>
            )}
          </div>
        </div>
        {message && (
          <p className="diff-hint" role="status">
            {message}
          </p>
        )}
        {doubted && (
          <RepositoryNotice
            key={workspaceId}
            onDone={async () => {
              setMessage("");
              await load();
            }}
          />
        )}
        {diff && diff.files.length === 0 && (
          <p className="diff-empty">{changed === 0 ? t("工作区暂无未提交的源码改动。") : t("已跟踪的文件没有改动。")}</p>
        )}
        {diff && diff.submodules.length > 0 && (
          <p className="diff-hint">
            {t("子模块里面的改动不会显示，检查点也不记录：{names}", { names: joinText(diff.submodules, "、") })}
          </p>
        )}
        {diff?.files.map((file) => (
          <DiffFileItem
            key={file.path}
            file={file}
            busy={busy || estopEngaged}
            split={split}
            onOp={(op, f) => void runFileOp(op, f.path, f.version)}
            onAnnotate={annotate}
            onToggle={syncAllOpen}
          />
        ))}
        {diff && diff.untracked_files.length > 0 && (
          <details className="diff-item">
            <summary className="diff-summary">
              <span className="diff-path diff-path-label">{t("未跟踪的文件")}</span>
              <span className="badge warn">{diff.untracked_files.length}</span>
            </summary>
            <ul className="diff-content diff-plain-list">
              {diff.untracked_files.map((path) => (
                <li key={path}>
                  <code>{path}</code>
                  <button
                    type="button"
                    className="btn-mini"
                    disabled={busy || estopEngaged}
                    onClick={() => void runFileOp("stage", path, null)}
                  >
                    {t("暂存")}
                  </button>
                </li>
              ))}
            </ul>
          </details>
        )}
      </section>

      {annotations.length > 0 && (
        <section className="inspector-card" aria-label={t("行级批注")}>
          <div className="memory-item-head">
            <h2 className="section-heading section-heading-tight">
              {t("行级批注")}
            </h2>
            <button
              type="button"
              className="btn btn-primary"
              disabled={sending || estopEngaged || prompt === ""}
              onClick={() => void sendToEngineer()}
            >
              {sending ? t("处理中") : canEdit ? t("交给工程师修改") : t("请工程师给出改法")}
            </button>
          </div>
          <ul className="memory-list" role="list">
            {annotations.map((a) => (
              <li key={a.annotation_id} className="memory-item">
                <div className="memory-item-head">
                  <code>
                    {a.path}#L{a.anchor.state === "anchor_missing" ? a.original_line : a.anchor.line}
                  </code>
                  <span className={`badge ${a.status === "resolved" ? "ok" : "warn"}`}>
                    {t(STATUS_LABEL[a.status])}
                  </span>
                </div>
                <span>{a.note}</span>
                {a.anchor.state === "moved" && (
                  <span className="diff-hint">{t("原第 {line} 行，已随代码移动。", { line: a.original_line ?? "?" })}</span>
                )}
                {a.anchor.state === "anchor_missing" && (
                  <span className="diff-hint">
                    {a.status === "open"
                      ? t("原来的代码行已不存在或无法唯一确定，这条批注不会发送。原文：")
                      : t("这行代码之后又有改动。批注时的原文：")}
                    <code>{a.line_text}</code>
                  </span>
                )}
                <div className="diff-actions">
                  <button
                    type="button"
                    className="btn-mini"
                    onClick={() =>
                      void run(async () => {
                        await setStatus([a.annotation_id], a.status === "resolved" ? "open" : "resolved");
                        return "";
                      })
                    }
                  >
                    {a.status === "resolved" ? t("重新打开") : t("标为已解决")}
                  </button>
                  <button
                    type="button"
                    className="btn-mini"
                    onClick={() =>
                      void run(async () => {
                        await studioStore.api(
                          `/api/git/annotations/${encodeURIComponent(a.annotation_id)}`,
                          { method: "DELETE" }
                        );
                        return t("已删除批注");
                      })
                    }
                  >
                    {t("删除")}
                  </button>
                </div>
              </li>
            ))}
          </ul>
        </section>
      )}

      <section className="inspector-card" aria-label={t("检查点")}>
        <div className="memory-item-head">
          <h2 className="section-heading section-heading-tight">
            {t("检查点")}
          </h2>
          <button
            type="button"
            className="btn btn-primary"
            disabled={busy}
            onClick={() =>
              void run(async () => {
                const res = await studioStore.api<{ checkpoint: Checkpoint }>("/api/git/checkpoint", {
                  method: "POST",
                  body: "{}"
                });
                return t("已创建检查点 {checkpointId}", { checkpointId: res.checkpoint.checkpoint_id });
              })
            }
          >
            {t("创建检查点")}
          </button>
        </div>
        <p className="diff-hint">{t("每个仓库最多保留 50 个检查点，超过 14 天的会自动删除。")}</p>
        <p className="diff-hint">{t("被 Git 忽略的大文件夹（例如 node_modules）不检查，里面的改动不会列出，也撤不回。")}</p>
        <ul className="memory-list" role="list">
          {(diff?.checkpoints ?? []).map((cp) => (
            <li key={cp.checkpoint_id} className="memory-item">
              <div className="memory-item-head">
                <strong>{cp.checkpoint_id}</strong>
                <span className={`badge ${cp.consumed ? "warn" : "ok"}`}>
                  {cp.undo_state === "interrupted" ? t("回滚中断") : cp.consumed ? t("已使用") : t("可回滚")}
                </span>
                {cp.durable === false && <span className="badge warn">{t("重启后不可用")}</span>}
              </div>
              {!cp.consumed && cp.ignored && <IgnoredFiles {...cp.ignored} />}
              {cp.undo_state === "interrupted" && cp.interrupted && (
                <InterruptedUndo
                  checkpointId={cp.checkpoint_id}
                  info={cp.interrupted}
                  waiting={waiting}
                  disabled={busy || estopEngaged}
                />
              )}
              <SteadyButton
                type="button"
                className="btn"
                disabled={busy || cp.consumed || estopEngaged}
                onClick={() =>
                  void run(async () => {
                    const res = await studioStore.gatedPost<{
                      receipt: UndoReceipt;
                      ignored: IgnoredResult;
                      remaining_messages: number;
                    }>("/api/git/undo", { checkpoint_id: cp.checkpoint_id }, waiting);
                    const keptFiles = res.receipt.kept_files ?? [];
                    setUndoKept({ checkpointId: cp.checkpoint_id, files: keptFiles });
                    const changed = res.receipt.restored_files + (res.receipt.removed_files ?? 0);
                    const said = keptFiles.length > 0
                      ? t("已回滚：恢复 {restoredFiles} 个文件，保留 {kept} 个，对话保留 {remainingMessages} 条", { restoredFiles: changed, kept: keptFiles.length, remainingMessages: res.remaining_messages })
                      : t("已回滚：恢复 {restoredFiles} 个文件，对话保留 {remainingMessages} 条", { restoredFiles: changed, remainingMessages: res.remaining_messages });
                    return joinText([said, ...ignoredText(res.ignored)], "；");
                  })
                }
              >
                {t("回滚对话与文件")}
              </SteadyButton>
            </li>
          ))}
        </ul>
        {undoKept && (
          <UndoKeptList
            key={undoKept.checkpointId}
            checkpointId={undoKept.checkpointId}
            files={undoKept.files}
            waiting={waiting}
            disabled={estopEngaged}
          />
        )}
      </section>
    </>
  );
}
