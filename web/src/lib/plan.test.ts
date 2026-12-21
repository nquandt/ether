import { describe, expect, it } from 'vitest';
import { planMarks } from './plan';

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
