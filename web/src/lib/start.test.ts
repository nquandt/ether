import { describe, expect, it } from 'vitest';
import type { Start, StartStep } from '../api/client';
import { isStarting, startLine, startProblem, stepTime } from './start';

const step = (state: StartStep['state'], started: number, ended: number | null): StartStep => ({ what: 'clone', state, title: 'x', started, ended });
const start = (steps: StartStep[], ready: number | null = null): Start => ({ at: 1, steps, ready });

describe('the start of a sandbox', () => {
  it('counts while it starts', () => {
    const s = start([step('done', 1000, 5000), step('running', 5000, null)]);
    expect(isStarting(s, true)).toBe(true);
    expect(startLine(s, null, 13_000, true)).toBe('Starting the sandbox · 12s');
    expect(stepTime(s.steps[0]!, 99_000)).toBe('4s');
    expect(stepTime(s.steps[1]!, 13_000)).toBe('8s');
    // The clock of the browser can be behind the one of the node.
    expect(stepTime(s.steps[1]!, 4000)).toBe('< 1s');
  });

  it('is one line when it is ready', () => {
    const s = start([step('done', 1000, 5000), step('failed', 5000, 42_000)], 42_000);
    expect(isStarting(s, true)).toBe(false);
    expect(startLine(s, 'Set up on mini-1', 0, true)).toBe('Set up on mini-1 · 2 steps · 41s');
    expect(startLine(s, null, 0, true)).toBe('Set up the sandbox · 2 steps · 41s');
    expect(startProblem(s)?.started).toBe(5000);
  });

  it('says that it did not get ready', () => {
    expect(startLine(start([step('failed', 1, 2)]), 'Set up on a', 3, false)).toBe('The sandbox did not start');
    expect(startLine(start([step('stopped', 1, 2)]), null, 3, true)).toBe('Stopped while the sandbox started');
  });

  it('goes on between two steps, as long as the run works', () => {
    for (const last of ['done', 'failed'] as const) {
      const s = start([step('done', 1000, 2000), step(last, 2000, 4000)]);
      expect(isStarting(s, true)).toBe(true);
      expect(startLine(s, null, 5000, true)).toBe('Starting the sandbox · 4s');
      expect(isStarting(s, false)).toBe(false);
      expect(startLine(s, null, 5000, false)).toBe('The sandbox did not start');
    }
  });
});
