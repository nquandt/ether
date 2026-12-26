import { describe, expect, it } from 'vitest';
import { FEED_MIN, PANE_MIN, paneKey, paneRange, paneWidth, SPLIT_WIDTH, stepsOf } from './pane';

describe('the width of the file panel', () => {
  it('is half of the area until the person chooses', () => {
    expect(paneWidth(null, 1200)).toBe(600);
    expect(paneWidth(500, 1200)).toBe(500);
  });

  it('leaves the conversation its room, also when the window gets smaller', () => {
    expect(paneWidth(1100, 1200)).toBe(1200 - FEED_MIN);
    expect(paneWidth(700, 900)).toBe(500);
    expect(paneWidth(10, 1200)).toBe(PANE_MIN);
  });

  it('never has a largest width below the smallest', () => {
    expect(paneRange(300)).toEqual({ min: PANE_MIN, max: PANE_MIN });
    expect(paneWidth(null, 0)).toBe(PANE_MIN);
  });

  it('has room for both from the width where files open next to the thread', () => {
    const sidebar = 232 + 16;
    expect(SPLIT_WIDTH - sidebar).toBeGreaterThanOrEqual(FEED_MIN + PANE_MIN);
  });
});

describe('the keys of the handle', () => {
  it('move it the way the arrow points', () => {
    expect(paneKey('ArrowLeft', false, 500, 1200)).toBe(524);
    expect(paneKey('ArrowRight', false, 500, 1200)).toBe(476);
    expect(paneKey('ArrowLeft', true, 500, 1200)).toBe(596);
  });
  it('stop at the ends', () => {
    expect(paneKey('ArrowLeft', true, 790, 1200)).toBe(800);
    expect(paneKey('ArrowRight', true, 330, 1200)).toBe(PANE_MIN);
    expect(paneKey('Home', false, 500, 1200)).toBe(PANE_MIN);
    expect(paneKey('End', false, 500, 1200)).toBe(800);
  });
  it('leave the other keys alone', () => {
    expect(paneKey('Tab', false, 500, 1200)).toBeNull();
    expect(paneKey('ArrowUp', false, 500, 1200)).toBeNull();
  });
});

describe('stepsOf', () => {
  it('counts only what this app wrote', () => {
    expect(stepsOf({ files: 2 })).toBe(2);
    for (const s of [{ files: '2' }, { files: -1 }, { files: 1.5 }, {}, null, undefined]) expect(stepsOf(s)).toBe(0);
  });
});
