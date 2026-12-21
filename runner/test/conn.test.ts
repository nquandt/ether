// The runner's connection: it keeps dialing while its sandbox lives (a
// gateway restart does not end it), takes the run's new epoch from a
// `welcome`, replays what the node has not acked, and dials again at once on
// `moved`. The gateway here is a minimal WebSocket server that the test
// drives frame by frame.

import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { mkdtempSync } from "node:fs";
import { createServer } from "node:http";
import type { Server } from "node:http";
import type { Socket } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";

import { Conn } from "../src/conn.ts";
import type { Down, Hello, Up } from "../src/protocol.ts";
import { Spool } from "../src/spool.ts";

const GUID = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";

/** A queue whose `next` waits for the next item. */
class Queue<T> {
  private items: T[] = [];
  private waiters: ((t: T) => void)[] = [];
  push(t: T): void {
    const w = this.waiters.shift();
    if (w) w(t);
    else this.items.push(t);
  }
  next(): Promise<T> {
    const t = this.items.shift();
    if (t !== undefined) return Promise.resolve(t);
    return new Promise((r) => this.waiters.push(r));
  }
}

/** One accepted WebSocket: the frames it got, and a way to send. */
class Peer {
  readonly frames = new Queue<Up>();
  private buf = Buffer.alloc(0);
  readonly sock: Socket;
  constructor(sock: Socket) {
    this.sock = sock;
    sock.on("data", (b: Buffer) => this.read(b));
    sock.on("error", () => {});
  }
  send(d: Down): void {
    const p = Buffer.from(JSON.stringify(d));
    const head = p.length < 126 ? Buffer.from([0x81, p.length]) : Buffer.from([0x81, 126, p.length >> 8, p.length & 255]);
    this.sock.write(Buffer.concat([head, p]));
  }
  /** The gateway goes away: no close frame. */
  drop(): void {
    this.sock.destroy();
  }
  private read(b: Buffer): void {
    this.buf = Buffer.concat([this.buf, b]);
    for (;;) {
      if (this.buf.length < 2) return;
      const op = this.buf[0] & 15;
      let len = this.buf[1] & 127;
      let at = 2;
      if (len === 126) {
        if (this.buf.length < 4) return;
        len = this.buf.readUInt16BE(2);
        at = 4;
      } else if (len === 127) {
        if (this.buf.length < 10) return;
        len = Number(this.buf.readBigUInt64BE(2));
        at = 10;
      }
      if (this.buf.length < at + 4 + len) return;
      const mask = this.buf.subarray(at, at + 4);
      const data = Buffer.from(this.buf.subarray(at + 4, at + 4 + len));
      for (let i = 0; i < data.length; i++) data[i] ^= mask[i % 4];
      this.buf = this.buf.subarray(at + 4 + len);
      if (op === 1) this.frames.push(JSON.parse(data.toString("utf8")) as Up);
      if (op === 8) this.sock.end();
    }
  }
}

/** The gateway: each dial is refused (down) or accepted as a Peer. */
class Gateway {
  readonly peers = new Queue<Peer>();
  dials = 0;
  /** While true, a dial is cut at the upgrade, as from a gateway that is down. */
  down = false;
  /** While true, a dial gets no answer, as from a proxy that hangs. */
  silent = false;
  readonly held = new Queue<Socket>();
  private server: Server;
  port = 0;
  constructor() {
    this.server = createServer((_q, r) => r.writeHead(404).end());
    this.server.on("upgrade", (req, sock: Socket) => {
      this.dials++;
      if (this.down) {
        sock.destroy();
        return;
      }
      if (this.silent) {
        sock.on("error", () => {});
        this.held.push(sock);
        return;
      }
      const key = String(req.headers["sec-websocket-key"]);
      const accept = createHash("sha1").update(key + GUID).digest("base64");
      sock.write(
        "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n" +
          `Sec-WebSocket-Accept: ${accept}\r\n\r\n`,
      );
      this.peers.push(new Peer(sock));
    });
  }
  listen(): Promise<void> {
    return new Promise((r) =>
      this.server.listen(0, "127.0.0.1", () => {
        const a = this.server.address();
        this.port = typeof a === "object" && a ? a.port : 0;
        r();
      }),
    );
  }
  close(): void {
    this.server.close();
    this.server.closeAllConnections();
  }
}

function setup(g: Gateway, extra: { breakMs?: number; dialMs?: number; welcomeMs?: number } = {}) {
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
