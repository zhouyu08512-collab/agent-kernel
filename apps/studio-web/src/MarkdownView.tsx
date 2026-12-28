import { previewablePath, requestPreview } from "./previewRequest";
import { buildAuthorizedPreviewUrl, usePreviewTarget } from "./previewTarget";
import React, { memo, useEffect, useId, useMemo, useRef, useState } from "react";
import { Icon, type IconName } from "./icons";
import { Block, Inline, linkTarget, parseMarkdown } from "./markdown";
import { useDark } from "./theme";
import { useText } from "./usePrefs.ts";
import { say } from "./say.ts";

const VIDEO_EXT = /\.(mp4|mov|webm)$/i;
const IMAGE_EXT = /\.(png|jpe?g|gif|webp|avif|svg)$/i;
const CODE_EXT = /\.(rs|ts|tsx|js|jsx|mjs|py|sh|json|toml|yaml|yml|css|html?|c|cpp|m|h|go|sql)$/i;
const DOC_EXT = /\.(md|markdown|txt|pdf|docx?)$/i;

function fileChipIcon(path: string): IconName {
  if (VIDEO_EXT.test(path)) return "play";
  if (IMAGE_EXT.test(path)) return "image";
  if (CODE_EXT.test(path)) return "code";
  if (DOC_EXT.test(path)) return "fileText";
  return "file";
}

function CopyButton({ text }: { text: string }): React.ReactElement {
  const { t } = useText();
  const [copied, setCopied] = useState(false);
  useEffect(() => {
    if (!copied) return;
    const timer = window.setTimeout(() => setCopied(false), 1500);
    return () => window.clearTimeout(timer);
  }, [copied]);
  return (
    <button
      type="button"
      className="btn-mini"
      onClick={() => void navigator.clipboard?.writeText(text).then(() => setCopied(true))}
    >
      <Icon name={copied ? "check" : "copy"} size={13} />
      {copied ? t("已复制") : t("复制")}
    </button>
  );
}

function useRendered(load: () => Promise<string>, keys: unknown[]): { html: string | null; error: string | null } {
  const [result, setResult] = useState<{ html: string | null; error: string | null }>({ html: null, error: null });
  useEffect(() => {
    let current = true;
    load().then(
      (html) => current && setResult({ html, error: null }),
      (err: unknown) => current && setResult({ html: null, error: err instanceof Error ? err.message : String(err) })
    );
    return () => {
      current = false;
    };
  }, keys);
  return result;
}

function CodeBlock({ code, lang, settled }: { code: string; lang: string; settled: boolean }): React.ReactElement {
  const { t } = useText();
  const { html } = useRendered(
    async () => (settled ? (await import("./richRender")).highlight(code, lang) : Promise.reject(new Error("streaming"))),
    [code, lang, settled]
  );
  return (
    <figure className="code-block">
      <figcaption>
        <span>{lang || t("文本")}</span>
        <CopyButton text={code} />
      </figcaption>
      <pre tabIndex={0} role="region" aria-label={lang || t("代码块")}>
        {html ? <code dangerouslySetInnerHTML={{ __html: html }} /> : <code>{code}</code>}
      </pre>
    </figure>
  );
}

function MathView({ source, display }: { source: string; display: boolean }): React.ReactElement {
  const { html, error } = useRendered(
    async () => (await import("./richRender")).renderMath(source, display),
    [source, display]
  );
  if (error || !html) return <code title={error ?? undefined}>{source}</code>;
  return <span className={display ? "math-display" : "math"} dangerouslySetInnerHTML={{ __html: html }} />;
}

function MermaidView({ source }: { source: string }): React.ReactElement {
  const { t } = useText();
  const dark = useDark();
  const { html, error } = useRendered(
    async () => (await import("./richRender")).renderDiagram(source, dark),
    [source, dark]
  );
  if (error) {
    return (
      <>
        <p className="note note-danger">{t("图表语法有误，已显示原文。")}</p>
        <CodeBlock code={source} lang="mermaid" settled />
      </>
    );
  }
  if (!html) return <CodeBlock code={source} lang="mermaid" settled={false} />;
  return (
    <figure className="diagram">
      <div role="img" aria-label={t("Mermaid 图表")} dangerouslySetInnerHTML={{ __html: html }} />
      <figcaption>
        <CopyButton text={source} />
      </figcaption>
    </figure>
  );
}

