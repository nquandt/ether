import { describe, expect, it } from 'vitest';
import type { PrRef, ThreadFile, ThreadView } from '../api/client';
import { outputsOf, outputsText } from './outputs';

const pr = (o: Partial<PrRef>): PrRef => ({
  host: 'github',
  repo: 'acme/web',
  number: 7,
  url: 'https://github.com/acme/web/pull/7',
  title: 'Add it',
  branch: 'rook/x',
  state: 'open',
  checks: 'passed',
  failed_checks: [],
  review_comments: 0,
  auto_fix: true,
  ...o,
});
const ado = pr({ host: 'azure_devops', repo: 'Shop/api', number: 41, url: 'https://dev.azure.com/acme/Shop/_git/api/pullrequest/41', checks: 'failed', failed_checks: ['build'] });
const view = (prs: PrRef[], repos: unknown[] | null): Pick<ThreadView, 'thread' | 'run'> =>
  ({ thread: { prs }, run: repos && { repos } }) as unknown as ThreadView;

describe('outputsOf', () => {
  it('lists PRs of several repositories and hosts, then the changes', () => {
    const changes = { additions: 5, deletions: 2, files: [{ path: 'a', additions: 5, deletions: 2 }] };
    const out = outputsOf(view([pr({}), ado], [{ name: 'acme/web', folder: 'web', pr: pr({}), changes }, { name: 'Shop/api', folder: 'api', pr: ado }]));
    expect(out).toMatchObject([
      { kind: 'pr', number: 7, repo: 'acme/web', host: 'GitHub', state: 'Open', tone: 'ok', notes: ['Checks passed'] },
      { kind: 'pr', number: 41, repo: 'Shop/api', host: 'Azure DevOps', tone: 'danger', notes: ['Checks failed: build'] },
      { kind: 'changes', files: 1, additions: 5, deletions: 2 },
    ]);
    expect(outputsText(out)).toBe('2 PRs · 1 file');
  });

  it("keeps a PR of an older run, and prefers the run's own copy", () => {
    const out = outputsOf(view([pr({ checks: 'pending' }), ado], [{ name: 'acme/web', folder: 'web', pr: pr({ checks: 'passed' }) }]));
    expect(out.map((o) => o.kind === 'pr' && [o.number, o.tone])).toEqual([
      [7, 'ok'],
      [41, 'danger'],
    ]);
  });

  it('lists a saved file once, with its newest version, after the PRs', () => {
    const file = (name: string, version: number, created: number) => ({ id: `${name}-${version}`, name, version, created }) as unknown as ThreadFile;
    const changes = { additions: 1, deletions: 0, files: [{ path: 'a', additions: 1, deletions: 0 }] };
    const v = view([pr({})], [{ name: 'acme/web', folder: 'web', changes }]);
    const out = outputsOf(v, [file('a.html', 1, 1), file('b.csv', 1, 2), file('a.html', 2, 3)]);
    expect(out).toMatchObject([
      { kind: 'pr' },
      { kind: 'file', file: { id: 'a.html-2' }, versions: 2 },
      { kind: 'file', file: { id: 'b.csv-1' }, versions: 1 },
      { kind: 'changes' },
    ]);
    expect(outputsText(out)).toBe('1 PR · 2 files · 1 changed');
  });

  it('says no checks of a merged PR', () => {
    expect(outputsOf(view([pr({ state: 'merged' })], null))).toMatchObject([{ state: 'Merged', tone: 'violet', notes: [] }]);
  });

  it('is empty with nothing made', () => {
    expect(outputsOf(view([], null))).toEqual([]);
    expect(outputsText([])).toBe('');
  });
});
