// Edits of a saved Pi session (JSONL, format version 3). They moved here
// from the node: the node keeps the session as opaque bytes, and stage
// carries the session, a pending answer and the restore note.

import { randomBytes } from "node:crypto";

/** The session format versions this adapter reads. Pi migrates older ones on load. */
export const SESSION_FORMATS = [1, 2, 3];
/** The format that Pi 1.5 writes. */
export const SESSION_FORMAT = 3;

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
