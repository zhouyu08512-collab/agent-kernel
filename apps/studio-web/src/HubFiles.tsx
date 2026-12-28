import React, { useCallback, useEffect, useMemo, useState, useSyncExternalStore } from "react";
import { CustomSelect } from "./CustomSelect";
import type { HubPillar } from "./hub.ts";
import { HubHead, HubSection } from "./hubKit.tsx";
import { Icon } from "./icons";
import { MarkdownView } from "./MarkdownView";
import { fill } from "./panelText.tsx";
import { PREVIEWABLE, requestPreview } from "./previewRequest";
import { clearDraft, draftKey, draftPaths, draftsVersion, getDraft, putDraft, subscribeDrafts } from "./projectDrafts";
import type { RulesInfo } from "./projectOverview.ts";
import { joinText } from "./say.ts";
import { describeError, studioStore } from "./store";
import { useText } from "./usePrefs.ts";

type FilePillar = Extract<HubPillar, "rules" | "plans" | "design" | "docs">;

const DIR: Record<FilePillar, string> = {
  rules: ".studio/rules",
  plans: ".studio/plans",
  design: ".studio/design",
  docs: ".studio/docs"
};

const PILLS_FIT = 4;

interface FileItem {
  path: string;
  size: number;
  mtime_ms: number;
  editable: boolean;
  kind: "text" | "image";
}

interface Conflict {
  currentSha: string;
  current: string | null;
}

interface FilesProps {
  workspaceId: string;
  revision: number;
  estop: boolean;
  onChanged: () => void;
}

// RATIONALE: the preview port refuses hidden folders, so a file under .studio/ is only ever shown here.
function opensInPreview(path: string): boolean {
  return PREVIEWABLE.test(path) && !path.split("/").some((part) => part.startsWith("."));
}

function PreviewButton({ path }: { path: string }): React.ReactElement {
  const { t } = useText();
  return (
    <button type="button" className="btn hub-btn" onClick={() => requestPreview(path)}>
      <Icon name="external" size={13} />
      <span>{t("实时预览")}</span>
    </button>
  );
}

function useFiles(pillar: FilePillar, { workspaceId, revision, onChanged }: FilesProps) {
  const { t } = useText();
  const [items, setItems] = useState<FileItem[] | null>(null);
  const [selected, setSelected] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);

  const load = useCallback(async () => {
    try {
      const res = await studioStore.api<{ items: FileItem[] }>(`/api/project-center/pillar/${pillar}`);
      setItems(res.items ?? []);
      setError(null);
    } catch (err) {
      setError(describeError(err));
    }
  }, [pillar]);

  useEffect(() => {
    void load();
  }, [load, revision]);

  useSyncExternalStore(subscribeDrafts, draftsVersion);
  const drafts = new Set(draftPaths(workspaceId));
  const listed = useMemo(() => new Set(items?.map((i) => i.path)), [items]);
  const isOurs = (path: string) => path.startsWith(`${DIR[pillar]}/`);
  const unsavedNew = [...new Set([...drafts, ...(selected ? [selected] : [])])].filter((p) => isOurs(p) && items && !listed.has(p));

  const create = (typed: string): boolean => {
    const name = typed.trim().replace(/\.md$/i, "");
    if (!name || /[\\/]|^\./.test(name)) {
      setError(t("文件名不能为空，也不能包含 / 或以 . 开头。"));
      return false;
    }
    setError(null);
    setSelected(`${DIR[pillar]}/${name}.md`);
    return true;
  };

  const reload = () => {
    onChanged();
    void load();
  };
  return { items, selected, setSelected, error, drafts, listed, unsavedNew, create, reload };
}

function NewFile({ onCreate, onCancel }: { onCreate: (name: string) => boolean; onCancel: () => void }): React.ReactElement {
  const { t } = useText();
  const [name, setName] = useState("");
  return (
    <form
      className="pc-new hub-bar"
      onSubmit={(e) => {
        e.preventDefault();
        if (onCreate(name)) onCancel();
      }}
    >
      <input
        className="hub-input"
        aria-label={t("新文件名")}
        placeholder={t("新文件名")}
        value={name}
        autoFocus
        onChange={(e) => setName(e.target.value)}
        onKeyDown={(e) => {
          if (e.key === "Escape") {
            e.stopPropagation();
            onCancel();
          }
        }}
      />
      <button type="submit" className="btn btn-primary" aria-label={t("新建文件")}>
        {t("新建")}
      </button>
      <button type="button" className="btn" onClick={onCancel}>
        {t("取消")}
      </button>
    </form>
  );
}

