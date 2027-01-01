// The TypeScript frame types against the protocol schema: the type lists
// match, every typed sample (each field filled) validates and names every
// property of its schema, and the frames that the runner builds validate.

import assert from "node:assert/strict";
import { test } from "node:test";

import { parts } from "../src/conn.ts";
import { DOWN_TYPES, PROTOCOL_VERSION, UP_TYPES } from "../src/protocol.ts";
import type { Checkpoint, Down, Stage, Up } from "../src/protocol.ts";
import { check, propsOf, SCHEMA, types } from "./schema.ts";

const ckpt: Checkpoint = {
  harness: "pi",
  format: 3,
  reason: "tool",
  session: '{"type":"session"}\n',
  base: "a".repeat(40),
  start: "a".repeat(40),
  diff_base: "diff --git a/x b/x\n",
  diff_start: "diff --git a/x b/x\n",
  numstat: "1\t0\tx\n",
  sha_session: "0".repeat(64),
  sha_diff_base: "0".repeat(64),
  sha_diff_start: "0".repeat(64),
  files: { manifest: ["p1"] },
  repos: [{ folder: "app", base: "a".repeat(40), start: "a".repeat(40), diff_base: "", diff_start: "", numstat: "", own: "1\t0\tx\n" }],
};

const stage: Stage = {
  type: "stage",
  work: "/work",
  instructions: "Be brief.",
  model: "echo",
  model_entry: { id: "echo" },
  api: "openai-completions",
  tools: [
    { name: "ask_person", description: "Ask the person.", parameters: { type: "object" } },
    { name: "recall_search", description: "Search.", parameters: { type: "object" }, route: "recall" },
  ],
  session: { harness: "pi", format: 3, data: "{}\n" },
  answer: "Keep as redirect",
  restore: "A tool call started after the checkpoint: write ether-notes.md.",
  git: {
    remote: "http://127.0.0.1:1/git/r",
    base: "main",
    branch: "ether/run-1",
    author: { name: "Agent", email: "agent@example.invalid" },
    partial: false,
    reference: null,
    kept: true,
  },
  ship_only: true,
  setup: { command: "dotnet restore", limit_ms: 600_000 },
  diff: { base: "a".repeat(40), start: "b".repeat(40), patch: "" },
  files: { manifest: null, change: true, secrets: true, max_file: 1, max_total: 1, max_secret: 1, max_count: 1, max_pack: 1, helper: true },
  repos: [
    {
      folder: "app",
      remote: "github.com/team/app",
      base: "main",
      branch: "ether/run-1",
      author: { name: "Agent", email: "agent@example.invalid" },
      partial: false,
      reference: null,
      diff: { base: "a".repeat(40), start: "b".repeat(40), patch: "" },
      change: true,
      kept: true,
    },
  ],
};

const shipped = {
  type: "shipped",
  seq: 8,
  head: "a".repeat(40),
  pushed: true,
  error: null,
  kept_out: [".env"],
  repos: [{ folder: "app", head: null, pushed: false, error: "x", kept_out: [".env"], commits: 2 }],
} as const satisfies Up;

const UP: Up[] = [
  {
    type: "hello",
    versions: [1],
    run: "run-1",
    epoch: 2,
    runner: { version: "0.1.0" },
    harness: { name: "pi", version: "1.5.2", session_formats: [3] },
    image: "sha256:abc",
    ack: 0,
    ops: [...UP_TYPES],
    state: { staged: false, turn: null, pending_tools: [], parked: false },
    dials: { count: 3, unanswered: 1, failed: 1, ms: 6000 },
  },
  { type: "text", seq: 1, delta: "Hi" },
  { type: "message", seq: 2, text: "Hi", tokens: 10, cost: 0.01, stop_reason: "stop", error: null },
  { type: "tool_start", seq: 3, id: "c1", name: "write", args: { path: "x" } },
  { type: "tool_end", seq: 4, id: "c1", name: "write", args: { path: "x" }, result: "ok", is_error: false },
  { type: "tool_quiet", seq: 14, id: "t1", quiet_ms: 600000 },
  { type: "settled", seq: 5, aborted: false },
  { type: "setup", seq: 11, state: "running", title: "Installing go 1.24.5", detail: null, what: "tools" },
  { type: "setup", seq: 12, state: "failed", title: "Could not install go 1.24.5 (3 s)", detail: "Blocked: dl.google.com", what: "tools" },
  { type: "error", seq: 6, reason: "boom" },
  { type: "parked", seq: 7, ckpt: 6 },
  shipped,
  { type: "ready", seq: 9, run: "run-2", head: "a".repeat(40), error: null },
  { type: "tool_call", seq: 9, call: "k1", name: "ask_person", args: { question: "?" } },
  ...parts(10, JSON.stringify(ckpt)),
  { type: "model_call", call: "m1", path: "chat/completions", query: null, headers: { "content-type": "application/json" }, body: "e30=" },
  { type: "git_call", call: "g1", method: "GET", path: "github.com/o/r.git/info/refs", query: "service=git-upload-pack", headers: {} },
  { type: "git_body", call: "g1", data: "e30=" },
  { type: "git_end", call: "g1" },
  { type: "file_put", call: "f1", sealed: false, data: "e30=" },
  { type: "file_get", call: "f2", ref: "p1" },
  { type: "ping" },
  { type: "pong" },
  { type: "unknown", op: "later" },
];

