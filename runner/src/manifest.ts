// The manifest of a step: everything that a checkpoint holds besides the
// session. See docs/design/step-files.md, "Format".

export interface Piece {
  ref: string;
  /** None for a sealed piece. */
  sha?: string;
}

export interface Blob {
  sealed?: true;
  pieces: Piece[];
}

export type Entry =
  | { path: string; link: string }
  | ({ path: string; mode: number; size: number; link?: undefined } & Blob);

export interface GitState {
  /** The commit of HEAD, and its branch (null: detached). */
  head: string;
  ref: string | null;
  /** The local branches, `refs/heads/...` to commit. */
  refs: [string, string][];
  /** A commit on HEAD with the staged tree, if something is staged. */
  staged: string | null;
  pack: Blob | null;
}

export type Why = "size" | "total" | "secret_size" | "no_key" | "store" | "unreadable" | "link" | "special" | "name";

/** What is saved of one repository of the work folder. */
export interface Repo {
  /** The Git host and the repository's path there; "" for a repository with no remote of the run. */
  host: string;
  name: string;
  /** Its folder below the work folder; "" is the work folder itself. */
  folder: string;
  start: string | null;
  base: string | null;
  /** Ignored and secret files; the paths are from the repository's folder. */
  files: Entry[];
  patch: Blob | null;
  /**
   * Of a subagent: the patch against `start` that it started with, the change
   * of its parent (null: none). Not there when it is not known.
   */
  given?: Blob | null;
  git: GitState | null;
  /** Why local commits or the staged state are not in it. */
  git_lost: string | null;
}

/** A repository that the agent cloned or made itself: named, not saved. */
export interface Clone {
  folder: string;
  /** Without user name and password; null: no remote. */
  url: string | null;
  commit: string | null;
}

export interface Manifest {
  v: 1;
  /** One entry for each repository, also for one that this sandbox does not have. */
  repos: Repo[];
  /** The files outside of every repository of the list, and the keep folder. */
  files: Entry[];
  clones: Clone[];
  /** The paths here are from the work folder. */
  skipped: { path: string; size: number; why: Why }[];
  /** Files not saved beyond the ones in `skipped`. */
  more: number;
  caches: string[];
}

const WHY: Record<Why, string> = {
  size: "too large",
  total: "over the total for saved files",
  secret_size: "too large for a secret file",
  no_key: "a secret file, and this deployment has no key to encrypt it",
  store: "the store did not take it",
  unreadable: "could not be read",
  link: "a link that leads out of the work folder",
  special: "not a normal file",
  name: "its name is not UTF-8",
};

function mb(n: number): string {
  return n < 1024 * 1024 ? `${Math.ceil(n / 1024)} KiB` : `${Math.round(n / 1024 / 1024)} MiB`;
}

/** The host and the path of a remote, without credentials and `.git`. */
export function repoName(remote: string): { host: string; name: string } {
  let host = "";
  let name = remote;
  try {
    const u = new URL(remote.includes("://") ? remote : `https://${remote}`);
    host = u.host;
    name = decodeURIComponent(u.pathname);
  } catch {
    // not a URL: the whole of it is the name
  }
  return { host, name: name.replace(/^\/+|\/+$/g, "").replace(/\.git$/, "") };
}

/** The short name of a repository for people, `team/app`. */
export function shortName(remote: string): string {
  return repoName(remote).name.replace("/_git/", "/");
}

/** A URL that people and the store may see: no user name, password, query or fragment. */
export function plainUrl(url: string): string {
  try {
    const u = new URL(url);
    if (u.protocol === "file:" || !u.host) return u.protocol === "file:" ? url : "a remote that is not a URL";
    return `${u.protocol}//${u.host}${u.pathname}`;
  } catch {
    // `git@host:path` or a folder: no password has a place there.
    return url.split(/[?#]/)[0];
  }
}

/** At most `max` names, and how many more. */
function some(l: string[], max: number, more = 0): string {
  const rest = l.length - max + more;
  return l.slice(0, max).join("\n") + (rest > 0 ? `\n- and ${rest} more` : "");
}

/**
 * What the agent must know after a restore; "" when everything is back.
 * `moved`: the repositories whose folder is not the one of before.
 */
export function note(m: Manifest, lost: string[], moved: string[] = []): string {
  const out: string[] = [];
  if (moved.length) {
    const l = moved.map((s) => `- ${s}`);
    out.push(`Each repository now has its own folder. Paths of earlier messages began in the repository; put the folder before them:\n${some(l, 20)}`);
  }
  if (m.skipped.length) {
    const l = m.skipped.map((s) => `- ${s.path} (${s.size ? `${mb(s.size)}, ` : ""}${WHY[s.why] ?? s.why})`);
    out.push(`These files were in the work folder and were not saved. They are gone:\n${some(l, 30, m.more)}`);
  }
  if (lost.length) out.push(`These could not be brought back:\n${some(lost.map((l) => `- ${l}`), 30)}`);
  if (m.clones.length) {
    const l = m.clones.map((c) => `- ${c.folder || "."} (${c.url ?? "no remote"}${c.commit ? `, at ${c.commit.slice(0, 12)}` : ""})`);
    out.push(`These other repositories were in the work folder and were not saved. Clone them again if you need them:\n${some(l, 20)}`);
  }
  if (m.caches.length) {
    out.push(`Cache and build folders are never saved. Make these again if you need them: ${some(m.caches, 20).replaceAll("\n", ", ")}.`);
  }
  if (!out.length) return "";
  return `This work folder was brought back in a new sandbox.\n\n${out.join("\n\n")}`;
}
