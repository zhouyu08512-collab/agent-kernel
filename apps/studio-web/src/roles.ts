import { say } from "./say.ts";

export function roleWritesFiles(roleId: string): boolean {
  return roleId === "partner" || roleId === "designer" || roleId === "engineer";
}

export function routeSourceLabel(raw?: string): string {
  switch (raw) {
    case "direct_channel":
      return say("私聊频道");
    case "explicit":
      return say("你指定");
    case "owner":
      return say("延续当前负责人");
    case "team_default":
      return say("默认负责人");
    default:
      return raw || say("默认负责人");
  }
}
