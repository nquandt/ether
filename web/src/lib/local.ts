import type { Thread } from '../api/client';

export type Local = NonNullable<Thread['local']>;

/** The terminal says each minute that it is there; two can get lost. */
const LOST = 3 * 60_000;

/** What the terminal of a local session does now. `lost`: it stopped without a word, or it has no network. */
export function localState(l: Local, now = Date.now()): 'working' | 'open' | 'lost' | 'closed' {
  if (!l.open) return 'closed';
  if (now - l.seen > LOST) return 'lost';
  return l.working ? 'working' : 'open';
}

const WORDS = { working: 'Working', open: 'Open', lost: 'Not connected', closed: 'Closed' };

/** "Working · terminal on STUDIO". */
export function localText(l: Local, now = Date.now()): string {
  return `${WORDS[localState(l, now)]} · terminal on ${l.computer || 'a computer'}`;
}
