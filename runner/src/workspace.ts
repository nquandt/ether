// A repository in the sandbox. With a Git block in stage, the runner clones
// it through its loopback forward to the node's Git route (no Git credential
// in the sandbox), checks out the run branch (from the remote if it was
// pushed before, else new from the base), applies the saved change by the
// start rule, and at ship commits and pushes the run branch the same way.
// `work` is the repository's own folder here: a run may have many, each in a
// folder of the work folder. With no Git block the work folder is used as
// stage gives it. A checkpoint's change is made with a temporary index
// (GIT_INDEX_FILE outside .git), so the repository's index, its refs and the
// agent's staging stay as they are.

import { spawn } from "node:child_process";
import { createHash } from "node:crypto";
import { copyFileSync, existsSync, mkdirSync, readdirSync, readFileSync, rmSync, statSync, utimesSync, writeFileSync } from "node:fs";
import { join, relative } from "node:path";

import type { Checkpoint, GitBlock } from "./protocol.ts";
import { holdsSecret, isSecretFile, isSecretName } from "./secrets.ts";

export interface GitOut {
  code: number;
  out: string;
  err: string;
  /** The output as bytes: a diff of a file that is not UTF-8 needs them. */
  raw: Buffer;
}

/**
 * Runs git. Its input is `input`, or nothing (stdin is closed). Git may exit
 * before it has read all of `input` (a failed `apply`): the write then fails
 * with EPIPE, which must not end the runner; the exit code tells.
 */
export function git(cwd: string, args: string[], env: Record<string, string> = {}, input?: string | Buffer): Promise<GitOut> {
  return new Promise((resolve) => {
    const p = spawn("git", args, {
      cwd,
      env: { ...process.env, ...env, GIT_TERMINAL_PROMPT: "0" },
      stdio: [input === undefined ? "ignore" : "pipe", "pipe", "pipe"],
    });
    const out: Buffer[] = [];
    const err: Buffer[] = [];
    p.stdout!.on("data", (b: Buffer) => out.push(b));
    p.stderr!.on("data", (b: Buffer) => err.push(b));
    p.on("error", (e) => resolve({ code: -1, out: "", err: e.message, raw: Buffer.alloc(0) }));
    p.on("close", (code) => {
      const raw = Buffer.concat(out);
      resolve({ code: code ?? -1, out: raw.toString("utf8"), err: Buffer.concat(err).toString("utf8"), raw });
    });
    if (input !== undefined) {
      p.stdin!.on("error", () => {});
      p.stdin!.end(input);
    }
  });
}

/**
 * `f` for each of `all`, at most `max` at the same time; the results in the
 * order of `all`. After a failure no new one starts, and the first failure
 * is thrown when the ones under way have ended.
 */
export async function pool<T, R>(max: number, all: readonly T[], f: (t: T, i: number) => Promise<R>): Promise<R[]> {
  const out: R[] = new Array<R>(all.length);
  const bad: unknown[] = [];
  let at = 0;
  const one = async (): Promise<void> => {
    while (at < all.length && !bad.length) {
      const i = at++;
      try {
        out[i] = await f(all[i], i);
      } catch (e) {
        bad.push(e);
      }
    }
  };
  await Promise.all(Array.from({ length: Math.min(max, all.length) }, one));
  if (bad.length) throw bad[0];
  return out;
}

export async function isRepo(work: string): Promise<boolean> {
  return (await git(work, ["rev-parse", "--git-dir"])).code === 0;
}

export async function head(work: string): Promise<string | null> {
  const r = await git(work, ["rev-parse", "--verify", "-q", "HEAD"]);
  return r.code === 0 ? r.out.trim() : null;
}

/** The change to put back; the step files have it as bytes. */
export interface SavedChange {
  base: string;
  start: string;
  patch: string | Buffer;
}

export interface Points {
  base: string | null;
  start: string | null;
  /** What the agent must know of changes that did not go back cleanly. */
  note?: string;
}

/** The URL the work folder's Git calls go to. */
export function remoteUrl(g: GitBlock, forward: string | null): string {
  if (g.remote.includes("://") || !forward) return g.remote;
  return `${forward}/git/run/${g.remote}.git`;
}

/** The run branch's head on the remote when the work folder was cloned ("" for a new branch). */
const LEASE_FILE = "ETHER_LEASE";

/** Files of the history over this size come only when Git needs them. */
const FILTER = "--filter=blob:limit=256k";

