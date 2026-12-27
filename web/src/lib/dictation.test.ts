import { describe, expect, it } from 'vitest';
import { ApiError } from '../api/client';
import { Dictation, insertAt, MAX_KEPT, MAX_PART, movedTo, PART, type Dictated, type Mic, type SpeechNode } from './dictation';

/** Lets every promise that can go on do so. No timer is used. */
const settle = async () => {
  for (let i = 0; i < 50; i++) await Promise.resolve();
};

const gone = () => new ApiError(404, 'not_found', 'no such dictation');
const offline = () => new TypeError('Failed to fetch');

/**
 * A node whose "text" is the audio itself: each sample is a number, and a
 * phrase is final when `settle` says so. `next` calls can fail on purpose.
 */
class FakeNode implements SpeechNode {
  opened = 0;
  id = '';
  seq = 0;
  heard: number[] = [];
  settled = 0;
  pieces: { n: number; text: string }[] = [];
  dropped: string[] = [];
  /** What the next calls do: fail before the node sees them, or after. */
  plan: ('before' | 'after' | Error)[] = [];
  full = false;
  maxPart = 0;

  private async do<T>(act: () => T): Promise<T> {
    const p = this.plan.shift();
    if (p instanceof Error) throw p;
    if (p === 'before') throw offline();
    const out = act();
    if (p === 'after') throw offline();
    return out;
  }

  open = () =>
    this.do(() => {
      this.id = `d${++this.opened}`;
      this.seq = this.settled = 0;
      this.heard = [];
      this.pieces = [];
      return this.id;
    });

  audio = (id: string, seq: number, have: number, audio: Int16Array) =>
    this.do(() => {
      if (id !== this.id) throw gone();
      this.maxPart = Math.max(this.maxPart, audio.length);
      if (seq > this.seq) throw new ApiError(409, 'gap', 'gap');
      if (seq === this.seq && !this.full) {
        this.seq++;
        this.heard.push(...audio);
      }
      return this.answer(have, false);
    });

  end = (id: string, have: number) =>
    this.do(() => {
      if (id !== this.id) throw gone();
      this.phrase();
      return this.answer(have, true);
    });

  drop = (id: string) => void this.dropped.push(id);

  /** What came so far is a whole phrase. */
  phrase() {
    const said = this.heard.slice(this.settled);
    this.settled = this.heard.length;
    // The samples are long runs of one number: a word.
    const words = said.filter((n, i) => n !== 0 && n !== said[i - 1]);
    if (words.length) this.pieces.push({ n: this.pieces.length + 1, text: words.map((n) => `w${n}`).join(' ') });
  }

  crash() {
    this.id = '';
  }

  private answer(have: number, ended: boolean): Dictated {
    const rest = this.heard.slice(this.settled);
    return {
      next: this.seq,
      settled: this.settled,
      pieces: this.pieces.filter((p) => p.n > have),
      partial: ended || !rest.length ? '' : `…${rest.length}`,
      loading: false,
      ended,
    };
  }
}

class FakeMic implements Mic {
  on = false;
  refuse: Error | null = null;
  heard: (a: Int16Array) => void = () => {};
  lost: () => void = () => {};
  start = async (heard: (a: Int16Array) => void, lost: () => void) => {
    if (this.refuse) throw this.refuse;
    this.on = true;
    this.heard = heard;
    this.lost = lost;
  };
  stop = () => {
    this.on = false;
  };
}

function world() {
  const node = new FakeNode();
  const mic = new FakeMic();
  const said: string[] = [];
  /** The waits that the dictation asked for; each ends when the test says so. */
  const waits: { ms: number; go: () => void }[] = [];
  const d = new Dictation(
    node,
    mic,
    (t) => said.push(t),
    () => {},
    () => 'no microphone',
    (ms) => new Promise((go) => waits.push({ ms, go })),
  );
  /** One word: half a second of one number. */
  const word = async (n: number, size = PART) => {
    mic.heard(new Int16Array(size).fill(n));
    await settle();
  };
  return { node, mic, d, said, waits, word };
}

