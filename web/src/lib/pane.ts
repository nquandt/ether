/**
 * The side panel with a file: how wide it is, and how the pages of files
 * count their steps, so that "close" goes back over all of them.
 */
import { useSyncExternalStore } from 'react';

/** The conversation keeps this width next to a file. */
export const FEED_MIN = 400;
export const PANE_MIN = 320;
/** One press of an arrow key on the handle, and one with Shift. */
export const STEP = 24;
export const BIG_STEP = 96;

/** From this window width a file opens next to the conversation; below it, on its own page. The sidebar takes 232 px. */
export const SPLIT_WIDTH = 1024;

/** The widths that the panel can have in an area. */
export function paneRange(area: number): { min: number; max: number } {
  return { min: PANE_MIN, max: Math.max(PANE_MIN, Math.floor(area - FEED_MIN)) };
}

/** The width of the panel in an area. `kept`: what the person chose, null for none: then half of the area. */
export function paneWidth(kept: number | null, area: number): number {
  const { min, max } = paneRange(area);
  return Math.round(Math.min(max, Math.max(min, kept ?? area / 2)));
}

/** The width after a key on the handle; null for a key that does nothing. The handle is at the left edge, so Left makes the panel wider. */
export function paneKey(key: string, shift: boolean, width: number, area: number): number | null {
  const by = shift ? BIG_STEP : STEP;
  const { min, max } = paneRange(area);
  switch (key) {
    case 'ArrowLeft':
      return paneWidth(width + by, area);
    case 'ArrowRight':
      return paneWidth(width - by, area);
    case 'Home':
      return min;
    case 'End':
      return max;
    default:
      return null;
  }
}

const query = `(min-width: ${SPLIT_WIDTH}px)`;
const onChange = (cb: () => void) => {
  const m = window.matchMedia(query);
  m.addEventListener('change', cb);
  return () => m.removeEventListener('change', cb);
};

/** The window has room for a file next to the conversation. */
export function useHasSplit(): boolean {
  return useSyncExternalStore(onChange, () => window.matchMedia(query).matches);
}

/** A count from the history of the browser: any other value is none. */
export function stepsOf(state: unknown): number {
  const n = (state as { files?: unknown } | null | undefined)?.files;
  return typeof n === 'number' && Number.isInteger(n) && n > 0 ? n : 0;
}

declare module '@tanstack/history' {
  interface HistoryState {
    /** How many entries of files this one is after the thread: Close goes back over them. */
    files?: number;
  }
}
