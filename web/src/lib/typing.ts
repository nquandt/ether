import { useEffect, useRef } from 'react';
import { api } from '../api/client';
import type { components } from '../api/schema';

export type Typing = components['schemas']['Typing'];

/** Text for this long, before the node hears of it. */
export const TYPING_DELAY_MS = 300;
/** The node keeps a sandbox about this long; a later key says it again. */
export const TYPING_WINDOW_MS = 120_000;

/**
 * Tells the node once that a person begins to write, so that the sandbox of
 * the message can start. Not for each key: again only when the message goes
 * to another place, or when the sandbox of the last time is gone.
 */
export class TypingHint {
  private timer: ReturnType<typeof setTimeout> | undefined;
  private waits: string | undefined;
  private told: { key: string; at: number } | undefined;

  constructor(private tell: (t: Typing) => void) {}

  /** The text now, and where its message goes; null: no sandbox can start. */
  change(text: string, to: Typing | null) {
    if (!to) this.told = undefined;
    const key = to && text.trim() ? JSON.stringify(to) : undefined;
    const known = key === this.told?.key && Date.now() - (this.told?.at ?? 0) < TYPING_WINDOW_MS;
    const next = known ? undefined : key;
    if (next === this.waits) return;
    this.stop();
    if (!to || !next) return;
    this.waits = next;
    this.timer = setTimeout(() => {
      this.waits = undefined;
      this.told = { key: next, at: Date.now() };
      this.tell(to);
    }, TYPING_DELAY_MS);
  }

  stop() {
    clearTimeout(this.timer);
    this.waits = undefined;
  }
}

/** Nothing waits for the answer, and an older node has no such path. */
function tellNode(body: Typing) {
  api.POST('/typing', { body }).catch(() => undefined);
}

/** The hint for one text field. */
export function useTyping(text: string, to: Typing | null) {
  const hint = useRef<TypingHint>(null);
  hint.current ??= new TypingHint(tellNode);
  useEffect(() => hint.current?.change(text, to));
  useEffect(() => () => hint.current?.stop(), []);
}
