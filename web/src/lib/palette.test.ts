import { describe, expect, it } from 'vitest';
import {
  actionEntries,
  ALL_LIMIT,
  flat,
  groups,
  hitEntry,
  itemEntry,
  mergeEntries,
  paletteKey,
  projectEntry,
  ranAction,
  rank,
  score,
  threadEntry,
  type Entry,
} from './palette';

const thread = (id: string, title: string, updated: number) => threadEntry({ id, space: 'sp-1', title, updated }, 'Billing');
const project = (id: string, name: string) => projectEntry({ id, name });
const item = (id: string, title: string, updated: number) =>
  itemEntry({ id, key: `BIL-${id}`, title, project: 'prj-1', updated }, 'Billing');
const actions = actionEntries({ offline: false, theme: 't-dark' });

const entries: Entry[] = [
  thread('t1', 'Retry failed payouts', 300),
  thread('t2', 'Why do payouts fail on Mondays?', 500),
  thread('t3', 'Docs site nav cleanup', 100),
  project('p1', 'Billing'),
  project('p2', 'Docs'),
  item('1', 'Payout retries back off', 400),
  item('2', 'Nav links on the docs site', 200),
  ...actions,
];

const titles = (es: Entry[]) => es.map((e) => e.title);

describe('score', () => {
  it('puts a title that starts with the text first, then a word, then inside, then the letters in order', () => {
    const e = (title: string) => ({ ...thread('x', title, 0) });
    expect(score(e('Payouts weekly'), 'pay')).toBe(100);
    expect(score(e('Retry payouts'), 'pay')).toBe(80);
    expect(score(e('Repayment plan'), 'pay')).toBe(60);
    expect(score(e('Retry failed payouts'), 'fail retr')).toBe(50);
    expect(score(e('Retry failed payouts'), 'rfp')).toBe(20);
    expect(score(e('Retry failed payouts'), 'zzz')).toBe(0);
  });

  it('finds the quiet line last, and keeps a search hit below the title matches', () => {
    expect(score(thread('x', 'Retry', 0), 'billing')).toBe(10);
    expect(score({ ...thread('x', 'Retry', 0), found: true }, 'monday')).toBe(15);
    expect(score({ ...thread('x', 'Monday payouts', 0), found: true }, 'monday')).toBe(100);
  });

  it('matches everything with nothing typed', () => {
    expect(score(thread('x', 'Anything', 0), '  ')).toBe(1);
  });
});

describe('rank', () => {
  it('orders by match, then the newest, and leaves out what does not match', () => {
    const threads = entries.filter((e) => e.tab === 'threads');
    expect(titles(rank(threads, 'payouts'))).toEqual(['Why do payouts fail on Mondays?', 'Retry failed payouts']);
    expect(titles(rank(threads, 'retry'))).toEqual(['Retry failed payouts']);
    expect(titles(rank(threads, ''))).toEqual([
      'Why do payouts fail on Mondays?',
      'Retry failed payouts',
      'Docs site nav cleanup',
    ]);
  });

  it('keeps the given order of entries with no time', () => {
    expect(titles(rank(actions, ''))).toEqual(titles(actions));
  });
});

