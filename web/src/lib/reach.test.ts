import { describe, expect, it } from 'vitest';
import { QueryClient } from '@tanstack/react-query';
import { ApiError } from '../api/client';
import { AccessError } from '../pwa/access';
import {
  banner,
  copyLabel,
  copyTime,
  eventOfError,
  guarded,
  nextReach,
  phoneStrip,
  reachCaches,
  ReachStore,
  retryIn,
  signedOutBy,
  storeBanner,
  UPDATE_GRACE_MS,
  WritesOffError,
  type Clock,
} from './reach';

describe('nextReach', () => {
  it('goes to no-node when a call gets no answer, and back on an answer', () => {
    expect(nextReach('live', { type: 'failed' })).toBe('no-node');
    expect(nextReach('no-node', { type: 'answer' })).toBe('live');
  });

  it('keeps no-connection while the device is offline', () => {
    expect(nextReach('live', { type: 'device', online: false })).toBe('no-connection');
    expect(nextReach('no-connection', { type: 'failed' })).toBe('no-connection');
  });

  it('goes to reauth when a sign-in proxy stops the calls, and back on an answer', () => {
    expect(nextReach('live', { type: 'access' })).toBe('reauth');
    expect(nextReach('no-node', { type: 'access' })).toBe('reauth');
    expect(nextReach('reauth', { type: 'device', online: true })).toBe('reauth');
    expect(nextReach('reauth', { type: 'answer' })).toBe('live');
  });

  it('waits for an answer after the device is back online', () => {
    expect(nextReach('no-connection', { type: 'device', online: true })).toBe('no-node');
    expect(nextReach('live', { type: 'device', online: true })).toBe('live');
  });
});

describe('eventOfError', () => {
  it('counts an error answer as an answer', () => {
    expect(eventOfError(new ApiError(401, 'unauthorized', 'Sign in'))).toEqual({ type: 'answer' });
    expect(eventOfError(new ApiError(409, 'conflict', 'Taken'))).toEqual({ type: 'answer' });
  });

  it('counts no answer, or a proxy with no node behind it, as failed', () => {
    expect(eventOfError(new TypeError('Failed to fetch'))).toEqual({ type: 'failed' });
    expect(eventOfError(new ApiError(502, 'error', 'Bad gateway'))).toEqual({ type: 'failed' });
    expect(eventOfError(new ApiError(503, 'unavailable', 'No leader'))).toEqual({ type: 'failed' });
  });

  it('tells a sign-in that ran out from no node', () => {
    expect(eventOfError(new AccessError('ether.example.com'))).toEqual({ type: 'access' });
  });

  it('ignores a write that was refused here', () => {
    expect(eventOfError(new WritesOffError())).toBeNull();
  });
});

describe('ReachStore', () => {
  it('tells subscribers, and calls onLive once when a node answers again', () => {
    const s = new ReachStore('live');
    let live = 0;
    let changes = 0;
    s.onLive = () => live++;
    s.subscribe(() => changes++);

    s.send({ type: 'answer' });
    expect(live).toBe(0);
    s.send({ type: 'failed' });
    s.send({ type: 'failed' });
    expect(s.get()).toBe('no-node');
    s.send({ type: 'answer' });
    s.send({ type: 'answer' });
    expect(s.get()).toBe('live');
    expect(live).toBe(1);
    expect(changes).toBe(2);
  });

  it('fetches again and sends the outbox when the sign-in is back', () => {
    const s = new ReachStore('live');
    let live = 0;
    s.onLive = () => live++;
    s.send({ type: 'access' });
    expect(s.get()).toBe('reauth');
    s.send({ type: 'answer' });
    expect(live).toBe(1);
  });
});

describe('reachCaches', () => {
  it('follows the answers of queries and mutations', async () => {
    const s = new ReachStore('live');
    let refetch = 0;
    s.onLive = () => refetch++;
    const qc = new QueryClient({ ...reachCaches(s), defaultOptions: { queries: { retry: false } } });

    await qc.fetchQuery({ queryKey: ['a'], queryFn: () => Promise.resolve(1) }).catch(() => {});
    expect(s.get()).toBe('live');

    await qc.fetchQuery({ queryKey: ['b'], queryFn: () => Promise.reject(new TypeError('Failed to fetch')) }).catch(() => {});
    expect(s.get()).toBe('no-node');

    await qc.fetchQuery({ queryKey: ['c'], queryFn: () => Promise.reject(new ApiError(404, 'not_found', 'Gone')) }).catch(() => {});
    expect(s.get()).toBe('live');
    expect(refetch).toBe(1);

    s.send({ type: 'failed' });
    const m = qc.getMutationCache().build(qc, { mutationFn: guarded(() => Promise.resolve(1), s) });
    await m.execute(undefined).catch(() => {});
    // The refused write says nothing about the node.
    expect(s.get()).toBe('no-node');
  });
});

