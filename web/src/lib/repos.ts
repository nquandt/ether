/** Lists of repositories: how they read, and the checks of the node, so that a form says it first. */

type Pr = { number: number; checks: string; review?: string | null; state?: string };
type Changes = { additions: number; deletions: number; files: { path: string; additions: number; deletions: number }[] };
type RunRepo = { name: string; folder: string; branch?: string | null; pr?: Pr | null; changes?: Changes | null };

/** The most repositories of one project or thread (MAX_REPOS in types.rs). */
export const MAX_REPOS = 20;

/** The folder of a repository in the workspace: the last part of its name. */
export function folderOf(name: string): string {
  return name.split('/').pop() ?? name;
}

type Listed = { full_name: string; default_branch: string; private: boolean };
type Conn = { id: string; host: 'github' | 'azure_devops'; login: string };

export function hostLabel(host: Conn['host']): string {
  return host === 'github' ? 'GitHub' : 'Azure DevOps';
}

/** The same repository: names on a Git host have no upper and lower case. */
export function sameRepo(a: { host: string; name: string }, b: { host: string; name: string }): boolean {
  return a.host === b.host && a.name.toLowerCase() === b.name.toLowerCase();
}

/**
 * The repositories of several connections in one list, in the order of the
 * connections. One that two connections reach is there one time: the node
 * chooses the connection by the owner.
 */
export function mergeRepos<R extends Listed>(lists: { conn: Conn; repos: R[] | undefined }[]): (R & { host: Conn['host'] })[] {
  const seen = new Set<string>();
  return lists.flatMap(({ conn, repos }) =>
    (repos ?? []).flatMap((r) => {
      const key = `${conn.host}:${r.full_name.toLowerCase()}`;
      if (seen.has(key)) return [];
      seen.add(key);
      return [{ ...r, host: conn.host }];
    }),
  );
}

/** The account or organization in a repository name; for `project/repo` the project. */
export function ownerOf(name: string): string {
  return name.split('/')[0] ?? name;
}

/** What is wrong with a list, in words, or null. */
export function listProblem(repos: { name: string }[]): string | null {
  const seen = new Map<string, string>();
  for (const { name } of repos) {
    const folder = folderOf(name).toLowerCase();
    const other = seen.get(folder);
    if (other) {
      return `${other} and ${name} have the same folder name (${folderOf(name)}): each repository needs its own folder in the workspace.`;
    }
    seen.set(folder, name);
  }
  return repos.length > MAX_REPOS ? `${repos.length} repositories: the most is ${MAX_REPOS}.` : null;
}

/** A list in one short text: "acme/app", "acme/app and 2 more". */
export function reposText(repos: { name: string }[] | null | undefined): string {
  const [first, ...rest] = repos ?? [];
  if (!first) return 'No repo';
  return rest.length === 0 ? first.name : `${first.name} and ${rest.length} more`;
}

/** The whole list, for a title or a field that shows it all. */
export function allRepos(repos: { name: string }[] | null | undefined): string {
  return (repos ?? []).map((r) => r.name).join(', ');
}

/** "PR #7", "2 PRs", or '' for none. */
export function prsText(prs: { number: number }[] | null | undefined): string {
  const [first, ...rest] = prs ?? [];
  if (!first) return '';
  return rest.length === 0 ? `PR #${first.number}` : `${rest.length + 1} PRs`;
}

/** The PRs of a run, in the order of its repositories. */
export function runPrs<P extends Pr>(run: { repos?: { pr?: P | null }[] } | null | undefined): P[] {
  return (run?.repos ?? []).flatMap((r) => (r.pr ? [r.pr] : []));
}

/** The branch of a run: the same name in each repository. */
export function runBranch(run: { repos?: { branch?: string | null }[] } | null | undefined): string | null {
  return run?.repos?.find((r) => r.branch)?.branch ?? null;
}

export type ChangedFile = { key: string; folder: string; path: string; additions: number; deletions: number };

/** The changed files of all repositories of a run, and the counts. */
export function runChanges(run: { repos?: RunRepo[] } | null | undefined): { files: ChangedFile[]; additions: number; deletions: number } {
  const repos = (run?.repos ?? []).filter((r) => r.changes);
  return {
    files: repos.flatMap((r) =>
      (r.changes?.files ?? []).map((f) => ({
        key: `${r.folder}/${f.path}`,
        folder: r.folder,
        path: f.path,
        additions: f.additions,
        deletions: f.deletions,
      })),
    ),
    additions: repos.reduce((n, r) => n + (r.changes?.additions ?? 0), 0),
    deletions: repos.reduce((n, r) => n + (r.changes?.deletions ?? 0), 0),
  };
}

export type FileDiff = { key: string; lines: string[] };

/** Splits the unified diff of one repository into its files. */
export function parseDiff(folder: string, text: string): FileDiff[] {
  const out: FileDiff[] = [];
  let cur: FileDiff | null = null;
  // The headers of a file end at its first hunk: a removed line `-- x` is not one.
  let head = false;
  for (const line of text.split('\n')) {
    const m = /^diff --git a\/(.+?) b\/(.+)$/.exec(line);
    if (m) {
      cur = { key: `${folder}/${m[2] ?? m[1] ?? ''}`, lines: [] };
      out.push(cur);
      head = true;
      continue;
    }
    if (!cur) continue;
    if (line.startsWith('@@')) head = false;
    if (head && /^(index |--- |\+\+\+ |new file mode|deleted file mode|similarity |rename )/.test(line)) continue;
    cur.lines.push(line);
  }
  return out;
}

/** A repository of a form: the saved fields of a project's one. */
export type FormRepo = { host: 'github' | 'azure_devops'; name: string; default_branch: string };

/** A list as a text to compare: for the "Review changes" of a form. */
export function listText(repos: unknown): string {
  if (!Array.isArray(repos)) return '';
  return repos.map((r: FormRepo) => `${r.name} (${r.default_branch.trim()})`).join(', ');
}
