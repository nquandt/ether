import { useMemo, useSyncExternalStore } from 'react';
import { ApiError, errorText, isOffline } from '../api/client';
import { reach } from './reach';

/**
 * The messages that a person wrote in a thread while no node answered. They
 * wait in this browser (localStorage, one list per person and deployment)
 * and are sent in order when a node answers again (design row 10: "A message
 * written offline waits on the device and sends when the device is online").
 *
 * Each message has a client ID. The server saves a message one time per
 * client ID and thread, so a message is sent again without harm after a lost
 * answer.
 */
export type Queued = {
  /** The client ID: the key here and on the server. */
  cid: string;
  space: string;
  thread: string;
  text: string;
  created: number;
  /** Set when the node refused the message; it is not sent again. */
  error?: string;
};

export type QueuedView = Queued & { state: 'waiting' | 'sending' | 'failed' };

/** The part of `Storage` that the queue uses. */
export type KV = Pick<Storage, 'getItem' | 'setItem' | 'removeItem'>;

export type Send = (q: Queued) => Promise<void>;

export const MAX_CID = 64;

export function newCid(): string {
  return typeof crypto !== 'undefined' && 'randomUUID' in crypto
    ? crypto.randomUUID()
    : `c-${Date.now().toString(36)}-${Math.random().toString(36).slice(2)}`;
}

/** What a refused message says, in the words of the thread. */
export function refusalText(e: unknown): string {
  if (e instanceof ApiError) {
    if (e.status === 404) return 'The thread is gone.';
    if (e.status === 403) return 'You can no longer write in this thread.';
  }
  return errorText(e);
}

export class Outbox {
  private key: string | null = null;
  private items: Queued[] = [];
  /** Client IDs on their way now; not kept, so a reload sends them again. */
  private sending = new Set<string>();
  /** Client IDs that the person edits now: the queue waits for them. */
  private held = new Set<string>();
  private snap: QueuedView[] = [];
  private subs = new Set<() => void>();
  private running: Promise<void> | null = null;
  private again = false;

  constructor(
    private kv: KV | null,
    /** Posts one message; set by main.tsx. */
    public send: Send = () => Promise.reject(new Error('no sender')),
    /** Whether a node answers now. */
    public canSend: () => boolean = () => true,
    private makeId: () => string = newCid,
    private now: () => number = Date.now,
  ) {}

  /** Opens the queue of a person in a deployment, and sends what waits. */
  open(deployment: string, person: string): void {
    const key = `ether-outbox:${deployment}:${person}`;
    if (key === this.key) return;
    this.key = key;
    this.sending.clear();
    this.held.clear();
    this.reload();
    void this.flush();
  }

  /** Reads the list again (another tab changed it). */
  reload(): void {
    this.items = this.load();
    this.changed();
  }

  /** The messages of a thread, oldest first. */
  snapshot(): QueuedView[] {
    return this.snap;
  }

  subscribe = (cb: () => void): (() => void) => {
    this.subs.add(cb);
    return () => this.subs.delete(cb);
  };

  /** Puts a message at the end of the queue and sends it if it can. */
  add(space: string, thread: string, text: string): Queued {
    const q: Queued = { cid: this.makeId().slice(0, MAX_CID), space, thread, text, created: this.now() };
    this.update((items) => [...items, q]);
    void this.flush();
    return q;
  }

  /** Changes the text of a waiting message; false once it is on its way. */
  edit(cid: string, text: string): boolean {
    const t = text.trim();
    const q = this.items.find((i) => i.cid === cid);
    if (!t || !q || q.error || this.sending.has(cid)) return false;
    this.update((items) => items.map((i) => (i.cid === cid ? { ...i, text: t } : i)));
    return true;
  }

  /** Takes a message out (remove, or discard after an error); false while on its way. */
  remove(cid: string): boolean {
    if (this.sending.has(cid)) return false;
    this.held.delete(cid);
    this.update((items) => items.filter((i) => i.cid !== cid));
    void this.flush();
    return true;
  }

  /** The person edits this message: it and the messages after it wait. */
  hold(cid: string): boolean {
    if (this.sending.has(cid)) return false;
    this.held.add(cid);
    return true;
  }

  release(cid: string): void {
    if (this.held.delete(cid)) void this.flush();
  }

  /**
   * Sends the waiting messages in order, one at a time. With no answer, the
   * message waits again and sending stops until the next call. A refusal
   * from the node marks the message as failed; the next ones still go.
   */
  flush(): Promise<void> {
    if (this.running) {
      this.again = true;
      return this.running;
    }
    this.running = (async () => {
      do {
        this.again = false;
        await this.drain();
      } while (this.again);
    })().finally(() => {
      this.running = null;
    });
    return this.running;
  }

  private async drain(): Promise<void> {
    for (;;) {
      if (!this.key || !this.canSend()) return;
      this.items = this.load();
      const next = this.items.find((i) => !i.error);
      if (!next || this.held.has(next.cid)) return;
      this.sending.add(next.cid);
      this.changed();
      try {
        await this.send(next);
        this.sending.delete(next.cid);
        this.update((items) => items.filter((i) => i.cid !== next.cid));
      } catch (e) {
        this.sending.delete(next.cid);
        if (isOffline(e) || !(e instanceof ApiError) || e.status === 401) {
          // No answer, or the sign-in ran out: it waits for the next time
          // a node answers.
          this.changed();
          return;
        }
        const error = refusalText(e);
        this.update((items) => items.map((i) => (i.cid === next.cid ? { ...i, error } : i)));
      }
    }
  }

  private load(): Queued[] {
    if (!this.key || !this.kv) return this.key ? this.items : [];
    try {
      const v: unknown = JSON.parse(this.kv.getItem(this.key) ?? '[]');
      return Array.isArray(v) ? (v as Queued[]) : [];
    } catch {
      return [];
    }
  }

  /** Read, change, write: another tab may have changed the list. */
  private update(fn: (items: Queued[]) => Queued[]): void {
    this.items = fn(this.load());
    if (this.key && this.kv) {
      if (this.items.length) this.kv.setItem(this.key, JSON.stringify(this.items));
      else this.kv.removeItem(this.key);
    }
    this.changed();
  }

  private changed(): void {
    this.snap = this.items.map((i) => ({
      ...i,
      state: i.error ? 'failed' : this.sending.has(i.cid) ? 'sending' : 'waiting',
    }));
    for (const s of this.subs) s();
  }
}

/** The app's one queue; main.tsx gives it its sender, the shell opens it. */
export const outbox = new Outbox(
  typeof window !== 'undefined' ? window.localStorage : null,
  undefined,
  () => reach.get() === 'live',
);

/** The queued messages of a thread, minus those the thread already has. */
export function useQueued(space: string, thread: string, sent: Iterable<string | null | undefined>): QueuedView[] {
  const all = useSyncExternalStore(outbox.subscribe, () => outbox.snapshot());
  const seen = useMemo(() => new Set(sent), [sent]);
  return useMemo(
    () => all.filter((q) => q.space === space && q.thread === thread && !seen.has(q.cid)),
    [all, space, thread, seen],
  );
}
