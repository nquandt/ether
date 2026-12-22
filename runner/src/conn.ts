// The connection to the node: one WebSocket to `/runner` on the node's
// sandbox listener. It says hello, replays the unacked spool after each
// (re)connect, and reconnects with backoff (1 s doubling to 15 s). It keeps
// trying while its sandbox lives: after a gateway restart another gateway
// adopts this sandbox and its `welcome` brings the new epoch. `moved` makes
// it dial again at once. So does a jump of the clock: the sandbox was
// suspended and resumed, and the old connection is dead. A break limit (`breakMs`, off by default) ends the
// runner after a break that long.

import { createHash } from "node:crypto";

import { PROTOCOL_VERSIONS } from "./protocol.ts";
import type { CkptPart, Down, DurableNoSeq, Hello, RunnerState, Up } from "./protocol.ts";
import type { Entry, Spool } from "./spool.ts";

/** The bytes of a checkpoint body in one `ckpt` part. */
export const PART_BYTES = 256 * 1024;

export interface ConnOptions {
  url: string;
  /** The runner token, if the sandbox's egress does not add it. */
  token: string | null;
  spool: Spool;
  hello: () => Omit<Hello, "type" | "versions" | "ack" | "state" | "dials">;
  state: () => RunnerState;
  /** Every frame from the node but welcome and ack. */
  onDown: (d: Down) => void;
  /** The connection is gone (the runner reconnects by itself). */
  onLost: () => void;
  /** The runner must end: refused, superseded, or the break was too long. */
  onEnd: (code: number, reason: string) => void;
  backoffMs?: number;
  maxBackoffMs?: number;
  /** End the runner after a break this long; 0: never (the default). */
  breakMs?: number;
  /** A dial that does not open in this time is cut, and the runner dials again. */
  dialMs?: number;
  /** An open connection with no `welcome` in this time is cut likewise. */
  welcomeMs?: number;
  /** A ping each interval; no frame for 3 intervals counts as a break. */
  pingMs?: number;
  /** The wall clock (tests set it). */
  now?: () => number;
  log?: (s: string) => void;
}

/** How often the runner looks at the clock, and the jump that means a suspend. */
const LOOK_MS = 1000;
export const JUMP_MS = 15_000;

/** A checkpoint body as its parts. */
export function parts(seq: number, body: string): CkptPart[] {
  const bytes = Buffer.from(body, "utf8");
  const sha256 = createHash("sha256").update(bytes).digest("hex");
  const n = Math.max(1, Math.ceil(bytes.length / PART_BYTES));
  const out: CkptPart[] = [];
  for (let i = 0; i < n; i++) {
    const data = bytes.subarray(i * PART_BYTES, (i + 1) * PART_BYTES).toString("base64");
    out.push({ type: "ckpt", seq, part: i, parts: n, sha256, data });
  }
  return out;
}

export class Conn {
  private ws: WebSocket | null = null;
  private ready = false;
  private ended = false;
  private backoff: number;
  /** When the connection was lost; null while connected. */
  private lostAt: number | null = Date.now();
  private lastFrame = Date.now();
  /** The dials since the last `welcome`, for the next hello. */
  private dials = { count: 0, unanswered: 0, since: 0 };
  private waiters: { ok: () => void; fail: (e: Error) => void }[] = [];
  private timer: NodeJS.Timeout | null = null;
  private pinger: NodeJS.Timeout | null = null;
  private looker: NodeJS.Timeout | null = null;
  private looked: number;
  /** Runs from the dial to the `welcome`. */
  private dialer: NodeJS.Timeout | null = null;
  /** The run's epoch from the newest `welcome` (version 2), for the next hello. */
  private epoch: number | null = null;
  /** The protocol version of this connection, from `welcome`. */
  private version: number | null = null;
  /** The frame types that the node of this connection knows. */
  private nodeOps: string[] = [];
  private readonly o: Required<Omit<ConnOptions, "token">> & { token: string | null };

  constructor(o: ConnOptions) {
    this.o = {
      backoffMs: 1000,
      maxBackoffMs: 15000,
      breakMs: 0,
      dialMs: 5000,
      welcomeMs: 15000,
      pingMs: 15000,
      now: Date.now,
      log: (s) => process.stderr.write(`ether-runner: ${s}\n`),
      ...o,
    };
    this.backoff = this.o.backoffMs;
    this.looked = this.o.now();
  }

