import { describe, expect, it } from 'vitest';
import {
  bodyAndCommand,
  budgetText,
  ciText,
  closesItself,
  headText,
  isProblem,
  itemLine,
  itemTone,
  needLine,
  openItems,
  partOf,
  resolvedText,
  runText,
  updates,
  updatesSummary,
  waitText,
  type Item,
  type Th,
} from './inbox';

const NOW = 1_800_000_000_000;
const item = (id: string, over: Partial<Item> = {}): Item => ({
  id,
  kind: 'question',
  title: `Item ${id}`,
  created: NOW - 1000,
  ...over,
});
const thread = (id: string, over: Partial<Th> = {}): Th => ({
  id,
  space: 'team',
  title: `Thread ${id}`,
  state: 'done',
  worker: 'Rook',
  project: 'p1',
  updated: NOW - 500,
  ...over,
});
const where = (p: string | null | undefined) => (p === 'p1' ? 'Billing' : 'My space');

describe('needLine', () => {
  it('counts what needs you, as on the board', () => {
    expect(needLine(0)).toBe('Nothing needs you');
    expect(needLine(1)).toBe('1 needs you');
    expect(needLine(3)).toBe('3 need you');
  });
});

describe('openItems', () => {
  it('keeps the open items, newest first, problems included', () => {
    const list = [
      item('a', { created: NOW - 3000 }),
      item('b', { created: NOW - 1000, kind: 'failed' }),
      item('c', { resolved: NOW - 10 }),
      item('d', { snoozed_until: NOW + 60_000 }),
      item('e', { snoozed_until: NOW - 60_000, created: NOW - 2000 }),
    ];
    expect(openItems(list, NOW).map((i) => i.id)).toEqual(['b', 'e', 'a']);
    expect(openItems(undefined, NOW)).toEqual([]);
  });
});

describe('itemLine', () => {
  it('names who asks, or the kind of a problem', () => {
    expect(itemLine(item('a'), 'Rook', 'Billing')).toBe('Rook · Billing');
    expect(itemLine(item('a'), undefined, 'Billing')).toBe('Question · Billing');
    expect(itemLine(item('a', { kind: 'budget' }), 'Rook', 'Billing', '$32 of $40')).toBe('Budget · Billing · $32 of $40');
    expect(itemLine(item('a', { kind: 'review' }), 'Rook', 'Billing', 'CI passed')).toBe('Rook · Billing · CI passed');
    // An effect that Ether gave up on (Retry in the item) reads as a problem.
    expect(itemLine(item('a', { kind: 'problem' }), 'Rook', 'Billing')).toBe('Problem · Billing');
  });

  it('names the cause of a problem, with no place when it has none', () => {
    const git = item('a', { kind: 'problem', about: { cause: 'git_connection', subject: 'g1' } });
    expect(itemLine(git, undefined, undefined)).toBe('Git connection');
    expect(headText(git, undefined, undefined, undefined)).toBe('Git connection');
  });
});

describe('headText', () => {
  it('says who asks, where, and for which work item', () => {
    expect(headText(item('a'), 'Rook', 'Billing', 'BIL-212')).toBe('Rook asks · Billing · BIL-212');
    expect(headText(item('a', { kind: 'review' }), 'Rook', 'Billing', undefined)).toBe('Rook asks for a review · Billing');
    expect(headText(item('a', { kind: 'failed' }), 'Rook', 'Billing', undefined)).toBe('Failed · Billing');
  });
});

describe('itemTone', () => {
  const about = (cause: NonNullable<Item['about']>['cause']) => itemTone({ kind: 'problem', about: { cause, subject: 'x' } });
  it('is red for what stopped and amber for what waits', () => {
    expect(about('agent_stopped')).toBe('danger');
    expect(itemTone({ kind: 'failed' })).toBe('danger');
    expect(itemTone({ kind: 'certificate' })).toBe('warn');
    for (const c of ['budget_used', 'git_connection', 'model_sign_in'] as const) expect(about(c)).toBe('warn');
    expect(itemTone({ kind: 'question' })).toBe('warn');
  });
});

describe('a certificate that ends soon', () => {
  const i = { kind: 'certificate' as const, body: 'It ends.\n\nether owner --dir <owner-folder> renew --node n1' };
  it('has its command apart from the text', () => {
    expect(bodyAndCommand(i)).toEqual({ text: 'It ends.', command: 'ether owner --dir <owner-folder> renew --node n1' });
    expect(bodyAndCommand({ kind: 'problem', body: i.body })).toEqual({ text: i.body });
  });
  it('closes by itself and is in no project', () => {
    expect(closesItself(i)).toBe(true);
    expect(resolvedText(i)).toBe('Closed');
    expect(closesItself({ kind: 'question' })).toBe(false);
  });
});

describe('partOf', () => {
  const q = item('q');
  const p = item('p', { kind: 'budget' });
  const ups = [{ key: 'u', at: 1, title: 'x', line: 'y', item: 'z' }];
  it('shows updates only in All, and only problems in Problems', () => {
    expect(partOf('all', [q, p], ups)).toEqual({ open: [q, p], ups });
    expect(partOf('needs', [q, p], ups)).toEqual({ open: [q, p], ups: [] });
    expect(partOf('problems', [q, p], ups)).toEqual({ open: [p], ups: [] });
  });
});

