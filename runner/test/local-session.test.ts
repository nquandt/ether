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

test("in a background process it stops and starts Pi's screen for each window", async () => {
  const real = globalThis.fetch;
  // The orders go out one by one; then the request stays open.
  const orders = [{ type: "hide" }, { type: "hide" }, { type: "show", mark: "<1>" }, { type: "show", mark: "<2>" }, { type: "quit" }];
  const told: string[] = [];
  let quit = () => {};
  const done = new Promise<void>((r) => (quit = r));
  globalThis.fetch = async (url, init) => {
    if (String(url).endsWith("/orders")) {
      const o = orders.shift();
      return o ? new Response(JSON.stringify([o])) : new Promise(() => {});
    }
    told.push(JSON.parse(String(init?.body)).type);
    return new Response(JSON.stringify({ status: "" }));
  };
  process.env.ETHER_CHAT_HOLDER = "1";
  try {
    const { default: held } = await import(`${file}?held`);
    const on = new Map<string, (e: unknown, c: unknown) => unknown>();
    const commands = new Map<string, () => unknown>();
    held({
      registerProvider() {},
      registerCommand: (n: string, o: { handler: () => unknown }) => void commands.set(n, o.handler),
      getSessionName() {},
      on: (n: string, f: (e: unknown, c: unknown) => unknown) => void on.set(n, f),
    });
    const did: string[] = [];
    const tui = {
      stopped: false,
      stop: () => (did.push("stop"), (tui.stopped = true)),
      start: () => (did.push("start"), (tui.stopped = false)),
      requestRender: (all: boolean) => did.push(all ? "all" : "some"),
      terminal: { write: (s: string) => did.push(s) },
    };
    const ui = { setStatus() {}, notify() {}, onTerminalInput() {}, setWidget: (_n: string, make?: (t: unknown) => unknown) => void make?.(tui) };
    const sessionManager = { getSessionId: () => "s", getSessionFile: () => "f", getSessionName() {}, getEntries: () => [], getBranch: () => [] };
    const c = { cwd: work, ui, sessionManager, abort: () => did.push("abort"), shutdown: () => (did.push("shutdown"), quit()) };
    await on.get("session_start")!({ reason: "startup" }, c);
    await done;
    // Two starts with no stop between them would give each key twice.
    assert.deepEqual(did, ["stop", "<1>", "start", "all", "stop", "<2>", "start", "all", "abort", "shutdown"]);
    await commands.get("detach")!();
    assert.deepEqual(told.filter((t) => t === "screen" || t === "detach"), ["screen", "detach"]);
  } finally {
    delete process.env.ETHER_CHAT_HOLDER;
    globalThis.fetch = real;
  }
});

test("the first message of a start from the web app is news, a later message from there is not", async () => {
  const real = globalThis.fetch;
  const orders = [{ type: "begin", text: "@a.txt --auto" }, { type: "say", text: "Go on" }];
  const told: { type: string; text?: string }[] = [];
  globalThis.fetch = async (url, init) => {
    if (String(url).endsWith("/orders")) return orders.length ? new Response(JSON.stringify(orders.splice(0))) : new Promise(() => {});
    told.push(JSON.parse(String(init?.body)));
    return new Response(JSON.stringify({ status: "" }));
  };
  try {
    const on = new Map<string, (e: unknown, c: unknown) => unknown>();
    const said: string[] = [];
    let both = () => {};
    const done = new Promise<void>((r) => (both = r));
    extension({
      registerProvider() {},
      registerCommand() {},
      sendUserMessage: (t: string) => said.push(t) === 2 && both(),
      on: (n: string, f: (e: unknown, c: unknown) => unknown) => void on.set(n, f),
    });
    const sessionManager = { getSessionId: () => "s", getSessionFile: () => "f" };
    await on.get("session_start")!({ reason: "startup" }, { cwd: work, ui: { setStatus() {}, notify() {} }, sessionManager });
    await done;
    assert.deepEqual(said, ["@a.txt --auto", "Go on"]);
    for (const text of said) await on.get("message_end")!({ message: { role: "user", content: text } }, {});
    assert.deepEqual(told.filter((t) => t.type === "message").map((t) => t.text), ["@a.txt --auto"]);
  } finally {
    globalThis.fetch = real;
  }
});