/**
 * The first fetch: every commit and tree, and every file version up to the
 * limit, so the history can be read as usual; Git gets a larger one through
 * the same remote when a command needs it. A server that refuses the filter
 * gives everything.
 */
async function fetchBase(work: string, spec: string): Promise<GitOut> {
  const r = await git(work, ["fetch", "-q", FILTER, "origin", spec]);
  if (r.code === 0) return r;
  // The filter leaves its marks in the config also when the fetch fails.
  for (const k of ["remote.origin.promisor", "remote.origin.partialclonefilter", "extensions.partialclone"]) {
    await git(work, ["config", "--unset-all", k]);
  }
  return git(work, ["fetch", "-q", "origin", spec]);
}

/**
 * Clones the run's repository into `work` (an empty or missing folder) and
 * checks out the run branch: the pushed one if the remote has it, else a
 * new one from the base. Returns the commit where the branch left the base.
 */
async function cloneRun(work: string, g: GitBlock, url: string): Promise<string> {
  mkdirSync(work, { recursive: true });
  if (readdirSync(work).length) throw new Error(`the work folder ${work} is not empty`);
  const fail = (what: string, r: GitOut): Error => new Error(`${what} failed: ${r.err.trim()}`);
  let r = await git(work, ["init", "-q"]);
  if (r.code !== 0) throw fail("git init", r);
  r = await git(work, ["remote", "add", "origin", url]);
  if (r.code !== 0) throw fail("git remote add", r);
  return checkoutRun(work, g);
}

/**
 * Where the work folder left the base branch: the newest commit that both
 * have. A run's change is counted from it, so what others merged into the
 * base since then is no change of the run. It moves when the agent merges
 * the base into its branch. null if they have no commit in common.
 */
export async function leftBase(work: string, base: string): Promise<string | null> {
  const r = await git(work, ["merge-base", `refs/remotes/origin/${base}`, "HEAD"]);
  return (r.code === 0 && r.out.trim()) || null;
}

/** Fetches the base and checks out the run branch: the pushed one, else the base. Returns the commit where the branch left the base. */
async function checkoutRun(work: string, g: GitBlock): Promise<string> {
  const fail = (what: string, r: GitOut): Error => new Error(`${what} failed: ${r.err.trim()}`);
  let r = await fetchBase(work, `+refs/heads/${g.base}:refs/remotes/origin/${g.base}`);
  if (r.code !== 0) {
    const all = await git(work, ["ls-remote", "origin"]);
    if (all.code === 0 && !all.out.trim()) {
      throw new Error("the repository is empty: it has no branch yet. Push a first commit to it, and send a message again");
    }
    throw fail(`fetching ${g.base}`, r);
  }
  const base = (await git(work, ["rev-parse", `refs/remotes/origin/${g.base}`])).out.trim();
  // The run branch if it was pushed before; a missing branch is no error.
  const ls = await git(work, ["ls-remote", "origin", `refs/heads/${g.branch}`]);
  if (ls.code !== 0) throw fail("git ls-remote", ls);
  const pushed = ls.out.split("\t")[0].trim();
  if (pushed) {
    r = await git(work, ["fetch", "-q", "origin", `+refs/heads/${g.branch}:refs/remotes/origin/${g.branch}`]);
    if (r.code !== 0) throw fail(`fetching ${g.branch}`, r);
    r = await git(work, ["checkout", "-q", "-B", g.branch, `refs/remotes/origin/${g.branch}`]);
  } else {
    r = await git(work, ["checkout", "-q", "-B", g.branch, `refs/remotes/origin/${g.base}`]);
  }
  if (r.code !== 0) throw fail("git checkout", r);
  writeFileSync(`${work}/.git/${LEASE_FILE}`, pushed);
  return (await leftBase(work, g.base)) ?? base;
}

/** What Git leaves in .git while a merge, a rebase or the like is under way. */
const UNDER_WAY = ["MERGE_HEAD", "CHERRY_PICK_HEAD", "REVERT_HEAD", "BISECT_LOG", "rebase-merge", "rebase-apply", "index.lock"];

/** Fails with no repository, or in the middle of a merge or the like. */
function settled(work: string): void {
  if (!existsSync(`${work}/.git`)) throw new Error("the work folder has no repository");
  for (const f of UNDER_WAY) if (existsSync(`${work}/.git/${f}`)) throw new Error(`the repository is in the middle of something (${f})`);
}

