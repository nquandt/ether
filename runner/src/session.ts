// Edits of a saved Pi session (JSONL, format version 3). They moved here
// from the node: the node keeps the session as opaque bytes, and stage
// carries the session, a pending answer and the restore note.

import { randomBytes } from "node:crypto";

/** The session format versions this adapter reads. Pi migrates older ones on load. */
export const SESSION_FORMATS = [1, 2, 3];
/** The format that Pi 1.5 writes. */
export const SESSION_FORMAT = 3;

/**
 * The session that fits the files of a checkpoint. `before` is the session
 * from when the runner began to look at the files, `after` the one from when
 * it was done, `ended` the tool calls that had ended at the first point. A
 * tool that ended in between may have files that the checkpoint lacks, so
 * the session is cut before its result: a resumed agent must not remember a
 * file that is not there.
 */
export function fitting(before: string | null, after: string | null, ended: ReadonlySet<string>): string | null {
  if (before === null || after === null) return before;
  // Pi only appends. Another file, or one written anew: the first is safe.
  if (after === before || !after.startsWith(before)) return before;
  // `before` may end in a line that Pi was still writing.
  let at = before.lastIndexOf("\n") + 1;
  while (at < after.length) {
    const nl = after.indexOf("\n", at);
    if (nl < 0) break; // a line that Pi is still writing
    const line = after.slice(at, nl);
    try {
      const m = (JSON.parse(line) as { message?: { role?: string; toolCallId?: string } }).message;
      if (at >= before.length && m?.role === "toolResult" && !ended.has(String(m.toolCallId))) break;
    } catch {
      if (line.trim()) break;
    }
    at = nl + 1;
  }
  return after.slice(0, at);
}

/** A saved session with its header moved to `cwd`. */
export function withCwd(session: string, cwd: string): string {
  const nl = session.indexOf("\n");
  const first = nl < 0 ? session : session.slice(0, nl);
  const rest = nl < 0 ? "" : session.slice(nl + 1);
  try {
    const h = JSON.parse(first) as Record<string, unknown>;
    if (h && h.type === "session") {
      h.cwd = cwd;
      return `${JSON.stringify(h)}\n${rest}`;
    }
  } catch {
    // not a session header
  }
  return session;
}

function iso(ms: number): string {
  return new Date(ms).toISOString();
}

/** The tools whose call waits in the saved session (`WAITING` in harness.rs). */
const WAITING = ["ask_person", "ether_subagent_wait", "ether_helper_wait"];

/**
 * A session that waits on a call of one of `WAITING`, with `answer` added as
 * the result of that call. The call is in the last model message; after it
 * can be the results of its other calls. Null when the session does not end
 * so.
 */
export function withAnswer(session: string, answer: string, now = Date.now()): string | null {
  const lines = session.split("\n").filter((l) => l.trim() !== "");
  type Entry = {
    type?: string;
    id?: unknown;
    message?: { role?: string; content?: unknown; toolCallId?: unknown };
  };
  let lastId: unknown;
  let content: unknown;
  const done = new Set<unknown>();
  for (let i = lines.length - 1; i >= 0 && content === undefined; i--) {
    let entry: Entry;
    try {
      entry = JSON.parse(lines[i]);
    } catch {
      return null;
    }
    lastId ??= entry.id;
    if (entry.type !== "message") return null;
    if (entry.message?.role === "toolResult") done.add(entry.message.toolCallId);
    else if (entry.message?.role === "assistant") content = entry.message.content ?? null;
    else return null;
  }
  const calls = Array.isArray(content) ? content : [];
  const call = calls.find(
    (c: { type?: string; name?: string; id?: unknown }) =>
      c?.type === "toolCall" && WAITING.includes(c.name ?? "") && !done.has(c.id),
  ) as { id?: unknown; name: string } | undefined;
  if (!call) return null;
  const result = {
    type: "message",
    id: randomBytes(4).toString("hex"),
    parentId: lastId,
    timestamp: iso(now),
    message: {
      role: "toolResult",
      toolCallId: call.id,
      toolName: call.name,
      content: [{ type: "text", text: answer }],
      isError: false,
      timestamp: now,
    },
  };
  return `${session.replace(/\n+$/, "")}\n${JSON.stringify(result)}\n`;
}
