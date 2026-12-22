import type { Run } from '../api/client';

/**
 * What the thread says about changes that no push had yet, with the action
 * that ships them; null: nothing waits, or the thread still works.
 */
export function keptText(r: Pick<Run, 'state' | 'kept' | 'pr'>): { title: string; why: string; action: string } | null {
  if (!r.kept || !['done', 'failed', 'stopped'].includes(r.state)) return null;
  const pr = r.pr?.state === 'open' ? r.pr : null;
  return {
    title: pr ? `Changes kept, not in PR #${pr.number}` : 'Changes kept, no PR',
    why: `${r.kept.reason ? `${r.kept.reason}. ` : ''}The next message goes on from there.`.replace(/([.!?])\. /, '$1 '),
    action: pr ? 'Update PR' : 'Open PR',
  };
}
