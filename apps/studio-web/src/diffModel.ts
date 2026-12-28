export interface DiffLine {
  text: string;
  kind: "add" | "del" | "hunk" | "plain";
  line: number | null;
  oldLine: number | null;
}

export function parseDiff(text: string): DiffLine[] {
  let next: number | null = null;
  let old = 0;
  return text.replace(/\n$/, "").split("\n").map((raw) => {
    const hunk = /^@@ -(\d+)(?:,\d+)? \+(\d+)/.exec(raw);
    if (hunk) {
      old = Number(hunk[1]);
      next = Number(hunk[2]);
      return { text: raw, kind: "hunk", line: null, oldLine: null };
    }
    if (next === null || raw.startsWith("\\")) return { text: raw, kind: "plain", line: null, oldLine: null };
    if (raw.startsWith("-")) return { text: raw, kind: "del", line: null, oldLine: old++ };
    if (raw.startsWith("+")) return { text: raw, kind: "add", line: next++, oldLine: null };
    return { text: raw, kind: "plain", line: next++, oldLine: old++ };
  });
}

export interface SplitRow {
  full?: DiffLine;
  left?: DiffLine;
  right?: DiffLine;
}

export function pairLines(lines: DiffLine[]): SplitRow[] {
  const rows: SplitRow[] = [];
  let gone: DiffLine[] = [];
  let come: DiffLine[] = [];
  const flush = () => {
    for (let i = 0; i < Math.max(gone.length, come.length); i++) rows.push({ left: gone[i], right: come[i] });
    gone = [];
    come = [];
  };
  for (const l of lines) {
    if (l.kind === "del") gone.push(l);
    else if (l.kind === "add") come.push(l);
    else if (l.kind === "hunk") {
      flush();
      rows.push({ full: l });
    } else if (l.line !== null) {
      flush();
      rows.push({ left: { ...l, line: l.oldLine }, right: l });
    }
  }
  flush();
  return rows;
}
