import { describe, expect, it } from 'vitest';
import type { Person, RemovalPlan } from '../api/client';
import { removalLines, removalState } from './removal';

const none: RemovalPlan = {
  sessions: 0,
  waiting_sign_ins: 0,
  runs: 0,
  projects: 0,
  only_member: [],
  models: 0,
  git_accounts: 0,
  microsoft: false,
  schedules_stop: 0,
  schedules_stay: 0,
  entra: false,
  last_owner: false,
};

describe('the removal of a person', () => {
  it('always says what happens to the history and the personal space', () => {
    const l = removalLines(none).join('\n');
    expect(l).toContain('with their name');
    expect(l).toContain('Nobody else can open it');
    expect(l).not.toContain('Entra');
    expect(l).not.toContain('Deletes');
  });

  it('counts what ends', () => {
    const l = removalLines({
      ...none,
      sessions: 2,
      waiting_sign_ins: 1,
      runs: 1,
      projects: 3,
      only_member: ['Docs', 'Site'],
      models: 1,
      git_accounts: 2,
      microsoft: true,
      schedules_stop: 1,
      schedules_stay: 2,
      entra: true,
    });
    expect(l).toContain('Ends 2 signed-in devices and 1 sign-in that waits at once.');
    expect(l).toContain('Stops 1 run that works or waits for them.');
    expect(l).toContain('You take their place in Docs and Site: nobody else is a member there.');
    expect(l.some((x) => x.startsWith('Deletes 1 own model, 2 Git accounts and the Microsoft account'))).toBe(true);
    expect(l).toContain('Stops 1 schedule or trigger: they act as this person.');
    expect(l.some((x) => x.includes('Microsoft Entra ID'))).toBe(true);
  });

  it('knows how far it is', () => {
    const p = { removed: false } as Person;
    expect(removalState(p)).toBeNull();
    expect(removalState({ ...p, removed: true })).toBe('old');
    expect(removalState({ ...p, removed: true, removed_at: 1 })).toBe('running');
    expect(removalState({ ...p, removed: true, removed_at: 1, cleared: 2 })).toBe('done');
  });
});
