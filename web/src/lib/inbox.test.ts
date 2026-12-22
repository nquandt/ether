import { describe, expect, it } from 'vitest';
import { itemLine, needLine, openItems, updates, updatesSummary, type Item, type Th } from './inbox';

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
    expect(itemLine(item('a'), 'Rook', 'Billing', 'Question')).toBe('Rook · Billing');
    expect(itemLine(item('a'), undefined, 'Billing', 'Question')).toBe('Question · Billing');
    expect(itemLine(item('a', { kind: 'budget' }), 'Rook', 'Billing', 'Budget')).toBe('Budget · Billing');
    // An effect that Ether gave up on (Retry in the item) reads as a problem.
    expect(itemLine(item('a', { kind: 'problem' }), 'Rook', 'Billing', 'Problem')).toBe('Problem · Billing');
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
