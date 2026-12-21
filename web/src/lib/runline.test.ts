import { describe, expect, it } from 'vitest';
import { liveText } from './runline';

describe('liveText', () => {
  it('shows why a queued run waits', () => {
    expect(liveText({ state: 'queued', activity: 'Waiting for a free node', waiting: 'Waiting for a node with: label gpu' })).toBe(
      'Waiting for a node with: label gpu',
    );
    expect(liveText({ state: 'queued', activity: 'Waiting for a free node', waiting: null })).toBe('Waiting for a free node');
    expect(liveText({ state: 'queued', activity: null, waiting: null })).toBe('Waiting for a free sandbox');
  });

  it('shows what a running run does, never an old reason', () => {
    expect(liveText({ state: 'running', activity: 'Thinking', waiting: 'Waiting for a free slot (1 node, busy)' })).toBe('Thinking');
    expect(liveText({ state: 'running', activity: null, waiting: null })).toBe('Working');
  });
});
