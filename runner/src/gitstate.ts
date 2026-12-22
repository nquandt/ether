// Local commits, branches, HEAD and the staged state of the run's clone, as
// a Git pack: the diff alone brings the content back, not the history. The
// repository itself is only read; new objects go to a folder of the runner.
// See docs/design/step-files.md.

import { copyFileSync, mkdirSync, readFileSync, rmSync, statSync } from "node:fs";
import { join, resolve } from "node:path";

import type { Blob, GitState } from "./manifest.ts";
import { committedSecrets, git, split } from "./workspace.ts";
import type { GitOut, Points } from "./workspace.ts";

const SHA = /^[0-9a-f]{40}([0-9a-f]{24})?$/;
/** The staged state's commit is the runner's own, with a fixed date: the same state is the same commit. */
const WHO = {
  GIT_AUTHOR_NAME: "ether", GIT_AUTHOR_EMAIL: "runner@ether.invalid", GIT_AUTHOR_DATE: "1000000000 +0000",
  GIT_COMMITTER_NAME: "ether", GIT_COMMITTER_EMAIL: "runner@ether.invalid", GIT_COMMITTER_DATE: "1000000000 +0000",
};

/** The state without its pack, and the pack's bytes. */
export interface Found {
  state: Omit<GitState, "pack"> | null;
  pack: Buffer | null;
  /** A local commit holds a secret file. */
  secret: boolean;
  /** Why something of it cannot be saved. */
  lost: string | null;
  /** The pack in the store, once it is there. */
  blob?: Blob;
}

const NONE = { state: null, pack: null, secret: false };

function must(r: GitOut, what: string): string {
  if (r.code !== 0) throw new Error(`${what}: ${r.err.trim()}`);
  return r.out.trim();
}

interface Refs {
  head: string | null;
  ref: string | null;
  refs: [string, string][];
}

export class GitTracker {
  private readonly work: string;
  private readonly dir: string;
  private readonly tmp: string;
  private readonly start: Refs;
  private readonly points: Points;
  private last: { quick: string; full: string; found: Found } | null = null;

  private constructor(work: string, dir: string, tmp: string, start: Refs, points: Points) {
    this.work = work;
    this.dir = dir;
    this.tmp = tmp;
    this.start = start;
    this.points = points;
  }

  /**
   * Begins at the clone as it is now: only what differs from it is saved. In
   * a `kept` one the branches beside the run's own are the agent's, from the
   * runs before: a new clone would not have them, so they are saved. So are
   * the commits of changes that the last message kept.
   */
  static async open(work: string, tmp: string, points: Points, kept = false): Promise<GitTracker> {
    const dir = resolve(work, must(await git(work, ["rev-parse", "--git-dir"]), "git rev-parse"));
    const t = new GitTracker(work, dir, tmp, { head: null, ref: null, refs: [] }, points);
    const now = await t.refs();
    if (kept && now.head !== points.start) Object.assign(t.start, { head: points.start });
    else Object.assign(t.start, kept ? { ...now, refs: now.refs.filter((r) => r[0] === now.ref) } : now);
    return t;
  }

  private async refs(): Promise<Refs> {
    const l = must(await git(this.work, ["for-each-ref", "--format=%(objectname) %(refname)", "refs/heads"]), "git for-each-ref");
    const refs = l ? l.split("\n").map((s): [string, string] => [s.slice(s.indexOf(" ") + 1), s.slice(0, s.indexOf(" "))]) : [];
    const h = readFileSync(join(this.dir, "HEAD"), "utf8").trim();
    const ref = h.startsWith("ref: ") ? h.slice(5) : null;
    return { ref, refs, head: ref ? (refs.find((r) => r[0] === ref)?.[1] ?? null) : h };
  }

