import { describe, expect, it } from 'vitest';
import { everyText, lateText, missedText, nextText } from './schedule';

describe('schedule text', () => {
  it('reads the interval in words', () => {
    expect(everyText(1440 * 60_000)).toBe('every day');
    expect(everyText(2 * 1440 * 60_000)).toBe('every 2 days');
    expect(everyText(60 * 60_000)).toBe('every hour');
    expect(everyText(6 * 60 * 60_000)).toBe('every 6 hours');
    expect(everyText(15 * 60_000)).toBe('every 15 min');
  });
  it('names today and tomorrow for the next run', () => {
    const now = new Date(2026, 11, 20, 18, 0).getTime();
    expect(nextText(new Date(2026, 11, 20, 21, 5).getTime(), now)).toMatch(/^today /);
    expect(nextText(new Date(2026, 11, 21, 6, 0).getTime(), now)).toMatch(/^tomorrow /);
    expect(nextText(new Date(2026, 11, 24, 6, 0).getTime(), now)).not.toMatch(/^(today|tomorrow)/);
  });
  it('says what happens to missed times and late events', () => {
    expect(missedText({ kind: 'run_once' })).toBe('if missed, runs once');
    expect(missedText({ kind: 'run_each', cap: 3 })).toBe('if missed, runs each time, up to 3');
    expect(lateText({ kind: 'deliver_late' })).toBe('a late event still runs');
    expect(lateText({ kind: 'drop_older', ms: 2 * 3_600_000 })).toBe('drops events older than 2 h');
  });
});
