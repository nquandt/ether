import { describe, expect, it } from 'vitest';
import { planMarks, planProgress, splitPlan } from './plan';

const plan = [{ state: 'done' }, { state: 'doing' }, { state: 'todo' }];

describe('planMarks', () => {
  it('moves the current item while the run works', () => {
    expect(planMarks(plan, 'running')).toEqual(['done', 'doing', 'todo']);
    expect(planMarks(plan, 'needs_input')).toEqual(['done', 'doing', 'todo']);
  });
  it('shows the current item stuck when the run failed', () => {
    expect(planMarks(plan, 'failed')).toEqual(['done', 'stuck', 'todo']);
  });
  it('shows no live mark when the run is done or stopped', () => {
    expect(planMarks(plan, 'done')).toEqual(['done', 'todo', 'todo']);
    expect(planMarks(plan, 'stopped')).toEqual(['done', 'todo', 'todo']);
  });
});

describe('splitPlan', () => {
  it('takes the checklist and its heading out of a message', () => {
    expect(splitPlan('I start.\n\nPlan:\n\n- [x] Read it\n- [ ] Fix it\n\nThen a PR.')).toEqual({
      text: 'I start.\n\n\nThen a PR.',
      plan: [
        { text: 'Read it', state: 'done' },
        { text: 'Fix it', state: 'todo' },
      ],
    });
    expect(splitPlan('## Plan\n- [ ] One').text).toBe('');
    expect(splitPlan('I read the plan.\n- [ ] One').text).toBe('I read the plan.');
  });

  it('leaves other lists and code as they are', () => {
    const body = '- one\n\n```\n- [ ] not a plan\n```';
    expect(splitPlan(body)).toEqual({ text: body, plan: [] });
  });
});

it('says how far a plan is', () => {
  expect(planProgress([{ state: 'done' }, { state: 'doing' }, { state: 'todo' }])).toBe('1 of 3');
});
