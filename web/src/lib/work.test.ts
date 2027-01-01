import { describe, expect, it } from 'vitest';
import { capTodo, decisionLine, decisionOf, itemTone, needsYou, recentThreads, phoneWorkLine, statusLine, threadGroups, workGroups, workLine } from './work';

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

  it('does not let a subagent change the Recent sidebar', () => {
    const t = [{ updated: 10, helper: { parent: 'p' } }, { updated: 5 }, { updated: 3 }];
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
    expect(workLine({ state: 'review', prs: [pr('failed')] }, th('done'))).toBe('CI failed on PR #7');
    expect(workLine({ state: 'review', prs: [pr('failed')] }, th('done'), true)).toBe('CI failed · PR #7');
    expect(workLine({ state: 'review', prs: [pr('passed', 'approved')] }, th('done'))).toBe('Approved · PR #7');
    expect(workLine({ state: 'review', prs: [pr('passed')] }, undefined)).toBe('CI passed · PR #7');
    const both = [pr('passed', 'approved'), pr('pending')];
    expect(workLine({ state: 'review', prs: both }, undefined)).toBe('CI runs · 2 PRs');
    expect(workLine({ state: 'review', prs: [pr('passed'), pr('failed')] }, undefined)).toBe('CI failed on PR #7');
    expect(workLine({ state: 'todo' }, undefined)).toBe('');
  });

  it('says the run, its step and the question when the server sends them', () => {
    const run = { ...th('running'), run_number: 43, step: 12, plan_size: 9, plan_done: 5 };
    expect(workLine({ state: 'doing' }, run)).toBe('Run 43 · step 6 of ~9');
    expect(workLine({ state: 'doing' }, run, true)).toBe('Run 43');
    expect(workLine({ state: 'doing' }, { ...th('running'), run_number: 44 })).toBe('Queued for Rook');
    const asks = { ...th('needs_you'), question: 'Which rate?' };
    expect(workLine({ state: 'doing' }, asks)).toBe('Rook asks: Which rate?');
    expect(workLine({ state: 'doing' }, asks, true)).toBe('Rook asks you');
  });

  it('says that a merged PR is merged, also when it was approved', () => {
    const merged = { ...pr('passed', 'approved'), state: 'merged' };
    expect(workLine({ state: 'done', prs: [merged] }, th('idle'))).toBe('Merged · PR #7');
    expect(workLine({ state: 'done', prs: [merged] }, th('needs_you'))).toBe('Merged · PR #7');
    expect(workLine({ state: 'review', prs: [{ ...merged, state: 'closed' }] }, undefined)).toBe('Closed · PR #7');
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
    expect(phoneWorkLine({ key: 'BIL-231', state: 'todo' }, undefined, 'Ana Ruiz')).toBe('BIL-231 · Ana Ruiz');
    const item = { key: 'BIL-212', state: 'review', prs: [pr('passed', 'approved')] };
    expect(phoneWorkLine(item, th('idle'))).toBe('BIL-212 · Rook · approved · PR #7');
    expect(phoneWorkLine({ ...item, prs: [pr('failed')] }, th('idle'))).toBe('BIL-212 · Rook · CI failed · PR #7');
  });
});

describe('threadGroups with CI', () => {
  it('keeps a thread under Running while its CI runs', () => {
    const t = [
      { id: 'a', state: 'idle', prs: [pr('pending')] },
      { id: 'b', state: 'idle', prs: [{ ...pr('pending'), state: 'merged' }] },
      { id: 'c', state: 'failed', prs: [pr('pending')] },
      { id: 'd', state: 'idle', archived: true, prs: [pr('pending')] },
    ];
    const g = threadGroups(t);
    expect([g.running.map((x) => x.id), g.recent.map((x) => x.id), g.archived.map((x) => x.id)]).toEqual([['a'], ['b', 'c'], ['d']]);
  });
});

