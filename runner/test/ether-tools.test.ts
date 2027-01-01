// The Ether tools as Pi has them: in a terminal, a wait for subagents ends when
// the person stops the agent or writes.

import assert from "node:assert/strict";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { createServer } from "node:http";
import type { AddressInfo } from "node:net";
import { registerHooks } from "node:module";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";

// Pi gives its extensions this module.
const typebox = "data:text/javascript,export const Type = { Unsafe: (s) => s }";
registerHooks({
  resolve: (name, context, next) => (name === "typebox" ? { url: typebox, shortCircuit: true } : next(name, context)),
});
// Pi loads this file itself, so it has no types for Pi and is not in the typecheck.
const file: string = "../assets/ether-tools.ts";
const { default: extension } = await import(file);

type Out = { content: { text: string }[] };
type Tool = { name: string; execute: (id: string, params: unknown, signal?: AbortSignal, onUpdate?: unknown, ctx?: unknown) => Promise<Out> };

test("a wait in a terminal ends with a stop or a message", async () => {
  const dir = mkdtempSync(join(tmpdir(), "ether-tools-"));
  let came = () => {};
  let left = () => {};
  // What Pi says of messages that the agent did not get yet.
  let pending = false;
  const ctx = { hasPendingMessages: () => pending };
  const server = createServer((req, res) => {
    // A wait never ends by itself; the others answer.
    if (!req.url!.endsWith("ether_helper_wait") && !req.url!.endsWith("ether_subagent_wait")) return void res.end(JSON.stringify({ text: "ok" }));
    res.on("close", () => left());
    came();
  });
  await new Promise<void>((r) => server.listen(0, "127.0.0.1", r));
  const url = `http://127.0.0.1:${(server.address() as AddressInfo).port}`;
  const load = (saved?: string) => {
    const at = join(dir, "tools.json");
    const tools = ["ether_helper_wait", "ether_subagent_wait", "ether_recall_search"].map((name) => ({ name, description: "A. B", parameters: {} }));
    writeFileSync(at, JSON.stringify({ url, saved, tools }));
    process.env.ETHER_TOOLS = at;
    const on = new Map<string, (e: unknown) => unknown>();
    const all = new Map<string, Tool>();
    extension({ on: (n: string, f: (e: unknown) => unknown) => void on.set(n, f), registerTool: (t: Tool) => void all.set(t.name, t) });
    return { on, all };
  };
  try {
    // In a sandbox the node ends the wait.
    assert.equal(load().on.has("input"), false);

    const { on, all } = load("saved.ts");
    const wait = async (name: string, signal?: AbortSignal) => {
      const here = new Promise<void>((r) => (came = r));
      const gone = new Promise<void>((r) => (left = r));
      const end = all.get(name)!.execute("c1", {}, signal, undefined, ctx);
      await here;
      return { end, gone };
    };
    const stop = new AbortController();
    const one = await wait("ether_helper_wait", stop.signal);
    stop.abort();
    await assert.rejects(one.end);
    await one.gone;

    const two = await wait("ether_subagent_wait", new AbortController().signal);
    // The current tool name ends when the person writes.
    on.get("input")!({ text: "a", streamingBehavior: "followUp" });
    on.get("input")!({ text: "b", streamingBehavior: "steer" });
    assert.match((await two.end).content[0].text, /The person wrote a message/);
    await two.gone;

    // The agent did not get "b" yet: the next wait ends at once.
    pending = true;
    const at_once = await all.get("ether_subagent_wait")!.execute("c3", {}, undefined, undefined, ctx);
    assert.match(at_once.content[0].text, /The person wrote a message/);
    // The person took it back: the wait goes on until a new one comes.
    pending = false;
    const back = await wait("ether_subagent_wait");
    on.get("input")!({ text: "c", streamingBehavior: "steer" });
    await back.end;
    await back.gone;
    // The agent has both now. A follow-up, which comes after its work, ends no wait.
    pending = true;
    for (let i = 0; i < 2; i++) on.get("message_start")!({ message: { role: "user" } });
    const three = await wait("ether_subagent_wait");
    on.get("input")!({ text: "d", streamingBehavior: "steer" });
    await three.end;
    await three.gone;
    // Nothing stays from a turn that ended.
    on.get("agent_end")!({});
    const four = await wait("ether_subagent_wait");
    on.get("input")!({ text: "e", streamingBehavior: "steer" });
    await four.end;
    await four.gone;

    // The other tools go as before, also after a stop.
    const other = all.get("ether_recall_search")!.execute("c2", {}, stop.signal);
    assert.equal((await other).content[0].text, "ok");
  } finally {
    delete process.env.ETHER_TOOLS;
    server.closeAllConnections();
    server.close();
    rmSync(dir, { recursive: true, force: true });
  }
});
