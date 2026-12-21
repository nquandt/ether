// The work folder in the sandbox. With a Git block in stage, the runner
// clones the run's repository through its loopback forward to the node's Git
// route (no Git credential in the sandbox), checks out the run branch (from
// the remote if it was pushed before, else new from the base), applies the
// saved change by the start rule, and at ship commits and pushes the run
// branch the same way. With no Git block the work folder is used as stage
// gives it. A checkpoint's change is made with a temporary index
// (GIT_INDEX_FILE outside .git), so the repository's index, its refs and the
// agent's staging stay as they are.

import { spawn } from "node:child_process";
import { createHash } from "node:crypto";
import { mkdirSync, readdirSync, rmSync, writeFileSync } from "node:fs";

import type { Checkpoint, GitBlock, Stage } from "./protocol.ts";

export interface GitOut {
  code: number;
  out: string;
  err: string;
}

/**
 * Runs git. Its input is `input`, or nothing (stdin is closed). Git may exit
 * before it has read all of `input` (a failed `apply`): the write then fails
 * with EPIPE, which must not end the runner; the exit code tells.
 */
export function git(cwd: string, args: string[], env: Record<string, string> = {}, input?: string): Promise<GitOut> {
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
    p.on("error", (e) => resolve({ code: -1, out: "", err: e.message }));
    p.on("close", (code) =>
      resolve({ code: code ?? -1, out: Buffer.concat(out).toString("utf8"), err: Buffer.concat(err).toString("utf8") }),
    );
    if (input !== undefined) {
      p.stdin!.on("error", () => {});
      p.stdin!.end(input);
    }
  });
}

export async function isRepo(work: string): Promise<boolean> {
  return (await git(work, ["rev-parse", "--git-dir"])).code === 0;
}

export async function head(work: string): Promise<string | null> {
  const r = await git(work, ["rev-parse", "--verify", "-q", "HEAD"]);
  return r.code === 0 ? r.out.trim() : null;
}

