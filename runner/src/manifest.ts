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

export type Why = "size" | "total" | "secret_size" | "no_key" | "store" | "unreadable" | "link" | "special" | "repository" | "name";

export interface Manifest {
  v: 1;
  start: string | null;
  base: string | null;
  files: Entry[];
  patch: Blob | null;
  git: GitState | null;
  /** Why local commits or the staged state are not in it. */
  git_lost: string | null;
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
  repository: "a Git repository of its own",
  name: "its name is not UTF-8",
};

function mb(n: number): string {
  return n < 1024 * 1024 ? `${Math.ceil(n / 1024)} KiB` : `${Math.round(n / 1024 / 1024)} MiB`;
}

/** At most `max` names, and how many more. */
function some(l: string[], max: number, more = 0): string {
  const rest = l.length - max + more;
  return l.slice(0, max).join("\n") + (rest > 0 ? `\n- and ${rest} more` : "");
}

/** What the agent must know after a restore; "" when everything is back. */
export function note(m: Manifest, lost: string[]): string {
  const out: string[] = [];
  if (m.skipped.length) {
    const l = m.skipped.map((s) => `- ${s.path} (${s.size ? `${mb(s.size)}, ` : ""}${WHY[s.why] ?? s.why})`);
    out.push(`These files were in the work folder and were not saved. They are gone:\n${some(l, 30, m.more)}`);
  }
  if (lost.length) out.push(`These could not be brought back:\n${some(lost.map((l) => `- ${l}`), 30)}`);
  if (m.caches.length) {
    out.push(`Cache and build folders are never saved. Make these again if you need them: ${some(m.caches, 20).replaceAll("\n", ", ")}.`);
  }
  if (!out.length) return "";
  return `This work folder was brought back in a new sandbox.\n\n${out.join("\n\n")}`;
}
