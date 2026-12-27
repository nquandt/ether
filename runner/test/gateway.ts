// A gateway for tests: a minimal WebSocket server that the test drives frame
// by frame.

import { createHash } from "node:crypto";
import { createServer } from "node:http";
import type { Server } from "node:http";
import type { Socket } from "node:net";

import type { Down, Up } from "../src/protocol.ts";

const GUID = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";

/** A queue whose `next` waits for the next item. */
export class Queue<T> {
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
export class Peer {
  readonly frames = new Queue<Up>();
  private buf = Buffer.alloc(0);
  readonly sock: Socket;
  private first: ((p: Peer) => void) | null;
  /** `first` gets this peer with its first frame. */
  constructor(sock: Socket, first: (p: Peer) => void) {
    this.sock = sock;
    this.first = first;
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
      if (op === 1) {
        this.frames.push(JSON.parse(data.toString("utf8")) as Up);
        this.first?.(this);
        this.first = null;
      }
      if (op === 8) this.sock.end();
    }
  }
}

/** The gateway: each dial is refused (down) or accepted as a Peer. */
export class Gateway {
  /** The peers that said hello. When a dial is slow, the runner dials again
   * beside it and says hello only on the one that opens first. */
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
      new Peer(sock, (p) => this.peers.push(p));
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
