import React, { useMemo, useState } from "react";
import {
  AlertCircle,
  AlertTriangle,
  Check,
  Clock,
  Copy,
  Info,
  Lightbulb,
  Minus,
  OctagonAlert,
} from "lucide-react";

type TaskStatus = "done" | "todo" | "doing" | "cancelled";
type TableAlign = "left" | "center" | "right";
type CalloutKind = "NOTE" | "TIP" | "IMPORTANT" | "WARNING" | "CAUTION";

interface ListItemNode {
  indent: number;
  ordered: boolean;
  marker: string;
  taskStatus?: TaskStatus;
  taskIndex?: number;
  text: string;
}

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

/**
 * Stateful GFM table row parser: ignores pipes `|` inside inline `` `...` `` code spans
 * and respects escaped `\|` sequences so regexes like `` `^(blake3|sha256)$` `` never split columns.
 */
function parseTableRow(line: string): string[] {
  const trimmed = line.trim();
  const cells: string[] = [];
  let cur = "";
  let inBacktick = false;
  let tickFenceLen = 0;

  for (let idx = 0; idx < trimmed.length; idx++) {
    const ch = trimmed[idx];
    if (ch === "\\" && idx + 1 < trimmed.length && trimmed[idx + 1] === "|") {
      cur += "|";
      idx++;
      continue;
    }
    if (ch === "`") {
      let run = 1;
      while (idx + run < trimmed.length && trimmed[idx + run] === "`") {
        run++;
      }
      cur += "`".repeat(run);
      idx += run - 1;
      if (!inBacktick) {
        inBacktick = true;
        tickFenceLen = run;
      } else if (run === tickFenceLen) {
        inBacktick = false;
        tickFenceLen = 0;
      }
      continue;
    }
    if (ch === "|" && !inBacktick) {
      cells.push(cur.trim());
      cur = "";
      continue;
    }
    cur += ch;
  }
  cells.push(cur.trim());

  if (trimmed.startsWith("|") && cells.length > 0 && cells[0] === "") {
    cells.shift();
  }
  if (trimmed.endsWith("|") && cells.length > 0 && cells[cells.length - 1] === "") {
    cells.pop();
  }
  return cells;
}

function isTableSeparator(line: string): boolean {
  const t = line.trim();
  if (!t.includes("|")) return false;
  const cells = parseTableRow(t);
  return (
    cells.length >= 1 &&
    cells.every((c) => /^:?-{2,}:?$/.test(c.replace(/\s+/g, "")))
  );
}

function parseTableAlignments(line: string): TableAlign[] {
  return parseTableRow(line).map((cell) => {
    const c = cell.replace(/\s+/g, "");
    if (c.startsWith(":") && c.endsWith(":")) return "center";
    if (c.endsWith(":")) return "right";
    return "left";
  });
}

