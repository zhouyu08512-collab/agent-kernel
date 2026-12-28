import { useEffect } from "react";
import { studioStore } from "./store";

// Attachments sitting in an unsent draft are referenced nowhere on the server, so
// storage cleanup would see them as unused. Every open page reports the ids in its
// draft right away and then every 60s; the server forgets a report after 3 minutes,
// which covers pages that were closed. Drafts are not saved across reloads, so a
// closed page has no draft left to protect.

const REPORT_EVERY_MS = 60_000;
const clientId =
  typeof crypto !== "undefined" && "randomUUID" in crypto ? crypto.randomUUID() : `page-${Date.now()}-${Math.random()}`;
let current: string[] = [];

export function draftAttachmentIds(): string[] {
  return current;
}

function report(): void {
  void studioStore
    .api("/api/storage/in-use", {
      method: "POST",
      body: JSON.stringify({ client_id: clientId, attachment_ids: current })
    })
    .catch(() => undefined);
}

export function useReportDraftAttachments(ids: string[]): void {
  const key = ids.join(",");
  useEffect(() => {
    current = key ? key.split(",") : [];
    report();
    if (!key) return;
    const timer = window.setInterval(report, REPORT_EVERY_MS);
    return () => window.clearInterval(timer);
  }, [key]);
}
