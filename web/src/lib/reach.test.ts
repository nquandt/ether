import { describe, expect, it } from 'vitest';
import { QueryClient } from '@tanstack/react-query';
import { ApiError } from '../api/client';
import {
  banner,
  copyLabel,
  copyTime,
  eventOfError,
  guarded,
  nextReach,
  reachCaches,
  ReachStore,
  WritesOffError,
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
    expect(banner('no-node', undefined, now)?.text).toBe('No node is on: you see the copy this browser kept. Changes are off; new messages wait here.');
  });
});