const DOWN: Down[] = [
  { type: "welcome", version: 2, ops: [...DOWN_TYPES], ack: 0, epoch: 1 },
  { type: "refused", code: "fenced", reason: "a newer epoch" },
  stage,
  { type: "next", run: "run-2", stage },
  { type: "turn", id: "t1", text: "Tidy the README" },
  { type: "steer", text: "Also the docs" },
  { type: "park" },
  { type: "ship", message: "Tidy", messages: { app: "Tidy app PR title", site: "Tidy site PR title" } },
  { type: "cancel" },
  { type: "stop" },
  { type: "superseded" },
  { type: "moved", after_ms: 0 },
  { type: "ack", seq: 4 },
  { type: "tool_result", call: "k1", text: "Keep as redirect", is_error: false, take: [{ folder: "app", start: "b".repeat(40), before: [], after: ["p1"] }] },
  { type: "model_head", call: "m1", status: 200, content_type: "text/event-stream" },
  { type: "model_body", call: "m1", data: "e30=" },
  { type: "model_end", call: "m1", error: null },
  { type: "file_ref", call: "f1", ref: "p1", error: null },
  { type: "file_data", call: "f2", data: "e30=", error: null },
  { type: "ping" },
  { type: "pong" },
  { type: "unknown", op: "later" },
];

test("the version matches the schema", () => {
  assert.equal(SCHEMA["x-ether-protocol"], PROTOCOL_VERSION);
});

test("the type lists match the schema", () => {
  assert.deepEqual([...UP_TYPES], types("up"));
  assert.deepEqual([...DOWN_TYPES], types("down"));
});

test("every sample validates and names each property of its type", () => {
  const seen = new Set<string>();
  for (const [side, frames] of [["up", UP], ["down", DOWN]] as const) {
    for (const f of frames) {
      seen.add(`${side}:${f.type}`);
      assert.deepEqual(check({ $ref: `#/$defs/${side}` }, f), [], JSON.stringify(f));
      const def = f.type === "ckpt" ? "ckpt" : f.type;
      assert.deepEqual(Object.keys(f).sort(), propsOf(def).sort(), `${side} ${f.type}`);
    }
  }
  for (const t of UP_TYPES) assert.ok(seen.has(`up:${t}`), t);
  for (const t of DOWN_TYPES) assert.ok(seen.has(`down:${t}`), t);
  assert.deepEqual(Object.keys(ckpt).sort(), propsOf("checkpoint").sort());
  assert.deepEqual(check({ $ref: "#/$defs/checkpoint" }, ckpt), []);
  type Def = { oneOf: { properties?: Record<string, unknown> }[] };
  const gitDef = (SCHEMA.$defs.stage.properties as Record<string, Def>).git;
  assert.deepEqual(Object.keys(stage.git!).sort(), Object.keys(gitDef.oneOf[1].properties!).sort());
  type List = { items: { properties: Record<string, unknown> } };
  for (const [def, one] of [["stage", stage.repos![0]], ["checkpoint", ckpt.repos![0]], ["shipped", shipped.repos![0]]] as const) {
    const list = (SCHEMA.$defs[def].properties as Record<string, List>).repos;
    assert.deepEqual(Object.keys(one).sort(), Object.keys(list.items.properties).sort(), def);
  }
});

test("bad frames are refused", () => {
  assert.notDeepEqual(check({ $ref: "#/$defs/up" }, { type: "text", seq: 0, delta: "x" }), []);
  assert.notDeepEqual(check({ $ref: "#/$defs/up" }, { type: "text", seq: 1 }), []);
  assert.notDeepEqual(check({ $ref: "#/$defs/up" }, { type: "text", seq: 1, delta: "x", extra: 1 }), []);
  assert.notDeepEqual(check({ $ref: "#/$defs/down" }, { type: "refused", code: "nope", reason: "" }), []);
  assert.notDeepEqual(check({ $ref: "#/$defs/up" }, { type: "welcome", version: 1, ops: [], ack: 0 }), []);
});

test("a large checkpoint goes in parts that join to the body", () => {
  const body = JSON.stringify({ ...ckpt, diff_base: "x".repeat(600 * 1024) });
  const p = parts(1, body);
  assert.equal(p.length, 3);
  assert.ok(p.every((x, i) => x.part === i && x.parts === 3 && x.seq === 1));
  const whole = Buffer.concat(p.map((x) => Buffer.from(x.data, "base64"))).toString("utf8");
  assert.equal(whole, body);
});
