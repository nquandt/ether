/**
 * The error of a failed run in words. A model call that failed often ends
 * with the raw answer of the model service, as "400: {json}"; the message in
 * that JSON is what a person can read.
 */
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

/** The line that says what is safe after a run stopped at a step. `prs`: "PR #7", "2 PRs" or ''. */
export function safeLine(step: number, branch: string | null | undefined, prs: string): string {
  const steps = step <= 1 ? 'Nothing ran yet.' : step === 2 ? 'Step 1 is saved.' : `Steps 1 to ${step - 1} are saved.`;
  const work = prs ? ` The ${prs} ${/^\d/.test(prs) ? 'are' : 'is'} safe.` : branch ? ` The work so far is on ${branch}. No PR yet.` : ' No PR yet.';
  return `Safe: ${steps.charAt(0).toLowerCase()}${steps.slice(1)}${work}`;
}
