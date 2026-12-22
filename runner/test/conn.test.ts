// The runner's connection: it keeps dialing while its sandbox lives (a
// gateway restart does not end it), takes the run's new epoch from a
// `welcome`, replays what the node has not acked, and dials again at once on
// `moved`. The gateway here is a minimal WebSocket server that the test
// drives frame by frame.

import assert from "node:assert/strict";
import { mkdtempSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";

import { Conn, JUMP_MS } from "../src/conn.ts";
import type { Hello } from "../src/protocol.ts";
import { Spool } from "../src/spool.ts";
import { Gateway, Queue } from "./gateway.ts";

function setup(g: Gateway, extra: { breakMs?: number; dialMs?: number; welcomeMs?: number; raceMs?: number; now?: () => number } = {}) {
  const spool = new Spool(mkdtempSync(join(tmpdir(), "conn-")));
  const ends: [number, string][] = [];
  const ended = new Queue<number>();
  let lost = 0;
  const conn = new Conn({
    url: `ws://127.0.0.1:${g.port}/runner`,
    token: "t",
    spool,
    hello: () => ({
      run: "r1",
      epoch: 1,
      runner: { version: "0" },
      harness: { name: "pi", version: "0", session_formats: [3] },
      image: null,
      ops: [],
    }),
    state: () => ({ staged: true, turn: "p1", pending_tools: [], parked: false }),
    onDown: () => {},
    onLost: () => lost++,
    onEnd: (code, reason) => {
      ends.push([code, reason]);
      ended.push(code);
    },
    backoffMs: 1,
    maxBackoffMs: 1,
    raceMs: 0,
    pingMs: 3_600_000,
    log: () => {},
    ...extra,
  });
  return { conn, spool, ends, ended, lost: () => lost };
}

test("the runner keeps dialing while the gateway is down, and takes the new epoch from welcome", async () => {
  const g = new Gateway();
  await g.listen();
  const { conn, ends } = setup(g);
  try {
    // A gateway that is down for many dials: the runner does not give up.
    g.down = true;
    conn.start();
    while (g.dials < 20) await new Promise((r) => setImmediate(r));
    g.down = false;
    const a = await g.peers.next();
    const h1 = (await a.frames.next()) as Hello;
    assert.equal(h1.type, "hello");
    assert.deepEqual(h1.versions, [1, 2]);
    assert.equal(h1.epoch, 1);
    a.send({ type: "welcome", version: 2, ops: [], ack: 0, epoch: 1 });
    await conn.whenReady();
    assert.equal(conn.protocol, 2);

    // An event, then the gateway dies before it acks.
    const seq = conn.sendDurable({ type: "text", delta: "hi" });
    assert.deepEqual(await a.frames.next(), { type: "text", seq, delta: "hi" });
    a.drop();

    // Another gateway adopts the sandbox at epoch 2: the runner names the
    // old epoch, replays the unacked event, and names epoch 2 from then on.
    const b = await g.peers.next();
    const h2 = (await b.frames.next()) as Hello;
    assert.equal(h2.epoch, 1);
    assert.equal(h2.ack, 0);
    assert.deepEqual(h2.state, { staged: true, turn: "p1", pending_tools: [], parked: false });
    b.send({ type: "welcome", version: 2, ops: [], ack: 0, epoch: 2 });
    assert.deepEqual(await b.frames.next(), { type: "text", seq, delta: "hi" });
    assert.equal(conn.currentEpoch, 2);
    b.send({ type: "ack", seq });
    b.drop();
    const c = await g.peers.next();
    const h3 = (await c.frames.next()) as Hello;
    assert.equal(h3.epoch, 2);
    assert.equal(h3.ack, seq);
    assert.deepEqual(ends, []);
  } finally {
    conn.close();
    g.close();
  }
});

test("moved makes the runner dial again at once, and the run goes on", async () => {
  const g = new Gateway();
  await g.listen();
  const { conn, ends, lost } = setup(g);
  try {
    conn.start();
    const a = await g.peers.next();
    await a.frames.next();
    a.send({ type: "welcome", version: 2, ops: [], ack: 0, epoch: 3 });
    await conn.whenReady();
    a.send({ type: "moved", after_ms: 0 });
    const b = await g.peers.next();
    const h = (await b.frames.next()) as Hello;
    assert.equal(h.type, "hello");
    assert.equal(h.epoch, 3);
    assert.equal(lost(), 1);
    b.send({ type: "welcome", version: 2, ops: [], ack: 0, epoch: 4 });
    await conn.whenReady();
    assert.equal(conn.currentEpoch, 4);
    assert.deepEqual(ends, []);
  } finally {
    conn.close();
    g.close();
  }
});

test("a jump of the clock (a suspend) makes the runner dial again at once", async () => {
  const g = new Gateway();
  await g.listen();
  let now = 1_000_000;
  const { conn, ends } = setup(g, { now: () => now, breakMs: 1000 });
  try {
    conn.start();
    const a = await g.peers.next();
    await a.frames.next();
    a.send({ type: "welcome", version: 2, ops: [], ack: 0 });
    await conn.whenReady();
    // A normal look does nothing.
    now += JUMP_MS - 1;
    conn.look();
    assert.equal(conn.connected, true);
    // Two days in one step: the old connection is given up, with no wait for
    // its heartbeat, and the break limit starts over.
    now += 48 * 3600 * 1000;
    conn.look();
    assert.equal(conn.connected, false);
    const b = await g.peers.next();
    assert.equal(((await b.frames.next()) as Hello).type, "hello");
    assert.deepEqual(ends, []);
  } finally {
    conn.close();
    g.close();
  }
});

test("a version-1 node is fine, and refused and superseded still end the runner", async () => {
  const g = new Gateway();
  await g.listen();
  const one = setup(g);
  try {
    one.conn.start();
    const a = await g.peers.next();
    await a.frames.next();
    a.send({ type: "welcome", version: 1, ops: [], ack: 0 });
    await one.conn.whenReady();
    assert.equal(one.conn.protocol, 1);
    assert.equal(one.conn.currentEpoch, 1);
    a.send({ type: "superseded" });
    assert.equal(await one.ended.next(), 3);
  } finally {
    one.conn.close();
  }
  const two = setup(g);
  try {
    two.conn.start();
    const a = await g.peers.next();
    await a.frames.next();
    a.send({ type: "refused", code: "fenced", reason: "another sandbox runs the run" });
    assert.equal(await two.ended.next(), 2);
  } finally {
    two.conn.close();
    g.close();
  }
});

test("a dial that gets no answer is cut, and the runner dials again", async () => {
  const g = new Gateway();
  await g.listen();
  g.silent = true;
  const { conn } = setup(g, { dialMs: 50 });
  try {
    conn.start();
    await g.held.next();
    // Only the limit ends the first dial: the gateway never closes it.
    await g.held.next();
  } finally {
    conn.close();
    g.close();
  }
});

test("the hello says how many dials got no answer and how many failed", async () => {
  const g = new Gateway();
  await g.listen();
  const { conn } = setup(g, { dialMs: 50 });
  // The first hello of any connection: a dial can be cut just as it opens.
  const hellos = new Queue<Hello>();
  void (async () => {
    for (;;) {
      const p = await g.peers.next();
      void p.frames.next().then((f) => hellos.push(f as Hello));
    }
  })();
  try {
    g.silent = true;
    conn.start();
    await g.held.next();
    await g.held.next();
    g.silent = false;
    g.down = true;
    const before = g.dials;
    while (g.dials < before + 3) await new Promise((r) => setImmediate(r));
    g.down = false;
    const d = (await hellos.next()).dials;
    assert.ok(d);
    assert.ok(d.unanswered >= 1, `${d.unanswered} with no answer`);
    assert.ok(d.failed >= 2, `${d.failed} failed`);
    assert.equal(d.count, d.unanswered + d.failed + 1);
  } finally {
    conn.close();
    g.close();
  }
});

test("a race dials while older dials wait, the first that opens wins, and the rest are closed", async () => {
  const g = new Gateway();
  await g.listen();
  g.silent = true;
  // The limit of a single dial must not matter in a race.
  const { conn } = setup(g, { raceMs: 1, dialMs: 3_600_000 });
  try {
    conn.start();
    const held = [await g.held.next(), await g.held.next(), await g.held.next()];
    // A held socket is not read, so it must flow to see its end.
    const closed = held.map((s) => new Promise<void>((r) => {
      if (s.destroyed) return r();
      s.once("close", () => r());
      s.once("end", () => s.destroy());
      s.resume();
    }));
    g.silent = false;
    let hello: Hello | null = null;
    // A dial that opened just after the winner is closed with no hello.
    while (!hello) {
      const p = await g.peers.next();
      const gone = new Promise<null>((r) => (p.sock.destroyed ? r(null) : p.sock.once("close", () => r(null))));
      hello = (await Promise.race([p.frames.next(), gone])) as Hello | null;
      if (hello) p.send({ type: "welcome", version: 1, ack: 0, ops: [] });
    }
    await conn.whenReady();
    await Promise.all(closed);
    assert.ok(hello.dials);
    assert.ok(hello.dials.unanswered >= 3, `${hello.dials.unanswered} with no answer`);
    assert.equal(hello.dials.failed, 0);
  } finally {
    conn.close();
    g.close();
  }
});

test("a connection with no welcome is cut, and the runner dials again", async () => {
  const g = new Gateway();
  await g.listen();
  const { conn } = setup(g, { welcomeMs: 1 });
  try {
    conn.start();
    await g.peers.next();
    await g.peers.next();
  } finally {
    conn.close();
    g.close();
  }
});

test("with a break limit set, a long break ends the runner", async () => {
  const g = new Gateway();
  await g.listen();
  g.down = true;
  const { conn, ended } = setup(g, { breakMs: 1 });
  try {
    conn.start();
    assert.equal(await ended.next(), 4);
  } finally {
    conn.close();
    g.close();
  }
});