describe('the state on a row', () => {
  it('reads the checks of the open PRs', () => {
    expect(ciText([{ number: 1, checks: 'passed' }])).toBe('CI passed');
    expect(ciText([{ number: 1, checks: 'passed' }, { number: 2, checks: 'pending' }])).toBe('CI running');
    expect(ciText([{ number: 1, checks: 'failed', state: 'merged' }, { number: 2, checks: 'passed', state: 'open' }])).toBe('CI passed');
    expect(ciText([{ number: 1, checks: 'none' }])).toBe('');
    expect(ciText(undefined)).toBe('');
  });
  it('reads the budget and the run', () => {
    expect(budgetText({ spent_cents: 3200, budget_cents: 4000 })).toBe('$32 of $40');
    expect(budgetText({ spent_cents: 3250, budget_cents: 4000 })).toBe('$32.50 of $40');
    expect(budgetText(undefined)).toBe('');
    expect(runText({ step: 6, plan: [], spent_cents: 184 })).toBe('Step 6 · $1.84 so far');
    expect(runText(null)).toBe('');
  });
  it('says what a waiting run does', () => {
    expect(waitText('Rook', { parked: true })).toContain('uses no sandbox');
    expect(waitText('Rook', { parked: false })).toContain('no time limit');
  });
});

describe('updates', () => {
  it('lists handled items and finished project runs, newest first', () => {
    const items = [
      item('ans', { resolved: NOW - 100, answer: 'Keep as redirect', project: 'p1' }),
      item('dis', { resolved: NOW - 300 }),
      item('snz', { snoozed_until: NOW + 60_000, created: NOW - 400, project: 'p1' }),
      item('open'),
    ];
    const threads = [
      thread('fin', { updated: NOW - 200 }),
      thread('pr', { updated: NOW - 50, state: 'idle', prs: [{ number: 41 }] }),
      thread('chat', { project: null, updated: NOW - 10 }),
      thread('run', { state: 'running', updated: NOW - 5 }),
      thread('idle', { state: 'idle', updated: NOW - 5 }),
    ];
    const list = updates(items, threads, where, NOW);
    expect(list.map((u) => u.key)).toEqual(['t-pr', 'i-ans', 't-fin', 'i-dis', 'i-snz']);
    expect(list[0]).toMatchObject({ title: 'Rook opened PR #41', line: 'Billing · Thread pr', thread: { space: 'team', id: 'pr' } });
    expect(list[1]).toMatchObject({ title: 'Item ans', line: 'Answered: Keep as redirect · Billing', item: 'ans' });
    expect(list[2]).toMatchObject({ title: 'Rook finished', line: 'Billing · Thread fin' });
    expect(list[3]).toMatchObject({ line: 'Dismissed · My space' });
    expect(list[4]).toMatchObject({ line: 'Snoozed · Billing' });
  });

  it('says that Ether corrected the checks of a PR, and in how many tries', () => {
    const fixed = (tries: number) => [{ number: 96, ci_fixed: { at: NOW - 60, tries } }];
    const list = updates([], [thread('a', { state: 'idle', prs: fixed(2) })], where, NOW);
    expect(list.map((u) => u.key)).toEqual([`c-a-96-${NOW - 60}`, 't-a']);
    expect(list[0]).toMatchObject({ title: 'CI fixed on PR #96', line: 'Rook · Billing · 2 tries', thread: { space: 'team', id: 'a' } });
    expect(updates([], [thread('a', { state: 'running', prs: fixed(1) })], where, NOW)[0]?.line).toBe('Rook · Billing · 1 try');
  });

  it('does not say that a person dismissed a problem that closed by itself', () => {
    const p = item('p', { kind: 'problem', resolved: NOW - 5, about: { cause: 'git_connection', subject: 'g' } });
    expect(updates([p], [], where, NOW)[0]?.line).toBe('Closed · Git connection');
  });

  it('is empty with no data', () => {
    expect(updates(undefined, undefined, where, NOW)).toEqual([]);
  });
});

describe('updatesSummary', () => {
  const u = (title: string) => ({ key: title, at: 0, title, line: '', item: title });
  it('names the first two and counts the rest', () => {
    expect(updatesSummary([u('CI fixed on #96'), u('Quill finished'), u('a'), u('b')])).toEqual({
      title: '4 updates',
      line: 'CI fixed on #96, Quill finished, and 2 more',
    });
    expect(updatesSummary([u('One')])).toEqual({ title: '1 update', line: 'One' });
    expect(updatesSummary([u('One'), u('Two')])).toEqual({ title: '2 updates', line: 'One and Two' });
  });
});

describe('a request to join a project', () => {
  const i = { id: 'j', kind: 'join' as const, title: 'Ben asks to join Billing', created: 1, project: 'p1' };
  const line = (more: object) => updates([{ ...i, resolved: 2, ...more }], [], () => 'Billing', 3)[0]?.line;
  it('needs an answer and is no problem', () => {
    expect(headText(i, undefined, 'Billing', undefined)).toBe('Request to join · Billing');
    expect(isProblem(i)).toBe(false);
  });
  it('tells the members and the person how it ended', () => {
    expect(line({ answer: 'Decline' })).toBe('Answered: Decline · Billing');
    expect(line({})).toBe('Request to join · Billing');
    expect(line({ project: null })).toBe('Request to join');
  });
});
