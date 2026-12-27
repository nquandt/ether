// The way from the node to the engine. This VM takes no connections: it
// dials the node (`/services`) and keeps that line open. For each connection
// of the sandbox the node writes one JSON line `{"open": "<id>"}`, and this
// program dials `/services/stream/<id>`, which the node joins with the
// sandbox's connection.

import type { Duplex } from "node:stream";

import { dial, Refused } from "../../runner/src/stream.ts";
import type { Way, WsStream } from "../../runner/src/stream.ts";

/** The longest line from the node. */
const LINE_MAX = 64 * 1024;

export interface Open {
  /** The stream's name on the node. */
  open: string;
  /** A published port of a container; none: the Docker API. */
  port?: number;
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

export class Link {
  private readonly way: Way;
  private readonly to: (o: Open) => Promise<Duplex>;
  private readonly log: (s: string) => void;
  private line: WsStream | null = null;
  private ended = false;

  constructor(way: Way, to: (o: Open) => Promise<Duplex>, log = (s: string): void => void process.stderr.write(`ether-services: ${s}\n`)) {
    this.way = way;
    this.to = to;
    this.log = log;
  }

  /** Keeps the line open until `end`; dials again after each break. */
  async run(minMs = 250, maxMs = 5000): Promise<void> {
    let wait = minMs;
    while (!this.ended) {
      try {
        const s = await dial(this.way, "/services");
        if (this.ended) return void s.destroy();
        this.line = s;
        wait = minMs;
        await this.serve(s);
      } catch (e) {
        this.log(`the line to the node: ${(e as Error).message}`);
        if (e instanceof Refused && e.status === 410) return;
      }
      this.line = null;
      if (this.ended) return;
      await new Promise((ok) => setTimeout(ok, wait));
      wait = Math.min(wait * 2, maxMs);
    }
  }

  end(): void {
    this.ended = true;
    this.line?.destroy();
  }

  private serve(s: WsStream): Promise<void> {
    return new Promise((done, fail) => {
      let text = "";
      s.on("data", (b: Buffer) => {
        text += b.toString("utf8");
        for (let i = text.indexOf("\n"); i >= 0; i = text.indexOf("\n")) {
          const l = text.slice(0, i);
          text = text.slice(i + 1);
          if (l.trim()) void this.open(l);
        }
        if (text.length > LINE_MAX) s.destroy(new Error("a line is too long"));
      });
      s.on("end", () => {
        s.end();
        done();
      });
      s.on("error", fail);
    });
  }

  private async open(line: string): Promise<void> {
    try {
      const o = JSON.parse(line) as Open;
      if (typeof o.open !== "string") return;
      // Dialed also when the target fails: its close tells the sandbox.
      const [node, target] = await Promise.allSettled([dial(this.way, `/services/stream/${encodeURIComponent(o.open)}`), this.to(o)]);
      if (node.status === "fulfilled" && target.status === "fulfilled") return join(node.value, target.value);
      if (node.status === "fulfilled") node.value.on("error", () => {}).destroy();
      if (target.status === "fulfilled") target.value.on("error", () => {}).destroy();
      for (const r of [node, target]) if (r.status === "rejected") throw r.reason;
    } catch (e) {
      this.log(`a connection was not opened: ${(e as Error).message}`);
    }
  }
}
