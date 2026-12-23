/**
 * The error of a failed run in words. A model call that failed often ends
 * with the raw answer of the model service, as "400: {json}"; the message in
 * that JSON is what a person can read.
 */
import type { Run } from '../api/client';
import { workText } from './branch';
import { runPrs } from './repos';

export function readableError(text: string): string {
  const t = text.trim();
  const m = /^(?:[\w ]*?(\d{3})\b[^{]*)?(\{[\s\S]*\})\s*$/.exec(t);
  if (!m) return t;
  try {
    const j = JSON.parse(m[2] ?? '') as Record<string, unknown>;
    const inner = (j.error && typeof j.error === 'object' ? (j.error as Record<string, unknown>) : j) as Record<
      string,
      unknown
    >;
    const msg = typeof inner.message === 'string' ? inner.message : typeof j.error === 'string' ? j.error : null;
    if (!msg) return t;
    if (!m[1]) return msg;
    return msg.endsWith('.') ? `${msg.slice(0, -1)} (error ${m[1]}).` : `${msg} (error ${m[1]})`;
  } catch {
    return t;
  }
}

/** The text with an end mark, so that another sentence can follow it. */
export function sentence(text: string): string {
  return /[.!?]$/.test(text) ? text : `${text}.`;
}

type FailedRun = Pick<Run, 'step' | 'error' | 'failure' | 'tries' | 'retries' | 'start' | 'repos'>;

export type FailureText = {
  title: string;
  /** Why, in sentences. A part in backticks is code. */
  why: string;
  /** What is safe; '' when there is nothing to say. */
  safe: string;
  /** The first button and its answer: more room, or the same again. */
  retry: { label: string; answer: string };
  /** The same again, when the first button asks for more. */
  asIs: { label: string; answer: string } | null;
};

/** The first cause: what ran out, else the error in words. */
function cause(run: FailedRun): string {
  const f = run.failure;
  if (f?.kind === 'memory' || f?.kind === 'disk') {
    const during = f.during ? ` during \`${f.during.replaceAll('`', '')}\`` : '';
    const had = f.had_gb ? ` (${f.had_gb} GB limit)` : '';
    return `The sandbox ran out of ${f.kind}${during}${had}.`;
  }
  return sentence(readableError(run.error || 'The run failed.'));
}

/** What the second try did. `node`: say on which node, when it was another one. */
function secondTry(run: FailedRun, node: boolean): string {
  const [first, last] = [run.tries?.at(-2), run.tries?.at(-1)];
  // A run from before the tries were kept.
  if (!last) return (run.retries ?? 0) > 0 ? ' Ether tried once more, and it failed again.' : '';
  if (!first) return '';
  const on = node && first.node !== last.node ? ` on ${last.node}` : '';
  if (first.error === last.error) return ` Ether tried once more${on}, and it failed in the same way.`;
  return ` This was the second try${on}. The first one failed too: ${sentence(readableError(first.error))}`;
}

/** The box of a failed run. In a company nobody knows the nodes. */
export function failureText(run: FailedRun, company: boolean): FailureText {
  const step = Math.max(run.step, 1);
  const empty = run.failure?.kind === 'empty_repo';
  const began = run.start == null || run.start.ready != null;
  const more = run.failure?.more_gb;
  const saved = step <= 1 ? '' : step === 2 ? 'Step 1 is saved.' : `Steps 1 to ${step - 1} are saved.`;
  const safe = [began ? saved : '', workText(run, runPrs(run))].filter(Boolean).join(' ');
  return {
    title: empty ? 'The run did not start' : began ? `The run stopped at step ${step}` : 'The sandbox did not start',
    why: cause(run) + (empty ? '' : secondTry(run, !company)),
    safe: empty ? '' : safe,
    retry: more
      ? { label: began ? `Retry step ${step} with ${more} GB` : `Retry with ${more} GB`, answer: `Retry with ${more} GB` }
      : { label: empty || !began ? 'Retry' : 'Retry from the last step', answer: 'Retry' },
    asIs: more ? { label: 'Retry as it was', answer: 'Retry' } : null,
  };
}
