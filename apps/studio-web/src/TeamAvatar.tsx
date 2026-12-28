import React from "react";
import { BotAvatar } from "./BotAvatar";
import type { BotProfile } from "./store";

const CORE = ["partner", "engineer", "researcher"];

export function TeamAvatar({
  roster,
  size,
  mode
}: {
  roster: BotProfile[];
  size: number;
  mode: "idle" | "happy" | "working";
}): React.ReactElement {
  const members = CORE.flatMap((id) => roster.filter((bot) => bot.id === id));
  const each = Math.round(size * 0.58);
  return (
    <span className="team-avatar" style={{ inlineSize: size, blockSize: size }} aria-hidden="true">
      {members.map((bot) => (
        <BotAvatar key={bot.id} botId={bot.id} appearance={bot.appearance} size={each} mode={mode} />
      ))}
    </span>
  );
}
