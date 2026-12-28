import { voiceStage } from "./localOperations.ts";
export interface SpeechChunk {
  sample_rate: number;
  pcm_f32_b64: string;
}

interface ScheduledChunk {
  source: AudioBufferSourceNode;
  sentence: number;
  endsAt: number;
}

const LEAD_SECS = 0.24;
const LONGEST_LEAD_SECS = 0.96;
const SCHEDULING_MARGIN_SECS = 0.005;
const MIN_RATE = 0.5;
const MAX_RATE = 2.0;

function decodeSamples(base64: string): Float32Array<ArrayBuffer> {
  const binary = atob(base64);
  const bytes = new Uint8Array(new ArrayBuffer(binary.length));
  for (let i = 0; i < binary.length; i++) bytes[i] = binary.charCodeAt(i);
  return new Float32Array(bytes.buffer, 0, Math.floor(binary.length / 4));
}

function clamp(value: number, min: number, max: number): number {
  if (!Number.isFinite(value)) return min;
  return Math.max(min, Math.min(max, value));
}

export class SpeechPlayer {
  private readonly createContext: () => AudioContext;
  private context: AudioContext | null = null;
  private gainNode: GainNode | null = null;
  private volume = 1;
  private playbackRate = 1;
  private scheduled: ScheduledChunk[] = [];
  private endsAt = 0;
  private lead = LEAD_SECS;
  private held = false;
  private readonly listeners = new Set<(playing: boolean) => void>();
  underruns = 0;

  constructor(createContext: () => AudioContext, initial?: { volume?: number; playbackRate?: number }) {
    this.createContext = createContext;
    if (initial?.volume !== undefined) this.volume = clamp(initial.volume, 0, 1);
    if (initial?.playbackRate !== undefined) this.playbackRate = clamp(initial.playbackRate, MIN_RATE, MAX_RATE);
  }

  onChange(listener: (playing: boolean) => void): () => void {
    this.listeners.add(listener);
    return () => this.listeners.delete(listener);
  }

  getVolume(): number {
    return this.volume;
  }

  setVolume(volume: number): void {
    this.volume = clamp(volume, 0, 1);
    if (this.gainNode) this.gainNode.gain.value = this.volume;
  }

  getPlaybackRate(): number {
    return this.playbackRate;
  }

  setPlaybackRate(rate: number): void {
    this.playbackRate = clamp(rate, MIN_RATE, MAX_RATE);
  }

  isPlaying(): boolean {
    return this.scheduled.length > 0;
  }

  secondsAhead(): number {
    return this.context ? Math.max(0, this.endsAt - this.context.currentTime) : 0;
  }

  unlock(): void {
    if (this.context) return;
    this.context = this.createContext();
    this.ensureOutput(this.context);
    void this.context.resume().then(() => this.restWhenIdle());
  }

  play(sentence: number, chunk: SpeechChunk, continuing: boolean): void {
    const samples = decodeSamples(chunk.pcm_f32_b64);
    if (samples.length === 0) return;
    this.context ??= this.createContext();
    const context = this.context;
    if (!this.held) void context.resume();
    if (this.endsAt < context.currentTime + SCHEDULING_MARGIN_SECS) {
      if (continuing) this.underruns++;
      this.lead = continuing ? Math.min(this.lead * 2, LONGEST_LEAD_SECS) : LEAD_SECS;
      this.endsAt = context.currentTime + this.lead;
    }
    const buffer = context.createBuffer(1, samples.length, chunk.sample_rate);
    buffer.copyToChannel(samples, 0);
    const source = context.createBufferSource();
    source.buffer = buffer;
    if (source.playbackRate) source.playbackRate.value = this.playbackRate;
    source.connect(this.ensureOutput(context));
    source.start(this.endsAt);
    if (!continuing) voiceStage("first_audio");
    this.endsAt += buffer.duration / this.playbackRate;
    const entry = { source, sentence, endsAt: this.endsAt };
    source.onended = () => this.keep((other) => other !== entry);
    this.setScheduled([...this.scheduled, entry]);
  }

  drop(sentence: number): void {
    this.silence((entry) => entry.sentence === sentence);
  }

  hold(): void {
    if (!this.isPlaying() || this.held) return;
    this.held = true;
    void this.context?.suspend();
  }

  release(): void {
    if (!this.held) return;
    this.held = false;
    if (this.isPlaying()) void this.context?.resume();
  }

  stop(): void {
    this.held = false;
    this.silence(() => true);
  }

  private ensureOutput(context: AudioContext): AudioNode {
    if (!this.gainNode && typeof context.createGain === "function") {
      const gain = context.createGain();
      gain.gain.value = this.volume;
      gain.connect(context.destination);
      this.gainNode = gain;
    }
    return this.gainNode ?? context.destination;
  }

  private silence(chosen: (entry: ScheduledChunk) => boolean): void {
    for (const entry of this.scheduled.filter(chosen)) {
      entry.source.onended = null;
      entry.source.stop();
      entry.source.disconnect();
    }
    this.keep((entry) => !chosen(entry));
    this.endsAt = Math.max(0, ...this.scheduled.map((entry) => entry.endsAt));
  }

  private keep(chosen: (entry: ScheduledChunk) => boolean): void {
    this.setScheduled(this.scheduled.filter(chosen));
    this.restWhenIdle();
  }

  private restWhenIdle(): void {
    if (!this.isPlaying()) void this.context?.suspend();
  }

  private setScheduled(scheduled: ScheduledChunk[]): void {
    const wasPlaying = this.isPlaying();
    this.scheduled = scheduled;
    if (wasPlaying === this.isPlaying()) return;
    for (const listener of this.listeners) listener(this.isPlaying());
  }
}
