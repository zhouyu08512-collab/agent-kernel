import React, { useLayoutEffect, useRef } from "react";
import { createPortal } from "react-dom";

// The HTML top layer remains centered when the inspector or a drawer has overflow/containment.
export function DiveConsent({ children, onDismiss }: React.PropsWithChildren<{ onDismiss: () => void }>) {
  const ref = useRef<HTMLDialogElement>(null);
  useLayoutEffect(() => {
    const view = ref.current!;
    view.showModal();
    const choices = view.querySelectorAll("button");
    choices[choices.length - 1]?.focus();
    return () => view.close();
  }, []);
  return createPortal(
    <dialog className="dive-consent" ref={ref} aria-label="HyperDive" onCancel={(event) => {
      event.preventDefault();
      onDismiss();
    }}>{children}</dialog>, document.body
  );
}
