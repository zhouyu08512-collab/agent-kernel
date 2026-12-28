import { useEffect, useState } from "react";
import { studioStore } from "./store";

export interface PreviewTargetInfo {
  origin: string;
  base: string;
}

let cachedWorkspaceId = "";
let cachedTarget: PreviewTargetInfo | null = null;
let inflight: Promise<PreviewTargetInfo | null> | null = null;

function encodeWorkspacePath(path: string): string {
  return path.split("/").map(encodeURIComponent).join("/");
}

export function buildAuthorizedPreviewUrl(target: PreviewTargetInfo | null, relPath: string): string | null {
  if (!target?.base || !relPath) return null;
  const clean = relPath.replace(/^\/+/, "");
  return `${target.base}${encodeWorkspacePath(clean)}`;
}

export function usePreviewTarget(): PreviewTargetInfo | null {
  const wsId = studioStore.getSnapshot().activeWorkspaceId;
  const [target, setTarget] = useState<PreviewTargetInfo | null>(() =>
    wsId && cachedWorkspaceId === wsId ? cachedTarget : null
  );

  useEffect(() => {
    if (!wsId) return;
    if (cachedWorkspaceId === wsId && cachedTarget) {
      setTarget(cachedTarget);
      return;
    }
    let alive = true;
    if (!inflight || cachedWorkspaceId !== wsId) {
      cachedWorkspaceId = wsId;
      cachedTarget = null;
      inflight = studioStore
        .api<PreviewTargetInfo>("/api/preview/target")
        .then((res) => {
          if (cachedWorkspaceId === wsId) cachedTarget = res;
          return res;
        })
        .catch(() => null);
    }
    void inflight.then((res) => {
      if (alive) setTarget(res);
    });
    return () => {
      alive = false;
    };
  }, [wsId]);

  return target;
}
