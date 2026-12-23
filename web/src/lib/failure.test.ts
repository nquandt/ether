import { describe, expect, it } from 'vitest';
import { failureText, readableError, sentence } from './failure';

describe('readableError', () => {
  it('reads the message out of a model service answer', () => {
    expect(readableError('400: {"message":"Bad key","type":"invalid_request_error"}')).toBe('Bad key (error 400)');
    expect(readableError('429 Too Many Requests {"error":{"message":"Slow down"}}')).toBe('Slow down (error 429)');
    expect(readableError('{"error":"no model"}')).toBe('no model');
    expect(readableError('401: {"message":"The key is wrong."}')).toBe('The key is wrong (error 401).');
  });
  it('keeps plain text and JSON with no message as it is', () => {
    expect(readableError('The sandbox ran out of memory')).toBe('The sandbox ran out of memory');
    expect(readableError('500: {"code":1}')).toBe('500: {"code":1}');
    expect(readableError('500: {not json}')).toBe('500: {not json}');
  });
});

describe('sentence', () => {
  it('ends a text only once', () => {
    expect(sentence('The key is wrong')).toBe('The key is wrong.');
    expect(sentence('The key is wrong.')).toBe('The key is wrong.');
  });
});

type Failed = Parameters<typeof failureText>[0];
const repo = { host: 'github', name: 'o/r', folder: 'r', branch: 'rook/bil-212', commits: 2 } as unknown as NonNullable<Failed['repos']>[number];
const run = (r: Partial<Failed> = {}): Failed => ({ step: 8, error: 'the sandbox stopped', repos: [repo], ...r });
const tried = (node: string, error: string) => ({ node, error, step: 7, at: 1 });

describe('failureText', () => {
  it('says what ran out, that a second try failed too, and offers more room', () => {
    const oom = 'the sandbox ran out of memory and stopped';
    const t = failureText(
      run({
        error: oom,
        failure: { kind: 'memory', during: 'npm test', had_gb: 4, more_gb: 8 },
        tries: [tried('ci-west-2', oom), tried('mini-1', oom)],
      }),
      false,
    );
    expect(t).toEqual({
      title: 'The run stopped at step 8',
      why: 'The sandbox ran out of memory during `npm test` (4 GB limit). Ether tried once more on mini-1, and it failed in the same way.',
      safe: 'Steps 1 to 7 are saved. Branch `rook/bil-212` has 2 commits on GitHub. No PR yet.',
      retry: { label: 'Retry step 8 with 8 GB', answer: 'Retry with 8 GB' },
      asIs: { label: 'Retry as it was', answer: 'Retry' },
    });
  });

  it('names no node in a company, and none when it was the same', () => {
    const two = [tried('a', 'x'), tried('b', 'x')];
    expect(failureText(run({ tries: two }), true).why).not.toContain(' on b');
    expect(failureText(run({ tries: [tried('a', 'x'), tried('a', 'x')] }), false).why).not.toContain(' on a');
  });

  it('does not say "in the same way" of two different errors', () => {
    const t = failureText(run({ error: 'no model', tries: [tried('a', 'the node went away'), tried('b', 'no model')] }), false);
    expect(t.why).toBe('no model. This was the second try on b. The first one failed too: the node went away.');
  });

  it('has only "Retry" when more room is not possible', () => {
    const t = failureText(run({ failure: { kind: 'memory', had_gb: 8 } }), false);
    expect(t.retry).toEqual({ label: 'Retry from the last step', answer: 'Retry' });
    expect(t.asIs).toBeNull();
  });

  it('says that an empty repository needs a first commit, and nothing of saved steps', () => {
    const error = 'The repository o/r is empty. An agent needs a first commit to start from.';
    const start = { at: 1, steps: [], ready: null };
    const t = failureText(run({ step: 3, error, start, failure: { kind: 'empty_repo' }, tries: [tried('a', error)] }), false);
    expect(t).toMatchObject({ title: 'The run did not start', why: error, safe: '', retry: { label: 'Retry' } });
  });

  it('says that the sandbox did not start', () => {
    const t = failureText(run({ step: 2, repos: [], start: { at: 1, steps: [], ready: null } }), false);
    expect(t).toMatchObject({ title: 'The sandbox did not start', safe: '' });
  });

  it('reads a run of an older version', () => {
    const t = failureText(run({ step: 2, retries: 1, repos: [{ ...repo, commits: undefined }] }), false);
    expect(t.why).toBe('the sandbox stopped. Ether tried once more, and it failed again.');
    expect(t.safe).toBe('Step 1 is saved. No PR yet.');
  });
});
