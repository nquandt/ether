// What the work folder holds that Git's diff does not: ignored files, or
// every file where the work folder has no repository. See
// docs/design/step-files.md, "What is saved".

import { lstatSync, readdirSync, readlinkSync } from "node:fs";
import type { Stats } from "node:fs";
import { isAbsolute, join, posix, relative, resolve, sep } from "node:path";

import type { Why } from "./manifest.ts";
import { git, split } from "./workspace.ts";

/** Folders that a tool fills again by itself. */
export const CACHES = new Set([
  "node_modules", "bower_components", ".pnpm-store", ".yarn", ".npm",
  ".venv", "venv", "virtualenv", "__pycache__", "site-packages", ".pytest_cache", ".mypy_cache", ".ruff_cache", ".tox", ".nox", ".ipynb_checkpoints",
  ".gradle", ".m2", ".cargo", ".nuget", ".terraform",
  ".next", ".nuxt", ".svelte-kit", ".angular", ".astro", ".vite", ".turbo", ".parcel-cache", ".expo", ".docusaurus",
  ".cache", ".ccache", ".sass-cache", ".eslintcache", ".nyc_output",
]);
/** Build output, only where Git ignores it: the names are common words. */
export const BUILD = new Set(["target", "dist", "build", "out", "output", "bin", "obj", "coverage", "cmake-build-debug", "cmake-build-release", ".output"]);

/** What the agent wants kept, below the work folder. */
export const KEEP = ".ether/keep";

export interface Found {
  path: string;
  st: Stats;
  /** Below the keep folder. */
  keep: boolean;
  link?: string;
}

export interface Scan {
  files: Found[];
  skipped: { path: string; size: number; why: Why }[];
  caches: string[];
  /** Folders with a repository of their own; "" is the work folder. */
  clones: string[];
}

/** Where a symlink below `work` leads, if it stays there; null if not. */
export function innerLink(path: string, target: string): string | null {
  const t = sep === "\\" ? target.replaceAll("\\", "/") : target;
  if (isAbsolute(target) || t.startsWith("/") || !t) return null;
  const at = posix.normalize(posix.join(posix.dirname(path), t));
  if (at === ".." || at.startsWith("../")) return null;
  if (at.split("/").some((c) => c.toLowerCase() === ".git")) return null;
  return t;
}

/** `path` relative to `work` with slashes, or null when it is not below. */
function below(work: string, path: string): string | null {
  const r = relative(resolve(work), resolve(path));
  if (!r || r === ".." || r.startsWith(`..${sep}`) || isAbsolute(r)) return null;
  return r.split(sep).join("/");
}

/**
 * Looks at the work folder, or at a repository in it. `repo`: only what Git
 * ignores; `state` is the runner's own folder, never saved; `apart` are
 * folders that are looked at on their own.
 */
export async function scan(work: string, repo: boolean, state: string, apart: ReadonlySet<string> = new Set()): Promise<Scan> {
  const out: Scan = { files: [], skipped: [], caches: [], clones: [] };
  const own = below(work, state);
  let seen = 0;

  const one = async (path: string, inIgnored: boolean): Promise<void> => {
    if (path === own || apart.has(path)) return;
    if (path === ".git") {
      // A repository that the agent made in a folder without one: the files are saved, its history is not.
      out.clones.push("");
      return;
    }
    if (path.includes("\uFFFD")) {
      out.skipped.push({ path, size: 0, why: "name" });
      return;
    }
    const keep = path.startsWith(`${KEEP}/`);
    let st: Stats;
    try {
      st = lstatSync(join(work, path));
    } catch {
      return; // gone since the listing
    }
    // A long listing must not hold the connection's pings.
    if (++seen % 500 === 0) await new Promise((r) => setImmediate(r));
    if (st.isSymbolicLink()) {
      const link = innerLink(path, readlinkSync(join(work, path)));
      if (link === null) out.skipped.push({ path, size: 0, why: "link" });
      else out.files.push({ path, st, keep, link });
      return;
    }
    if (st.isFile()) {
      out.files.push({ path, st, keep });
      return;
    }
    if (!st.isDirectory()) {
      out.skipped.push({ path, size: 0, why: "special" });
      return;
    }
    const name = path.slice(path.lastIndexOf("/") + 1);
    if (!keep && (CACHES.has(name) || (inIgnored && BUILD.has(name)))) {
      out.caches.push(path);
      return;
    }
    let names: string[];
    try {
      names = readdirSync(join(work, path));
    } catch {
      out.skipped.push({ path, size: 0, why: "unreadable" });
      return;
    }
    if (names.includes(".git")) {
      out.clones.push(path);
      return;
    }
    for (const n of names.sort()) await one(`${path}/${n}`, inIgnored);
  };

  if (repo) {
    const r = await git(work, ["ls-files", "-z", "--others", "--ignored", "--exclude-standard", "--directory"]);
    if (r.code !== 0) throw new Error(`git ls-files for a checkpoint failed: ${r.err.trim()}`);
    for (const p of split(r.out)) await one(p.replace(/\/$/, ""), true);
  } else {
    for (const n of readdirSync(work).sort()) await one(n, false);
  }
  return out;
}
