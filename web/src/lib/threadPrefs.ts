/**
 * How a person reads threads: the detail level, whether the side panel is
 * closed, and how wide a file is next to the thread. Kept in this browser under the person's ID, so two people on
 * one computer do not share it.
 */
import { useSyncExternalStore } from 'react';
import { LEVELS, type Level } from './feed';

export type ThreadPrefs = {
  level: Level;
  panelClosed: boolean;
  /** Pixels; null until the person moved the edge of the panel. */
  fileWidth: number | null;
};

export const DEFAULTS: ThreadPrefs = { level: 'compact', panelClosed: false, fileWidth: null };

type Store = Pick<Storage, 'getItem' | 'setItem'>;

const key = (person: string) => `ether-thread-view:${person}`;

export function readPrefs(store: Store, person: string): ThreadPrefs {
  try {
    const p = JSON.parse(store.getItem(key(person)) ?? '{}') as Partial<ThreadPrefs> | null;
    return {
      level: LEVELS.find((l) => l.value === p?.level)?.value ?? DEFAULTS.level,
      panelClosed: p?.panelClosed === true,
      fileWidth: Number.isFinite(p?.fileWidth) ? p!.fileWidth! : DEFAULTS.fileWidth,
    };
  } catch {
    return DEFAULTS;
  }
}

export function writePrefs(store: Store, person: string, p: ThreadPrefs): void {
  try {
    store.setItem(key(person), JSON.stringify(p));
  } catch {
    // Private mode or a full store: the choice lasts for this page only.
  }
}

/** From this window width the panel opens by itself: the feed keeps about 680 px. */
export const PANEL_WIDTH = 1280;

/**
 * Whether the side panel shows. `asked`: what the person did with the button
 * on this page, null when nothing. By itself it shows only when it has
 * something to say, there is room, and the person did not close it before.
 */
export function panelShown(o: { asked: boolean | null; closed: boolean; content: boolean; wide: boolean }): boolean {
  return o.asked ?? (!o.closed && o.content && o.wide);
}

const wideQuery = `(min-width: ${PANEL_WIDTH}px)`;
const onWide = (cb: () => void) => {
  const m = window.matchMedia(wideQuery);
  m.addEventListener('change', cb);
  return () => m.removeEventListener('change', cb);
};

/** The window has room for the panel next to the feed. */
export function useIsWide(): boolean {
  return useSyncExternalStore(onWide, () => window.matchMedia(wideQuery).matches);
}
