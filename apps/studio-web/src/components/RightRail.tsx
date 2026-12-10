import React, { useEffect, useState } from "react";
import {
  Check,
  ChevronLeft,
  Columns2,
  Copy,
  ExternalLink,
  FileCode2,
  FileText,
  Globe,
  Image as ImageIcon,
  RefreshCw,
} from "lucide-react";
import type { DiffFileEntry, WorkspaceFilesPayload } from "../lib/api";
import { getBootConfig, studioApi } from "../lib/api";
import type { Lang } from "../lib/i18n";
import { t } from "../lib/i18n";
import { MarkdownView } from "./MarkdownView";

export type RightTab = "preview" | "diff";

interface RightRailProps {
  width: number;
  isDragging: boolean;
  lang: Lang;
  activeTab: RightTab;
  onSelectTab: (tab: RightTab) => void;
  selectedPreviewFile: string;
  onSelectPreviewFile: (path: string) => void;
  wsFiles: WorkspaceFilesPayload | null;
  diffFiles: DiffFileEntry[];
  expandedDiffPath: string | null;
  onExpandDiffPath: (path: string | null) => void;
  onAnnotateLineToComposer: (annotation: string, enqueueImmediately?: boolean) => void;
  onRefresh: () => void;
}

export function RightRail({
  width,
  isDragging,
  lang,
  activeTab,
  onSelectTab,
  selectedPreviewFile,
  onSelectPreviewFile,
  wsFiles,
  diffFiles,
  expandedDiffPath,
  onExpandDiffPath,
  onAnnotateLineToComposer,
  onRefresh,
}: RightRailProps) {
  const { previewOrigin } = getBootConfig();
  const [compareRef, setCompareRef] = useState(false);
  const [selectedRefImage, setSelectedRefImage] = useState<string>("");
  const [previewNonce, setPreviewNonce] = useState(0);
  const [viewMode, setViewMode] = useState<"preview" | "raw">("preview");
  const [mdState, setMdState] = useState<{
    path: string;
    loading: boolean;
    content: string;
    error: string | null;
  }>({ path: "", loading: false, content: "", error: null });
  const [copiedRaw, setCopiedRaw] = useState(false);

  const [annotatingLine, setAnnotatingLine] = useState<{
    file: string;
    lineNum: number;
  } | null>(null);
  const [annotationDraft, setAnnotationDraft] = useState("");

  const htmlFiles = (wsFiles?.preview_html_files ?? []).filter(
    (f) => f !== "apps/studio-web/dist/index.html",
  );
  const docFiles = wsFiles?.doc_files ?? [];
  const uploadFiles = wsFiles?.upload_files ?? [];
  const uploadImages = uploadFiles.filter((f) =>
    /\.(png|jpe?g|webp|gif|svg)$/i.test(f),
  );
  const activeRefImage = selectedRefImage || uploadImages[0] || "";

  const isIndex = selectedPreviewFile === "";
  const isMarkdown = /\.(md|markdown)$/i.test(selectedPreviewFile);
  const isImage = /\.(png|jpe?g|webp|gif|svg)$/i.test(selectedPreviewFile);

  const previewUrl = `${previewOrigin}/${selectedPreviewFile ? selectedPreviewFile : ""}${
    previewNonce ? `?v=${previewNonce}` : ""
  }`;

  useEffect(() => {
    if (!isMarkdown || !selectedPreviewFile) {
      return;
    }
    let cancelled = false;
    setMdState({
      path: selectedPreviewFile,
      loading: true,
      content: "",
      error: null,
    });
    void studioApi
      .readFile(selectedPreviewFile)
      .then((res) => {
        if (!cancelled) {
          setMdState({
            path: selectedPreviewFile,
            loading: false,
            content: res.content,
            error: null,
          });
        }
      })
      .catch((err) => {
        if (!cancelled) {
          setMdState({
            path: selectedPreviewFile,
            loading: false,
            content: "",
            error: err instanceof Error ? err.message : t(lang, "docLoadError"),
          });
        }
      });
    return () => {
      cancelled = true;
    };
  }, [isMarkdown, selectedPreviewFile, previewNonce, lang]);

  const resolveAndSelectRelPath = (href: string) => {
    const clean = href.split("#")[0];
    if (!clean) return;
    const baseDir = selectedPreviewFile.includes("/")
      ? selectedPreviewFile.slice(0, selectedPreviewFile.lastIndexOf("/"))
      : "";
    const segments = `${baseDir}/${clean}`.split("/");
    const resolved: string[] = [];
    for (const seg of segments) {
      if (!seg || seg === ".") continue;
      if (seg === "..") resolved.pop();
      else resolved.push(seg);
    }
    const candidate = resolved.join("/");
    if (candidate) {
      onSelectPreviewFile(candidate);
    }
  };

  const renderDiffLines = (file: DiffFileEntry) => {
    let curLine = 0;
    return file.hunk.split("\n").map((raw, idx) => {
      const hunkMatch = /^@@ -\d+(?:,\d+)? \+(\d+)/.exec(raw);
      if (hunkMatch) {
        curLine = Number(hunkMatch[1]) - 1;
      } else if (
        !raw.startsWith("-") &&
        !raw.startsWith("index ") &&
        !raw.startsWith("--- ") &&
        !raw.startsWith("+++ ")
      ) {
        curLine += 1;
      }
      const lineNumForClick = Math.max(1, curLine);
      const isAdd = raw.startsWith("+") && !raw.startsWith("+++ ");
      const isDel = raw.startsWith("-") && !raw.startsWith("--- ");
      const isMeta =
        raw.startsWith("@@") ||
        raw.startsWith("index ") ||
        raw.startsWith("--- ") ||
        raw.startsWith("+++ ");
      const rowTone = isAdd
        ? "bg-success/12 text-ink"
        : isDel
          ? "bg-danger/12 text-danger"
          : isMeta
            ? "bg-inset text-accent-text"
            : "text-ink-secondary hover:bg-raised-hover";
      const isAnnotating =
        annotatingLine?.file === file.path &&
        annotatingLine?.lineNum === lineNumForClick;
      const lineTag = "[" + "file:" + file.path + "#L" + String(lineNumForClick) + "]";

      return (
        <React.Fragment key={idx}>
          <button
            type="button"
            onClick={() => {
              if (!isMeta) {
                setAnnotatingLine({ file: file.path, lineNum: lineNumForClick });
                setAnnotationDraft("");
              }
            }}
            className={`flex w-full cursor-pointer items-start gap-2 px-2 py-0.5 text-left font-mono text-[11.5px] leading-5 ${rowTone}`}
          >
            <span className="w-8 shrink-0 select-none text-right tabular-nums text-ink-tertiary">
              {isMeta ? "" : lineNumForClick}
            </span>
            <span className="min-w-0 flex-1 whitespace-pre-wrap break-all">
              {raw}
            </span>
          </button>
          {isAnnotating && (
            <div className="border-y border-edge bg-panel p-2">
              <div className="mb-1 font-mono text-[11px] text-accent-text">
                {lineTag}
              </div>
              <div className="flex gap-1.5">
                <input
                  value={annotationDraft}
                  onChange={(e) => setAnnotationDraft(e.target.value)}
                  placeholder={t(lang, "annotateLine")}
                  autoFocus
                  className="min-w-0 flex-1 rounded-md border border-hairline bg-composer px-2 py-1 text-[12px]"
                />
                <button
                  type="button"
                  onClick={() => {
                    if (!annotationDraft.trim()) return;
                    onAnnotateLineToComposer(
                      `${lineTag} ${annotationDraft.trim()}`,
                      true,
                    );
                    setAnnotatingLine(null);
                  }}
                  className="cursor-pointer rounded-md bg-ink px-2.5 py-1 text-[11px] font-medium text-app"
                >
                  {t(lang, "queueSend")}
                </button>
                <button
                  type="button"
                  onClick={() => setAnnotatingLine(null)}
                  className="cursor-pointer rounded-md border border-hairline bg-composer px-2 py-1 text-[11px]"
                >
                  {t(lang, "cancel")}
                </button>
              </div>
            </div>
          )}
        </React.Fragment>
      );
    });
  };

  return (
    <aside
      style={{ width }}
      className="flex h-full min-h-0 shrink-0 flex-col bg-panel"
    >
      {/* 52px Tablist header — Strictly 2 non-redundant tabs */}
      <div className="flex h-[52px] shrink-0 select-none items-center justify-between border-b border-edge px-3">
        <div role="tablist" aria-label="Workspace Rail" className="flex h-full gap-1">
          <button
            type="button"
            role="tab"
            id="rail-tab-preview"
            aria-selected={activeTab === "preview"}
            onClick={() => onSelectTab("preview")}
            className="h-full cursor-pointer px-2.5 text-[13px] font-medium text-ink-secondary hover:text-ink"
          >
            {t(lang, "livePreview")}
          </button>
          <button
            type="button"
            role="tab"
            id="rail-tab-diff"
            aria-selected={activeTab === "diff"}
            onClick={() => onSelectTab("diff")}
            className="h-full cursor-pointer px-2.5 text-[13px] font-medium text-ink-secondary hover:text-ink"
          >
            {t(lang, "filesDiff")}
            {diffFiles.length > 0 ? ` (${diffFiles.length})` : ""}
          </button>
        </div>

        <button
          type="button"
          onClick={() => {
            setPreviewNonce((n) => n + 1);
            onRefresh();
          }}
          title={t(lang, "refresh")}
          className="flex h-7 w-7 cursor-pointer items-center justify-center rounded-md text-ink-secondary hover:bg-ink/[0.06] hover:text-ink"
        >
          <RefreshCw className="h-3.5 w-3.5" />
        </button>
      </div>

      {/* Stacked single-cell grid so hidden tabpanels render zero extra padding/gap */}
      <div className="grid min-h-0 flex-1 grid-cols-1 grid-rows-1">
        <div
          role="tabpanel"
          aria-labelledby="rail-tab-preview"
          hidden={activeTab !== "preview"}
          tabIndex={activeTab === "preview" ? 0 : undefined}
          className="col-start-1 row-start-1 min-h-0"
        >
          <div className="flex h-full min-h-0 flex-col gap-2.5 p-3">
            {/* File Selector Bar */}
            <div className="flex select-none items-center gap-1.5">
              <select
                value={selectedPreviewFile}
                onChange={(e) => onSelectPreviewFile(e.target.value)}
                className="h-8 min-w-0 flex-1 cursor-pointer rounded-lg border border-hairline bg-composer px-2 font-mono text-[11.5px] text-ink"
              >
                <option value="">{t(lang, "backToIndex")}</option>
                {htmlFiles.length > 0 && (
                  <optgroup label={t(lang, "htmlPrototypes")}>
                    {htmlFiles.map((f) => (
                      <option key={f} value={f}>
                        {f}
                      </option>
                    ))}
                  </optgroup>
                )}
                {docFiles.length > 0 && (
                  <optgroup label={t(lang, "markdownDocs")}>
                    {docFiles.map((f) => (
                      <option key={f} value={f}>
                        {f}
                      </option>
                    ))}
                  </optgroup>
                )}
                {uploadFiles.length > 0 && (
                  <optgroup label={t(lang, "refImages")}>
                    {uploadFiles.map((f) => (
                      <option key={f} value={f}>
                        {f}
                      </option>
                    ))}
                  </optgroup>
                )}
              </select>
              {!isIndex && !isMarkdown && !isImage && uploadImages.length > 0 && (
                <button
                  type="button"
                  aria-pressed={compareRef}
                  onClick={() => setCompareRef((v) => !v)}
                  className={`inline-flex h-8 shrink-0 cursor-pointer items-center gap-1 rounded-lg border px-2.5 text-[11.5px] ${
                    compareRef
                      ? "border-accent bg-accent/15 text-accent-text"
                      : "border-hairline bg-composer text-ink-secondary"
                  }`}
                >
                  <Columns2 className="h-3.5 w-3.5" />
                  <span>{t(lang, "refCompare")}</span>
                </button>
              )}
              <a
                href={previewUrl}
                target="_blank"
                rel="noopener noreferrer"
                title={t(lang, "openInBrowser")}
                className="flex h-8 w-8 shrink-0 items-center justify-center rounded-lg border border-hairline bg-composer text-ink-secondary hover:text-ink"
              >
                <ExternalLink className="h-3.5 w-3.5" />
              </a>
            </div>

            {/* Content Viewport: Index / Markdown Reader / Image / HTML Iframe */}
            {isIndex ? (
              <div className="min-h-0 flex-1 overflow-y-auto rounded-xl border border-hairline bg-composer p-3.5">
                {htmlFiles.length === 0 &&
                docFiles.length === 0 &&
                uploadFiles.length === 0 ? (
                  <div className="flex h-full min-h-[220px] items-center justify-center p-4 text-center text-[13px] text-ink-tertiary">
                    {t(lang, "emptyPreviewIndex")}
                  </div>
                ) : (
                  <div className="space-y-5">
                    {htmlFiles.length > 0 && (
                      <section>
                        <div className="mb-1.5 flex items-center gap-1.5 px-1 text-[11px] font-semibold uppercase tracking-wider text-ink-tertiary">
                          <Globe className="h-3.5 w-3.5" />
                          <span>{t(lang, "htmlPrototypes")}</span>
                          <span className="font-mono opacity-75">({htmlFiles.length})</span>
                        </div>
                        <div className="space-y-1">
                          {htmlFiles.map((f) => (
                            <button
                              key={f}
                              type="button"
                              onClick={() => onSelectPreviewFile(f)}
                              className="flex w-full cursor-pointer items-center gap-2 rounded-lg border border-edge bg-app px-2.5 py-2 text-left font-mono text-[12px] text-ink transition-colors hover:border-hairline hover:bg-inset"
                            >
                              <FileCode2 className="h-3.5 w-3.5 shrink-0 text-accent-text" />
                              <span className="min-w-0 flex-1 truncate">{f}</span>
                            </button>
                          ))}
                        </div>
                      </section>
                    )}

                    {docFiles.length > 0 && (
                      <section>
                        <div className="mb-1.5 flex items-center gap-1.5 px-1 text-[11px] font-semibold uppercase tracking-wider text-ink-tertiary">
                          <FileText className="h-3.5 w-3.5" />
                          <span>{t(lang, "markdownDocs")}</span>
                          <span className="font-mono opacity-75">({docFiles.length})</span>
                        </div>
                        <div className="space-y-1">
                          {docFiles.map((f) => (
                            <button
                              key={f}
                              type="button"
                              onClick={() => onSelectPreviewFile(f)}
                              className="flex w-full cursor-pointer items-center gap-2 rounded-lg border border-edge bg-app px-2.5 py-2 text-left font-mono text-[12px] text-ink transition-colors hover:border-hairline hover:bg-inset"
                            >
                              <FileText className="h-3.5 w-3.5 shrink-0 text-ink-secondary" />
                              <span className="min-w-0 flex-1 truncate">{f}</span>
                            </button>
                          ))}
                        </div>
                      </section>
                    )}

                    {uploadFiles.length > 0 && (
                      <section>
                        <div className="mb-1.5 flex items-center gap-1.5 px-1 text-[11px] font-semibold uppercase tracking-wider text-ink-tertiary">
                          <ImageIcon className="h-3.5 w-3.5" />
                          <span>{t(lang, "refImages")}</span>
                          <span className="font-mono opacity-75">({uploadFiles.length})</span>
                        </div>
                        <div className="space-y-1">
                          {uploadFiles.map((f) => (
                            <button
                              key={f}
                              type="button"
                              onClick={() => onSelectPreviewFile(f)}
                              className="flex w-full cursor-pointer items-center gap-2 rounded-lg border border-edge bg-app px-2.5 py-2 text-left font-mono text-[12px] text-ink transition-colors hover:border-hairline hover:bg-inset"
                            >
                              <ImageIcon className="h-3.5 w-3.5 shrink-0 text-ink-secondary" />
                              <span className="min-w-0 flex-1 truncate">{f}</span>
                            </button>
                          ))}
                        </div>
                      </section>
                    )}
                  </div>
                )}
              </div>
            ) : isMarkdown ? (
              <div className="flex min-h-0 flex-1 flex-col overflow-hidden rounded-xl border border-hairline bg-composer">
                {/* Antigravity-style Document Viewer Header */}
                <div className="flex select-none items-center justify-between gap-2 border-b border-edge bg-panel/80 px-3 py-1.5">
                  <div className="flex min-w-0 items-center gap-1.5">
                    <button
                      type="button"
                      onClick={() => onSelectPreviewFile("")}
                      title={t(lang, "backToIndex")}
                      className="flex h-6 w-6 shrink-0 cursor-pointer items-center justify-center rounded-md text-ink-secondary hover:bg-raised-hover hover:text-ink"
                    >
                      <ChevronLeft className="h-3.5 w-3.5" />
                    </button>
                    <span
                      title={selectedPreviewFile}
                      className="truncate font-mono text-[11.5px] font-medium text-ink"
                    >
                      {selectedPreviewFile}
                    </span>
                  </div>

                  <div className="flex shrink-0 items-center gap-1.5">
                    <div
                      role="group"
                      aria-label="Document View Mode"
                      className="inline-flex rounded-lg border border-hairline bg-inset p-0.5 text-[11px]"
                    >
                      <button
                        type="button"
                        aria-pressed={viewMode === "preview"}
                        onClick={() => setViewMode("preview")}
                        className={`cursor-pointer rounded-md px-2 py-0.5 transition-colors ${
                          viewMode === "preview"
                            ? "bg-composer font-semibold text-ink shadow-xs"
                            : "text-ink-secondary hover:text-ink"
                        }`}
                      >
                        {t(lang, "previewMode")}
                      </button>
                      <button
                        type="button"
                        aria-pressed={viewMode === "raw"}
                        onClick={() => setViewMode("raw")}
                        className={`cursor-pointer rounded-md px-2 py-0.5 transition-colors ${
                          viewMode === "raw"
                            ? "bg-composer font-semibold text-ink shadow-xs"
                            : "text-ink-secondary hover:text-ink"
                        }`}
                      >
                        {t(lang, "rawMode")}
                      </button>
                    </div>
                    <button
                      type="button"
                      onClick={() => {
                        void navigator.clipboard?.writeText(mdState.content);
                        setCopiedRaw(true);
                        setTimeout(() => setCopiedRaw(false), 1500);
                      }}
                      title={t(lang, "copyRaw")}
                      className="flex h-6 w-6 cursor-pointer items-center justify-center rounded-md border border-hairline bg-composer text-ink-secondary hover:text-ink"
                    >
                      {copiedRaw ? (
                        <Check className="h-3 w-3 text-success" />
                      ) : (
                        <Copy className="h-3 w-3" />
                      )}
                    </button>
                  </div>
                </div>

                {/* Markdown Document Body */}
                <div className="min-h-0 flex-1 overflow-y-auto">
                  {mdState.loading ? (
                    <div className="p-6 text-[13px] text-ink-tertiary">
                      {t(lang, "docLoading")}
                    </div>
                  ) : mdState.error ? (
                    <div className="m-4 rounded-xl border border-danger/30 bg-danger/10 p-3.5 text-[12.5px] text-danger">
                      {t(lang, "docLoadError")}: {mdState.error}
                    </div>
                  ) : viewMode === "preview" ? (
                    <div className="px-5 py-4">
                      <MarkdownView
                        content={mdState.content}
                        onNavigateRelPath={resolveAndSelectRelPath}
                      />
                    </div>
                  ) : (
                    <div className="overflow-x-auto bg-inset p-3 font-mono text-[12px] leading-6 text-ink">
                      {mdState.content.split("\n").map((rawLine, idx) => (
                        <div key={idx} className="flex gap-3">
                          <span className="w-8 shrink-0 select-none text-right tabular-nums text-ink-tertiary">
                            {idx + 1}
                          </span>
                          <span className="whitespace-pre">{rawLine}</span>
                        </div>
                      ))}
                    </div>
                  )}
                </div>
              </div>
            ) : isImage ? (
              <div className="flex min-h-0 flex-1 flex-col overflow-hidden rounded-xl border border-hairline bg-composer">
                <div className="flex select-none items-center gap-2 border-b border-edge bg-panel/80 px-3 py-1.5">
                  <button
                    type="button"
                    onClick={() => onSelectPreviewFile("")}
                    title={t(lang, "backToIndex")}
                    className="flex h-6 w-6 shrink-0 cursor-pointer items-center justify-center rounded-md text-ink-secondary hover:bg-raised-hover hover:text-ink"
                  >
                    <ChevronLeft className="h-3.5 w-3.5" />
                  </button>
                  <span className="truncate font-mono text-[11.5px] text-ink">
                    {selectedPreviewFile}
                  </span>
                </div>
                <div className="flex min-h-0 flex-1 items-center justify-center bg-inset p-4">
                  <img
                    src={previewUrl}
                    alt={selectedPreviewFile}
                    className="max-h-full max-w-full rounded-lg border border-hairline object-contain shadow-sm"
                  />
                </div>
              </div>
            ) : (
              <div
                className={`min-h-0 flex-1 grid gap-2 ${
                  compareRef && activeRefImage ? "grid-rows-2" : "grid-rows-1"
                }`}
              >
                {compareRef && activeRefImage && (
                  <div className="flex min-h-0 flex-col overflow-hidden rounded-xl border border-hairline bg-composer">
                    <div className="flex items-center justify-between border-b border-edge px-2.5 py-1 text-[11px] text-ink-secondary">
                      <span className="truncate">{t(lang, "sideCompareTitle")}</span>
                      {uploadImages.length > 1 && (
                        <select
                          value={activeRefImage}
                          onChange={(e) => setSelectedRefImage(e.target.value)}
                          className="rounded border border-hairline bg-inset px-1.5 py-0.5 font-mono text-[10.5px]"
                        >
                          {uploadImages.map((img) => (
                            <option key={img} value={img}>
                              {img.split("/").pop()}
                            </option>
                          ))}
                        </select>
                      )}
                    </div>
                    <img
                      src={`${previewOrigin}/${activeRefImage}`}
                      alt="Reference design"
                      className="min-h-0 flex-1 w-full bg-inset object-contain"
                    />
                  </div>
                )}

                <iframe
                  title="Isolated Preview (17421)"
                  src={previewUrl}
                  className={`h-full min-h-[260px] w-full rounded-xl border border-hairline bg-white ${
                    isDragging ? "pointer-events-none" : ""
                  }`}
                />
              </div>
            )}
          </div>
        </div>

        <div
          role="tabpanel"
          aria-labelledby="rail-tab-diff"
          hidden={activeTab !== "diff"}
          tabIndex={activeTab === "diff" ? 0 : undefined}
          className="col-start-1 row-start-1 min-h-0"
        >
          <div className="h-full space-y-2.5 overflow-y-auto p-3">
            {diffFiles.length === 0 ? (
              <div className="p-4 text-[12.5px] text-ink-tertiary">
                {t(lang, "noDiff")}
              </div>
            ) : (
              diffFiles.map((file) => {
                const expanded = expandedDiffPath === file.path;
                return (
                  <div
                    key={file.path}
                    className="overflow-hidden rounded-xl border border-hairline bg-composer"
                  >
                    <button
                      type="button"
                      onClick={() => onExpandDiffPath(expanded ? null : file.path)}
                      className="flex w-full cursor-pointer items-center justify-between gap-2 px-3 py-2 text-left hover:bg-raised-hover"
                    >
                      <span className="flex min-w-0 items-center gap-1.5 font-mono text-[12px] text-ink">
                        <FileCode2 className="h-3.5 w-3.5 shrink-0 text-ink-tertiary" />
                        <span className="truncate">{file.path}</span>
                      </span>
                      <span className="shrink-0 font-mono text-[11.5px] tabular-nums">
                        <span className="text-success">+{file.additions}</span>{" "}
                        <span className="text-danger">-{file.deletions}</span>
                      </span>
                    </button>
                    {expanded && (
                      <div className="max-h-96 overflow-auto border-t border-edge py-1">
                        {renderDiffLines(file)}
                      </div>
                    )}
                  </div>
                );
              })
            )}
          </div>
        </div>
      </div>
    </aside>
  );
}
