// The connection to the node: one WebSocket to `/runner` on the node's
// sandbox listener. It says hello, replays the unacked spool after each
// (re)connect, and reconnects with backoff (1 s doubling to 15 s). A break
// longer than the limit (60 s) ends the runner: the run resumes from the
// store, in a new sandbox.

import { createHash } from "node:crypto";

import { PROTOCOL_VERSION } from "./protocol.ts";
import type { CkptPart, Down, DurableNoSeq, Hello, RunnerState, Up } from "./protocol.ts";
import type { Entry, Spool } from "./spool.ts";

/** The bytes of a checkpoint body in one `ckpt` part. */
export const PART_BYTES = 256 * 1024;

export interface ConnOptions {
  url: string;
  /** The runner token, if the sandbox's egress does not add it. */
  token: string | null;
  spool: Spool;
  hello: () => Omit<Hello, "type" | "versions" | "ack" | "state">;
  state: () => RunnerState;
  /** Every frame from the node but welcome and ack. */
  onDown: (d: Down) => void;
  /** The connection is gone (the runner reconnects by itself). */
  onLost: () => void;
  /** The runner must end: refused, superseded, or the break was too long. */
  onEnd: (code: number, reason: string) => void;
  backoffMs?: number;
  maxBackoffMs?: number;
  breakMs?: number;
  /** A ping each interval; no frame for 3 intervals counts as a break. */
  pingMs?: number;
  log?: (s: string) => void;
}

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
  private waiters: { ok: () => void; fail: (e: Error) => void }[] = [];
  private timer: NodeJS.Timeout | null = null;
  private pinger: NodeJS.Timeout | null = null;
  private readonly o: Required<Omit<ConnOptions, "token">> & { token: string | null };

  constructor(o: ConnOptions) {
    this.o = {
      backoffMs: 1000,
      maxBackoffMs: 15000,
      breakMs: 60000,
      pingMs: 15000,
      log: (s) => process.stderr.write(`ether-runner: ${s}\n`),
      ...o,
    };
    this.backoff = this.o.backoffMs;
  }

  get connected(): boolean {
    return this.ready;
  }

  start(): void {
    this.dial();
    this.pinger = setInterval(() => this.heartbeat(), this.o.pingMs);
    this.pinger.unref();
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
    this.timer = null;
    this.pinger = null;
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
    ws.onopen = () => {
      if (this.ws !== ws) return;
      this.lastFrame = Date.now();
      const hello: Hello = {
        type: "hello",
        versions: [PROTOCOL_VERSION],
        ack: this.o.spool.ack,
        state: this.o.state(),
        ...this.o.hello(),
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
        if (d.version !== PROTOCOL_VERSION) {
          this.end(2, `the node chose protocol version ${d.version}`);
          return;
        }
        this.o.spool.ackUpTo(d.ack);
        this.ready = true;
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

  private lost(reason: string): void {
    const ws = this.ws;
    this.ws = null;
    const was = this.ready;
    this.ready = false;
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
    }
    const now = Date.now();
    if (this.lostAt === null) this.lostAt = now;
    if (now - this.lostAt > this.o.breakMs) {
      this.end(4, `no connection to the node for ${Math.round((now - this.lostAt) / 1000)} s`);
      return;
    }
    const wait = this.backoff;
    this.backoff = Math.min(this.backoff * 2, this.o.maxBackoffMs);
    this.timer = setTimeout(() => {
      this.timer = null;
      this.dial();
    }, wait);
  }
}
