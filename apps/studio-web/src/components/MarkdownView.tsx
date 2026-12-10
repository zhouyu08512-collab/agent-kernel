import React, { useState } from "react";
import { Check, Copy } from "lucide-react";

function splitFrontmatter(raw: string): {
  meta: Array<[string, string]>;
  body: string;
} {
  const norm = raw.replace(/\r\n/g, "\n");
  if (!norm.startsWith("---\n")) {
    return { meta: [], body: norm };
  }
  const endIdx = norm.indexOf("\n---", 4);
  if (endIdx === -1) {
    return { meta: [], body: norm };
  }
  const yamlBlock = norm.slice(4, endIdx);
  const rest = norm.slice(endIdx + 4).replace(/^\n/, "");
  const meta: Array<[string, string]> = [];
  for (const line of yamlBlock.split("\n")) {
    const t = line.trim();
    if (!t || t.startsWith("#")) continue;
    const colon = t.indexOf(":");
    if (colon > 0) {
      meta.push([t.slice(0, colon).trim(), t.slice(colon + 1).trim()]);
    }
  }
  return { meta, body: rest };
}

function parseTableRow(line: string): string[] {
  const trimmed = line.trim().replace(/^\|/, "").replace(/\|$/, "");
  return trimmed.split("|").map((c) => c.trim());
}

function isTableSeparator(line: string): boolean {
  const t = line.trim();
  if (!t.includes("|")) return false;
  return /^\|?[\s:-]+(\|[\s:-]+)+\|?$/.test(t);
}

function CodeBlock({ lang, code }: { lang?: string; code: string }) {
  const [copied, setCopied] = useState(false);
  return (
    <div className="my-3 overflow-hidden rounded-xl border border-hairline bg-inset">
      <div className="flex items-center justify-between border-b border-edge px-3 py-1 text-[11px] text-ink-tertiary">
        <span className="font-mono">{lang || "text"}</span>
        <button
          type="button"
          onClick={() => {
            void navigator.clipboard?.writeText(code);
            setCopied(true);
            setTimeout(() => setCopied(false), 1500);
          }}
          className="inline-flex cursor-pointer items-center gap-1 rounded px-1.5 py-0.5 hover:bg-raised-hover hover:text-ink"
        >
          {copied ? <Check className="h-3 w-3" /> : <Copy className="h-3 w-3" />}
          <span>{copied ? "Copied" : "Copy"}</span>
        </button>
      </div>
      <pre className="m-0 overflow-x-auto p-3.5 font-mono text-[12.5px] leading-6 text-ink">
        <code>{code}</code>
      </pre>
    </div>
  );
}