  /** What is there beyond the start. `hidden` are new secret files: they leave the staged tree. */
  async look(hidden: string[]): Promise<Found> {
    const now = await this.refs();
    let index = "none";
    try {
      const s = statSync(join(this.dir, "index"));
      index = `${s.mtimeMs} ${s.size} ${s.ino}`;
    } catch {
      // no index: nothing is staged
    }
    const quick = JSON.stringify([now, index, hidden]);
    if (this.last?.quick === quick) return this.last.found;
    rmSync(this.tmp, { recursive: true, force: true });
    mkdirSync(join(this.tmp, "objects"), { recursive: true });
    try {
      const { staged, lost } = await this.staged(now.head, hidden);
      const full = JSON.stringify([now, staged, lost]);
      const found = this.last?.full === full ? this.last.found : await this.pack(now, staged, lost);
      this.last = { quick, full, found };
      return found;
    } finally {
      rmSync(this.tmp, { recursive: true, force: true });
    }
  }

  /** The restored state is what the store has: an equal one is not sent again. */
  async adopt(state: GitState): Promise<void> {
    const now = await this.refs();
    const { pack, ...rest } = state;
    const found: Found = { state: rest, pack: null, secret: false, lost: null, ...(pack ? { blob: pack } : {}) };
    this.last = { quick: "", full: JSON.stringify([now, state.staged, null]), found };
  }

  private get env(): Record<string, string> {
    return {
      GIT_OBJECT_DIRECTORY: join(this.tmp, "objects"),
      GIT_ALTERNATE_OBJECT_DIRECTORIES: join(this.dir, "objects"),
    };
  }

  /** The staged tree as a commit on HEAD, if it is not HEAD's tree. */
  private async staged(head: string | null, hidden: string[]): Promise<{ staged: string | null; lost: string | null }> {
    if (!head) return { staged: null, lost: null };
    const index = join(this.tmp, "index");
    try {
      copyFileSync(join(this.dir, "index"), index);
    } catch {
      return { staged: null, lost: null };
    }
    const env = { ...this.env, GIT_INDEX_FILE: index };
    // A secret file that is committed already stays: the pack is sealed then.
    const had = hidden.length ? split((await git(this.work, ["--literal-pathspecs", "ls-tree", "-r", "-z", "--name-only", head, "--", ...hidden])).out) : [];
    const out = hidden.filter((h) => !had.includes(h));
    if (out.length) {
      must(await git(this.work, ["update-index", "--force-remove", "-z", "--stdin"], env, out.join("\0") + "\0"), "git update-index");
    }
    const t = await git(this.work, ["write-tree", "--missing-ok"], env);
    // A merge under way has no tree yet.
    if (t.code !== 0) return { staged: null, lost: "the staged state (a merge was under way)" };
    const tree = t.out.trim();
    if (tree === must(await git(this.work, ["rev-parse", `${head}^{tree}`]), "git rev-parse")) return { staged: null, lost: null };
    const c = must(await git(this.work, ["commit-tree", tree, "-p", head, "-m", "staged"], { ...env, ...WHO }), "git commit-tree");
    return { staged: c, lost: null };
  }

  private async pack(now: Refs, staged: string | null, lost: string | null): Promise<Found> {
    if (!now.head) return { ...NONE, lost };
    const known = new Map(this.start.refs);
    const same = now.head === this.start.head && now.ref === this.start.ref && now.refs.every((r) => known.get(r[0]) === r[1]);
    if (same && !staged) return { ...NONE, lost };
    // The branches that the clone had are not the agent's.
    const refs = now.refs.filter((r) => r[0] === now.ref || known.get(r[0]) !== r[1]);
    const state = { head: now.head, ref: now.ref, refs, staged };
    const tips = [...new Set([now.head, ...refs.map((r) => r[1]), ...(staged ? [staged] : [])])];
    // What the next clone has for sure: the start, which the restore checks, and the base.
    const has = [...new Set([this.points.start, this.points.base].filter((s): s is string => s !== null))];
    const news = tips.filter((t) => !has.includes(t));
    if (!news.length) return { state, pack: null, secret: false, lost };
    const revs = [...tips, ...has.map((h) => `^${h}`)].join("\n") + "\n";
    const p = await git(this.work, ["pack-objects", "-q", "--revs", "--thin", "--delta-base-offset", "--stdout"], this.env, revs);
    must(p, "git pack-objects");
    const secret = (await committedSecrets(this.work, this.points.start, tips, has.map((h) => `^${h}`), this.env)).length > 0;
    return { state, pack: p.raw, secret, lost };
  }
}

