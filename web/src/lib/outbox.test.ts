import { describe, expect, it } from 'vitest';
import { ApiError } from '../api/client';
import { Outbox, type KV, type Queued } from './outbox';
import { ReachStore } from './reach';

/** localStorage in memory: a second Outbox on it is a reload of the page. */
function memory(): KV & { data: Map<string, string> } {
  const data = new Map<string, string>();
  return {
    data,
    getItem: (k) => data.get(k) ?? null,
    setItem: (k, v) => void data.set(k, v),
    removeItem: (k) => void data.delete(k),
  };
}

/** A node that saves a message one time per client ID, like the API. */
function fakeNode() {
  const saved: Queued[] = [];
  const calls: string[] = [];
  return {
    saved,
    calls,
    post(q: Queued) {
      calls.push(q.cid);
      if (!saved.some((s) => s.cid === q.cid && s.thread === q.thread)) saved.push(q);
    },
  };
}

function ids() {
  let n = 0;
  return () => `c-${++n}`;
}

function deferred() {
  let resolve!: () => void;
  const p = new Promise<void>((r) => (resolve = r));
  return { p, resolve };
}

const offline = () => new TypeError('Failed to fetch');

function setup(kv: KV = memory()) {
  const reach = new ReachStore('no-node');
  const node = fakeNode();
  const box = new Outbox(
    kv,
    async (q) => node.post(q),
    () => reach.get() === 'live',
    ids(),
    () => 1000,
  );
  reach.onLive = () => void box.flush();
  box.open('dep-1', 'p-ana');
  return { reach, node, box, kv };
}

const texts = (b: Outbox) => b.snapshot().map((q) => q.text);