function tokenizeCodeLine(line: string, lang: string): React.ReactNode {
  const lowLang = lang.toLowerCase();
  if (lowLang === "diff" || lowLang === "patch") {
    if (line.startsWith("+") && !line.startsWith("+++")) {
      return <span className="text-success">{line}</span>;
    }
    if (line.startsWith("-") && !line.startsWith("---")) {
      return <span className="text-danger">{line}</span>;
    }
    if (line.startsWith("@@")) {
      return <span className="font-semibold text-accent-text">{line}</span>;
    }
    return line;
  }

  const trimmed = line.trimStart();
  if (
    trimmed.startsWith("//") ||
    trimmed.startsWith("#!") ||
    ((lowLang === "py" ||
      lowLang === "python" ||
      lowLang === "sh" ||
      lowLang === "bash" ||
      lowLang === "zsh" ||
      lowLang === "yaml" ||
      lowLang === "yml" ||
      lowLang === "toml") &&
      trimmed.startsWith("#"))
  ) {
    return <span style={{ color: "var(--ak-syn-com)" }}>{line}</span>;
  }

  const tokenRegex =
    /("(?:\\.|[^"\\])*"\s*:|"(?:\\.|[^"\\])*"|'(?:\\.|[^'\\])*'|\/\/.*$|\b(?:true|false|null|None|Some|Ok|Err|fn|pub|let|const|var|async|await|return|import|from|export|function|type|interface|struct|enum|impl|match|if|else|for|while|use|mod|def|class)\b|\b-?\d+(?:\.\d+)?\b)/g;

  const nodes: React.ReactNode[] = [];
  let last = 0;
  let m: RegExpExecArray | null;
  let k = 0;

  while ((m = tokenRegex.exec(line)) !== null) {
    if (m.index > last) {
      nodes.push(line.slice(last, m.index));
    }
    const tok = m[0];
    if (tok.startsWith("//")) {
      nodes.push(
        <span key={k++} style={{ color: "var(--ak-syn-com)" }}>
          {tok}
        </span>,
      );
    } else if (tok.startsWith('"') && tok.endsWith(":")) {
      const colonIdx = tok.lastIndexOf(":");
      nodes.push(
        <span key={k++} style={{ color: "var(--ak-syn-key)" }}>
          {tok.slice(0, colonIdx)}
        </span>,
      );
      nodes.push(tok.slice(colonIdx));
    } else if (tok.startsWith('"') || tok.startsWith("'")) {
      nodes.push(
        <span key={k++} style={{ color: "var(--ak-syn-str)" }}>
          {tok}
        </span>,
      );
    } else if (/^-?\d/.test(tok)) {
      nodes.push(
        <span key={k++} style={{ color: "var(--ak-syn-num)" }}>
          {tok}
        </span>,
      );
    } else {
      nodes.push(
        <span key={k++} className="font-medium" style={{ color: "var(--ak-syn-kw)" }}>
          {tok}
        </span>,
      );
    }
    last = tokenRegex.lastIndex;
  }

  if (last < line.length) {
    nodes.push(line.slice(last));
  }
  return nodes.length > 0 ? nodes : " ";
}

function CodeBlock({ lang, code }: { lang?: string; code: string }) {
  const [copied, setCopied] = useState(false);
  const lines = code.split("\n");
  const displayLang = lang?.trim() || "text";
  return (
    <div className="my-3.5 overflow-hidden rounded-xl border border-hairline bg-inset shadow-[0_1px_2px_rgb(0_0_0/0.03)]">
      <div className="flex select-none items-center justify-between border-b border-edge bg-panel/70 px-3.5 py-1.5 text-[11px] text-ink-tertiary">
        <div className="flex items-center gap-2">
          <span className="font-mono font-medium uppercase tracking-wide text-ink-secondary">
            {displayLang}
          </span>
          <span className="tabular-nums opacity-70">{lines.length}L</span>
        </div>
        <button
          type="button"
          onClick={() => {
            void navigator.clipboard?.writeText(code);
            setCopied(true);
            setTimeout(() => setCopied(false), 1500);
          }}
          className="inline-flex cursor-pointer items-center gap-1 rounded-md px-2 py-0.5 text-ink-secondary hover:bg-raised-hover hover:text-ink"
        >
          {copied ? <Check className="h-3 w-3 text-success" /> : <Copy className="h-3 w-3" />}
          <span>{copied ? "Copied" : "Copy"}</span>
        </button>
      </div>
      <pre className="m-0 overflow-x-auto px-4 py-3 font-mono text-[12.5px] leading-[1.65] text-ink">
        <code>
          {lines.map((ln, idx) => (
            <div key={idx} className="min-h-[1.65em] whitespace-pre">
              {tokenizeCodeLine(ln, displayLang)}
            </div>
          ))}
        </code>
      </pre>
    </div>
  );
}