describe('guarded', () => {
  it('refuses a write without a call while no node answers', async () => {
    const s = new ReachStore('no-node');
    let calls = 0;
    const write = guarded(() => Promise.resolve(++calls), s);
    await expect(write(undefined)).rejects.toBeInstanceOf(WritesOffError);
    expect(calls).toBe(0);
    s.send({ type: 'answer' });
    await expect(write(undefined)).resolves.toBe(1);
  });

  it('says to sign in again while the sign-in ran out', async () => {
    const s = new ReachStore('reauth');
    const e = await guarded(() => Promise.resolve(1), s)(undefined).catch((x: unknown) => x);
    expect((e as Error).message).toMatch(/Sign in again/);
  });
});

describe('the copy', () => {
  // Local times, so the result does not depend on the time zone of the test.
  const now = new Date(2026, 11, 20, 16, 30).getTime();

  it('is as old as the newest kept answer', () => {
    expect(copyTime([0, 5, 3])).toBe(5);
    expect(copyTime([0])).toBeUndefined();
    expect(copyTime([])).toBeUndefined();
  });

  it('names the time today, and the day before that', () => {
    expect(copyLabel(new Date(2026, 11, 20, 9, 5).getTime(), now)).toBe('09:05');
    expect(copyLabel(new Date(2026, 11, 19, 14, 32).getTime(), now)).toBe('19 Dec, 14:32');
  });

  it('has a banner only while no node answers', () => {
    const at = new Date(2026, 11, 20, 14, 2).getTime();
    expect(banner('live', at, now)).toBeNull();
    expect(banner('no-node', at, now)).toEqual({
      lead: 'Ether is paused.',
      text: 'No node is on: you see the copy from 14:02. Changes are off; new messages wait here.',
    });
    expect(banner('no-connection', at, now)?.text).toBe('This device is offline: you see the copy from 14:02. Changes are off; new messages wait here.');
    // A company's people read of no node.
    expect(banner('no-node', at, now, null, true)?.text).toBe('It does not answer now: you see the copy from 14:02. Changes are off; new messages wait here.');
    // A sign-in that ran out is not "offline": it has its own banner.
    expect(banner('reauth', at, now)).toBeNull();
    expect(banner('no-node', undefined, now)?.text).toBe('No node is on: you see the copy this browser kept. Changes are off; new messages wait here.');
  });
});

/** A clock that moves only when the test moves it. */
function fakeClock(start = 1_000_000): Clock & { advance: (ms: number) => void } {
  let t = start;
  let timers: { at: number; fn: () => void }[] = [];
  return {
    now: () => t,
    later: (fn, ms) => {
      const timer = { at: t + ms, fn };
      timers.push(timer);
      return () => {
        timers = timers.filter((x) => x !== timer);
      };
    },
    advance: (ms) => {
      t += ms;
      const due = timers.filter((x) => x.at <= t);
      timers = timers.filter((x) => x.at > t);
      for (const x of due) x.fn();
    },
  };
}

