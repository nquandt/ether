import { useSyncExternalStore } from 'react';
import { MutationCache, QueryCache } from '@tanstack/react-query';
import { ApiError, isOffline } from '../api/client';
import { AccessError } from '../pwa/access';
import { isCompany } from './company';
import { plural } from './format';

/**
 * Whether the app reaches a node.
 *
 * - `live`: the last call got an answer (an error answer counts: a node sent it).
 * - `no-node`: the device is online, but no node answered.
 * - `no-connection`: the device itself is offline.
 * - `reauth`: a sign-in proxy in front of the node (Cloudflare Access) stops
 *   the calls: its session ran out. The app shows "Sign in again", not the
 *   offline banner (see pwa/access.ts).
 *
 * In the two last states the app shows its read-only copy: the query cache
 * that the browser kept. Writes are off until a node answers again.
 */
export type Reach = 'live' | 'no-node' | 'no-connection' | 'reauth';

export type ReachEvent =
  | { type: 'answer' }
  | { type: 'failed' }
  | { type: 'access' }
  | { type: 'device'; online: boolean };

export function nextReach(r: Reach, e: ReachEvent): Reach {
  switch (e.type) {
    case 'answer':
      return 'live';
    case 'failed':
      return r === 'no-connection' ? r : 'no-node';
    case 'access':
      return 'reauth';
    case 'device':
      if (!e.online) return 'no-connection';
      // Back online: the node is not known yet. Keep the copy until it answers.
      return r === 'no-connection' ? 'no-node' : r;
  }
}

/**
 * What a failed call says: an error answer (401, 409, ...) still came from a
 * node; no answer at all means no node. A write refused here says nothing.
 */
export function eventOfError(e: unknown): ReachEvent | null {
  if (e instanceof WritesOffError) return null;
  if (e instanceof AccessError) return { type: 'access' };
  return isOffline(e) ? { type: 'failed' } : { type: 'answer' };
}

/** The time of the read-only copy: the newest answer in the kept cache. */
export function copyTime(updatedAt: Iterable<number>): number | undefined {
  let max = 0;
  for (const t of updatedAt) if (t > max) max = t;
  return max > 0 ? max : undefined;
}

const pad = (n: number) => String(n).padStart(2, '0');
const months = ['Jan', 'Feb', 'Mar', 'Apr', 'May', 'Jun', 'Jul', 'Aug', 'Sep', 'Oct', 'Nov', 'Dec'];

/** "14:05" today, "19 Dec, 14:05" on another day (local time). */
export function copyLabel(at: number, now: number): string {
  const a = new Date(at);
  const n = new Date(now);
  const time = `${pad(a.getHours())}:${pad(a.getMinutes())}`;
  const sameDay = a.getFullYear() === n.getFullYear() && a.getMonth() === n.getMonth() && a.getDate() === n.getDate();
  return sameDay ? time : `${a.getDate()} ${months[a.getMonth()]}, ${time}`;
}

/**
 * The banner of the read-only copy, or null while a node answers.
 * `updating`: the version that the node said it restarts into (see
 * {@link ReachStore.updatingTo}); the node is away on purpose, not paused.
 */
export function banner(
  r: Reach,
  copyAt: number | undefined,
  now: number,
  updating: string | null = null,
  company = false,
): { lead: string; text: string } | null {
  if (updating && r !== 'no-connection' && r !== 'reauth') {
    return { lead: `Updating to ${updating},`, text: 'back in a few seconds. Changes wait until then.' };
  }
  // A sign-in that ran out has its own banner (pwa/Prompts.tsx).
  if (r === 'live' || r === 'reauth') return null;
  const copy = copyAt ? `you see the copy from ${copyLabel(copyAt, now)}` : 'you see the copy this browser kept';
  return r === 'no-node'
    ? { lead: 'Ether is paused.', text: `${company ? 'It does not answer now' : 'No node is on'}: ${copy}. Changes are off; new messages wait here.` }
    : { lead: 'No connection.', text: `This device is offline: ${copy}. Changes are off; new messages wait here.` };
}

/** While no node answers, the app asks again this often. */
export const RETRY_MS = 30_000;

/** Whole seconds until the app asks again, from its last try. */
export function retryIn(last: number, now: number): number {
  return Math.max(0, Math.ceil((last + RETRY_MS - now) / 1000));
}

/**
 * The strip of a phone with no answer: one line, and a note under it. Only a
 * phone that lost its own connection knows that the work goes on: `worker` is
 * who works in the open thread.
 */
export function phoneStrip(r: Reach, seconds: number, ageText: string, worker?: string): { text: string; note: string } {
  const again = seconds > 0 ? `Trying again in ${seconds} s.` : 'Trying again now.';
  const seen = `Last update ${ageText}.`;
  if (r === 'no-connection') {
    return {
      text: `No connection. ${again}`,
      note: `${seen} ${worker ? `${worker} keeps working on its node; this` : 'Work continues; this'} phone only lost the connection.`,
    };
  }
  return { text: `Ether does not answer. ${again}`, note: `${seen} You see the copy that this phone kept.` };
}

/** Say that the store does not save only when it lasts: a single late save is no problem. */
const UNSAVED_MIN_MS = 60_000;

