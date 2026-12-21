import { describe, expect, it } from 'vitest';
import { loadState } from './query';

describe('loadState', () => {
  it('shows the error of a list that has no data, so a failed load does not look empty', () => {
    expect(loadState({ data: undefined, isPending: false, error: new Error('500') })).toBe('error');
  });
  it('keeps the data when a later fetch failed', () => {
    expect(loadState({ data: [], isPending: false, error: new Error('500') })).toBeNull();
  });
  it('says it loads until the first answer', () => {
    expect(loadState({ data: undefined, isPending: true, error: null })).toBe('loading');
    expect(loadState({ data: [1], isPending: false, error: null })).toBeNull();
  });
});