describe('a dictation', () => {
  it('gives each phrase once, and the last words after the stop', async () => {
    const { node, mic, d, said, word } = world();
    await d.start();
    expect(d.now.state).toBe('on');
    await word(1);
    expect(d.now.guess).toBe(`…${PART}`);
    node.phrase();
    await word(2);
    expect(said).toEqual(['w1']);
    // Less than one part: it still goes at the end.
    await word(3, 100);
    d.stop();
    expect(mic.on).toBe(false);
    expect(d.now.state).toBe('ending');
    await settle();
    expect(said).toEqual(['w1', 'w2 w3']);
    expect(d.now).toMatchObject({ state: 'off', guess: '' });
  });

  it('sends a part again when the answer is lost, and doubles nothing', async () => {
    const { node, d, said, waits, word } = world();
    await d.start();
    await word(1);
    node.plan = ['after', 'before'];
    await word(2);
    expect(d.now.waiting).toBe(true);
    expect(waits.map((w) => w.ms)).toEqual([500]);
    // More comes while the first one waits. The same part goes again as it was.
    await word(3);
    waits[0]?.go();
    await settle();
    expect(waits.map((w) => w.ms)).toEqual([500, 1000]);
    waits[1]?.go();
    await settle();
    expect(d.now.waiting).toBe(false);
    d.stop();
    await settle();
    expect(said).toEqual(['w1 w2 w3']);
  });

  it('does not lose or double text when the answer with the text is lost', async () => {
    const { node, d, said, waits, word } = world();
    await d.start();
    await word(1);
    node.phrase();
    node.plan = ['after'];
    await word(2);
    expect(said).toEqual([]);
    waits[0]?.go();
    await settle();
    expect(said).toEqual(['w1']);
    node.plan = ['after'];
    d.stop();
    await settle();
    waits[1]?.go();
    await settle();
    expect(said).toEqual(['w1', 'w2']);
  });

  it('starts again after a crash, from the last phrase that is text', async () => {
    const { node, d, said, word } = world();
    await d.start();
    await word(1);
    node.phrase();
    await word(2);
    await word(3);
    node.crash();
    await word(4);
    expect(node.opened).toBe(2);
    d.stop();
    await settle();
    expect(said).toEqual(['w1', 'w2 w3 w4']);
  });

  it('stops with a message when the engine crashes again and again, and can try again', async () => {
    const { node, mic, d, said, word } = world();
    await d.start();
    node.plan = Array.from({ length: 4 }, gone);
    await word(1);
    expect(d.now).toMatchObject({ state: 'failed', problem: 'The speech engine stops again and again.' });
    expect(mic.on).toBe(false);
    await d.start();
    await word(2);
    d.stop();
    await settle();
    expect(said).toEqual(['w1 w2']);
  });

  it('keeps all text when the phone stops the microphone, and goes on with one tap', async () => {
    const { mic, d, said, word } = world();
    await d.start();
    await word(1);
    await word(2, 50);
    mic.lost();
    expect(mic.on).toBe(false);
    await settle();
    expect(d.now).toMatchObject({ state: 'paused', problem: 'The microphone stopped.' });
    expect(said).toEqual(['w1 w2']);
    await d.start();
    expect(d.now).toMatchObject({ state: 'on', problem: null });
    await word(3);
    d.stop();
    await settle();
    expect(said).toEqual(['w1 w2', 'w3']);
  });

  it('goes on while the last words of before still come', async () => {
    const { node, mic, d, said, waits, word } = world();
    await d.start();
    await word(1);
    node.plan = ['after'];
    mic.lost();
    await settle();
    expect(waits).toHaveLength(1);
    await d.start();
    await word(2);
    waits[0]?.go();
    await settle();
    d.stop();
    await settle();
    expect(said).toEqual(['w1', 'w2']);
  });

  it('keeps a bounded piece of audio, and sends it when the connection is back', async () => {
    const { node, mic, d, said, waits, word } = world();
    await d.start();
    node.plan = ['before'];
    for (let n = 1; n <= MAX_KEPT / MAX_PART; n++) await word(n, MAX_PART);
    expect(mic.on).toBe(false);
    expect(d.now).toMatchObject({ state: 'paused', problem: 'The connection is gone.', waiting: true });
    waits[0]?.go();
    // Each part needs a few steps.
    for (let i = 0; i < 10; i++) await settle();
    expect(said.join(' ').split(' ')).toHaveLength(MAX_KEPT / MAX_PART);
    expect(node.maxPart).toBe(MAX_PART);
  });

  it('waits when the node is full, and sends the same part later', async () => {
    const { node, d, said, waits, word } = world();
    await d.start();
    node.full = true;
    await word(1);
    expect(waits).toHaveLength(1);
    node.full = false;
    waits[0]?.go();
    await settle();
    d.stop();
    await settle();
    expect(said).toEqual(['w1']);
  });

  it('says why when there is no microphone or no engine', async () => {
    const { node, mic, d, word } = world();
    mic.refuse = new Error('no');
    await d.start();
    expect(d.now).toMatchObject({ state: 'failed', problem: 'no microphone' });
    mic.refuse = null;
    node.plan = [new ApiError(429, 'too_many', 'Too many people dictate now.')];
    await d.start();
    await word(1);
    expect(d.now).toMatchObject({ state: 'failed', problem: 'Too many people dictate now.' });
    expect(mic.on).toBe(false);
  });

  it('forgets everything when the person leaves', async () => {
    const { node, mic, d, said, word } = world();
    await d.start();
    await word(1);
    d.drop();
    await settle();
    expect(mic.on).toBe(false);
    expect(node.dropped).toEqual(['d1']);
    expect(d.now.state).toBe('off');
    // The microphone of before says nothing any more.
    mic.heard(new Int16Array(PART).fill(9));
    mic.lost();
    await settle();
    expect(said).toEqual([]);
    expect(d.now.state).toBe('off');
  });

  it('drops a dictation that opens after the person left', async () => {
    const { node, d, word } = world();
    let open: (id: string) => void = () => {};
    node.open = () => new Promise((r) => (open = r));
    await d.start();
    await word(1);
    d.drop();
    open('late');
    await settle();
    expect(node.dropped).toEqual(['late']);
  });
});

