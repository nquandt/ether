import { describe, expect, it } from 'vitest';
import { atOnce, helperLine, helpersSpend, helperState, lowerMax, waitsText } from './helpers';

const h = (over: object = {}) => ({ state: 'running', started: 1_000_000, ended: null, spent_cents: 12, question: null, ...over });

describe('waitsText', () => {
  it('says how many helpers a run waits for', () => {
    expect(waitsText({ state: 'needs_input', waits_on: { helpers: ['a', 'b'] } })).toBe('Waits for 2 subagents');
    expect(waitsText({ state: 'needs_input', waits_on: { helpers: ['a'] } })).toBe('Waits for a subagent');
  });

  it('says nothing for a question and for a run that works', () => {
    expect(waitsText({ state: 'needs_input' })).toBeNull();
    expect(waitsText({ state: 'running', waits_on: null })).toBeNull();
    expect(waitsText(null)).toBeNull();
  });
});

describe('helperLine', () => {
  it('has the state, the time and the cost', () => {
    expect(helperLine(h(), 1_000_000 + 3 * 60_000)).toBe('Works · 3m · $0.12');
    expect(helperLine(h({ state: 'done', ended: 1_010_000 }))).toBe('Finished · under a minute · $0.12');
  });

  it('says what the helper changed', () => {
    const done = { state: 'done', ended: 1_010_000 };
    const changes = { files: [{}, {}], additions: 3, deletions: 1 };
    expect(helperLine(h({ ...done, changes }))).toBe('Finished · under a minute · $0.12 · changed 2 files, +3 -1');
    expect(helperLine(h({ ...done, changes: { files: [], additions: 0, deletions: 0 } }))).toBe('Finished · under a minute · $0.12');
  });

  it('asks its agent, not the person', () => {
    expect(helperState(h({ state: 'needs_input', question: 'Which branch?' }))).toEqual({ tone: 'warn', text: 'Asks its agent' });
  });
});

describe('helpersSpend', () => {
  it('says what all helpers of a thread cost', () => {
    expect(helpersSpend([])).toBeNull();
    expect(helpersSpend([h(), h({ spent_cents: 8 })])).toBe('and $0.20 for 2 subagents of this thread');
  });
});

describe('the settings', () => {
  it('offer 1 to the maximum', () => {
    expect(atOnce(2).map((o) => o.value)).toEqual(['1', '2']);
  });

  it('say when this Ether allows less than the project wants', () => {
    expect(lowerMax(3, 3)).toBeNull();
    expect(lowerMax(3, 1)).toContain('at most 1');
    expect(lowerMax(1, 0)).toContain('off for everyone');
  });
});
