/** How schedules and triggers read in project Settings. */

type Missed =
  | { kind: 'run_once' }
  | { kind: 'skip' }
  | { kind: 'run_if_late'; within_ms: number }
  | { kind: 'run_each'; cap: number };

export function everyText(ms: number): string {
  const min = Math.round(ms / 60_000);
  if (min === 1440) return 'every day';
  if (min % 1440 === 0) return `every ${min / 1440} days`;
  if (min === 60) return 'every hour';
  if (min % 60 === 0) return `every ${min / 60} hours`;
  return min === 1 ? 'every minute' : `every ${min} min`;
}

/** The next run: "today 6:18 PM", "tomorrow 6:18 PM", or a short date. */
export function nextText(ms: number, now = Date.now()): string {
  const d = new Date(ms);
  const time = d.toLocaleTimeString(undefined, { hour: 'numeric', minute: '2-digit' });
  const day = new Date(now);
  day.setHours(0, 0, 0, 0);
  const diff = Math.floor((d.getTime() - day.getTime()) / 86_400_000);
  if (diff === 0) return `today ${time}`;
  if (diff === 1) return `tomorrow ${time}`;
  return `${d.toLocaleDateString(undefined, { weekday: 'short', day: 'numeric', month: 'short' })}, ${time}`;
}

export function missedText(m: Missed): string {
  switch (m.kind) {
    case 'run_once':
      return 'if missed, runs once';
    case 'skip':
      return 'if missed, skips';
    case 'run_if_late':
      return `if missed, runs when less than ${Math.round(m.within_ms / 60_000)} min late`;
    case 'run_each':
      return `if missed, runs each time, up to ${m.cap}`;
  }
}

export function lateText(l: { kind: string; ms?: number }): string {
  if (l.kind === 'deliver_late' || l.ms == null) return 'a late event still runs';
  return `drops events older than ${Math.round(l.ms / 3_600_000)} h`;
}