function FileChipLink({ path, children }: { path: string; children: React.ReactNode }): React.ReactElement {
  const tipId = useId();
  return (
    <span className="file-chip-wrap">
      <button
        type="button"
        className="file-chip"
        aria-describedby={tipId}
        onClick={() => requestPreview(path)}
      >
        <Icon name={fileChipIcon(path)} size={13} />
        <span className="file-chip-label">{children}</span>
      </button>
      <span id={tipId} role="tooltip" className="file-chip-tip">
        {path}
      </span>
    </span>
  );
}

function InlineVideoCard({ path, label }: { path: string; label: string }): React.ReactElement {
  const target = usePreviewTarget();
  const url = buildAuthorizedPreviewUrl(target, path);
  if (!url) return <FileChipLink path={path}>{label}</FileChipLink>;
  return (
    <figure className="media-video-card">
      <video controls preload="metadata" width={640} height={360} src={url} />
      <figcaption>
        <FileChipLink path={path}>{label}</FileChipLink>
      </figcaption>
    </figure>
  );
}

function ImageGalleryStrip({ items }: { items: Array<{ path: string; label: string }> }): React.ReactElement {
  const { t } = useText();
  const target = usePreviewTarget();
  const dialogRef = useRef<HTMLDialogElement>(null);
  const [selected, setSelected] = useState<{ url: string; path: string; label: string } | null>(null);

  const openLightbox = (path: string, label: string, url: string) => {
    setSelected({ path, label, url });
    requestAnimationFrame(() => dialogRef.current?.showModal());
  };

  return (
    <>
      <div className="media-gallery-strip" role="list" aria-label={t("图片预览列表")}>
        {items.map((item) => {
          const url = buildAuthorizedPreviewUrl(target, item.path);
          if (!url) {
            return (
              <div key={item.path} role="listitem">
                <FileChipLink path={item.path}>{item.label}</FileChipLink>
              </div>
            );
          }
          return (
            <button
              key={item.path}
              type="button"
              role="listitem"
              className="media-thumb-btn"
              aria-label={t("查看大图：{label}", { label: item.label })}
              onClick={() => openLightbox(item.path, item.label, url)}
            >
              <img src={url} alt={item.label} width={128} height={84} loading="lazy" />
            </button>
          );
        })}
      </div>
      <dialog
        ref={dialogRef}
        className="media-lightbox"
        aria-label={t("图片预览")}
        onClose={() => setSelected(null)}
        {...({ closedby: "any" } as Record<string, string>)}
      >
        {selected && (
          <div className="media-lightbox-inner">
            <img src={selected.url} alt={selected.label} />
            <div className="media-lightbox-bar">
              <code>{selected.path}</code>
              <div className="media-lightbox-actions">
                <button
                  type="button"
                  className="btn-mini"
                  onClick={() => {
                    dialogRef.current?.close();
                    requestPreview(selected.path);
                  }}
                >
                  {t("在预览中打开")}
                </button>
                <button type="button" className="btn-mini" onClick={() => dialogRef.current?.close()}>
                  {t("关闭")}
                </button>
              </div>
            </div>
          </div>
        )}
      </dialog>
    </>
  );
}

function LinkView({ href, children }: { href: string; children: React.ReactNode }): React.ReactElement {
  const { t } = useText();
  const target = linkTarget(href);
  if (target.kind === "blocked") return <span title={t("已拦截的链接：{href}", { href })}>{children}</span>;
  if (target.kind === "local") {
    const path = previewablePath(href);
    if (!path) return <code title={t("项目内路径")}>{children}</code>;
    return <FileChipLink path={path}>{children}</FileChipLink>;
  }
  return (
    <a href={target.url} target="_blank" rel="noopener noreferrer" title={target.url}>
      {children}
      <span className="link-host">{target.host}</span>
    </a>
  );
}

function inlinePlainText(nodes: Inline[]): string {
  return nodes
    .map((n) => {
      if (n.type === "text" || n.type === "code" || n.type === "math") return n.text;
      if (n.type === "break") return " ";
      return inlinePlainText(n.children);
    })
    .join("")
    .trim();
}