function FileView({
  path,
  item,
  isNew,
  files,
  props,
  onClose
}: {
  path: string;
  item: FileItem | undefined;
  isNew: boolean;
  files: ReturnType<typeof useFiles>;
  props: FilesProps;
  onClose?: () => void;
}): React.ReactElement {
  if (item?.kind === "image") return <ImagePreview key={path} path={path} />;
  return (
    <TextEditor
      key={path}
      path={path}
      workspaceId={props.workspaceId}
      isNew={isNew}
      estop={props.estop}
      onSaved={files.reload}
      onClose={onClose}
    />
  );
}

function FileRow({
  path,
  open,
  unsaved,
  readOnly,
  onOpen
}: {
  path: string;
  open: boolean;
  unsaved: boolean;
  readOnly: boolean;
  onOpen: () => void;
}): React.ReactElement {
  const { t } = useText();
  return (
    <li className="hub-row">
      <button type="button" className="pc-file" aria-current={open} onClick={onOpen}>
        <Icon name="file" size={14} />
        <span className="pc-file-name">{path}</span>
        {readOnly && <span className="pc-tag">{t("只读")}</span>}
        {unsaved && <span className="pc-tag pc-tag-unsaved">{t("未保存")}</span>}
      </button>
      {opensInPreview(path) && <PreviewButton path={path} />}
    </li>
  );
}

export function RulesPage(props: FilesProps & { rules: RulesInfo | null }): React.ReactElement {
  const { t } = useText();
  const files = useFiles("rules", props);
  const [adding, setAdding] = useState(false);
  const { items, selected, setSelected, drafts, unsavedNew } = files;
  const own = items?.filter((i) => i.editable) ?? [];
  const charter = items?.filter((i) => !i.editable) ?? [];
  const row = (path: string, readOnly: boolean) => (
    <FileRow
      key={path}
      path={path}
      open={selected === path}
      unsaved={drafts.has(path)}
      readOnly={readOnly}
      onOpen={() => setSelected(selected === path ? null : path)}
    />
  );
  const view = (group: readonly string[]) =>
    selected &&
    group.includes(selected) && (
      <FileView
        path={selected}
        item={items?.find((i) => i.path === selected)}
        isNew={unsavedNew.includes(selected)}
        files={files}
        props={props}
        onClose={() => setSelected(null)}
      />
    );
  const ownPaths = [...unsavedNew, ...own.map((i) => i.path)];
  return (
    <>
      <HubHead name={t("规则")} note={t("打开工作区后自动生效，所有模型和跨账号接管都会带入")}>
        <button type="button" className="btn btn-primary" disabled={props.estop} onClick={() => setAdding(!adding)}>
          <Icon name="plus" size={14} />
          <span>{t("新增规则")}</span>
        </button>
      </HubHead>
      {adding && <NewFile onCreate={files.create} onCancel={() => setAdding(false)} />}
      {files.error && <p role="alert" className="pc-error">{files.error}</p>}
      {items && ownPaths.length === 0 ? (
        <p className="hub-empty">{t("暂无项目规则，点右上角“新增规则”添加约定或禁止事项。")}</p>
      ) : (
        <div>
          {props.rules && own.length > 0 && <RulesTrust rules={props.rules} estop={props.estop} onChanged={files.reload} />}
          <ul role="list" className="hub-list">{ownPaths.map((path) => row(path, false))}</ul>
        </div>
      )}
      {view(ownPaths)}
      <HubSection
        title={t("项目规则与 Agent 宪章 ({count})", { count: charter.length })}
        note={t("仓库根目录的 AGENTS.md、CLAUDE.md、GEMINI.md，在这里只读")}
      >
        {charter.length === 0 ? (
          <p className="hub-empty">{t("当前仓库没有找到这些文件。")}</p>
        ) : (
          <ul role="list" className="hub-list">{charter.map((i) => row(i.path, true))}</ul>
        )}
        {view(charter.map((i) => i.path))}
      </HubSection>
      <p className="hub-note">{t("记忆中的项目规则和否决项在“记忆”分类里管理。")}</p>
    </>
  );
}