describe('Outbox', () => {
  it('keeps messages while no node answers and sends them in order when one does', async () => {
    const { reach, node, box } = setup();
    box.add('me-ana', 'th-1', 'one');
    box.add('me-ana', 'th-2', 'two');
    box.add('me-ana', 'th-1', 'three');
    await box.flush();
    expect(node.calls).toEqual([]);
    expect(box.snapshot().map((q) => q.state)).toEqual(['waiting', 'waiting', 'waiting']);

    reach.send({ type: 'answer' });
    await box.flush();
    expect(node.saved.map((q) => q.text)).toEqual(['one', 'two', 'three']);
    expect(box.snapshot()).toEqual([]);
  });

  it('sends at once while a node answers', async () => {
    const { reach, node, box } = setup();
    reach.send({ type: 'answer' });
    box.add('me-ana', 'th-1', 'hi');
    await box.flush();
    expect(node.saved.map((q) => q.text)).toEqual(['hi']);
  });

  it('keeps the queue across a reload, per person and deployment', async () => {
    const kv = memory();
    const a = setup(kv);
    a.box.add('me-ana', 'th-1', 'one');
    a.box.add('me-ana', 'th-1', 'two');

    const again = new Outbox(kv, async () => {}, () => false);
    again.open('dep-1', 'p-ana');
    expect(texts(again)).toEqual(['one', 'two']);
    expect(again.snapshot()[0]).toMatchObject({ cid: 'c-1', space: 'me-ana', thread: 'th-1', state: 'waiting' });

    const other = new Outbox(kv, async () => {}, () => false);
    other.open('dep-1', 'p-ben');
    expect(other.snapshot()).toEqual([]);
    other.open('dep-2', 'p-ana');
    expect(other.snapshot()).toEqual([]);
  });

  it('sends a message again after a reload that cut it off on its way', async () => {
    const kv = memory();
    const started = deferred();
    const first = new Outbox(
      kv,
      () => {
        started.resolve();
        return new Promise(() => {});
      },
      () => true,
      ids(),
    );
    first.open('dep-1', 'p-ana');
    first.add('me-ana', 'th-1', 'one');
    await started.p;
    expect(first.snapshot()[0]?.state).toBe('sending');

    // The page reloads while the call is open.
    const sent: string[] = [];
    const second = new Outbox(kv, async (q) => void sent.push(q.cid), () => true);
    second.open('dep-1', 'p-ana');
    await second.flush();
    expect(sent).toEqual(['c-1']);
    expect(kv.getItem('ether-outbox:dep-1:p-ana')).toBeNull();
  });

  it('edits and removes a waiting message', async () => {
    const { reach, node, box } = setup();
    const a = box.add('me-ana', 'th-1', 'one');
    const b = box.add('me-ana', 'th-1', 'two');
    box.add('me-ana', 'th-1', 'three');

    expect(box.edit(a.cid, '  one, better  ')).toBe(true);
    expect(box.edit(a.cid, '   ')).toBe(false);
    expect(box.remove(b.cid)).toBe(true);
    expect(texts(box)).toEqual(['one, better', 'three']);

    reach.send({ type: 'answer' });
    await box.flush();
    expect(node.saved.map((q) => q.text)).toEqual(['one, better', 'three']);
  });

  it('cannot edit or remove a message on its way', async () => {
    const gate = deferred();
    const started = deferred();
    const reach = new ReachStore('live');
    const box = new Outbox(
      memory(),
      () => {
        started.resolve();
        return gate.p;
      },
      () => reach.get() === 'live',
      ids(),
    );
    box.open('dep-1', 'p-ana');
    const a = box.add('me-ana', 'th-1', 'one');
    await started.p;
    expect(box.snapshot()[0]?.state).toBe('sending');
    expect(box.edit(a.cid, 'other')).toBe(false);
    expect(box.remove(a.cid)).toBe(false);
    expect(box.hold(a.cid)).toBe(false);
    gate.resolve();
    await box.flush();
    expect(box.snapshot()).toEqual([]);
  });

  it('waits while the person edits a message, and keeps the order', async () => {
    const { reach, node, box } = setup();
    const a = box.add('me-ana', 'th-1', 'one');
    box.add('me-ana', 'th-1', 'two');
    expect(box.hold(a.cid)).toBe(true);

    reach.send({ type: 'answer' });
    await box.flush();
    expect(node.calls).toEqual([]);

    box.edit(a.cid, 'one, edited');
    box.release(a.cid);
    await box.flush();
    expect(node.saved.map((q) => q.text)).toEqual(['one, edited', 'two']);
  });

  it('stops at a call with no answer and sends the rest later', async () => {
    const kv = memory();
    const node = fakeNode();
    const reach = new ReachStore('live');
    let down = true;
    const box = new Outbox(
      kv,
      async (q) => {
        if (down) {
          reach.send({ type: 'failed' });
          throw offline();
        }
        node.post(q);
      },
      () => reach.get() === 'live',
      ids(),
    );
    reach.onLive = () => void box.flush();
    box.open('dep-1', 'p-ana');
    box.add('me-ana', 'th-1', 'one');
    box.add('me-ana', 'th-1', 'two');
    await box.flush();
    expect(reach.get()).toBe('no-node');
    expect(box.snapshot().map((q) => q.state)).toEqual(['waiting', 'waiting']);

    down = false;
    reach.send({ type: 'answer' });
    await box.flush();
    expect(node.saved.map((q) => q.text)).toEqual(['one', 'two']);
  });

  it('does not post twice when the answer of a sent message was lost', async () => {
    const node = fakeNode();
    const reach = new ReachStore('live');
    let lose = true;
    const box = new Outbox(
      memory(),
      async (q) => {
        node.post(q);
        if (lose) {
          // The node saved it, but the answer never came back.
          lose = false;
          reach.send({ type: 'failed' });
          throw offline();
        }
      },
      () => reach.get() === 'live',
      ids(),
    );
    reach.onLive = () => void box.flush();
    box.open('dep-1', 'p-ana');
    box.add('me-ana', 'th-1', 'once');
    await box.flush();
    expect(box.snapshot().map((q) => q.state)).toEqual(['waiting']);

    reach.send({ type: 'answer' });
    await box.flush();
    expect(node.calls).toEqual(['c-1', 'c-1']);
    expect(node.saved.map((q) => q.text)).toEqual(['once']);
    expect(box.snapshot()).toEqual([]);
  });

  it('marks a refused message as failed, sends the next ones, and lets the person discard it', async () => {
    const node = fakeNode();
    const reach = new ReachStore('no-node');
    const box = new Outbox(
      memory(),
      async (q) => {
        if (q.thread === 'th-gone') throw new ApiError(404, 'not_found', 'thread not found');
        node.post(q);
      },
      () => reach.get() === 'live',
      ids(),
    );
    box.open('dep-1', 'p-ana');
    const gone = box.add('me-ana', 'th-gone', 'lost words');
    box.add('me-ana', 'th-1', 'fine');

    reach.send({ type: 'answer' });
    await box.flush();
    expect(node.saved.map((q) => q.text)).toEqual(['fine']);
    expect(box.snapshot()).toEqual([
      expect.objectContaining({ cid: gone.cid, text: 'lost words', state: 'failed', error: 'The thread is gone.' }),
    ]);

    // It is not sent again, and it keeps its text to copy.
    await box.flush();
    expect(box.snapshot()[0]?.state).toBe('failed');
    expect(box.edit(gone.cid, 'other')).toBe(false);
    expect(box.remove(gone.cid)).toBe(true);
    expect(box.snapshot()).toEqual([]);
  });

  it('names a refusal of a space the person no longer sees', async () => {
    const box = new Outbox(memory(), () => Promise.reject(new ApiError(403, 'forbidden', 'this space is private')), () => true, ids());
    box.open('dep-1', 'p-ana');
    box.add('team', 'th-1', 'hi');
    await box.flush();
    expect(box.snapshot()[0]?.error).toBe('You can no longer write in this thread.');
  });

  it('keeps a message waiting when the sign-in ran out', async () => {
    const box = new Outbox(memory(), () => Promise.reject(new ApiError(401, 'unauthorized', 'Sign in')), () => true, ids());
    box.open('dep-1', 'p-ana');
    box.add('me-ana', 'th-1', 'hi');
    await box.flush();
    expect(box.snapshot()[0]?.state).toBe('waiting');
  });

  it('tells subscribers of each change', async () => {
    const { reach, box } = setup();
    let n = 0;
    box.subscribe(() => n++);
    box.add('me-ana', 'th-1', 'one');
    expect(n).toBe(1);
    reach.send({ type: 'answer' });
    await box.flush();
    // sending, then sent
    expect(n).toBe(3);
  });
});
