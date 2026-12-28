import type { DiveSpeech } from "./diveSpeech.ts";

export function receiptText(value: unknown): string {
  return typeof value === "string" ? value.trim() : "";
}

export interface DiveReceipt {
  dive_id?: string;
  continuation_ready?: boolean;
  context_used?: boolean;
  error?: string;
  journal_error?: boolean;
}

export type Followup = { text: string; after?: string; speech?: DiveSpeech };

// Keep speech in memory only while the exact originating request owns this card.
export class DiveFollowups {
  private parts: { text: string; speech?: DiveSpeech }[] = [];
  private owner = "";
  private settled: DiveReceipt | null = null;

  begin(owner: string) {
    this.reset();
    this.owner = owner;
  }

  owns(owner: string): boolean {
    return owner !== "" && this.owner === owner;
  }

  add(owner: string, text: string, speech?: DiveSpeech): boolean {
    if (!this.owns(owner) || !text.trim()) return false;
    this.parts.push({ text: text.trim(), speech });
    return true;
  }

  finish(owner: string, receipt: DiveReceipt) {
    if (!this.owns(owner)) return;
    if (/emergency_stop|estop|double_escape|interrupted|cancelled|halted|session_changed|followup_stale|aborted:human/i.test(receipt.error ?? "")) {
      this.reset();
      return;
    }
    this.settled = receipt;
  }

  take(owner: string): Followup | null {
    if (!this.owns(owner) || !this.settled) return null;
    const { continuation_ready, dive_id, journal_error } = this.settled;
    const ready = this.parts.filter((part) => !part.speech?.ended.aborted);
    const text = ready.map((part) => part.text).join("\n");
    const speech = ready.at(-1)?.speech;
    this.reset();
    if (!text) return null;
    if (continuation_ready === true && !journal_error && dive_id && receiptText(dive_id) && new TextEncoder().encode(text).length <= 1200) {
      return { text, after: dive_id, ...(speech ? { speech } : {}) };
    }
    return { text };
  }

  pruneEnded(): boolean {
    this.parts = this.parts.filter((part) => !part.speech?.ended.aborted);
    return this.parts.length > 0;
  }

  cancelSpeech() { this.parts.length = 0; }

  reset() {
    this.parts.length = 0;
    this.owner = "";
    this.settled = null;
  }
}
