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
