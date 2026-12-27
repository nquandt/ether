import { ApiError, errorText, isOffline } from '../api/client';
import type { components } from '../api/schema';
import { AccessError } from '../pwa/access';
import { RATE } from './resample';

export type Dictated = components['schemas']['Dictated'];

/** A part goes to the node when it has this much: half a second. */
export const PART = RATE / 2;
/** The most in one part, when the node is behind. */
export const MAX_PART = 2 * RATE;
/** The most audio that is not text yet. Then the microphone stops. */
export const MAX_KEPT = 120 * RATE;
/** The waits after a call with no answer; the last one again and again. */
export const WAITS_MS = [500, 1000, 2000, 4000];
/** The engine may stop this often in a row before a phrase is text. */
const MAX_LOST = 3;

export type Mic = {
  start: (heard: (audio: Int16Array) => void, lost: () => void) => Promise<void>;
  stop: () => void;
};

export type SpeechNode = {
  open: () => Promise<string>;
  /** Part `seq`; the answer has the pieces of text after `have`. */
  audio: (id: string, seq: number, have: number, audio: Int16Array) => Promise<Dictated>;
  end: (id: string, have: number) => Promise<Dictated>;
  drop: (id: string) => void;
};

export type Dictating = {
  /**
   * - `starting`: the browser asks for the microphone.
   * - `on`: the person speaks.
   * - `ending`: the microphone is off, and the last text comes.
   * - `paused`: something stopped the microphone; one tap goes on.
   * - `failed`: `problem` says why; one tap tries again.
   */
  state: 'off' | 'starting' | 'on' | 'ending' | 'paused' | 'failed';
  /** The text after the last whole phrase. It still changes. */
  guess: string;
  /** The model is not in memory yet. */
  loading: boolean;
  /** The node does not answer; the audio waits. */
  waiting: boolean;
  problem: string | null;
};

const OFF: Dictating = { state: 'off', guess: '', loading: false, waiting: false, problem: null };

/**
 * One dictation: takes the sound of the microphone, sends it in numbered
 * parts, and gives each finished phrase to `say`. It keeps the audio that is
 * not text yet, so a lost answer, a lost connection and an engine that
 * starts again lose no word and double none. It never sends a message.
 *
 * A pass that corrects the text would be here, before `say`. There is none.
 */
export class Dictation {
  now = OFF;
  private kept: Int16Array[] = [];
  /** How much of `kept` the node has. */
  private sent = 0;
  private id: string | null = null;
  private seq = 0;
  private have = 0;
  private settled = 0;
  /** The node was told that no more audio comes in this `id`. */
  private ending = false;
  private part: Int16Array | null = null;
  private lost = 0;
  private misses = 0;
  private runs = false;
  /** Goes up when a loop must end: it is for the one that runs. */
  private loops = 0;
  private wake: () => void = () => {};
  /** Goes up with each start and stop: an answer to an earlier one is late. */
  private turn = 0;

  constructor(
    private node: SpeechNode,
    private mic: Mic,
    private say: (text: string) => void,
    private changed: () => void,
    private words: (e: unknown) => string,
    private wait: (ms: number) => Promise<void> = (ms) => new Promise((r) => setTimeout(r, ms)),
  ) {}

  /** The microphone runs, or text still comes. */
  get busy() {
    return this.now.state === 'starting' || this.now.state === 'on' || this.now.state === 'ending';
  }

  /** Starts, or goes on after a pause or a failure. */
  async start() {
    if (this.busy) return;
    const turn = ++this.turn;
    this.lost = this.misses = 0;
    this.set({ state: 'starting', problem: null });
    try {
      await this.mic.start(
        (a) => turn === this.turn && this.hear(a),
        () => turn === this.turn && this.pause('The microphone stopped.'),
      );
    } catch (e) {
      if (turn === this.turn) this.fail(this.words(e));
      return;
    }
    if (turn !== this.turn) return;
    this.set({ state: 'on' });
    this.go();
  }

  /** The person is done. The text of the last words still comes. */
  stop() {
    if (this.now.state === 'starting') return this.drop();
    if (this.now.state === 'on') this.quiet('ending', null);
  }

  /** Forgets the audio that is not text yet. The text in the box stays. */
  drop() {
    this.turn++;
    this.mic.stop();
    if (this.id) this.node.drop(this.id);
    this.id = null;
    this.kept = [];
    this.sent = 0;
    this.part = null;
    this.ending = false;
    this.runs = false;
    this.loops++;
    this.wake();
    this.now = OFF;
    this.changed();
  }

  private pause(why: string) {
    if (this.now.state === 'on' || this.now.state === 'starting') this.quiet('paused', why);
  }

  /** The microphone goes off, and what it heard becomes text. */
  private quiet(state: 'ending' | 'paused', problem: string | null) {
    this.turn++;
    this.mic.stop();
    this.set({ state, problem });
    this.go();
  }

  private fail(problem: string) {
    this.turn++;
    this.mic.stop();
    this.set({ state: 'failed', problem, loading: false, waiting: false });
  }

  private hear(a: Int16Array) {
    if (a.length === 0) return;
    this.kept.push(a);
    if (this.length() >= MAX_KEPT) {
      this.pause(this.now.waiting ? 'The connection is gone.' : 'The text is too far behind.');
    }
    this.wake();
  }

