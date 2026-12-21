import assert from "node:assert/strict";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, utimesSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { pathToFileURL } from "node:url";

import { addErrors, change, checkpoint, git, prepare, ship } from "../src/workspace.ts";
import type { Stage } from "../src/protocol.ts";

async function repo(): Promise<string> {
  const d = mkdtempSync(join(tmpdir(), "work-"));
  await git(d, ["init", "-q", "-b", "main"]);
  writeFileSync(join(d, "README.md"), "hello\n");
  await git(d, ["add", "."]);
  await git(d, ["-c", "user.name=t", "-c", "user.email=t@example.invalid", "commit", "-q", "-m", "first"]);
  return d;
}

const stage = (work: string, diff: Stage["diff"] = null): Stage => ({
  type: "stage",
  work,
  instructions: "",
  model: "echo",
  api: "openai-completions",
  tools: [],
  session: null,
  answer: null,
  restore: null,
  git: null,
  diff,
});

test("a checkpoint's change leaves the repository's index as it was", async () => {
  const d = await repo();
  const p = await prepare(d, stage(d));
  assert.ok(p.base && p.base === p.start);
  writeFileSync(join(d, "notes.md"), "new\n");
  writeFileSync(join(d, "README.md"), "hello\nworld\n");
  const before = (await git(d, ["status", "--porcelain"])).out;
  const idx = join(mkdtempSync(join(tmpdir(), "idx-")), "index");
  const c = await change(d, idx, p);
  assert.match(c.diff_base, /notes\.md/);
  assert.match(c.diff_base, /\+world/);
  assert.equal(c.diff_start, c.diff_base);
  assert.match(c.numstat, /1\t0\tnotes\.md/);
  assert.equal((await git(d, ["status", "--porcelain"])).out, before);
  assert.match(before, /\?\? notes\.md/);
  const k = checkpoint("pi", 3, "tool", null, p, c);
  assert.equal(k.sha_diff_base.length, 64);
});

test("a saved change applies by the start rule, and ship commits it", async () => {
  const d = await repo();
  const base = (await git(d, ["rev-parse", "HEAD"])).out.trim();
  writeFileSync(join(d, "a.txt"), "a\n");
  const idx = join(mkdtempSync(join(tmpdir(), "idx-")), "index");
  const saved = await change(d, idx, { base, start: base });
  // A fresh copy of the repository at the base: the saved change applies.
  const e = mkdtempSync(join(tmpdir(), "work2-"));
  await git(e, ["clone", "-q", d, "."]);
  const p = await prepare(e, stage(e, { base, start: base, patch: saved.diff_base }));
  assert.deepEqual(p, { base, start: base });
  assert.equal(readFileSync(join(e, "a.txt"), "utf8"), "a\n");
  const r = await ship(e, "Add a", null);
  assert.equal(r.error, null);
  assert.notEqual(r.head, base);
  assert.equal((await git(e, ["status", "--porcelain"])).out, "");
});

test("git that exits before it reads its input does not end the runner", async () => {
  const d = await repo();
  // `git --version` reads no input: the write of more than a pipe holds
  // fails with EPIPE once git has exited. The exit code tells, nothing throws.
  const r = await git(d, ["--version"], {}, "x".repeat(4 << 20));
  assert.equal(r.code, 0);
  assert.match(r.out, /^git version/);
  // With no input, git's stdin is closed: nothing is written.
  assert.equal((await git(d, ["rev-parse", "--git-dir"])).code, 0);
});

test("a stage with no repository gets its work folder, empty", async () => {
  const work = join(mkdtempSync(join(tmpdir(), "norepo-")), "work");
  assert.equal(existsSync(work), false);
  assert.deepEqual(await prepare(work, stage(work)), { base: null, start: null });
  assert.equal(existsSync(work), true);
});

