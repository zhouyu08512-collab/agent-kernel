export const SAMPLE_RATE = 16000;
export const LEVEL_CELLS = 6;

const FRAME_SAMPLES = 320;
const FRAME_MS = 20;
const PREROLL_FRAMES = 1000 / FRAME_MS;
const PAUSE_FRAMES = 1000 / FRAME_MS;
const LONG_SPEECH_FRAMES = 15000 / FRAME_MS;
const LONG_SPEECH_PAUSE_FRAMES = 860 / FRAME_MS;
const MAX_SEGMENT_FRAMES = 60000 / FRAME_MS;
const KEPT_SILENCE_FRAMES = 300 / FRAME_MS;
const MIN_VOICED_FRAMES = 6;
const PLAYBACK_TAIL_FRAMES = 300 / FRAME_MS;
const ONSET = { window: 7, needed: 4 };
const ONSET_OVER_PLAYBACK = { window: 14, needed: 10 };
const MAX_FALSE_ALARMS = 2;

const QUIETEST_FLOOR_DB = -70;
const START_ABOVE_FLOOR_DB = 10;
const END_ABOVE_FLOOR_DB = 6;
const MIN_START_DB = -48;
const MIN_END_DB = -52;
const PLAYBACK_MARGIN_DB = 6;
const STEADY_NOISE_RANGE_DB = 6;
const SPEECH_ABOVE_NOISE_DB = 8;

export interface SealedSegment {
  captureId: string;
  pcm: Int16Array;
  duringPlayback: boolean;
}

export interface SegmenterEvents {
  onSpeechSuspected: () => void;
  onSuspicionCleared: () => void;
  onSpeechStart: (captureId: string) => void;
  onSpeechGrew: (captureId: string, bytes: number) => void;
  onSealed: (segment: SealedSegment) => void;
  onDiscarded: (captureId: string) => void;
  onLevel: (cells: number) => void;
}

const ZERO_CROSSINGS = 12;
const PHASES = 128;

export class Resampler {
  private readonly step: number;
  private readonly reach: number;
  private readonly kernels: Float32Array[] = [];
  private pending = new Float32Array(0);
  private position = 0;

  constructor(sourceRate: number) {
    this.step = sourceRate / SAMPLE_RATE;
    const cutoff = Math.min(1, 1 / this.step) * 0.92;
    this.reach = Math.ceil(ZERO_CROSSINGS / cutoff);
    for (let phase = 0; phase < PHASES; phase++) {
      const kernel = new Float32Array(2 * this.reach);
      for (let k = 0; k < kernel.length; k++) {
        const distance = k - this.reach + 1 - phase / PHASES;
        const angle = Math.PI * cutoff * distance;
        const sinc = angle === 0 ? 1 : Math.sin(angle) / angle;
        const window = Math.max(0, Math.cos((Math.PI * distance) / (2 * this.reach)));
        kernel[k] = cutoff * sinc * window * window;
      }
      this.kernels.push(kernel);
    }
  }

  push(input: Float32Array): Float32Array {
    if (this.step === 1) return input;
    const data = new Float32Array(this.pending.length + input.length);
    data.set(this.pending);
    data.set(input, this.pending.length);
    const out: number[] = [];
    while (Math.floor(this.position) + this.reach + 1 < data.length) {
      const base = Math.floor(this.position);
      const kernel = this.kernels[Math.floor((this.position - base) * PHASES)];
      let sum = 0;
      for (let k = 0; k < kernel.length; k++) {
        const index = base - this.reach + 1 + k;
        if (index >= 0) sum += data[index] * kernel[k];
      }
      out.push(sum);
      this.position += this.step;
    }
    const consumed = Math.max(0, Math.floor(this.position) - this.reach + 1);
    this.pending = data.slice(consumed);
    this.position -= consumed;
    return Float32Array.from(out);
  }
}

