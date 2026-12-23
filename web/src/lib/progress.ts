/** How far work is, in the few words of a row: "step 6 of ~9", "CI 3 of 5". */

import { prsText } from './repos';

/** The fields of a thread in a list that say how far its newest run is. An older server sends none. */
export type Progress = {
  run_number?: number | null;
  step?: number | null;
  plan_size?: number | null;
  plan_done?: number | null;
  question?: string | null;
};

type Counts = { passed: number; failed: number; running: number; total: number };
export type RowPr = {
  number: number;
  checks: string;
  state?: string;
  review?: string | null;
  failed_checks?: string[];
  check_counts?: Counts | null;
};

/** The PRs that a person can still merge. An older server does not say the state. */
export function openPrs<P extends { state?: string }>(prs: readonly P[] | null | undefined): P[] {
  return (prs ?? []).filter((p) => (p.state ?? 'open') === 'open');
}

/**
 * The step of a run. With a plan it is the item that the run works on; the
 * plan can change, so the size has a "~". Without a plan it is the count of
 * steps so far.
 */
export function stepText(p: Progress): string {
  if (p.plan_size) return `step ${Math.min((p.plan_done ?? 0) + 1, p.plan_size)} of ~${p.plan_size}`;
  return p.step ? `step ${p.step}` : '';
}

/** How many checks ended, while some still run: "CI 3 of 5". '' when none runs. */
export function ciText(prs: readonly RowPr[] | null | undefined): string {
  const waits = openPrs(prs).filter((p) => p.checks === 'pending');
  if (waits.length === 0) return '';
  const counts = waits.map((p) => p.check_counts);
  if (counts.some((c) => !c)) return 'CI runs';
  const total = counts.reduce((n, c) => n + (c?.total ?? 0), 0);
  const running = counts.reduce((n, c) => n + (c?.running ?? 0), 0);
  return `CI ${total - running} of ${total}`;
}

/** How many checks of the open PRs passed: "5 checks passed". */
export function passedText(prs: readonly RowPr[] | null | undefined): string {
  const open = openPrs(prs).filter((p) => p.checks === 'passed');
  if (open.length === 0) return '';
  if (open.some((p) => !p.check_counts)) return 'all checks passed';
  const n = open.reduce((s, p) => s + (p.check_counts?.passed ?? 0), 0);
  return `${n} ${n === 1 ? 'check' : 'checks'} passed`;
}

/** "CI failed on PR #214 · lint": the failed checks by name, the first two. */
export function failedText(prs: readonly RowPr[] | null | undefined): string {
  const failed = openPrs(prs).filter((p) => p.checks === 'failed');
  if (failed.length === 0) return '';
  const names = [...new Set(failed.flatMap((p) => p.failed_checks ?? []))];
  const more = names.length > 2 ? ` and ${names.length - 2} more` : '';
  return `CI failed on ${prsText(failed)}${names.length ? ` · ${names.slice(0, 2).join(', ')}${more}` : ''}`;
}
