// The node's side of step files, in memory, for the tests and the
// measurement: it stores pieces by ref and counts what goes over the wire.

import { mkdtempSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

import { FileLink } from "../src/filelink.ts";
import { StepFiles } from "../src/files.ts";
import type { Manifest } from "../src/manifest.ts";
import type { Down, StageFiles, Up } from "../src/protocol.ts";
import { change, git, prepare } from "../src/workspace.ts";
import type { Change, Points } from "../src/workspace.ts";

export const LIMITS: StageFiles = {
  manifest: null,
  change: true,
  secrets: true,
  max_file: 20 << 20,
  max_total: 500 << 20,
  max_secret: 1 << 20,
  max_count: 20000,
  max_pack: 100 << 20,
};

export function temp(name = "step-"): string {
  return mkdtempSync(join(tmpdir(), name));
}

export async function must(cwd: string, ...args: string[]): Promise<string> {
  const r = await git(cwd, ["-c", "user.name=t", "-c", "user.email=t@example.invalid", ...args]);
  if (r.code !== 0) throw new Error(`git ${args.join(" ")}: ${r.err}`);
  return r.out.trimEnd();
}

/** The pieces of one thread. */
export class Store {
  readonly pieces = new Map<string, { data: Buffer; sealed: boolean }>();
  puts = 0;
  gets = 0;
  bytes = 0;
  /** Refuses the pieces that it is true for. */
  refuse: (data: Buffer) => boolean = () => false;

  answer(f: Up): Down | null {
    if (f.type === "file_put") {
      const data = Buffer.from(f.data, "base64");
      this.puts++;
      this.bytes += data.length;
      if (this.refuse(data)) return { type: "file_ref", call: f.call, ref: null, error: "store" };
      const ref = `${f.sealed ? "s" : "p"}${this.puts}`;
      this.pieces.set(ref, { data, sealed: f.sealed });
      return { type: "file_ref", call: f.call, ref, error: null };
    }
    if (f.type === "file_get") {
      this.gets++;
      const p = this.pieces.get(f.ref);
      return { type: "file_data", call: f.call, data: p ? p.data.toString("base64") : null, error: p ? null : "missing" };
    }
    return null;
  }

  link(): FileLink {
    const link: FileLink = new FileLink({
      knows: () => true,
      whenReady: () => Promise.resolve(),
      sendLive: (f) => {
        const d = this.answer(f);
        setImmediate(() => link.onDown(d as Extract<Down, { type: "file_ref" }>));
        return true;
      },
    });
    return link;
  }

  /** The manifest, as the node would keep it. */
  read(refs: string[]): Manifest {
    return JSON.parse(Buffer.concat(refs.map((r) => this.pieces.get(r)!.data)).toString("utf8")) as Manifest;
  }

  /** What the node does after the commit of a manifest: nothing else is needed any more. */
  keepOnly(refs: string[]): void {
    const m = this.read(refs);
    const live = new Set(refs);
    const files = [m.files, ...m.repos.map((r) => r.files)].flat();
    const blobs = m.repos.flatMap((r) => [r.patch, r.git?.pack ?? null]);
    for (const f of files) if (f.link === undefined) f.pieces.forEach((p) => live.add(p.ref));
    for (const b of blobs) b?.pieces.forEach((p) => live.add(p.ref));
    for (const r of [...this.pieces.keys()]) if (!live.has(r)) this.pieces.delete(r);
  }
}

export interface Box {
  work: string;
  points: Points;
  files: StepFiles;
  told: string;
  /** One step: the manifest's refs, and the change that people see. */
  step: () => Promise<{ refs: string[]; change: Change }>;
}

/** A sandbox: its work folder is a clone of `origin`, or empty without one. */
export async function box(store: Store, origin: string | null, manifest: string[] | null = null, limits: Partial<StageFiles> = {}): Promise<Box> {
  const state = temp("state-");
  const work = join(temp("work-"), "w");
  if (origin) await must(state, "clone", "-q", origin, work);
  const files = new StepFiles({
    work,
    state,
    link: store.link(),
    files: { ...LIMITS, ...limits, manifest },
    repo: origin ? { host: "git.example", name: "team/app" } : null,
  });
  await files.load();
  const diff = await files.change(null);
  const points = await prepare(work, {
    type: "stage", work, instructions: "", model: "echo", api: "openai-completions", tools: [],
    session: null, answer: null, restore: null, git: null, diff,
  });
  const told = await files.restore(points);
  const step = async (): Promise<{ refs: string[]; change: Change }> => {
    const c = await change(work, join(state, "ckpt-index"), points);
    return { refs: await files.step(c), change: c };
  };
  return { work, points, files, told, step };
}

/** A repository to clone, with a `.gitignore` for `/local/` and `*.log`. */
export async function origin(more: (dir: string) => void = () => {}): Promise<string> {
  const d = temp("origin-");
  await must(d, "init", "-q", "-b", "main");
  const { writeFileSync } = await import("node:fs");
  writeFileSync(join(d, ".gitignore"), "/local/\nnode_modules/\ndist/\n*.log\n");
  writeFileSync(join(d, "README.md"), "hello\n");
  more(d);
  await must(d, "add", "-A", "-f");
  await must(d, "commit", "-q", "-m", "first");
  return d;
}
