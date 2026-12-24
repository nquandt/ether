import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import { keepStream, REOPEN_MS, type Stream } from './stream';

class Fake implements Stream {
  readyState = 0;
  fns: Record<string, ((e: Event) => void)[]> = {};
  addEventListener(type: string, fn: (e: Event) => void) {
    (this.fns[type] ??= []).push(fn);
  }
  close() {
    this.readyState = 2;
  }
  tell(type: string, state: number, data = '') {
    this.readyState = state;
    for (const f of this.fns[type] ?? []) f({ data } as unknown as Event);
  }
}

beforeEach(() => void vi.useFakeTimers());
afterEach(() => void vi.useRealTimers());

function setup() {
  const made: Fake[] = [];
  const h = { on: { change: vi.fn() }, open: vi.fn(), lost: vi.fn() };
  const close = keepStream(() => (made.push(new Fake()), made[made.length - 1]!), h);
  return { made, h, close };
}

test('a lost connection is told once, until the stream is open again', () => {
  const { made, h } = setup();
  made[0]!.tell('open', 1);
  made[0]!.tell('error', 0);
  made[0]!.tell('error', 0);
  expect(h.lost.mock.calls).toEqual([[false]]);
  made[0]!.tell('open', 1);
  made[0]!.tell('error', 0);
  expect(h.lost).toHaveBeenCalledTimes(2);
  vi.advanceTimersByTime(REOPEN_MS * 2);
  // The browser connects again by itself.
  expect(made).toHaveLength(1);
});

test('a stream that the browser gave up on is opened again', () => {
  const { made, h } = setup();
  made[0]!.tell('error', 2);
  expect(h.lost).toHaveBeenCalledWith(true);
  vi.advanceTimersByTime(REOPEN_MS);
  expect(made).toHaveLength(2);
  made[1]!.tell('open', 1);
  made[1]!.tell('change', 1, 'x');
  expect(h.open).toHaveBeenCalledTimes(1);
  expect(h.on.change).toHaveBeenCalledWith('x');
});

test('after the close, nothing opens again', () => {
  const { made, close } = setup();
  made[0]!.tell('error', 2);
  close();
  vi.advanceTimersByTime(REOPEN_MS * 2);
  expect(made).toHaveLength(1);
});
