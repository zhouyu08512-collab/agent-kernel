import React, { useState } from "react";
import { Columns2, ExternalLink, FileCode2, RefreshCw } from "lucide-react";
import type { DiffFileEntry, WorkspaceFilesPayload } from "../lib/api";
import { getBootConfig } from "../lib/api";
import type { Lang } from "../lib/i18n";
import { t } from "../lib/i18n";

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
  const [annotatingLine, setAnnotatingLine] = useState<{
    file: string;
    lineNum: number;
  } | null>(null);
  const [annotationDraft, setAnnotationDraft] = useState("");

  const previewItems = [
    ...(wsFiles?.preview_html_files ?? []),
    ...(wsFiles?.upload_files ?? []),
  ];
  const uploadImages = (wsFiles?.upload_files ?? []).filter((f) =>
    /\.(png|jpe?g|webp|gif|svg)$/i.test(f),
  );
  const activeRefImage = selectedRefImage || uploadImages[0] || "";
  const previewUrl = `${previewOrigin}/${selectedPreviewFile ? selectedPreviewFile : ""}${
    previewNonce ? `?v=${previewNonce}` : ""
  }`;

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
                [file:{file.path}#L{lineNumForClick}]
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
                      `[file:${file.path}#L${lineNumForClick}] ${annotationDraft.trim()}`,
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
      <div className="flex h-[52px] shrink-0 items-center justify-between border-b border-edge px-3">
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
            <div className="flex items-center gap-1.5">
              <select
                value={selectedPreviewFile}
                onChange={(e) => onSelectPreviewFile(e.target.value)}
                className="h-8 min-w-0 flex-1 cursor-pointer rounded-lg border border-hairline bg-composer px-2 font-mono text-[11.5px] text-ink"
              >
                <option value="">{previewOrigin}/ (Index)</option>
                {previewItems.map((f) => (
                  <option key={f} value={f}>
                    {f}
                  </option>
                ))}
              </select>
              {uploadImages.length > 0 && (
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
