// A parent takes the change of a helper into its own files
// (docs/design/helpers.md, "Take the change of a helper"). It is a merge with
// three sides: what the helper started with, what it has now, and the files
// of the parent. Git does it in temporary trees, so the agent's index, its
// refs and its commits stay as they are, and the work folder changes only
// when the change of every repository fits.

import { lstatSync, mkdirSync, rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";

import type { TakeRepo } from "./protocol.ts";
import { git, split, stageAll } from "./workspace.ts";
import type { GitOut } from "./workspace.ts";

/** Files named one by one in an answer. */
const NAMED = 50;

const DIFF = ["-c", "core.quotepath=off", "diff", "--no-ext-diff", "--no-textconv", "--no-renames"];
const PATCH = ["--binary", "--src-prefix=a/", "--dst-prefix=b/"];

function good(what: string, r: GitOut): GitOut {
  if (r.code !== 0) throw new Error(`${what} failed: ${r.err.trim()}`);
  return r;
}

/**
 * The tree of the commit `start` with `patch` on it, made in the temporary
 * index `index`. The commits of repositories inside (submodules) stay as
 * `start` has them: a patch does not bring such a repository along.
 */
export async function treeOf(work: string, index: string, start: string, patch: Buffer | null): Promise<string> {
  const env = { GIT_INDEX_FILE: index };
  rmSync(index, { force: true });
  try {
    good("git read-tree", await git(work, ["read-tree", start], env));
    if (patch?.length) {
      good("git apply", await git(work, ["apply", "--cached", "--binary", "--whitespace=nowarn", "-"], env, patch));
      const raw = split(good("git diff", await git(work, ["diff", "--cached", "--raw", "--no-abbrev", "--no-renames", "-z", start], env)).out);
      let back = "";
      for (let i = 0; i + 1 < raw.length; i += 2) {
        const [had, has, id] = raw[i].slice(1).split(" ");
        if (had === "160000" || has === "160000") back += `${had} ${id}\t${raw[i + 1]}\0`;
      }
      if (back) good("git update-index", await git(work, ["update-index", "-z", "--index-info"], env, back));
    }
    // A large file that no clone fetched is no error: nothing here reads it.
    return good("git write-tree", await git(work, ["write-tree", "--missing-ok"], env)).out.trim();
  } finally {
    rmSync(index, { force: true });
  }
}

/** The files that differ, and how many lines: `git diff --numstat`. */
export async function numstat(work: string, from: string, to: string): Promise<string> {
  return good("git diff", await git(work, [...DIFF, "--numstat", from, to])).out;
}

/**
 * What is at `path` now: the path itself, or a file where it needs a folder.
 * Null: nothing is in its place.
 */
function inPlace(work: string, path: string): string | null {
  const parts = path.split("/");
  for (let i = 1; i <= parts.length; i++) {
    const at = parts.slice(0, i).join("/");
    const st = lstatSync(join(work, at), { throwIfNoEntry: false });
    if (!st) return null;
    if (i === parts.length || !st.isDirectory()) return at;
  }
  return null;
}

/** The tree of the work folder as it is now. An ignored file in the place of one of `paths` is in it too: it must not be lost. */
async function ours(work: string, index: string, paths: string[]): Promise<string> {
  const env = { GIT_INDEX_FILE: index };
  try {
    await stageAll(work, index);
    const there = [...new Set(paths.map((p) => inPlace(work, p)).filter((p) => p !== null))];
    if (there.length) {
      const args = ["--literal-pathspecs", "add", "-f", "--pathspec-from-file=-", "--pathspec-file-nul"];
      good("git add", await git(work, args, env, there.join("\0")));
    }
    return good("git write-tree", await git(work, ["write-tree", "--missing-ok"], env)).out.trim();
  } finally {
    rmSync(index, { force: true });
  }
}

/** Fetches the base again if the helper started from a commit that this clone does not have. No ref moves. */
async function need(work: string, start: string, base: string | null): Promise<void> {
  const has = async (): Promise<boolean> => (await git(work, ["cat-file", "-e", `${start}^{commit}`])).code === 0;
  if (await has()) return;
  if (base) await git(work, ["fetch", "-q", "--no-write-fetch-head", "--refmap=", "origin", `refs/heads/${base}`]);
  if (!(await has())) throw new Error(`the commit that the helper started from (${start.slice(0, 12)}) is not in this clone`);
}

/** A repository that is there. */
export interface Into {
  folder: string;
  dir: string;
  base: string | null;
}

interface Merged {
  at: Into;
  /** What changes in the work folder; empty: it has the change already. */
  patch: Buffer;
  stat: string;
  conflicts: string[];
  /** What the helper itself changed. */
  theirs: Buffer;
}

async function merge(at: Into, index: string, start: string, before: Buffer, after: Buffer): Promise<Merged> {
  const work = at.dir;
  await need(work, start, at.base);
  const was = await treeOf(work, index, start, before);
  const now = await treeOf(work, index, start, after);
  const paths = split(good("git diff", await git(work, [...DIFF, "--name-only", "-z", was, now])).out);
  const mine = await ours(work, index, paths);
  const who = ["-c", "user.name=Ether", "-c", "user.email=agent@ether.invalid"];
  const commit = async (tree: string, on: string[]): Promise<string> =>
    good("git commit-tree", await git(work, [...who, "commit-tree", tree, ...on, "-m", "x"])).out.trim();
  const from = await commit(was, []);
  const [a, b] = [await commit(mine, ["-p", from]), await commit(now, ["-p", from])];
  const m = await git(work, ["merge-tree", "--write-tree", "-z", "--name-only", "--no-messages", a, b]);
  if (m.code !== 0 && m.code !== 1) throw new Error(`git merge-tree failed: ${m.err.trim()}`);
  const [tree, ...names] = split(m.out);
  // A file in the place of a folder gets the name of its side at the end.
  const conflicts = [...new Set(names.map((n) => n.replace(`~${a}`, "").replace(`~${b}`, "")))];
  const diff = async (a: string, b: string): Promise<Buffer> => good("git diff", await git(work, [...DIFF, ...PATCH, a, b])).raw;
  const theirs = await diff(was, now);
  if (m.code === 1) return { at, patch: Buffer.alloc(0), stat: "", conflicts, theirs };
  return { at, patch: await diff(mine, tree), stat: await numstat(work, mine, tree), conflicts: [], theirs };
}

const under = (folder: string, path: string): string => (folder ? `${folder}/${path}` : path);

function list(lines: string[]): string {
  const more = lines.length - NAMED;
  return lines.slice(0, NAMED).map((l) => `- ${l}`).join("\n") + (more > 0 ? `\n- and ${more} more` : "");
}

/** `git diff --numstat` for people: `app/a.txt +2 -1`. */
function files(folder: string, stat: string): string[] {
  return stat.split("\n").filter(Boolean).map((l) => {
    const [more, less, path] = l.split("\t");
    return `${under(folder, path)} ${more === "-" ? "(binary)" : `+${more} -${less}`}`;
  });
}

/** Whether a patch goes on the work folder; null: yes. */
async function refused(m: Merged): Promise<string | null> {
  const r = await git(m.at.dir, ["apply", "--check", "--binary", "--whitespace=nowarn", "-"], {}, m.patch);
  return r.code === 0 ? null : r.err.trim();
}

/** The change of the helper as patches in the keep folder, for the agent to read. */
function keep(work: string, all: Merged[]): string[] {
  mkdirSync(join(work, ".ether/keep"), { recursive: true });
  return all.filter((m) => m.theirs.length).map((m) => {
    const path = `.ether/keep/helper-change${m.at.folder && `-${m.at.folder}`}.patch`;
    writeFileSync(join(work, path), m.theirs);
    return path;
  });
}

/**
 * Takes the change into the work folder `work`, in all repositories or in
 * none; the answer for the agent. `fetch` gives the bytes of pieces, and
 * `index` is a file for the temporary index.
 */
export async function take(
  work: string,
  repos: Into[],
  change: TakeRepo[],
  index: string,
  fetch: (refs: string[]) => Promise<Buffer>,
): Promise<{ text: string; is_error: boolean }> {
  const no = (text: string): { text: string; is_error: boolean } => ({ text, is_error: true });
  const all: Merged[] = [];
  try {
    for (const c of change) {
      const at = repos.find((r) => r.folder === c.folder);
      if (!at) throw new Error(`the repository in the folder ${c.folder} is not there`);
      all.push(await merge(at, index, c.start, await fetch(c.before), await fetch(c.after)));
    }
    if (!all.some((m) => m.theirs.length)) return { text: "The helper changed no file.", is_error: false };
    const both = all.flatMap((m) => m.conflicts.map((p) => under(m.at.folder, p)));
    const todo = all.filter((m) => m.patch.length);
    const why: string[] = [];
    if (!both.length) for (const m of todo) why.push(...[await refused(m)].filter((w) => w !== null));
    if (both.length || why.length) {
      const what = both.length
        ? `Your change and the change of the helper do not fit together in these files:\n${list(both)}`
        : `Something in your work folder is in the way:\n${why.join("\n")}`;
      const patches = keep(work, all);
      return no(
        `Nothing was taken, and your files are as they were. ${what}\n\n` +
          `The whole change of the helper is here as a patch, to read: ${patches.join(", ")}. Make the changes that you want by hand. ` +
          "If you took this change before and then edited the same lines, you have it already.",
      );
    }
    if (!todo.length) return { text: "You have the whole change of this helper already. Nothing changed.", is_error: false };
    for (const m of todo) good("git apply", await git(m.at.dir, ["apply", "--binary", "--whitespace=nowarn", "-"], {}, m.patch));
    const l = todo.flatMap((m) => files(m.at.folder, m.stat));
    return {
      text: `The change of the helper is in your files now. It is in no commit:\n${list(l)}\n\nIt is your change from here: read it and test it.`,
      is_error: false,
    };
  } catch (e) {
    return no(`The change of the helper could not be taken: ${(e as Error).message}`);
  }
}
