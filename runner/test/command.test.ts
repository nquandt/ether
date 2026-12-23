// The project's setup command (command.ts), and how a full memory is found
// (oom.ts). No network and no clock.

import assert from "node:assert/strict";
import { mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";

import { runCommand, short, tail } from "../src/command.ts";
import { oomKills, stopReason } from "../src/oom.ts";
import { Setup } from "../src/setup.ts";
import type { SetupOptions, Step } from "../src/setup.ts";

function box(o: Partial<SetupOptions> = {}) {
  const work = mkdtempSync(join(tmpdir(), "command-"));
  const steps: Step[] = [];
  const stop = new AbortController();
  const setup = new Setup({
    work, env: process.env, limitMs: 600_000, signal: stop.signal, onStep: (s) => steps.push(s), now: () => 0, ...o,
  });
  return { work, steps, stop, setup };
}

test("the command runs in the folder, and its output is in the thread, in order", async () => {
  const b = box();
  const r = await runCommand(b.setup, "echo one\necho two >&2\necho three\necho made > made.txt");
  assert.deepEqual(b.steps, [
    { state: "running", title: "Running the setup command", detail: null },
    { state: "done", title: "Ran the setup command (0 ms)", detail: "one\ntwo\nthree" },
  ]);
  assert.equal(r.whole, true);
  assert.equal(readFileSync(join(b.work, "made.txt"), "utf8"), "made\n");
});

test("a failure says the exit code and the output, to the thread and to the agent", async () => {
  const b = box();
  const r = await runCommand(b.setup, "echo 'NU1101: no package Foo'\nexit 7");
  assert.equal(b.steps[1].title, "The setup command failed (0 ms)");
  assert.equal(b.steps[1].detail, "It ended with exit code 7.\nNU1101: no package Foo");
  assert.match(r.note, /failed: `echo 'NU1101.*may not run.*exit code 7/s);
  assert.equal(r.whole, true);
});

test("the time limit ends the command, and the text says so", async () => {
  const b = box({ limitMs: 1 });
  const r = await runCommand(b.setup, "sleep 600");
  assert.equal(b.steps[1].detail, "It did not finish within 1 ms, so it was stopped.");
  assert.equal(r.whole, true);
});

test("a stop of the run ends the command, which then did not have its turn", async () => {
  const b = box();
  b.stop.abort();
  const r = await runCommand(b.setup, "echo never");
  assert.equal(b.steps[1].state, "failed");
  assert.equal(b.steps[1].detail, "The run was stopped.");
  assert.equal(r.whole, false);
});

test("the output is its end, with no colors and no progress lines", () => {
  assert.equal(tail("\u001b[31mred\u001b[0m\r\n1%\r50%\r100%\ndone\n\n"), "red\n100%\ndone");
  assert.equal(tail("aaaa\nbbbb\ncccc\n", 8), "…\ncccc");
  assert.equal(short(`  ${"x".repeat(100)}\nmore`), `${"x".repeat(79)}…`);
});

test("a full memory is found in the count of the sandbox, else in the one of the machine", () => {
  const dir = mkdtempSync(join(tmpdir(), "oom-"));
  const [own, machine] = [join(dir, "memory.events"), join(dir, "vmstat")];
  writeFileSync(machine, "oom_kill_disable 1\noom_kill 5\n");
  assert.equal(oomKills([own, machine]), 5);
  writeFileSync(own, "low 0\noom 3\noom_kill 2\n");
  assert.equal(oomKills([own, machine]), 2);
  assert.equal(oomKills([join(dir, "none")]), null);
  assert.equal(stopReason("the harness stopped", 1, 2), "the sandbox ran out of memory, and the harness stopped");
  assert.equal(stopReason("the harness stopped", 2, 2), "the harness stopped");
  assert.equal(stopReason("the harness stopped", null, 2), "the harness stopped");
});
