/**
 * The command palette (Ctrl+K, Cmd+K on a Mac): what it lists, in what
 * order, and what its keys do. Pure functions; shell/Palette.tsx draws it.
 */

import { hasWords } from './search';

export const TABS = [
  { value: 'all', label: 'All' },
  { value: 'threads', label: 'Threads' },
  { value: 'projects', label: 'Projects' },
  { value: 'items', label: 'Items' },
  { value: 'actions', label: 'Actions' },
] as const;

export type Tab = (typeof TABS)[number]['value'];
/** The tab of one entry: every tab but All. */
export type Kind = Exclude<Tab, 'all'>;

export type ActionId =
  | 'new-thread'
  | 'new-project'
  | 'inbox'
  | 'nodes'
  | 'settings'
  | 'check-updates'
  | 'theme-light'
  | 'theme-dark';

export type Target =
  | { kind: 'thread'; space: string; id: string }
  | { kind: 'project'; id: string }
  | { kind: 'space' }
  | { kind: 'item'; project: string; id: string }
  | { kind: 'action'; action: ActionId }
  | { kind: 'search'; q: string }
  | { kind: 'ask'; text: string };

export type Entry = {
  /** One key per thing: the same thread from the list and from search is one entry. */
  key: string;
  tab: Kind;
  title: string;
  /** The quiet line: where it is, or what a found message says. */
  hint?: string;
  /** When it last changed, for the recent order. */
  at?: number;
  /** Found by the search API: its words may not be in the title. */
  found?: boolean;
  target: Target;
};

type ThreadIn = { id: string; space: string; title: string; updated: number };
type ProjectIn = { id: string; name: string; archived?: number | null };
type ItemIn = { id: string; key: string; title: string; project: string; updated: number };
type HitIn = {
  kind: string;
  id: string;
  space: string;
  thread?: string | null;
  thread_title?: string | null;
  project?: string | null;
  project_name?: string | null;
  snippet: string;
  at: number;
};

export const threadEntry = (t: ThreadIn, where?: string): Entry => ({
  key: `thread:${t.space}:${t.id}`,
  tab: 'threads',
  title: t.title || 'Thread',
  hint: where,
  at: t.updated,
  target: { kind: 'thread', space: t.space, id: t.id },
});

export const projectEntry = (p: ProjectIn): Entry => ({
  key: `project:${p.id}`,
  tab: 'projects',
  title: p.name,
  hint: p.archived != null ? 'Archived' : undefined,
  target: { kind: 'project', id: p.id },
});

export const itemEntry = (i: ItemIn, projectName?: string): Entry => ({
  key: `item:${i.project}:${i.id}`,
  tab: 'items',
  title: i.title,
  hint: projectName ? `${i.key} · ${projectName}` : i.key,
  at: i.updated,
  target: { kind: 'item', project: i.project, id: i.id },
});

/**
 * A search hit as an entry: a work item opens the item, anything in a
 * thread opens the thread. A hit with neither has no place to go: null.
 */
export function hitEntry(h: HitIn): Entry | null {
  const snippet = h.snippet.replace(/\s+/g, ' ').trim();
  if (h.kind === 'work_item' && h.project) {
    const firstLine = h.snippet.split('\n')[0]?.trim() ?? '';
    return {
      key: `item:${h.project}:${h.id}`,
      tab: 'items',
      title: firstLine || 'Work item',
      hint: h.project_name ?? undefined,
      at: h.at,
      found: true,
      target: { kind: 'item', project: h.project, id: h.id },
    };
  }
  if (h.thread) {
    return {
      key: `thread:${h.space}:${h.thread}`,
      tab: 'threads',
      title: h.thread_title || 'Thread',
      hint: snippet,
      at: h.at,
      found: true,
      target: { kind: 'thread', space: h.space, id: h.thread },
    };
  }
  return null;
}

/**
 * The actions. While no node answers, the ones that write (a new project,
 * Check now, the theme, which the node keeps) are left out.
 */