describe('a restart for an update', () => {
  it('shows the update, not offline, while the node is away', () => {
    const clock = fakeClock();
    const s = new ReachStore('live', clock);
    s.restarting('0.2.0');
    expect(s.updatingTo()).toBe('0.2.0');
    // Before the node goes, and while it is away.
    const updating = { lead: 'Updating to 0.2.0,', text: 'back in a few seconds. Changes wait until then.' };
    expect(banner('live', undefined, clock.now(), s.updatingTo())).toEqual(updating);
    s.send({ type: 'failed' });
    expect(banner(s.get(), undefined, clock.now(), s.updatingTo())).toEqual(updating);
    // A device that is offline itself says so.
    expect(banner('no-connection', undefined, clock.now(), s.updatingTo())?.lead).toBe('No connection.');
  });

  it('loads the new web app once the node answers again', () => {
    const clock = fakeClock();
    const s = new ReachStore('live', clock);
    let loaded = 0;
    s.onUpdated = () => loaded++;
    s.restarting('0.2.0');
    s.send({ type: 'failed' });
    clock.advance(4_000);
    expect(loaded).toBe(0);
    s.send({ type: 'answer' });
    expect(s.get()).toBe('live');
    expect(s.updatingTo()).toBeNull();
    expect(loaded).toBe(1);
    // Later answers and stream opens do not load it again.
    s.back();
    s.send({ type: 'failed' });
    s.send({ type: 'answer' });
    expect(loaded).toBe(1);
  });

  it('is over when the event stream opens again, with no failed call', () => {
    const s = new ReachStore('live', fakeClock());
    let loaded = 0;
    s.onUpdated = () => loaded++;
    s.restarting('0.2.0');
    s.back();
    expect(s.updatingTo()).toBeNull();
    expect(loaded).toBe(1);
  });

  it('shows the normal offline state when the node is not back within 2 minutes', () => {
    const clock = fakeClock();
    const s = new ReachStore('live', clock);
    let changes = 0;
    s.subscribe(() => changes++);
    let loaded = 0;
    s.onUpdated = () => loaded++;
    s.restarting('0.2.0');
    s.send({ type: 'failed' });
    clock.advance(UPDATE_GRACE_MS - 1);
    expect(s.updatingTo()).toBe('0.2.0');
    const before = changes;
    clock.advance(1);
    // The timer tells the screen, so the banner changes with no other event.
    expect(changes).toBe(before + 1);
    expect(s.updatingTo()).toBeNull();
    expect(banner(s.get(), undefined, clock.now(), s.updatingTo())?.lead).toBe('Ether is paused.');
    // A node that comes back later is a normal answer.
    s.send({ type: 'answer' });
    expect(loaded).toBe(0);
  });

  it('a second notice starts the wait again', () => {
    const clock = fakeClock();
    const s = new ReachStore('no-node', clock);
    s.restarting('0.2.0');
    clock.advance(UPDATE_GRACE_MS - 10);
    s.restarting('0.2.1');
    clock.advance(10);
    expect(s.updatingTo()).toBe('0.2.1');
    clock.advance(UPDATE_GRACE_MS);
    expect(s.updatingTo()).toBeNull();
  });
});

describe('signed out by another device', () => {
  it('a 401 on any call but me signs the browser out', () => {
    const e = new ApiError(401, 'unauthorized', 'Sign in');
    expect(signedOutBy(e, ['inbox'])).toBe(true);
    expect(signedOutBy(e, [])).toBe(true);
    expect(signedOutBy(e, ['me'])).toBe(false);
    expect(signedOutBy(new ApiError(403, 'forbidden', 'No'), ['inbox'])).toBe(false);
  });
  it('the caches ask me again after a refused query', async () => {
    let asked = 0;
    const qc = new QueryClient({
      ...reachCaches(new ReachStore('live'), () => asked++),
      defaultOptions: { queries: { retry: false } },
    });
    await qc
      .fetchQuery({
        queryKey: ['inbox'],
        queryFn: () => Promise.reject(new ApiError(401, 'unauthorized', 'Sign in')),
      })
      .catch(() => {});
    expect(asked).toBe(1);
  });
});

describe('the strip of the phone', () => {
  it('counts down to the next try', () => {
    expect(retryIn(1_000, 1_000)).toBe(30);
    expect(retryIn(1_000, 23_500)).toBe(8);
    expect(retryIn(1_000, 99_000)).toBe(0);
  });

  it('says that the worker goes on only when the phone itself is offline', () => {
    expect(phoneStrip('no-connection', 8, '3m ago', 'Rook')).toEqual({
      text: 'No connection. Trying again in 8 s.',
      note: 'Last update 3m ago. Rook keeps working on its node; this phone only lost the connection.',
    });
    expect(phoneStrip('no-connection', 0, '3m ago')).toEqual({
      text: 'No connection. Trying again now.',
      note: 'Last update 3m ago. Work continues; this phone only lost the connection.',
    });
    const node = phoneStrip('no-node', 8, '3m ago', 'Rook');
    expect(node.text).toBe('Ether does not answer. Trying again in 8 s.');
    expect(node.note).not.toContain('Rook');
  });
});

describe('the store banner', () => {
  it('shows after a minute with no save', () => {
    expect(storeBanner(undefined)).toBeNull();
    expect(storeBanner(null)).toBeNull();
    expect(storeBanner(59_000)).toBeNull();
    expect(storeBanner(60_000)?.lead).toBe('The store has not saved for 1 minute.');
    expect(storeBanner(6.5 * 60_000)?.lead).toBe('The store has not saved for 6 minutes.');
  });
});