function frameDb(frame: Float32Array): number {
  let energy = 0;
  for (const sample of frame) energy += sample * sample;
  return 10 * Math.log10(energy / frame.length + 1e-10);
}

function levelCells(db: number): number {
  return Math.max(0, Math.min(LEVEL_CELLS, Math.round(((db + 55) / 40) * LEVEL_CELLS)));
}

function toPcm16(frames: Float32Array[]): Int16Array {
  const out = new Int16Array(frames.length * FRAME_SAMPLES);
  frames.forEach((frame, f) => {
    for (let i = 0; i < FRAME_SAMPLES; i++) {
      const sample = Math.max(-1, Math.min(1, frame[i]));
      out[f * FRAME_SAMPLES + i] = Math.round(sample * (sample < 0 ? 0x8000 : 0x7fff));
    }
  });
  return out;
}

export class SpeechSegmenter {
  private readonly events: SegmenterEvents;
  private readonly newId: () => string;
  private captureId: string;
  private partialFrame = new Float32Array(FRAME_SAMPLES);
  private filled = 0;
  private frames: Float32Array[] = [];
  private recentDb: number[] = [];
  private speaking = false;
  private voicedFrames = 0;
  private quietFrames = 0;
  private peakDb = -Infinity;
  private floorDb = -60;
  private playing = false;
  private playbackTail = 0;
  private overlappedPlayback = false;
  private suspectedFrames = 0;
  private falseAlarms = 0;
  private shownLevel = -1;

  constructor(events: SegmenterEvents, newId: () => string) {
    this.events = events;
    this.newId = newId;
    this.captureId = newId();
  }

  push(samples: Float32Array): void {
    for (const sample of samples) {
      this.partialFrame[this.filled++] = sample;
      if (this.filled === FRAME_SAMPLES) {
        const frame = this.partialFrame;
        this.partialFrame = new Float32Array(FRAME_SAMPLES);
        this.filled = 0;
        this.acceptFrame(frame);
      }
    }
  }

  setPlaybackActive(active: boolean): void {
    if (this.playing && !active) this.playbackTail = PLAYBACK_TAIL_FRAMES;
    if (!this.playing && active) this.falseAlarms = 0;
    this.playing = active;
  }

  currentSpeech(): Int16Array {
    return toPcm16(this.frames);
  }

  finishNow(): void {
    this.clearSuspicion();
    if (this.speaking) this.seal(0);
  }

  discard(): void {
    this.clearSuspicion();
    this.filled = 0;
    this.startNextSegment();
  }

  private acceptFrame(frame: Float32Array): void {
    const db = frameDb(frame);
    const overPlayback = this.playing || this.playbackTail > 0;
    if (!this.playing && this.playbackTail > 0) this.playbackTail--;
    const cells = levelCells(db);
    if (cells !== this.shownLevel) {
      this.shownLevel = cells;
      this.events.onLevel(cells);
    }
    this.frames.push(frame);
    this.recentDb.push(db);
    if (this.recentDb.length > PAUSE_FRAMES) this.recentDb.shift();
    if (this.speaking) {
      this.continueSpeech(db, overPlayback);
    } else {
      this.waitForSpeech(db, overPlayback);
    }
  }

  private waitForSpeech(db: number, overPlayback: boolean): void {
    const { window, needed } = overPlayback ? ONSET_OVER_PLAYBACK : ONSET;
    if (this.frames.length > PREROLL_FRAMES + window) this.frames.shift();
    const threshold =
      Math.max(this.floorDb + START_ABOVE_FLOOR_DB, MIN_START_DB) +
      (overPlayback ? PLAYBACK_MARGIN_DB : 0);
    const loudFrames = (span: number) => this.recentDb.slice(-span).filter((level) => level > threshold).length;
    const voiced = loudFrames(window);
    if (voiced < needed) {
      this.watchForInterruption(loudFrames(ONSET.window));
      const drift = db < this.floorDb ? (db - this.floorDb) * 0.3 : Math.min(0.06, db - this.floorDb);
      this.floorDb = Math.max(QUIETEST_FLOOR_DB, this.floorDb + drift);
      return;
    }
    this.speaking = true;
    this.suspectedFrames = 0;
    this.voicedFrames = voiced;
    this.quietFrames = 0;
    this.peakDb = Math.max(...this.recentDb.slice(-window));
    this.overlappedPlayback = overPlayback;
    this.events.onSpeechStart(this.captureId);
  }