describe('groups', () => {
  it('shows the recent threads and items, then the actions, with nothing typed', () => {
    const gs = groups(entries, '', 'all');
    expect(gs.map((g) => g.label)).toEqual(['Recent', 'Create', 'Go to', 'Run', 'Settings']);
    expect(titles(gs[0]!.entries)).toEqual([
      'Why do payouts fail on Mondays?',
      'Payout retries back off',
      'Retry failed payouts',
      'Nav links on the docs site',
      'Docs site nav cleanup',
    ]);
    expect(titles(flat(gs.slice(1)))).toEqual(titles(actions));
  });

  it('puts the actions that ran last first, then the rest in their groups', () => {
    const recent = actionEntries({ offline: false, theme: 't-dark', recent: { 'go-inbox': 20, 'quick-chat': 30 } });
    const gs = groups([...entries.filter((e) => e.tab !== 'actions'), ...recent], '', 'actions');
    expect(gs.map((g) => g.label)).toEqual(['Recent actions', 'Create', 'Go to', 'Run', 'Settings']);
    expect(titles(gs[0]!.entries)).toEqual(['Quick chat', 'Go to Inbox']);
    expect(titles(gs[2]!.entries)).not.toContain('Go to Inbox');
    // With text, the recent one wins a tie.
    const typed = groups(recent, 'go to', 'actions');
    expect(titles(typed[0]!.entries)[0]).toBe('Go to Inbox');
  });

  it('keeps the newest few recent actions', () => {
    let r = {};
    r = ranAction(r, 'go-inbox', 1);
    r = ranAction(r, 'go-work', 2);
    r = ranAction(r, 'search', 3);
    r = ranAction(r, 'go-inbox', 4);
    r = ranAction(r, 'quick-chat', 5);
    expect(Object.keys(r).sort()).toEqual(['go-inbox', 'quick-chat', 'search']);
  });

  it('groups by kind in a fixed order in All, then offers the search page', () => {
    const gs = groups(entries, 'docs', 'all');
    // The actions follow in their groups ("Keyboard shortcuts" has the letters of "docs" in order).
    expect(gs.map((g) => g.label)).toEqual(['Threads', 'Projects', 'Items', 'Run', '']);
    expect(titles(gs[0]!.entries)).toEqual(['Docs site nav cleanup']);
    expect(titles(gs[1]!.entries)).toEqual(['Docs']);
    expect(titles(gs[2]!.entries)).toEqual(['Nav links on the docs site']);
    expect(titles(gs[3]!.entries)).toEqual(['Keyboard shortcuts']);
    expect(gs[4]!.entries[0]!.target).toEqual({ kind: 'search', q: 'docs' });
  });

  it('shows only its kind in a tab', () => {
    expect(groups(entries, '', 'projects').map((g) => titles(g.entries))).toEqual([['Billing', 'Docs']]);
    const items = groups(entries, 'pay', 'items');
    expect(items.map((g) => g.label)).toEqual(['Items', '']);
    expect(titles(items[0]!.entries)).toEqual(['Payout retries back off']);
  });

  it('has no search row in Actions, nor without a word', () => {
    expect(groups(entries, 'theme', 'actions').map((g) => g.label)).toEqual(['Settings']);
    expect(groups(entries, ' -- ', 'all').some((g) => g.label === '')).toBe(false);
  });

  it('shows a few of each kind in All and more in the tab', () => {
    const many = Array.from({ length: 12 }, (_, i) => thread(`m${i}`, `Payout ${i}`, i));
    expect(groups(many, 'payout', 'all')[0]!.entries).toHaveLength(ALL_LIMIT);
    expect(groups(many, 'payout', 'threads')[0]!.entries).toHaveLength(12);
  });

  it('offers "Ask the Assistant" first in All when no title matches, and in Actions', () => {
    const all = groups(entries, ' why stuck? ', 'all', { ask: true });
    expect(all.map((g) => g.label)).toEqual(['Assistant', '']);
    expect(all[0]!.entries[0]).toMatchObject({
      key: 'ask',
      title: 'Ask the Assistant: why stuck?',
      target: { kind: 'ask', text: 'why stuck?' },
    });
    // A title has the text: Enter opens that thing, and the question comes after.
    expect(flat(groups(entries, 'docs', 'all', { ask: true })).map((e) => e.key).slice(-2)).toEqual(['ask', 'search']);
    // A hit that search adds later does not move the first row.
    const late = { ...thread('late', 'Why stuck?', 1), found: true };
    expect(flat(groups([...entries, late], 'why stuck?', 'all', { ask: true }))[0]!.key).toBe('ask');
    // In Actions it leads the matching actions, and stays when none match.
    expect(titles(flat(groups(entries, 'theme', 'actions', { ask: true })))).toEqual([
      'Ask the Assistant: theme',
      'Switch to the light theme',
    ]);
    expect(flat(groups(entries, 'zzz', 'actions', { ask: true })).map((e) => e.key)).toEqual(['ask']);
    // Not in the other tabs, not with nothing typed, not while no node answers.
    expect(flat(groups(entries, 'docs', 'threads', { ask: true })).some((e) => e.key === 'ask')).toBe(false);
    expect(flat(groups(entries, '  ', 'all', { ask: true })).some((e) => e.key === 'ask')).toBe(false);
    expect(flat(groups(entries, 'docs', 'all')).some((e) => e.key === 'ask')).toBe(false);
  });

  it('lists the entries flat in screen order', () => {
    const gs = groups(entries, 'docs', 'all');
    expect(flat(gs).map((e) => e.key)).toEqual(['thread:sp-1:t3', 'project:p2', 'item:prj-1:2', 'action:shortcuts', 'search']);
  });
});

describe('search hits', () => {
  const hit = {
    space: 'sp-1',
    project: 'prj-1',
    project_name: 'Billing',
    at: 50,
  };

  it('opens the thread of a message and the item of a work item', () => {
    expect(hitEntry({ ...hit, kind: 'message', id: 'm1', thread: 't9', thread_title: 'Old talk', snippet: 'about\nmondays' })).toMatchObject({
      key: 'thread:sp-1:t9',
      tab: 'threads',
      title: 'Old talk',
      hint: 'about mondays',
      found: true,
    });
    expect(hitEntry({ ...hit, kind: 'work_item', id: 'w1', snippet: 'BIL-3 Fix it\nbody' })).toMatchObject({
      key: 'item:prj-1:w1',
      tab: 'items',
      title: 'BIL-3 Fix it',
      target: { kind: 'item', project: 'prj-1', id: 'w1' },
    });
    expect(hitEntry({ ...hit, project: null, kind: 'pr', id: 'x', snippet: 'pr' })).toBeNull();
  });

  it('shows no marks around the words that match', () => {
    const parts = [{ text: 'BIL-3 Fix ' }, { text: 'payouts' }, { text: '\nbody' }];
    const snippet = 'BIL-3 Fix **payouts**\nbody';
    expect(hitEntry({ ...hit, kind: 'work_item', id: 'w1', snippet, parts })!.title).toBe('BIL-3 Fix payouts');
    expect(hitEntry({ ...hit, kind: 'message', id: 'm1', thread: 't9', snippet, parts })!.hint).toBe('BIL-3 Fix payouts body');
  });

  it('adds hits once, after the lists, and the list copy wins', () => {
    const local = [thread('t1', 'Retry failed payouts', 300)];
    const found = [
      hitEntry({ ...hit, kind: 'message', id: 'm1', thread: 't1', thread_title: 'Retry failed payouts', snippet: 'x' })!,
      hitEntry({ ...hit, kind: 'message', id: 'm2', thread: 't8', thread_title: 'Other', snippet: 'x' })!,
      hitEntry({ ...hit, kind: 'decision', id: 'd1', thread: 't8', thread_title: 'Other', snippet: 'y' })!,
    ];
    const merged = mergeEntries(local, found);
    expect(merged.map((e) => e.key)).toEqual(['thread:sp-1:t1', 'thread:sp-1:t8']);
    expect(merged[0]!.found).toBeUndefined();
  });
});

