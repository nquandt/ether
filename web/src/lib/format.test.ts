import { describe, expect, it } from 'vitest';
import { agoWords, capital } from './format';

describe('agoWords', () => {
  const now = new Date(2026, 11, 20, 15, 0).getTime();
  it('reads as words, as in the details of a run', () => {
    expect(agoWords(now - 5_000, now)).toBe('just now');
    expect(agoWords(now - 2 * 60_000, now)).toBe('2m ago');
    expect(agoWords(now - 3 * 3_600_000, now)).toBe('3h ago');
    expect(agoWords(new Date(2026, 11, 19, 9, 0).getTime(), now)).toBe('yesterday');
    expect(agoWords(null, now)).toBe('');
  });

  it('never says "Yesterday ago" or a bare "now"', () => {
    for (const d of [1_000, 59_000, 26 * 3_600_000, 40 * 3_600_000]) {
      const a = agoWords(now - d, now);
      expect(a).not.toMatch(/ago ago|Yesterday ago|^now$/);
    }
  });

  it('stands alone with a capital', () => {
    expect(capital(agoWords(now - 1_000, now))).toBe('Just now');
    expect(capital('')).toBe('');
  });
});
