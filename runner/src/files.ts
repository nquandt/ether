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
import type { Found } from "./scan.ts";
import { isSecretFile, isSecretName } from "./secrets.ts";
import { git, isRepo } from "./workspace.ts";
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
  /** The run's repository, in the work folder itself; null: none. */
  repo?: { host: string; name: string } | null;
  now?: () => number;
}

export class StepFiles {
  private readonly o: StepOptions;
  private readonly now: () => number;
  private repo = false;
  private tracker: GitTracker | null = null;
  private points: Points = { base: null, start: null };
  private known = new Map<string, Known>();
  /** The pieces that the last manifest names, by hash. Only these may be named again. */
  private plain = new Map<string, Promise<string>>();
  private sealed = new Map<string, Promise<string>>();
  private last: { json: string; refs: string[] } | null = null;
  private manifest: Manifest | null = null;
  /** The manifest's entry for the repository of this sandbox. */
  private saved: Repo | null = null;
  private clones = new Map<string, { key: string; clone: Clone }>();
  private lost: string[] = [];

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
    const live = refsIn(JSON.parse(last.json) as Manifest, refs);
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
    const { host, name } = this.id;
    for (const r of m.repos) {
      if (r.folder === "" && r.host === host && r.name === name) this.saved = r;
      else this.lost.push(`${[r.host, r.name].filter(Boolean).join("/") || "the repository"}: its changes, commits and files (it is not a repository of this sandbox)`);
    }
  }

  private get id(): { host: string; name: string } {
    return this.o.repo ?? { host: "", name: "" };
  }

  /** The saved change to put back: the manifest's, so that it fits the files. */
  async change(saved: SavedChange | null): Promise<SavedChange | null> {
    const m = this.saved;
    if (!m || !this.o.files.change || m.start === null) return saved;
    if (!m.patch) return { base: m.base ?? m.start, start: m.start, patch: "" };
    const b = await this.fetch(m.patch);
    if (Buffer.isBuffer(b)) return { base: m.base ?? m.start, start: m.start, patch: b };
    this.lost.push("the newest change of the work folder: an older one may be there");
    return saved;
  }

  /**
   * Brings commits and files back into the prepared work folder, and begins
   * to track it; the note for the agent. With `kept` they are all there.
   */
  async restore(points: Points, kept = false): Promise<string> {
    this.points = points;
    // A folder with no commit is one that the agent has, not a clone.
    this.repo = points.start !== null && (await isRepo(this.o.work));
    const m = this.manifest;
    if (this.repo) {
      const p = (await git(this.o.work, ["rev-parse", "--git-path", "info/exclude"])).out.trim();
      const exclude = resolve(this.o.work, p);
      const had = existsSync(exclude) ? readFileSync(exclude, "utf8") : "";
      if (!had.split("\n").includes("/.ether/")) {
        mkdirSync(dirname(exclude), { recursive: true });
        appendFileSync(exclude, `${had && !had.endsWith("\n") ? "\n" : ""}/.ether/\n`);
      }
      this.tracker = await GitTracker.open(this.o.work, join(this.o.state, "gitstate"), points, kept);
      const r = this.saved;
      if (r?.git && this.o.files.change) await this.commits(r.git, r.start);
      if (r?.git_lost && this.o.files.change) this.lost.push(r.git_lost);
    }
    if (m) await this.write([...m.files, ...(this.saved?.files ?? [])]);
    // The agent finds its keep folder; a link in its place stays as it is.
    if (!this.linked(`${KEEP}/x`)) mkdirSync(join(this.o.work, KEEP), { recursive: true });
    const text = m || this.lost.length ? note(m ?? empty(), this.lost) : "";
    this.manifest = null;
    this.saved = null;
    return text;
  }

  private async commits(g: GitState, start: string | null): Promise<void> {
    if (start === null || start !== this.points.start) {
      // Mostly because the turn was shipped: the branch has its commits.
      const { work } = this.o;
      const own = (await git(work, ["symbolic-ref", "-q", "HEAD"])).out.trim();
      const others = g.refs.filter((r) => r[0] !== own);
      const there = others.some((r) => r[0] === g.ref) || (await git(work, ["merge-base", "--is-ancestor", g.head, "HEAD"])).code === 0;
      if (!there) this.lost.push("local commits: the branch has moved on since");
      if (!others.length) return;
      const names = others.map((r) => r[0].replace("refs/heads/", "")).join(", ");
      const pack = g.pack ? await this.fetch(g.pack) : null;
      const e = pack === "missing" || pack === "sealed" ? this.why(pack) : await restoreBranches(work, others, pack);
      if (e) this.lost.push(`the local branches ${names} (${e})`);
      return;
    }
    const pack = g.pack ? await this.fetch(g.pack) : null;
    if (pack === "missing" || pack === "sealed") {
      this.lost.push(`local commits (${this.why(pack)}); their content is there as an uncommitted change`);
      return;
    }
    const e = await restoreGit(this.o.work, g, pack, start);
    if (e) this.lost.push(`local commits (${e}); their content is there as an uncommitted change`);
    else await this.tracker!.adopt(g);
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
   * Saves the step; the refs of its manifest. Nothing goes to the store when
   * nothing changed. Fails with StoreError when the manifest or the change
   * cannot be stored: then the step has no checkpoint.
   */
  async step(c: Change): Promise<string[]> {
    const { work, files: lim } = this.o;
    const s = await scan(work, this.repo, this.o.state);
    const m: Manifest = { ...empty(), caches: s.caches.sort() };
    // What is saved of the run's repository; `m` itself has what is outside.
    const r: Repo | null = this.repo
      ? { ...this.id, folder: "", start: this.points.start, base: this.points.base, files: [], patch: null, git: null, git_lost: null }
      : null;
    const skip = [...s.skipped];
    const at = new Set(s.files.map((f) => f.path));
    // New secret files that Git does not ignore: the diff leaves them out.
    const hidden = this.repo ? c.hidden : [];
    for (const path of hidden) {
      const st = this.there(path);
      if (st?.isFile() && !at.has(path)) s.files.push({ path, st, keep: false });
    }
    const secrets = new Set<string>(hidden);
    for (const f of s.files) {
      if (f.link !== undefined || secrets.has(f.path)) continue;
      const k = this.fresh(f.path, f.st);
      if (k ? k.secret : isSecretName(f.path) && isSecretFile(work, f.path)) secrets.add(f.path);
    }
    // Under the total the small and wanted ones come first.
    const rank = (f: Found): number => (secrets.has(f.path) ? 0 : f.keep ? 1 : 2);
    s.files.sort((a, b) => rank(a) - rank(b) || (a.path < b.path ? -1 : 1));

    let total = 0;
    let count = 0;
    const went: { f: Found; secret: boolean; size: number; pieces: Promise<Piece>[] }[] = [];
    const known = new Set<string>();
    for (const f of s.files) {
      const no = (why: Why): void => void skip.push({ path: f.path, size: f.st.size, why });
      const secret = secrets.has(f.path);
      if (count >= lim.max_count) {
        no("total");
        continue;
      }
      if (f.link !== undefined) {
        (r && !f.keep ? r : m).files.push({ path: f.path, link: f.link });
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
      (r && !w.f.keep ? r : m).files.push({ path: w.f.path, mode: w.f.st.mode & 0o777, size: w.size, ...named({ pieces, ...(w.secret ? { sealed: true } : {}) }) });
    }
    for (const p of this.known.keys()) if (!known.has(p)) this.known.delete(p);

    if (r) {
      if (c.patch.length) r.patch = await this.blob(c.patch, false);
      await this.history(r, hidden);
      m.repos.push(r);
    }
    for (const l of [m.files, r?.files ?? []]) l.sort((a, b) => (a.path < b.path ? -1 : 1));
    m.clones = await this.others([...s.clones, ...(r ? c.nested : [])].sort());
    skip.sort((a, b) => (a.path < b.path ? -1 : 1));
    m.skipped = skip.slice(0, NAMED);
    m.more = Math.max(0, skip.length - NAMED);

    const json = JSON.stringify(m);
    if (this.last?.json !== json) this.last = { json, refs: (await this.blob(Buffer.from(json, "utf8"), false)).pieces.map((p) => p.ref) };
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
  private async history(m: Repo, hidden: string[]): Promise<void> {
    try {
      const g = await this.tracker!.look(hidden);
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

/** Every ref that a manifest names, and `own`, those of its own pieces. */
function refsIn(m: Manifest, own: string[]): Set<string> {
  const refs = new Set(own);
  for (const l of [m.files, ...m.repos.map((r) => r.files)]) {
    for (const f of l) if (f.link === undefined) for (const p of f.pieces) refs.add(p.ref);
  }
  for (const r of m.repos) for (const b of [r.patch, r.git?.pack]) for (const p of b?.pieces ?? []) refs.add(p.ref);
  return refs;
}

/** A blob as the manifest names it: no hash for sealed pieces. */
function named(b: Blob): Blob {
  return b.sealed ? { sealed: true, pieces: b.pieces.map((p) => ({ ref: p.ref })) } : { pieces: b.pieces };
}

function empty(): Manifest {
  return { v: 1, repos: [], files: [], clones: [], skipped: [], more: 0, caches: [] };
}
