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

/**
 * A session that waits on a question (its last entry is a model message
 * that calls `ask_person`), with `answer` added as the result of that call.
 * Null when the session does not end with a question.
 */
export function withAnswer(session: string, answer: string, now = Date.now()): string | null {
  const lines = session.split("\n").filter((l) => l.trim() !== "");
  const last = lines[lines.length - 1];
  if (!last) return null;
  let entry: { type?: string; id?: unknown; message?: { role?: string; content?: unknown } };
  try {
    entry = JSON.parse(last);
  } catch {
    return null;
  }
  if (entry.type !== "message" || entry.message?.role !== "assistant") return null;
  const content = Array.isArray(entry.message.content) ? entry.message.content : [];
  const call = content.find(
    (c: { type?: string; name?: string }) => c?.type === "toolCall" && c?.name === "ask_person",
  ) as { id?: unknown } | undefined;
  if (!call) return null;
  const result = {
    type: "message",
    id: randomBytes(4).toString("hex"),
    parentId: entry.id,
    timestamp: iso(now),
    message: {
      role: "toolResult",
      toolCallId: call.id,
      toolName: "ask_person",
      content: [{ type: "text", text: answer }],
      isError: false,
      timestamp: now,
    },
  };
  return `${session.replace(/\n+$/, "")}\n${JSON.stringify(result)}\n`;
}
