import React, { useEffect, useId, useRef, useState, useSyncExternalStore } from "react";
import { isLocalLoopbackHost } from "./accountHelpers.ts";
import type { Message } from "./i18n.ts";
import { CustomSelect } from "./CustomSelect";
import { Icon, IconButton } from "./icons";
import { MarkdownView } from "./MarkdownView";
import { PREVIEWABLE, previewSnapshot, subscribePreview, takePreview } from "./previewRequest";
import { describeError, studioStore } from "./store";
import { useText } from "./usePrefs.ts";

interface PreviewTarget {
  origin: string;
  base: string;
}

interface DevUrlReply {
  url?: string | null;
  preview_url?: string | null;
  error?: string;
}

interface SourceView {
  text: string;
  size: number;
  truncated: boolean;
}

export interface ConsoleLine {
  id: number;
  level: string;
  text: string;
}

interface BridgeMessage {
  source?: string;
  type?: string;
  level?: string;
  text?: string;
  selector?: string;
}

const VIEWPORTS: ReadonlyArray<{ value: string; label: Message }> = [
  { value: "fit", label: "适应宽度" },
  { value: "1280", label: "桌面 1280" },
  { value: "820", label: "平板 820" },
  { value: "390", label: "手机 390" }
];
const KEPT_LINES = 200;
const INDEX: ReadonlyArray<{ label: Message; files: RegExp; queries: readonly string[] }> = [
  { label: "网页", files: /\.html?$/i, queries: [".html"] },
  { label: "文档 (Markdown)", files: /\.(md|markdown)$/i, queries: [".md"] },
  { label: "图片", files: /\.(svg|png|jpe?g|gif|webp|avif)$/i, queries: [".png", ".svg", ".jpg"] }
];
const IMAGE = /\.(svg|png|jpe?g|gif|webp|avif)$/i;
const MARKDOWN = /\.(md|markdown)$/i;
const WEB_PAGE = /(\.html?|\/)$/i;
// RATIONALE: the preview port answers "not found" for any path with a hidden folder, so those files (.studio/ too) are opened in the project pages instead of being offered here.
const HIDDEN = /(^|\/)\./;
const HAS_SOURCE = /(\.html?|\.svg|\.md|\.markdown|\/)$/i;

function encodePath(path: string): string {
  return path.split("/").map(encodeURIComponent).join("/");
}

function normalizeLocalDevUrl(raw: string): string | null {
  const trimmed = raw.trim();
  if (!trimmed) return null;
  const candidate = /^https?:\/\//i.test(trimmed) ? trimmed : `http://${trimmed}`;
  try {
    const parsed = new URL(candidate);
    if (!/^https?:$/.test(parsed.protocol) || parsed.username || parsed.password) return null;
    const host = parsed.hostname.replace(/^\[|\]$/g, "").toLowerCase();
    if (!isLocalLoopbackHost(host)) return null;
    return parsed.toString();
  } catch {
    return null;
  }
}

interface IndexGroup {
  label: Message;
  files: string[];
  more: boolean;
}