describe('capTodo', () => {
  it('limits only a long Todo group', () => {
    const items = Array.from({ length: 12 }, (_, n) => n);
    expect(capTodo({ key: 'todo', items }, false)).toEqual({ shown: items.slice(0, 8), more: 4 });
    expect(capTodo({ key: 'todo', items }, true).more).toBe(0);
    expect(capTodo({ key: 'todo', items: items.slice(0, 9) }, false).more).toBe(0);
    expect(capTodo({ key: 'done', items }, false).more).toBe(0);
  });
});

describe('the page of an item', () => {
  const url = 'https://git.example/pull/7';
  const full = (checks: string, review: string | null = null, more = {}) => ({
    ...pr(checks, review),
    url,
    check_counts: { passed: 5, failed: 0, running: 0, total: 5 },
    ...more,
  });
  const item = (...prs: ReturnType<typeof full>[]) => ({ state: 'review', prs });

  it('has a status line and a color', () => {
    expect(statusLine(item(full('passed')), 'Rook')).toBe('In review · Rook · PR #7');
    expect(statusLine({ state: 'todo' }, undefined)).toBe('Todo');
    expect(itemTone(item(full('failed')), th('idle'))).toBe('danger');
    expect(itemTone({ state: 'doing' }, th('needs_you'))).toBe('warn');
    expect(itemTone(item(full('passed')), th('idle'))).toBe('violet');
    expect(itemTone({ state: 'done', prs: [full('failed')] }, th('failed'))).toBe('ok');
  });

  it('opens an approved PR on its host to merge it', () => {
    const i = item(full('passed', 'approved'));
    const d = decisionOf(i, th('idle'));
    expect(d).toMatchObject({
      kind: 'merge',
      lead: 'Ready to merge.',
      text: 'Approved and 5 checks passed. Rook cannot merge its own work.',
      links: [{ label: 'Merge in GitHub', url }],
      ask: 'Ask Rook for a change',
    });
    expect(decisionLine(d!, i.prs)).toBe('Approved · 5 checks passed');
  });

  it('names Azure DevOps, and each PR when there are several', () => {
    const ado = full('passed', 'approved', { host: 'azure_devops', repo: 'shop/web' });
    expect(decisionOf(item(ado), undefined)?.links[0]?.label).toBe('Merge in Azure DevOps');
    const two = decisionOf(item(ado, full('passed', 'approved', { host: 'github', repo: 'team/app', number: 8 })), undefined);
    expect(two?.links.map((l) => l.label)).toEqual(['Merge web #7 in Azure DevOps', 'Merge app #8 in GitHub']);
  });

  it('asks for the next step that fits', () => {
    expect(decisionOf(item(full('passed')), th('idle'))?.kind).toBe('review');
    expect(decisionOf(item(full('failed', 'approved')), th('idle'))).toMatchObject({ kind: 'fix', lead: 'CI failed', text: 'on PR #7', ask: 'Ask Rook to fix' });
    expect(decisionOf(item(full('passed', 'changes_requested')), th('idle'))?.kind).toBe('changes');
    expect(decisionOf({ state: 'doing' }, { ...th('needs_you'), question: 'Which rate?' })).toMatchObject({ kind: 'answer', text: 'Which rate?' });
  });

  it('says what failed over the docked button', () => {
    const i = item(full('failed', null, { failed_checks: ['lint'] }));
    expect(decisionLine(decisionOf(i, th('idle'))!, i.prs)).toBe('CI failed on PR #7 · lint');
    expect(decisionLine(decisionOf({ state: 'doing' }, th('failed'))!, [])).toBe('Rook stopped');
  });

  it('has no decision while work goes on, or when it is over', () => {
    expect(decisionOf(item(full('pending', 'approved')), th('idle'))).toBeNull();
    expect(decisionOf(item(full('passed', 'approved')), th('running'))).toBeNull();
    expect(decisionOf(item(full('passed', 'approved', { state: 'merged' })), th('idle'))).toBeNull();
    expect(decisionOf({ state: 'done', prs: [full('failed')] }, th('failed'))).toBeNull();
  });
});
