/** The mark of one plan item, by the state of its run. */
export type PlanMark = 'done' | 'doing' | 'stuck' | 'todo';

type Item = { state: string };

/**
 * The marks of a plan. The item the agent is on moves only while the run
 * works (queued, running, a question, paused). A failed run shows it stuck;
 * a done or stopped run shows it as not done, with no live mark.
 */
export function planMarks(plan: Item[], runState: string): PlanMark[] {
  const live = runState === 'queued' || runState === 'running' || runState === 'needs_input' || runState === 'paused';
  return plan.map((p) => {
    if (p.state === 'done') return 'done';
    if (p.state !== 'doing') return 'todo';
    if (live) return 'doing';
    return runState === 'failed' ? 'stuck' : 'todo';
  });
}

/** How far a plan is: "3 of 5". */
export function planProgress(plan: Item[]): string {
  return `${plan.filter((p) => p.state === 'done').length} of ${plan.length}`;
}

/**
 * An agent writes its plan as a checklist in a message (plan_of in runner.rs
 * reads it there). The side panel shows the plan, so the feed takes it out
 * of the message: `text` is the message without the checklist and without a
 * "Plan:" line over it.
 */
export function splitPlan(body: string): { text: string; plan: { text: string; state: 'todo' | 'done' }[] } {
  const plan: { text: string; state: 'todo' | 'done' }[] = [];
  const kept: string[] = [];
  let code = false;
  for (const line of body.split('\n')) {
    if (/^\s*(```|~~~)/.test(line)) code = !code;
    const m = code ? null : /^\s*- \[([ xX])\] (.*)$/.exec(line);
    if (!m) {
      kept.push(line);
      continue;
    }
    if (plan.length === 0) {
      const trim = () => {
        while (kept.length > 0 && !kept.at(-1)?.trim()) kept.pop();
      };
      trim();
      if (/^[\s#*_]*(the |my |updated |new )*plan[\s:*_.]*$/i.test(kept.at(-1) ?? '')) kept.pop();
      trim();
      kept.push('');
    }
    plan.push({ text: (m[2] ?? '').trim(), state: m[1] === ' ' ? 'todo' : 'done' });
  }
  return { text: kept.join('\n').trim(), plan };
}
