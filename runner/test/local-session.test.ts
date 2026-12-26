// The extension of a local session: which changes it asks about.

import assert from "node:assert/strict";
import { mkdirSync, mkdtempSync, symlinkSync } from "node:fs";
import { homedir, tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";

// Pi loads this file itself, so it has no types for Pi and is not in the typecheck.
const file: string = "../local/local-session.ts";
const { default: extension, outside } = await import(file);

const root = mkdtempSync(join(tmpdir(), "ether-local-"));
const work = join(root, "work");
mkdirSync(join(work, "src"), { recursive: true });
mkdirSync(join(root, "other"));

test("a change outside the start folder is one, also through a link", () => {
  for (const p of ["a.txt", "src/new/deep.txt", "@src/a.txt", join(work, "b.txt"), "..notes", "."]) {
    assert.equal(outside(work, p), false, p);
  }
  for (const p of ["../a.txt", "src/../../a.txt", join(root, "other", "a.txt"), "~/a.txt", "~", join(homedir(), "a.txt"), root]) {
    assert.equal(outside(work, p), true, p);
  }
  // A junction needs no rights on Windows.
  symlinkSync(join(root, "other"), join(work, "link"), "junction");
  assert.equal(outside(work, "link/a.txt"), true);
  assert.equal(outside(work, "link/new/a.txt"), true);
});

test("it asks before commands, unknown tools and changes outside, and keeps the answer for one kind", async () => {
  const on = new Map<string, (e: unknown, c: unknown) => unknown>();
  let auto = async (_args: string, _c: unknown) => {};
  const registerCommand = (_n: string, o: { handler: typeof auto }) => void (auto = o.handler);
  extension({ registerProvider() {}, registerCommand, on: (n: string, f: (e: unknown, c: unknown) => unknown) => void on.set(n, f) });
  const asked: string[] = [];
  let answer: string | undefined = "Yes";
  const c = { cwd: work, ui: { setStatus() {}, notify() {}, select: async (t: string) => (asked.push(t), answer) } };
  const call = async (toolName: string, input: unknown) => (await on.get("tool_call")!({ toolName, input }, c)) as { block?: boolean } | undefined;

  for (const [t, i] of [["read", { path: "/etc/hosts" }], ["edit", { path: "a.txt" }], ["write", { path: "src/b" }], ["ether_recall_search", {}]] as const) {
    assert.equal(await call(t, i), undefined, t);
  }
  assert.equal(asked.length, 0);
  assert.equal(await call("write", { path: "../a.txt" }), undefined);
  assert.equal(await call("bash", { command: "ls" }), undefined);
  assert.equal(asked.length, 2);
  // Escape gives no answer: that is a No.
  answer = undefined;
  assert.equal((await call("bash", { command: "ls" }))?.block, true);
  assert.equal((await call("something_new", {}))?.block, true);
  answer = "Yes, and do not ask again in this session";
  await call("bash", { command: "ls" });
  answer = "No";
  const before = asked.length;
  assert.equal(await call("bash", { command: "rm x" }), undefined);
  assert.equal(asked.length, before);
  assert.equal((await call("edit", { path: "../a.txt" }))?.block, true);

  // `/auto` stops all questions; off, it asks again, also what "do not ask again" stopped.
  await auto("", c);
  const until = asked.length;
  assert.equal(await call("edit", { path: "../a.txt" }), undefined);
  assert.equal(await call("something_new", {}), undefined);
  await auto("on", c);
  await auto("of", c);
  assert.equal(await call("bash", { command: "ls" }), undefined);
  assert.equal(asked.length, until);
  await auto("off", c);
  assert.equal((await call("bash", { command: "ls" }))?.block, true);
  assert.equal(asked.length, until + 1);
});

test("it tells whether the person stopped the turn", async () => {
  const on = new Map<string, (e: unknown, c: unknown) => unknown>();
  extension({ registerProvider() {}, registerCommand() {}, on: (n: string, f: (e: unknown, c: unknown) => unknown) => void on.set(n, f) });
  const told: unknown[] = [];
  const real = globalThis.fetch;
  globalThis.fetch = async (_url, init) => {
    told.push(JSON.parse(String(init?.body)));
    return new Response(JSON.stringify({ status: "" }));
  };
  try {
    await on.get("agent_start")!({}, {});
    await on.get("agent_settled")!({ aborted: false }, {});
    await on.get("agent_settled")!({ aborted: true }, {});
  } finally {
    globalThis.fetch = real;
  }
  assert.deepEqual(told, [
    { type: "working", on: true },
    { type: "working", on: false, stopped: false },
    { type: "working", on: false, stopped: true },
  ]);
});
