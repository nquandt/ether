/** A closed stream is opened again after this time. */
export const REOPEN_MS = 5_000;

/** What `keepStream` uses of an `EventSource`; tests pass their own. */
export type Stream = {
  readyState: number;
  addEventListener: (type: string, fn: (e: Event) => void) => void;
  close: () => void;
};

const CLOSED = 2;

/**
 * Keeps an event stream open until the returned function is called.
 *
 * A browser connects again by itself after a lost connection, but gives up
 * when the answer is an error: a proxy in front of a node that restarts. Then
 * this opens a new stream. `lost` runs once for each loss, not at each try.
 */
export function keepStream(
  make: () => Stream,
  h: { on: Record<string, (data: string) => void>; open: () => void; lost: (closed: boolean) => void },
): () => void {
  let es: Stream;
  let timer: ReturnType<typeof setTimeout> | undefined;
  let lost = false;
  const start = () => {
    const s = (es = make());
    for (const [type, fn] of Object.entries(h.on)) {
      s.addEventListener(type, (e) => fn(String((e as MessageEvent).data)));
    }
    s.addEventListener('open', () => {
      lost = false;
      h.open();
    });
    s.addEventListener('error', () => {
      const closed = s.readyState === CLOSED;
      if (!lost || closed) h.lost(closed);
      lost = true;
      if (closed) timer = setTimeout(start, REOPEN_MS);
    });
  };
  start();
  return () => {
    clearTimeout(timer);
    es.close();
  };
}