describe('actions', () => {
  it('lists every command of the shortcuts list, grouped, with the theme that is not on', () => {
    expect(titles(actions)).toEqual([
      'New chat',
      'New project',
      'Go to Threads',
      'Go to Inbox',
      'Go to Work',
      'Go to Agents',
      'Go to Nodes',
      'Go to Settings',
      'Search',
      'Quick chat',
      'Keyboard shortcuts',
      'Check for updates now',
      'Switch to the light theme',
    ]);
    expect(actions.map((a) => a.group)).toEqual([
      'Create',
      'Create',
      'Go to',
      'Go to',
      'Go to',
      'Go to',
      'Go to',
      'Go to',
      'Go to',
      'Run',
      'Run',
      'Settings',
      'Settings',
    ]);
    expect(titles(actionEntries({ offline: false, theme: 't-light' }))).toContain('Switch to the dark theme');
  });

  it('shows each shortcut, with Cmd on a Mac', () => {
    const key = (es: Entry[], t: string) => es.find((e) => e.title === t)?.keys;
    expect(key(actions, 'New chat')).toEqual(['N']);
    expect(key(actions, 'Go to Inbox')).toEqual(['G', 'I']);
    expect(key(actions, 'Quick chat')).toEqual(['Ctrl+J']);
    expect(key(actionEntries({ offline: false, theme: 't-dark', mac: true }), 'Quick chat')).toEqual(['⌘J']);
    expect(key(actions, 'New project')).toEqual([]);
  });

  it('leaves out the commands that this person does not have', () => {
    const t = titles(actionEntries({ offline: false, theme: 't-dark', hidden: ['go-nodes'] }));
    expect(t).not.toContain('Go to Nodes');
    expect(t).toContain('Go to Agents');
    expect(titles(actions)).toContain('Go to Nodes');
  });

  it('finds an action by its letters in order', () => {
    expect(titles(rank(actions, 'qc'))[0]).toBe('Quick chat');
    expect(titles(rank(actions, 'kbd'))[0]).toBe('Keyboard shortcuts');
  });

  it('leaves out the writes while no node answers', () => {
    expect(titles(actionEntries({ offline: true, theme: 't-dark' }))).toEqual([
      'New chat',
      'Go to Threads',
      'Go to Inbox',
      'Go to Work',
      'Go to Agents',
      'Go to Nodes',
      'Go to Settings',
      'Search',
      'Quick chat',
      'Keyboard shortcuts',
    ]);
  });
});

describe('paletteKey', () => {
  const s = { tab: 'all' as const, index: 0 };

  it('moves the selection around the ends', () => {
    expect(paletteKey(s, { key: 'ArrowDown' }, 3).state.index).toBe(1);
    expect(paletteKey({ ...s, index: 2 }, { key: 'ArrowDown' }, 3).state.index).toBe(0);
    expect(paletteKey(s, { key: 'ArrowUp' }, 3).state.index).toBe(2);
    expect(paletteKey(s, { key: 'ArrowDown' }, 0).state.index).toBe(0);
  });

  it('cycles the tabs with Tab and Shift+Tab, back to the first row', () => {
    const r = paletteKey({ ...s, index: 4 }, { key: 'Tab' }, 9);
    expect(r).toEqual({ state: { tab: 'threads', index: 0 }, handled: true });
    expect(paletteKey({ tab: 'actions', index: 0 }, { key: 'Tab' }, 9).state.tab).toBe('all');
    expect(paletteKey(s, { key: 'Tab', shiftKey: true }, 9).state.tab).toBe('actions');
  });

  it('opens with Enter when there is a row, and closes with Escape', () => {
    expect(paletteKey(s, { key: 'Enter' }, 2).run).toBe('open');
    expect(paletteKey(s, { key: 'Enter' }, 0).run).toBeUndefined();
    expect(paletteKey(s, { key: 'Escape' }, 2).run).toBe('close');
  });

  it('leaves the other keys to the field', () => {
    expect(paletteKey(s, { key: 'a' }, 2)).toEqual({ state: s, handled: false });
    expect(paletteKey(s, { key: 'ArrowLeft' }, 2).handled).toBe(false);
  });
});
