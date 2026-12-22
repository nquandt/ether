import { describe, expect, it } from 'vitest';
import type { PrRef } from '../api/client';
import { keptText } from './kept';

const pr = (state: string) => ({ number: 7, state }) as PrRef;

describe('keptText', () => {
  it('offers the PR for kept changes, with the reason of the agent', () => {
    expect(keptText({ state: 'done', kept: { reason: 'You asked for no push' }, pr: null })).toEqual({
      title: 'Changes kept, no PR',
      why: 'You asked for no push. The next message goes on from there.',
      action: 'Open PR',
    });
    expect(keptText({ state: 'done', kept: { reason: 'Not yet.' }, pr: null })?.why).toBe('Not yet. The next message goes on from there.');
    expect(keptText({ state: 'done', kept: { reason: null }, pr: pr('merged') })).toEqual({
      title: 'Changes kept, no PR',
      why: 'The next message goes on from there.',
      action: 'Open PR',
    });
  });

  it('updates the PR that is open', () => {
    expect(keptText({ state: 'failed', kept: {}, pr: pr('open') })).toMatchObject({
      title: 'Changes kept, not in PR #7',
      action: 'Update PR',
    });
  });

  it('is nothing while the thread works, and with nothing kept', () => {
    expect(keptText({ state: 'running', kept: {}, pr: null })).toBeNull();
    expect(keptText({ state: 'done', kept: null, pr: null })).toBeNull();
    // A run from before this field.
    expect(keptText({ state: 'done', pr: null })).toBeNull();
  });
});
