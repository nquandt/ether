/**
 * What a thread made, for its side panel. A pull request is one kind of
 * output; a new kind (a file, an artifact) is one more member of `Output`,
 * one more line in `outputsOf` and one more row in pages/ThreadPanel.tsx.
 */
import type { PrRef, ThreadView } from '../api/client';
import { capital, plural } from './format';
import { hostName } from './host';
import { runChanges, runPrs } from './repos';

export type Tone = 'warn' | 'danger' | 'info' | 'ok' | 'violet' | 'faint';

export type Output =
  | { kind: 'pr'; key: string; title: string; number: number; repo: string; host: string; url: string; branch: string; state: string; tone: Tone; notes: string[] }
  | { kind: 'changes'; key: string; files: number; additions: number; deletions: number };

const CHECKS: Record<PrRef['checks'], string> = {
  none: 'No checks',
  pending: 'Checks running',
  passed: 'Checks passed',
  failed: 'Checks failed',
};

const REVIEW: Record<NonNullable<PrRef['review']>, string | null> = {
  none: null,
  approved: 'Approved',
  changes_requested: 'Changes requested',
};

/** The checks of a PR, with the names of the failed ones. */
export function checksText(pr: Pick<PrRef, 'checks' | 'failed_checks'>): string {
  return CHECKS[pr.checks] + (pr.failed_checks.length > 0 ? `: ${pr.failed_checks.join(', ')}` : '');
}

export function reviewText(pr: Pick<PrRef, 'review'>): string | null {
  return REVIEW[pr.review ?? 'none'];
}

/** The color of the dot of a PR: its checks. */
export function checksTone(checks: PrRef['checks']): Tone {
  return checks === 'failed' ? 'danger' : checks === 'passed' ? 'ok' : checks === 'pending' ? 'info' : 'faint';
}

function prOutput(pr: PrRef): Output {
  const open = pr.state === 'open';
  return {
    kind: 'pr',
    key: pr.url,
    title: pr.title,
    number: pr.number,
    repo: pr.repo ?? '',
    host: pr.host === 'azure_devops' ? 'Azure DevOps' : hostName(pr.url),
    url: pr.url,
    branch: pr.branch,
    state: capital(pr.state),
    // The checks of a merged or closed PR are no news.
    tone: open ? checksTone(pr.checks) : pr.state === 'merged' ? 'violet' : 'faint',
    notes: open ? [checksText(pr), reviewText(pr)].filter((x): x is string => !!x) : [],
  };
}

/**
 * The outputs of a thread: its PRs, then the files that its run changed. The
 * thread keeps the newest PR of each repository, also from an older run; the
 * run's own copy of a PR wins.
 */
export function outputsOf(v: Pick<ThreadView, 'thread' | 'run'>): Output[] {
  const now = runPrs(v.run);
  const seen = new Set(now.map((p) => p.url));
  const prs = [...now, ...(v.thread.prs ?? []).filter((p) => !seen.has(p.url))];
  const c = runChanges(v.run);
  return [
    ...prs.map(prOutput),
    ...(c.files.length > 0 ? [{ kind: 'changes' as const, key: 'changes', files: c.files.length, additions: c.additions, deletions: c.deletions }] : []),
  ];
}

/** The outputs in a few words, for the strip on a phone: "2 PRs", "3 files". */
export function outputsText(outputs: Output[]): string {
  const prs = outputs.filter((o) => o.kind === 'pr').length;
  const files = outputs.reduce((n, o) => n + (o.kind === 'changes' ? o.files : 0), 0);
  return [prs > 0 && plural(prs, 'PR'), files > 0 && plural(files, 'file')].filter(Boolean).join(' · ');
}