/** Why branches with these names and commits are refused, or null. */
async function badRefs(work: string, refs: [string, string][]): Promise<string | null> {
  if (!refs.every((r) => SHA.test(r[1]))) return "a commit ID that is not one";
  for (const [name] of refs) {
    if (!name.startsWith("refs/heads/") || (await git(work, ["check-ref-format", name])).code !== 0) return "a branch name that is not one";
  }
  return null;
}

/**
 * Makes branches that the clone does not have, and touches nothing else; the
 * reason if that fails, and then none is there.
 */
export async function restoreBranches(work: string, refs: [string, string][], pack: Buffer | null): Promise<string | null> {
  const bad = await badRefs(work, refs);
  if (bad) return bad;
  if (pack) {
    const r = await git(work, ["index-pack", "--stdin", "--fix-thin"], {}, pack);
    if (r.code !== 0) return `git index-pack: ${r.err.trim()}`;
  }
  // All or none, and only for commits that are complete.
  for (const [, id] of refs) {
    const r = await git(work, ["rev-list", "--count", id, "--not", "--all"]);
    if (r.code !== 0) return `git rev-list: ${r.err.trim()}`;
  }
  const r = await git(work, ["update-ref", "--stdin"], {}, refs.map(([name, id]) => `create ${name} ${id}\n`).join(""));
  return r.code === 0 ? null : `git update-ref: ${r.err.trim()}`;
}

/**
 * Brings the state back into a clone at the state's start. The work tree
 * stays as it is. On a failure the clone is as before and the reason comes
 * back; the content is then there as an uncommitted change.
 */
export async function restoreGit(work: string, state: GitState, pack: Buffer | null, start: string): Promise<string | null> {
  const ids = [state.head, ...state.refs.map((r) => r[1]), ...(state.staged ? [state.staged] : [])];
  if (!ids.every((i) => SHA.test(i))) return "a commit ID that is not one";
  const bad = await badRefs(work, [...state.refs, ...(state.ref ? [[state.ref, state.head] as [string, string]] : [])]);
  if (bad) return bad;
  if (state.ref && !state.refs.some((r) => r[0] === state.ref && r[1] === state.head)) return "HEAD is not at its branch";
  const was = (await git(work, ["symbolic-ref", "-q", "HEAD"])).out.trim();
  const step = async (args: string[], input?: Buffer): Promise<void> => {
    must(await git(work, args, {}, input), `git ${args[0]}`);
  };
  try {
    if (pack) await step(["index-pack", "--stdin", "--fix-thin"], pack);
    for (const id of ids) {
      await step(["cat-file", "-e", `${id}^{commit}`]);
      await step(["rev-list", "--count", id, "--not", start]);
    }
    for (const [name, id] of state.refs) await step(["update-ref", name, id]);
    if (state.ref) await step(["symbolic-ref", "HEAD", state.ref]);
    else await step(["update-ref", "--no-deref", "HEAD", state.head]);
    await step(["read-tree", state.staged ?? state.head]);
    // Only the times in the index; changed files make it exit with 1.
    await git(work, ["update-index", "-q", "--refresh"]);
    return null;
  } catch (e) {
    if (was) {
      await git(work, ["symbolic-ref", "HEAD", was]);
      await git(work, ["update-ref", was, start]);
    } else {
      await git(work, ["update-ref", "--no-deref", "HEAD", start]);
    }
    await git(work, ["read-tree", start]);
    return (e as Error).message;
  }
}