/**
 * A kept sandbox whose last message kept its changes: the work folder stays
 * as it is, with its commits. Only if the run branch on the remote is still
 * where the clone saw it; else the node uses a new sandbox, which puts the
 * changes on the branch as it is now.
 */
async function resumeKept(work: string, g: GitBlock, url: string, before: Points | null): Promise<Points> {
  settled(work);
  if (!before?.start) throw new Error("the start of the kept changes is not known");
  const r = await git(work, ["remote", "set-url", "origin", url]);
  if (r.code !== 0) throw new Error(`git remote set-url failed: ${r.err.trim()}`);
  const ls = await git(work, ["ls-remote", "origin", `refs/heads/${g.branch}`]);
  if (ls.code !== 0) throw new Error(`git ls-remote failed: ${ls.err.trim()}`);
  const lease = readFileSync(`${work}/.git/${LEASE_FILE}`, "utf8").trim();
  if (ls.out.split("\t")[0].trim() !== lease) throw new Error("the branch has moved on since the changes were kept");
  return { base: before.base, start: before.start };
}


/**
 * Puts changes that no branch has back into a new clone. With no pushed
 * branch: on the commit where they started, also when the base has moved on.
 * Else on the branch as it is now, as a merge. What does not fit is an error
 * for a run with no turn; the agent gets it as conflicts and a note.
 */
async function putBack(work: string, g: GitBlock, base: string, d: SavedChange, shipOnly: boolean, top: string): Promise<Points> {
  const pushed = readFileSync(`${work}/.git/${LEASE_FILE}`, "utf8").trim();
  if (!pushed && (await git(work, ["cat-file", "-e", `${d.start}^{commit}`])).code === 0) {
    const r = await git(work, ["checkout", "-q", "-B", g.branch, d.start]);
    if (r.code !== 0) throw new Error(`git checkout failed: ${r.err.trim()}`);
    return { base: d.start, start: d.start };
  }
  const start = await head(work);
  const r = await git(work, ["apply", "--3way", "--binary", "--whitespace=nowarn", "-"], {}, d.patch);
  const open = split((await git(work, ["diff", "--name-only", "--diff-filter=U", "-z"])).out);
  // The merge leaves its result staged; the agent's own state was not.
  const u = await git(work, ["reset", "-q"]);
  if (u.code !== 0) throw new Error(`git reset failed: ${u.err.trim()}`);
  if (r.code === 0) return { base, start };
  if (shipOnly) {
    throw new Error("the branch has moved on, and the kept changes do not fit on it: send a message, so that the agent brings them together");
  }
  const folder = relative(top, work);
  if (open.length) {
    const at = open.map((p) => (folder ? `${folder}/${p}` : p)).join(", ");
    return { base, start, note: `The branch has moved on since your last changes. Ether merged them, with conflicts to solve (look for <<<<<<<) in: ${at}` };
  }
  const patch = `.ether/keep/kept-changes${folder && `-${folder}`}.patch`;
  mkdirSync(`${top}/.ether/keep`, { recursive: true });
  writeFileSync(`${top}/${patch}`, d.patch);
  return {
    base,
    start,
    note: `The branch${folder && ` in the folder ${folder}`} has moved on since your last changes, and Git could not put them back. They are not in the work folder: they are the patch ${patch}. Bring them back first.`,
  };
}

/**
 * Brings the repository of a kept sandbox to what a new clone would have:
 * the run branch as the remote has it now, or the base if the remote has no
 * such branch. Git-ignored files stay, and so do secret files, which ship
 * leaves out. A tree that is not clean, a commit that no push had, or a
 * merge under way is an error: the node then uses a new sandbox.
 */
async function refreshRun(work: string, g: GitBlock, url: string): Promise<string> {
  settled(work);
  const clean = async (): Promise<void> => {
    settled(work);
    const s = await git(work, ["status", "--porcelain", "-z", "--untracked-files=all"]);
    if (s.code !== 0) throw new Error(`git status failed: ${s.err.trim()}`);
    if (!split(s.out).every((l) => l.startsWith("?? ") && isSecretFile(work, l.slice(3)))) {
      throw new Error("the work folder has changes that the run did not ship");
    }
  };
  await clean();
  const lease = readFileSync(`${work}/.git/${LEASE_FILE}`, "utf8").trim();
  const more = await git(work, ["rev-list", "--count", "HEAD", ...(lease ? [`^${lease}`] : []), "--not", "--remotes=origin"]);
  if (more.out.trim() !== "0") throw new Error("the work folder has commits that the run did not ship");
  const r = await git(work, ["remote", "set-url", "origin", url]);
  if (r.code !== 0) throw new Error(`git remote set-url failed: ${r.err.trim()}`);
  const base = await checkoutRun(work, g);
  await clean();
  return base;
}

