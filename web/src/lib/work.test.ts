import { describe, expect, it } from 'vitest';
import { needsYou, recentThreads, phoneWorkLine, threadGroups, workGroups, workLine } from './work';

const th = (state: string) => ({ state, worker: 'Rook' });
const pr = (checks: string, review: string | null = null) => ({ number: 7, checks, review });

describe('recentThreads', () => {
  it('has the threads that changed last, the newest first', () => {
    const t = [3, 9, 1, 5].map((updated) => ({ updated }));
    expect(recentThreads(t, 3).map((x) => x.updated)).toEqual([9, 5, 3]);
    expect(t[0]?.updated).toBe(3);
  });

  it('leaves the archived ones out, so the next one takes the place', () => {
    const t = [{ updated: 9, archived: true }, { updated: 5, archived: false }, { updated: 3 }];
    expect(recentThreads(t, 2).map((x) => x.updated)).toEqual([5, 3]);
  });
});

describe('threadGroups', () => {
  it('puts each thread in one group', () => {
    const t = [
      { id: 'a', state: 'running' },
      { id: 'b', state: 'needs_you', archived: true },
      { id: 'c', state: 'idle', archived: false },
      { id: 'd', state: 'done', archived: true },
      { id: 'e', state: 'failed' },
    ];
    const g = threadGroups(t);
    const ids = (l: typeof t) => l.map((x) => x.id).join('');
    expect([ids(g.running), ids(g.recent), ids(g.archived)]).toEqual(['ab', 'ce', 'd']);
  });
});

describe('workLine', () => {
  it('says what goes on with the item now', () => {
    expect(workLine({ state: 'doing' }, th('needs_you'))).toBe('Rook asks you');
    expect(workLine({ state: 'doing' }, th('failed'))).toBe('Rook stopped');
    expect(workLine({ state: 'review', prs: [pr('pending')] }, th('running'))).toBe('Rook is working · PR #7');
    expect(workLine({ state: 'review', prs: [pr('failed')] }, th('done'))).toBe('CI failed · PR #7');
    expect(workLine({ state: 'review', prs: [pr('passed', 'approved')] }, th('done'))).toBe('Approved · PR #7');
    expect(workLine({ state: 'review', prs: [pr('passed')] }, undefined)).toBe('CI passed · PR #7');
    const both = [pr('passed', 'approved'), pr('pending')];
    expect(workLine({ state: 'review', prs: both }, undefined)).toBe('Checks running · 2 PRs');
    expect(workLine({ state: 'review', prs: [pr('passed'), pr('failed')] }, undefined)).toBe('CI failed · 2 PRs');
    expect(workLine({ state: 'todo' }, undefined)).toBe('');
  });
});

describe('workGroups', () => {
  it('puts what needs you first, then review, progress, todo and done', () => {
    const items = [
      { id: 'a', state: 'todo' },
      { id: 'b', state: 'review', prs: [pr('failed')] },
      { id: 'c', state: 'review', prs: [pr('passed')] },
      { id: 'd', state: 'doing' },
      { id: 'e', state: 'done', prs: [pr('failed')] },
    ];
    const g = workGroups(items, (i) => (i.id === 'd' ? th('needs_you') : undefined));
    expect(g.map((x) => [x.key, x.items.map((i) => i.id)])).toEqual([
      ['needs', ['b', 'd']],
      ['review', ['c']],
      ['doing', []],
      ['todo', ['a']],
      ['done', ['e']],
    ]);
  });
  it('a done item never needs you', () => {
    expect(needsYou({ state: 'done', prs: [pr('failed')] }, th('failed'))).toBe(false);
  });
});

describe('phoneWorkLine', () => {
  it('puts the key first, then what goes on or who works on it', () => {
    expect(phoneWorkLine({ key: 'BIL-220', state: 'doing' }, th('needs_you'))).toBe('BIL-220 · Rook asks you');
    expect(phoneWorkLine({ key: 'BIL-217', state: 'doing' }, th('done'))).toBe('BIL-217 · Rook');
    expect(phoneWorkLine({ key: 'BIL-212', state: 'review', prs: [pr('passed', 'approved')] }, undefined)).toBe(
      'BIL-212 · Approved · PR #7',
    );
    expect(phoneWorkLine({ key: 'BIL-230', state: 'todo' }, undefined)).toBe('BIL-230');
  });
});