  private watchForInterruption(loudFrames: number): void {
    if (this.suspectedFrames > 0) {
      this.suspectedFrames++;
      if (loudFrames === 0 || this.suspectedFrames > ONSET_OVER_PLAYBACK.window) {
        this.falseAlarms++;
        this.clearSuspicion();
      }
    } else if (this.playing && loudFrames >= ONSET.needed && this.falseAlarms < MAX_FALSE_ALARMS) {
      this.suspectedFrames = 1;
      this.events.onSpeechSuspected();
    }
  }

  private clearSuspicion(): void {
    if (this.suspectedFrames === 0) return;
    this.suspectedFrames = 0;
    this.events.onSuspicionCleared();
  }

  private continueSpeech(db: number, overPlayback: boolean): void {
    if (db > Math.max(this.floorDb + END_ABOVE_FLOOR_DB, MIN_END_DB)) {
      this.voicedFrames++;
      this.quietFrames = 0;
      this.overlappedPlayback ||= overPlayback;
    } else {
      this.quietFrames++;
    }
    this.peakDb = Math.max(this.peakDb, db);
    const pause = this.frames.length > LONG_SPEECH_FRAMES ? LONG_SPEECH_PAUSE_FRAMES : PAUSE_FRAMES;
    if (this.quietFrames >= pause) {
      this.seal(this.quietFrames);
    } else if (this.heardOnlySteadyNoise()) {
      this.absorbSteadyNoise();
    } else if (this.frames.length >= MAX_SEGMENT_FRAMES) {
      this.seal(0);
    } else if (this.quietFrames === 0) {
      this.events.onSpeechGrew(this.captureId, this.frames.length * FRAME_SAMPLES * 2);
    }
  }

  private heardOnlySteadyNoise(): boolean {
    if (this.recentDb.length < PAUSE_FRAMES || this.quietFrames > 0) return false;
    return Math.max(...this.recentDb) - Math.min(...this.recentDb) < STEADY_NOISE_RANGE_DB;
  }

  private absorbSteadyNoise(): void {
    const noiseDb = this.recentDb.reduce((sum, level) => sum + level, 0) / this.recentDb.length;
    const heardSpeech = this.peakDb - noiseDb >= SPEECH_ABOVE_NOISE_DB;
    this.floorDb = noiseDb;
    if (heardSpeech) {
      this.seal(PAUSE_FRAMES);
    } else {
      this.reject();
    }
  }

  private seal(trailingSilence: number): void {
    if (this.voicedFrames < MIN_VOICED_FRAMES) {
      this.reject();
      return;
    }
    const kept = this.frames.length - Math.max(0, trailingSilence - KEPT_SILENCE_FRAMES);
    const sealed: SealedSegment = {
      captureId: this.captureId,
      pcm: toPcm16(this.frames.slice(0, kept)),
      duringPlayback: this.overlappedPlayback
    };
    this.startNextSegment();
    this.events.onSealed(sealed);
  }

  private reject(): void {
    const rejected = this.captureId;
    this.startNextSegment();
    this.events.onDiscarded(rejected);
  }

  private startNextSegment(): void {
    this.captureId = this.newId();
    this.frames = [];
    this.recentDb = [];
    this.speaking = false;
    this.voicedFrames = 0;
    this.quietFrames = 0;
    this.peakDb = -Infinity;
    this.overlappedPlayback = false;
  }
}
