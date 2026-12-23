import { useEffect, useSyncExternalStore } from 'react';

/** The person's theme choice (Settings → Profile). The server keeps it on the person. */
export type ThemeChoice = 'system' | 'light' | 'dark';
export type ThemeClass = 't-light' | 't-dark';

/** The theme class for a choice: `system` follows the device. */
export function themeClass(choice: ThemeChoice, systemLight: boolean): ThemeClass {
  if (choice === 'light') return 't-light';
  if (choice === 'dark') return 't-dark';
  return systemLight ? 't-light' : 't-dark';
}

/** A stored value as a choice; anything else is `system`. */
export function asChoice(v: unknown): ThemeChoice {
  return v === 'light' || v === 'dark' ? v : 'system';
}

/** The page color behind the app, for the browser's bars (theme-color). */
export const PAGE_COLOR: Record<ThemeClass, string> = { 't-dark': '#18191C', 't-light': '#F4F4F6' };

/**
 * This browser's copy of the choice, so the app opens in the right theme
 * before /me answers (and on the sign-in page). /me wins when it answers.
 */
const KEY = 'ether-theme';
const lightQuery = '(prefers-color-scheme: light)';
const listeners = new Set<() => void>();

function stored(): ThemeChoice {
  try {
    return asChoice(window.localStorage.getItem(KEY));
  } catch {
    return 'system';
  }
}

let choice: ThemeChoice = typeof window === 'undefined' ? 'system' : stored();

/** Sets the choice in this browser and redraws. */
export function setThemeChoice(c: ThemeChoice) {
  if (c === choice) return;
  choice = c;
  try {
    if (c === 'system') window.localStorage.removeItem(KEY);
    else window.localStorage.setItem(KEY, c);
  } catch {
    // Private mode: the choice holds until the page closes.
  }
  for (const l of listeners) l();
}

function subscribe(cb: () => void) {
  const m = window.matchMedia(lightQuery);
  m.addEventListener('change', cb);
  listeners.add(cb);
  return () => {
    m.removeEventListener('change', cb);
    listeners.delete(cb);
  };
}

function current(): ThemeClass {
  return themeClass(choice, window.matchMedia(lightQuery).matches);
}

/** Puts the theme on the page itself (its background and the browser bars). */
function paint(t: ThemeClass, c: ThemeChoice) {
  const root = document.documentElement;
  if (root.dataset.theme !== t) root.dataset.theme = t;
  for (const m of document.querySelectorAll<HTMLMetaElement>('meta[name="theme-color"]')) {
    // With a fixed choice both tags (dark and light media) name its color.
    const own = m.media.includes('light') ? 't-light' : 't-dark';
    m.content = PAGE_COLOR[c === 'system' ? own : t];
  }
}

/** The theme class: the person's choice, or the light or dark setting of the device. */
export function useTheme(): ThemeClass {
  const t = useSyncExternalStore(subscribe, current);
  const c = useThemeChoice();
  useEffect(() => paint(t, c), [t, c]);
  return t;
}

/** The choice as it is in this browser now. */
export function useThemeChoice(): ThemeChoice {
  return useSyncExternalStore(
    (cb) => {
      listeners.add(cb);
      return () => listeners.delete(cb);
    },
    () => choice,
  );
}
