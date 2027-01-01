import assert from "node:assert/strict";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, utimesSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { pathToFileURL } from "node:url";

import { addErrors, change, checkpoint, git, leftBase, prepare, ship } from "../src/workspace.ts";
import type { Change, Points, SavedChange } from "../src/workspace.ts";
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
  const left = (await prepare(work, st)).base;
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
  await commit(remote, "c");

  const p = await prepare(work, st, null, true);
  assert.deepEqual(p, { base: left, start: pushed });
  assert.equal(readFileSync(join(work, "b.txt"), "utf8"), "by a person\n");
  assert.equal(existsSync(join(work, "node_modules", "dep.js")), true);
  // The lease is the remote's head: the next ship pushes on top of it.
  writeFileSync(join(work, "d.txt"), "d\n");
  const r = await ship(work, "Add d", st.git);
  assert.equal(r.error, null);
  assert.equal((await git(remote, ["rev-parse", "ether/x~1"])).out.trim(), pushed);
});

test("what others merged into the base is no change of a later run", async () => {
  const { remote, work, st } = await remoteRun();
  await prepare(work, st);
  writeFileSync(join(work, "a.txt"), "a\n");
  assert.equal((await ship(work, "Add a", st.git)).error, null);
  writeFileSync(join(remote, "c.txt"), "others\n");
  const main = await commit(remote, "c");

  const counted = async (dir: string, p: Points): Promise<Change> => change(dir, join(mkdtempSync(join(tmpdir(), "idx-")), "index"), p);
  // The same in a new clone and in the kept work folder.
  const clone = empty();
  for (const [dir, kept] of [[clone, false], [work, true]] as const) {
    const p = await prepare(dir, st, null, kept);
    const c = await counted(dir, p);
    assert.equal(c.numstat, "1\t0\ta.txt\n");
    // Put back on the base as it is now, it takes nothing away.
    const now = empty();
    await git(now, ["clone", "-q", remote, "."]);
    assert.equal((await git(now, ["apply", "--binary", "-"], {}, c.diff_base)).code, 0);
    assert.equal(readFileSync(join(now, "c.txt"), "utf8").trim(), "others");
    assert.equal(existsSync(join(now, "a.txt")), true);
  }

  // The agent merges the base: what came with it is not its change.
  const p = await prepare(clone, st, null, true);
  assert.notEqual(p.base, main);
  assert.equal((await git(clone, [...WHO, "merge", "-q", "--no-edit", "origin/main"])).code, 0);
  assert.equal(await leftBase(clone, "main"), main);
  assert.equal((await counted(clone, { ...p, base: main })).numstat, "1\t0\ta.txt\n");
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

/** A change on `a.txt` that the last message kept: the diff as the node has it. */
async function keptChange(work: string, st: Stage): Promise<{ st: Stage; p: Points }> {
  const p = await prepare(work, st);
  writeFileSync(join(work, "README.md"), "hello\nkept\n");
  const c = await change(work, join(mkdtempSync(join(tmpdir(), "idx-")), "index"), p);
  const next = { ...st, git: { ...st.git!, kept: true }, diff: { base: p.base!, start: p.start!, patch: c.patch.toString("utf8") } };
  return { st: next, p };
}

const empty = (): string => mkdtempSync(join(tmpdir(), "run-"));

test("kept changes go on from the commit where they started, also when the base moved on", async () => {
  const { remote, work, st: first } = await remoteRun();
  const { st, p } = await keptChange(work, first);
  writeFileSync(join(remote, "README.md"), "other\n");
  await commit(remote, "main moves on");

  const again = empty();
  assert.deepEqual(await prepare(again, { ...st, diff: { ...st.diff!, patch: Buffer.from(st.diff!.patch) } }), { base: p.start, start: p.start });
  assert.equal(readFileSync(join(again, "README.md"), "utf8"), "hello\nkept\n");
  assert.equal((await ship(again, "Ship the kept", st.git, null, p.start)).error, null);
  assert.equal((await git(remote, ["show", "ether/x:README.md"])).out, "hello\nkept\n");
});

/** A pushed branch, a change on it that was kept, and a person's push after that. */
async function movedBranch(theirs: string): Promise<{ st: Stage; pushed: string; remote: string }> {
  const { remote, work, st: first } = await remoteRun();
  await prepare(work, first);
  writeFileSync(join(work, "README.md"), "1\n2\n3\n4\n5\n");
  assert.equal((await ship(work, "First", first.git)).error, null);
  const p = await prepare(work, first, null, true);
  writeFileSync(join(work, "README.md"), "kept\n2\n3\n4\n5\n");
  const c = await change(work, join(mkdtempSync(join(tmpdir(), "idx-")), "index"), p);
  await git(remote, ["checkout", "-q", "ether/x"]);
  writeFileSync(join(remote, "README.md"), theirs);
  const pushed = await commit(remote, "by a person");
  await git(remote, ["checkout", "-q", "main"]);
  const st = { ...first, git: { ...first.git!, kept: true }, diff: { base: p.base!, start: p.start!, patch: c.patch.toString("utf8") } };
  // The kept sandbox itself is refused: its work folder has the old branch.
  await assert.rejects(prepare(work, st, null, true, p), /moved on since the changes were kept/);
  return { st, pushed, remote };
}

const bytes = (st: Stage): Omit<Stage, "diff"> & { diff: SavedChange } => ({ ...st, diff: { ...st.diff!, patch: Buffer.from(st.diff!.patch) } });

test("kept changes are merged on a branch that someone pushed to, and overwrite nothing", async () => {
  const { st, pushed, remote } = await movedBranch("1\n2\n3\n4\ntheirs\n");
  const work = empty();
  const p = await prepare(work, { ...bytes(st), ship_only: true });
  assert.equal(p.start, pushed);
  assert.equal(p.note, undefined);
  assert.equal(readFileSync(join(work, "README.md"), "utf8"), "kept\n2\n3\n4\ntheirs\n");
  assert.equal((await ship(work, "Ship", st.git, null, p.start)).error, null);
  assert.equal((await git(remote, ["rev-parse", "ether/x~1"])).out.trim(), pushed);
});

test("kept changes in conflict go to the agent, and stop a run with no turn", async () => {
  const { st, pushed } = await movedBranch("theirs\n2\n3\n4\n5\n");
  await assert.rejects(prepare(empty(), { ...bytes(st), ship_only: true }), /do not fit on it: send a message/);
  const work = empty();
  const p = await prepare(work, bytes(st));
  assert.equal(p.start, pushed);
  assert.match(p.note!, /conflicts to solve .* in: README\.md/);
  assert.match(readFileSync(join(work, "README.md"), "utf8"), /<<<<<<<[^]*theirs[^]*kept/);
});

test("kept changes that Git cannot merge are a patch for the agent", async () => {
  const { st } = await movedBranch("theirs\n2\n3\n4\n5\n");
  // The commits that the change was made on are gone.
  const patch = st.diff!.patch.replace(/^index .*$/m, `index ${"1".repeat(40)}..${"2".repeat(40)} 100644`);
  const work = empty();
  const p = await prepare(work, bytes({ ...st, diff: { ...st.diff!, patch } }));
  assert.match(p.note!, /not in the work folder/);
  assert.equal(readFileSync(join(work, ".ether/keep/kept-changes.patch"), "utf8"), patch);
});
