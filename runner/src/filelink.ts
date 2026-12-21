// The pieces of step files over the connection: file_put and file_get, and
// their answers. They are not durable and never enter the spool. After a
// break the unanswered ones go again. See docs/design/step-files.md.

import type { Down, FileData, FileGet, FilePut, FileRef, Up } from "./protocol.ts";

/** The bytes of one piece. */
export const PIECE = 1024 * 1024;
/** Pieces in flight: other frames go between them. */
const WINDOW = 8;

/** The store did not take or give a piece. */
export class StoreError extends Error {}
/** The runner stops, or the node of the new connection has no step files. */
export class LinkClosed extends Error {}

/** What the link needs of the connection. */
export interface Wire {
  knows(op: Down["type"]): boolean;
  sendLive(f: Up): boolean;
  whenReady(): Promise<void>;
}

interface Wait {
  frame: FilePut | FileGet;
  ok: (d: FileRef | FileData) => void;
  fail: (e: Error) => void;
}

export class FileLink {
  private readonly wire: Wire;
  private waits = new Map<string, Wait>();
  private slots: (() => void)[] = [];
  private taken = 0;
  private n = 0;
  private closed = false;
  private redial = false;

  constructor(wire: Wire) {
    this.wire = wire;
  }

  /** Whether the node of this connection takes step files. */
  get on(): boolean {
    return !this.closed && this.wire.knows("file_ref") && this.wire.knows("file_data");
  }

  /** Resolves when one more piece may be read and sent. */
  async room(): Promise<void> {
    await this.acquire();
    this.release();
  }

  private acquire(): Promise<void> {
    if (this.taken < WINDOW) {
      this.taken++;
      return Promise.resolve();
    }
    return new Promise((r) => this.slots.push(r));
  }

  /** The slot goes to the next one that waits. */
  private release(): void {
    const s = this.slots.shift();
    if (s) s();
    else this.taken--;
  }

  /** Stores a piece; its ref. */
  async put(data: Buffer, sealed: boolean): Promise<string> {
    const r = (await this.call({ type: "file_put", call: this.next(), sealed, data: data.toString("base64") })) as FileRef;
    if (r.ref === null) throw new StoreError(r.error ?? "store");
    return r.ref;
  }

  /** A piece; "missing" or "sealed" when it cannot be had. */
  async get(ref: string): Promise<Buffer | "missing" | "sealed"> {
    const r = (await this.call({ type: "file_get", call: this.next(), ref })) as FileData;
    if (r.data !== null) return Buffer.from(r.data, "base64");
    if (r.error === "missing" || r.error === "sealed") return r.error;
    throw new StoreError("the store did not give a saved file");
  }

  onDown(d: FileRef | FileData): void {
    const w = this.waits.get(d.call);
    if (!w || (w.frame.type === "file_put") !== (d.type === "file_ref")) return;
    this.waits.delete(d.call);
    w.ok(d);
  }

  /** The connection broke: what has no answer goes again on the next one. */
  lost(): void {
    if (this.waits.size) this.again();
  }

  /** The runner stops: every call fails. */
  close(): void {
    this.closed = true;
    this.failAll(new LinkClosed("the runner stops"));
  }

  private next(): string {
    return `f${++this.n}`;
  }

  private failAll(e: Error): void {
    for (const w of this.waits.values()) w.fail(e);
    this.waits.clear();
  }

  private async call(frame: FilePut | FileGet): Promise<FileRef | FileData> {
    await this.acquire();
    try {
      if (this.closed) throw new LinkClosed("the runner stops");
      return await new Promise((ok, fail) => {
        this.waits.set(frame.call, { frame, ok, fail });
        if (!this.wire.sendLive(frame)) this.again();
      });
    } finally {
      this.release();
    }
  }

  private again(): void {
    if (this.redial) return;
    this.redial = true;
    this.wire.whenReady().then(
      () => {
        this.redial = false;
        if (!this.on) return this.failAll(new LinkClosed("the node has no step files"));
        for (const w of this.waits.values()) if (!this.wire.sendLive(w.frame)) return this.again();
      },
      (e: Error) => this.failAll(new LinkClosed(e.message)),
    );
  }
}