describe('where the text goes', () => {
  it('puts it at the cursor with the spaces that are missing', () => {
    expect(insertAt('', 0, 'Hello.')).toEqual({ value: 'Hello.', at: 6 });
    expect(insertAt('Fix this', 8, 'now')).toEqual({ value: 'Fix this now', at: 12 });
    expect(insertAt('Fix  now', 4, 'this')).toEqual({ value: 'Fix this now', at: 8 });
    expect(insertAt('Fixnow', 3, 'this')).toEqual({ value: 'Fix this now', at: 9 });
    expect(insertAt('Fix.', 3, 'it')).toEqual({ value: 'Fix it.', at: 6 });
    expect(insertAt('a\n', 2, 'b')).toEqual({ value: 'a\nb', at: 3 });
  });

  it('stays in place when the person types before, after or at it', () => {
    // "one | two": the place is before " two".
    expect(movedTo('one two', 'the one two', 3)).toBe(7);
    expect(movedTo('one two', 'one two three', 3)).toBe(3);
    expect(movedTo('one', 'one more', 3)).toBe(8);
    expect(movedTo('one two', 'ne two', 3)).toBe(2);
    // The text around it is gone.
    expect(movedTo('one two', 'o', 3)).toBe(1);
    expect(movedTo('one two', '', 3)).toBe(0);
  });
});
