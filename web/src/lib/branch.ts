/** What of a run's branch is on the Git host, from the counts of its last push. */
import { hostLabel, prsText } from './repos';
import { plural } from './format';

type Repo = { host: 'github' | 'azure_devops'; branch?: string | null; commits?: number | null; unpushed?: boolean };
type RunLike = { repos?: Repo[] } | null | undefined;

/** The commits on the branches of a run, the host that has them, and whether a change waits. */
export function pushed(run: RunLike): { commits: number; host: string; waits: boolean } {
  const repos = (run?.repos ?? []).filter((r) => r.branch);
  const hosts = new Set(repos.filter((r) => (r.commits ?? 0) > 0).map((r) => hostLabel(r.host)));
  return {
    commits: repos.reduce((n, r) => n + (r.commits ?? 0), 0),
    host: hosts.size === 1 ? ([...hosts][0] ?? '') : 'the Git hosts',
    waits: repos.some((r) => r.unpushed),
  };
}

/** "2 commits on GitHub", "not pushed yet", or '' when nothing is known. */
export function pushedText(run: RunLike): string {
  const { commits, host, waits } = pushed(run);
  if (commits === 0) return waits ? 'not pushed yet' : '';
  return `${plural(commits, 'commit')} on ${host}${waits ? ', new changes not pushed yet' : ''}`;
}

/** Where the work of a run is, in sentences: the branch, its commits, its PRs. '' with no branch. */
export function workText(run: RunLike, prs: { number: number; state?: string }[]): string {
  const { commits, host, waits } = pushed(run);
  const branch = run?.repos?.find((r) => r.branch)?.branch;
  const made = prsText(prs);
  const state = prs.every((p) => (p.state ?? 'open') === 'open') ? 'open' : 'on the Git host';
  const pr = made ? `${made} ${prs.length > 1 ? 'are' : 'is'} ${state}.` : 'No PR yet.';
  if (!branch) return made ? pr : '';
  const has =
    commits > 0
      ? `Branch \`${branch}\` has ${plural(commits, 'commit')} on ${host}${waits ? '; newer changes are saved in this thread' : ''}.`
      : waits
        ? `The changes are saved in this thread, and nothing is on ${hostLabel(run?.repos?.[0]?.host ?? 'github')} yet.`
        : '';
  return [has, pr].filter(Boolean).join(' ');
}
