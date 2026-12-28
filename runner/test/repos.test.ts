// A run with several repositories (docs/design/several-repositories.md): the
// real runner with the fake Pi, a gateway that the test drives, and plain
// repositories as remotes.

import assert from "node:assert/strict";
import { existsSync, mkdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { afterEach, test } from "node:test";
import { fileURLToPath, pathToFileURL } from "node:url";

import { run } from "../src/main.ts";
import type { Settings } from "../src/main.ts";
import { DOWN_TYPES } from "../src/protocol.ts";
import type { Checkpoint, Hello, SetupEv, ShippedEv, Stage, StageRepo, Up } from "../src/protocol.ts";
import { Setup } from "../src/setup.ts";
import type { Step } from "../src/setup.ts";
import { installAll } from "../src/tools.ts";
import { pool } from "../src/workspace.ts";
import { Gateway } from "./gateway.ts";
import type { Peer } from "./gateway.ts";
import { LIMITS, must, origin, Store, temp } from "./step-store.ts";

const AUTHOR = { name: "t", email: "t@example.invalid" };
const read = (...p: string[]): string => readFileSync(join(...p), "utf8");
function put(data: string, ...p: string[]): void {
  mkdirSync(dirname(join(...p)), { recursive: true });
  writeFileSync(join(...p), data);
}

/** A remote with the run's branch rules: `remote` as stage names it. */
async function remote(name: string): Promise<{ name: string; dir: string; url: string }> {
  const dir = await origin((d) => writeFileSync(join(d, "name.txt"), `${name}\n`));
  return { name, dir, url: pathToFileURL(dir).href };
}

const block = (r: { name: string; url: string }, change = true): StageRepo => ({
  folder: r.name, remote: r.url, base: "main", branch: "ether/x", author: AUTHOR, diff: null, change,
});

/** The sandboxes of the test: a failed one must not keep the process alive. */
const open = new Set<Sandbox>();
afterEach(async () => {
  for (const s of open) await s.stop();
});

/** A sandbox with a runner in it. */
class Sandbox {
  readonly work = join(temp("sandbox-"), "work");
  readonly store: Store;
  readonly g = new Gateway();
  peer!: Peer;
  hello!: Hello;
  code!: Promise<number>;
  constructor(store: Store) {
    this.store = store;
  }

  async boot(can: string[] = []): Promise<this> {
    await this.g.listen();
    open.add(this);
    const s: Settings = {
      url: `ws://127.0.0.1:${this.g.port}/runner`, token: null, run: "run-1", epoch: 1, state: temp("state-"),
      pi: ["node", fileURLToPath(new URL("./fake-pi.ts", import.meta.url))], mise: [], setupMs: 600_000, quietMs: 600_000, image: null,
      spoolMax: 1 << 20, backoffMs: 1, breakMs: 0, pingMs: 3_600_000, egress: null, docker: null,
    };
    this.code = run(s);
    this.peer = await this.g.peers.next();
    this.hello = (await this.peer.frames.next()) as Hello;
    this.peer.send({ type: "welcome", version: 2, ops: [...DOWN_TYPES, ...can], ack: 0, epoch: 1 });
    return this;
  }

  stage(repos: StageRepo[], manifest: string[] | null): Stage {
    return {
      type: "stage", work: this.work, instructions: "", model: "echo", api: "openai-completions", tools: [], session: null,
      answer: null, restore: null, git: null, diff: null, files: { ...LIMITS, manifest }, repos,
    };
  }

  /** The frames up to and with one that `is` is true for; the store's calls are answered. */
  async until(is: (f: Up) => boolean): Promise<Up[]> {
    const all: Up[] = [];
    for (;;) {
      const f = await this.peer.frames.next();
      const d = this.store.answer(f);
      if (d) this.peer.send(d);
      else all.push(f);
      if (is(f)) return all;
    }
  }

  /** Sends a turn; what the harness gave to the model. */
  async turn(id: string): Promise<{ setup: SetupEv[]; text: string }> {
    this.peer.send({ type: "turn", id, text: "go" });
    const all = await this.until((f) => f.type === "model_call" || f.type === "error");
    const last = all.at(-1)!;
    if (last.type !== "model_call") throw new Error((last as { reason: string }).reason);
    return { setup: all.filter((f) => f.type === "setup"), text: Buffer.from(last.body, "base64").toString("utf8") };
  }

  async park(): Promise<Checkpoint> {
    this.peer.send({ type: "park" });
    const all = await this.until((f) => f.type === "parked" || f.type === "error");
    const last = all.at(-1)!;
    if (last.type === "error") throw new Error(last.reason);
    assert.ok(last.type === "parked");
    const parts = all.filter((f) => f.type === "ckpt" && f.seq === last.ckpt).map((f) => (f.type === "ckpt" ? Buffer.from(f.data, "base64") : Buffer.alloc(0)));
    return JSON.parse(Buffer.concat(parts).toString("utf8")) as Checkpoint;
  }

  async ship(): Promise<ShippedEv> {
    this.peer.send({ type: "ship", message: "Ship it" });
    return (await this.until((f) => f.type === "shipped")).at(-1) as ShippedEv;
  }

  async next(run: string, stage: Stage): Promise<string | null> {
    this.peer.send({ type: "next", run, stage });
    const f = (await this.until((x) => x.type === "ready")).at(-1)!;
    return f.type === "ready" ? f.error : null;
  }

  async stop(): Promise<void> {
    open.delete(this);
    this.peer.send({ type: "stop" });
    assert.equal(await this.code, 0);
    this.g.close();
  }
}

test("two repositories: a new sandbox has the work of both, and each ships on its own", async () => {
  const [one, two, still] = [await remote("one"), await remote("two"), await remote("still")];
  const store = new Store();
  const all = [one, two, still].map((r) => block(r));
  const a = await new Sandbox(store).boot();
  assert.ok(a.hello.ops.includes("repos"));
  a.peer.send(a.stage(all, null));
  assert.deepEqual((await a.turn("t1")).setup, []);
  for (const r of [one, two]) {
    put(`change in ${r.name}\n`, a.work, r.name, "new.txt");
    put(`log of ${r.name}\n`, a.work, r.name, "run.log");
  }
  put("s3cret\n", a.work, "two", "server.key");
  await must(join(a.work, "one"), "add", "new.txt");
  await must(join(a.work, "one"), "commit", "-q", "-m", "local");
  put("kept\n", a.work, ".ether/keep/note");
  put("beside\n", a.work, "beside.txt");
  const c = await a.park();
  assert.deepEqual([c.base, c.start, c.diff_base, c.diff_start, c.numstat], [null, null, "", "", ""]);
  assert.deepEqual(c.repos!.map((r) => r.folder), ["one", "two", "still"]);
  assert.match(c.repos![0].diff_base, /change in one/);
  assert.equal(c.repos![1].numstat, "1\t0\tnew.txt\n");
  assert.ok(!c.repos![1].diff_base.includes("s3cret"));
  assert.equal(c.repos![2].diff_base, "");
  const m = store.read(c.files!.manifest);
  assert.deepEqual(m.repos.map((r) => [r.folder, r.files.map((f) => f.path)]), [["one", ["run.log"]], ["two", ["run.log", "server.key"]], ["still", []]]);
  assert.deepEqual(m.files.map((f) => f.path), [".ether/keep/note", "beside.txt"]);
  store.keepOnly(c.files!.manifest);
  await a.stop();

  const b = await new Sandbox(store).boot();
  b.peer.send(b.stage(all, c.files!.manifest));
  assert.ok(!(await b.turn("t1")).text.includes("From Ether, about this sandbox"));
  for (const r of [one, two]) {
    assert.equal(read(b.work, r.name, "new.txt"), `change in ${r.name}\n`);
    assert.equal(read(b.work, r.name, "run.log"), `log of ${r.name}\n`);
  }
  assert.equal(read(b.work, "two", "server.key"), "s3cret\n");
  assert.equal(read(b.work, ".ether/keep/note"), "kept\n");
  assert.equal(await must(join(b.work, "one"), "log", "-1", "--format=%s"), "local");
  // The restored state is what the store has.
  const { puts } = store;
  await b.park();
  assert.ok(store.puts - puts <= 1);

  // The push of `two` is refused; `one` is pushed all the same.
  put("#!/bin/sh\nexit 1\n", two.dir, ".git/hooks/pre-receive");
  await must(two.dir, "update-index", "--refresh");
  if (process.platform !== "win32") (await import("node:fs")).chmodSync(join(two.dir, ".git/hooks/pre-receive"), 0o755);
  const s = await b.ship();
  assert.equal(s.error, null);
  assert.deepEqual(s.repos!.map((r) => [r.folder, r.pushed, r.error === null]), [["one", true, true], ["two", false, false], ["still", false, true]]);
  // One with no change gets no branch.
  assert.equal(await must(still.dir, "branch", "--list", "ether/x"), "");
  assert.match(s.repos![1].error!, /push failed/);
  assert.deepEqual(s.repos![1].kept_out, ["server.key"]);
  assert.equal(await must(one.dir, "show", "ether/x:new.txt"), "change in one");
  await b.stop();
});

/** The frames of the start, in short: the time in a title is not the same twice. */
const start = (l: Up[]): string[] =>
  l.filter((f) => f.type === "setup").map((f) => `${f.what} ${f.state}: ${f.title.replace(/ \(.*\)$/, "")}`);

test("the start tells the clone, the setup command and that the harness runs, and the command runs once", async () => {
  const one = await remote("one");
  const a = await new Sandbox(new Store()).boot(["start"]);
  assert.ok(a.hello.ops.includes("setup_command"));
  const st = a.stage([block(one)], null);
  const setup = { command: "echo ran >> ran.txt\necho ok", limit_ms: 600_000 };
  await must(one.dir, "config", "receive.denyCurrentBranch", "ignore");
  a.peer.send({ ...st, setup });
  const first = await a.until((f) => f.type === "setup" && f.what === "ready");
  assert.deepEqual(start(first).map((l) => l.replace(/(Clon\w+) .*/, "$1 one")), [
    "clone running: Cloning one",
    "clone done: Cloned one",
    "command running: Running the setup command",
    "command done: Ran the setup command",
    "ready done: Ready",
  ]);
  const command = first.find((f) => f.type === "setup" && f.what === "command" && f.state === "done");
  assert.equal(command?.type === "setup" && command.detail, "ok");
  assert.equal(read(a.work, "one", "ran.txt"), "ran\n");
  assert.match((await a.turn("t1")).text, /setup command ran in this sandbox: `echo ran >> ran\.txt`/);
  const s = await a.ship();
  assert.deepEqual(s.repos!.map((r) => [r.pushed, r.commits]), [[true, 1]]);

  // The next run in the kept sandbox: the command does not run again.
  assert.equal(await a.next("run-2", { ...a.stage([block(one)], null), setup }), null);
  const next = await a.until((f) => f.type === "setup" && f.what === "ready");
  assert.deepEqual(start(next), ["ready done: Ready"]);
  assert.equal(read(a.work, "one", "ran.txt"), "ran\n");
  // Nothing new: no push, and the branch keeps its count.
  assert.deepEqual((await a.ship()).repos!.map((r) => [r.pushed, r.commits]), [[false, 1]]);
  await a.stop();
});

test("an older node hears of the setup command only", async () => {
  const one = await remote("one");
  const a = await new Sandbox(new Store()).boot();
  a.peer.send({ ...a.stage([block(one)], null), setup: { command: "exit 3", limit_ms: 600_000 } });
  const { setup, text } = await a.turn("t1");
  assert.deepEqual(start(setup), ["command running: Running the setup command", "command failed: The setup command failed"]);
  assert.equal(setup[1].detail, "It ended with exit code 3.");
  assert.match(text, /setup command failed: `exit 3`/);
  await a.stop();
});

test("a clone that fails does not stop the others; if all fail, the run fails", async () => {
  const one = await remote("one");
  const gone = { name: "gone", url: `${pathToFileURL(temp("none-")).href}/missing` };
  const blank = { name: "blank", dir: temp("blank-"), url: "" };
  blank.url = pathToFileURL(blank.dir).href;
  await must(blank.dir, "init", "-q", "-b", "main");
  const a = await new Sandbox(new Store()).boot();
  a.peer.send(a.stage([block(gone), block(one), block(blank)], null));
  const { setup, text } = await a.turn("t1");
  assert.deepEqual(setup.map((f) => f.state), ["failed", "failed"]);
  assert.match(setup[0].title, /^Could not clone .*blank-/);
  assert.match(setup[0].detail!, /the repository is empty: it has no branch yet/);
  assert.match(setup[1].title, /^Could not clone .*missing$/);
  assert.match(text, /could not be cloned.*folder gone/s);
  assert.equal(read(a.work, "one/name.txt"), "one\n");
  assert.ok(!existsSync(join(a.work, "gone")) && !existsSync(join(a.work, "blank")));
  assert.deepEqual((await a.park()).repos!.map((r) => r.folder), ["one"]);
  assert.deepEqual((await a.ship()).repos!.map((r) => r.folder), ["one"]);
  await a.stop();

  const b = await new Sandbox(new Store()).boot();
  b.peer.send(b.stage([block(gone), block(blank)], null));
  const e = (await b.until((f) => f.type === "error")).at(-1)!;
  assert.ok(e.type === "error");
  assert.match(e.reason, /^none of the 2 repositories could be cloned:\n- .*blank.*\n- .*missing/s);
  await b.stop();
});

test("the saved work of a repository that is not there stays saved, and comes back with it", async () => {
  const [one, two] = [await remote("one"), await remote("two")];
  const store = new Store();
  const a = await new Sandbox(store).boot();
  a.peer.send(a.stage([block(one), block(two)], null));
  await a.turn("t1");
  put("work in two\n", a.work, "two", "new.txt");
  let refs = (await a.park()).files!.manifest;
  await a.stop();

  // Its clone fails in the next sandbox, and in the kept one it works again.
  const away = { ...two, url: `${two.url}-away` };
  const same = block(away);
  const b = await new Sandbox(store).boot();
  // The name in the manifest is the one of the remote: the test's remote is a path.
  const renamed = store.read(refs);
  const to = decodeURIComponent(new URL(away.url).pathname).replace(/^\/+/, "");
  renamed.repos[1].name = to;
  store.pieces.set("m", { data: Buffer.from(JSON.stringify(renamed)), sealed: false });
  store.keepOnly(["m"]);
  b.peer.send(b.stage([block(one), same], ["m"]));
  assert.equal((await b.turn("t1")).setup.length, 1);
  put("more\n", b.work, "one", "more.txt");
  refs = (await b.park()).files!.manifest;
  store.keepOnly(refs);
  assert.deepEqual(store.read(refs).repos.map((r) => r.folder), ["one", "two"]);
  await b.ship();
  await must(temp(), "clone", "-q", "--bare", two.dir, `${two.dir}-away`);
  assert.equal(await b.next("run-2", b.stage([block(one), same], refs)), null);
  const { setup } = await b.turn("t1");
  assert.deepEqual(setup, []);
  assert.equal(read(b.work, "two/new.txt"), "work in two\n");
  assert.match((await b.park()).repos![1].diff_base, /work in two/);

  // A repository that left the list is not cloned; its work stays saved.
  const c = await new Sandbox(store).boot();
  c.peer.send(c.stage([block(one)], refs));
  const { text } = await c.turn("t1");
  assert.match(text, /not a repository of this sandbox; its saved work is kept/);
  const last = store.read((await c.park()).files!.manifest);
  assert.deepEqual(last.repos.map((r) => r.folder), ["one", "two"]);
  assert.ok(last.repos[1].patch);
  await c.stop();
  await b.stop();
});

test("the checkpoint of a repository that was the work folder itself comes back in its folder", async () => {
  const one = await remote("one");
  const store = new Store();
  const a = await new Sandbox(store).boot();
  const { folder: _f, diff: _d, change: _c, ...git } = block(one);
  const { repos: _r, ...old } = a.stage([], null);
  a.peer.send({ ...old, git });
  await a.turn("t1");
  put("new\n", a.work, "new.txt");
  put("ignored\n", a.work, "local/data");
  put("cache\n", a.work, "node_modules/x.js");
  put("kept\n", a.work, ".ether/keep/note");
  await must(a.work, "add", "new.txt");
  await must(a.work, "commit", "-q", "-m", "local");
  const c = await a.park();
  assert.equal(c.repos, undefined);
  const refs = c.files!.manifest;
  assert.equal(store.read(refs).repos[0].folder, "");
  await a.stop();

  const b = await new Sandbox(store).boot();
  b.peer.send(b.stage([block(one)], refs));
  const { text } = await b.turn("t1");
  assert.match(text, /Each repository now has its own folder.*: one/s);
  assert.match(text, /one\/node_modules/);
  assert.equal(read(b.work, "one/new.txt"), "new\n");
  assert.equal(read(b.work, "one/local/data"), "ignored\n");
  assert.equal(read(b.work, ".ether/keep/note"), "kept\n");
  assert.equal(await must(join(b.work, "one"), "log", "-1", "--format=%s"), "local");
  const m = store.read((await b.park()).files!.manifest);
  assert.deepEqual(m.repos.map((r) => r.folder), ["one"]);
  await b.stop();
});

test("a kept sandbox: each repository is as its remote has it, and one that is not clean is refused", async () => {
  const [one, two] = [await remote("one"), await remote("two")];
  const store = new Store();
  const a = await new Sandbox(store).boot();
  a.peer.send(a.stage([block(one), block(two)], null));
  await a.turn("t1");
  put("new\n", a.work, "one", "new.txt");
  put("dep\n", a.work, "two", "node_modules/dep.js");
  const refs = (await a.park()).files!.manifest;
  await a.ship();
  writeFileSync(join(two.dir, "later.txt"), "later\n");
  await must(two.dir, "add", "-A");
  await must(two.dir, "checkout", "-q", "-B", "main");
  await must(two.dir, "commit", "-q", "-m", "later");
  assert.equal(await a.next("run-2", a.stage([block(one), block(two)], refs)), null);
  await a.turn("t1");
  assert.equal(read(a.work, "one/new.txt"), "new\n");
  assert.equal(read(a.work, "two/later.txt"), "later\n");
  assert.equal(read(a.work, "two/node_modules/dep.js"), "dep\n");
  const c = await a.park();
  // A file after the ship, in one of them.
  put("late\n", a.work, "two", "late.txt");
  assert.match((await a.next("run-3", a.stage([block(one), block(two)], c.files!.manifest))) ?? "", /did not ship/);
  await a.stop();
});

test("a repository whose folder the agent removed keeps its saved work, and its ship says so", async () => {
  const [one, two] = [await remote("one"), await remote("two")];
  const store = new Store();
  const a = await new Sandbox(store).boot();
  a.peer.send(a.stage([block(one), block(two)], null));
  await a.turn("t1");
  put("work\n", a.work, "two", "new.txt");
  await a.park();
  rmSync(join(a.work, "two"), { recursive: true, force: true });
  assert.equal(await a.next("run-2", a.stage([block(one), block(two)], null)), "the work folder has no repository");
  const s = await a.ship();
  assert.deepEqual(s.repos!.map((r) => r.error === null), [true, false]);
  assert.match(s.repos![1].error!, /folder two is gone/);
  await a.stop();
});

test("a folder that leads out of the work folder is refused", async () => {
  const one = await remote("one");
  for (const folder of ["..", "a/b", ".ether", ".git", ""]) {
    const a = await new Sandbox(new Store()).boot();
    a.peer.send(a.stage([{ ...block(one), folder }], null));
    const e = (await a.until((f) => f.type === "error")).at(-1)!;
    assert.match(e.type === "error" ? e.reason : "", /not a folder name/, folder);
    await a.stop();
  }
});

test("the tools of each repository are installed, one after the other, in the one time limit", async () => {
  const mise = [process.execPath, fileURLToPath(new URL("./fake-mise.ts", import.meta.url))];
  const repos = ["one", "two", "three"].map((folder) => ({ folder, dir: temp(`${folder}-`) }));
  writeFileSync(join(repos[0].dir, ".tool-versions"), "go 1.24.5\n");
  writeFileSync(join(repos[2].dir, ".tool-versions"), "node 22.12.0\n");
  const go = async (now: () => number): Promise<{ steps: Step[]; note: string | null }> => {
    const steps: Step[] = [];
    const env = { ...process.env, MISE_DATA_DIR: temp("mise-"), FAKE_MISE: "ok" };
    const s = new Setup({ work: "", env, limitMs: 600_000, signal: new AbortController().signal, onStep: (x) => steps.push(x), now });
    return { steps, note: await installAll(s, mise, repos) };
  };
  const { steps, note } = await go(() => 0);
  assert.deepEqual(steps.map((s) => s.title), [
    "Installing go 1.24.5 for one", "Installed go 1.24.5 for one (0 ms)",
    "Installing node 22.12.0 for three", "Installed node 22.12.0 for three (0 ms)",
  ]);
  assert.match(note!, /^In one: .*\n\nIn three: /);
  // The time is over after the first one.
  const late = await go(((n) => () => (++n > 5 ? 600_000 : 0))(0));
  assert.equal(late.steps.length, 2);
  assert.match(late.note!, /no time left.*: three\./);
});

test("the pool works on a few at a time, and waits for them before it fails", async () => {
  let now = 0;
  let most = 0;
  const ended: number[] = [];
  const f = async (i: number): Promise<number> => {
    most = Math.max(most, ++now);
    await new Promise((r) => setImmediate(r));
    now--;
    ended.push(i);
    if (i === 2) throw new Error("two");
    return i * 2;
  };
  assert.deepEqual(await pool(4, [0, 1, 3, 4, 5, 6], f), [0, 2, 6, 8, 10, 12]);
  assert.equal(most, 4);
  ended.length = 0;
  await assert.rejects(pool(2, [1, 2, 3, 4, 5, 6], f), /two/);
  assert.equal(now, 0);
  assert.ok(ended.length < 6);
});
