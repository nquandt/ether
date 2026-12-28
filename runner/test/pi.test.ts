import assert from "node:assert/strict";
import { mkdtempSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";

import { Pi } from "../src/pi.ts";

const stage = (work: string) => ({
  type: "stage" as const,
  work,
  instructions: "",
  model: "echo",
  api: "openai-completions",
  tools: [],
  session: null,
  answer: null,
  restore: null,
  git: null,
  diff: null,
});

test("the end of a turn says how many messages the agent read after the prompt", async () => {
  // A "Pi" that reads each line as a message, but not the one that says so.
  const program = `
    const out = (v) => console.log(JSON.stringify(v));
    require("node:readline").createInterface({ input: process.stdin }).on("line", (l) => {
      const { message } = JSON.parse(l);
      if (!message.includes("late")) out({ type: "message_end", message: { role: "user", content: message } });
      if (message.includes("last")) out({ type: "agent_settled" });
    });`;
  const seen: unknown[] = [];
  let next: () => void = () => {};
  const pi = new Pi({
    argv: [process.execPath, "-e", program, "--"],
    agentDir: mkdtempSync(join(tmpdir(), "pi-agent-")),
    stage: stage(mkdtempSync(join(tmpdir(), "pi-work-"))),
    forward: "http://127.0.0.1:9",
    onEvent: (e) => {
      seen.push(e.frame);
      next();
    },
    onExit: () => {},
  });
  pi.start();
  for (const [prompt, steers, read] of [["last", [], 0], ["go on", ["a", "last"], 2], ["go on", ["a", "late, last"], 1]] as const) {
    const end = new Promise<void>((r) => (next = r));
    pi.prompt("p1", prompt);
    for (const s of steers) pi.steer(s);
    await end;
    assert.deepEqual(seen.pop(), { type: "settled", aborted: false, steers: read });
  }
  await pi.stop();
});

test("a command with no output is quiet until its next output, and other tools never are", async () => {
  // A "Pi" that prints the events that a prompt has.
  const program = `
    require("node:readline").createInterface({ input: process.stdin }).on("line", (l) => {
      for (const e of JSON.parse(JSON.parse(l).message)) console.log(JSON.stringify(e));
    });`;
  const seen: { type: string }[] = [];
  let next: () => void = () => {};
  const pi = new Pi({
    argv: [process.execPath, "-e", program, "--"],
    agentDir: mkdtempSync(join(tmpdir(), "pi-agent-")),
    stage: stage(mkdtempSync(join(tmpdir(), "pi-work-"))),
    forward: "http://127.0.0.1:9",
    quietMs: 50,
    onEvent: (e) => {
      seen.push(e.frame);
      next();
    },
    onExit: () => {},
  });
  pi.start();
  const says = async (events: unknown[], count: number) => {
    seen.length = 0;
    const all = new Promise<void>((r) => (next = () => seen.length === count && r()));
    pi.prompt("p1", JSON.stringify(events));
    await all;
    return seen.map((e) => e);
  };
  const start = (id: string, name: string) => ({ type: "tool_execution_start", toolCallId: id, toolName: name, args: {} });
  const quiet = (quiet_ms: number | null) => ({ type: "tool_quiet", id: "c", quiet_ms });
  // The tool that waits for a person started first: it would be quiet first.
  const first = await says([start("ask", "ask_person"), start("c", "bash")], 3);
  assert.deepEqual(first[2], quiet(50));
  // Output ends the silence, and a new one is told again.
  const update = { type: "tool_execution_update", toolCallId: "c", partialResult: {} };
  assert.deepEqual(await says([update], 2), [quiet(null), quiet(50)]);
  const end = await says([{ type: "tool_execution_end", toolCallId: "c", toolName: "bash", result: {} }, update, { type: "agent_settled" }], 2);
  assert.deepEqual(end.map((e) => e.type), ["tool_end", "settled"]);
  await pi.stop();
});

test("a prompt to a Pi that has exited does not end the runner", async () => {
  const work = mkdtempSync(join(tmpdir(), "pi-work-"));
  const agentDir = mkdtempSync(join(tmpdir(), "pi-agent-"));
  let exited: (v: { reason: string; expected: boolean }) => void = () => {};
  const exit = new Promise<{ reason: string; expected: boolean }>((r) => (exited = r));
  // A "Pi" that exits at once, without reading its input.
  const pi = new Pi({
    argv: [process.execPath, "-e", "", "--"],
    agentDir,
    stage: stage(work),
    forward: "http://127.0.0.1:9",
    onEvent: () => {},
    onExit: (reason, expected) => exited({ reason, expected }),
  });
  pi.start();
  // More than a pipe holds: the write fails with EPIPE once Pi has exited.
  pi.prompt("p1", "x".repeat(4 << 20));
  const e = await exit;
  assert.equal(e.expected, false);
  assert.match(e.reason, /^the harness stopped/);
});
