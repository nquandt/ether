import type { Run } from '../api/client';

type KeptRun = Pick<Run, 'state' | 'kept'> & {
  repos?: { name: string; kept?: boolean; pr?: { number: number; state: string } | null }[];
};

/**
 * What the thread says about changes that no push had yet, with the action
 * that ships them; null: nothing waits, or the thread still works.
 */
export function keptText(r: KeptRun): { title: string; why: string; action: string } | null {
  if (!r.kept || !['done', 'failed', 'stopped'].includes(r.state)) return null;
  const repos = (r.repos ?? []).filter((x) => x.kept);
  const open = repos.flatMap((x) => (x.pr?.state === 'open' ? [x.pr] : []));
  const [pr] = open;
  const s = repos.length > 1 ? 's' : '';
  const title = !pr ? 'Changes kept, no PR' : s ? 'Changes kept, not in the PRs' : `Changes kept, not in PR #${pr.number}`;
  const action = !pr ? `Open PR${s}` : open.length === repos.length ? `Update PR${s}` : 'Open and update PRs';
  // With one repository there is no other place that they can be in.
  const where = (r.repos ?? []).length > 1 && repos.length > 0 ? `In ${repos.map((x) => x.name).join(', ')}. ` : '';
  const reason = r.kept.reason ? `${r.kept.reason}. `.replace(/([.!?])\. $/, '$1 ') : '';
  return { title, why: `${reason}${where}The next message goes on from there.`, action };
}
