import { Fragment, type ReactNode } from "react";

export function fill(text: string, slots: Record<string, ReactNode>): ReactNode {
  return text
    .split(/\{(\w+)\}/)
    .map((part, i) => <Fragment key={i}>{i % 2 === 0 ? part : slots[part]}</Fragment>);
}