  get connected(): boolean {
    return this.ready;
  }

  /** The epoch the next hello names. */
  get currentEpoch(): number {
    return this.epoch ?? this.o.hello().epoch;
  }

  /** The protocol version of the connection, once welcomed. */
  get protocol(): number | null {
    return this.version;
  }

  /** Whether the node of this connection knows a frame type. */
  knows(op: Down["type"]): boolean {
    return this.nodeOps.includes(op);
  }

  start(): void {
    this.dial();
    this.pinger = setInterval(() => this.heartbeat(), this.o.pingMs);
    this.pinger.unref();
    this.looked = this.o.now();
    this.looker = setInterval(() => this.look(), LOOK_MS);
    this.looker.unref();
  }

  /** Dials again at once if the clock jumped: the sandbox was suspended. */
  look(): void {
    const now = this.o.now();
    const gap = now - this.looked;
    this.looked = now;
    if (gap < JUMP_MS || this.ended) return;
    this.lostAt = null;
    this.lastFrame = Date.now();
    this.lost(`the clock jumped by ${Math.round(gap / 1000)} s (a suspend)`, 0);
  }

  /** Adds a durable frame to the spool and sends it if connected. */
  sendDurable(f: DurableNoSeq): number {
    const e = this.o.spool.add(f);
    if (this.ready) this.sendEntry(e);
    return e.seq;
  }

  /** Adds a checkpoint to the spool and sends it if connected. */
  sendCkpt(body: string): number {
    const e = this.o.spool.addCkpt(body);
    if (this.ready) this.sendEntry(e);
    return e.seq;
  }

  /** Sends a live frame (not durable); false when not connected. */
  sendLive(f: Up): boolean {
    if (!this.ready || !this.ws) return false;
    this.ws.send(JSON.stringify(f));
    return true;
  }

  /** Resolves when connected; fails when the runner ends. */
  whenReady(): Promise<void> {
    if (this.ready) return Promise.resolve();
    if (this.ended) return Promise.reject(new Error("the runner ends"));
    return new Promise((ok, fail) => this.waiters.push({ ok, fail }));
  }

  /** Closes the connection for good. */
  close(): void {
    this.ended = true;
    this.clearTimers();
    const ws = this.ws;
    this.ws = null;
    this.ready = false;
    if (ws) {
      try {
        ws.close();
      } catch {
        // gone already
      }
    }
    for (const w of this.waiters.splice(0)) w.fail(new Error("the runner ends"));
  }

  private clearTimers(): void {
    if (this.timer) clearTimeout(this.timer);
    if (this.pinger) clearInterval(this.pinger);
    if (this.looker) clearInterval(this.looker);
    this.looker = null;
    this.stopDialer();
    this.timer = null;
    this.pinger = null;
  }

  private stopDialer(): void {
    if (this.dialer) clearTimeout(this.dialer);
    this.dialer = null;
  }

  private sendEntry(e: Entry): void {
    if (!this.ws) return;
    if (e.frame) {
      this.ws.send(JSON.stringify(e.frame));
    } else {
      for (const p of parts(e.seq, e.ckpt)) this.ws.send(JSON.stringify(p));
    }
  }

  private dial(): void {
    if (this.ended) return;
    if (this.dials.count++ === 0) this.dials.since = Date.now();
    const headers: Record<string, string> = {};
    if (this.o.token) headers.authorization = `Bearer ${this.o.token}`;
    // Node's WebSocket (undici) takes headers in its init object.
    const init = { headers } as unknown as string[];
    let ws: WebSocket;
    try {
      ws = new WebSocket(this.o.url, init);
    } catch (e) {
      this.lost(`cannot dial ${this.o.url}: ${(e as Error).message}`);
      return;
    }
    this.ws = ws;
    // While a new sandbox's network starts, its proxy takes a connection and
    // answers nothing, and such a connection can stay dead after that. So a
    // dial is short, and the next one follows with no longer wait.
    const limit = (ms: number, what: string): void => {
      this.stopDialer();
      this.dialer = setTimeout(() => {
        if (this.ws !== ws || this.ready) return;
        this.dials.unanswered++;
        this.lost(`${what} in ${ms} ms`, this.o.backoffMs);
      }, ms);
    };
    limit(this.o.dialMs, "no answer to the dial");
    ws.onopen = () => {
      if (this.ws !== ws) return;
      this.lastFrame = Date.now();
      limit(this.o.welcomeMs, "no welcome");
      const hello: Hello = {
        type: "hello",
        versions: [...PROTOCOL_VERSIONS],
        ack: this.o.spool.ack,
        state: this.o.state(),
        ...this.o.hello(),
        epoch: this.currentEpoch,
        dials: {
          count: this.dials.count,
          unanswered: this.dials.unanswered,
          failed: this.dials.count - 1 - this.dials.unanswered,
          ms: Math.max(0, Date.now() - this.dials.since),
        },
      };
      ws.send(JSON.stringify(hello));
    };
    ws.onmessage = (m) => {
      if (this.ws !== ws) return;
      this.lastFrame = Date.now();
      let d: Down;
      try {
        d = JSON.parse(String(m.data)) as Down;
      } catch {
        this.o.log("a frame that is not JSON");
        return;
      }
      this.onFrame(ws, d);
    };
    ws.onclose = () => {
      if (this.ws === ws) this.lost("the connection closed");
    };
    ws.onerror = () => {
      if (this.ws === ws) this.lost("the connection failed");
    };
  }

