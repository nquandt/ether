import assert from "node:assert/strict";
import { existsSync, mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";

import { change, checkpoint, git, prepare, ship } from "../src/workspace.ts";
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
