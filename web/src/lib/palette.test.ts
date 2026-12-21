import { describe, expect, it } from 'vitest';
import {
  actionEntries,
  ALL_LIMIT,
  flat,
  groups,
  hitEntry,
  isMac,
  isPaletteKey,
  itemEntry,
  mergeEntries,
  paletteKey,
  paletteShortcut,
  projectEntry,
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
    expect(gs.map((g) => g.label)).toEqual(['Recent', 'Actions']);
    expect(titles(gs[0]!.entries)).toEqual([
      'Why do payouts fail on Mondays?',
      'Payout retries back off',
      'Retry failed payouts',
      'Nav links on the docs site',
      'Docs site nav cleanup',
    ]);
    expect(titles(gs[1]!.entries)).toEqual(titles(actions));
  });

  it('groups by kind in a fixed order in All, then offers the search page', () => {
    const gs = groups(entries, 'docs', 'all');
    expect(gs.map((g) => g.label)).toEqual(['Threads', 'Projects', 'Items', '']);
    expect(titles(gs[0]!.entries)).toEqual(['Docs site nav cleanup']);
    expect(titles(gs[1]!.entries)).toEqual(['Docs']);
    expect(titles(gs[2]!.entries)).toEqual(['Nav links on the docs site']);
    expect(gs[3]!.entries[0]!.target).toEqual({ kind: 'search', q: 'docs' });
  });

  it('shows only its kind in a tab', () => {
    expect(groups(entries, '', 'projects').map((g) => titles(g.entries))).toEqual([['Billing', 'Docs']]);
    const items = groups(entries, 'pay', 'items');
    expect(items.map((g) => g.label)).toEqual(['Items', '']);
    expect(titles(items[0]!.entries)).toEqual(['Payout retries back off']);
  });

  it('has no search row in Actions, nor without a word', () => {
    expect(groups(entries, 'theme', 'actions').map((g) => g.label)).toEqual(['Actions']);
    expect(groups(entries, ' -- ', 'all').some((g) => g.label === '')).toBe(false);
  });

  it('shows a few of each kind in All and more in the tab', () => {
    const many = Array.from({ length: 12 }, (_, i) => thread(`m${i}`, `Payout ${i}`, i));
    expect(groups(many, 'payout', 'all')[0]!.entries).toHaveLength(ALL_LIMIT);
    expect(groups(many, 'payout', 'threads')[0]!.entries).toHaveLength(12);
  });

  it('offers "Ask the Assistant" first in All and in Actions when text is typed', () => {
    const all = groups(entries, ' why stuck? ', 'all', { ask: true });
    expect(all.map((g) => g.label)).toEqual(['Assistant', '']);
    expect(all[0]!.entries[0]).toMatchObject({
      key: 'ask',
      title: 'Ask the Assistant: why stuck?',
      target: { kind: 'ask', text: 'why stuck?' },
    });
    expect(flat(groups(entries, 'docs', 'all', { ask: true }))[0]!.key).toBe('ask');
    // In Actions it leads the matching actions, and stays when none match.
    expect(titles(groups(entries, 'theme', 'actions', { ask: true })[0]!.entries)).toEqual([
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
    expect(flat(gs).map((e) => e.key)).toEqual(['thread:sp-1:t3', 'project:p2', 'item:prj-1:2', 'search']);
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
  it('has the places and the writes, and the theme that is not on', () => {
    expect(titles(actions)).toEqual([
      'New thread',
      'New project',
      'Go to Inbox',
      'Go to Nodes',
      'Go to Settings',
      'Check for updates now',
      'Switch to the light theme',
    ]);
    expect(titles(actionEntries({ offline: false, theme: 't-light' }))).toContain('Switch to the dark theme');
  });

  it('leaves out the writes while no node answers', () => {
    expect(titles(actionEntries({ offline: true, theme: 't-dark' }))).toEqual([
      'New thread',
      'Go to Inbox',
      'Go to Nodes',
      'Go to Settings',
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

type Ev = {
  key: string;
  ctrlKey: boolean;
  metaKey: boolean;
  altKey: boolean;
  shiftKey: boolean;
  repeat: boolean;
  defaultPrevented: boolean;
  preventDefault: () => void;
};

function ev(p: Partial<Ev>): Ev {
  const e: Ev = {
    key: 'k',
    ctrlKey: false,
    metaKey: false,
    altKey: false,
    shiftKey: false,
    repeat: false,
    defaultPrevented: false,
    preventDefault: () => {
      e.defaultPrevented = true;
    },
    ...p,
  };
  return e;
}

describe('the palette key', () => {
  it('is Ctrl+K, or Cmd+K on a Mac', () => {
    expect(isPaletteKey(ev({ ctrlKey: true }), false)).toBe(true);
    expect(isPaletteKey(ev({ ctrlKey: true, key: 'K' }), false)).toBe(true);
    expect(isPaletteKey(ev({ metaKey: true }), false)).toBe(false);
    expect(isPaletteKey(ev({ metaKey: true }), true)).toBe(true);
    expect(isPaletteKey(ev({ ctrlKey: true }), true)).toBe(false);
    expect(isPaletteKey(ev({ ctrlKey: true, shiftKey: true }), false)).toBe(false);
    expect(isPaletteKey(ev({ ctrlKey: true, altKey: true }), false)).toBe(false);
    expect(isPaletteKey(ev({}), false)).toBe(false);
    expect(isMac('MacIntel')).toBe(true);
    expect(isMac('iPhone')).toBe(true);
    expect(isMac('Win32')).toBe(false);
  });

  it('toggles once for one press, even when two listeners see it', () => {
    let n = 0;
    const a = paletteShortcut(() => n++, false);
    const b = paletteShortcut(() => n++, false);
    const e = ev({ ctrlKey: true });
    a(e);
    b(e);
    a(e);
    expect(n).toBe(1);
    expect(e.defaultPrevented).toBe(true);
  });

  it('does not repeat while the key is held, and keeps the browser from taking it', () => {
    let n = 0;
    const on = paletteShortcut(() => n++, false);
    const held = ev({ ctrlKey: true, repeat: true });
    on(held);
    expect(n).toBe(0);
    expect(held.defaultPrevented).toBe(true);
  });

  it('leaves other keys alone', () => {
    let n = 0;
    const on = paletteShortcut(() => n++, false);
    const plain = ev({});
    on(plain);
    on(ev({ ctrlKey: true, key: 'n' }));
    expect(n).toBe(0);
    expect(plain.defaultPrevented).toBe(false);
  });
});