function extractStandaloneMedia(
  children: Inline[]
): { kind: "video"; path: string; label: string } | { kind: "images"; items: Array<{ path: string; label: string }> } | null {
  const meaningful = children.filter((n) => !(n.type === "text" && n.text.trim() === "") && n.type !== "break");
  if (meaningful.length === 0) return null;
  if (meaningful.length === 1 && meaningful[0].type === "link") {
    const link = meaningful[0];
    if (linkTarget(link.href).kind === "local") {
      const path = previewablePath(link.href);
      if (path && VIDEO_EXT.test(path)) {
        return { kind: "video", path, label: inlinePlainText(link.children) || path };
      }
    }
  }
  if (meaningful.every((n) => n.type === "link")) {
    const items: Array<{ path: string; label: string }> = [];
    for (const node of meaningful) {
      if (node.type !== "link") return null;
      if (linkTarget(node.href).kind !== "local") return null;
      const path = previewablePath(node.href);
      if (!path || !IMAGE_EXT.test(path)) return null;
      items.push({ path, label: inlinePlainText(node.children) || path });
    }
    if (items.length > 0) return { kind: "images", items };
  }
  return null;
}

function renderInline(nodes: Inline[]): React.ReactNode {
  return nodes.map((node, i) => {
    switch (node.type) {
      case "text":
        return node.text;
      case "code":
        return <code key={i}>{node.text}</code>;
      case "break":
        return <br key={i} />;
      case "strong":
        return <strong key={i}>{renderInline(node.children)}</strong>;
      case "em":
        return <em key={i}>{renderInline(node.children)}</em>;
      case "del":
        return <del key={i}>{renderInline(node.children)}</del>;
      case "math":
        return <MathView key={i} source={node.text} display={node.display} />;
      case "link":
        return (
          <LinkView key={i} href={node.href}>
            {renderInline(node.children)}
          </LinkView>
        );
    }
  });
}

function renderBlocks(blocks: Block[], settled: boolean): React.ReactNode {
  return blocks.map((block, i) => {
    switch (block.type) {
      case "paragraph": {
        const media = extractStandaloneMedia(block.children);
        if (media?.kind === "video") return <InlineVideoCard key={i} path={media.path} label={media.label} />;
        if (media?.kind === "images") return <ImageGalleryStrip key={i} items={media.items} />;
        return <p key={i}>{renderInline(block.children)}</p>;
      }
      case "tight":
        return <React.Fragment key={i}>{renderInline(block.children)}</React.Fragment>;
      case "heading": {
        const Tag = `h${Math.min(6, block.depth + 2)}` as "h3" | "h4" | "h5" | "h6";
        return <Tag key={i}>{renderInline(block.children)}</Tag>;
      }
      case "code":
        return block.lang === "mermaid" && settled ? (
          <MermaidView key={i} source={block.text} />
        ) : (
          <CodeBlock key={i} code={block.text} lang={block.lang} settled={settled} />
        );
      case "math":
        return <MathView key={i} source={block.text} display />;
      case "quote":
        return <blockquote key={i}>{renderBlocks(block.children, settled)}</blockquote>;
      case "rule":
        return <hr key={i} />;
      case "list": {
        const items = block.items.map((item, j) => (
          <li key={j} data-task={item.checked !== null || undefined}>
            {item.checked !== null && (
              <input
                type="checkbox"
                checked={item.checked}
                readOnly
                disabled
                aria-label={item.checked ? say("已完成") : say("未完成")}
              />
            )}
            {renderBlocks(item.children, settled)}
          </li>
        ));
        return block.ordered ? (
          <ol key={i} start={block.start}>
            {items}
          </ol>
        ) : (
          <ul key={i}>{items}</ul>
        );
      }
      case "table":
        return (
          <div key={i} className="table-scroll" tabIndex={0} role="region" aria-label={say("表格")}>
            <table>
              <thead>
                <tr>
                  {block.header.map((cell, j) => (
                    <th key={j} scope="col" style={{ textAlign: block.align[j] ?? undefined }}>
                      {renderInline(cell)}
                    </th>
                  ))}
                </tr>
              </thead>
              <tbody>
                {block.rows.map((row, r) => (
                  <tr key={r}>
                    {row.map((cell, j) => (
                      <td key={j} style={{ textAlign: block.align[j] ?? undefined }}>
                        {renderInline(cell)}
                      </td>
                    ))}
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        );
    }
  });
}

export const MarkdownView = memo(function MarkdownView({
  text,
  settled
}: {
  text: string;
  settled: boolean;
}): React.ReactElement {
  const blocks = useMemo(() => parseMarkdown(text), [text]);
  return <div className="markdown">{renderBlocks(blocks, settled)}</div>;
});
