// The way out of a sandbox with an egress proxy. The sandbox reaches only
// its egress proxy (ETHER_EGRESS_PROXY, `http://host:port`); the proxy takes
// a plain HTTP request with the target in its Host header, checks the route
// against the sandbox's policy and adds the policy's headers (the runner
// token, so none is in the sandbox).
//
// Node's WebSocket cannot set the Host header, so the runner dials this
// relay on loopback instead: the relay puts the node's address in the Host
// line of each request head and pipes the connection to the proxy.

import { connect, createServer } from "node:net";
import type { Server, Socket } from "node:net";

/** The largest request head the relay reads. */
const HEAD_MAX = 64 * 1024;

/** The head with its Host line set to `authority`. */
export function withHost(head: string, authority: string): string {
  const lines = head.split("\r\n");
  const out = [lines[0]];
  for (const l of lines.slice(1)) {
    if (/^host\s*:/i.test(l)) continue;
    out.push(l);
  }
  out.splice(1, 0, `Host: ${authority}`);
  return out.join("\r\n");
}

export class Relay {
  private server: Server | null = null;
  private socks = new Set<Socket>();
  port = 0;
  private readonly proxy: URL;
  private readonly authority: string;

  /** `proxy` is ETHER_EGRESS_PROXY; `authority` is the node's `host:port`. */
  constructor(proxy: string, authority: string) {
    this.proxy = new URL(proxy);
    this.authority = authority;
  }

  listen(): Promise<void> {
    return new Promise((resolve, reject) => {
      const s = createServer((c) => this.serve(c));
      s.on("error", reject);
      s.listen(0, "127.0.0.1", () => {
        const a = s.address();
        this.port = typeof a === "object" && a ? a.port : 0;
        this.server = s;
        resolve();
      });
    });
  }

  close(): void {
    this.server?.close();
    for (const c of this.socks) c.destroy();
    this.socks.clear();
  }

  private serve(c: Socket): void {
    this.socks.add(c);
    c.on("close", () => this.socks.delete(c));
    c.on("error", () => c.destroy());
    let buf = Buffer.alloc(0);
    const onData = (b: Buffer): void => {
      buf = Buffer.concat([buf, b]);
      const end = buf.indexOf("\r\n\r\n");
      if (end < 0) {
        if (buf.length > HEAD_MAX) c.destroy();
        return;
      }
      c.off("data", onData);
      c.pause();
      const head = withHost(buf.subarray(0, end).toString("latin1"), this.authority);
      const rest = buf.subarray(end + 4);
      const up = connect(Number(this.proxy.port || 80), this.proxy.hostname, () => {
        up.write(Buffer.from(`${head}\r\n\r\n`, "latin1"));
        if (rest.length) up.write(rest);
        c.pipe(up);
        up.pipe(c);
        c.resume();
      });
      this.socks.add(up);
      up.on("close", () => {
        this.socks.delete(up);
        c.destroy();
      });
      up.on("error", () => c.destroy());
      c.on("close", () => up.destroy());
    };
    c.on("data", onData);
  }
}