export function DocsPage(props: FilesProps & { pillar: Exclude<FilePillar, "rules">; name: string; onBack: () => void }): React.ReactElement {
  const { t } = useText();
  const { pillar } = props;
  const files = useFiles(pillar, props);
  const [adding, setAdding] = useState(false);
  const [showAll, setShowAll] = useState(false);
  const { items, setSelected, drafts, unsavedNew } = files;
  const paths = [...unsavedNew, ...(items?.map((i) => i.path) ?? [])];
  const current = files.selected ?? paths[0] ?? null;
  const base = (path: string) => path.slice(path.lastIndexOf("/") + 1);
  const count = items?.length ?? 0;
  const pick = (path: string) => {
    setSelected(path);
    setShowAll(false);
  };
  return (
    <>
      <HubHead
        name={props.name}
        note={pillar === "docs" ? t(".studio/docs/ 和 docs/ 里的文档，共 {count} 份", { count }) : t("{dir}/ 里的文档，共 {count} 份", { dir: DIR[pillar], count })}
      >
        {pillar !== "design" && (
          <button type="button" className="btn" disabled={props.estop} onClick={() => setAdding(!adding)}>
            <Icon name="plus" size={14} />
            <span>{t("新建文档")}</span>
          </button>
        )}
        <button type="button" className="btn" onClick={props.onBack}>
          {t("返回对话")}
        </button>
      </HubHead>
      {adding && <NewFile onCreate={files.create} onCancel={() => setAdding(false)} />}
      {files.error && <p role="alert" className="pc-error">{files.error}</p>}
      {items && paths.length === 0 && <p className="hub-empty">{t("{dir}/ 下还没有内容。", { dir: DIR[pillar] })}</p>}
      {paths.length > PILLS_FIT && (
        <div className="pc-picker">
          <div className="hub-bar">
            <CustomSelect
              id="pc-doc"
              ariaLabel={t("选择文档")}
              value={current ?? ""}
              onChange={pick}
              menuWidth={340}
              options={paths.map((path) => ({
                value: path,
                label: base(path),
                hint: drafts.has(path) ? t("{path}，未保存", { path }) : path
              }))}
            />
            <button type="button" className="btn" aria-expanded={showAll} onClick={() => setShowAll(!showAll)}>
              <span>{t("全部文档 ({count})", { count: paths.length })}</span>
              <Icon name={showAll ? "chevronDown" : "chevronRight"} size={13} />
            </button>
          </div>
          {showAll && (
            <ul role="list" className="hub-list pc-all">
              {paths.map((path) => (
                <FileRow
                  key={path}
                  path={path}
                  open={path === current}
                  unsaved={drafts.has(path)}
                  readOnly={items?.find((i) => i.path === path)?.editable === false}
                  onOpen={() => pick(path)}
                />
              ))}
            </ul>
          )}
        </div>
      )}
      {paths.length > 0 && paths.length <= PILLS_FIT && (
        <ul role="list" className="pc-pills">
          {paths.map((path) => (
            <li key={path}>
              <button type="button" className="pc-file" title={path} aria-current={path === current} onClick={() => pick(path)}>
                <span className="pc-file-name">{base(path)}</span>
                {drafts.has(path) && <span className="pc-tag">{t("未保存")}</span>}
              </button>
            </li>
          ))}
        </ul>
      )}
      {current && (
        <FileView
          path={current}
          item={items?.find((i) => i.path === current)}
          isNew={unsavedNew.includes(current)}
          files={files}
          props={props}
        />
      )}
    </>
  );
}

function RulesTrust({ rules, estop, onChanged }: { rules: RulesInfo; estop: boolean; onChanged: () => void }): React.ReactElement {
  const { t } = useText();
  const [error, setError] = useState<string | null>(null);
  const setTrust = async (trusted: boolean) => {
    setError(null);
    try {
      await studioStore.api("/api/project-center/rules/trust", {
        method: "POST",
        body: JSON.stringify({ trusted, sha256: rules.sha256 }),
      });
      onChanged();
    } catch (err) {
      setError(describeError(err));
    }
  };
  let status: string;
  if (!rules.repo_trusted) status = t("本项目记忆信任不是“可读写”，规则文件不会注入对话。");
  else if (rules.injected) status = t("正在注入对话：{rules} 条，{chars} 字。", { rules: rules.line_count, chars: rules.total_chars });
  else if (rules.rules_trusted) status = t("已自动启用，目前没有可注入的规则。");
  else status = t("当前已暂停规则注入。");
  return (
    <div className="pc-rules-trust">
      <div className="hub-row">
        <p className="hub-row-text">{status}</p>
        {rules.rules_trusted ? (
          <button type="button" className="btn hub-btn" onClick={() => void setTrust(false)}>
            {t("停止注入")}
          </button>
        ) : (
          <button type="button" className="btn btn-primary hub-btn" disabled={estop || !rules.repo_trusted} onClick={() => void setTrust(true)}>
            <Icon name="check" size={14} />
            <span>{t("恢复注入")}</span>
          </button>
        )}
      </div>
      {rules.truncated && (
        <p className="pc-warn">
          {t("规则总长超过 {limit} 字上限，超出部分没有注入。请精简规则。", { limit: rules.char_limit })}
          {rules.over_limit.length > 0 && t("完全没有注入的文件：{files}", { files: joinText(rules.over_limit, "、") })}
        </p>
      )}
      {rules.skipped.length > 0 && (
        <div className="pc-warn">
          {t("以下规则文件没有注入：")}
          <ul role="list" className="pc-queue">
            {rules.skipped.map((f) => (
              <li key={f.path}>
                {fill(t("{name}：{text}"), {
                  name: <code>{f.path}</code>,
                  text: f.reason === "file_too_large" ? t("超过 512KB") : f.reason === "not_utf8_text" ? t("不是 UTF-8 文本") : f.reason
                })}
              </li>
            ))}
          </ul>
        </div>
      )}
      {error && (
        <p role="alert" className="pc-error">
          {error}
        </p>
      )}
    </div>
  );
}

