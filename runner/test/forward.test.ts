// The runner's loopback forward for Ether tools: a tool with a route goes
// to the node's gateway tool as a model_call (the Assistant's recall tools),
// a tool without one as a durable tool_call (ask_person).

import assert from "node:assert/strict";
import { test } from "node:test";

import type { Conn } from "../src/conn.ts";
import { Forward } from "../src/forward.ts";
import type { DurableNoSeq, ModelCall, Tool, Up } from "../src/protocol.ts";

/** A connection that records what goes up and tells each frame as it comes. */
class FakeConn {
  live: Up[] = [];
  durable: DurableNoSeq[] = [];
  up = true;
  private waiters: ((f: Up | DurableNoSeq) => void)[] = [];

  whenReady(): Promise<void> {
    return Promise.resolve();
  }

  sendLive(f: Up): boolean {
    if (!this.up) return false;
    this.live.push(f);
    this.tell(f);
    return true;
  }

  sendDurable(f: DurableNoSeq): number {
    this.durable.push(f);
    this.tell(f);
    return this.durable.length;
  }

  /** The next frame that goes up. */
  next(): Promise<Up | DurableNoSeq> {
    return new Promise((r) => this.waiters.push(r));
  }

  private tell(f: Up | DurableNoSeq): void {
    const w = this.waiters.shift();
    if (w) w(f);
  }
}

const TOOLS: Tool[] = [
  { name: "ask_person", description: "Ask.", parameters: { type: "object" } },
  { name: "recall_search", description: "Search.", parameters: { type: "object" }, route: "recall" },
  { name: "recall_read_thread", description: "Read.", parameters: { type: "object" }, route: "thread" },
];

async function setup(): Promise<{ conn: FakeConn; fwd: Forward }> {
  const conn = new FakeConn();
  const fwd = new Forward(conn as unknown as Conn);
  fwd.setTools(TOOLS);
  await fwd.listen();
  return { conn, fwd };
}

function callTool(fwd: Forward, name: string, args: unknown): Promise<{ text: string; is_error: boolean }> {
  return fetch(`${fwd.url}/tool/${encodeURIComponent(name)}`, {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify({ id: "t1", args }),
  }).then(async (r) => {
    assert.equal(r.status, 200);
    return JSON.parse(await r.text()) as { text: string; is_error: boolean };
  });
}

function answer(fwd: Forward, call: string, status: number, body: string, error: string | null = null): void {
  fwd.onDown({ type: "model_head", call, status, content_type: "text/plain" });
  fwd.onDown({ type: "model_body", call, data: Buffer.from(body).toString("base64") });
  fwd.onDown({ type: "model_end", call, error });
}

test("a routed tool goes to the node's gateway tool as a model call", async () => {
  const { conn, fwd } = await setup();
  try {
    const sent = conn.next();
    const result = callTool(fwd, "recall_search", { q: "roof cost", project: "p-1" });
    const f = (await sent) as ModelCall;
    assert.equal(f.type, "model_call");
    assert.equal(f.path, "ether/recall");
    assert.equal(f.query, null);
    assert.deepEqual(JSON.parse(Buffer.from(f.body, "base64").toString("utf8")), { q: "roof cost", project: "p-1" });
    // The answer comes in parts.
    fwd.onDown({ type: "model_head", call: f.call, status: 200, content_type: "text/plain" });
    fwd.onDown({ type: "model_body", call: f.call, data: Buffer.from("1. roof ").toString("base64") });
    fwd.onDown({ type: "model_body", call: f.call, data: Buffer.from("12400").toString("base64") });
    fwd.onDown({ type: "model_end", call: f.call, error: null });
    assert.deepEqual(await result, { text: "1. roof 12400", is_error: false });
    // No durable tool call, and nothing left waiting.
    assert.deepEqual(conn.durable, []);
    assert.deepEqual(fwd.pendingTools(), []);
  } finally {
    fwd.close();
  }
});

test("the node's refusal of a routed call is the tool's error, with the reason", async () => {
  const { conn, fwd } = await setup();
  try {
    const sent = conn.next();
    const result = callTool(fwd, "recall_read_thread", { space: "sp-other", thread: "th-1" });
    const f = (await sent) as ModelCall;
    assert.equal(f.path, "ether/thread");
    answer(fwd, f.call, 400, "you can read only your own space and your projects");
    assert.deepEqual(await result, {
      text: "the node refused the call (400): you can read only your own space and your projects",
      is_error: true,
    });
  } finally {
    fwd.close();
  }
});

