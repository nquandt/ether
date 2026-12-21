// What a list shows when its data is not there: a loading line, or the error
// of its query. A list that has data (from the cache, or an earlier answer)
// shows the data, also when a later fetch failed: the banner tells when no
// node answers, and the next answer replaces the data.

export type LoadState = 'loading' | 'error' | null;

export function loadState(q: { data?: unknown; isPending: boolean; error: unknown }): LoadState {
  if (q.data !== undefined) return null;
  if (q.error) return 'error';
  return q.isPending ? 'loading' : null;
}