export function actionEntries(o: { offline: boolean; theme: 't-light' | 't-dark' }): Entry[] {
  const a = (action: ActionId, title: string): Entry => ({
    key: `action:${action}`,
    tab: 'actions',
    title,
    target: { kind: 'action', action },
  });
  const all: (Entry | false)[] = [
    a('new-thread', 'New thread'),
    !o.offline && a('new-project', 'New project'),
    a('inbox', 'Go to Inbox'),
    a('nodes', 'Go to Nodes'),
    a('settings', 'Go to Settings'),
    !o.offline && a('check-updates', 'Check for updates now'),
    !o.offline && (o.theme === 't-dark' ? a('theme-light', 'Switch to the light theme') : a('theme-dark', 'Switch to the dark theme')),
  ];
  return all.filter((e): e is Entry => e !== false);
}

/** The entries from the lists and from search, one per key; the list copy wins. */
export function mergeEntries(local: Entry[], found: Entry[]): Entry[] {
  const seen = new Set(local.map((e) => e.key));
  const out = [...local];
  for (const e of found) {
    if (seen.has(e.key)) continue;
    seen.add(e.key);
    out.push(e);
  }
  return out;
}

const words = (s: string) => s.toLowerCase().split(/[^\p{L}\p{N}]+/u).filter(Boolean);

/** True when the letters of `q` appear in `s` in order (an abbreviation). */
function inOrder(q: string, s: string): boolean {
  let i = 0;
  for (const c of s) if (c === q[i]) i++;
  return i === q.length;
}

/**
 * How well an entry matches the typed text, 0 for not at all: the title
 * starts with it, then a word of the title starts with it, then the title
 * has it, then every typed word is in the title, then the letters in order,
 * then the quiet line has it. A search hit always stays, below a title match.
 */
export function score(e: Entry, query: string): number {
  const q = query.trim().toLowerCase();
  if (!q) return 1;
  const title = e.title.toLowerCase();
  const own = (() => {
    if (title.startsWith(q)) return 100;
    if (words(title).some((w) => w.startsWith(q))) return 80;
    if (title.includes(q)) return 60;
    const qw = words(q);
    const tw = words(title);
    if (qw.length > 1 && qw.every((w) => tw.some((t) => t.startsWith(w)))) return 50;
    if (q.length > 1 && !q.includes(' ') && inOrder(q, title)) return 20;
    if (e.hint?.toLowerCase().includes(q)) return 10;
    return 0;
  })();
  return e.found ? Math.max(own, 15) : own;
}

/** The matching entries of one kind, best first, then the newest, then by title. */
export function rank(entries: Entry[], query: string): Entry[] {
  return entries
    .map((e, i) => ({ e, i, s: score(e, query) }))
    .filter((x) => x.s > 0)
    .sort((a, b) => b.s - a.s || (b.e.at ?? 0) - (a.e.at ?? 0) || a.i - b.i)
    .map((x) => x.e);
}

/** "Ask the Assistant: <text>": opens a quick chat with the text sent. */
export const askEntry = (text: string): Entry => ({
  key: 'ask',
  tab: 'actions',
  title: `Ask the Assistant: ${text}`,
  target: { kind: 'ask', text },
});

export type Group = { label: string; entries: Entry[] };

const LABEL: Record<Kind, string> = { threads: 'Threads', projects: 'Projects', items: 'Items', actions: 'Actions' };
const ORDER: Kind[] = ['threads', 'projects', 'items', 'actions'];

/** In All, each kind shows this many; its own tab shows more. */
export const ALL_LIMIT = 5;
export const TAB_LIMIT = 50;
/** With nothing typed, All shows this many recent things above the actions. */
export const RECENT_LIMIT = 8;

/**
 * The groups of a tab. All with nothing typed: the recent threads and items,
 * then the actions. All with text: a group per kind, in a fixed order, a few
 * each. One tab: its entries. "See all results" ends every tab but Actions
 * when there are words to search for. With `ask` (a node answers) and text
 * typed, "Ask the Assistant: <text>" comes first in All and in Actions.
 */