for (const filters of [true, false]) {
  test(`a clone from a server that ${filters ? "filters" : "ignores filters"} has the history and can ship`, async () => {
    const d = await repo();
    await git(d, ["config", "uploadpack.allowFilter", String(filters)]);
    await git(d, ["config", "uploadpack.allowAnySHA1InWant", "true"]);
    const commit = async (m: string): Promise<void> => {
      await git(d, ["add", "-A"]);
      await git(d, ["-c", "user.name=t", "-c", "user.email=t@example.invalid", "commit", "-q", "-m", m]);
    };
    writeFileSync(join(d, "big.txt"), "b".repeat(300 * 1024));
    writeFileSync(join(d, "README.md"), "second\n");
    await commit("big");
    writeFileSync(join(d, "big.txt"), "small now\n");
    writeFileSync(join(d, "README.md"), "third\n");
    await commit("small");

    const work = mkdtempSync(join(tmpdir(), "clone-"));
    const s = stage(work);
    const remote = pathToFileURL(d).href;
    s.git = { remote, base: "main", branch: "ether/x", author: { name: "t", email: "t@example.invalid" } };
    const p = await prepare(work, s);
    assert.equal(p.base, (await git(d, ["rev-parse", "main"])).out.trim());

    // Only the old large version is left out.
    const missing = async (): Promise<number> =>
      (await git(work, ["rev-list", "--objects", "--all", "--missing=print"])).out.split("\n").filter((l) => l.startsWith("?"))
        .length;
    assert.equal(await missing(), filters ? 1 : 0);
    assert.equal((await git(work, ["show", "HEAD~1:README.md"])).out, "second\n");
    // Git gets it when a command needs it.
    assert.equal((await git(work, ["show", "HEAD~1:big.txt"])).out.length, 300 * 1024);
    assert.equal(await missing(), 0);

    writeFileSync(join(work, "new.txt"), "new\n");
    const r = await ship(work, "Add new", s.git);
    assert.equal(r.error, null);
    assert.ok(r.pushed);
    assert.equal((await git(d, ["show", "ether/x:new.txt"])).out, "new\n");
  });
}

test("a change of the same size right after the index was written is in the diff", async () => {
  const d = await repo();
  const p = await prepare(d, stage(d));
  const f = join(d, "README.md");
  // The index and the file have the same time, as within one clock tick.
  utimesSync(f, 1_700_000_000, 1_700_000_000);
  await git(d, ["update-index", "--refresh"]);
  writeFileSync(f, "HELLO\n");
  utimesSync(f, 1_700_000_000, 1_700_000_000);
  utimesSync(join(d, ".git", "index"), 1_700_000_000, 1_700_000_000);
  const c = await change(d, join(mkdtempSync(join(tmpdir(), "idx-")), "index"), p);
  assert.match(c.diff_base, /\+HELLO/);
});

test("a repository inside with no commit is no error of a checkpoint, in the words of an older and a newer Git", () => {
  const blank = "error: 'a/blank/' does not have a commit checked out\n";
  assert.deepEqual(addErrors(blank), { blank: ["a/blank"], other: false });
  assert.deepEqual(addErrors(`${blank}error: unable to index file 'a/blank/'\nwarning: adding embedded git repository: lib\n`), { blank: ["a/blank"], other: false });
  assert.equal(addErrors(`${blank}error: unable to index file 'b.txt'\n`).other, true);
  assert.equal(addErrors("fatal: unable to write new index file\n").other, true);
});

const WHO = ["-c", "user.name=t", "-c", "user.email=t@example.invalid"];

/** A commit of everything in `d`, by a person. */
async function commit(d: string, m: string): Promise<string> {
  await git(d, ["add", "-A"]);
  const r = await git(d, [...WHO, "commit", "-q", "-m", m]);
  assert.equal(r.code, 0, r.err);
  return (await git(d, ["rev-parse", "HEAD"])).out.trim();
}

/** A remote (a plain repository) and the stage of a run that works on it. */
async function remoteRun(): Promise<{ remote: string; work: string; st: Stage }> {
  const remote = await repo();
  writeFileSync(join(remote, ".gitignore"), "node_modules/\n.env\n");
  await commit(remote, "ignore");
  const work = mkdtempSync(join(tmpdir(), "run-"));
  const st = stage(work);
  st.git = {
    remote: pathToFileURL(remote).href,
    base: "main",
    branch: "ether/x",
    author: { name: "t", email: "t@example.invalid" },
  };
  return { remote, work, st };
}

