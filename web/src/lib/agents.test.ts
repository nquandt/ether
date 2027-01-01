import { describe, expect, it } from 'vitest';
import { agentLine, agentOptions, budgetOf, isRunning, projectForAgent } from './agents';

const NOW = Date.UTC(2026, 11, 20, 12);
const agent = (id: string, projects: string[], more = {}) => ({
  id,
  name: id,
  projects,
  stopped: false,
  spent_cents: 0,
  budget_cents: 6000,
  month: '2026-12',
  ...more,
});
const team = (id: string, a: string, more = {}) => ({ id, name: id, acts_as: { kind: 'agent' as const, agent: a }, ...more });
const own = (id: string, person: string) => ({ id, name: id, acts_as: { kind: 'owner' as const, person } });

describe('agentOptions', () => {
  const agents = [agent('Rook', ['Billing']), agent('Wren', ['Billing', 'Site']), agent('Old', ['Billing'], { stopped: true })];
  it('has the choice of the project first, then the agents that may work there', () => {
    expect(agentOptions(team('Billing', 'Rook'), agents, 'ana').map((o) => [o.value, o.label])).toEqual([
      ['', 'Rook'],
      ['Wren', 'Wren'],
    ]);
  });
  it('has no choice in a project that acts as a person and has no agent', () => {
    expect(agentOptions(own('Notes', 'ana'), agents, 'ana')).toEqual([]);
    expect(agentOptions(own('Site', 'ana'), agents, 'ana').map((o) => o.label)).toEqual(['You', 'Wren']);
    expect(agentOptions(own('Site', 'ana'), agents, 'ben')[0]?.label).toBe('The project owner');
  });
});


describe('projectForAgent', () => {
  it('prefers the project of which it is the team agent, and never an archived one', () => {
    const a = agent('Wren', ['Billing', 'Site', 'Old']);
    const ps = [team('Old', 'Wren', { archived: 1 }), team('Billing', 'Rook'), team('Site', 'Wren')];
    expect(projectForAgent(a, ps)?.id).toBe('Site');
    expect(projectForAgent(a, ps.slice(0, 2))?.id).toBe('Billing');
    expect(projectForAgent(a, ps.slice(0, 1))).toBeUndefined();
  });
});

describe('budgetOf', () => {
  it('is near its end from 80% on', () => {
    expect(budgetOf(agent('a', [], { spent_cents: 4740 }), NOW)).toMatchObject({ pct: 79, near: false });
    expect(budgetOf(agent('a', [], { spent_cents: 4800 }), NOW)).toMatchObject({ pct: 80, near: true });
  });
  it('does not count the spend of an earlier month', () => {
    expect(budgetOf(agent('a', [], { spent_cents: 5900, month: '2026-11' }), NOW)).toMatchObject({ spent: 0, pct: 0 });
  });
  it('names the month and the day of the reset', () => {
    const b = budgetOf(agent('a', []), NOW);
    expect(b.month).toBe(new Date(NOW).toLocaleDateString(undefined, { month: 'long', timeZone: 'UTC' }));
    expect(b.resets).toBe(new Date(Date.UTC(2027, 0, 1)).toLocaleDateString(undefined, { day: 'numeric', month: 'long', timeZone: 'UTC' }));
  });
});

describe('agentLine', () => {
  const names = (id: string) => (id === 'p1' ? 'Billing' : undefined);
  const line = (more: object) => agentLine(agent('Rook', ['p1'], more), names, NOW);
  it('says what needs a look first, then what it does', () => {
    const run = { project: 'p1', run_number: 41, state: 'running' };
    expect(line({ working: run })).toEqual({ tone: 'info', text: 'Billing · run 41' });
    expect(line({ working: { ...run, state: 'needs_input' } })).toEqual({ tone: 'warn', text: 'Billing · run 41 · asks you' });
    expect(line({ working: { ...run, state: 'queued' } }).text).toBe('Billing · run 41 · queued');
    // An agent that waits for its helpers runs, and asks nobody.
    const waits = { ...run, state: 'needs_input', waits_for: 2 };
    expect(line({ working: waits })).toEqual({ tone: 'info', text: 'Billing · run 41 · waits for 2 subagents' });
    expect(isRunning({ working: waits })).toBe(true);
    expect(line({ working: { state: 'running' } }).text).toBe('Billing · runs');
    expect(line({ working: run, spent_cents: 4920 })).toEqual({ tone: 'warn', text: 'Billing · 82% of budget' });
    expect(line({ working: run, stopped: true })).toEqual({ tone: 'danger', text: 'Billing · stopped' });
    expect(line({})).toEqual({ text: 'Billing · idle' });
  });
  it('counts only a run that works', () => {
    expect([{ working: null }, { working: { state: 'queued' } }, { working: { state: 'running' } }].map(isRunning)).toEqual([false, false, true]);
  });
});
