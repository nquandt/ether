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