function ImagePreview({ path }: { path: string }): React.ReactElement {
  const { t } = useText();
  const [url, setUrl] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  useEffect(() => {
    let revoked = false;
    let made: string | null = null;
    studioStore
      .fetchBlob(`/api/project-center/raw?path=${encodeURIComponent(path)}`)
      .then((b) => {
        if (revoked) return;
        made = URL.createObjectURL(b);
        setUrl(made);
      })
      .catch((err) => setError(describeError(err)));
    return () => {
      revoked = true;
      if (made) URL.revokeObjectURL(made);
    };
  }, [path]);
  return (
    <div className="pc-image">
      <p className="pc-hint">{t("{path}（只读预览）", { path })}</p>
      {error && <p role="alert" className="pc-error">{error}</p>}
      {url && <img src={url} alt={path} />}
    </div>
  );
}

function TextEditor({
  path,
  workspaceId,
  isNew,
  estop,
  onSaved,
  onClose,
}: {
  path: string;
  workspaceId: string;
  isNew: boolean;
  estop: boolean;
  onSaved: () => void;
  onClose?: () => void;
}): React.ReactElement {
  const { t } = useText();
  const key = draftKey(workspaceId, path);
  const saved = getDraft(key);
  const [base, setBase] = useState<string>("");
  const [loaded, setLoaded] = useState<string>("");
  const [draft, setDraftText] = useState<string>(saved?.draft ?? "");
  const [editable, setEditable] = useState(isNew);
  const [mode, setMode] = useState<"edit" | "preview">(isNew || saved ? "edit" : "preview");
  const [conflict, setConflictState] = useState<Conflict | null>(saved?.conflict ?? null);
  const [status, setStatus] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [staleNotice, setStaleNotice] = useState(false);
  const revision = useSyncExternalStore(studioStore.subscribe, () => studioStore.getSnapshot().projectCenterRevision);

  const remember = (text: string, b: string, c: Conflict | null, diskText: string) => {
    if (text !== diskText || c) putDraft(key, { draft: text, base: b, conflict: c });
    else clearDraft(key);
  };
  const setDraft = (text: string) => {
    setDraftText(text);
    remember(text, base, conflict, loaded);
  };
  const setConflict = (c: Conflict | null) => {
    setConflictState(c);
    remember(draft, base, c, loaded);
  };

  const load = useCallback(async (discard = false) => {
    if (isNew) {
      if (saved) setBase(saved.base);
      return;
    }
    try {
      const res = await studioStore.api<{ content: string; sha256: string; editable: boolean }>(
        `/api/project-center/file?path=${encodeURIComponent(path)}`
      );
      const kept = discard ? null : getDraft(key);
      setLoaded(res.content);
      setEditable(res.editable);
      if (kept && res.editable) {
        setBase(kept.base);
        setDraftText(kept.draft);
        setConflictState(kept.conflict);
      } else {
        if (discard) clearDraft(key);
        setBase(res.sha256);
        setDraftText(res.content);
        setConflictState(null);
      }
      if (!res.editable) setMode("preview");
      setError(null);
    } catch (err) {
      setError(describeError(err));
    }
  }, [path, isNew, key]);

  useEffect(() => {
    void load();
  }, [load]);

  useEffect(() => {
    const snap = studioStore.getSnapshot();
    if (revision > 0 && snap.projectCenterLastPath === path && snap.projectCenterLastSha !== base && !busy) setStaleNotice(true);
  }, [revision, path, busy, base]);

  const dirty = draft !== loaded;

  const save = async (overwriteSha?: string) => {
    setBusy(true);
    setError(null);
    setStatus(null);
    const res = await studioStore.apiResult<{ sha256: string; recovery_path: string | null; current: string | null; current_sha256: string; error?: string }>(
      "/api/project-center/file",
      { method: "POST", body: JSON.stringify({ path, content: draft, base_sha256: base, overwrite_sha256: overwriteSha }) }
    );
    setBusy(false);
    if (res.ok) {
      clearDraft(key);
      setBase(res.body.sha256);
      setLoaded(draft);
      setConflictState(null);
      setStaleNotice(false);
      setStatus(res.body.recovery_path ? t("已保存。被覆盖的版本备份在 {path}", { path: res.body.recovery_path }) : t("已保存。"));
      onSaved();
    } else if (res.body.error === "concurrent_edit_detected") {
      const c = { currentSha: res.body.current_sha256, current: res.body.current };
      setConflictState(c);
      putDraft(key, { draft, base, conflict: c });
    } else {
      setError(describeError(new Error(res.body.error ?? `HTTP ${res.status}`)));
    }
  };

  return (
    <div className="pc-editor">
      <div className="pc-editor-bar">
        <code className="pc-path">{path}</code>
        {dirty && <span className="pc-tag pc-tag-unsaved">{t("未保存")}</span>}
        {editable && (
          <button type="button" className="btn hub-btn" onClick={() => setMode(mode === "edit" ? "preview" : "edit")}>
            <Icon name={mode === "edit" ? "file" : "edit"} size={13} />
            <span>{mode === "edit" ? t("预览") : t("编辑")}</span>
          </button>
        )}
        {opensInPreview(path) && !isNew && <PreviewButton path={path} />}
        {editable && (dirty || isNew || mode === "edit") && (
          <button type="button" className="btn btn-primary hub-btn" disabled={busy || estop || (!dirty && !isNew) || conflict !== null} onClick={() => void save()}>
            {t("保存")}
          </button>
        )}
        {onClose && (
          <button type="button" className="btn hub-btn" onClick={onClose}>
            {t("收起")}
          </button>
        )}
      </div>
      {!editable && <p className="pc-hint">{t("这个文件在项目中心里只读。")}</p>}
      {estop && editable && <p className="pc-warn">{t("当前无法保存。")}</p>}
      {staleNotice && !conflict && (
        <p className="pc-warn">
          {dirty ? t("这个文件已在别处更新。保存时会提示冲突，你的草稿不会丢。") : t("这个文件已在别处更新。")}
          {!dirty && (
            <button type="button" className="btn pc-inline-btn" onClick={() => { setStaleNotice(false); void load(true); }}>
              {t("载入新版本")}
            </button>
          )}
        </p>
      )}
      {conflict && (
        <div className="pc-conflict" role="alert">
          <p>{t("保存时发现这个文件已被别人改过。你的草稿还在下面，没有写入磁盘。")}</p>
          <div className="pc-conflict-cols">
            <div>
              <h3 className="pc-h3">{t("磁盘上的版本")}</h3>
              <pre className="pc-pre">{conflict.current ?? t("（文件已被删除）")}</pre>
            </div>
            <div>
              <h3 className="pc-h3">{t("你的草稿")}</h3>
              <pre className="pc-pre">{draft}</pre>
            </div>
          </div>
          <div className="pc-actions">
            <button type="button" className="btn btn-primary" disabled={busy || estop} onClick={() => void save(conflict.currentSha)}>
              {t("用我的草稿覆盖（先备份磁盘版本）")}
            </button>
            <button type="button" className="btn" onClick={() => { setConflict(null); void load(true); }}>
              {t("放弃草稿，载入磁盘版本")}
            </button>
          </div>
        </div>
      )}
      {mode === "edit" && editable ? (
        <textarea className="pc-textarea" aria-label={t("编辑 {path}", { path })} value={draft} onChange={(e) => setDraft(e.target.value)} spellCheck={false} />
      ) : (
        <div className="pc-preview">
          <MarkdownView text={draft} settled />
        </div>
      )}
      {status && <p className="pc-hint" role="status">{status}</p>}
      {error && <p role="alert" className="pc-error">{error}</p>}
    </div>
  );
}
