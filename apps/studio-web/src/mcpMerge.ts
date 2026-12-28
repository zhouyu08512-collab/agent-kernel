export interface PendingLike {
  ticket: string;
  expires_at_ms: number;
}

export function mergePending<T extends PendingLike>(server: T[], pushed: T[], now: number): T[] {
  const byTicket = new Map<string, T>();
  for (const c of [...server, ...pushed]) byTicket.set(c.ticket, c);
  // Oldest first, so a new card always lands at the end and never reorders the ones already shown.
  return [...byTicket.values()]
    .filter((c) => c.expires_at_ms > now)
    .sort((a, b) => a.expires_at_ms - b.expires_at_ms || (a.ticket < b.ticket ? -1 : a.ticket > b.ticket ? 1 : 0));
}
