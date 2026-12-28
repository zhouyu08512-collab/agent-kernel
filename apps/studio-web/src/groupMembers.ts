// RATIONALE: the owner leads, then bots in order of first reply, so the stack stays stable while a reply streams.
export function groupMembers(ownerId: string | undefined, replyBotIds: readonly string[]): string[] {
  const seen = new Set<string>();
  const out: string[] = [];
  for (const id of [ownerId, ...replyBotIds]) {
    if (!id || seen.has(id)) continue;
    seen.add(id);
    out.push(id);
  }
  return out;
}
