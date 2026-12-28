export type OrderedPush = {
  seq: number;
  event_type: string;
  payload: Record<string, unknown>;
  preempt?: boolean;
};

// The server sends control events twice: ahead of the queue the moment they happen (marked "preempt"),
// and again in their numbered place. Only the numbered copy moves this window's position, so events the
// urgent copy overtook are still accepted, and a reconnect asks for them again.
export class PushOrder {
  private haltedThrough = 0;

  // Returns the position to record after handling the event, or null when it was already handled.
  admit(push: OrderedPush, position: number): number | null {
    if (push.preempt) return position;
    return push.seq > position ? push.seq : null;
  }

  halt(seq: number): void {
    this.haltedThrough = Math.max(this.haltedThrough, seq);
  }

  // Sound queued before a stop must not start after it.
  isHalted(seq: number): boolean {
    return seq < this.haltedThrough;
  }
}

export function stopsSpeech(push: OrderedPush, inActiveScope: boolean): boolean {
  if (push.event_type === "control_stop") return true;
  return push.event_type === "chat_cancelled" && inActiveScope;
}
