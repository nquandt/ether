import { describe, expect, it } from 'vitest';
import { inSpace, openAt, phoneTab, projectOf, readPlaces, switchTo, visited, writePlaces, type Places } from './places';

const threads = [
  { space: 's1', id: 't1', project: 'p1' },
  { space: 's2', id: 't2', project: 'p2' },
  { space: 'me', id: 't3', project: null },
];
const none: Places = { projects: {} };

describe('places', () => {
  it('finds the project of a page and of a thread', () => {
    expect(projectOf('/projects/p1/work', threads)).toBe('p1');
    expect(projectOf('/threads/s2/t2', threads)).toBe('p2');
    expect(projectOf('/threads/me/t3', threads)).toBeNull();
    expect(projectOf('/threads/s2/t2', undefined)).toBeNull();
    expect(projectOf('/threads', threads)).toBeNull();
    expect(projectOf('/inbox', threads)).toBeNull();
  });

  it('knows a page of the own space', () => {
    expect(inSpace('/space', undefined)).toBe(true);
    expect(inSpace('/threads/me/t3', threads)).toBe(true);
    expect(inSpace('/threads/s1/t1', threads)).toBe(false);
    expect(inSpace('/threads/me/gone', threads)).toBe(false);
    expect(inSpace('/threads', threads)).toBe(false);
  });

  it('opens a project where the person left it', () => {
    let p = visited(none, '/projects/p1/work', 'list', threads);
    expect(openAt(p, 'p1', '/inbox', threads)).toEqual({ tab: 'work', view: 'list' });
    p = visited(p, '/projects/p1/agents', undefined, threads);
    p = visited(p, '/projects/p2/overview', undefined, threads);
    expect(openAt(p, 'p1', '/projects/p2/overview', threads)).toEqual({ tab: 'agents' });
    expect(openAt(none, 'p1', '/', threads)).toEqual({ tab: 'work' });
  });

  it('opens the thread again, and from the thread goes up to its tab', () => {
    let p = visited(none, '/projects/p1/overview', undefined, threads);
    p = visited(p, '/threads/s1/t1', undefined, threads);
    expect(openAt(p, 'p1', '/inbox', threads)).toEqual({ tab: 'overview', thread: { space: 's1', id: 't1' } });
    expect(openAt(p, 'p1', '/threads/s1/t1', threads)).toEqual({ tab: 'overview' });
    // The thread is gone.
    expect(openAt(p, 'p1', '/inbox', [])).toEqual({ tab: 'overview' });
    // Back on a tab, the thread is no longer the place.
    p = visited(p, '/projects/p1/threads', undefined, threads);
    expect(openAt(p, 'p1', '/inbox', threads)).toEqual({ tab: 'threads' });
  });

  it('changes nothing for the same page or a page of no project', () => {
    const p = visited(none, '/projects/p1/work', undefined, threads);
    expect(visited(p, '/projects/p1/work', undefined, threads)).toBe(p);
    expect(visited(p, '/inbox', undefined, threads)).toBe(p);
    expect(visited(p, '/projects/p1/nothing', undefined, threads)).toBe(p);
  });

  it('keeps the places for each person and drops what it cannot read', () => {
    const m = new Map<string, string>();
    const store = { getItem: (k: string) => m.get(k) ?? null, setItem: (k: string, v: string) => void m.set(k, v) };
    const p = visited(visited(none, '/projects/p1/work', 'list', threads), '/threads/s1/t1', undefined, threads);
    writePlaces(store, 'ana', p);
    expect(readPlaces(store, 'ana')).toEqual(p);
    expect(readPlaces(store, 'sam')).toEqual(none);
    m.set('ether-places:ana', '{"projects":{"p1":{"tab":"gone"},"p2":null}}');
    expect(readPlaces(store, 'ana')).toEqual(none);
    m.set('ether-places:ana', 'x');
    expect(readPlaces(store, 'ana')).toEqual(none);
  });
});

describe('another place on a phone', () => {
  const p2 = { kind: 'project', id: 'p2' } as const;

  it('keeps the tab', () => {
    expect(switchTo('/', p2)).toEqual({ project: 'p2', tab: 'threads' });
    expect(switchTo('/threads', p2)).toEqual({ project: 'p2', tab: 'threads' });
    expect(switchTo('/space', p2)).toEqual({ project: 'p2', tab: 'threads' });
    expect(switchTo('/work', p2)).toEqual({ project: 'p2', tab: 'work' });
    expect(switchTo('/projects/p1/agents', p2)).toEqual({ project: 'p2', tab: 'agents' });
  });

  it('opens the project where the person left it, from a page with no such tab', () => {
    expect(switchTo('/settings', p2)).toEqual({ last: 'p2' });
    expect(switchTo('/inbox', p2)).toEqual({ last: 'p2' });
  });

  it('goes to every place and to the own space', () => {
    expect(switchTo('/projects/p1/work', { kind: 'all' })).toBe('/work');
    expect(switchTo('/projects/p1/threads', { kind: 'all' })).toBe('/threads');
    expect(switchTo('/settings', { kind: 'all' })).toBe('/threads');
    expect(switchTo('/projects/p1/work', { kind: 'space' })).toBe('/space');
  });

  it('marks the tab of the tab bar', () => {
    expect(['/', '/threads', '/space', '/projects/p1/threads'].map(phoneTab)).toEqual(Array(4).fill('threads'));
    expect(['/work', '/projects/p1/work', '/projects/p1/overview'].map(phoneTab)).toEqual(Array(3).fill('work'));
    expect(phoneTab('/inbox')).toBe('inbox');
    expect(phoneTab('/settings')).toBeNull();
  });
});
