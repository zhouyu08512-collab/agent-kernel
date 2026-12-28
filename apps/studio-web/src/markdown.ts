import { Marked, type Token, type Tokens } from "marked";
import { say } from "./say.ts";

export type Inline =
  | { type: "text"; text: string }
  | { type: "code"; text: string }
  | { type: "math"; text: string; display: boolean }
  | { type: "break" }
  | { type: "strong" | "em" | "del"; children: Inline[] }
  | { type: "link"; href: string; children: Inline[] };

export interface ListItem {
  checked: boolean | null;
  children: Block[];
}

export type Block =
  | { type: "paragraph" | "tight"; children: Inline[] }
  | { type: "heading"; depth: number; children: Inline[] }
  | { type: "code"; text: string; lang: string }
  | { type: "math"; text: string }
  | { type: "quote"; children: Block[] }
  | { type: "list"; ordered: boolean; start: number; items: ListItem[] }
  | { type: "table"; align: Array<"left" | "right" | "center" | null>; header: Inline[][]; rows: Inline[][][] }
  | { type: "rule" };

const BLOCK_MATH = /^ {0,3}(?:\$\$([\s\S]+?)\$\$|\\\[([\s\S]+?)\\\])[ \t]*(?:\n+|$)/;
const INLINE_MATH = /^(?:\$\$([^\n]+?)\$\$|\\\(([^\n]+?)\\\)|\$(?!\s)((?:\\.|[^$\\\n])+?)(?<!\s)\$(?!\d))/;

const parser = new Marked({
  gfm: true,
  extensions: [
    {
      name: "blockMath",
      level: "block",
      start: (src) => src.search(/\$\$|\\\[/),
      tokenizer(src) {
        const m = BLOCK_MATH.exec(src);
        return m ? { type: "blockMath", raw: m[0], text: (m[1] ?? m[2]).trim() } : undefined;
      }
    },
    {
      name: "inlineMath",
      level: "inline",
      start: (src) => src.search(/\$|\\\(/),
      tokenizer(src) {
        const m = INLINE_MATH.exec(src);
        return m
          ? { type: "inlineMath", raw: m[0], text: (m[1] ?? m[2] ?? m[3]).trim(), display: m[1] !== undefined }
          : undefined;
      }
    }
  ]
});

const ENTITIES: Record<string, string> = { amp: "&", lt: "<", gt: ">", quot: '"', "#39": "'" };

function decode(text: string): string {
  return text.replace(/&(amp|lt|gt|quot|#39);/g, (_all, name: string) => ENTITIES[name]);
}

function toInline(tokens: Token[] | undefined): Inline[] {
  return (tokens ?? []).flatMap((token): Inline[] => {
    switch (token.type) {
      case "strong":
      case "em":
      case "del":
        return [{ type: token.type, children: toInline(token.tokens) }];
      case "codespan":
        return [{ type: "code", text: (token as Tokens.Codespan).text }];
      case "br":
        return [{ type: "break" }];
      case "link":
        return [{ type: "link", href: (token as Tokens.Link).href, children: toInline(token.tokens) }];
      case "image": {
        const image = token as Tokens.Image;
        return [{ type: "link", href: image.href, children: [{ type: "text", text: say("图片：{href}", { href: image.text || image.href }) }] }];
      }
      case "inlineMath": {
        const math = token as unknown as { text: string; display: boolean };
        return [{ type: "math", text: math.text, display: math.display }];
      }
      case "checkbox":
        return [];
      case "text":
      case "escape":
        return token.type === "text" && token.tokens
          ? toInline(token.tokens)
          : [{ type: "text", text: decode((token as Tokens.Text).text) }];
      default:
        return [{ type: "text", text: token.raw }];
    }
  });
}

function toBlocks(tokens: Token[]): Block[] {
  return tokens.flatMap((token): Block[] => {
    switch (token.type) {
      case "space":
      case "def":
      case "checkbox":
        return [];
      case "heading":
        return [{ type: "heading", depth: (token as Tokens.Heading).depth, children: toInline(token.tokens) }];
      case "paragraph":
        return [{ type: "paragraph", children: toInline(token.tokens) }];
      case "text":
        return [{ type: "tight", children: toInline(token.tokens ?? [token]) }];
      case "code": {
        const code = token as Tokens.Code;
        return [{ type: "code", text: code.text, lang: (code.lang ?? "").trim().split(/\s+/)[0].toLowerCase() }];
      }
      case "blockMath":
        return [{ type: "math", text: (token as unknown as { text: string }).text }];
      case "blockquote":
        return [{ type: "quote", children: toBlocks(token.tokens ?? []) }];
      case "hr":
        return [{ type: "rule" }];
      case "list": {
        const list = token as Tokens.List;
        return [
          {
            type: "list",
            ordered: list.ordered,
            start: typeof list.start === "number" ? list.start : 1,
            items: list.items.map((item) => ({
              checked: item.task ? Boolean(item.checked) : null,
              children: toBlocks(item.tokens)
            }))
          }
        ];
      }
      case "table": {
        const table = token as Tokens.Table;
        return [
          {
            type: "table",
            align: table.align,
            header: table.header.map((cell) => toInline(cell.tokens)),
            rows: table.rows.map((row) => row.map((cell) => toInline(cell.tokens)))
          }
        ];
      }
      default:
        return [{ type: "paragraph", children: [{ type: "text", text: token.raw }] }];
    }
  });
}

export function parseMarkdown(text: string): Block[] {
  return toBlocks(parser.lexer(text));
}

export type LinkTarget =
  | { kind: "external"; url: string; host: string }
  | { kind: "local" }
  | { kind: "blocked" };

export function linkTarget(href: string): LinkTarget {
  if (/^[a-z][a-z\d+.-]*:/i.test(href)) {
    try {
      const url = new URL(href);
      const allowed = url.protocol === "https:" || url.protocol === "http:";
      return allowed ? { kind: "external", url: url.href, host: url.host } : { kind: "blocked" };
    } catch (_e) {
      return { kind: "blocked" };
    }
  }
  return href.startsWith("//") ? { kind: "blocked" } : { kind: "local" };
}
