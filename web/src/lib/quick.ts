// Quick chat (QuickChat, QuickChatDock and QuickChatAsk boards): the words of
// the context chip for the page the person is on, the state of the panel,
// and the work items an answer names.

import { plural } from './format';
import { projectSettingsTitle, settingsTitle } from './settingsPages';

/** What the shell knows about the data of the page; each part is optional. */
export type PageData = {
  /** The name of the person's own space ("Ana's space"). */
  space?: string;
  projects?: { id: string; name: string }[];
  work?: { id: string; key: string; project: string; state: string }[];
  threads?: { id: string; title: string }[];
  agents?: { id: string; name: string }[];
  /** Inbox items that wait for the person. */
  waiting?: number;
  /** Nodes online. */
  online?: number;
};

const TABS: Record<string, string> = {
  overview: 'Overview',
  threads: 'Threads',
  agents: 'Agents',
  settings: 'Settings',
};

/**
 * The page in words, for the chip "On this page: …" and the context of a new
 * quick chat: "Billing · Work board · 29 items",
 * "Billing · Work list · BIL-220 selected".
 */
export function pageContext(path: string, search: Record<string, unknown>, d: PageData): string {
  const str = (k: string) => (typeof search[k] === 'string' ? (search[k] as string) : undefined);
  const parts = path.split('/').filter(Boolean).map(decodeURIComponent);
  const [first, second, third, fourth] = parts;
  switch (first) {
    case undefined:
      return 'New chat';
    case 'threads': {
      if (!third) return d.threads ? `Threads · ${plural(d.threads.length, 'thread')}` : 'Threads';
      const t = d.threads?.find((x) => x.id === third);
      return t ? `Thread · ${t.title}` : 'A thread';
    }
    case 'inbox':
      return d.waiting != null ? `Inbox · ${d.waiting} waiting` : 'Inbox';
    case 'work': {
      if (second) {
        const i = d.work?.find((w) => w.id === second);
        return i ? `Work item · ${i.key}` : 'A work item';
      }
      const open = d.work?.filter((w) => w.state !== 'done').length;
      return open != null ? `Work · ${plural(open, 'open item')}` : 'Work';
    }
    case 'space':
      return d.space ?? 'My space';
    case 'projects': {
      if (!second) return 'Find a project';
      const name = d.projects?.find((p) => p.id === second)?.name ?? 'A project';
      const tab = third ?? 'work';
      if (tab !== 'work') {
        const page = tab === 'settings' ? projectSettingsTitle(fourth) : undefined;
        return [name, TABS[tab] ?? tab, page].filter(Boolean).join(' · ');
      }
      const view = str('view') === 'list' ? 'Work list' : 'Work board';
      const items = d.work?.filter((w) => w.project === second);
      const sel = items?.find((w) => w.id === str('item'));
      if (sel) return `${name} · ${view} · ${sel.key} selected`;
      return items ? `${name} · ${view} · ${plural(items.length, 'item')}` : `${name} · ${view}`;
    }
    case 'search': {
      const q = str('q')?.trim();
      return q ? `Search · “${q}”` : 'Search';
    }
    case 'archived':
      return 'Archived projects';
    case 'agents': {
      if (!second) return 'Agents';
      const a = d.agents?.find((x) => x.id === second);
      return a ? `Agents · ${a.name}` : 'An agent';
    }
    case 'settings': {
      const page = settingsTitle(second);
      if (!page) return 'Settings';
      return second === 'nodes' && d.online != null ? `Settings · ${page} · ${d.online} online` : `Settings · ${page}`;
    }
    default:
      return 'Ether';
  }
}

/**
 * The panel: closed, open as a floating panel or docked at the right, or
 * minimized to the launch button. `active` is the shown chat ("space/id"),
 * or null for a new one.
 */
export type Panel = {
  open: boolean;
  mode: 'float' | 'dock';
  minimized: boolean;
  active: string | null;
};

export type PanelAction =
  | { type: 'toggle' }
  | { type: 'open'; active?: string | null }
  | { type: 'close' }
  | { type: 'minimize' }
  | { type: 'dock' }
  | { type: 'float' }
  | { type: 'select'; active: string | null };

export const closedPanel = (mode: Panel['mode'] = 'float'): Panel => ({
  open: false,
  mode,
  minimized: false,
  active: null,
});

/** Shown: open and not minimized. */
export const shown = (p: Panel) => p.open && !p.minimized;

export function panel(p: Panel, a: PanelAction): Panel {
  switch (a.type) {
    case 'toggle':
      // The shortcut: shows a closed or minimized panel, and closes a shown one.
      return shown(p) ? { ...p, open: false, minimized: false } : { ...p, open: true, minimized: false };
    case 'open':
      return { ...p, open: true, minimized: false, active: a.active === undefined ? p.active : a.active };
    case 'close':
      return { ...p, open: false, minimized: false, active: null };
    case 'minimize':
      // A docked panel has no minimize: it goes back to floating first.
      return p.open ? { ...p, mode: 'float', minimized: true } : p;
    case 'dock':
      return { ...p, open: true, minimized: false, mode: 'dock' };
    case 'float':
      return { ...p, mode: 'float' };
    case 'select':
      return { ...p, open: true, minimized: false, active: a.active };
  }
}

/** Work item keys in a text ("BIL-210"), as the reference cards of an answer:
 * the items found, in order of first mention, four at most. */
export function refsOf<I extends { key: string }>(text: string, items: I[] | undefined): I[] {
  if (!items?.length) return [];
  const out: I[] = [];
  for (const m of text.matchAll(/\b[A-Z][A-Z0-9]{0,9}-\d+\b/g)) {
    const i = items.find((x) => x.key === m[0]);
    if (i && !out.includes(i)) out.push(i);
    if (out.length === 4) break;
  }
  return out;
}

/**
 * Where the floating Quick chat button goes: hidden on a page whose composer
 * sits at the bottom of the screen (a thread; on a phone also Threads home,
 * with its one-line composer), so it never covers the field or Send; on a
 * phone it sits above the tab bar; elsewhere at the bottom right.
 */
export function fabPlace(path: string, phone: boolean): 'hidden' | 'corner' | 'above-tabs' {
  if (path.startsWith('/threads/')) return 'hidden';
  // The decision of a work item is docked there.
  if (phone && path.startsWith('/work/')) return 'hidden';
  if (phone) return path === '/' || path === '/threads' ? 'hidden' : 'above-tabs';
  return 'corner';
}
