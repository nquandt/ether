import { describe, expect, it } from 'vitest';
import { atEnd, follows } from './follow';

const at = (top: number, full = 1000) => ({ top, height: 400, full });

describe('atEnd', () => {
  it('counts the last pixels as the end', () => {
    expect(atEnd(at(600))).toBe(true);
    expect(atEnd(at(560))).toBe(true);
    expect(atEnd(at(500))).toBe(false);
  });
  it('is true for a thread that fits on the page', () => {
    expect(atEnd({ top: 0, height: 400, full: 300 })).toBe(true);
  });
});

describe('follows', () => {
  it('stops when the reader scrolls up, and starts again at the end', () => {
    expect(follows(true, 600, at(300))).toBe(false);
    expect(follows(false, 300, at(450))).toBe(false);
    expect(follows(false, 450, at(600))).toBe(true);
  });
  it('goes on when new content arrives before the scroll event', () => {
    expect(follows(true, 600, at(600, 1500))).toBe(true);
  });
});