function FileIndex({ active, revision, onOpen }: { active: boolean; revision: number; onOpen: (path: string) => void }): React.ReactElement {
  const { t } = useText();
  const [groups, setGroups] = useState<IndexGroup[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  useEffect(() => {
    if (!active) return;
    let current = true;
    const find = (query: string) =>
      studioStore.api<{ files: { path: string }[]; truncated?: boolean }>(`/api/workspace/files?limit=50&q=${encodeURIComponent(query)}`);
    Promise.all(
      INDEX.map(async ({ label, files, queries }) => {
        const found = await Promise.all(queries.map(find));
        const paths = new Set(found.flatMap((r) => r.files.map((f) => f.path)).filter((path) => files.test(path) && !HIDDEN.test(path)));
        return { label, files: [...paths].sort(), more: found.some((r) => r.truncated) };
      })
    )
      .then((next) => {
        if (!current) return;
        setGroups(next.filter((group) => group.files.length > 0));
        setError(null);
      })
      .catch((err: unknown) => current && setError(describeError(err)));
    return () => {
      current = false;
    };
  }, [active, revision]);
  if (error) return <p className="note note-danger">{error}</p>;
  if (!groups) return <p className="note">{t("正在读取")}</p>;
  return (
    <>
      {groups.length === 0 && <p className="note">{t("项目里还没有网页、Markdown 或图片。")}</p>}
      {groups.map((group) => (
        <section key={group.label} className="preview-index">
          <h3>
            {t(group.label)} <span>({group.files.length})</span>
          </h3>
          <ul role="list">
            {group.files.map((file) => (
              <li key={file}>
                <button type="button" title={file} onClick={() => onOpen(file)}>
                  <Icon name={IMAGE.test(file) ? "image" : "fileText"} size={14} />
                  <span>{file}</span>
                </button>
              </li>
            ))}
          </ul>
          {group.more && <p className="note">{t("只列出一部分，其余请在上面输入文件名。")}</p>}
        </section>
      ))}
      <p className="note">{t("文件改动后预览会自动更新。预览里的网页不能联网，也读不到本应用的数据。")}</p>
    </>
  );
}

export function PreviewPanel({
  active,
  workspaceId,
  revision,
  onAnnotate,
  onConsole
}: {
  active: boolean;
  workspaceId: string;
  revision: number;
  onAnnotate: (text: string) => void;
  onConsole: (lines: ConsoleLine[]) => void;
}): React.ReactElement {
  const { t } = useText();
  const listId = useId();
  const frameRef = useRef<HTMLIFrameElement>(null);
  const boxRef = useRef<HTMLDivElement>(null);
  const nextLine = useRef(0);
  const [previewMode, setPreviewMode] = useState<"files" | "dev">("files");
  const [target, setTarget] = useState<PreviewTarget | null>(null);
  const [draftPath, setDraftPath] = useState("");
  const [files, setFiles] = useState<string[]>([]);
  const [path, setPath] = useState("");
  const [view, setView] = useState<"page" | "source">("page");
  const [viewport, setViewport] = useState("fit");
  const [reload, setReload] = useState(0);
  const [source, setSource] = useState<SourceView | null>(null);
  const [lines, setLines] = useState<ConsoleLine[]>([]);
  const [picking, setPicking] = useState(false);
  const [problem, setProblem] = useState<string | null>(null);
  const [width, setWidth] = useState(0);
  const [natural, setNatural] = useState(false);

  const [devDraft, setDevDraft] = useState("http://localhost:5173");
  const [devUrl, setDevUrl] = useState("");
  const [devFrameUrl, setDevFrameUrl] = useState("");
  const [devBusy, setDevBusy] = useState(false);
  const [devProblem, setDevProblem] = useState<string | null>(null);
  const [devReload, setDevReload] = useState(0);

  useEffect(() => {
    if (!active) return;
    let current = true;
    studioStore
      .api<PreviewTarget>("/api/preview/target")
      .then((res) => current && setTarget(res))
      .catch((err: unknown) => current && setProblem(t("预览没有启动：{reason}", { reason: describeError(err) })));
    return () => {
      current = false;
    };
  }, [active, workspaceId]);

  useEffect(() => {
    if (!active || previewMode !== "dev") return;
    let current = true;
    void studioStore.apiResult<DevUrlReply>("/api/preview/dev-url").then((res) => {
      if (!current || !res.ok) return;
      const saved = (res.body.url ?? "").trim();
      const frame = (res.body.preview_url ?? saved).trim();
      if (saved) {
        setDevDraft(saved);
        setDevUrl(saved);
        setDevFrameUrl(frame);
      }
    });
    return () => {
      current = false;
    };
  }, [active, workspaceId, previewMode]);

  useEffect(() => {
    if (!active || previewMode !== "files") return;
    let current = true;
    const timer = setTimeout(() => {
      studioStore
        .api<{ files: { path: string }[] }>(`/api/workspace/files?limit=20&q=${encodeURIComponent(draftPath || ".html")}`)
        .then((r) => current && setFiles(r.files.map((f) => f.path).filter((p) => !HIDDEN.test(p))))
        .catch(() => undefined);
    }, 150);
    return () => {
      current = false;
      clearTimeout(timer);
    };
  }, [active, workspaceId, draftPath, previewMode]);

  useEffect(() => {
    if (previewMode !== "files" || !path || (view !== "source" && !MARKDOWN.test(path))) return;
    let current = true;
    studioStore
      .api<SourceView>(`/api/workspace/source?path=${encodeURIComponent(path)}`)
      .then((s) => current && setSource(s))
      .catch((err: unknown) => current && setProblem(describeError(err)));
    return () => {
      current = false;
    };
  }, [previewMode, path, view, reload]);

  useEffect(() => {
    if (!target) return;
    const onMessage = (e: MessageEvent<BridgeMessage>) => {
      if (e.origin !== target.origin || e.source !== frameRef.current?.contentWindow) return;
      if (e.data?.source !== "studio-preview") return;
      if (e.data.type === "console") {
        const line = { id: nextLine.current++, level: String(e.data.level), text: String(e.data.text).slice(0, 2000) };
        setLines((all) => [...all, line].slice(-KEPT_LINES));
      } else if (e.data.type === "picked") {
        setPicking(false);
        const roi = JSON.stringify({ file: path, selector: String(e.data.selector), text: String(e.data.text) });
        onAnnotate(t("修改 {path} 里标出的位置：\n<!-- ak-roi: {roi} -->\n要改成：", { path, roi: roi.replaceAll("--", "\\u002d\\u002d") }));
      }
    };
    window.addEventListener("message", onMessage);
    return () => window.removeEventListener("message", onMessage);
  }, [target, path, onAnnotate]);

  useEffect(() => {
    const onBlocked = (e: SecurityPolicyViolationEvent) => {
      if (e.effectiveDirective !== "frame-src") return;
      setPicking(false);
      if (previewMode === "dev") {
        setDevProblem(t("浏览器拦截了该本地服务地址，请确认地址为本机端口并重试。"));
      } else {
        setProblem(t("网页想跳到外部地址，已拦住。点“刷新”重新打开。"));
      }
    };
    document.addEventListener("securitypolicyviolation", onBlocked);
    return () => document.removeEventListener("securitypolicyviolation", onBlocked);
  }, [previewMode]);

  useEffect(() => {
    if (!boxRef.current) return;
    const observer = new ResizeObserver(([entry]) => setWidth(entry.contentRect.width));
    observer.observe(boxRef.current);
    return () => observer.disconnect();
  }, [path, view, previewMode, devFrameUrl]);

  useEffect(() => {
    onConsole(lines);
  }, [lines, onConsole]);

  const shownRevision = useRef(revision);
  useEffect(() => {
    if (!active || shownRevision.current === revision) return;
    shownRevision.current = revision;
    if (previewMode !== "files" || !path) return;
    setProblem(null);
    setLines([]);
    setPicking(false);
    setReload((n) => n + 1);
  }, [active, revision, path, previewMode]);

  const open = (next: string) => {
    const clean = next.trim().replace(/^\.?\/+/, "");
    if (!clean) return;
    setPreviewMode("files");
    setProblem(null);
    setLines([]);
    setPicking(false);
    setSource(null);
    setPath(clean);
    setView(PREVIEWABLE.test(clean) || clean.endsWith("/") ? "page" : "source");
    setReload((n) => n + 1);
  };

  const request = useSyncExternalStore(subscribePreview, previewSnapshot);
  useEffect(() => {
    const next = takePreview();
    if (!next) return;
    setDraftPath(next);
    open(next);
  }, [request]);

  const connectDevServer = async (raw: string) => {
    const clean = normalizeLocalDevUrl(raw);
    if (!clean) {
      setDevProblem(t("只允许预览本机地址（如 http://localhost:5173 或 http://127.0.0.1:3000）。"));
      return;
    }
    setDevBusy(true);
    setDevProblem(null);
    try {
      const res = await studioStore.apiResult<DevUrlReply>("/api/preview/dev-url", {
        method: "POST",
        body: JSON.stringify({ url: clean })
      });
      if (res.ok) {
        const nextUrl = (res.body.url ?? clean).trim() || clean;
        const nextFrame = (res.body.preview_url ?? nextUrl).trim() || clean;
        setDevDraft(nextUrl);
        setDevUrl(nextUrl);
        setDevFrameUrl(nextFrame);
        setDevReload((n) => n + 1);
      } else if (res.status === 404) {
        // Pre-Stage-2 fallback: render local loopback URL directly.
        setDevDraft(clean);
        setDevUrl(clean);
        setDevFrameUrl(clean);
        setDevReload((n) => n + 1);
      } else {
        setDevProblem(describeError(new Error(res.body.error ?? `HTTP ${res.status}`)));
      }
    } catch (err) {
      setDevProblem(describeError(err));
    } finally {
      setDevBusy(false);
    }
  };

  const clearDevServer = async () => {
    setDevProblem(null);
    setDevUrl("");
    setDevFrameUrl("");
    await studioStore
      .apiResult("/api/preview/dev-url", {
        method: "POST",
        body: JSON.stringify({ url: "" })
      })
      .catch(() => undefined);
  };

  const togglePicking = () => {
    if (!target) return;
    frameRef.current?.contentWindow?.postMessage({ type: "studio-pick", on: !picking }, target.origin);
    setPicking(!picking);
  };

  const isPage = WEB_PAGE.test(path);
  const showsSource = HAS_SOURCE.test(path) || !PREVIEWABLE.test(path);
  const url = target ? `${target.base}${encodePath(path)}` : "";
  const activeStageIsPage = previewMode === "dev" ? Boolean(devFrameUrl) : isPage;
  const wanted = viewport === "fit" || !activeStageIsPage ? 0 : Number(viewport);
  const scale = wanted > width && width > 0 ? width / wanted : 1;

  const leave = () => {
    setPath("");
    setDraftPath("");
    setSource(null);
    setLines([]);
    setPicking(false);
    setProblem(null);
  };

  return (
    <div className="preview-panel">
      <div className="preview-mode-bar" role="group" aria-label={t("预览来源")}>
        <button
          type="button"
          className="btn-mini"
          aria-pressed={previewMode === "files"}
          onClick={() => setPreviewMode("files")}
        >
          <Icon name="fileText" size={13} />
          <span>{t("静态文件")}</span>
        </button>
        <button
          type="button"
          className="btn-mini"
          aria-pressed={previewMode === "dev"}
          onClick={() => setPreviewMode("dev")}
        >
          <Icon name="globe" size={13} />
          <span>{t("本地开发服务")}</span>
        </button>
      </div>

      {previewMode === "files" ? (
        <>
          <form
            className="preview-bar"
            onSubmit={(e) => {
              e.preventDefault();
              open(draftPath);
            }}
          >
            {path && <IconButton icon="arrowLeft" label={t("返回文件清单")} onClick={leave} />}
            <label htmlFor="preview-path" className="visually-hidden">
              {t("要预览的文件")}
            </label>
            <input
              id="preview-path"
              className="hub-input"
              type="text"
              list={listId}
              placeholder={t("输入文件名，例如 dist/index.html")}
              autoCorrect="off"
              autoCapitalize="none"
              spellCheck={false}
              value={draftPath}
              onChange={(e) => setDraftPath(e.target.value)}
            />
            <datalist id={listId}>
              {files.map((f) => (
                <option key={f} value={f} />
              ))}
            </datalist>
            <button type="submit" className="btn hub-btn" disabled={!draftPath.trim() || !target}>
              {t("打开")}
            </button>
          </form>
          {path && target && (
            <div className="preview-toolbar">
              {showsSource && PREVIEWABLE.test(path) && (
                <>
                  <button type="button" className="btn-mini" aria-pressed={view === "page"} onClick={() => setView("page")}>
                    {t("预览")}
                  </button>
                  <button type="button" className="btn-mini" aria-pressed={view === "source"} onClick={() => setView("source")}>
                    {t("源码")}
                  </button>
                </>
              )}
              {view === "page" && IMAGE.test(path) && (
                <button type="button" className="btn-mini" aria-pressed={natural} onClick={() => setNatural(!natural)}>
                  {t("原始大小")}
                </button>
              )}
              {view === "page" && isPage && (
                <>
                  <button type="button" className="btn-mini" aria-pressed={picking} onClick={togglePicking}>
                    <Icon name="edit" size={13} />
                    {t("点选批注")}
                  </button>
                  <CustomSelect
                    id="preview-viewport"
                    ariaLabel={t("预览宽度")}
                    value={viewport}
                    onChange={setViewport}
                    options={VIEWPORTS.map((v) => ({ value: v.value, label: t(v.label) }))}
                  />
                </>
              )}
              <button type="button" className="btn-mini" aria-label={t("刷新")} title={t("刷新")} onClick={() => open(path)}>
                <Icon name="refresh" size={13} />
              </button>
            </div>
          )}
          <div className="preview-card">
            {problem && (
              <p className="note note-danger" role="status">
                {problem}
              </p>
            )}
            {!path && <FileIndex active={active} revision={revision} onOpen={(file) => { setDraftPath(file); open(file); }} />}
            {path && target && (
              <>
                {picking && view === "page" && (
                  <p className="note" role="status">
                    {t("在下面点一下要改的位置，它会写进输入框。")}
                  </p>
                )}
                {view === "page" && MARKDOWN.test(path) ? (
                  <div className="preview-markdown">{source ? <MarkdownView text={source.text} settled /> : t("正在读取")}</div>
                ) : view === "page" ? (
                  <div ref={boxRef} className="preview-stage" data-natural={natural && IMAGE.test(path)}>
                    {IMAGE.test(path) ? (
                      <img key={reload} src={`${url}?v=${reload}`} alt={t("预览 {path}", { path })} onError={() => setProblem(t("图片打不开，请检查路径。"))} />
                    ) : (
                      <iframe
                        key={reload}
                        ref={frameRef}
                        title={t("预览 {path}", { path })}
                        src={url}
                        {...(/\.pdf$/i.test(path) ? {} : { sandbox: "allow-scripts allow-same-origin allow-forms allow-modals allow-downloads allow-popups" })}
                        referrerPolicy="no-referrer"
                        style={wanted ? { width: wanted, height: `${100 / scale}%`, scale: String(scale) } : undefined}
                      />
                    )}
                  </div>
                ) : (
                  <pre className="json-pre preview-source">{source ? source.text : t("正在读取")}</pre>
                )}
                {(view === "source" || MARKDOWN.test(path)) && source?.truncated && <p className="note">{t("文件较大，只显示前 1 MB。")}</p>}
              </>
            )}
          </div>
        </>
      ) : (
        <>
          <form
            className="preview-bar"
            onSubmit={(e) => {
              e.preventDefault();
              void connectDevServer(devDraft);
            }}
          >
            <label htmlFor="preview-dev-url" className="visually-hidden">
              {t("本地开发服务地址")}
            </label>
            <input
              id="preview-dev-url"
              className="hub-input"
              type="url"
              inputMode="url"
              placeholder="http://localhost:5173"
              autoCorrect="off"
              autoCapitalize="none"
              spellCheck={false}
              value={devDraft}
              onChange={(e) => setDevDraft(e.target.value)}
            />
            <button type="submit" className="btn hub-btn" disabled={devBusy || !devDraft.trim()}>
              {devBusy ? t("连接中") : t("连接")}
            </button>
          </form>
          {devFrameUrl && (
            <div className="preview-toolbar">
              <span className="note preview-dev-label" title={devUrl}>
                {devUrl}
              </span>
              <CustomSelect
                id="preview-dev-viewport"
                ariaLabel={t("预览宽度")}
                value={viewport}
                onChange={setViewport}
                options={VIEWPORTS.map((v) => ({ value: v.value, label: t(v.label) }))}
              />
              <button
                type="button"
                className="btn-mini"
                aria-label={t("刷新")}
                title={t("刷新")}
                onClick={() => setDevReload((n) => n + 1)}
              >
                <Icon name="refresh" size={13} />
              </button>
              <button type="button" className="btn-mini" onClick={() => void clearDevServer()}>
                {t("断开")}
              </button>
            </div>
          )}
          <div className="preview-card">
            {devProblem && (
              <p className="note note-danger" role="status">
                {devProblem}
              </p>
            )}
            {devFrameUrl ? (
              <div ref={boxRef} className="preview-stage">
                <iframe
                  key={devReload}
                  title={t("本地开发服务预览")}
                  src={devFrameUrl}
                  sandbox="allow-scripts allow-same-origin allow-forms allow-modals"
                  referrerPolicy="no-referrer"
                  style={wanted ? { width: wanted, height: `${100 / scale}%`, scale: String(scale) } : undefined}
                />
              </div>
            ) : (
              <div className="preview-dev-empty">
                <p className="note">
                  {t("输入正在运行的本地开发服务地址（例如 Vite http://localhost:5173 或 Next.js http://127.0.0.1:3000），即可在工作台内实时调试。")}
                </p>
                <div className="button-row">
                  <button type="button" className="btn-mini" onClick={() => void connectDevServer("http://localhost:5173")}>
                    localhost:5173
                  </button>
                  <button type="button" className="btn-mini" onClick={() => void connectDevServer("http://127.0.0.1:3000")}>
                    127.0.0.1:3000
                  </button>
                </div>
              </div>
            )}
          </div>
        </>
      )}
    </div>
  );
}
