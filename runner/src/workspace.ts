// The work folder in the sandbox. A checkpoint's change is made with a
// temporary index (GIT_INDEX_FILE outside .git), so the repository's index,
// its refs and the agent's staging stay as they are. Clone, fetch and push
// through the node's Git route come with the Git route; until then the
// work folder is used as stage gives it.

import { spawn } from "node:child_process";
import { createHash } from "node:crypto";
import { rmSync, writeFileSync } from "node:fs";

import type { Checkpoint, GitBlock, Stage } from "./protocol.ts";

export interface GitOut {
  code: number;
  out: string;
  err: string;
}

export function git(cwd: string, args: string[], env: Record<string, string> = {}, input?: string): Promise<GitOut> {
  return new Promise((resolve) => {
    const p = spawn("git", args, {
      cwd,
      env: { ...process.env, ...env, GIT_TERMINAL_PROMPT: "0" },
      stdio: ["pipe", "pipe", "pipe"],
    });
    const out: Buffer[] = [];
    const err: Buffer[] = [];
    p.stdout.on("data", (b: Buffer) => out.push(b));
    p.stderr.on("data", (b: Buffer) => err.push(b));
    p.on("error", (e) => resolve({ code: -1, out: "", err: e.message }));
    p.on("close", (code) =>
      resolve({ code: code ?? -1, out: Buffer.concat(out).toString("utf8"), err: Buffer.concat(err).toString("utf8") }),
    );
    p.stdin.end(input ?? "");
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

/**
 * Gets the work folder ready for the harness: applies the saved diff by the
 * start rule (against start if the head is the diff's start, else against
 * base). Returns the base and start of the run's change.
 */
export async function prepare(work: string, stage: Stage): Promise<Points> {
  if (!(await isRepo(work))) return { base: null, start: null };
  const h = await head(work);
  const d = stage.diff;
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
  const numstat = await diff(["--numstat"], p.start);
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
 * when stage gave a Git block. The push through the node's Git route comes
 * with the Git route.
 */
export async function ship(
  work: string,
  message: string,
  g: GitBlock | null,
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
  const p = await git(work, ["push", "--porcelain", g.remote, `HEAD:refs/heads/${g.branch}`]);
  if (p.code !== 0) return { head: h, pushed: false, error: `push failed: ${p.err.trim()}` };
  return { head: h, pushed: !p.out.includes("[up to date]"), error: null };
}
