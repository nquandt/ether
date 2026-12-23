/**
 * Where the person was in each project, so a click on a project in the
 * sidebar opens that page again. Kept in this browser under the person's ID.
 */

export const TABS = ['overview', 'threads', 'work', 'agents', 'settings'] as const;
export type Tab = (typeof TABS)[number];

/** The last tab of a project with its view, and the thread that was open after it. */
export type Place = { tab: Tab; view?: string; thread?: { space: string; id: string } };
export type Places = {
  projects: Record<string, Place>;
};

type Store = Pick<Storage, 'getItem' | 'setItem'>;

const key = (person: string) => `ether-places:${person}`;
const isTab = (t: unknown): t is Tab => TABS.some((x) => x === t);
const isText = (t: unknown): t is string => typeof t === 'string' && t !== '';

function placeOf(v: unknown): Place | null {
  const p = v as Partial<Place> | null;
  if (!p || !isTab(p.tab)) return null;
  const t = p.thread;
  return {
    tab: p.tab,
    ...(isText(p.view) ? { view: p.view } : {}),
    ...(t && isText(t.space) && isText(t.id) ? { thread: { space: t.space, id: t.id } } : {}),
  };
}

export function readPlaces(store: Store, person: string): Places {
  try {
    const p = JSON.parse(store.getItem(key(person)) ?? '{}') as Partial<Places> | null;
    const projects: Record<string, Place> = {};
    for (const [id, v] of Object.entries(p?.projects ?? {})) {
      const place = placeOf(v);
      if (place) projects[id] = place;
    }
    return { projects };
  } catch {
    return { projects: {} };
  }
}

export function writePlaces(store: Store, person: string, p: Places): void {
  try {
    store.setItem(key(person), JSON.stringify(p));
  } catch {
    // Private mode or a full store: the place lasts for this page only.
  }
}

type ThreadAt = { space: string; id: string; project?: string | null };

/** The project of a page: of its own pages, and of a thread in it. */
export function projectOf(path: string, threads: readonly ThreadAt[] | undefined): string | null {
  const [first, second, third] = path.split('/').filter(Boolean).map(decodeURIComponent);
  if (first === 'projects') return second ?? null;
  if (first !== 'threads' || !third) return null;
  return threads?.find((t) => t.id === third && t.space === second)?.project ?? null;
}

/** Whether a page is of the person's own space: the space itself, or a thread of no project. */
export function inSpace(path: string, threads: readonly ThreadAt[] | undefined): boolean {
  if (path === '/space') return true;
  const [first, second, third] = path.split('/').filter(Boolean).map(decodeURIComponent);
  return first === 'threads' && !!threads?.some((t) => t.id === third && t.space === second && !t.project);
}

/** The place that a page shows: a project, the person's own space, or every place. */
export type Where = { kind: 'project'; id: string } | { kind: 'space' } | { kind: 'all' };

/**
 * The page after the person picks another place on a phone: the same tab
 * there. `last`: the page has no such tab, so the project opens where the
 * person left it.
 */
export function switchTo(path: string, to: Where): '/threads' | '/work' | '/space' | { project: string; tab: Tab } | { last: string } {
  const [first, , third] = path.split('/').filter(Boolean);
  const tab = first === undefined || first === 'threads' || first === 'space' ? 'threads' : first === 'work' ? 'work' : first === 'projects' && isTab(third) ? third : null;
  if (to.kind === 'space') return '/space';
  if (to.kind === 'all') return tab === 'work' ? '/work' : '/threads';
  return tab ? { project: to.id, tab } : { last: to.id };
}

/** The place of the tab bar that a page belongs to, on a phone. */
export function phoneTab(path: string): 'threads' | 'inbox' | 'work' | null {
  const [first, , third] = path.split('/').filter(Boolean);
  if (first === undefined || first === 'threads' || first === 'space') return 'threads';
  if (first === 'inbox') return 'inbox';
  if (first === 'work') return 'work';
  if (first === 'projects') return third === 'threads' ? 'threads' : 'work';
  return null;
}

/** The places after a visit to a page. The same object when nothing changed. */
export function visited(p: Places, path: string, view: string | undefined, threads: readonly ThreadAt[] | undefined): Places {
  const project = projectOf(path, threads);
  if (!project) return p;
  const [first, second, third] = path.split('/').filter(Boolean).map(decodeURIComponent);
  const before = p.projects[project];
  let place: Place;
  if (first === 'threads') {
    // A thread keeps the tab under it: the way back.
    const { thread: _, ...tab } = before ?? { tab: 'threads' as const };
    place = { ...tab, thread: { space: second!, id: third! } };
  } else if (isTab(third)) {
    place = { tab: third, ...(view ? { view } : {}) };
  } else return p;
  if (JSON.stringify(before) === JSON.stringify(place)) return p;
  return { projects: { ...p.projects, [project]: place } };
}

/**
 * What a click on a project opens: the page that was open last. In the
 * project already, on a thread of it, the click goes up to the tab. A
 * thread that is gone does not open.
 */
export function openAt(p: Places, project: string, path: string, threads: readonly ThreadAt[] | undefined): Place {
  const place = p.projects[project] ?? { tab: 'work' as const };
  const t = place.thread;
  if (t && projectOf(path, threads) !== project && threads?.some((x) => x.id === t.id && x.space === t.space && x.project === project)) return place;
  return { tab: place.tab, ...(place.view ? { view: place.view } : {}) };
}
