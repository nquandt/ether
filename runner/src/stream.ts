// A byte stream over one WebSocket: how the Docker client in a sandbox and
// the engine in its services VM reach each other. Both dial the node, which
// joins the two (neither VM takes a connection from outside).
//
// Node's own WebSocket cannot make the other side wait, so a large copy
// would fill the memory. This one is a Duplex on the socket of the upgrade:
// a slow reader stops the socket, and a full socket stops the writer. The
// bytes are binary messages. A side that ends its half (as `docker exec -i`
// does) says so with a text message, and still reads: after a close frame a
// WebSocket carries nothing more. A connection that closes before that text
// was cut.

import { createHash, randomBytes } from "node:crypto";
import { request } from "node:http";
import { request as requestTls } from "node:https";
import type { Socket } from "node:net";
import { Duplex } from "node:stream";

const GUID = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";
/** The bytes of one message. */
const PART = 64 * 1024;
/** The largest frame taken. */
const FRAME_MAX = 16 * 1024 * 1024;
const TEXT = 1;
const BINARY = 2;
const CLOSE = 8;
const PING = 9;
const PONG = 10;
/** What a side sends at the end of its half. */
const END = "end";

/** One frame; `mask` is for the side that dialed. */
export function frame(op: number, body: Buffer, mask: boolean): Buffer {
  const n = body.length;
  const long = n < 126 ? 0 : n < 65536 ? 2 : 8;
  const head = Buffer.alloc(2 + long + (mask ? 4 : 0));
  head[0] = 0x80 | op;
  head[1] = (mask ? 0x80 : 0) | (long === 0 ? n : long === 2 ? 126 : 127);
  if (long === 2) head.writeUInt16BE(n, 2);
  if (long === 8) head.writeBigUInt64BE(BigInt(n), 2);
  if (!mask) return Buffer.concat([head, body]);
  const key = randomBytes(4);
  key.copy(head, 2 + long);
  const out = Buffer.concat([head, body]);
  xor(out.subarray(head.length), key);
  return out;
}

function xor(b: Buffer, key: Buffer): void {
  for (let i = 0; i < b.length; i++) b[i] ^= key[i & 3];
}

export class WsStream extends Duplex {
  private readonly sock: Socket;
  private readonly mask: boolean;
  private buf: Buffer;
  /** The other side has ended its half. */
  private over = false;
  /** The socket is closed. */
  private closed_ = false;
  /** The reader is full: `buf` can hold whole frames. */
  private full = false;

  /** `first` is what came with the upgrade; `mask`: this side dialed. */
  constructor(sock: Socket, first: Buffer, mask: boolean) {
    super({ allowHalfOpen: true });
    this.sock = sock;
    this.mask = mask;
    this.buf = first;
    sock.setNoDelay(true);
    sock.on("data", (b: Buffer) => {
      this.buf = this.buf.length ? Buffer.concat([this.buf, b]) : b;
      this.unpack();
    });
    sock.on("error", (e) => this.destroy(e));
    sock.on("close", () => {
      this.closed_ = true;
      this.settle();
    });
    if (first.length) queueMicrotask(() => this.unpack());
  }

  /** Hands on the whole frames of `buf`; false: the reader is full. */
  private unpack(): boolean {
    this.full = false;
    while (!this.destroyed && !this.over) {
      const b = this.buf;
      if (b.length < 2) return true;
      const op = b[0] & 15;
      const masked = (b[1] & 0x80) !== 0;
      let n = b[1] & 127;
      let at = 2;
      if (n === 126) {
        if (b.length < 4) return true;
        n = b.readUInt16BE(2);
        at = 4;
      } else if (n === 127) {
        if (b.length < 10) return true;
        const big = b.readBigUInt64BE(2);
        if (big > BigInt(FRAME_MAX)) return this.fail("a frame is too large");
        n = Number(big);
        at = 10;
      }
      if (n > FRAME_MAX) return this.fail("a frame is too large");
      const end = at + (masked ? 4 : 0) + n;
      if (b.length < end) return true;
      const body = b.subarray(end - n, end);
      if (masked) xor(body, Buffer.from(b.subarray(at, at + 4)));
      this.buf = b.subarray(end);
      if (op === CLOSE) return this.fail("the connection was cut");
      if (op === TEXT) {
        this.over = true;
        this.push(null);
        this.sock.resume();
      } else if (op === PING) this.sock.write(frame(PONG, body, this.mask));
      else if (op <= BINARY && n && !this.push(body)) {
        this.sock.pause();
        this.full = true;
        return false;
      }
    }
    return true;
  }

