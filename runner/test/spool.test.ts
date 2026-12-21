import assert from "node:assert/strict";
import { mkdtempSync, readFileSync, writeFileSync, appendFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";

import { Spool } from "../src/spool.ts";

const dir = () => mkdtempSync(join(tmpdir(), "spool-"));

test("entries get sequences in order and leave only by ack", () => {
  const s = new Spool(dir());
  assert.equal(s.add({ type: "text", delta: "a" }).seq, 1);
  assert.equal(s.addCkpt("{}").seq, 2);
  assert.equal(s.add({ type: "settled", aborted: false }).seq, 3);
  s.ackUpTo(2);
  assert.deepEqual(s.unacked().map((e) => e.seq), [3]);
  s.ackUpTo(1);
  assert.equal(s.ack, 2);
});

test("the spool survives a restart: unacked entries, the ack and the next sequence", () => {
  const d = dir();
  const a = new Spool(d);
  a.add({ type: "text", delta: "a" });
  a.add({ type: "text", delta: "b" });
  a.add({ type: "text", delta: "c" });
  a.ackUpTo(1);
  // A crash in the middle of a write leaves a cut line: it was never sent.
  appendFileSync(join(d, "spool.jsonl"), '{"seq":4,"fra');
  const b = new Spool(d);
  assert.equal(b.ack, 1);
  assert.deepEqual(b.unacked().map((e) => e.seq), [2, 3]);
  assert.equal(b.add({ type: "text", delta: "d" }).seq, 4);
});

test("a full spool waits for room until acks free it", async () => {
  const s = new Spool(dir(), 200);
  assert.equal(s.full, false);
  await s.room();
  s.add({ type: "text", delta: "x".repeat(100) });
  s.add({ type: "text", delta: "x".repeat(100) });
  assert.equal(s.full, true);
  let freed = false;
  const room = s.room().then(() => (freed = true));
  await Promise.resolve();
  assert.equal(freed, false);
  s.ackUpTo(1);
  await room;
  assert.equal(freed, true);
  assert.equal(s.full, false);
});

test("a fully acked spool empties its file", () => {
  const d = dir();
  const s = new Spool(d);
  s.add({ type: "text", delta: "x" });
  s.ackUpTo(1);
  assert.equal(readFileSync(join(d, "spool.jsonl"), "utf8"), "");
  assert.equal(readFileSync(join(d, "ack"), "utf8"), "1");
  writeFileSync(join(d, "ack"), "1");
  assert.equal(new Spool(d).add({ type: "text", delta: "y" }).seq, 2);
});
