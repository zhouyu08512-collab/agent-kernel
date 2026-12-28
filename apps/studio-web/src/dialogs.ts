import { RefObject, useEffect, useState } from "react";

function attachLightDismissFallback(dialog: HTMLDialogElement | null): () => void {
  if (!dialog || "closedBy" in HTMLDialogElement.prototype) {
    return () => {};
  }
  const isOutside = (e: PointerEvent) => {
    const r = dialog.getBoundingClientRect();
    return e.clientX < r.left || e.clientX > r.right || e.clientY < r.top || e.clientY > r.bottom;
  };
  let pressedOutside = false;
  const onDown = (e: PointerEvent) => {
    pressedOutside = isOutside(e);
  };
  const onUp = (e: PointerEvent) => {
    if (pressedOutside && isOutside(e)) {
      dialog.close();
    }
  };
  dialog.addEventListener("pointerdown", onDown);
  dialog.addEventListener("pointerup", onUp);
  return () => {
    dialog.removeEventListener("pointerdown", onDown);
    dialog.removeEventListener("pointerup", onUp);
  };
}

export function useLightDismissDialog(ref: RefObject<HTMLDialogElement | null>): void {
  useEffect(() => {
    const dialog = ref.current;
    const detach = attachLightDismissFallback(dialog);
    const onClose = () => {
      if (dialog) {
        dialog.returnValue = "";
      }
    };
    dialog?.addEventListener("close", onClose);
    return () => {
      detach();
      dialog?.removeEventListener("close", onClose);
    };
  }, [ref]);
}

export function useDialogOpen(ref: RefObject<HTMLDialogElement | null>): boolean {
  const [open, setOpen] = useState(false);
  useEffect(() => {
    const dialog = ref.current;
    if (!dialog) return;
    const sync = () => setOpen(dialog.open);
    const watcher = new MutationObserver(sync);
    watcher.observe(dialog, { attributes: true, attributeFilter: ["open"] });
    sync();
    return () => watcher.disconnect();
  }, [ref]);
  return open;
}

export const LIGHT_DISMISS = { closedby: "any" } as Record<string, string>;