  private length() {
    return this.kept.reduce((n, a) => n + a.length, 0);
  }

  private set(d: Partial<Dictating>) {
    this.now = { ...this.now, ...d };
    this.changed();
  }

  /** Runs the loop, if it does not run. */
  private go() {
    this.wake();
    if (this.runs) return;
    this.runs = true;
    const loop = ++this.loops;
    const mine = () => this.loops === loop;
    void this.loop(mine).finally(() => {
      if (mine()) this.runs = false;
    });
  }

  /** One call at a time, until the microphone is off and all is text. */
  private async loop(mine: () => boolean) {
    while (mine() && this.now.state !== 'failed') {
      const on = this.now.state === 'on' || this.now.state === 'starting';
      const more = this.length() - this.sent;
      try {
        if (!this.id) {
          if (more === 0 && !on) break;
          if (more === 0) {
            await this.sleep();
            continue;
          }
          const id = await this.node.open();
          if (!mine()) return this.node.drop(id);
          this.id = id;
          this.seq = this.have = this.settled = this.sent = 0;
          this.ending = false;
          this.part = null;
        } else if (!this.ending && (more >= PART || (!on && more > 0) || this.part)) {
          // The same audio again until the node has it: it counts `seq` once.
          this.part ??= this.slice(this.sent, Math.min(more, MAX_PART));
          const d = await this.node.audio(this.id, this.seq, this.have, this.part);
          if (!mine()) return;
          const taken = d.next > this.seq;
          if (taken) {
            this.sent += this.part.length;
            this.part = null;
            this.seq = d.next;
          }
          this.take(d);
          if (!taken) await this.wait(1000);
        } else if (!on || this.ending) {
          this.ending = true;
          const d = await this.node.end(this.id, this.have);
          if (!mine()) return;
          this.take(d);
          if (d.ended) {
            this.forget(this.sent);
            this.id = null;
            this.ending = false;
            this.set({ guess: '' });
          }
        } else {
          await this.sleep();
          continue;
        }
        this.misses = 0;
        if (this.now.waiting) this.set({ waiting: false });
      } catch (e) {
        if (!mine()) return;
        if (e instanceof ApiError && (e.status === 404 || e.code === 'gap')) {
          // The engine stopped, or the node forgot us. Again from the last
          // phrase that is text.
          if (this.id) this.node.drop(this.id);
          this.id = null;
          this.sent = 0;
          this.set({ guess: '' });
          if (++this.lost > MAX_LOST) return this.fail('The speech engine stops again and again.');
        } else if (isOffline(e) || (e instanceof ApiError && e.code === 'unavailable')) {
          this.set({ waiting: true });
          await this.wait(WAITS_MS[Math.min(this.misses++, WAITS_MS.length - 1)] ?? 0);
        } else {
          return this.fail(e instanceof ApiError || e instanceof AccessError ? errorText(e) : 'Something went wrong.');
        }
      }
    }
    if (!mine()) return;
    this.runs = false;
    if (this.now.state === 'ending') this.now = OFF;
    this.changed();
  }

  /** Waits until audio comes or the microphone goes off. */
  private sleep() {
    return new Promise<void>((r) => (this.wake = r));
  }

  private take(d: Dictated) {
    for (const p of d.pieces) {
      if (p.n <= this.have) continue;
      this.have = p.n;
      this.say(p.text);
    }
    if (d.settled > this.settled) {
      const n = d.settled - this.settled;
      this.settled = d.settled;
      this.lost = 0;
      this.forget(n);
      this.sent -= n;
    }
    this.set({ guess: d.partial, loading: d.loading });
  }

  /** The first `n` samples are text now. */
  private forget(n: number) {
    while (n > 0) {
      const first = this.kept[0];
      if (!first) return;
      if (first.length > n) this.kept[0] = first.subarray(n);
      else this.kept.shift();
      n -= first.length;
    }
  }

  private slice(from: number, n: number): Int16Array {
    const out = new Int16Array(n);
    let at = -from;
    for (const a of this.kept) {
      if (at >= n) break;
      if (at + a.length > 0) out.set(a.subarray(Math.max(0, -at), n - at), Math.max(0, at));
      at += a.length;
    }
    return out;
  }
}

/** Puts `text` in `value` at `at`, with spaces where they are missing. */
export function insertAt(value: string, at: number, text: string): { value: string; at: number } {
  const before = value.slice(0, at);
  const after = value.slice(at);
  const add = (before && !/\s$/.test(before) ? ' ' : '') + text + (after && !/^[\s.,;:!?)]/.test(after) ? ' ' : '');
  return { value: before + add + after, at: at + add.length };
}

/**
 * Where the place `at` of `before` is in `after`, when the person changed
 * the text between. Text that is typed exactly there comes before it.
 */
export function movedTo(before: string, after: string, at: number): number {
  const tail = before.length - at;
  let same = 0;
  while (same < tail && same < after.length && before[before.length - 1 - same] === after[after.length - 1 - same]) same++;
  if (same === tail) return after.length - tail;
  let start = 0;
  while (start < at && start < after.length && before[start] === after[start]) start++;
  // The change begins after the place, or goes over it.
  return start === at ? at : Math.max(start, after.length - same);
}