function renderInline(
  text: string,
  onNavigateRelPath?: (href: string) => void,
  inverted?: boolean,
): React.ReactNode[] {
  const parts: React.ReactNode[] = [];
  const regex =
    /(`[^`]+`|\*\*\*[^*]+\*\*\*|\*\*[^*]+\*\*|__[^_]+__|~~[^~]+~~|\*[^*\n]+\*|(?<![A-Za-z0-9_])_[^_\n]+_(?![A-Za-z0-9_])|\[([^\]]+)\]\(([^)]+)\)|\[(P[0-2])\]|(✅|❌|⚠️))/g;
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
          style={
            inverted
              ? undefined
              : {
                  backgroundColor: "var(--ak-code-bg)",
                  color: "var(--ak-code-ink)",
                  borderColor: "var(--ak-code-border)",
                }
          }
          className={`rounded-md border px-1.5 py-[1px] font-mono text-[0.875em] font-medium ${
            inverted ? "border-white/20 bg-white/15 text-user-ink" : ""
          }`}
        >
          {token.slice(1, -1)}
        </code>,
      );
    } else if (token.startsWith("***") && token.endsWith("***")) {
      parts.push(
        <strong
          key={key++}
          className={`font-semibold italic ${inverted ? "text-user-ink" : "text-ink"}`}
        >
          {renderInline(token.slice(3, -3), onNavigateRelPath, inverted)}
        </strong>,
      );
    } else if (
      (token.startsWith("**") && token.endsWith("**")) ||
      (token.startsWith("__") && token.endsWith("__"))
    ) {
      parts.push(
        <strong
          key={key++}
          className={`font-semibold ${inverted ? "text-user-ink" : "text-ink"}`}
        >
          {renderInline(token.slice(2, -2), onNavigateRelPath, inverted)}
        </strong>,
      );
    } else if (token.startsWith("~~") && token.endsWith("~~")) {
      parts.push(
        <del
          key={key++}
          className={inverted ? "opacity-70 line-through" : "text-ink-tertiary line-through"}
        >
          {renderInline(token.slice(2, -2), onNavigateRelPath, inverted)}
        </del>,
      );
    } else if (
      (token.startsWith("*") && token.endsWith("*")) ||
      (token.startsWith("_") && token.endsWith("_"))
    ) {
      parts.push(
        <em
          key={key++}
          className={inverted ? "italic opacity-90" : "italic text-ink-secondary"}
        >
          {renderInline(token.slice(1, -1), onNavigateRelPath, inverted)}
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
            className="font-medium text-accent-text underline decoration-accent/40 underline-offset-2 hover:decoration-current"
          >
            {label}
          </a>,
        );
      } else if (onNavigateRelPath && /\.mdx?(?:#.*)?$/i.test(href)) {
        parts.push(
          <button
            key={key++}
            type="button"
            onClick={() => onNavigateRelPath(href)}
            className="cursor-pointer font-medium text-accent-text underline decoration-accent/40 underline-offset-2 hover:decoration-current"
          >
            {label}
          </button>,
        );
      } else {
        parts.push(
          <span key={key++} className="font-medium text-accent-text">
            {label}
          </span>,
        );
      }
    } else if (match[4] !== undefined) {
      const sev = match[4];
      const badgeCls =
        sev === "P0"
          ? "border-danger/35 bg-danger/12 text-danger"
          : sev === "P1"
            ? "border-warning/35 bg-warning/12 text-warning"
            : "border-accent/35 bg-accent/12 text-accent-text";
      parts.push(
        <span
          key={key++}
          className={`inline-flex items-center rounded-md border px-1.5 py-[1px] font-mono text-[11px] font-semibold leading-tight ${badgeCls}`}
        >
          {sev}
        </span>,
      );
    } else if (match[5] !== undefined) {
      const sym = match[5];
      parts.push(
        <span key={key++} className="inline-block align-middle">
          {sym}
        </span>,
      );
    }
    lastIndex = regex.lastIndex;
  }

  if (lastIndex < text.length) {
    parts.push(text.slice(lastIndex));
  }
  return parts;
}

function parseListLine(line: string): Omit<ListItemNode, "taskIndex"> | null {
  const m = /^(\s*)([-*]|\d+\.)\s+(.*)$/.exec(line);
  if (!m) return null;
  const indent = Math.floor(m[1].replace(/\t/g, "  ").length / 2);
  const ordered = /^\d+\.$/.test(m[2]);
  const marker = ordered ? m[2] : "•";
  const rawBody = m[3];

  const taskMatch = /^\[(x|X| |\/|-)\]\s+(.*)$/.exec(rawBody);
  if (taskMatch) {
    const mark = taskMatch[1];
    const taskStatus: TaskStatus =
      mark === "x" || mark === "X"
        ? "done"
        : mark === "/"
          ? "doing"
          : mark === "-"
            ? "cancelled"
            : "todo";
    return { indent, ordered, marker, taskStatus, text: taskMatch[2] };
  }
  return { indent, ordered, marker, text: rawBody };
}

function frontmatterPillTone(key: string, val: string): string {
  const lk = key.toLowerCase();
  const lv = val.toLowerCase();
  if (lk === "status") {
    if (lv.includes("done") || lv.includes("complete") || lv.includes("approved") || lv.includes("active")) {
      return "border-success/35 bg-success/10 text-success";
    }
    if (lv.includes("progress") || lv.includes("running") || lv.includes("draft")) {
      return "border-accent/35 bg-accent/10 text-accent-text";
    }
    if (lv.includes("block") || lv.includes("fail")) {
      return "border-danger/35 bg-danger/10 text-danger";
    }
    if (lv.includes("plan") || lv.includes("pending")) {
      return "border-warning/35 bg-warning/10 text-warning";
    }
  }
  return "border-hairline bg-panel text-ink";
}

function CalloutCard({
  kind,
  lines,
  onNavigateRelPath,
}: {
  kind: CalloutKind;
  lines: string[];
  onNavigateRelPath?: (href: string) => void;
}) {
  const meta: Record<
    CalloutKind,
    { colorVar: string; label: string; icon: React.ReactNode }
  > = {
    NOTE: {
      colorVar: "var(--ak-callout-note)",
      label: "Note",
      icon: <Info className="h-4 w-4 shrink-0" />,
    },
    TIP: {
      colorVar: "var(--ak-callout-tip)",
      label: "Tip",
      icon: <Lightbulb className="h-4 w-4 shrink-0" />,
    },
    IMPORTANT: {
      colorVar: "var(--ak-callout-important)",
      label: "Important",
      icon: <AlertCircle className="h-4 w-4 shrink-0" />,
    },
    WARNING: {
      colorVar: "var(--ak-callout-warn)",
      label: "Warning",
      icon: <AlertTriangle className="h-4 w-4 shrink-0" />,
    },
    CAUTION: {
      colorVar: "var(--ak-callout-danger)",
      label: "Caution",
      icon: <OctagonAlert className="h-4 w-4 shrink-0" />,
    },
  };
  const cfg = meta[kind];
  return (
    <div
      style={{
        borderLeftColor: cfg.colorVar,
        backgroundColor: `color-mix(in srgb, ${cfg.colorVar} 8%, transparent)`,
      }}
      className="my-3.5 rounded-r-xl border border-hairline border-l-[3.5px] px-4 py-3 text-[13.5px] leading-[1.65]"
    >
      <div
        style={{ color: cfg.colorVar }}
        className="mb-1 flex items-center gap-1.5 text-[12px] font-semibold uppercase tracking-wide"
      >
        {cfg.icon}
        <span>{cfg.label}</span>
      </div>
      <div className="space-y-1 text-ink-secondary">
        {lines.map((ln, idx) => (
          <p key={idx} className="m-0 break-words">
            {renderInline(ln, onNavigateRelPath)}
          </p>
        ))}
      </div>
    </div>
  );
}

export function MarkdownView({
  content,
  className = "",
  onNavigateRelPath,
  showTaskSummary = true,
  inverted = false,
}: {
  content: string;
  className?: string;
  onNavigateRelPath?: (href: string) => void;
  showTaskSummary?: boolean;
  inverted?: boolean;
}) {
  const proseInk = inverted ? "text-user-ink" : "text-ink";
  const mutedInk = inverted ? "text-user-ink/80" : "text-ink-secondary";
  const { meta, body } = useMemo(() => splitFrontmatter(content), [content]);

  // Local reading-session checkbox toggles reset whenever document content changes
  const [taskOverrides, setTaskOverrides] = useState<{
    source: string;
    map: Record<number, TaskStatus>;
  }>({ source: content, map: {} });

  const activeOverrides =
    taskOverrides.source === content ? taskOverrides.map : {};

  const toggleTask = (idx: number, current: TaskStatus) => {
    const next: TaskStatus = current === "done" ? "todo" : "done";
    setTaskOverrides((prev) => ({
      source: content,
      map: {
        ...(prev.source === content ? prev.map : {}),
        [idx]: next,
      },
    }));
  };

  const lines = body.split("\n");
  const blocks: React.ReactNode[] = [];
  const taskTotals = { total: 0, done: 0, remaining: 0 };
  let i = 0;
  let key = 0;
  let nextTaskIdx = 0;

  while (i < lines.length) {
    const line = lines[i];

    // Strip HTML comments (e.g. PROMPT-INJECTION-FENCE) from visual reading view
    if (line.trim().startsWith("<!--") && line.trim().endsWith("-->")) {
      i++;
      continue;
    }

    if (line.startsWith("```")) {
      const codeLang = line.slice(3).trim();
      const codeLines: string[] = [];
      i++;
      while (i < lines.length && !lines[i].startsWith("```")) {
        codeLines.push(lines[i]);
        i++;
      }
      i++;
      blocks.push(<CodeBlock key={key++} lang={codeLang} code={codeLines.join("\n")} />);
      continue;
    }

    if (!line.trim()) {
      i++;
      continue;
    }

    if (/^(?:-{3,}|\*{3,}|_{3,})$/.test(line.trim())) {
      blocks.push(<hr key={key++} className="my-6 border-edge" />);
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
      const alignments = parseTableAlignments(lines[i + 1]);
      i += 2;
      const rows: string[][] = [];
      while (i < lines.length && lines[i].includes("|") && lines[i].trim() !== "") {
        rows.push(parseTableRow(lines[i]));
        i++;
      }
      blocks.push(
        <div
          key={key++}
          className="my-4 overflow-x-auto rounded-xl border border-hairline bg-composer shadow-[0_1px_2px_rgb(0_0_0/0.03)]"
        >
          <table className="w-full border-collapse text-[13px] leading-[1.6]">
            <thead>
              <tr className="border-b border-hairline bg-panel">
                {headers.map((h, idx) => {
                  const align = alignments[idx] ?? "left";
                  const alignCls =
                    align === "center"
                      ? "text-center"
                      : align === "right"
                        ? "text-right"
                        : "text-left";
                  return (
                    <th
                      key={idx}
                      className={`px-3.5 py-2.5 font-semibold text-ink ${alignCls}`}
                    >
                      {renderInline(h, onNavigateRelPath)}
                    </th>
                  );
                })}
              </tr>
            </thead>
            <tbody>
              {rows.map((r, rIdx) => (
                <tr
                  key={rIdx}
                  className="border-b border-edge last:border-b-0 even:bg-inset/25 hover:bg-inset/60"
                >
                  {headers.map((_, cIdx) => {
                    const align = alignments[cIdx] ?? "left";
                    const alignCls =
                      align === "center"
                        ? "text-center"
                        : align === "right"
                          ? "text-right"
                          : "text-left";
                    return (
                      <td
                        key={cIdx}
                        className={`px-3.5 py-2.5 align-top text-ink-secondary ${alignCls}`}
                      >
                        {renderInline(r[cIdx] ?? "", onNavigateRelPath)}
                      </td>
                    );
                  })}
                </tr>
              ))}
            </tbody>
          </table>
        </div>,
      );
      continue;
    }

    // Headings h1 - h6
    const headingMatch = /^(#{1,6})\s+(.+)$/.exec(line);
    if (headingMatch) {
      const level = headingMatch[1].length;
      const text = headingMatch[2];
      const inline = renderInline(text, onNavigateRelPath);
      if (level === 1) {
        blocks.push(
          <h1
            key={key++}
            className="mt-3 mb-3.5 border-b border-edge pb-2 text-[21px] font-bold leading-[1.3] tracking-[-0.02em] text-ink"
          >
            {inline}
          </h1>,
        );
      } else if (level === 2) {
        blocks.push(
          <h2
            key={key++}
            className="mt-7 mb-2.5 border-b border-edge pb-1.5 text-[17.5px] font-semibold leading-[1.35] tracking-[-0.015em] text-ink"
          >
            {inline}
          </h2>,
        );
      } else if (level === 3) {
        blocks.push(
          <h3
            key={key++}
            className="mt-5 mb-2 text-[15px] font-semibold leading-[1.4] tracking-[-0.01em] text-ink"
          >
            {inline}
          </h3>,
        );
      } else if (level === 4) {
        blocks.push(
          <h4
            key={key++}
            className="mt-4 mb-1.5 text-[14px] font-semibold leading-[1.45] text-ink"
          >
            {inline}
          </h4>,
        );
      } else if (level === 5) {
        blocks.push(
          <h5
            key={key++}
            className="mt-3.5 mb-1 text-[13px] font-semibold uppercase tracking-[0.02em] text-ink-secondary"
          >
            {inline}
          </h5>,
        );
      } else {
        blocks.push(
          <h6
            key={key++}
            className="mt-3 mb-1 text-[12.5px] font-semibold text-ink-tertiary"
          >
            {inline}
          </h6>,
        );
      }
      i++;
      continue;
    }

    // Blockquotes & GitHub Callouts (> [!NOTE] etc.)
    if (line.startsWith(">")) {
      const quoteLines: string[] = [];
      while (i < lines.length && lines[i].startsWith(">")) {
        quoteLines.push(lines[i].replace(/^>\s?/, ""));
        i++;
      }
      const calloutMatch =
        quoteLines.length > 0
          ? /^\[!(NOTE|TIP|IMPORTANT|WARNING|CAUTION)\]\s*(.*)$/i.exec(
              quoteLines[0].trim(),
            )
          : null;
      if (calloutMatch) {
        const kind = calloutMatch[1].toUpperCase() as CalloutKind;
        const firstRest = calloutMatch[2].trim();
        const bodyLines = [
          ...(firstRest ? [firstRest] : []),
          ...quoteLines.slice(1).filter((l) => l.trim().length > 0),
        ];
        blocks.push(
          <CalloutCard
            key={key++}
            kind={kind}
            lines={bodyLines}
            onNavigateRelPath={onNavigateRelPath}
          />,
        );
      } else {
        blocks.push(
          <blockquote
            key={key++}
            className="my-3.5 space-y-1 rounded-r-xl border-l-[3px] border-ink-tertiary/55 bg-panel/65 px-4 py-2.5 text-[13.5px] leading-[1.65] text-ink-secondary"
          >
            {quoteLines.map((ql, qIdx) => (
              <p key={qIdx} className="m-0 break-words">
                {renderInline(ql, onNavigateRelPath)}
              </p>
            ))}
          </blockquote>,
        );
      }
      continue;
    }

    // Bullet / Ordered / Task Lists (supports indented nesting)
    const firstListItem = parseListLine(line);
    if (firstListItem) {
      const listNodes: ListItemNode[] = [];
      while (i < lines.length) {
        const parsed = parseListLine(lines[i]);
        if (!parsed) break;
        const taskIndex =
          parsed.taskStatus !== undefined ? nextTaskIdx++ : undefined;
        if (taskIndex !== undefined) {
          const effStatus = activeOverrides[taskIndex] ?? parsed.taskStatus!;
          taskTotals.total += 1;
          if (effStatus === "done") taskTotals.done += 1;
          else if (effStatus === "todo" || effStatus === "doing") {
            taskTotals.remaining += 1;
          }
        }
        listNodes.push({ ...parsed, taskIndex });
        i++;
      }
      const hasTasks = listNodes.some((n) => n.taskStatus !== undefined);
      blocks.push(
        <ul
          key={key++}
          className={`my-2.5 space-y-1.5 ${
            hasTasks ? "list-none pl-0.5" : "list-none pl-0"
          }`}
        >
          {listNodes.map((item, idx) => {
            const marginLeft = Math.min(item.indent, 4) * 18;
            if (item.taskStatus !== undefined && item.taskIndex !== undefined) {
              const effective = activeOverrides[item.taskIndex] ?? item.taskStatus;
              const isDone = effective === "done";
              const isDoing = effective === "doing";
              const isCancelled = effective === "cancelled";

              return (
                <li
                  key={idx}
                  style={{ marginLeft }}
                  className="flex items-start gap-2.5 leading-[1.65]"
                >
                  <button
                    type="button"
                    role="checkbox"
                    aria-checked={isDone}
                    onClick={() => toggleTask(item.taskIndex!, effective)}
                    className={`mt-[4px] flex h-4 w-4 shrink-0 cursor-pointer items-center justify-center rounded-[5px] border transition-colors ${
                      isDone
                        ? "border-success bg-success text-white"
                        : isDoing
                          ? "border-warning bg-warning/15 text-warning"
                          : isCancelled
                            ? "border-hairline bg-inset text-ink-tertiary"
                            : "border-ink-tertiary bg-composer hover:border-accent"
                    }`}
                  >
                    {isDone && <Check className="h-3 w-3 stroke-[2.75]" />}
                    {isDoing && <Clock className="h-2.5 w-2.5" />}
                    {isCancelled && <Minus className="h-3 w-3" />}
                  </button>
                  <span
                    className={`min-w-0 flex-1 break-words ${
                      isDone
                        ? mutedInk
                        : isCancelled
                          ? "text-ink-tertiary line-through"
                          : proseInk
                    }`}
                  >
                    {renderInline(item.text, onNavigateRelPath, inverted)}
                  </span>
                </li>
              );
            }

            return (
              <li
                key={idx}
                style={{ marginLeft }}
                className={`flex items-start gap-2.5 leading-[1.68] ${proseInk}`}
              >
                <span
                  className={`mt-[1px] min-w-[16px] shrink-0 select-none text-right text-[12px] font-medium ${
                    inverted ? "text-user-ink/70" : "text-ink-tertiary"
                  }`}
                >
                  {item.marker}
                </span>
                <span className="min-w-0 flex-1 break-words">
                  {renderInline(item.text, onNavigateRelPath, inverted)}
                </span>
              </li>
            );
          })}
        </ul>,
      );
      continue;
    }

    // Paragraph lines
    const paraLines: string[] = [];
    while (
      i < lines.length &&
      lines[i].trim() !== "" &&
      !lines[i].startsWith("```") &&
      !/^#{1,6}\s+/.test(lines[i]) &&
      !lines[i].startsWith(">") &&
      !parseListLine(lines[i]) &&
      !/^(?:-{3,}|\*{3,}|_{3,})$/.test(lines[i].trim()) &&
      !(
        lines[i].includes("|") &&
        i + 1 < lines.length &&
        isTableSeparator(lines[i + 1])
      )
    ) {
      paraLines.push(lines[i]);
      i++;
    }
    if (paraLines.length > 0) {
      blocks.push(
        <p
          key={key++}
          className={`my-2.5 whitespace-pre-wrap break-words leading-[1.7] ${proseInk}`}
        >
          {renderInline(paraLines.join("\n"), onNavigateRelPath, inverted)}
        </p>,
      );
    } else {
      // Safeguard against unmatched marker loops
      i++;
    }
  }

  const pctDone =
    taskTotals.total > 0
      ? Math.round((taskTotals.done / taskTotals.total) * 100)
      : 0;

  return (
    <div className={`space-y-0.5 text-[14px] ${className}`}>
      {meta.length > 0 && (
        <div className="mb-4 flex flex-wrap gap-1.5 border-b border-edge pb-3.5">
          {meta.map(([k, v]) => (
            <span
              key={k}
              className={`inline-flex items-center gap-1.5 rounded-full border px-2.5 py-0.5 text-[11.5px] ${frontmatterPillTone(
                k,
                v,
              )}`}
            >
              <span className="font-mono opacity-65">{k}:</span>
              <span className="font-medium">{v}</span>
            </span>
          ))}
        </div>
      )}

      {showTaskSummary && taskTotals.total > 0 && (
        <div className="mb-4 flex flex-wrap items-center justify-between gap-3 rounded-xl border border-hairline bg-panel px-3.5 py-2.5 text-[12px]">
          <div className="flex items-center gap-3">
            <span className="inline-flex items-center gap-1.5 font-medium text-success">
              <span className="flex h-4 w-4 items-center justify-center rounded-[4px] bg-success text-white">
                <Check className="h-2.5 w-2.5 stroke-[2.75]" />
              </span>
              <span>已完成 {taskTotals.done}</span>
            </span>
            <span className="text-ink-tertiary">·</span>
            <span className="inline-flex items-center gap-1.5 font-medium text-ink-secondary">
              <span className="h-3.5 w-3.5 rounded-[4px] border-[1.5px] border-ink-tertiary bg-composer" />
              <span>未完成 {taskTotals.remaining}</span>
            </span>
          </div>
          <div className="flex items-center gap-2">
            <div className="h-1.5 w-24 overflow-hidden rounded-full bg-control">
              <div
                className="h-full rounded-full bg-success transition-[width] duration-200"
                style={{ width: `${pctDone}%` }}
              />
            </div>
            <span className="font-mono text-[11px] font-medium tabular-nums text-ink-secondary">
              {pctDone}% ({taskTotals.done}/{taskTotals.total})
            </span>
          </div>
        </div>
      )}

      {blocks}
    </div>
  );
}