/**
 * Gets a repository ready for the harness. With a Git block: clones the
 * repository and checks out the run branch. Then applies the saved
 * diff by the start rule: against start if the head is the diff's start,
 * else (with no Git block) against base. Returns the base and start of the
 * run's change. With `kept`, the folder is there from the run before
 * (`next`) and is refreshed in place of a clone; `before` are the points of
 * that run. Changes that the last message kept (`git.kept`) are in no branch:
 * they are never left out. `top` is the run's work folder: the repository is
 * it, or a folder in it.
 */
export async function prepare(
  work: string,
  stage: { git: GitBlock | null; diff: SavedChange | null; ship_only?: boolean },
  forward: string | null = null,
  kept = false,
  before: Points | null = null,
  top = work,
): Promise<Points> {
  const d = stage.diff;
  if (stage.git) {
    if (kept && stage.git.kept) return resumeKept(work, stage.git, remoteUrl(stage.git, forward), before);
    const base = await (kept ? refreshRun : cloneRun)(work, stage.git, remoteUrl(stage.git, forward));
    let h = await head(work);
    const change = d !== null && d.patch.toString("latin1").trim() !== "";
    let points: Points = { base, start: h };
    if (change && stage.git.kept && h !== d.start) {
      points = await putBack(work, stage.git, base, d, stage.ship_only === true, top);
      h = await head(work);
    }
    // The saved change goes back only where the run left it: on the same
    // start. Else the branch moved on (it was pushed) and has it already.
    if (change && h === d.start) {
      const r = await git(work, ["apply", "--binary", "--whitespace=nowarn", "-"], {}, d.patch);
      if (r.code !== 0) throw new Error(`the saved change does not apply: ${r.err.trim()}`);
    }
    return points;
  }
  // A run with no repository (the Assistant) still needs its work folder:
  // the harness starts in it.
  mkdirSync(work, { recursive: true });
  // In a kept one a repository is the agent's own, not the run's.
  if (kept || !(await isRepo(work))) return { base: null, start: null };
  const h = await head(work);
  if (!d) return { base: h, start: h };
  if (d.patch.toString("latin1").trim()) {
    const r = await git(work, ["apply", "--binary", "--whitespace=nowarn", "-"], {}, d.patch);
    if (r.code !== 0) throw new Error(`the saved change does not apply: ${r.err.trim()}`);
  }
  return { base: d.base, start: h === d.start ? d.start : d.base };
}

function sha(s: string): string {
  return createHash("sha256").update(Buffer.from(s, "utf8")).digest("hex");
}

export interface Change {
  diff_base: string;
  diff_start: string;
  numstat: string;
  /** The change against the start, as Git wrote it. */
  patch: Buffer;
  /** The new secret files, which the diffs leave out. */
  hidden: string[];
  /** The repositories inside this one that are new to it; Git holds only their commit. */
  nested: string[];
}

/** The paths in a `-z` output. */
export function split(s: string): string[] {
  return s.split("\0").filter(Boolean);
}

/** The secret files that an index has and `against` does not; they leave the index. */
async function hideSecrets(work: string, against: string, env: Record<string, string>): Promise<{ hidden: string[]; nested: string[] }> {
  const r = await git(work, ["diff", "--cached", "--raw", "--no-renames", "--diff-filter=A", "-z", against], env);
  if (r.code !== 0) throw new Error(`git diff for the secret files failed: ${r.err.trim()}`);
  const hidden: string[] = [];
  const nested: string[] = [];
  const t = split(r.out);
  for (let i = 0; i + 1 < t.length; i += 2) {
    if (t[i].split(" ")[1] === "160000") nested.push(t[i + 1]);
    else if (isSecretFile(work, t[i + 1])) hidden.push(t[i + 1]);
  }
  if (hidden.length) {
    const u = await git(work, ["update-index", "--force-remove", "-z", "--stdin"], env, hidden.join("\0") + "\0");
    if (u.code !== 0) throw new Error(`git update-index failed: ${u.err.trim()}`);
  }
  return { hidden, nested };
}

/**
 * A copy of the repository's index: with its file times Git does not read
 * the unchanged files again. The copy is not newer than the index, so a file
 * that changed right after the index was written is still read.
 */
