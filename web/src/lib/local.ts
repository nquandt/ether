import type { Thread } from '../api/client';

export type Local = NonNullable<Thread['local']>;

/** The terminal says each minute that it is there; two can get lost. */
const LOST = 3 * 60_000;

/**
 * What the terminal of a local session does now. `lost`: it stopped without a word, or it has no network.
 * `sleeping`: nothing runs, but the computer is there and a message starts it.
 */
export function localState(l: Local, now = Date.now()): 'asks' | 'working' | 'open' | 'sleeping' | 'lost' | 'closed' {
  if (!l.open) return 'closed';
  if (now - l.seen > LOST) return 'lost';
  if (l.question) return 'asks';
  if (l.asleep) return 'sleeping';
  return l.working ? 'working' : 'open';
}

/** The person can write, answer and stop from here now. */
export function localControl(l: Local, now = Date.now()): boolean {
  return !!l.control && !['lost', 'closed'].includes(localState(l, now));
}

const WORDS = { asks: 'Asks you', working: 'Working', open: 'Open', sleeping: 'Sleeping', lost: 'Not connected', closed: 'Closed' };

/** "Working · terminal on STUDIO". */
export function localText(l: Local, now = Date.now()): string {
  return `${WORDS[localState(l, now)]} · terminal on ${l.computer || 'a computer'}`;
}
