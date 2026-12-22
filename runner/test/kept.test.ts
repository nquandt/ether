// Step files in a kept sandbox (docs/design/step-files.md, "In a kept
// sandbox"): the next run goes on with the files that are there, and a new
// sandbox after it has them too.

import assert from "node:assert/strict";
import { existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { test } from "node:test";
import { pathToFileURL } from "node:url";

import { StoreError } from "../src/filelink.ts";
import { StepFiles } from "../src/files.ts";
import type { Stage } from "../src/protocol.ts";
import { change, prepare, ship } from "../src/workspace.ts";
import type { Points } from "../src/workspace.ts";
import { LIMITS, must, origin, Store, temp } from "./step-store.ts";

const read = (work: string, path: string): string => readFileSync(join(work, path), "utf8");
function put(work: string, path: string, data: string): void {
  mkdirSync(dirname(join(work, path)), { recursive: true });
  writeFileSync(join(work, path), data);
}

/** A sandbox through its runs, as main.ts drives it. */
class Box {
  readonly state = temp("state-");
  readonly work = temp("work-");
  files: StepFiles | null = null;
  points: Points = { base: null, start: null };
  told = "";
  readonly store: Store;
  readonly from: string | null;
  constructor(store: Store, from: string | null) {
    this.store = store;
    this.from = from;
  }

  /** The next run: the first one in a new sandbox, a later one in the kept one. */
  async run(manifest: string[] | null, goesOn = true, unshipped = false): Promise<void> {
    const before = this.files;
    const files = new StepFiles({
      work: this.work, state: this.state, link: this.store.link(), files: { ...LIMITS, manifest, change: goesOn },
      repos: [{ folder: "", change: goesOn, ...(this.from ? { host: "git.example", name: "team/app" } : { host: "", name: "" }) }],
    });
    if (before) await files.adopt(before);
    else await files.load();
    const st = this.stage;
    if (st.git) st.git.kept = unshipped;
    this.points = await prepare(this.work, { ...st, diff: before ? null : await files.change("", null) }, null, before !== null, this.points);
    this.told = await files.restore(new Map([["", this.points]]), before && new Set([""]));
    this.files = files;
  }

  private get stage(): Stage {
    return {
      type: "stage", work: this.work, instructions: "", model: "echo", api: "openai-completions", tools: [],
      session: null, answer: null, restore: null, diff: null,
      git: this.from
        ? { remote: pathToFileURL(this.from).href, base: "main", branch: "ether/x", author: { name: "t", email: "t@example.invalid" } }
        : null,
    };
  }

  async step(): Promise<string[]> {
    return this.files!.step(new Map([["", await change(this.work, join(this.state, "ckpt-index"), this.points)]]));
  }

  async ship(): Promise<void> {
    const r = await ship(this.work, "Ship it", this.stage.git, null, this.points.start);
    assert.equal(r.error, null);
  }
}

/** Every piece that the manifest names is in the store. */
function complete(store: Store, refs: string[]): void {
  const m = store.read(refs);
  const all = [m.files, ...m.repos.map((r) => r.files)].flat().flatMap((f) => (f.link === undefined ? f.pieces : []));
  for (const r of m.repos) all.push(...(r.patch?.pieces ?? []), ...(r.git?.pack?.pieces ?? []));
  assert.ok(all.length > 0);
  for (const p of all) assert.ok(store.pieces.has(p.ref), `${p.ref} is gone`);
}

test("in a kept sandbox the newer file stays, nothing is read, and only what changed is sent", async () => {
  const store = new Store();
  const a = new Box(store, await origin());
  await a.run(null);
  for (let i = 0; i < 20; i++) put(a.work, `local/f${i}`, `file ${i}\n`);
  put(a.work, ".env", "TOKEN=s3cret\n");
  put(a.work, ".ether/keep/note", "kept\n");
  put(a.work, "node_modules/dep.js", "dep\n");
  const refs = await a.step();

  // A step whose manifest the store refuses: its pieces are in no commit.
  put(a.work, "local/late", "late\n");
  store.refuse = (d) => d.includes('"v":1');
  await assert.rejects(a.step(), StoreError);
  store.refuse = () => false;
  await a.ship();

  // Between the runs a process changes a file. Then the next run starts:
  // the node deletes what the newest manifest does not name.
  put(a.work, "local/f0", "newer\n");
  store.keepOnly(refs);
  const { puts, gets } = store;
  await a.run(refs);
  assert.equal(a.told, "");
  assert.deepEqual([store.puts, store.gets], [puts, gets]);
  assert.equal(read(a.work, "local/f0"), "newer\n");
  assert.equal(read(a.work, ".env"), "TOKEN=s3cret\n");
  assert.equal(read(a.work, ".ether/keep/note"), "kept\n");
  assert.equal(read(a.work, "node_modules/dep.js"), "dep\n");

  // The changed file, the one that no commit named, and the manifest.
  const next = await a.step();
  assert.equal(store.puts - puts, 3);
  complete(store, next);
  store.keepOnly(next);
  const m = store.read(next);
  assert.equal(m.repos[0].files.length, 22);

  // The same over one more turn with no change.
  await a.run(next);
  complete(store, await a.step());
});

test("a kept sandbox whose last step is not the newest saved one is refused", async () => {
  const store = new Store();
  const a = new Box(store, await origin());
  await a.run(null);
  put(a.work, "run.log", "one\n");
  const first = await a.step();
  put(a.work, "run.log", "two\n");
  await a.step();
  await a.ship();
  await assert.rejects(a.run(first), /not the one of this sandbox/);
  // Also when the runner saved nothing at all.
  const b = new Box(store, a.from);
  await b.run(null);
  await assert.rejects(b.run(first), /not the one of this sandbox/);
});

test("a run that saved no step leaves the newest manifest to the next one", async () => {
  const store = new Store();
  const from = await origin();
  const a = new Box(store, from);
  await a.run(null);
  put(a.work, "run.log", "log\n");
  const refs = await a.step();
  const b = new Box(store, from);
  await b.run(refs);
  await b.run(refs);
  assert.equal(read(b.work, "run.log"), "log\n");
  complete(store, await b.step());
});

test("files, the keep folder and other local branches outlive a kept sandbox and the new one after it", async () => {
  const store = new Store();
  const from = await origin();
  const a = new Box(store, from);
  await a.run(null);
  put(a.work, "local/data", "ignored\n");
  put(a.work, ".ether/keep/note", "kept\n");
  put(a.work, "server.key", "s3cret\n");
  // A side branch with a commit, and a commit on the run's own branch.
  await must(a.work, "switch", "-q", "-c", "spike");
  put(a.work, "spike.txt", "spike\n");
  await must(a.work, "add", "spike.txt");
  await must(a.work, "commit", "-q", "-m", "a spike");
  const spike = await must(a.work, "rev-parse", "HEAD");
  await must(a.work, "switch", "-q", "ether/x");
  put(a.work, "one.txt", "one\n");
  await must(a.work, "add", "one.txt");
  await must(a.work, "commit", "-q", "-m", "one");

  const check = async (b: Box): Promise<void> => {
    assert.equal(b.told, "");
    assert.equal(read(b.work, "local/data"), "ignored\n");
    assert.equal(read(b.work, ".ether/keep/note"), "kept\n");
    assert.equal(read(b.work, "server.key"), "s3cret\n");
    assert.equal(await must(b.work, "rev-parse", "spike"), spike);
    assert.equal(await must(b.work, "show", "spike:spike.txt"), "spike");
    assert.equal(await must(b.work, "symbolic-ref", "--short", "HEAD"), "ether/x");
    assert.equal(await must(b.work, "log", "--format=%s"), "one\nfirst");
    assert.equal(await must(b.work, "status", "--porcelain"), "?? server.key");
  };
  const first = await a.step();
  await a.ship();
  store.keepOnly(first);
  // The fallback right after the turn that made it.
  const b = new Box(store, from);
  await b.run(first);
  await check(b);
  // The kept sandbox, a step in it, and the fallback after that.
  await a.run(first);
  await check(a);
  const second = await a.step();
  complete(store, second);
  store.keepOnly(second);
  const c = new Box(store, from);
  await c.run(second);
  await check(c);
});

test("with no repository of the run, one that the agent made does not hide its files from the next steps", async () => {
  const store = new Store();
  const a = new Box(store, null);
  await a.run(null);
  await must(a.work, "init", "-q");
  put(a.work, "notes.md", "notes\n");
  await must(a.work, "add", "notes.md");
  await must(a.work, "commit", "-q", "-m", "mine");
  const refs = await a.step();
  store.keepOnly(refs);
  await a.run(refs);
  put(a.work, "more.md", "more\n");
  const next = await a.step();
  const b = new Box(store, null);
  await b.run(next);
  assert.equal(read(b.work, "notes.md"), "notes\n");
  assert.equal(read(b.work, "more.md"), "more\n");
});

test("what a rebuilt sandbox has and what it loses", async () => {
  const store = new Store();
  const from = await origin();
  const a = new Box(store, from);
  await a.run(null);
  put(a.work, "README.md", "stashed\n");
  await must(a.work, "stash");
  put(a.work, "one.txt", "1\n");
  await must(a.work, "add", "one.txt");
  await must(a.work, "commit", "-q", "-m", "local one");
  put(a.work, "README.md", "hello\nworld\n");
  put(a.work, "new.txt", "new\n");
  put(a.work, ".env", "KEY=value\n");
  put(a.work, "local/data", "ignored\n");
  put(a.work, "node_modules/dep.js", "x");
  const refs = await a.step();

  // The sandbox is gone in the middle of the turn.
  const b = new Box(store, from);
  await b.run(refs);
  // Back: every change, the commits, ignored and secret files.
  assert.equal(await must(b.work, "log", "-1", "--format=%s"), "local one");
  assert.equal(read(b.work, "README.md"), "hello\nworld\n");
  assert.equal(read(b.work, "new.txt"), "new\n");
  assert.equal(read(b.work, ".env"), "KEY=value\n");
  assert.equal(read(b.work, "local/data"), "ignored\n");
  // Lost: cache and build folders, and stashes. The agent hears of the first.
  assert.equal(existsSync(join(b.work, "node_modules")), false);
  assert.match(b.told, /Make these again if you need them: node_modules/);
  assert.equal(await must(b.work, "stash", "list"), "");
});

test("changes that a message kept outlive the kept sandbox and the new one after it, with their commits", async () => {
  const store = new Store();
  const from = await origin();
  const a = new Box(store, from);
  await a.run(null);
  put(a.work, "one.txt", "one\n");
  await must(a.work, "add", "one.txt");
  await must(a.work, "commit", "-q", "-m", "one");
  put(a.work, "two.txt", "two\n");
  const check = async (b: Box): Promise<void> => {
    assert.equal(b.told, "");
    assert.equal(await must(b.work, "log", "--format=%s"), "one\nfirst");
    assert.equal(await must(b.work, "status", "--porcelain"), "?? two.txt");
    assert.equal(read(b.work, "two.txt"), "two\n");
  };
  const first = await a.step();
  // No ship: a run that does not know of it refuses the folder.
  await assert.rejects(a.run(first), /did not ship/);
  await a.run(first, true, true);
  await check(a);
  // A step in the kept sandbox has the commit too: the new one gets it.
  const second = await a.step();
  complete(store, second);
  store.keepOnly(second);
  const b = new Box(store, from);
  await b.run(second, true, true);
  await check(b);
  await b.ship();
  assert.equal(await must(from, "log", "--format=%s", "ether/x"), "Ship it\none\nfirst");
});