function renderInline(
  text: string,
  onNavigateRelPath?: (href: string) => void,
): React.ReactNode[] {
  const parts: React.ReactNode[] = [];
  const regex =
    /(`[^`]+`|\*\*[^*]+\*\*|\*[^*]+\*|\[([^\]]+)\]\(([^)]+)\))/g;
  let lastIndex = 0;
  let match: RegExpExecArray | null;
  let key = 0;

  while ((match = regex.exec(text)) !== null) {
    if (match.index > lastIndex) {
      parts.push(text.slice(lastIndex, match.index));
    }
    const token = match[0];
    if (token.startsWith("`") && token.endsWith("`")) {
      parts.push(
        <code
          key={key++}
          className="rounded bg-inset px-1.5 py-0.5 font-mono text-[0.9em] text-ink"
        >
          {token.slice(1, -1)}
        </code>,
      );
    } else if (token.startsWith("**") && token.endsWith("**")) {
      parts.push(
        <strong key={key++} className="font-semibold text-ink">
          {token.slice(2, -2)}
        </strong>,
      );
    } else if (token.startsWith("*") && token.endsWith("*")) {
      parts.push(
        <em key={key++} className="italic">
          {token.slice(1, -1)}
        </em>,
      );
    } else if (match[2] !== undefined && match[3] !== undefined) {
      const label = match[2];
      const href = match[3];
      if (href.startsWith("http://") || href.startsWith("https://")) {
        parts.push(
          <a
            key={key++}
            href={href}
            target="_blank"
            rel="noopener noreferrer"
            className="text-accent-text underline decoration-hairline underline-offset-2 hover:decoration-current"
          >
            {label}
          </a>,
        );
      } else if (onNavigateRelPath && href.endsWith(".md")) {
        parts.push(
          <button
            key={key++}
            type="button"
            onClick={() => onNavigateRelPath(href)}
            className="cursor-pointer text-accent-text underline decoration-hairline underline-offset-2 hover:decoration-current"
          >
            {label}
          </button>,
        );
      } else {
        parts.push(
          <span key={key++} className="text-accent-text">
            {label}
          </span>,
        );
      }
    }
    lastIndex = regex.lastIndex;
  }

  if (lastIndex < text.length) {
    parts.push(text.slice(lastIndex));
  }
  return parts;
}

export function MarkdownView({
  content,
  className = "",
  onNavigateRelPath,
}: {
  content: string;
  className?: string;
  onNavigateRelPath?: (href: string) => void;
}) {
  const { meta, body } = splitFrontmatter(content);
  const lines = body.split("\n");
  const blocks: React.ReactNode[] = [];
  let i = 0;
  let key = 0;

  while (i < lines.length) {
    const line = lines[i];

    // Strip pure HTML comments (e.g., PROMPT-INJECTION-FENCE) from visual reading view
    if (line.trim().startsWith("<!--") && line.trim().endsWith("-->")) {
      i++;
      continue;
    }

    if (line.startsWith("```")) {
      const lang = line.slice(3).trim();
      const codeLines: string[] = [];
      i++;
      while (i < lines.length && !lines[i].startsWith("```")) {
        codeLines.push(lines[i]);
        i++;
      }
      i++;
      blocks.push(<CodeBlock key={key++} lang={lang} code={codeLines.join("\n")} />);
      continue;
    }

    if (!line.trim()) {
      i++;
      continue;
    }

    if (/^---+$/.test(line.trim())) {
      blocks.push(<hr key={key++} className="my-5 border-edge" />);
      i++;
      continue;
    }

    // GFM Table
    if (
      line.includes("|") &&
      i + 1 < lines.length &&
      isTableSeparator(lines[i + 1])
    ) {
      const headers = parseTableRow(line);
      i += 2;
      const rows: string[][] = [];
      while (i < lines.length && lines[i].includes("|") && lines[i].trim() !== "") {
        rows.push(parseTableRow(lines[i]));
        i++;
      }
      blocks.push(
        <div
          key={key++}
          className="my-3 overflow-x-auto rounded-xl border border-hairline bg-composer"
        >
          <table className="w-full border-collapse text-left text-[13px]">
            <thead>
              <tr className="border-b border-hairline bg-panel">
                {headers.map((h, idx) => (
                  <th
                    key={idx}
                    className="px-3.5 py-2 font-semibold text-ink whitespace-nowrap"
                  >
                    {renderInline(h, onNavigateRelPath)}
                  </th>
                ))}
              </tr>
            </thead>
            <tbody>
              {rows.map((r, rIdx) => (
                <tr
                  key={rIdx}
                  className="border-b border-edge last:border-b-0 hover:bg-inset/50"
                >
                  {headers.map((_, cIdx) => (
                    <td key={cIdx} className="px-3.5 py-2 align-top text-ink-secondary">
                      {renderInline(r[cIdx] ?? "", onNavigateRelPath)}
                    </td>
                  ))}
                </tr>
              ))}
            </tbody>
          </table>
        </div>,
      );
      continue;
    }

    if (line.startsWith("### ")) {
      blocks.push(
        <h3
          key={key++}
          className="mt-5 mb-1.5 text-[15px] font-semibold tracking-[-0.01em] text-ink"
        >
          {renderInline(line.slice(4), onNavigateRelPath)}
        </h3>,
      );
      i++;
      continue;
    }
    if (line.startsWith("## ")) {
      blocks.push(
        <h2
          key={key++}
          className="mt-6 mb-2 border-b border-edge pb-1.5 text-[17px] font-semibold tracking-[-0.01em] text-ink"
        >
          {renderInline(line.slice(3), onNavigateRelPath)}
        </h2>,
      );
      i++;
      continue;
    }
    if (line.startsWith("# ")) {
      blocks.push(
        <h1
          key={key++}
          className="mt-2 mb-3 text-[20px] font-semibold tracking-[-0.015em] text-ink"
        >
          {renderInline(line.slice(2), onNavigateRelPath)}
        </h1>,
      );
      i++;
      continue;
    }

    if (line.startsWith("> ")) {
      const quoteLines: string[] = [];
      while (i < lines.length && lines[i].startsWith(">")) {
        quoteLines.push(lines[i].replace(/^>\s?/, ""));
        i++;
      }
      blocks.push(
        <blockquote
          key={key++}
          className="my-3 rounded-r-lg border-l-2 border-ink-tertiary bg-panel/70 px-3.5 py-2 text-[13px] leading-6 text-ink-secondary"
        >
          {renderInline(quoteLines.join("\n"), onNavigateRelPath)}
        </blockquote>,
      );
      continue;
    }

    if (/^[-*] /.test(line)) {
      const items: Array<{ checked?: boolean; text: string }> = [];
      while (i < lines.length && /^[-*] /.test(lines[i])) {
        const rawItem = lines[i].slice(2);
        if (rawItem.startsWith("[x] ") || rawItem.startsWith("[X] ")) {
          items.push({ checked: true, text: rawItem.slice(4) });
        } else if (rawItem.startsWith("[ ] ")) {
          items.push({ checked: false, text: rawItem.slice(4) });
        } else {
          items.push({ text: rawItem });
        }
        i++;
      }
      const isTask = items.some((it) => it.checked !== undefined);
      blocks.push(
        <ul
          key={key++}
          className={`my-2 space-y-1.5 ${isTask ? "list-none pl-1" : "list-disc pl-5"}`}
        >
          {items.map((item, idx) => (
            <li key={idx} className="leading-6 text-ink">
              {item.checked !== undefined ? (
                <span className="inline-flex items-start gap-2">
                  <input
                    type="checkbox"
                    checked={item.checked}
                    readOnly
                    className="mt-1.5 h-3.5 w-3.5 shrink-0"
                  />
                  <span>{renderInline(item.text, onNavigateRelPath)}</span>
                </span>
              ) : (
                renderInline(item.text, onNavigateRelPath)
              )}
            </li>
          ))}
        </ul>,
      );
      continue;
    }

    if (/^\d+\.\s/.test(line)) {
      const items: string[] = [];
      while (i < lines.length && /^\d+\.\s/.test(lines[i])) {
        items.push(lines[i].replace(/^\d+\.\s/, ""));
        i++;
      }
      blocks.push(
        <ol key={key++} className="my-2 list-decimal space-y-1.5 pl-5">
          {items.map((item, idx) => (
            <li key={idx} className="leading-6 text-ink">
              {renderInline(item, onNavigateRelPath)}
            </li>
          ))}
        </ol>,
      );
      continue;
    }

    const paraLines: string[] = [];
    while (
      i < lines.length &&
      lines[i].trim() !== "" &&
      !lines[i].startsWith("```") &&
      !lines[i].startsWith("#") &&
      !lines[i].startsWith(">") &&
      !/^[-*] /.test(lines[i]) &&
      !/^\d+\.\s/.test(lines[i]) &&
      !/^---+$/.test(lines[i].trim()) &&
      !(
        lines[i].includes("|") &&
        i + 1 < lines.length &&
        isTableSeparator(lines[i + 1])
      )
    ) {
      paraLines.push(lines[i]);
      i++;
    }
    blocks.push(
      <p key={key++} className="my-2 whitespace-pre-wrap break-words leading-6">
        {renderInline(paraLines.join("\n"), onNavigateRelPath)}
      </p>,
    );
  }

  return (
    <div className={`space-y-0.5 ${className}`}>
      {meta.length > 0 && (
        <div className="mb-4 flex flex-wrap gap-1.5 border-b border-edge pb-3">
          {meta.map(([k, v]) => (
            <span
              key={k}
              className="inline-flex items-center gap-1 rounded-full border border-hairline bg-panel px-2.5 py-0.5 text-[11.5px] text-ink-secondary"
            >
              <span className="font-mono text-ink-tertiary">{k}:</span>
              <span className="font-medium text-ink">{v}</span>
            </span>
          ))}
        </div>
      )}
      {blocks}
    </div>
  );
}