export function groups(entries: Entry[], query: string, tab: Tab, opts: { ask?: boolean } = {}): Group[] {
  const ranked = (k: Kind) => rank(entries.filter((e) => e.tab === k), query);
  const typed = query.trim();
  const ask = opts.ask && typed ? askEntry(typed) : null;
  const of = (k: Kind) => (k === 'actions' && ask && tab === 'actions' ? [ask, ...ranked(k)] : ranked(k));
  const out: Group[] = [];
  if (tab === 'all' && !query.trim()) {
    const recent = entries
      .filter((e) => (e.tab === 'threads' || e.tab === 'items') && e.at != null)
      .sort((a, b) => (b.at ?? 0) - (a.at ?? 0))
      .slice(0, RECENT_LIMIT);
    if (recent.length) out.push({ label: 'Recent', entries: recent });
    out.push({ label: LABEL.actions, entries: of('actions') });
  } else if (tab === 'all') {
    if (ask) out.push({ label: 'Assistant', entries: [ask] });
    for (const k of ORDER) {
      const list = of(k).slice(0, ALL_LIMIT);
      if (list.length) out.push({ label: LABEL[k], entries: list });
    }
  } else {
    const list = of(tab).slice(0, TAB_LIMIT);
    if (list.length) out.push({ label: LABEL[tab], entries: list });
  }
  if (tab !== 'actions' && hasWords(query)) {
    const q = query.trim();
    out.push({
      label: '',
      entries: [{ key: 'search', tab: 'actions', title: `See all results for “${q}”`, target: { kind: 'search', q } }],
    });
  }
  return out;
}

/** The entries of the groups in screen order: the keys move through these. */
export function flat(gs: Group[]): Entry[] {
  return gs.flatMap((g) => g.entries);
}

export type PaletteState = { tab: Tab; index: number };
export type KeyResult = { state: PaletteState; run?: 'open' | 'close'; handled: boolean };

/**
 * One key in the palette's field. Arrows move the selection (around the
 * ends), Tab and Shift+Tab change the tab, Enter opens the selection, Escape
 * closes. Any other key is the field's.
 */
export function paletteKey(s: PaletteState, key: { key: string; shiftKey?: boolean }, count: number): KeyResult {
  switch (key.key) {
    case 'ArrowDown':
      return { state: { ...s, index: count ? (s.index + 1) % count : 0 }, handled: true };
    case 'ArrowUp':
      return { state: { ...s, index: count ? (s.index - 1 + count) % count : 0 }, handled: true };
    case 'Tab': {
      const i = TABS.findIndex((t) => t.value === s.tab);
      const n = (i + (key.shiftKey ? -1 : 1) + TABS.length) % TABS.length;
      return { state: { tab: TABS[n]!.value, index: 0 }, handled: true };
    }
    case 'Enter':
      return count ? { state: s, run: 'open', handled: true } : { state: s, handled: true };
    case 'Escape':
      return { state: s, run: 'close', handled: true };
    default:
      return { state: s, handled: false };
  }
}

type KeyLike = {
  key: string;
  ctrlKey: boolean;
  metaKey: boolean;
  altKey: boolean;
  shiftKey: boolean;
  repeat?: boolean;
  defaultPrevented?: boolean;
  preventDefault: () => void;
};

/** Cmd+K on a Mac, Ctrl+K elsewhere. */
export function isPaletteKey(e: KeyLike, mac: boolean): boolean {
  if (e.key.toLowerCase() !== 'k' || e.altKey || e.shiftKey) return false;
  return mac ? e.metaKey && !e.ctrlKey : e.ctrlKey && !e.metaKey;
}

/**
 * The window's keydown listener for the palette key, from anywhere, text
 * fields too. A held key and a key that another listener has taken (the
 * same event seen twice) do nothing, so one press toggles once.
 */
export function paletteShortcut(toggle: () => void, mac: boolean): (e: KeyLike) => void {
  return (e) => {
    if (e.defaultPrevented || !isPaletteKey(e, mac)) return;
    e.preventDefault();
    if (e.repeat) return;
    toggle();
  };
}

/** True on a Mac, iPhone or iPad, where the palette key is Cmd+K. */
export function isMac(platform: string): boolean {
  return /mac|iphone|ipad|ipod/i.test(platform);
}
