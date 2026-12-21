import assert from "node:assert/strict";
import { mkdtempSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";

import { Pi } from "../src/pi.ts";

test("a prompt to a Pi that has exited does not end the runner", async () => {
  const work = mkdtempSync(join(tmpdir(), "pi-work-"));
  const agentDir = mkdtempSync(join(tmpdir(), "pi-agent-"));
  let exited: (v: { reason: string; expected: boolean }) => void = () => {};
  const exit = new Promise<{ reason: string; expected: boolean }>((r) => (exited = r));
  // A "Pi" that exits at once, without reading its input.
  const pi = new Pi({
    argv: [process.execPath, "-e", "", "--"],
    agentDir,
    stage: {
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
      diff: null,
    },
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
