import { useEffect, useRef, useSyncExternalStore } from 'react';
import { useLocation, useNavigate, type NavigateOptions } from '@tanstack/react-router';
import { useThreads } from '../api/hooks';
import { openAt, readPlaces, visited, writePlaces, type Places } from '../lib/places';
import { useCtx } from './me';

// One copy for the page: the shell writes it, the links read it.
let of: string | null = null;
let now: Places = { projects: {} };
const listeners = new Set<() => void>();

function placesOf(person: string): Places {
  if (of !== person) {
    of = person;
    now = readPlaces(window.localStorage, person);
  }
  return now;
}

const listen = (cb: () => void) => {
  listeners.add(cb);
  return () => void listeners.delete(cb);
};

export function usePlaces(): Places {
  const { me } = useCtx();
  return useSyncExternalStore(listen, () => placesOf(me.person.id));
}

/** Notes each page of a project that the person opens. For the shell, once. */
export function useVisits(): void {
  const { me } = useCtx();
  const loc = useLocation();
  const threads = useThreads().data;
  const view = (loc.search as { view?: string }).view;
  useEffect(() => {
    const next = visited(placesOf(me.person.id), loc.pathname, view, threads);
    if (next === now) return;
    now = next;
    writePlaces(window.localStorage, me.person.id, next);
    listeners.forEach((l) => l());
  }, [me.person.id, loc.pathname, view, threads]);
}

/** The link of a project: the page where the person left it. */
export function useProjectLink() {
  const places = usePlaces();
  const path = useLocation().pathname;
  const threads = useThreads().data;
  return (project: string) => {
    const p = openAt(places, project, path, threads);
    return p.thread
      ? ({ to: '/threads/$space/$id', params: p.thread } as const)
      : ({ to: '/projects/$id/$tab', params: { id: project, tab: p.tab }, search: p.view ? { view: p.view } : {} } as const);
  };
}

/**
 * Goes to another page, once. The router's own `Navigate` goes again at each
 * render, which never ends where the target comes from the places: each move
 * changes the location, and so renders again.
 */
export function GoOnce({ to }: { to: NavigateOptions }) {
  const navigate = useNavigate();
  const gone = useRef(false);
  useEffect(() => {
    if (gone.current) return;
    gone.current = true;
    void navigate({ ...to, replace: true });
  }, [navigate, to]);
  return null;
}
