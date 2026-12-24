import { describe, expect, it } from 'vitest';
import { ciText, failedText, passedText, stepText } from './progress';

const pr = (checks: string, passed = 0, failed = 0, running = 0, more = {}) => ({
  number: 214,
  checks,
  check_counts: { passed, failed, running, total: passed + failed + running },
  ...more,
});

describe('stepText', () => {
  it('is the item of the plan, else the count of steps', () => {
    expect(stepText({ step: 31, plan_size: 9, plan_done: 5 })).toBe('step 6 of ~9');
    expect(stepText({ step: 40, plan_size: 9, plan_done: 9 })).toBe('step 9 of ~9');
    expect(stepText({ step: 6 })).toBe('step 6');
    expect(stepText({})).toBe('');
  });
});

describe('the checks in words', () => {
  it('says how many ended while some run', () => {
    expect(ciText([pr('pending', 3, 0, 2)])).toBe('CI 3 of 5');
    expect(ciText([pr('pending', 3, 0, 2), { ...pr('pending', 1, 0, 1), number: 9 }])).toBe('CI 4 of 7');
    expect(ciText([{ number: 1, checks: 'pending' }])).toBe('CI runs');
    expect(ciText([pr('passed', 5)])).toBe('');
    expect(ciText([pr('pending', 3, 0, 2, { state: 'closed' })])).toBe('');
  });
  it('says how many passed', () => {
    expect(passedText([pr('passed', 5)])).toBe('5 checks passed');
    expect(passedText([pr('passed', 1)])).toBe('1 check passed');
    expect(passedText([{ number: 1, checks: 'passed' }])).toBe('all checks passed');
    expect(passedText([pr('none')])).toBe('');
  });
  it('names the first two failed checks', () => {
    expect(failedText([pr('failed', 1, 1, 0, { failed_checks: ['lint'] })])).toBe('CI failed on PR #214 · lint');
    expect(failedText([pr('failed', 0, 4, 0, { failed_checks: ['a', 'b', 'c', 'd'] })])).toBe('CI failed on PR #214 · a, b and 2 more');
    expect(failedText([pr('passed', 1)])).toBe('');
  });
});
