/** Agents: who may work where, the budget, and what one does now. */

import { money } from './format';
import { waitsFor } from './helpers';

type Ag = { id: string; name: string; projects: string[]; stopped?: boolean };
type Pr = { id: string; name: string; archived?: number | null; acts_as: { kind: 'agent'; agent: string } | { kind: 'owner'; person: string } };

/**
 * The choices of the agent pill for a new thread in a project. The first,
 * with the value '', is the project's own choice. No choice when the project
 * acts as a person and has no agent.
 */
export function agentOptions(p: Pr, agents: readonly Ag[], meId: string): { value: string; label: string; hint?: string }[] {
  const own = p.acts_as.kind === 'agent' ? p.acts_as.agent : null;
  const others = agents.filter((a) => a.id !== own && a.projects.includes(p.id) && !a.stopped);
  if (p.acts_as.kind === 'owner') {
    if (others.length === 0) return [];
    const label = p.acts_as.person === meId ? 'You' : 'The project owner';
    return [{ value: '', label }, ...others.map((a) => ({ value: a.id, label: a.name }))];
  }
  const team = agents.find((a) => a.id === own);
  if (!team) return others.length ? [{ value: '', label: 'Project agent' }, ...others.map((a) => ({ value: a.id, label: a.name }))] : [];
  return [{ value: '', label: team.name, hint: 'team agent' }, ...others.map((a) => ({ value: a.id, label: a.name }))];
}

/** Where "Ask <agent>" starts: a project of which it is the team agent, else the first that it may work in. */
export function projectForAgent<P extends Pr>(a: Ag, projects: readonly P[] | undefined): P | undefined {
  const may = (projects ?? []).filter((p) => p.archived == null && a.projects.includes(p.id));
  return may.find((p) => p.acts_as.kind === 'agent' && p.acts_as.agent === a.id) ?? may[0];
}

/** From this part of the budget on, an agent shows amber. */
export const NEAR = 80;

/** The month of the server ("2026-12"): a budget starts again at 00:00 UTC on the first day. */
const monthOf = (ms: number) => new Date(ms).toISOString().slice(0, 7);

/** The budget of an agent this month. Spend of an earlier month does not count. */
export function budgetOf(a: { spent_cents: number; budget_cents: number; month: string }, now = Date.now()) {
  const month = monthOf(now);
  const spent = a.month === month ? a.spent_cents : 0;
  const pct = a.budget_cents > 0 ? Math.round((spent / a.budget_cents) * 100) : 0;
  const d = new Date(now);
  const first = new Date(Date.UTC(d.getUTCFullYear(), d.getUTCMonth() + 1, 1));
  const text = (x: Date, o: Intl.DateTimeFormatOptions) => x.toLocaleDateString(undefined, { ...o, timeZone: 'UTC' });
  return {
    spent,
    pct,
    near: pct >= NEAR,
    /** "of $60.00 in December" */
    of: `of ${money(a.budget_cents)} in ${text(d, { month: 'long' })}`,
    month: text(d, { month: 'long' }),
    /** "1 January" */
    resets: text(first, { day: 'numeric', month: 'long' }),
  };
}

type Work = { project?: string | null; run_number?: number | null; state: string; waits_for?: number | null };
type Listed = Ag & { spent_cents: number; budget_cents: number; month: string; working?: Work | null };

/** The line of an agent in the list: what needs a look first, then what it does. */
export function agentLine(
  a: Listed,
  projectName: (id: string) => string | undefined,
  now = Date.now(),
): { tone?: 'info' | 'warn' | 'danger'; text: string } {
  const w = a.working;
  const at = (w?.project && projectName(w.project)) || a.projects.map(projectName).find(Boolean);
  const line = (...parts: (string | undefined | false)[]) => parts.filter(Boolean).join(' · ');
  if (a.stopped) return { tone: 'danger', text: line(at, 'stopped') };
  const b = budgetOf(a, now);
  if (b.near) return { tone: 'warn', text: line(at, `${b.pct}% of budget`) };
  const run = w?.run_number != null ? `run ${w.run_number}` : '';
  if (w?.waits_for) return { tone: 'info', text: line(at, run, waitsFor(w.waits_for).toLowerCase()) };
  if (w?.state === 'needs_input') return { tone: 'warn', text: line(at, run, 'asks you') };
  if (w?.state === 'queued') return { text: line(at, run, 'queued') };
  if (w) return { tone: 'info', text: line(at, run || 'runs') };
  return { text: line(at, 'idle') };
}

/** Whether an agent works now, for "4 agents · 2 running". */
export const isRunning = (a: { working?: Work | null }): boolean => a.working?.state === 'running' || !!a.working?.waits_for;

const RUN: Record<string, string> = {
  queued: 'Queued',
  running: 'Running',
  needs_input: 'Asks you',
  paused: 'Paused',
  done: 'Done',
  failed: 'Failed',
  stopped: 'Stopped',
};
export const runState = (s: string): string => RUN[s] ?? s;