test("a kept work folder gets the branch as the remote has it now; ignored files stay", async () => {
  const { remote, work, st } = await remoteRun();
  await prepare(work, st);
  mkdirSync(join(work, "node_modules"));
  writeFileSync(join(work, "node_modules", "dep.js"), "x");
  writeFileSync(join(work, "a.txt"), "a\n");
  assert.equal((await ship(work, "Add a", st.git)).error, null);

  // A person pushed to the run branch, and main moved on.
  await git(remote, ["checkout", "-q", "ether/x"]);
  writeFileSync(join(remote, "b.txt"), "by a person\n");
  const pushed = await commit(remote, "b");
  await git(remote, ["checkout", "-q", "main"]);
  writeFileSync(join(remote, "c.txt"), "main\n");
  const main = await commit(remote, "c");

  const p = await prepare(work, st, null, true);
  assert.deepEqual(p, { base: main, start: pushed });
  assert.equal(readFileSync(join(work, "b.txt"), "utf8"), "by a person\n");
  assert.equal(existsSync(join(work, "node_modules", "dep.js")), true);
  // The lease is the remote's head: the next ship pushes on top of it.
  writeFileSync(join(work, "d.txt"), "d\n");
  const r = await ship(work, "Add d", st.git);
  assert.equal(r.error, null);
  assert.equal((await git(remote, ["rev-parse", "ether/x~1"])).out.trim(), pushed);
});

test("a kept work folder starts from the base when the branch was merged and deleted", async () => {
  const { remote, work, st } = await remoteRun();
  await prepare(work, st);
  writeFileSync(join(work, "a.txt"), "a\n");
  assert.equal((await ship(work, "Add a", st.git)).error, null);
  await git(remote, [...WHO, "merge", "-q", "--squash", "ether/x"]);
  const main = await commit(remote, "Add a (#1)");
  await git(remote, ["branch", "-q", "-D", "ether/x"]);

  const p = await prepare(work, st, null, true);
  assert.deepEqual(p, { base: main, start: main });
  assert.equal((await git(work, ["branch", "--show-current"])).out.trim(), "ether/x");
  writeFileSync(join(work, "e.txt"), "e\n");
  assert.equal((await ship(work, "Add e", st.git)).error, null);
  assert.equal((await git(remote, ["rev-parse", "ether/x~1"])).out.trim(), main);
});

test("a kept work folder that is not clean is refused", async () => {
  const { remote, work, st } = await remoteRun();
  await prepare(work, st);
  const again = (): Promise<unknown> => prepare(work, st, null, true);
  // A process that the agent left wrote a file after the ship.
  writeFileSync(join(work, "late.txt"), "late\n");
  await assert.rejects(again(), /did not ship/);
  await git(work, ["clean", "-fdq"]);
  await again();
  // A commit after the ship: the refresh would drop it.
  await git(work, [...WHO, "commit", "-q", "--allow-empty", "-m", "late"]);
  await assert.rejects(again(), /commits that the run did not ship/);
  await git(work, ["reset", "-q", "--hard", "HEAD~1"]);
  // A new secret file, which ship leaves out, is no such change.
  writeFileSync(join(work, "server.key"), "s3cret\n");
  await again();
  assert.equal(readFileSync(join(work, "server.key"), "utf8"), "s3cret\n");
  // A merge that is under way.
  writeFileSync(join(work, ".git", "MERGE_HEAD"), "");
  await assert.rejects(again(), /in the middle of something/);
  await git(work, ["merge", "--quit"]);
  await again();
  // The remote is gone.
  st.git!.remote = pathToFileURL(join(remote, "missing")).href;
  await assert.rejects(again(), /fetching main failed/);
  // No repository at all.
  await assert.rejects(prepare(mkdtempSync(join(tmpdir(), "none-")), st, null, true), /no repository/);
});