  private onFrame(ws: WebSocket, d: Down): void {
    switch (d.type) {
      case "welcome": {
        if (!(PROTOCOL_VERSIONS as readonly number[]).includes(d.version)) {
          this.end(2, `the node chose protocol version ${d.version}`);
          return;
        }
        this.version = d.version;
        this.nodeOps = d.ops;
        if (d.epoch !== undefined && d.epoch > this.currentEpoch) {
          this.o.log(`the run moved to epoch ${d.epoch}`);
          this.epoch = d.epoch;
        }
        this.o.spool.ackUpTo(d.ack);
        this.ready = true;
        this.dials = { count: 0, unanswered: 0, since: 0 };
        this.stopDialer();
        this.lostAt = null;
        this.backoff = this.o.backoffMs;
        // Replay what the node has not acked, in order.
        for (const e of this.o.spool.unacked()) this.sendEntry(e);
        for (const w of this.waiters.splice(0)) w.ok();
        return;
      }
      case "ack":
        this.o.spool.ackUpTo(d.seq);
        return;
      case "ping":
        ws.send(JSON.stringify({ type: "pong" }));
        return;
      case "pong":
        return;
      case "refused":
        this.end(2, `the node refused the runner (${d.code}): ${d.reason}`);
        return;
      case "superseded":
        this.end(3, "a newer connection of this run replaced this one");
        return;
      case "moved":
        // Dial the stable name again; the next gateway serves the run.
        this.lost("the gateway moved the run", Math.max(0, d.after_ms));
        return;
      default:
        this.o.onDown(d);
    }
  }

  private end(code: number, reason: string): void {
    this.close();
    this.o.onEnd(code, reason);
  }

  private heartbeat(): void {
    if (!this.ready || !this.ws) return;
    if (Date.now() - this.lastFrame > 3 * this.o.pingMs) {
      this.lost("no frame from the node");
      return;
    }
    this.ws.send(JSON.stringify({ type: "ping" }));
  }

  private lost(reason: string, after?: number): void {
    const ws = this.ws;
    this.ws = null;
    const was = this.ready;
    this.ready = false;
    this.stopDialer();
    if (ws) {
      ws.onopen = null;
      ws.onmessage = null;
      ws.onclose = null;
      ws.onerror = null;
      try {
        ws.close();
      } catch {
        // gone already
      }
    }
    if (this.ended) return;
    if (was) {
      this.o.log(`${reason}; reconnecting`);
      this.o.onLost();
    } else {
      this.o.log(`${reason}; dialing again`);
    }
    const now = Date.now();
    if (this.lostAt === null) this.lostAt = now;
    if (this.o.breakMs > 0 && now - this.lostAt > this.o.breakMs) {
      this.end(4, `no connection to the node for ${Math.round((now - this.lostAt) / 1000)} s`);
      return;
    }
    let wait: number;
    if (after !== undefined) {
      // `moved` or a dial cut by its limit: this wait, and the backoff
      // starts over.
      wait = after;
      this.backoff = this.o.backoffMs;
    } else {
      wait = this.backoff;
      this.backoff = Math.min(this.backoff * 2, this.o.maxBackoffMs);
    }
    if (this.timer) clearTimeout(this.timer);
    this.timer = setTimeout(() => {
      this.timer = null;
      this.dial();
    }, wait);
  }
}
