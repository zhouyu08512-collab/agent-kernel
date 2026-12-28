import { useEffect, useMemo, useState } from "react";
import { studioStore, type McpConfirmation } from "./store.ts";
import { mergePending } from "./mcpMerge.ts";

// Confirmation cards arrive by push only; after a reload or reconnect the
// still-answerable ones are re-read from the server. The server lists only
// unexpired, unanswered tickets of non-revoked upstreams and re-checks both
// on confirm. Answering commits a new pushed array, which triggers a re-read,
// so answered server-only cards disappear too, so a stale card can never be approved.
export function useMcpPending(pushed: McpConfirmation[], connected: boolean): McpConfirmation[] {
  const [server, setServer] = useState<McpConfirmation[]>([]);
  useEffect(() => {
    if (!connected) return;
    let live = true;
    studioStore
      .api<{ confirmations?: McpConfirmation[] }>("/api/mcp/confirmations")
      .then((res) => live && setServer(res.confirmations ?? []))
      .catch(() => undefined);
    return () => {
      live = false;
    };
  }, [connected, pushed]);
  return useMemo(() => mergePending(server, pushed, Date.now()), [server, pushed]);
}