/** The banner of a store that does not save, or null. */
export function storeBanner(unsaved: number | null | undefined): { lead: string; text: string } | null {
  if (!unsaved || unsaved < UNSAVED_MIN_MS) return null;
  const m = plural(Math.floor(unsaved / 60_000), 'minute');
  return { lead: `The store has not saved for ${m}.`, text: `Work continues. If the server stops now, the work of the last ${m} is lost.` };
}

/** How long the app waits for a node that restarts for an update, before it shows the normal offline state. */
export const UPDATE_GRACE_MS = 120_000;

/** The time, and a timer; tests pass their own. */
export type Clock = {
  now: () => number;
  /** Runs `fn` after `ms`; returns the cancel. */
  later: (fn: () => void, ms: number) => () => void;
};

const realClock: Clock = {
  now: () => Date.now(),
  later: (fn, ms) => {
    const t = setTimeout(fn, ms);
    return () => clearTimeout(t);
  },
};

/** A small store of the reach, fed by the query and mutation caches. */
export class ReachStore {
  private r: Reach;
  private subs = new Set<() => void>();
  private updating: { version: string; until: number } | null = null;
  private cancel: () => void = () => {};
  /** Called when a node answers again after no answer. */
  onLive: () => void = () => {};
  /** Called when the node is back after a restart for an update: load the new web app. */
  onUpdated: () => void = () => {};

  constructor(
    initial: Reach,
    private clock: Clock = realClock,
  ) {
    this.r = initial;
  }

  get(): Reach {
    return this.r;
  }

  send(e: ReachEvent): void {
    const n = nextReach(this.r, e);
    if (n === this.r) return;
    const wasLive = this.r === 'live';
    this.r = n;
    if (n === 'live' && !wasLive) this.back();
    this.notify();
    // A node answers again: fetch everything on the screen.
    if (n === 'live' && !wasLive) this.onLive();
  }

  /**
   * The node said that it restarts into `version` (the `restart` event of
   * the event stream). Until it is back, and for at most
   * {@link UPDATE_GRACE_MS}, the app shows an update, not a failure.
   */
  restarting(version: string): void {
    this.cancel();
    this.updating = { version, until: this.clock.now() + UPDATE_GRACE_MS };
    // At the end of the wait the banner turns into the offline one.
    this.cancel = this.clock.later(() => {
      this.updating = null;
      this.notify();
    }, UPDATE_GRACE_MS);
    this.notify();
  }

  /**
   * The node is back (an answer after none, or the event stream opened
   * again): the update is over. Nothing happens when no update was told.
   */
  back(): void {
    if (!this.updating) return;
    this.cancel();
    this.updating = null;
    this.notify();
    this.onUpdated();
  }

  /** The version that the node restarts into, while the app waits for it. */
  updatingTo(): string | null {
    const u = this.updating;
    return u && this.clock.now() < u.until ? u.version : null;
  }

  private notify(): void {
    for (const s of this.subs) s();
  }

  subscribe = (cb: () => void): (() => void) => {
    this.subs.add(cb);
    return () => this.subs.delete(cb);
  };
}

/** The app's one store; main.tsx feeds it. */
export const reach = new ReachStore(
  typeof navigator !== 'undefined' && navigator.onLine === false ? 'no-connection' : 'live',
);

export function useReach(): Reach {
  return useSyncExternalStore(reach.subscribe, () => reach.get());
}

/** The version that the node restarts into, while the app waits for it. */
export function useUpdating(): string | null {
  return useSyncExternalStore(reach.subscribe, () => reach.updatingTo());
}

/**
 * Whether a failed call says this browser is signed out (another device
 * signed it out, or its session ended). The `me` call itself does not count:
 * the app reads its answer to show the sign-in page.
 */
export function signedOutBy(e: unknown, key?: readonly unknown[]): boolean {
  return e instanceof ApiError && e.status === 401 && key?.[0] !== 'me';
}

/**
 * The query and mutation caches that tell `store` whether a node answers.
 * `signedOut` runs when a call other than `me` is refused as signed out: the
 * app then asks `me` again and shows the sign-in page.
 */
export function reachCaches(
  store: ReachStore,
  signedOut: () => void = () => {},
): { queryCache: QueryCache; mutationCache: MutationCache } {
  const answered = () => store.send({ type: 'answer' });
  const failed = (e: unknown, key?: readonly unknown[]) => {
    const ev = eventOfError(e);
    if (ev) store.send(ev);
    if (signedOutBy(e, key)) signedOut();
  };
  return {
    queryCache: new QueryCache({ onSuccess: answered, onError: (e, q) => failed(e, q.queryKey) }),
    mutationCache: new MutationCache({ onSuccess: answered, onError: (e) => failed(e, []) }),
  };
}

/** A write that is refused without a call while no node answers. */
export function guarded<A, R>(fn: (a: A) => Promise<R>, store: ReachStore = reach): (a: A) => Promise<R> {
  return (a) => {
    const r = store.get();
    return r === 'live' ? fn(a) : Promise.reject(new WritesOffError(r));
  };
}

/** The error of a write tried while writes are off. */
export class WritesOffError extends Error {
  constructor(r: Reach = 'no-node') {
    super(
      r === 'reauth'
        ? 'Your sign-in expired, so changes are off. Sign in again, then try again.'
        : isCompany()
          ? 'Ether does not answer, so changes are off. Try again in a moment.'
          : 'No node is on, so changes are off. Try again when a node answers.',
    );
  }
}
