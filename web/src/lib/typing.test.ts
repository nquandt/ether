import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { TYPING_DELAY_MS, TYPING_WINDOW_MS, TypingHint, type Typing } from './typing';

const chat: Typing = { repos: [] };
const project: Typing = { project: 'p1', repos: [] };

describe('the hint that a person writes', () => {
  let told: Typing[];
  let hint: TypingHint;
  beforeEach(() => {
    vi.useFakeTimers();
    told = [];
    hint = new TypingHint((t) => told.push(t));
  });
  afterEach(() => vi.useRealTimers());

  /** Writes `text` key by key, faster than the delay. */
  const write = (text: string, to: Typing | null) => {
    for (let i = 1; i <= text.length; i++) {
      hint.change(text.slice(0, i), to);
      vi.advanceTimersByTime(TYPING_DELAY_MS / 3);
    }
  };

  it('goes once for a text, not for each key', () => {
    write('fix the login page', chat);
    expect(told).toEqual([chat]);
  });

  it('does not go for no text, or for text that is gone at once', () => {
    hint.change('  ', chat);
    vi.advanceTimersByTime(TYPING_DELAY_MS);
    hint.change('a', chat);
    hint.change('', chat);
    vi.advanceTimersByTime(TYPING_DELAY_MS);
    expect(told).toEqual([]);
  });

  it('goes again for another place', () => {
    write('fix it', chat);
    hint.change('fix it', project);
    vi.advanceTimersByTime(TYPING_DELAY_MS);
    write('fix it now', project);
    expect(told).toEqual([chat, project]);
  });

  it('goes again with a key after the sandbox is gone, and not without one', () => {
    write('fix it', chat);
    vi.advanceTimersByTime(TYPING_WINDOW_MS);
    expect(told).toHaveLength(1);
    write('fix it now', chat);
    expect(told).toHaveLength(2);
  });

  it('goes again for the next message, after the run of the last one', () => {
    write('fix it', chat);
    hint.change('', chat);
    write('steer', null);
    write('and this', chat);
    expect(told).toEqual([chat, chat]);
  });

  it('does not go after the field is gone', () => {
    hint.change('fix', chat);
    hint.stop();
    vi.advanceTimersByTime(TYPING_DELAY_MS);
    expect(told).toEqual([]);
  });
});