test("a routed call fails when the answer breaks, the connection breaks while it answers, or there is none", async () => {
  const { conn, fwd } = await setup();
  try {
    let sent = conn.next();
    let result = callTool(fwd, "recall_search", { q: "x" });
    let f = (await sent) as ModelCall;
    answer(fwd, f.call, 200, "half", "the stream broke");
    assert.deepEqual(await result, { text: "the call to the node failed: the stream broke", is_error: true });

    sent = conn.next();
    result = callTool(fwd, "recall_search", { q: "x" });
    f = (await sent) as ModelCall;
    // A break before the head: the same call goes up again once connected.
    const again = conn.next();
    fwd.lost();
    assert.deepEqual(await again, f);
    // A break after the head fails it.
    fwd.onDown({ type: "model_head", call: f.call, status: 200, content_type: "text/plain" });
    fwd.lost();
    assert.deepEqual(await result, { text: "the connection to the node broke", is_error: true });
    // A late answer for the lost call is dropped.
    answer(fwd, f.call, 200, "late");

    conn.up = false;
    assert.deepEqual(await callTool(fwd, "recall_search", { q: "x" }), {
      text: "no connection to the node",
      is_error: true,
    });
  } finally {
    fwd.close();
  }
});

test("a tool without a route is a durable tool call that the run answers", async () => {
  const { conn, fwd } = await setup();
  try {
    const sent = conn.next();
    const result = callTool(fwd, "ask_person", { question: "Keep it?" });
    const f = await sent;
    assert.equal(f.type, "tool_call");
    assert.equal(conn.live.length, 0);
    const tc = f as Extract<DurableNoSeq, { type: "tool_call" }>;
    assert.equal(tc.name, "ask_person");
    assert.deepEqual(tc.args, { question: "Keep it?" });
    assert.deepEqual(fwd.pendingTools(), [tc.call]);
    fwd.onDown({ type: "tool_result", call: tc.call, text: "Keep", is_error: false });
    assert.deepEqual(await result, { text: "Keep", is_error: false });
  } finally {
    fwd.close();
  }
});

test("a new stage's tools replace the routes", async () => {
  const { conn, fwd } = await setup();
  try {
    // A stage without the recall tools (not the Assistant): the same name is
    // then a durable tool call, which the node answers or refuses.
    fwd.setTools([{ name: "recall_search", description: "Search.", parameters: { type: "object" } }]);
    const sent = conn.next();
    const result = callTool(fwd, "recall_search", { q: "x" });
    const f = await sent;
    assert.equal(f.type, "tool_call");
    const tc = f as Extract<DurableNoSeq, { type: "tool_call" }>;
    fwd.onDown({ type: "tool_result", call: tc.call, text: "no tool", is_error: true });
    assert.deepEqual(await result, { text: "no tool", is_error: true });
  } finally {
    fwd.close();
  }
});

test("a model call with no head is sent again after a break; one that was answering fails", async () => {
  const { conn, fwd } = await setup();
  try {
    let sent = conn.next();
    const first = fetch(`${fwd.url}/gw/x/v1/chat/completions`, {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: "{}",
    });
    const f = (await sent) as ModelCall;
    assert.equal(f.type, "model_call");
    assert.equal(f.path, "v1/chat/completions");
    sent = conn.next();
    fwd.lost();
    assert.deepEqual(await sent, f);
    answer(fwd, f.call, 200, "hello");
    const r = await first;
    assert.equal(r.status, 200);
    assert.equal(await r.text(), "hello");

    sent = conn.next();
    const second = fetch(`${fwd.url}/gw/x/v1/chat/completions`, { method: "POST", body: "{}" });
    const g = (await sent) as ModelCall;
    fwd.onDown({ type: "model_head", call: g.call, status: 200, content_type: "text/plain" });
    fwd.onDown({ type: "model_body", call: g.call, data: Buffer.from("half").toString("base64") });
    const res = await second;
    fwd.lost();
    await assert.rejects(res.text());
  } finally {
    fwd.close();
  }
});
