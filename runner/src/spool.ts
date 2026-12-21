// The durable spool of unacked frames: events, tool calls and checkpoints.
// One JSON line per entry in <dir>/spool.jsonl, and the last ack in
// <dir>/ack. An entry leaves the spool only when the node acks it; after a
// reconnect the runner replays what is left. When the unacked bytes reach
// the cap, the spool is full and the runner pauses the harness until acks
// free room.

import { appendFileSync, existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";

import type { Durable, DurableNoSeq } from "./protocol.ts";

export const DEFAULT_CAP = 64 * 1024 * 1024;

export type Entry =
  | { seq: number; frame: Durable; ckpt?: undefined }
  /** A checkpoint: its body (the checkpoint JSON), sent in parts. */
  | { seq: number; ckpt: string; frame?: undefined };

interface Held {
  entry: Entry;
  bytes: number;
}

export class Spool {
  readonly cap: number;
  private readonly file: string;
  private readonly ackFile: string;
  private held: Held[] = [];
  private acked = 0;
  private last = 0;
  private bytes = 0;
  /** Bytes of acked entries still in the file. */
  private dead = 0;
  private roomWaiters: (() => void)[] = [];

  constructor(dir: string, cap = DEFAULT_CAP) {
    mkdirSync(dir, { recursive: true });
    this.cap = cap;
    this.file = join(dir, "spool.jsonl");
    this.ackFile = join(dir, "ack");
    this.load();
  }

  private load(): void {
    if (existsSync(this.ackFile)) this.acked = Number(readFileSync(this.ackFile, "utf8").trim()) || 0;
    this.last = this.acked;
    if (!existsSync(this.file)) return;
    for (const line of readFileSync(this.file, "utf8").split("\n")) {
      if (!line.trim()) continue;
      let entry: Entry;
      try {
        entry = JSON.parse(line) as Entry;
      } catch {
        // A line cut short by a crash: the entry was never sent.
        continue;
      }
      const bytes = Buffer.byteLength(line) + 1;
      this.last = Math.max(this.last, entry.seq);
      if (entry.seq <= this.acked) {
        this.dead += bytes;
        continue;
      }
      this.held.push({ entry, bytes });
      this.bytes += bytes;
    }
  }

  /** The last ack from the node (0: none). */
  get ack(): number {
    return this.acked;
  }

  /** The unacked bytes. */
  get size(): number {
    return this.bytes;
  }

  get full(): boolean {
    return this.bytes >= this.cap;
  }

  /** The unacked entries, oldest first. */
  unacked(): Entry[] {
    return this.held.map((h) => h.entry);
  }

  /** Adds a frame with the next sequence. */
  add(f: DurableNoSeq): Entry {
    const seq = ++this.last;
    return this.put({ seq, frame: { ...f, seq } as Durable });
  }

  /** Adds a checkpoint body with the next sequence. */
  addCkpt(body: string): Entry {
    const seq = ++this.last;
    return this.put({ seq, ckpt: body });
  }

  private put(entry: Entry): Entry {
    const line = JSON.stringify(entry) + "\n";
    appendFileSync(this.file, line);
    const bytes = Buffer.byteLength(line);
    this.held.push({ entry, bytes });
    this.bytes += bytes;
    return entry;
  }

  /** The node acked everything up to `seq`. */
  ackUpTo(seq: number): void {
    if (seq <= this.acked) return;
    this.acked = seq;
    while (this.held.length && this.held[0].entry.seq <= seq) {
      const h = this.held.shift()!;
      this.bytes -= h.bytes;
      this.dead += h.bytes;
    }
    writeFileSync(this.ackFile, String(seq));
    if (this.held.length === 0) {
      writeFileSync(this.file, "");
      this.dead = 0;
    } else if (this.dead > 4 * 1024 * 1024 && this.dead > this.bytes) {
      writeFileSync(this.file, this.held.map((h) => JSON.stringify(h.entry) + "\n").join(""));
      this.dead = 0;
    }
    if (!this.full) {
      const w = this.roomWaiters;
      this.roomWaiters = [];
      for (const f of w) f();
    }
  }

  /** Resolves when the spool is not full. */
  room(): Promise<void> {
    if (!this.full) return Promise.resolve();
    return new Promise((r) => this.roomWaiters.push(r));
  }
}
