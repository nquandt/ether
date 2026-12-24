/**
 * The title of the browser tab: the page, then which Ether it is, because a
 * person can have more than one open. Pure functions; shell/TabTitle.tsx
 * sets the title.
 */

import { settingsTitle } from './settingsPages';

/** The name that a new deployment gets; many have it, so it names none. */
const DEFAULT_NAME = 'Ether';

const PAGES: Record<string, string> = {
  '': 'New chat',
  threads: 'Threads',
  inbox: 'Inbox',
  work: 'Work',
  projects: 'Project',
  space: 'My space',
  search: 'Search',
  archived: 'Archived',
  agents: 'Agents',
  settings: 'Settings',
  pair: 'New device',
  claim: 'Set up',
  'sign-in': 'Sign in',
};

/** The page of a path: "/inbox" is Inbox. None for a path with no name. */
export function pageOf(pathname: string): string | undefined {
  if (/^\/threads\/[^/]+\/[^/]+\/files\//.test(pathname)) return 'File';
  if (pathname.startsWith('/threads/')) return 'Thread';
  const [first, second] = pathname.split('/').filter(Boolean);
  if (first === 'settings') return settingsTitle(second) ?? PAGES.settings;
  if (first === 'projects' && !second) return 'Find a project';
  return PAGES[pathname.split('/')[1] ?? ''];
}

/** Which Ether: the name its owner gave it, else "Ether (<host>)". */
export function etherName(name: string | undefined, host: string): string {
  const n = name?.trim();
  return n && n !== DEFAULT_NAME ? n : `${DEFAULT_NAME} (${host})`;
}

/** "Fix the login · Ether (ether.example.com)": the page comes first, as a tab cuts the end off. */
export function tabTitle(page: string | undefined, name: string | undefined, host: string): string {
  const p = page?.trim();
  const e = etherName(name, host);
  return p ? `${p} · ${e}` : e;
}
