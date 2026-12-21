import type { Run } from '../api/client';

/**
 * The live line of a run: while it is queued, why no node takes it (the
 * reason that the leader of its space writes, for example "Waiting for a
 * node with: label gpu"); else what it does now.
 */
export function liveText(r: Pick<Run, 'state' | 'activity' | 'waiting'>): string {
  if (r.state === 'queued') return r.waiting || r.activity || 'Waiting for a free sandbox';
  return r.activity || 'Working';
}