function copyIndex(work: string, index: string): boolean {
  try {
    const own = join(work, ".git", "index");
    const at = Math.floor(statSync(own).mtimeMs / 1000);
    copyFileSync(own, index);
    utimesSync(index, at, at);
    return true;
  } catch {
    rmSync(index, { force: true });
    return false;
  }
}

/**
 * The errors of `git add --ignore-errors`: the repositories inside with no
 * commit yet, and whether there is any other error. A newer Git names such a
 * repository a second time, as a file that it could not index.
 */
export function addErrors(err: string): { blank: string[]; other: boolean } {
  const lines = err.split("\n").filter((l) => /^(error|fatal):/.test(l));
  const named = (re: RegExp): (string | undefined)[] => lines.map((l) => re.exec(l)?.[1]);
  const blank = named(/^error: '(.+?)\/?' does not have a commit checked out$/);
  const again = named(/^error: unable to index file '(.+?)\/?'$/);
  const known = new Set(blank.filter((b) => b !== undefined));
  return { blank: [...known], other: lines.some((_, i) => blank[i] === undefined && !known.has(again[i] ?? "")) };
}

/**
 * Puts all that the work folder has, but no ignored file, into the temporary
 * index `index`; the repositories inside with no commit yet, which stay out.
 */
export async function stageAll(work: string, index: string): Promise<string[]> {
  rmSync(index, { force: true });
  const env = { GIT_INDEX_FILE: index };
  if (!copyIndex(work, index) && (await head(work))) await git(work, ["read-tree", "HEAD"], env);
  // A repository inside with no commit yet makes a plain `add` fail as a whole.
  const add = await git(work, ["add", "-A", "--ignore-errors"], { ...env, LC_ALL: "C" });
  const { blank, other } = addErrors(add.err);
  if (add.code !== 0 && (!blank.length || other)) throw new Error(`git add for a checkpoint failed: ${add.err.trim()}`);
  return blank;
}

/** The change in the work folder, made with a temporary index. */
export async function change(work: string, index: string, p: Points): Promise<Change> {
  const none = { diff_base: "", diff_start: "", numstat: "", patch: Buffer.alloc(0), hidden: [], nested: [] };
  if (!(await isRepo(work))) return none;
  const env = { GIT_INDEX_FILE: index };
  const blank = await stageAll(work, index);
  // With no commit yet: the change against the empty tree.
  const empty = (await git(work, ["hash-object", "-t", "tree", "--stdin"], {}, "")).out.trim();
  const { hidden, nested } = await hideSecrets(work, p.start ?? p.base ?? empty, env);
  const diff = (args: string[], against: string | null): Promise<GitOut> =>
    git(work, ["diff", "--cached", ...args, against ?? empty], env);
  const base = await diff(["--binary"], p.base);
  const start = p.start === p.base ? base : await diff(["--binary"], p.start);
  // The numbers against the base, as the run's changes show them.
  const numstat = (await diff(["--numstat"], p.base)).out;
  rmSync(index, { force: true });
  return { diff_base: base.out, diff_start: start.out, numstat, patch: start.raw, hidden, nested: [...nested, ...blank] };
}

/**
 * The secret files that local commits brought in, also ones that a later
 * commit removed: the history that no remote has would carry them. `tips`
 * and `not` say which commits; `env` where their objects are.
 */
export async function committedSecrets(
  work: string,
  start: string | null,
  tips: string[] = ["HEAD"],
  not: string[] = [...(start ? [`^${start}`] : []), "--not", "--remotes"],
  env: Record<string, string> = {},
): Promise<string[]> {
  const r = await git(work, [
    "log", "-m", "--raw", "--no-abbrev", "--no-renames", "-z", "--format=", ...tips, ...not,
  ], env);
  if (r.code !== 0) throw new Error(`git log for the secret files failed: ${r.err.trim()}`);
  const t = r.out.split("\0");
  const found = new Set<string>();
  for (let i = 0; i + 1 < t.length; i++) {
    const m = /^\s*:\d+ \d+ [0-9a-f]+ ([0-9a-f]+) [A-Z]/.exec(t[i]);
    if (!m) continue;
    const path = t[++i];
    if (/^0+$/.test(m[1]) || found.has(path) || !isSecretName(path)) continue;
    const blob = (await git(work, ["cat-file", "blob", m[1]], env)).raw;
    if (holdsSecret(path, () => blob)) found.add(path);
  }
  if (!found.size || !start) return [...found];
  // A file that the start has is the repository's own.
  const own = split((await git(work, ["--literal-pathspecs", "ls-tree", "-r", "-z", "--name-only", start, "--", ...found])).out);
  for (const p of own) found.delete(p);
  return [...found];
}

