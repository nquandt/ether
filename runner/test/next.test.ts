// `next`: the next run of a thread in a sandbox that was kept. The real
// runner with the fake Pi, and a gateway that the test drives.

import assert from "node:assert/strict";
import { existsSync, mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { fileURLToPath, pathToFileURL } from "node:url";

import { run } from "../src/main.ts";
import type { Settings } from "../src/main.ts";
import { git } from "../src/workspace.ts";
import { DOWN_TYPES } from "../src/protocol.ts";
import type { Checkpoint, Hello, Stage, Up } from "../src/protocol.ts";
import { Gateway } from "./gateway.ts";
import { INSTALL_HINT } from "../src/tools.ts";
import type { Peer } from "./gateway.ts";
import { LIMITS, Store } from "./step-store.ts";

// The tests also run in a sandbox of Ether, which has its own setting.
delete process.env.ETHER_EGRESS_GITHUB;

const stage = (work: string, session: string | null, instructions = ""): Stage => ({
  type: "stage",
  work,
  instructions,
  model: "echo",
  api: "openai-completions",
  tools: [],
  session: session === null ? null : { harness: "pi", format: 3, data: session },
  answer: null,
  restore: null,
  git: null,
  diff: null,
});

const settings = (g: Gateway, state: string, mise: string[]): Settings => ({
  url: `ws://127.0.0.1:${g.port}/runner`,
  token: null,
  run: "run-1",
  epoch: 1,
  state,
  pi: ["node", fileURLToPath(new URL("./fake-pi.ts", import.meta.url))],
  mise,
  setupMs: 600_000,
  quietMs: 600_000,
  image: null,
  spoolMax: 1 << 20,
  backoffMs: 1,
  breakMs: 0,
  pingMs: 3_600_000,
  egress: null,
  docker: null,
});

const SESSION = '{"type":"session","version":3,"id":"s","cwd":"/work"}\n';

/** The next frame of `type`; the ones before it are skipped. */
async function until<T extends Up["type"]>(p: Peer, type: T): Promise<Extract<Up, { type: T }>> {
  for (;;) {
    const f = await p.frames.next();
    if (f.type === "error" && type !== "error") throw new Error(f.reason);
    if (f.type === type) return f as Extract<Up, { type: T }>;
  }
}

test("next stops the old harness, starts one with the new stage, once per run, and answers ready", async () => {
  const g = new Gateway();
  await g.listen();
  const state = mkdtempSync(join(tmpdir(), "state-"));
  const work = mkdtempSync(join(tmpdir(), "kept-"));
  writeFileSync(join(work, ".tool-versions"), "go 1.24.5\n");
  process.env.MISE_DATA_DIR = join(state, "mise");
  const code = run(settings(g, state, ["node", fileURLToPath(new URL("./fake-mise.ts", import.meta.url))]));
  const a = await g.peers.next();
  const hello = (await a.frames.next()) as Hello;
  assert.ok(hello.ops.includes("ready"));
  a.send({ type: "welcome", version: 2, ops: [], ack: 0, epoch: 1 });
  a.send(stage(work, null, "first"));
  assert.equal((await until(a, "setup")).title, "Installing go 1.24.5");
  assert.equal((await until(a, "setup")).state, "done");
  // A cancel ends the setup of this run, not the one of the next.
  a.send({ type: "cancel" });
  a.send({ type: "park" });
  const parked = await until(a, "parked");
  writeFileSync(join(work, "installed"), "x");

  // The next run: a new connection, `next` twice (as after a reconnect).
  a.send({ type: "moved", after_ms: 0 });
  const b = await g.peers.next();
  const again = (await b.frames.next()) as Hello;
  assert.equal(again.run, "run-1");
  b.send({ type: "welcome", version: 2, ops: [], ack: parked.seq });
  const next = { type: "next", run: "run-2", stage: stage(work, SESSION, "second") } as const;
  b.send(next);
  b.send(next);
  const ready = await until(b, "ready");
  assert.deepEqual({ ...ready, seq: 0 }, { type: "ready", seq: 0, run: "run-2", head: null, error: null });
  // The harness runs, and the same turn ID as in the run before is a new turn.
  b.send({ type: "turn", id: "t1", text: "go" });
  // The tools are there: the setup looks, and shows and installs nothing.
  let call: Up;
  do {
    call = await b.frames.next();
    assert.ok(call.type !== "setup" && call.type !== "error", JSON.stringify(call));
  } while (call.type !== "model_call");
  assert.match(Buffer.from(call.body, "base64").toString("utf8"), /"go"/);
  assert.equal(existsSync(join(work, "installed")), true);
  assert.equal(readFileSync(join(state, "agent", "ETHER.md"), "utf8"), `second\n\n${INSTALL_HINT}`);
  assert.match(readFileSync(join(state, "agent", "sessions", "resume.jsonl"), "utf8"), /"id":"s"/);

  // A sandbox that cannot be made ready says so.
  const bad = stage(work, SESSION);
  bad.git = { remote: "file:///none", base: "main", branch: "x", author: { name: "t", email: "t@example.invalid" } };
  b.send({ type: "next", run: "run-3", stage: bad });
  const no = await until(b, "ready");
  assert.equal(no.run, "run-3");
  assert.match(no.error ?? "", /no repository/);

  b.send({ type: "stop" });
  assert.equal(await code, 0);
  g.close();
});

test("next goes on with the step files of the run before, and refuses a manifest that is not its last", async () => {
  const g = new Gateway();
  await g.listen();
  const work = mkdtempSync(join(tmpdir(), "kept-"));
  const code = run(settings(g, mkdtempSync(join(tmpdir(), "state-")), []));
  const p = await g.peers.next();
  await p.frames.next();
  p.send({ type: "welcome", version: 2, ops: [...DOWN_TYPES], ack: 0, epoch: 1 });
  const store = new Store();
  const staged = (manifest: string[] | null): Stage => ({ ...stage(work, null), files: { ...LIMITS, manifest } });
  /** Parks; the manifest of the last checkpoint. */
  const park = async (): Promise<string[]> => {
    p.send({ type: "park" });
    let body = "";
    for (;;) {
      const f = await p.frames.next();
      const d = store.answer(f);
      if (d) p.send(d);
      if (f.type === "error") throw new Error(f.reason);
      if (f.type === "ckpt") body += Buffer.from(f.data, "base64").toString("utf8");
      if (f.type === "parked") return (JSON.parse(body) as Checkpoint).files!.manifest;
    }
  };
  p.send(staged(null));
  writeFileSync(join(work, "notes.md"), "one\n");
  const first = await park();
  assert.equal(store.read(first).files.length, 1);

  // The next run asks the store for nothing, and an equal step sends nothing.
  const { puts } = store;
  p.send({ type: "next", run: "run-2", stage: staged(first) });
  assert.equal((await until(p, "ready")).error, null);
  assert.deepEqual(await park(), first);
  assert.deepEqual([store.puts, store.gets], [puts, 0]);

  p.send({ type: "next", run: "run-3", stage: staged(["p9"]) });
  assert.match((await until(p, "ready")).error ?? "", /newest saved step/);
  p.send({ type: "stop" });
  assert.equal(await code, 0);
  g.close();
});

test("a stage that only ships installs nothing, starts no harness, and pushes the kept change", async () => {
  const g = new Gateway();
  await g.listen();
  const remote = mkdtempSync(join(tmpdir(), "remote-"));
  await git(remote, ["init", "-q", "-b", "main"]);
  writeFileSync(join(remote, ".tool-versions"), "go 1.24.5\n");
  await git(remote, ["add", "."]);
  await git(remote, ["-c", "user.name=t", "-c", "user.email=t@example.invalid", "commit", "-q", "-m", "first"]);
  const start = (await git(remote, ["rev-parse", "HEAD"])).out.trim();
  const work = join(mkdtempSync(join(tmpdir(), "ship-")), "work");
  const set = settings(g, mkdtempSync(join(tmpdir(), "state-")), ["node", fileURLToPath(new URL("./fake-mise.ts", import.meta.url))]);
  // A harness that is started fails the run.
  set.pi = ["node", "-e", "process.exit(1)"];
  const code = run(set);
  const p = await g.peers.next();
  await p.frames.next();
  p.send({ type: "welcome", version: 2, ops: [], ack: 0, epoch: 1 });
  const patch = "diff --git a/new.txt b/new.txt\nnew file mode 100644\n--- /dev/null\n+++ b/new.txt\n@@ -0,0 +1 @@\n+new\n";
  p.send({
    ...stage(work, SESSION),
    git: { remote: pathToFileURL(remote).href, base: "main", branch: "ether/x", author: { name: "t", email: "t@example.invalid" }, kept: true },
    diff: { base: start, start, patch },
    ship_only: true,
  });
  p.send({ type: "ship", message: "Add new" });
  const f = await p.frames.next();
  assert.ok(f.type === "shipped", JSON.stringify(f));
  assert.deepEqual([f.pushed, f.error], [true, null]);
  assert.equal((await git(remote, ["show", "ether/x:new.txt"])).out, "new\n");
  p.send({ type: "stop" });
  assert.equal(await code, 0);
  g.close();
});
