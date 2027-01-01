// Step files: what a checkpoint saves besides the session and the diff, and
// how a new sandbox gets it back. See docs/design/step-files.md.

import { createHash, randomBytes } from "node:crypto";
import { appendFileSync, chmodSync, existsSync, lstatSync, mkdirSync, readFileSync, renameSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import type { Stats } from "node:fs";
import { open } from "node:fs/promises";
import { dirname, join, resolve } from "node:path";

import { LinkClosed, PIECE, StoreError } from "./filelink.ts";
import type { FileLink } from "./filelink.ts";
import { GitTracker, restoreBranches, restoreGit } from "./gitstate.ts";
import type { Blob, Clone, Entry, GitState, Manifest, Piece, Repo, Why } from "./manifest.ts";
import { note, plainUrl } from "./manifest.ts";
import type { StageFiles } from "./protocol.ts";
import { innerLink, KEEP, scan } from "./scan.ts";
import type { Found, Scan } from "./scan.ts";
import { isSecretFile, isSecretName } from "./secrets.ts";
import { numstat, treeOf } from "./take.ts";
import { git, isRepo, pool } from "./workspace.ts";
import type { Change, Points, SavedChange } from "./workspace.ts";

/** The files named one by one in the list of what was not saved. */
const NAMED = 200;
/** A file changed this shortly before it was read is read again: a second write in the same clock tick would not show. */
const RACY_MS = 2000;
/** Other clones named one by one. */
const CLONES = 20;
/** Files that a restore writes at the same time. */
const WRITERS = 8;

interface Known {
  size: number;
  mtimeMs: number;
  ctimeMs: number;
  ino: number;
  /** When it was read. */
  at: number;
  secret: boolean;
  pieces: Piece[];
}

function sha(b: Buffer): string {
  return createHash("sha256").update(b).digest("hex");
}

/** Whether a path from a manifest may be written below the work folder. */
export function safePath(path: string, windows = process.platform === "win32"): boolean {
  if (!path || path.startsWith("/") || path.includes("\0")) return false;
  if (windows && /[\\:*?"<>|]/.test(path)) return false;
  return path.split("/").every((c) => {
    if (!c || c === "." || c === ".." || c.toLowerCase() === ".git" || /^git~\d+$/i.test(c)) return false;
    return !windows || (!/[. ]$/.test(c) && !/^(con|prn|aux|nul|com\d|lpt\d)(\.|$)/i.test(c));
  });
}

export interface StepOptions {
  work: string;
  /** The runner's own folder. */
  state: string;
  link: FileLink;
  files: StageFiles;
  /** The run's repositories. */
  repos: Place[];
  now?: () => number;
}

/** A repository of the run and its folder below the work folder; "" is the work folder itself. */
export interface Place {
  folder: string;
  host: string;
  name: string;
  /** The saved change and commits belong to this run's branch. */
  change: boolean;
}

/** A repository that is there, from its restore on. */
interface Tree {
  place: Place;
  dir: string;
  points: Points;
  /** With no repository in it, every file is saved. */
  repo: boolean;
  tracker: GitTracker | null;
  /** Of a subagent: what it started with; null when it is not known. */
  given: Given | null;
}

/** The change that a subagent started with, and the tree with it. */
interface Given {
  blob: Blob | null;
  tree: string;
  /** The last answer of `own`. */
  last?: { patch: Buffer; own: string };
}

/** Repositories whose local commits are looked at at the same time. */
const LOOKS = 4;

/** `path` of a repository as a path of the work folder. */
function under(folder: string, path: string): string {
  return folder ? (path ? `${folder}/${path}` : folder) : path;
}

function same(a: { host: string; name: string }, b: { host: string; name: string }): boolean {
  return a.host.toLowerCase() === b.host.toLowerCase() && a.name.toLowerCase() === b.name.toLowerCase();
}

/** A found file, and the repository that it is of; null: none. */
type Mine = Found & { of: Repo | null };

interface Looked extends Omit<Scan, "files"> {
  files: Mine[];
  secrets: Set<string>;
  repos: { t: Tree; r: Repo; c: Change }[];
}

export class StepFiles {
  private readonly o: StepOptions;
  private readonly now: () => number;
  private trees: Tree[] = [];
  /** By the path from the work folder. */
  private known = new Map<string, Known>();
  /** The pieces that the last manifest names, by hash. Only these may be named again. */
  private plain = new Map<string, Promise<string>>();
  private sealed = new Map<string, Promise<string>>();
  private last: { json: string; refs: string[] } | null = null;
  /** The newest manifest: what `restore` brings back, and what a step keeps of a repository that is not there. */
  private manifest: Manifest | null = null;
  private clones = new Map<string, { key: string; clone: Clone }>();
  private lost: string[] = [];
  /** The folders whose saved change did not come back. */
  private readonly broken = new Set<string>();

  constructor(o: StepOptions) {
    this.o = o;
    this.now = o.now ?? Date.now;
  }

  /**
   * In a kept sandbox, before anything else: goes on from the step files of
   * the run before, whose files are in the work folder, maybe newer than the
   * store has them. Nothing is read from the store, and an unchanged file is
   * not sent again. Fails if the newest manifest is not the last one of this
   * runner: the node may then use a new sandbox. Only pieces that this
   * manifest names are named again, because the node has deleted every other
   * one (also those of a step that failed).
   */
  async adopt(before: StepFiles | null): Promise<void> {
    const refs = this.o.files.manifest;
    if (!refs) return;
    const last = before?.last;
    if (!last || last.refs.join() !== refs.join()) throw new Error("the newest saved step is not the one of this sandbox");
    this.manifest = JSON.parse(last.json) as Manifest;
    const live = refsIn(this.manifest, refs);
    this.last = last;
    this.clones = before.clones;
    for (const [path, k] of before.known) if (k.pieces.every((p) => live.has(p.ref))) this.known.set(path, k);
    for (const [from, to] of [[before.plain, this.plain], [before.sealed, this.sealed]]) {
      for (const [h, p] of from) {
        const ref = await p.catch(() => null);
        if (ref !== null && live.has(ref)) to.set(h, p);
      }
    }
  }

  /** Reads the saved manifest. A missing one is no error: the saved diff is there. */
  async load(): Promise<void> {
    const refs = this.o.files.manifest;
    if (!refs) return;
    const b = await this.fetch({ pieces: refs.map((ref) => ({ ref })) });
    let m: Manifest | null = null;
    if (Buffer.isBuffer(b)) {
      try {
        m = JSON.parse(b.toString("utf8")) as Manifest;
      } catch {
        m = null;
      }
    }
    if (m?.v !== 1) {
      this.lost.push("ignored files, secret files and local commits: the store no longer has their list");
      return;
    }
    this.manifest = m;
    this.last = { json: (b as Buffer).toString("utf8"), refs };
    for (const r of m.repos) {
      if (this.o.repos.some((p) => same(p, r))) continue;
      this.lost.push(`${[r.host, r.name].filter(Boolean).join("/") || "the repository"}: its changes, commits and files (it is not a repository of this sandbox; its saved work is kept)`);
    }
  }

  /** The manifest's entry for a repository, whatever its folder was. */
  private saved(p: Place): Repo | null {
    return this.manifest?.repos.find((r) => same(p, r)) ?? null;
  }

  /** The saved change of the repository in `folder` to put back: the manifest's, so that it fits the files. */
  async change(folder: string, saved: SavedChange | null): Promise<SavedChange | null> {
    const place = this.o.repos.find((p) => p.folder === folder);
    const m = place ? this.saved(place) : null;
    if (!m || !place?.change || m.start === null) return saved;
    if (!m.patch) return { base: m.base ?? m.start, start: m.start, patch: "" };
    const b = await this.fetch(m.patch);
    if (Buffer.isBuffer(b)) return { base: m.base ?? m.start, start: m.start, patch: b };
    this.lost.push(`the newest change of ${folder || "the work folder"}: an older one may be there`);
    this.broken.add(folder);
    return saved;
  }

  /**
   * Brings commits and files back into the prepared repositories, and begins
   * to track them; the note for the agent. `points` has the repositories that
   * are there. The ones in `kept` were there already, with all their files;
   * with `kept`, the work folder is the one of the run before.
   */
  async restore(points: ReadonlyMap<string, Points>, kept: ReadonlySet<string> | null = null): Promise<string> {
    const m = this.manifest;
    // The whole manifest is news in a new sandbox only.
    const told: Manifest = m && !kept ? structuredClone(m) : empty();
    const files = m && !kept ? [...m.files] : [];
    const moved: string[] = [];
    for (const place of this.o.repos) {
      const p = points.get(place.folder);
      if (!p) continue;
      const dir = join(this.o.work, place.folder);
      const old = kept?.has(place.folder) ?? false;
      // A folder with no commit is one that the agent has, not a clone.
      const t: Tree = { place, dir, points: p, repo: p.start !== null && (await isRepo(dir)), tracker: null, given: null };
      const r = old ? null : this.saved(place);
      if (t.repo) {
        if (!place.folder) await exclude(dir);
        t.tracker = await GitTracker.open(dir, join(this.o.state, `gitstate-${this.trees.length}`), p, old);
        if (r?.git && place.change) await this.commits(t, r.git, r.start);
        if (r?.git_lost && place.change) this.lose(place.folder, r.git_lost);
        if (this.o.files.helper) t.given = await this.begun(t);
      }
      this.trees.push(t);
      files.push(...(r?.files ?? []).map((f) => ({ ...f, path: under(place.folder, f.path) })));
      if (r && r.folder !== place.folder) {
        moved.push(`${r.name || "the repository"}: ${place.folder || "the work folder itself"}${r.folder ? ` (it was ${r.folder})` : ""}`);
        if (!r.folder) into(told, place.folder);
      }
    }
    await this.write(files);
    // The agent finds its keep folder; a link in its place stays as it is.
    if (!this.linked(`${KEEP}/x`)) mkdirSync(join(this.o.work, KEEP), { recursive: true });
    return note(told, this.lost, moved);
  }

  /**
   * What a subagent started with in this repository. Null when that is not
   * sure: its own change is then not known, and nobody takes it.
   */
  private async begun(t: Tree): Promise<Given | null> {
    const { place, points, dir } = t;
    if (this.broken.has(place.folder) || points.start === null) return null;
    const r = this.saved(place);
    // A manifest that is there, but could not be read.
    if (!r && this.o.files.manifest && !this.manifest) return null;
    let patch: Buffer | "missing" | "sealed" | null = null;
    if (r) {
      if (r.given === undefined) return null;
      if (r.start !== points.start && (r.given || r.patch)) return null;
      if (r.given) patch = await this.fetch(r.given);
      if (typeof patch === "string") return null;
    }
    return { blob: r?.given ?? null, tree: await treeOf(dir, this.index(), points.start, patch) };
  }

  /** Of a subagent: the numstat of what it changed itself in the repository of `folder`. Undefined when that is not known. */
  async own(folder: string, c: Change): Promise<string | undefined> {
    const t = this.trees.find((x) => x.place.folder === folder);
    if (!t?.given || t.points.start === null) return undefined;
    if (!t.given.last?.patch.equals(c.patch)) {
      const now = await treeOf(t.dir, this.index(), t.points.start, c.patch);
      t.given.last = { patch: c.patch, own: await numstat(t.dir, t.given.tree, now) };
    }
    return t.given.last.own;
  }

  private index(): string {
    return join(this.o.state, "own-index");
  }

  private lose(folder: string, what: string): void {
    this.lost.push(folder ? `${folder}: ${what}` : what);
  }

  private async commits(t: Tree, g: GitState, start: string | null): Promise<void> {
    const { dir: work, place: { folder } } = t;
    if (start === null || start !== t.points.start) {
      // Mostly because the turn was shipped: the branch has its commits.
      const own = (await git(work, ["symbolic-ref", "-q", "HEAD"])).out.trim();
      const others = g.refs.filter((r) => r[0] !== own);
      const there = others.some((r) => r[0] === g.ref) || (await git(work, ["merge-base", "--is-ancestor", g.head, "HEAD"])).code === 0;
      if (!there) this.lose(folder, "local commits: the branch has moved on since");
      if (!others.length) return;
      const names = others.map((r) => r[0].replace("refs/heads/", "")).join(", ");
      const pack = g.pack ? await this.fetch(g.pack) : null;
      const e = pack === "missing" || pack === "sealed" ? this.why(pack) : await restoreBranches(work, others, pack);
      if (e) this.lose(folder, `the local branches ${names} (${e})`);
      return;
    }
    const pack = g.pack ? await this.fetch(g.pack) : null;
    if (pack === "missing" || pack === "sealed") {
      this.lose(folder, `local commits (${this.why(pack)}); their content is there as an uncommitted change`);
      return;
    }
    const e = await restoreGit(work, g, pack, start);
    if (e) this.lose(folder, `local commits (${e}); their content is there as an uncommitted change`);
    else await t.tracker!.adopt(g);
  }

  private why(w: "missing" | "sealed"): string {
    return w === "missing" ? "the store no longer has them" : "they are sealed for another owner, or the key has changed";
  }

  /** The bytes of a blob, and its pieces' hashes kept to name them again. */
  private async fetch(b: Blob): Promise<Buffer | "missing" | "sealed"> {
    const got = await Promise.all(
      b.pieces.map(async (p) => {
        await this.o.link.room();
        const d = await this.o.link.get(p.ref);
        if (!Buffer.isBuffer(d)) return d;
        const h = sha(d);
        if (p.sha !== undefined && p.sha !== h) return "missing" as const;
        (b.sealed ? this.sealed : this.plain).set(h, Promise.resolve(p.ref));
        p.sha = h;
        return d;
      }),
    );
    for (const g of got) if (!Buffer.isBuffer(g)) return g;
    return Buffer.concat(got as Buffer[]);
  }

  /** Whether a folder on the way to `path` is a link or a file. */
  private linked(path: string): boolean {
    let at = this.o.work;
    for (const c of path.split("/").slice(0, -1)) {
      at = join(at, c);
      try {
        if (!lstatSync(at).isDirectory()) return true;
      } catch {
        return false; // not there: it is made as a folder
      }
    }
    return false;
  }

  private there(path: string): Stats | null {
    try {
      return lstatSync(join(this.o.work, path));
    } catch {
      return null;
    }
  }

  private async write(files: Entry[]): Promise<void> {
    const todo = files.filter((f) => f.link === undefined);
    const one = async (): Promise<void> => {
      for (let f = todo.shift(); f; f = todo.shift()) {
        if (f.link !== undefined) continue;
        if (!safePath(f.path) || this.linked(f.path)) {
          this.lost.push(`${f.path} (its place is not safe)`);
          continue;
        }
        // The branch has the file by now, or the patch made it.
        if (this.there(f.path)) continue;
        const b = await this.fetch(f);
        if (!Buffer.isBuffer(b)) {
          this.lost.push(`${f.path} (${this.why(b)})`);
          continue;
        }
        const to = join(this.o.work, f.path);
        const tmp = join(dirname(to), `.ether-${randomBytes(8).toString("hex")}`);
        try {
          mkdirSync(dirname(to), { recursive: true });
          const mode = f.sealed ? 0o600 : f.mode & 0o777;
          writeFileSync(tmp, b, { flag: "wx", mode: 0o600 });
          chmodSync(tmp, mode);
          renameSync(tmp, to);
        } catch (e) {
          rmSync(tmp, { force: true });
          this.lost.push(`${f.path} (${(e as Error).message.split(",")[0]})`);
          continue;
        }
        const st = this.there(f.path);
        if (st) this.remember(f.path, st, f.sealed === true, f.pieces);
      }
    };
    await Promise.all(Array.from({ length: WRITERS }, one));
    // Links last: no file goes through one.
    for (const f of files) {
      if (f.link === undefined) continue;
      if (!safePath(f.path) || this.linked(f.path) || innerLink(f.path, f.link) === null) {
        this.lost.push(`${f.path} (its place is not safe)`);
      } else if (!this.there(f.path)) {
        try {
          mkdirSync(dirname(join(this.o.work, f.path)), { recursive: true });
          symlinkSync(f.link, join(this.o.work, f.path));
        } catch (e) {
          this.lost.push(`${f.path} (${(e as Error).message.split(",")[0]})`);
        }
      }
    }
  }

  private remember(path: string, st: Stats, secret: boolean, pieces: Piece[]): void {
    const { size, mtimeMs, ctimeMs, ino } = st;
    this.known.set(path, { size, mtimeMs, ctimeMs, ino, at: this.now(), secret, pieces });
  }

  private fresh(path: string, st: Stats): Known | null {
    const k = this.known.get(path);
    if (!k || k.size !== st.size || k.mtimeMs !== st.mtimeMs || k.ctimeMs !== st.ctimeMs || k.ino !== st.ino) return null;
    return k.at - Math.max(st.mtimeMs, st.ctimeMs) > RACY_MS ? k : null;
  }

  /** Stores a piece, or names the one that the last manifest has. */
  private async piece(data: Buffer, sealed: boolean): Promise<Piece> {
    const h = sha(data);
    const m = sealed ? this.sealed : this.plain;
    let p = m.get(h);
    if (!p) {
      p = this.o.link.put(data, sealed);
      m.set(h, p);
      p.catch(() => m.delete(h));
    }
    return { ref: await p, sha: h };
  }

  private async blob(data: Buffer, sealed: boolean): Promise<Blob> {
    const all: Promise<Piece>[] = [];
    for (let i = 0; i < data.length; i += PIECE) {
      await this.o.link.room();
      const p = this.piece(data.subarray(i, i + PIECE), sealed);
      p.catch(() => {});
      all.push(p);
    }
    return { ...(sealed ? { sealed } : {}), pieces: await Promise.all(all) };
  }

  /** Reads a file piece by piece and stores what the store lacks. */
  private async file(f: Found, secret: boolean, max: number): Promise<{ size: number; pieces: Promise<Piece>[] } | null> {
    const h = await open(join(this.o.work, f.path), "r");
    try {
      const pieces: Promise<Piece>[] = [];
      let size = 0;
      for (;;) {
        await this.o.link.room();
        const b = Buffer.allocUnsafe(PIECE);
        let n = 0;
        while (n < PIECE) {
          const r = await h.read(b, n, PIECE - n, null);
          if (!r.bytesRead) break;
          n += r.bytesRead;
        }
        if (n) {
          const p = this.piece(b.subarray(0, n), secret);
          p.catch(() => {});
          pieces.push(p);
        }
        size += n;
        if (size > max) return null; // it grows while it is read
        if (n < PIECE) return { size, pieces };
      }
    } finally {
      await h.close();
    }
  }

  /**
   * What the work folder holds besides the changes: the run's repositories,
   * and what is outside of them. All paths are from the work folder; `of`
   * says whose a file is.
   */
  private async look(changes: ReadonlyMap<string, Change>): Promise<Looked> {
    const out: Looked = { files: [], skipped: [], caches: [], clones: [], secrets: new Set(), repos: [] };
    const add = (s: Scan, folder: string, r: Repo | null): void => {
      for (const f of s.files) out.files.push({ ...f, path: under(folder, f.path), of: f.keep ? null : r });
      for (const x of s.skipped) out.skipped.push({ ...x, path: under(folder, x.path) });
      out.caches.push(...s.caches.map((p) => under(folder, p)));
      out.clones.push(...s.clones.map((p) => under(folder, p)));
    };
    let root = true;
    for (const t of this.trees) {
      const { folder, host, name } = t.place;
      const c = changes.get(folder);
      if (!c) continue;
      if (!folder) root = false;
      const s = await scan(t.dir, t.repo, this.o.state);
      if (!t.repo) {
        add(s, folder, null);
        continue;
      }
      const r: Repo = { host, name, folder, start: t.points.start, base: t.points.base, files: [], patch: null, ...(t.given ? { given: t.given.blob } : {}), git: null, git_lost: null };
      // New secret files that Git does not ignore: the diff leaves them out.
      const at = new Set(s.files.map((f) => f.path));
      for (const path of c.hidden) {
        const st = this.there(under(folder, path));
        if (st?.isFile() && !at.has(path)) s.files.push({ path, st, keep: false });
        out.secrets.add(under(folder, path));
      }
      add(folder ? { ...s, files: s.files.map((f) => ({ ...f, keep: false })) } : s, folder, r);
      out.clones.push(...c.nested.map((p) => under(folder, p)));
      out.repos.push({ t, r, c });
    }
    // The run's repositories are in folders: what is beside them.
    if (root) add(await scan(this.o.work, false, this.o.state, new Set(changes.keys())), "", null);
    return out;
  }

  /**
   * Saves the step; the refs of its manifest. Nothing goes to the store when
   * nothing changed. A repository with no entry in `changes` keeps what the
   * manifest before has of it. Fails with StoreError when the manifest or a
   * change cannot be stored: then the step has no checkpoint.
   */
  async step(changes: ReadonlyMap<string, Change>): Promise<string[]> {
    const { work, files: lim } = this.o;
    const s = await this.look(changes);
    // `m.files` has what is outside of the repositories.
    const m: Manifest = { ...empty(), caches: s.caches.sort() };
    const skip = [...s.skipped];
    const { secrets } = s;
    for (const f of s.files) {
      if (f.link !== undefined || secrets.has(f.path)) continue;
      const k = this.fresh(f.path, f.st);
      if (k ? k.secret : isSecretName(f.path) && isSecretFile(work, f.path)) secrets.add(f.path);
    }
    // Under the total the small and wanted ones come first.
    const rank = (f: Mine): number => (secrets.has(f.path) ? 0 : f.keep ? 1 : 2);
    s.files.sort((a, b) => rank(a) - rank(b) || (a.path < b.path ? -1 : 1));

    let total = 0;
    let count = 0;
    const entries = (f: Mine): Entry[] => (f.of ?? m).files;
    const own = (f: Mine): string => (f.of?.folder ? f.path.slice(f.of.folder.length + 1) : f.path);
    const went: { f: Mine; secret: boolean; size: number; pieces: Promise<Piece>[] }[] = [];
    const known = new Set<string>();
    for (const f of s.files) {
      const no = (why: Why): void => void skip.push({ path: f.path, size: f.st.size, why });
      const secret = secrets.has(f.path);
      if (count >= lim.max_count) {
        no("total");
        continue;
      }
      if (f.link !== undefined) {
        entries(f).push({ path: own(f), link: f.link });
        count++;
        continue;
      }
      const max = secret ? lim.max_secret : f.keep ? lim.max_total : lim.max_file;
      if (secret && !lim.secrets) no("no_key");
      else if (f.st.size > max) no(secret ? "secret_size" : f.keep ? "total" : "size");
      else if (total + f.st.size > lim.max_total) no("total");
      else {
        const k = this.fresh(f.path, f.st);
        if (k) {
          went.push({ f, secret, size: k.size, pieces: k.pieces.map((p) => Promise.resolve(p)) });
        } else {
          try {
            const sent = await this.file(f, secret, max);
            if (!sent) {
              no(secret ? "secret_size" : "size");
              continue;
            }
            went.push({ f, secret, ...sent });
          } catch (e) {
            if ((e as NodeJS.ErrnoException).code !== "ENOENT") no("unreadable");
            continue;
          }
        }
        total += f.st.size;
        count++;
      }
    }
    for (const w of went) {
      let pieces: Piece[];
      try {
        pieces = await Promise.all(w.pieces);
      } catch (e) {
        if (e instanceof LinkClosed) throw e;
        skip.push({ path: w.f.path, size: w.size, why: "store" });
        this.known.delete(w.f.path);
        continue;
      }
      if (!this.fresh(w.f.path, w.f.st)) this.remember(w.f.path, w.f.st, w.secret, pieces);
      known.add(w.f.path);
      entries(w.f).push({ path: own(w.f), mode: w.f.st.mode & 0o777, size: w.size, ...named({ pieces, ...(w.secret ? { sealed: true } : {}) }) });
    }
    for (const p of this.known.keys()) if (!known.has(p)) this.known.delete(p);

    await pool(LOOKS, s.repos, async ({ t, r, c }) => {
      if (c.patch.length) r.patch = await this.blob(c.patch, false);
      await this.history(t, r, c.hidden);
    });
    m.repos.push(...s.repos.map((x) => x.r));
    // A repository that is not there keeps its saved work.
    m.repos.push(...(this.manifest?.repos ?? []).filter((o) => !m.repos.some((r) => same(o, r))));
    for (const l of [m.files, ...s.repos.map((x) => x.r.files)]) l.sort((a, b) => (a.path < b.path ? -1 : 1));
    m.clones = await this.others(s.clones.sort());
    skip.sort((a, b) => (a.path < b.path ? -1 : 1));
    m.skipped = skip.slice(0, NAMED);
    m.more = Math.max(0, skip.length - NAMED);

    const json = JSON.stringify(m);
    if (this.last?.json !== json) this.last = { json, refs: (await this.blob(Buffer.from(json, "utf8"), false)).pieces.map((p) => p.ref) };
    this.manifest = m;
    this.only(m, this.last.refs);
    return this.last.refs;
  }

  /** Forgets each piece that the manifest does not name: the node may delete it. */
  private only(m: Manifest, own: string[]): void {
    const refs = refsIn(m, own);
    for (const map of [this.plain, this.sealed]) {
      for (const [h, p] of map) {
        void p.then(
          (ref) => {
            if (!refs.has(ref) && map.get(h) === p) map.delete(h);
          },
          () => {},
        );
      }
    }
  }

  /** The remote and the commit of the agent's own clones; asked of Git again only when one of its files changed. */
  private async others(folders: string[]): Promise<Clone[]> {
    const out: Clone[] = [];
    for (const folder of folders.slice(0, CLONES)) {
      const at = join(this.o.work, folder);
      const key = ["HEAD", "logs/HEAD", "config"].map((n) => {
        try {
          const st = lstatSync(join(at, ".git", n));
          return `${st.mtimeMs} ${st.size} ${st.ino}`;
        } catch {
          return "";
        }
      }).join();
      let k = this.clones.get(folder);
      if (k?.key !== key || !key.replaceAll(",", "")) {
        const [url, commit] = await Promise.all([
          git(at, ["config", "--get", "remote.origin.url"]),
          git(at, ["rev-parse", "--verify", "-q", "HEAD"]),
        ]);
        const u = url.code === 0 ? url.out.trim() : "";
        k = { key, clone: { folder, url: u ? plainUrl(u) : null, commit: commit.code === 0 ? commit.out.trim() : null } };
        this.clones.set(folder, k);
      }
      out.push(k.clone);
    }
    for (const f of this.clones.keys()) if (!folders.includes(f)) this.clones.delete(f);
    return out;
  }

  /** Local commits, branches and the staged state. The content is in the patch also when this fails. */
  private async history(t: Tree, m: Repo, hidden: string[]): Promise<void> {
    try {
      const g = await t.tracker!.look(hidden);
      m.git_lost = g.lost;
      if (!g.state) return;
      if (g.pack && !g.blob) {
        if (g.pack.length > this.o.files.max_pack) {
          m.git_lost = "local commits (too large); their content is there as an uncommitted change";
          return;
        }
        if (g.secret && !this.o.files.secrets) {
          m.git_lost = "local commits (one holds a secret file, and this deployment has no key to encrypt it); their other content is there as an uncommitted change";
          return;
        }
        g.blob = named(await this.blob(g.pack, g.secret));
        g.pack = null;
      }
      m.git = { ...g.state, pack: g.blob ?? null };
    } catch (e) {
      if (e instanceof LinkClosed) throw e;
      const why = e instanceof StoreError ? "the store did not take them" : (e as Error).message.slice(0, 200);
      m.git_lost = `local commits (${why}); their content is there as an uncommitted change`;
    }
  }
}

/** The run's keep folder stays out of a repository that is the work folder itself. */
async function exclude(dir: string): Promise<void> {
  const file = resolve(dir, (await git(dir, ["rev-parse", "--git-path", "info/exclude"])).out.trim());
  const had = existsSync(file) ? readFileSync(file, "utf8") : "";
  if (had.split("\n").includes("/.ether/")) return;
  mkdirSync(dirname(file), { recursive: true });
  appendFileSync(file, `${had && !had.endsWith("\n") ? "\n" : ""}/.ether/\n`);
}

/** The names in a manifest of a work folder that was the repository itself, as they are now that it has a folder. */
function into(m: Manifest, folder: string): void {
  const now = (p: string): string => (p.startsWith(".ether/") ? p : under(folder, p));
  m.skipped = m.skipped.map((s) => ({ ...s, path: now(s.path) }));
  m.caches = m.caches.map(now);
  m.clones = m.clones.map((c) => ({ ...c, folder: now(c.folder) }));
}

/** Every ref that a manifest names, and `own`, those of its own pieces. */
function refsIn(m: Manifest, own: string[]): Set<string> {
  const refs = new Set(own);
  for (const l of [m.files, ...m.repos.map((r) => r.files)]) {
    for (const f of l) if (f.link === undefined) for (const p of f.pieces) refs.add(p.ref);
  }
  for (const r of m.repos) for (const b of [r.patch, r.given, r.git?.pack]) for (const p of b?.pieces ?? []) refs.add(p.ref);
  return refs;
}

/** A blob as the manifest names it: no hash for sealed pieces. */
function named(b: Blob): Blob {
  return b.sealed ? { sealed: true, pieces: b.pieces.map((p) => ({ ref: p.ref })) } : { pieces: b.pieces };
}

function empty(): Manifest {
  return { v: 1, repos: [], files: [], clones: [], skipped: [], more: 0, caches: [] };
}