  /** After the socket closed: what came before goes to the reader first. */
  private settle(): void {
    if (!this.closed_ || this.full || this.readableLength) return;
    if (!this.over) this.destroy(new Error("the connection was cut"));
    else if (!this.writableEnded) this.destroy();
  }

  private fail(why: string): boolean {
    this.destroy(new Error(why));
    return true;
  }

  /** A `destroy` drops what the reader has not taken: it waits for the last of it. */
  override read(n?: number): unknown {
    const b = super.read(n) as unknown;
    if (this.closed_ && !this.destroyed) queueMicrotask(() => this.settle());
    return b;
  }

  override _read(): void {
    if (!this.unpack()) return;
    this.sock.resume();
    this.settle();
  }

  override _write(b: Buffer, _enc: string, done: (e?: Error | null) => void): void {
    let ok = true;
    for (let i = 0; i < b.length; i += PART) ok = this.sock.write(frame(BINARY, b.subarray(i, i + PART), this.mask));
    if (ok) return done();
    const go = (): void => {
      this.sock.off("drain", go);
      this.sock.off("close", go);
      done();
    };
    this.sock.on("drain", go);
    this.sock.on("close", go);
  }

  override _final(done: (e?: Error | null) => void): void {
    this.sock.write(frame(TEXT, Buffer.from(END), this.mask), () => done());
  }

  override _destroy(e: Error | null, done: (e?: Error | null) => void): void {
    // After a good end on both sides the last bytes still go out.
    if (e || !this.writableFinished) this.sock.destroy();
    else this.sock.end(frame(CLOSE, Buffer.from([0x03, 0xe8]), this.mask));
    done(e);
  }
}

/** The value of `Sec-WebSocket-Accept` for a key. */
export function accept(key: string): string {
  return createHash("sha1").update(key + GUID).digest("base64");
}

/** Joins two streams: each end and each failure goes on to the other. */
export function join(a: Duplex, b: Duplex): void {
  a.on("error", () => b.destroy());
  b.on("error", () => a.destroy());
  a.on("close", () => b.destroyed || a.readableEnded || b.destroy());
  b.on("close", () => a.destroyed || b.readableEnded || a.destroy());
  a.pipe(b);
  b.pipe(a);
}

/** How to reach the node. */
export interface Way {
  /** The node's address: `ws://host:port` or `wss://host`. */
  url: string;
  /** The egress proxy of the VM (`http://host:port`), which adds the token. */
  proxy: string | null;
  /** The token, only where the egress does not add it. */
  token: string | null;
}

/** The node said no; `status` is its HTTP answer. */
export class Refused extends Error {
  readonly status: number;
  constructor(status: number, text: string) {
    super(text || `HTTP ${status}`);
    this.status = status;
  }
}

/** Opens a stream to `path` on the node. */
export function dial(way: Way, path: string, timeoutMs = 15_000): Promise<WsStream> {
  const u = new URL(way.url);
  const tls = u.protocol === "wss:" || u.protocol === "https:";
  const to = way.proxy ? new URL(way.proxy) : u;
  const key = randomBytes(16).toString("base64");
  return new Promise((resolve, reject) => {
    const req = (tls && !way.proxy ? requestTls : request)({
      host: to.hostname,
      port: Number(to.port || (tls && !way.proxy ? 443 : 80)),
      path,
      headers: {
        host: u.host,
        connection: "Upgrade",
        upgrade: "websocket",
        "sec-websocket-version": "13",
        "sec-websocket-key": key,
        ...(way.token ? { authorization: `Bearer ${way.token}` } : {}),
      },
    });
    const timer = setTimeout(() => req.destroy(new Error("the node did not answer")), timeoutMs);
    req.on("upgrade", (res, sock, first) => {
      clearTimeout(timer);
      if (res.headers["sec-websocket-accept"] !== accept(key)) {
        sock.destroy();
        return reject(new Error("not a WebSocket answer"));
      }
      resolve(new WsStream(sock as Socket, first, true));
    });
    req.on("response", (res) => {
      clearTimeout(timer);
      let text = "";
      res.setEncoding("utf8");
      res.on("data", (s: string) => (text = (text + s).slice(0, 2000)));
      res.on("end", () => reject(new Refused(res.statusCode ?? 0, text.trim())));
      res.on("error", reject);
    });
    req.on("error", (e) => {
      clearTimeout(timer);
      reject(e);
    });
    req.end();
  });
}
