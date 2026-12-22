import { describe, expect, it } from 'vitest';
import { keptText } from './kept';

const repo = (name: string, kept: boolean, state?: string) => ({ name, kept, pr: state ? { number: 7, state } : null });

describe('keptText', () => {
  it('offers the PR for kept changes, with the reason of the agent', () => {
    const repos = [repo('acme/app', true)];
    expect(keptText({ state: 'done', kept: { reason: 'You asked for no push' }, repos })).toEqual({
      title: 'Changes kept, no PR',
      why: 'You asked for no push. The next message goes on from there.',
      action: 'Open PR',
    });
    expect(keptText({ state: 'done', kept: { reason: 'Not yet.' }, repos })?.why).toBe('Not yet. The next message goes on from there.');
    expect(keptText({ state: 'done', kept: { reason: null }, repos: [repo('acme/app', true, 'merged')] })).toEqual({
      title: 'Changes kept, no PR',
      why: 'The next message goes on from there.',
      action: 'Open PR',
    });
  });

  it('updates the PR that is open', () => {
    expect(keptText({ state: 'failed', kept: {}, repos: [repo('acme/app', true, 'open')] })).toMatchObject({
      title: 'Changes kept, not in PR #7',
      action: 'Update PR',
    });
  });

  it('names the repositories that have kept changes', () => {
    const of = (...repos: ReturnType<typeof repo>[]) => keptText({ state: 'done', kept: {}, repos });
    expect(of(repo('acme/app', true), repo('acme/web', true), repo('acme/docs', false))).toEqual({
      title: 'Changes kept, no PR',
      why: 'In acme/app, acme/web. The next message goes on from there.',
      action: 'Open PRs',
    });
    expect(of(repo('acme/app', false, 'open'), repo('acme/web', true))).toMatchObject({ title: 'Changes kept, no PR', action: 'Open PR' });
    expect(of(repo('acme/app', true, 'open'), repo('acme/web', true))).toMatchObject({
      title: 'Changes kept, not in the PRs',
      action: 'Open and update PRs',
    });
    expect(of(repo('acme/app', true, 'open'), repo('acme/web', true, 'open'))?.action).toBe('Update PRs');
  });

  it('is nothing while the thread works, and with nothing kept', () => {
    expect(keptText({ state: 'running', kept: {}, repos: [] })).toBeNull();
    expect(keptText({ state: 'done', kept: null, repos: [] })).toBeNull();
    // A run from before this field.
    expect(keptText({ state: 'done' })).toBeNull();
  });
});
