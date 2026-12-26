// The Ether extension of a local session (`ether chat`). Pi loads it itself,
// with its own TUI. It talks to the `ether chat` process that started Pi, on
// loopback: ETHER_CHAT_URL has the address and a token for this start.
//
// - It gives Pi the person's model, through Ether.
// - It tells what is said and done, for the thread in Ether.
// - It asks the person before a command, and before a change outside the
//   start folder. ETHER_CHAT_AUTO=1 (`ether chat --auto`) turns that off.

import { existsSync, realpathSync } from "node:fs";
import { homedir } from "node:os";
import { basename, dirname, isAbsolute, join, relative, resolve, sep } from "node:path";

const base = process.env.ETHER_CHAT_URL ?? "";
const auto = process.env.ETHER_CHAT_AUTO === "1";
/** The provider as a sandbox has it in its models.json. */
const provider = JSON.parse(process.env.ETHER_CHAT_MODEL ?? '{"models":[]}');

const YES = "Yes";
const ALWAYS = "Yes, and do not ask again in this session";
const NO = "No";

/** Tools that change nothing on this computer, and the Ether tools, which Ether checks. */
const READS = new Set(["read", "grep", "find", "ls"]);

const textOf = (c) =>
  typeof c === "string" ? c : (c ?? []).filter((x) => x.type === "text").map((x) => x.text).join("");

/** The real place of a path, also when its last parts do not exist yet: a link can lead out of the folder. */
function real(p: string): string {
  let at = p;
  const rest: string[] = [];
  while (!existsSync(at) && dirname(at) !== at) {
    rest.unshift(basename(at));
    at = dirname(at);
  }
  return join(realpathSync(at), ...rest);
}

export function outside(cwd: string, path: string): boolean {
  let p = path.startsWith("@") ? path.slice(1) : path;
  if (p === "~" || p.startsWith("~/") || p.startsWith("~\\")) p = join(homedir(), p.slice(1));
  const r = relative(real(cwd), real(resolve(cwd, p)));
  return r === ".." || r.startsWith(".." + sep) || isAbsolute(r);
}

export default function (pi) {
  pi.registerProvider("ether", {
    ...provider,
    // Pi fills these in for a model in its models.json, but not here.
    models: provider.models.map((m) => ({ reasoning: false, input: ["text"], ...m })),
  });

  let ctx = null;
  /** Kinds of questions that the person answered for the whole session. */
  let always = new Set<string>();
  const send = async (e) => {
    try {
      const r = await fetch(`${base}/event`, {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify(e),
      });
      const out = await r.json();
      ctx?.ui.setStatus("ether", out.status);
    } catch {
      ctx?.ui.setStatus("ether", "Ether: this session is not saved now");
    }
  };

  pi.on("session_start", (_e, c) => {
    ctx = c;
    always = new Set();
    return send({ type: "session", id: c.sessionManager.getSessionId(), cwd: c.cwd });
  });
  pi.on("agent_start", () => send({ type: "working", on: true }));
  pi.on("agent_settled", () => send({ type: "working", on: false }));
  pi.on("message_end", (e) => {
    const m = e.message;
    if (m.role !== "user" && m.role !== "assistant") return;
    const error = m.stopReason === "error" ? (m.errorMessage ?? "the model call failed") : undefined;
    return send({ type: "message", role: m.role, text: textOf(m.content), error });
  });
  const args = new Map();
  pi.on("tool_execution_start", (e) => void args.set(e.toolCallId, e.args));
  pi.on("tool_execution_end", (e) => {
    const a = args.get(e.toolCallId);
    args.delete(e.toolCallId);
    return send({ type: "tool", name: e.toolName, args: a, failed: !!e.isError, output: textOf(e.result?.content) });
  });

  pi.on("tool_call", async (e, c) => {
    if (auto || READS.has(e.toolName) || e.toolName.startsWith("ether_")) return;
    let kind = e.toolName;
    let title = `The agent wants to use ${e.toolName}:\n${JSON.stringify(e.input).slice(0, 600)}`;
    if (e.toolName === "edit" || e.toolName === "write") {
      const path = String(e.input.path ?? "");
      if (path && !outside(c.cwd, path)) return;
      kind = "outside";
      title = `The agent wants to change a file outside the start folder:\n${path}`;
    } else if (e.toolName === "bash") {
      title = `The agent wants to run a command:\n${e.input.command}`;
    }
    if (always.has(kind)) return;
    const answer = await c.ui.select(title, [YES, ALWAYS, NO]);
    if (answer === ALWAYS) always.add(kind);
    if (answer !== YES && answer !== ALWAYS) {
      return { block: true, reason: "The person refused this. Ask them what to do instead." };
    }
  });
}
