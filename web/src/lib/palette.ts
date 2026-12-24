/**
 * The command palette (Ctrl+K, Cmd+K on a Mac): what it lists, in what
 * order, and what its keys do. Pure functions; shell/Palette.tsx draws it.
 */

import { hasWords } from './search';
import { COMMANDS, GROUPS, keyCaps, type CommandId, type Group as CommandGroup } from './shortcuts';

export { isMac } from './shortcuts';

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

/** An action of the palette: a command of the shortcuts list. */
export type ActionId = CommandId;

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
  /** An action: its group (Create, Go to, Run, Settings). */
  group?: CommandGroup;
  /** An action: its shortcut as key caps, shown at the right. */
  keys?: string[];
  target: Target;
};

type ThreadIn = { id: string; space: string; title: string; updated: number; archived?: boolean };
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
  /** The snippet in pieces, without marks. An older server may not send it. */
  parts?: { text: string }[];
  at: number;
};

export const threadEntry = (t: ThreadIn, where?: string): Entry => ({
  key: `thread:${t.space}:${t.id}`,
  tab: 'threads',
  title: t.title || 'Thread',
  hint: t.archived ? [where, 'Archived'].filter(Boolean).join(' · ') : where,
  // With nothing typed, the palette lists the entries that have a time.
  at: t.archived ? undefined : t.updated,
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
  // The plain words: `snippet` has ** around each word that matches.
  const plain = h.parts?.map((p) => p.text).join('') ?? h.snippet;
  const snippet = plain.replace(/\s+/g, ' ').trim();
  if (h.kind === 'work_item' && h.project) {
    const firstLine = plain.split('\n')[0]?.trim() ?? '';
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
 * The actions: every command of the shortcuts list that is a palette row,
 * with its group and its keys. While no node answers, the ones that write (a
 * new project, Check now, the theme, which the node keeps) are left out.
 * `recent` is when each action last ran: the newest come first.
 */
export function actionEntries(o: {
  offline: boolean;
  theme: 't-light' | 't-dark';
  mac?: boolean;
  recent?: Partial<Record<ActionId, number>>;
  /** The commands that this person does not have. */
  hidden?: readonly ActionId[];
}): Entry[] {
  return COMMANDS.filter((c) => !c.noPalette && !(o.offline && c.writes) && !o.hidden?.includes(c.id)).map((c) => ({
    key: `action:${c.id}`,
    tab: 'actions' as const,
    title: c.id === 'theme' ? (o.theme === 't-dark' ? 'Switch to the light theme' : 'Switch to the dark theme') : c.title,
    group: c.group,
    keys: keyCaps(c.keys, o.mac ?? false),
    at: o.recent?.[c.id],
    target: { kind: 'action' as const, action: c.id },
  }));
}

/** How many recent actions the palette keeps and shows. */
export const RECENT_ACTIONS = 3;

/** The recent actions after one more ran: the newest few, by id. */
export function ranAction(
  recent: Partial<Record<ActionId, number>>,
  id: ActionId,
  now: number,
): Partial<Record<ActionId, number>> {
  const all = Object.entries({ ...recent, [id]: now }) as [ActionId, number][];
  return Object.fromEntries(all.sort((a, b) => b[1] - a[1]).slice(0, RECENT_ACTIONS));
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

/** The lowest score of an entry whose title has all that is typed. */
const IN_TITLE = 50;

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
 * The actions in their groups (Create, Go to, Run, Settings), each ranked.
 * With nothing typed, the few that ran last come first as "Recent actions".
 */
function actionGroups(ranked: Entry[], typed: boolean, limit: number): Group[] {
  const out: Group[] = [];
  let rest = ranked;
  if (!typed) {
    const recent = ranked
      .filter((e) => e.at != null)
      .sort((a, b) => (b.at ?? 0) - (a.at ?? 0))
      .slice(0, RECENT_ACTIONS);
    if (recent.length) out.push({ label: 'Recent actions', entries: recent });
    rest = ranked.filter((e) => !recent.includes(e));
  }
  for (const g of GROUPS) {
    const list = rest.filter((e) => (e.group ?? 'Run') === g).slice(0, limit);
    if (list.length) out.push({ label: g, entries: list });
  }
  return out;
}

/**
 * The groups of a tab. All with nothing typed: the recent threads and items,
 * then the actions in their groups. All with text: a group per kind, in a
 * fixed order, a few each, the actions in their groups. One tab: its
 * entries. "See all results" ends every tab but Actions when there are
 * words to search for. With `ask` (a node answers) and text typed, "Ask the
 * Assistant: <text>" comes first in All and in Actions. In All it goes under
 * the entries when a title has what is typed: Enter then opens that thing.
 * Only the loaded lists decide this, so a late search hit moves no row.
 */
export function groups(entries: Entry[], query: string, tab: Tab, opts: { ask?: boolean } = {}): Group[] {
  const ranked = (k: Kind) => rank(entries.filter((e) => e.tab === k), query);
  const typed = query.trim();
  const ask = opts.ask && typed ? askEntry(typed) : null;
  const out: Group[] = [];
  const known = tab === 'all' && entries.some((e) => !e.found && score(e, query) >= IN_TITLE);
  const askGroup: Group[] = ask && (tab === 'all' || tab === 'actions') ? [{ label: 'Assistant', entries: [ask] }] : [];
  if (!known) out.push(...askGroup);
  if (tab === 'all' && !typed) {
    const recent = entries
      .filter((e) => (e.tab === 'threads' || e.tab === 'items') && e.at != null)
      .sort((a, b) => (b.at ?? 0) - (a.at ?? 0))
      .slice(0, RECENT_LIMIT);
    if (recent.length) out.push({ label: 'Recent', entries: recent });
    out.push(...actionGroups(ranked('actions'), false, TAB_LIMIT));
  } else if (tab === 'all') {
    for (const k of ORDER) {
      if (k === 'actions') {
        out.push(...actionGroups(ranked(k), true, ALL_LIMIT));
        continue;
      }
      const list = ranked(k).slice(0, ALL_LIMIT);
      if (list.length) out.push({ label: LABEL[k], entries: list });
    }
  } else if (tab === 'actions') {
    out.push(...actionGroups(ranked(tab), !!typed, TAB_LIMIT));
  } else {
    const list = ranked(tab).slice(0, TAB_LIMIT);
    if (list.length) out.push({ label: LABEL[tab], entries: list });
  }
  if (known) out.push(...askGroup);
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
