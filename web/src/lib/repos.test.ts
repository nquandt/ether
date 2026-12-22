import { describe, expect, it } from 'vitest';
import { allRepos, listProblem, listText, mergeRepos, parseDiff, prsText, reposText, runBranch, runChanges, runPrs, sameRepo } from './repos';

const named = (...names: string[]) => names.map((name) => ({ name }));
const pr = (number: number) => ({ number, checks: 'none' });

describe('listProblem', () => {
  it('refuses equal folder names, with no regard to case', () => {
    expect(listProblem(named('acme/app', 'acme/site'))).toBeNull();
    expect(listProblem(named('acme/app', 'other/App'))).toMatch(/^acme\/app and other\/App have the same folder name \(App\)/);
  });
  it('refuses more than 20', () => {
    const many = (n: number) => named(...Array.from({ length: n }, (_, i) => `acme/r${i}`));
    expect(listProblem(many(20))).toBeNull();
    expect(listProblem(many(21))).toBe('21 repositories: the most is 20.');
  });
});

describe('the repositories of several connections', () => {
  const repo = (full_name: string) => ({ full_name, default_branch: 'main', private: true });
  const conn = (id: string, host: 'github' | 'azure_devops' = 'github') => ({ id, host, login: id });
  it('come in one list, each one time and with its host', () => {
    const list = mergeRepos([
      { conn: conn('app'), repos: [repo('acme/app'), repo('globex/app')] },
      { conn: conn('mine'), repos: [repo('Acme/App'), repo('me/notes')] },
      { conn: conn('waits'), repos: undefined },
      { conn: conn('ado', 'azure_devops'), repos: [repo('acme/app')] },
    ]);
    expect(list.map((r) => `${r.host} ${r.full_name}`)).toEqual([
      'github acme/app',
      'github globex/app',
      'github me/notes',
      'azure_devops acme/app',
    ]);
  });
  it('are the same with no regard to case, on one host', () => {
    expect(sameRepo({ host: 'github', name: 'a/B' }, { host: 'github', name: 'A/b' })).toBe(true);
    expect(sameRepo({ host: 'github', name: 'a/b' }, { host: 'azure_devops', name: 'a/b' })).toBe(false);
  });
});

describe('the short texts', () => {
  it('name the first repository and count the rest', () => {
    expect(reposText(undefined)).toBe('No repo');
    expect(reposText(named('acme/app'))).toBe('acme/app');
    expect(reposText(named('acme/app', 'acme/b', 'acme/c'))).toBe('acme/app and 2 more');
    expect(allRepos(named('acme/app', 'acme/b'))).toBe('acme/app, acme/b');
  });
  it('count the PRs', () => {
    expect(prsText([])).toBe('');
    expect(prsText([pr(7)])).toBe('PR #7');
    expect(prsText([pr(7), pr(1)])).toBe('2 PRs');
  });
  it('show a list with its branches', () => {
    expect(listText([{ host: 'github', name: 'acme/app', default_branch: 'main ' }])).toBe('acme/app (main)');
    expect(listText(undefined)).toBe('');
  });
});

describe('a run with several repositories', () => {
  const file = (path: string) => ({ path, additions: 2, deletions: 1 });
  const run = {
    repos: [
      { name: 'acme/app', folder: 'app', branch: null, pr: null, changes: null },
      { name: 'acme/b', folder: 'b', branch: 'ether/x', pr: pr(1), changes: { additions: 2, deletions: 1, files: [file('README.md')] } },
      { name: 'acme/c', folder: 'c', branch: 'ether/x', pr: pr(4), changes: { additions: 2, deletions: 1, files: [file('README.md')] } },
    ],
  };
  it('has the PRs, the branch and the changes of all', () => {
    expect(runPrs(run).map((p) => p.number)).toEqual([1, 4]);
    expect(runBranch(run)).toBe('ether/x');
    const c = runChanges(run);
    expect([c.additions, c.deletions]).toEqual([4, 2]);
    expect(c.files.map((f) => f.key)).toEqual(['b/README.md', 'c/README.md']);
  });
  it('reads a run with no list', () => {
    expect(runPrs(null)).toEqual([]);
    expect(runBranch({})).toBeNull();
    expect(runChanges({}).files).toEqual([]);
  });
});

describe('parseDiff', () => {
  it('names each file with the folder of its repository', () => {
    const text = 'diff --git a/x.sql b/x.sql\nindex 1..2 100644\n--- a/x.sql\n+++ b/x.sql\n@@ -1,2 +1 @@\n--- a comment\n a';
    expect(parseDiff('b', text)).toEqual([{ key: 'b/x.sql', lines: ['@@ -1,2 +1 @@', '--- a comment', ' a'] }]);
  });
});