export interface Points {
  base: string | null;
  start: string | null;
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
 * new one from the base. Returns the base's commit.
 */
async function cloneRun(work: string, g: GitBlock, url: string): Promise<string> {
  mkdirSync(work, { recursive: true });
  if (readdirSync(work).length) throw new Error(`the work folder ${work} is not empty`);
  const fail = (what: string, r: GitOut): Error => new Error(`${what} failed: ${r.err.trim()}`);
  let r = await git(work, ["init", "-q"]);
  if (r.code !== 0) throw fail("git init", r);
  r = await git(work, ["remote", "add", "origin", url]);
  if (r.code !== 0) throw fail("git remote add", r);
  r = await fetchBase(work, `+refs/heads/${g.base}:refs/remotes/origin/${g.base}`);
  if (r.code !== 0) throw fail(`fetching ${g.base}`, r);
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
  return base;
}

/**
 * Gets the work folder ready for the harness. With a Git block: clones the
 * run's repository and checks out the run branch. Then applies the saved
 * diff by the start rule: against start if the head is the diff's start,
 * else (with no Git block) against base. Returns the base and start of the
 * run's change.
 */
export async function prepare(work: string, stage: Stage, forward: string | null = null): Promise<Points> {
  const d = stage.diff;
  if (stage.git) {
    const base = await cloneRun(work, stage.git, remoteUrl(stage.git, forward));
    const h = await head(work);
    // The saved change goes back only where the run left it: on the same
    // start. Else the branch moved on (it was pushed) and has it already.
    if (d && d.patch.trim() && h === d.start) {
      const r = await git(work, ["apply", "--binary", "--whitespace=nowarn", "-"], {}, d.patch);
      if (r.code !== 0) throw new Error(`the saved change does not apply: ${r.err.trim()}`);
    }
    return { base, start: h };
  }
  // A run with no repository (the Assistant) still needs its work folder:
  // the harness starts in it.
  mkdirSync(work, { recursive: true });
  if (!(await isRepo(work))) return { base: null, start: null };
  const h = await head(work);
  if (!d) return { base: h, start: h };
  if (d.patch.trim()) {
    const r = await git(work, ["apply", "--binary", "--whitespace=nowarn", "-"], {}, d.patch);
    if (r.code !== 0) throw new Error(`the saved change does not apply: ${r.err.trim()}`);
  }
  return { base: d.base, start: h === d.start ? d.start : d.base };
}

function sha(s: string): string {
  return createHash("sha256").update(Buffer.from(s, "utf8")).digest("hex");
}

/** The change in the work folder, made with a temporary index. */
export async function change(
  work: string,
  index: string,
  p: Points,
): Promise<{ diff_base: string; diff_start: string; numstat: string }> {
  const none = { diff_base: "", diff_start: "", numstat: "" };
  if (!(await isRepo(work))) return none;
  rmSync(index, { force: true });
  const env = { GIT_INDEX_FILE: index };
  if (await head(work)) await git(work, ["read-tree", "HEAD"], env);
  const add = await git(work, ["add", "-A"], env);
  if (add.code !== 0) throw new Error(`git add for a checkpoint failed: ${add.err.trim()}`);
  // With no commit yet: the change against the empty tree.
  const empty = (await git(work, ["hash-object", "-t", "tree", "--stdin"], {}, "")).out.trim();
  const diff = async (args: string[], against: string | null): Promise<string> =>
    (await git(work, ["diff", "--cached", ...args, against ?? empty], env)).out;
  const diff_base = await diff(["--binary"], p.base);
  const diff_start = p.start === p.base ? diff_base : await diff(["--binary"], p.start);
  // The numbers against the base, as the run's changes show them.
  const numstat = await diff(["--numstat"], p.base);
  rmSync(index, { force: true });
  return { diff_base, diff_start, numstat };
}

export function checkpoint(
  harness: string,
  format: number,
  reason: Checkpoint["reason"],
  session: string | null,
  p: Points,
  c: { diff_base: string; diff_start: string; numstat: string },
): Checkpoint {
  return {
    harness,
    format,
    reason,
    session,
    base: p.base,
    start: p.start,
    ...c,
    sha_session: sha(session ?? ""),
    sha_diff_base: sha(c.diff_base),
    sha_diff_start: sha(c.diff_start),
  };
}

/**
 * Ship: commit what changed with the run's author, and push the run branch
 * when stage gave a Git block: through the node's Git route, with a lease on
 * the branch's head as the clone saw it (or on its absence), so a push by
 * someone else in the meantime is not overwritten.
 */
export async function ship(
  work: string,
  message: string,
  g: GitBlock | null,
  forward: string | null = null,
): Promise<{ head: string | null; pushed: boolean; error: string | null }> {
  if (!(await isRepo(work))) return { head: null, pushed: false, error: "the work folder is not a Git repository" };
  const author = g?.author ?? { name: "Ether agent", email: "agent@ether.invalid" };
  const who = ["-c", `user.name=${author.name}`, "-c", `user.email=${author.email}`];
  await git(work, ["add", "-A"]);
  const staged = await git(work, ["diff", "--cached", "--quiet"]);
  if (staged.code === 1) {
    const msgFile = `${work}/.git/ETHER_SHIP_MSG`;
    writeFileSync(msgFile, message);
    const c = await git(work, [...who, "commit", "-q", "-F", msgFile]);
    rmSync(msgFile, { force: true });
    if (c.code !== 0) return { head: await head(work), pushed: false, error: `commit failed: ${c.err.trim()}` };
  }
  const h = await head(work);
  if (!g) return { head: h, pushed: false, error: null };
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
  if (p.code !== 0) return { head: h, pushed: false, error: `push failed: ${(p.err || p.out).trim()}` };
  if (h) writeFileSync(`${work}/.git/${LEASE_FILE}`, h);
  return { head: h, pushed: !p.out.includes("[up to date]"), error: null };
}
