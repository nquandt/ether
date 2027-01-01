/** Subagents, second agents that an agent starts (docs/design/helpers.md), as the pages show them. Pure functions. */
import { money, plural, since } from './format';

/** What a wait and a subagent look like in `GET /s/{space}/threads/{id}`. */
type Helper = {
  state?: string | null;
  started: number;
  ended?: number | null;
  spent_cents: number;
  question?: string | null;
  changes?: { files: unknown[]; additions: number; deletions: number } | null;
};
type Waits = { state: string; waits_on?: { helpers: string[] } | null };

/** "Waits for 2 subagents", while a run does; null for each other run. */
export function waitsText(r: Waits | null | undefined): string | null {
  const n = r?.state === 'needs_input' ? (r.waits_on?.helpers.length ?? 0) : 0;
  return n > 0 ? waitsFor(n) : null;
}

export const waitsFor = (n: number): string => (n === 1 ? 'Waits for a subagent' : `Waits for ${n} subagents`);

export type HelperTone = 'info' | 'warn' | 'danger' | 'ok' | 'faint';

/** What a subagent does now. Its question is for its agent, so it asks no person. */
export function helperState(h: Helper): { tone: HelperTone; text: string } {
  switch (h.state) {
    case 'queued':
      return { tone: 'info', text: 'Waits for a free slot' };
    case 'running':
      return { tone: 'info', text: 'Works' };
    case 'needs_input':
      return h.question ? { tone: 'warn', text: 'Asks its agent' } : { tone: 'info', text: 'Works' };
    case 'paused':
      return { tone: 'faint', text: 'Paused' };
    case 'done':
      return { tone: 'ok', text: 'Finished' };
    case 'failed':
      return { tone: 'danger', text: 'Failed' };
    case 'stopped':
      return { tone: 'faint', text: 'Stopped' };
    default:
      return { tone: 'faint', text: 'Not started' };
  }
}

/** The line of a subagent: "Finished · 3m · $0.12 · changed 2 files, +3 -1". */
export function helperLine(h: Helper, now = Date.now()): string {
  const m = since(h.started, h.ended ?? now);
  const c = h.changes;
  const changed = c && c.files.length > 0 ? [`changed ${plural(c.files.length, 'file')}, +${c.additions} -${c.deletions}`] : [];
  return [helperState(h).text, m === 'just now' ? 'under a minute' : m, money(h.spent_cents), ...changed].join(' · ');
}

/** What the subagents of a thread cost, all its runs together: a run counts only its own model calls. */
export function helpersSpend(helpers: { spent_cents: number }[]): string | null {
  const all = helpers.reduce((n, h) => n + h.spent_cents, 0);
  return helpers.length > 0 ? `and ${money(all)} for ${plural(helpers.length, 'subagent')} of this thread` : null;
}

/** The choices for "at the same time": what the person can pick, at most `max`. */
export const atOnce = (max: number): { value: string; label: string }[] =>
  Array.from({ length: max }, (_, i) => ({ value: String(i + 1), label: String(i + 1) }));

/** A line under the settings of a project when this Ether allows fewer than the project wants. */
export function lowerMax(want: number, max: number): string | null {
  if (max === 0) return 'Subagents are off for everyone in this Ether, so an agent gets none. An owner changes this in Settings, Sandboxes.';
  return max < want ? `This Ether allows at most ${max} at the same time, so an agent gets ${max}.` : null;
}
