import hljs from "highlight.js/lib/common";
import katex from "katex";
import "katex/dist/katex.min.css";

export function highlight(code: string, lang: string): string {
  if (!hljs.getLanguage(lang)) throw new Error("unknown_language");
  return hljs.highlight(code, { language: lang, ignoreIllegals: true }).value;
}

export function renderMath(source: string, display: boolean): string {
  return katex.renderToString(source, { displayMode: display, throwOnError: true, trust: false, maxExpand: 200 });
}

let sequence = 0;

export async function renderDiagram(source: string, dark: boolean): Promise<string> {
  const { default: mermaid } = await import("mermaid");
  mermaid.initialize({
    startOnLoad: false,
    securityLevel: "strict",
    suppressErrorRendering: true,
    theme: dark ? "dark" : "neutral",
    fontFamily: "inherit"
  });
  await mermaid.parse(source);
  sequence += 1;
  return (await mermaid.render(`diagram-${sequence}`, source)).svg;
}
