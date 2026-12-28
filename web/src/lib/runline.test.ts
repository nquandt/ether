import { describe, expect, it } from 'vitest';
import { liveText, quietOf } from './runline';

describe('quietOf', () => {
  const quiet = { command: 'npm run dev', since: 1 };

  it('is there only while the command can still run', () => {
    expect(quietOf({ state: 'running', stop_requested: false, quiet })).toEqual(quiet);
    expect(quietOf({ state: 'running', stop_requested: true, quiet })).toBeNull();
    expect(quietOf({ state: 'stopped', stop_requested: false, quiet })).toBeNull();
    expect(quietOf({ state: 'running', stop_requested: false })).toBeNull();
  });
});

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
