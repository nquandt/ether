import assert from "node:assert/strict";
import { test } from "node:test";

import { withAnswer, withCwd } from "../src/session.ts";

const header = JSON.stringify({ type: "session", version: 3, id: "s1", timestamp: "2026-12-01T00:00:00Z", cwd: "/old" });
const asks = JSON.stringify({
  type: "message",
  id: "a1",
  parentId: "u1",
  message: {
    role: "assistant",
    content: [{ type: "toolCall", id: "call_1", name: "ask_person", arguments: { question: "Keep?" } }],
  },
});
const user = JSON.stringify({ type: "message", id: "u1", parentId: null, message: { role: "user", content: "Tidy" } });

test("withCwd moves the session header and keeps the rest", () => {
  const s = `${header}\n${user}\n`;
  const out = withCwd(s, "/work");
  const [h, ...rest] = out.split("\n");
  assert.equal(JSON.parse(h).cwd, "/work");
  assert.equal(rest.join("\n"), `${user}\n`);
  assert.equal(withCwd("not json\n", "/w"), "not json\n");
});

test("withAnswer adds the result of the open ask_person", () => {
  const s = `${header}\n${user}\n${asks}\n`;
  const out = withAnswer(s, "Keep as redirect", Date.UTC(2026, 11, 2));
  assert.ok(out);
  const last = JSON.parse(out.trim().split("\n").pop()!);
  assert.equal(last.parentId, "a1");
  assert.equal(last.message.role, "toolResult");
  assert.equal(last.message.toolCallId, "call_1");
  assert.equal(last.message.toolName, "ask_person");
  assert.deepEqual(last.message.content, [{ type: "text", text: "Keep as redirect" }]);
  assert.equal(last.timestamp, "2026-12-02T00:00:00.000Z");
});

test("withAnswer is null when the session does not wait on a question", () => {
  assert.equal(withAnswer(`${header}\n${user}\n`, "x"), null);
  assert.equal(withAnswer("", "x"), null);
});

test("withAnswer ends a wait for helpers, also after the results of other calls", () => {
  const calls = JSON.stringify({
    type: "message",
    id: "a2",
    parentId: "u1",
    message: {
      role: "assistant",
      content: [
        { type: "toolCall", id: "call_1", name: "read", arguments: {} },
        { type: "toolCall", id: "call_2", name: "ether_helper_wait", arguments: {} },
      ],
    },
  });
  const read = JSON.stringify({
    type: "message",
    id: "r1",
    parentId: "a2",
    message: { role: "toolResult", toolCallId: "call_1", content: [] },
  });
  const out = withAnswer(`${header}\n${user}\n${calls}\n${read}\n`, "The report");
  assert.ok(out);
  const last = JSON.parse(out.trim().split("\n").pop()!);
  assert.equal(last.parentId, "r1");
  assert.equal(last.message.toolCallId, "call_2");
  assert.equal(last.message.toolName, "ether_helper_wait");
  // The wait has its result: there is nothing more to answer.
  assert.equal(withAnswer(out, "again"), null);
});
