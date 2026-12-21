import { useSyncExternalStore } from 'react';

const DAY = 86_400_000;

/** A short age: "now", "4m", "2h", "Yesterday", "Mon", "12 Dec". */
export function ago(ms: number | null | undefined, now = Date.now()): string {
  if (!ms) return '';
  const d = now - ms;
  if (d < 60_000) return 'now';
  if (d < 3_600_000) return `${Math.floor(d / 60_000)}m`;
  const then = new Date(ms);
  const today = new Date(now);
  today.setHours(0, 0, 0, 0);
  if (then >= today) return `${Math.floor(d / 3_600_000)}h`;
  if (then.getTime() >= today.getTime() - DAY) return 'Yesterday';
  if (d < 6 * DAY) return then.toLocaleDateString(undefined, { weekday: 'short' });
  return then.toLocaleDateString(undefined, { day: 'numeric', month: 'short' });
}

/**
 * A relative time in words, for a sentence or a detail: "just now",
 * "5m ago", "2h ago", "yesterday", "Mon", "12 Dec". The short form in a list
 * column is `ago`.
 */
export function agoWords(ms: number | null | undefined, now = Date.now()): string {
  const a = ago(ms, now);
  if (a === 'now') return 'just now';
  if (/^\d+[mh]$/.test(a)) return `${a} ago`;
  if (a === 'Yesterday') return 'yesterday';
  return a;
}

/** The first letter upper case: a value that stands alone ("Just now"). */
export function capital(s: string): string {
  return s.charAt(0).toUpperCase() + s.slice(1);
}

/** A duration since a time, for a live run: "13m", "2h 5m". */
export function since(ms: number, now = Date.now()): string {
  const m = Math.max(0, Math.floor((now - ms) / 60_000));
  if (m < 1) return 'just now';
  if (m < 60) return `${m}m`;
  return `${Math.floor(m / 60)}h ${m % 60}m`;
}

export function clock(ms: number): string {
  return new Date(ms).toLocaleTimeString(undefined, { hour: '2-digit', minute: '2-digit' });
}

export function money(cents: number): string {
  return `$${(cents / 100).toFixed(2)}`;
}

export function initials(name: string): string {
  const parts = name.trim().split(/\s+/).filter(Boolean);
  if (parts.length === 0) return '?';
  if (parts.length === 1) return (parts[0] ?? '?').slice(0, 2).toUpperCase();
  return ((parts[0]?.[0] ?? '') + (parts[parts.length - 1]?.[0] ?? '')).toUpperCase();
}

export function letter(name: string): string {
  return (name.trim()[0] ?? '?').toUpperCase();
}

export function plural(n: number, one: string, many = `${one}s`): string {
  return `${n} ${n === 1 ? one : many}`;
}

const phoneQuery = '(max-width: 760px)';
const lightQuery = '(prefers-color-scheme: light)';

const subscribeTo = (q: string) => (cb: () => void) => {
  const m = window.matchMedia(q);
  m.addEventListener('change', cb);
  return () => m.removeEventListener('change', cb);
};
const subscribe = subscribeTo(phoneQuery);
const subscribeLight = subscribeTo(lightQuery);

/** The theme class: the app follows the light or dark setting of the system. */
export function useTheme(): 't-light' | 't-dark' {
  return useSyncExternalStore(subscribeLight, () => (window.matchMedia(lightQuery).matches ? 't-light' : 't-dark'));
}

/** True on a narrow screen: the app shows its phone layout. */
export function useIsPhone(): boolean {
  return useSyncExternalStore(subscribe, () => window.matchMedia(phoneQuery).matches);
}
