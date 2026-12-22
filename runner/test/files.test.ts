// Step files (docs/design/step-files.md): what a step saves, that a step
// with no change sends nothing, and that a new sandbox gets it all back.

import assert from "node:assert/strict";
import { chmodSync, existsSync, lstatSync, mkdirSync, readFileSync, readlinkSync, rmSync, symlinkSync, truncateSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { test } from "node:test";

import { FileLink, LinkClosed, StoreError } from "../src/filelink.ts";
import { safePath } from "../src/files.ts";
import type { Manifest } from "../src/manifest.ts";
import { plainUrl, repoName } from "../src/manifest.ts";
import type { Up } from "../src/protocol.ts";
import { innerLink } from "../src/scan.ts";
import { fitting } from "../src/session.ts";
import { ship } from "../src/workspace.ts";
import { box, must, origin, Store, temp } from "./step-store.ts";

function put(work: string, path: string, data: string | Buffer): void {
  mkdirSync(dirname(join(work, path)), { recursive: true });
  writeFileSync(join(work, path), data);
}
const read = (work: string, path: string): string => readFileSync(join(work, path), "utf8");
const paths = (m: Manifest): string[] => m.repos.flatMap((r) => r.files.map((f) => f.path));

/** Whether this process may make symlinks (on Windows a right of its own). */
const LINKS = ((): boolean => {
  try {
    symlinkSync("x", join(temp(), "l"));
    return true;
  } catch {
    return false;
  }
})();

test("a new sandbox has the ignored files, the secrets, the keep folder and the local commits", async () => {
  const from = await origin();
  const store = new Store();
  const a = await box(store, from);
  assert.equal(a.told, "");
  put(a.work, "local/data.bin", Buffer.from([0, 255, 1, 254]));
  put(a.work, "run.log", "log\n");
  put(a.work, ".env", "TOKEN=s3cret\n");
  put(a.work, ".ether/keep/dist/big.txt", "kept\n");
  put(a.work, "one.txt", "one\n");
  await must(a.work, "switch", "-q", "-c", "topic");
  await must(a.work, "add", "one.txt");
  await must(a.work, "commit", "-q", "-m", "one");
  put(a.work, "staged.txt", "staged\n");
  await must(a.work, "add", "staged.txt");
  put(a.work, "README.md", "changed\n");
  const { refs, change } = await a.step();
  for (const part of [change.diff_base, change.diff_start, change.numstat]) {
    assert.ok(!part.includes(".env") && !part.includes("s3cret") && !part.includes(".ether"), part);
  }
  const m = store.read(refs);
  assert.equal(m.repos.length, 1);
  assert.deepEqual([m.repos[0].host, m.repos[0].name, m.repos[0].folder], ["git.example", "team/app", ""]);
  assert.deepEqual(paths(m), [".env", "local/data.bin", "run.log"]);
  assert.deepEqual(m.files.map((f) => f.path), [".ether/keep/dist/big.txt"]);
  // The secret goes up to be sealed, and its hash is not in the manifest.
  assert.deepEqual([...store.pieces.values()].filter((p) => p.data.includes("s3cret")).map((p) => p.sealed), [true]);
  assert.ok(!JSON.stringify(m.repos[0].files[0]).includes('"sha"'));

  store.keepOnly(refs);
  const b = await box(store, from, refs);
  assert.equal(b.told, "");
  assert.deepEqual(readFileSync(join(b.work, "local/data.bin")), Buffer.from([0, 255, 1, 254]));
  assert.equal(read(b.work, "run.log"), "log\n");
  assert.equal(read(b.work, ".env"), "TOKEN=s3cret\n");
  assert.equal(read(b.work, ".ether/keep/dist/big.txt"), "kept\n");
  assert.equal(await must(b.work, "symbolic-ref", "--short", "HEAD"), "topic");
  assert.equal(await must(b.work, "rev-parse", "HEAD"), await must(a.work, "rev-parse", "HEAD"));
  assert.equal(await must(b.work, "status", "--porcelain"), await must(a.work, "status", "--porcelain"));
  assert.equal(await must(b.work, "status", "--porcelain"), " M README.md\nA  staged.txt\n?? .env");
  if (process.platform !== "win32") assert.equal(lstatSync(join(b.work, ".env")).mode & 0o777, 0o600);

  // The restored state is not sent again, only the new manifest at most.
  const before = store.puts;
  const again = await b.step();
  assert.ok(store.puts - before <= 1, `${store.puts - before} pieces after a restore`);
  assert.deepEqual(paths(store.read(again.refs)), paths(m));
});

test("a step with no change sends nothing, and a change sends only itself", async () => {
  const store = new Store();
  const a = await box(store, await origin());
  for (let i = 0; i < 50; i++) put(a.work, `local/f${i}`, `file ${i}\n`);
  put(a.work, "local/big", Buffer.concat([Buffer.alloc(1 << 20, 1), Buffer.alloc(1 << 20, 2), Buffer.alloc(9, 3)]));
  const first = await a.step();
  let puts = store.puts;
  const second = await a.step();
  assert.equal(store.puts, puts);
  assert.deepEqual(second.refs, first.refs);

  // The last piece of the big file, and the manifest.
  put(a.work, "local/big", Buffer.concat([Buffer.alloc(1 << 20, 1), Buffer.alloc(1 << 20, 2), Buffer.alloc(9, 4)]));
  const third = await a.step();
  assert.equal(store.puts - puts, 2);
  store.keepOnly(third.refs);

  // A piece that went away is stored anew: the old ref may be deleted.
  puts = store.puts;
  put(a.work, "local/big", Buffer.concat([Buffer.alloc(1 << 20, 1), Buffer.alloc(1 << 20, 2), Buffer.alloc(9, 3)]));
  const fourth = await a.step();
  assert.equal(store.puts - puts, 2);
  store.keepOnly(fourth.refs);
  const m = store.read(fourth.refs);
  for (const f of m.repos[0].files) if (f.link === undefined) for (const p of f.pieces) assert.ok(store.pieces.has(p.ref), f.path);
});

test("what is over a limit is not sent, and the agent is told", async () => {
  const from = await origin();
  const store = new Store();
  const lim = { max_file: 1000, max_secret: 100, max_total: 1500 };
  const a = await box(store, from, null, lim);
  put(a.work, "local/large", "x".repeat(1001));
  put(a.work, "local/a", "a".repeat(900));
  put(a.work, "local/b", "b".repeat(900));
  put(a.work, ".env", "y".repeat(101));
  put(a.work, "local/node_modules/x/index.js", "cache\n");
  put(a.work, "dist/out.js", "built\n");
  const { refs } = await a.step();
  const m = store.read(refs);
  assert.deepEqual(m.skipped, [
    { path: ".env", size: 101, why: "secret_size" },
    { path: "local/b", size: 900, why: "total" },
    { path: "local/large", size: 1001, why: "size" },
  ]);
  assert.deepEqual(m.caches, ["dist", "local/node_modules"]);
  assert.ok(![...store.pieces.values()].some((p) => p.data.toString() === "x".repeat(1001)));
  const b = await box(store, from, refs, lim);
  assert.match(b.told, /- local\/large \(1 KiB|- local\/large \(2 KiB, too large\)/);
  assert.match(b.told, /- local\/b \(1 KiB, over the total for saved files\)/);
  assert.match(b.told, /- \.env \(1 KiB, too large for a secret file\)/);
  assert.match(b.told, /dist, local\/node_modules/);
  assert.equal(existsSync(join(b.work, "local/a")), true);
});

test("a file of more than 20 MiB is reported and not read", async () => {
  const store = new Store();
  const a = await box(store, await origin());
  put(a.work, "local/huge", "");
  truncateSync(join(a.work, "local/huge"), (20 << 20) + 1);
  const m = store.read((await a.step()).refs);
  assert.deepEqual(m.skipped, [{ path: "local/huge", size: (20 << 20) + 1, why: "size" }]);
  assert.ok(store.bytes < 100_000);
});

test("with no key for secrets, no secret leaves the sandbox, also not in a commit", async () => {
  const from = await origin();
  const store = new Store();
  const a = await box(store, from, null, { secrets: false });
  put(a.work, ".env", "TOKEN=s3cret\n");
  put(a.work, "local/id_rsa", "s3cret key\n");
  put(a.work, "server.key", "s3cret server key\n");
  await must(a.work, "add", "server.key");
  await must(a.work, "commit", "-q", "-m", "a key");
  const { refs, change } = await a.step();
  const m = store.read(refs);
  assert.deepEqual(m.skipped.map((s) => [s.path, s.why]), [[".env", "no_key"], ["local/id_rsa", "no_key"], ["server.key", "no_key"]]);
  assert.match(m.repos[0].git_lost ?? "", /no key to encrypt/);
  assert.ok(!change.diff_base.includes("s3cret"));
  for (const p of store.pieces.values()) assert.ok(!p.data.includes("s3cret"));
  const b = await box(store, from, refs, { secrets: false });
  assert.match(b.told, /- \.env \(1 KiB, a secret file, and this deployment has no key to encrypt it\)/);
});

test("a committed secret seals the pack, and ship drops it from the history", async () => {
  const from = await origin();
  const store = new Store();
  const a = await box(store, from);
  put(a.work, "server.key", "s3cret server key\n");
  put(a.work, "code.txt", "code\n");
  await must(a.work, "add", "server.key", "code.txt");
  await must(a.work, "commit", "-q", "-m", "code and a key");
  const { refs, change } = await a.step();
  assert.ok(!change.diff_base.includes("server.key"));
  assert.match(change.diff_base, /code\.txt/);
  const r = store.read(refs).repos[0];
  assert.equal(r.git?.pack?.sealed, true);
  const b = await box(store, from, refs);
  assert.equal(await must(b.work, "log", "-1", "--format=%s"), "code and a key");

  const s = await ship(b.work, "Ship it", null, null, b.points.start);
  assert.equal(s.error, null);
  assert.deepEqual(s.kept_out, ["server.key"]);
  assert.equal(await must(b.work, "log", "--format=%s"), "Ship it\nfirst");
  assert.equal(await must(b.work, "log", "--format=", "--name-only", "HEAD", "--", "server.key"), "");
  assert.equal(read(b.work, "server.key"), "s3cret server key\n");
});

test("a repository's own secret-named files stay ordinary files", async () => {
  const from = await origin((d) => {
    writeFileSync(join(d, ".npmrc"), "registry=https://registry.example/\n");
    writeFileSync(join(d, ".env"), "MODE=dev\n");
  });
  const a = await box(new Store(), from);
  put(a.work, ".env", "MODE=test\n");
  put(a.work, ".env.example", "TOKEN=\n");
  put(a.work, "sub/.npmrc", "registry=https://registry.example/\n//r/:_authToken=${TOKEN}\n");
  put(a.work, "ca.pem", "-----BEGIN CERTIFICATE-----\n");
  put(a.work, "own/.npmrc", "//registry.example/:_authToken=abc\n");
  const { change } = await a.step();
  for (const p of ["b/.env\n", ".env.example", "sub/.npmrc", "ca.pem"]) assert.ok(change.diff_base.includes(p), p);
  assert.deepEqual(change.hidden, ["own/.npmrc"]);
  const s = await ship(a.work, "Ship it", null, null, a.points.start);
  assert.deepEqual(s.kept_out, ["own/.npmrc"]);
  assert.equal(await must(a.work, "show", "--format=", "--name-only", "HEAD"), ".env\n.env.example\nca.pem\nsub/.npmrc");
});

test("the agent's own clones are named with commit and URL, without credentials", async () => {
  const from = await origin();
  const store = new Store();
  const a = await box(store, from);
  for (const f of ["local/tool", "lib"]) {
    await must(a.work, "clone", "-q", from, f);
    await must(join(a.work, f), "remote", "set-url", "origin", "https://me:s3cret@git.example/team/tool.git?x=s3cret");
  }
  mkdirSync(join(a.work, "blank"));
  await must(join(a.work, "blank"), "init", "-q");
  put(a.work, "after.txt", "the rest is saved\n");
  const { refs, change } = await a.step();
  assert.match(change.diff_base, /after\.txt/);
  const m = store.read(refs);
  const commit = await must(from, "rev-parse", "HEAD");
  const url = "https://git.example/team/tool.git";
  assert.deepEqual(m.clones, [
    { folder: "blank", url: null, commit: null },
    { folder: "lib", url, commit },
    { folder: "local/tool", url, commit },
  ]);
  for (const p of store.pieces.values()) assert.ok(!p.data.includes("s3cret"));
  await must(join(a.work, "lib"), "commit", "-q", "--allow-empty", "-m", "more");
  const next = store.read((await a.step()).refs);
  assert.equal(next.clones[1].commit, await must(join(a.work, "lib"), "rev-parse", "HEAD"));
  const b = await box(store, from, refs);
  assert.ok(b.told.includes(`- local/tool (${url}, at ${commit.slice(0, 12)})`), b.told);
});

test("a work folder with no repository: every file, no history", async () => {
  const store = new Store();
  const a = await box(store, null);
  put(a.work, "notes.md", "notes\n");
  put(a.work, "dist/x", "not ignored by Git, so not build output\n");
  put(a.work, "node_modules/x", "cache\n");
  const { refs } = await a.step();
  const m = store.read(refs);
  assert.deepEqual(m.repos, []);
  assert.deepEqual(m.files.map((f) => f.path), ["dist/x", "notes.md"]);
  const b = await box(store, null, refs);
  assert.equal(read(b.work, "notes.md"), "notes\n");
  assert.match(b.told, /node_modules/);
});

test("files of a repository that this sandbox does not have are named, and the rest is there", async () => {
  const from = await origin();
  const store = new Store();
  const a = await box(store, from);
  put(a.work, "run.log", "log\n");
  put(a.work, ".ether/keep/k", "k\n");
  const m = store.read((await a.step()).refs);
  m.repos.push({ ...m.repos[0], name: "team/other", folder: "other" });
  store.pieces.set("m2", { data: Buffer.from(JSON.stringify(m)), sealed: false });
  const b = await box(store, from, ["m2"]);
  assert.equal(read(b.work, "run.log"), "log\n");
  assert.equal(read(b.work, ".ether/keep/k"), "k\n");
  assert.match(b.told, /git\.example\/team\/other: its changes/);
});

test("the branch moved on: the files come back, the commits do not", async () => {
  const from = await origin();
  const store = new Store();
  const a = await box(store, from);
  put(a.work, "run.log", "log\n");
  await must(a.work, "commit", "-q", "--allow-empty", "-m", "local");
  const { refs } = await a.step();
  await must(from, "commit", "-q", "--allow-empty", "-m", "moved");
  const b = await box(store, from, refs, { change: false });
  assert.equal(read(b.work, "run.log"), "log\n");
  assert.equal(await must(b.work, "log", "-1", "--format=%s"), "moved");
});

test("a pack that is gone or broken leaves the content as an uncommitted change", async () => {
  const from = await origin();
  for (const how of ["gone", "broken"]) {
    const store = new Store();
    const a = await box(store, from);
    put(a.work, "one.txt", "one\n");
    await must(a.work, "add", "one.txt");
    await must(a.work, "commit", "-q", "-m", "one");
    const { refs } = await a.step();
    const ref = store.read(refs).repos[0].git!.pack!.pieces[0].ref;
    if (how === "gone") store.pieces.delete(ref);
    else store.pieces.get(ref)!.data.fill(0);
    const b = await box(store, from, refs);
    assert.equal(await must(b.work, "log", "--format=%s"), "first");
    assert.equal(read(b.work, "one.txt"), "one\n");
    assert.match(b.told, /local commits .*uncommitted change/);
  }
});

test("a manifest cannot write outside of the work folder", async () => {
  const store = new Store();
  const a = await box(store, null);
  put(a.work, "ok.txt", "ok\n");
  const m = store.read((await a.step()).refs);
  const good = m.files[0];
  assert.ok(good.link === undefined);
  const bad = ["../out.txt", "a/../../out.txt", "/out.txt", ".git/hooks/pre-commit", "sub/.GIT/config", "a//b", "./x"];
  m.files.push(...bad.map((path) => ({ ...good, path })));
  m.files.push({ path: "l1", link: "../../out" }, { path: "l2", link: "/etc/passwd" }, { path: "l3", link: ".git/config" });
  store.pieces.set("m2", { data: Buffer.from(JSON.stringify(m)), sealed: false });
  const b = await box(store, null, ["m2"]);
  assert.equal(read(b.work, "ok.txt"), "ok\n");
  assert.equal(existsSync(join(b.work, "../out.txt")), false);
  assert.equal(existsSync(join(b.work, ".git")), false);
  for (const p of [...bad, "l1", "l2", "l3"]) assert.ok(b.told.includes(`- ${p} (its place is not safe)`), p);
});

test("a restore does not write through a link that the branch has", { skip: !LINKS }, async () => {
  const out = temp("out-");
  const from = await origin((d) => symlinkSync(out, join(d, "way")));
  const store = new Store();
  const a = await box(store, from);
  put(a.work, "run.log", "log\n");
  const m = store.read((await a.step()).refs);
  const f = m.repos[0].files[0];
  m.repos[0].files.push({ ...f, path: "way/x" });
  store.pieces.set("m2", { data: Buffer.from(JSON.stringify(m)), sealed: false });
  const b = await box(store, from, ["m2"]);
  assert.equal(existsSync(join(out, "x")), false);
  assert.match(b.told, /way\/x \(its place is not safe\)/);
});

test("links and modes come back; a link that leads out is named", { skip: !LINKS || process.platform === "win32" }, async () => {
  const from = await origin();
  const store = new Store();
  const a = await box(store, from);
  put(a.work, "local/run.sh", "#!/bin/sh\n");
  chmodSync(join(a.work, "local/run.sh"), 0o755);
  symlinkSync("run.sh", join(a.work, "local/in"));
  symlinkSync("/etc/hosts", join(a.work, "local/out"));
  const { refs } = await a.step();
  const b = await box(store, from, refs);
  assert.equal(lstatSync(join(b.work, "local/run.sh")).mode & 0o777, 0o755);
  assert.equal(readlinkSync(join(b.work, "local/in")), "run.sh");
  assert.match(b.told, /local\/out \(a link that leads out of the work folder\)/);
});

test("a file that the store refuses is named and goes again; a refused manifest fails the step", async () => {
  const store = new Store();
  const a = await box(store, await origin());
  put(a.work, "local/x", "refuse me\n");
  store.refuse = (d) => d.toString() === "refuse me\n";
  assert.deepEqual(store.read((await a.step()).refs).skipped, [{ path: "local/x", size: 10, why: "store" }]);
  store.refuse = () => true;
  put(a.work, "local/y", "y\n");
  await assert.rejects(a.step(), StoreError);
  store.refuse = () => false;
  assert.deepEqual(paths(store.read((await a.step()).refs)), ["local/x", "local/y"]);
});

test("a deleted file is gone from the next step", async () => {
  const store = new Store();
  const a = await box(store, await origin());
  put(a.work, "run.log", "log\n");
  assert.deepEqual(paths(store.read((await a.step()).refs)), ["run.log"]);
  rmSync(join(a.work, "run.log"));
  assert.deepEqual(paths(store.read((await a.step()).refs)), []);
});

test("paths of a manifest: what Windows reads in another way is refused there", () => {
  for (const p of ["a/b", ".env", "a b/c.d"]) assert.ok(safePath(p, true) && safePath(p, false), p);
  for (const p of ["C:/x", "a\\b", "a:b", "nul", "a/CON.txt", "x.", "x /y"]) assert.ok(!safePath(p, true) && safePath(p, false), p);
  for (const p of ["", "/a", "a/..", "git~1/x", "a\0b"]) assert.ok(!safePath(p, true) && !safePath(p, false), p);
  assert.equal(innerLink("a/b", "../c"), "../c");
  assert.equal(innerLink("a/b", "../../c"), null);
});

test("a remote's name and its URL carry no credentials", () => {
  assert.deepEqual(repoName("https://u:p@git.example/team/app.git"), { host: "git.example", name: "team/app" });
  assert.deepEqual(repoName("git.example/team/app"), { host: "git.example", name: "team/app" });
  assert.equal(plainUrl("https://u:p@git.example/a.git?t=1#x"), "https://git.example/a.git");
  assert.equal(plainUrl("git@git.example:team/app.git"), "git@git.example:team/app.git");
});

test("after a break the unanswered pieces go again; a close or an older node ends them", async () => {
  const sent: Up[] = [];
  let up = false;
  let knows = true;
  let ready: () => void = () => {};
  const link = new FileLink({
    knows: () => knows,
    whenReady: () => new Promise((r) => (ready = r)),
    sendLive: (f) => {
      if (up) sent.push(f);
      return up;
    },
  });
  const p = link.put(Buffer.from("x"), false);
  await Promise.resolve();
  assert.equal(sent.length, 0);
  up = true;
  ready();
  await new Promise((r) => setImmediate(r));
  assert.equal(sent.length, 1);
  link.lost();
  ready();
  await new Promise((r) => setImmediate(r));
  assert.equal(sent.length, 2);
  assert.deepEqual(sent[0], sent[1]);
  const f = sent[1];
  assert.ok(f.type === "file_put");
  link.onDown({ type: "file_ref", call: f.call, ref: "p1", error: null });
  assert.equal(await p, "p1");

  const q = link.get("p1");
  await Promise.resolve();
  link.lost();
  knows = false;
  ready();
  await assert.rejects(q, LinkClosed);
  assert.equal(link.on, false);
  knows = true;
  link.close();
  await assert.rejects(link.put(Buffer.from("y"), true), LinkClosed);
});

test("the session of a checkpoint has no tool result that its files may lack", () => {
  const line = (o: unknown): string => JSON.stringify(o) + "\n";
  const tool = (id: string): string => line({ type: "message", id, message: { role: "toolResult", toolCallId: id } });
  const before = line({ type: "session" }) + tool("a");
  assert.equal(fitting(before, before + tool("b"), new Set(["a"])), before);
  assert.equal(fitting(before, before + tool("b") + tool("c"), new Set(["a", "b"])), before + tool("b"));
  assert.equal(fitting(before, "another file", new Set(["a"])), before);
  assert.equal(fitting(null, before, new Set()), null);
});