export function checkpoint(
  harness: string,
  format: number,
  reason: Checkpoint["reason"],
  session: string | null,
  p: Points,
  c: Pick<Change, "diff_base" | "diff_start" | "numstat">,
): Checkpoint {
  return {
    harness,
    format,
    reason,
    session,
    base: p.base,
    start: p.start,
    diff_base: c.diff_base,
    diff_start: c.diff_start,
    numstat: c.numstat,
    sha_session: sha(session ?? ""),
    sha_diff_base: sha(c.diff_base),
    sha_diff_start: sha(c.diff_start),
  };
}

/** The checkpoint with its session, which is read last. */
export function withSession(c: Checkpoint, session: string | null): Checkpoint {
  return { ...c, session, sha_session: sha(session ?? "") };
}

/**
 * Ship: commit what changed with the run's author, and push the run branch
 * when stage gave a Git block: through the node's Git route, with a lease on
 * the branch's head as the clone saw it (or on its absence), so a push by
 * someone else in the meantime is not overwritten. New secret files stay out
 * of the commit; if local commits since `start` hold one, one commit without
 * it takes their place. `commits` are those of the branch that the base
 * does not have.
 */
export async function ship(
  work: string,
  message: string,
  g: GitBlock | null,
  forward: string | null = null,
  start: string | null = null,
): Promise<{ head: string | null; pushed: boolean; error: string | null; kept_out?: string[]; commits?: number }> {
  if (!(await isRepo(work))) return { head: null, pushed: false, error: "the work folder is not a Git repository" };
  const author = g?.author ?? { name: "Ether agent", email: "agent@ether.invalid" };
  const who = ["-c", `user.name=${author.name}`, "-c", `user.email=${author.email}`];
  const out = new Set<string>();
  if (start && (await head(work)) !== start) {
    for (const p of await committedSecrets(work, start)) out.add(p);
    if (out.size) {
      const r = await git(work, ["reset", "-q", "--soft", start]);
      if (r.code !== 0) return { head: await head(work), pushed: false, error: `git reset failed: ${r.err.trim()}` };
    }
  }
  await git(work, ["add", "-A", "--ignore-errors"]);
  const against = (await head(work)) ?? (await git(work, ["hash-object", "-t", "tree", "--stdin"], {}, "")).out.trim();
  for (const p of (await hideSecrets(work, against, {})).hidden) out.add(p);
  const kept = out.size ? { kept_out: [...out].sort() } : {};
  const staged = await git(work, ["diff", "--cached", "--quiet"]);
  if (staged.code === 1) {
    const msgFile = `${work}/.git/ETHER_SHIP_MSG`;
    writeFileSync(msgFile, message);
    const c = await git(work, [...who, "commit", "-q", "-F", msgFile]);
    rmSync(msgFile, { force: true });
    if (c.code !== 0) return { head: await head(work), pushed: false, error: `commit failed: ${c.err.trim()}`, ...kept };
  }
  const h = await head(work);
  // With nothing new since the start, the remote has it all: no push, and no new branch.
  if (!g) return { head: h, pushed: false, error: null, ...kept };
  const count = await git(work, ["rev-list", "--count", `refs/remotes/origin/${g.base}..HEAD`]);
  const commits = count.code === 0 ? { commits: Number(count.out.trim()) } : {};
  if (start && h === start) return { head: h, pushed: false, error: null, ...kept, ...commits };
  const ref = `refs/heads/${g.branch}`;
  const lease = await git(work, ["cat-file", "-e", "HEAD"]).then(() =>
    import("node:fs").then((fs) => {
      try {
        return fs.readFileSync(`${work}/.git/${LEASE_FILE}`, "utf8").trim();
      } catch {
        return null;
      }
    }),
  );
  const args = ["push", "--porcelain"];
  if (lease !== null) args.push(`--force-with-lease=${ref}:${lease}`);
  args.push(remoteUrl(g, forward), `HEAD:${ref}`);
  const p = await git(work, args);
  if (p.code !== 0) return { head: h, pushed: false, error: `push failed: ${(p.err || p.out).trim()}`, ...kept };
  if (h) writeFileSync(`${work}/.git/${LEASE_FILE}`, h);
  return { head: h, pushed: !p.out.includes("[up to date]"), error: null, ...kept, ...commits };
}
