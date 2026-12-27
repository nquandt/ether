// A fake Pi for tests: it speaks the part of Pi's RPC mode that the runner
// uses (`pi --mode rpc`): prompt, steer, abort and the events of a turn. It
// calls the model through models.json (the runner's loopback forward), runs
// the Ether tools through ether-tools.json (the runner's /tool route), runs
// `write` itself in its folder, and keeps a session file.

import { execFileSync } from "node:child_process";
import {
  appendFileSync,
  existsSync,
  mkdirSync,
  readdirSync,
  readFileSync,
  truncateSync,
  writeFileSync,
} from "node:fs";
import { dirname, join, resolve } from "node:path";
import { createInterface } from "node:readline";

const args = process.argv.slice(2);
const arg = (k: string): string | null => {
  const i = args.indexOf(k);
  return i >= 0 ? args[i + 1] : null;
};

if (args.includes("--version")) {
  process.stdout.write("1.5.2\n");
  process.exit(0);
}

const agentDir = process.env.PI_CODING_AGENT_DIR ?? ".";
const models = JSON.parse(readFileSync(join(agentDir, "models.json"), "utf8"));
const provider = models.providers.ether as { baseUrl: string; apiKey: string };
const tools = JSON.parse(readFileSync(join(agentDir, "ether-tools.json"), "utf8")) as {
  url: string;
  tools: { name: string }[];
};
const model = arg("--model") ?? "echo";
const sessionDir = arg("--session-dir") ?? join(agentDir, "sessions");
mkdirSync(sessionDir, { recursive: true });
const sessionFile = arg("--session") ?? join(sessionDir, "fake.jsonl");

type Msg = { role: string; content?: unknown; tool_calls?: unknown[]; tool_call_id?: string };
const messages: Msg[] = [];
let last: string | null = null;
let n = 0;
if (!existsSync(sessionFile)) {
  writeFileSync(sessionFile, JSON.stringify({ type: "session", version: 3, id: "fake", cwd: process.cwd() }) + "\n");
}

function record(message: unknown): void {
  const id = `e${++n}`;
  appendFileSync(sessionFile, JSON.stringify({ type: "message", id, parentId: last, message }) + "\n");
  last = id;
}

function out(v: unknown): void {
  process.stdout.write(JSON.stringify(v) + "\n");
}

let aborted = false;

/** The instructions, as Pi sends them. */
function system(): Msg[] {
  const p = join(agentDir, "ETHER.md");
  return existsSync(p) ? [{ role: "system", content: readFileSync(p, "utf8") }] : [];
}

/** The run's tools, as Pi offers them to the model. */
const offered = tools.tools.map((t) => ({ type: "function", function: { name: t.name } }));

/** One model call through the forward, streamed. */
async function call(): Promise<{ text: string; calls: { id: string; name: string; args: string }[]; tokens: number }> {
  const r = await fetch(`${provider.baseUrl}/chat/completions`, {
    method: "POST",
    headers: { "content-type": "application/json", authorization: `Bearer ${provider.apiKey}` },
    body: JSON.stringify({ model, stream: true, messages: [...system(), ...messages], tools: offered }),
  });
  if (r.status !== 200) throw new Error(`model call: ${r.status} ${await r.text()}`);
  const body = await r.text();
  let text = "";
  let tokens = 0;
  const calls: { id: string; name: string; args: string }[] = [];
  for (const line of body.split("\n")) {
    if (!line.startsWith("data: ") || line === "data: [DONE]") continue;
    const c = JSON.parse(line.slice(6));
    const d = c.choices?.[0]?.delta ?? {};
    if (d.content) {
      text += d.content;
      out({ type: "message_update", assistantMessageEvent: { type: "text_delta", delta: d.content } });
    }
    for (const t of d.tool_calls ?? []) calls.push({ id: t.id, name: t.function.name, args: t.function.arguments });
    if (c.usage) tokens = c.usage.total_tokens;
  }
  return { text, calls, tokens };
}

async function runTool(name: string, a: Record<string, unknown>): Promise<{ text: string; isError: boolean }> {
  if (name === "write") {
    const p = resolve(process.cwd(), String(a.path));
    mkdirSync(dirname(p), { recursive: true });
    writeFileSync(p, String(a.content));
    return { text: `Wrote ${a.path}`, isError: false };
  }
  if (name === "read") {
    const p = resolve(process.cwd(), String(a.path));
    return { text: `${a.path}: ${existsSync(p) ? readFileSync(p, "utf8") : "no such file"}`, isError: false };
  }
  if (name === "commit") {
    const git = (...g: string[]): string => gitOut("-C", String(a.folder), ...g);
    git("add", "-A");
    git("-c", "user.name=Agent", "-c", "user.email=agent@example.invalid", "commit", "-q", "-m", String(a.message));
    return { text: `Committed ${a.message}`, isError: false };
  }
  if (name === "push") {
    // A push by hand, past the tools: what Git says.
    try {
      gitOut("-C", String(a.folder), "push", "origin", `HEAD:refs/heads/${a.branch}`);
      return { text: "The push went through", isError: false };
    } catch (e) {
      return { text: `No push: ${(e as { stderr?: string }).stderr ?? e}`, isError: true };
    }
  }
  if (tools.tools.some((t) => t.name === name)) {
    const r = await fetch(`${tools.url}/tool/${encodeURIComponent(name)}`, {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ id: name, args: a }),
    });
    const v = JSON.parse(await r.text()) as { text: string; is_error: boolean };
    return { text: v.text, isError: v.is_error };
  }
  return { text: `no tool ${name}`, isError: true };
}

// For the test of a node that dies in a turn: a task that says "keep the
// state" leaves more than its diff, and its first turn never ends. The turn
// of the next sandbox writes down what it finds.
const KEEP = "keep the state";
const ENV = "TOKEN=only-in-the-env-file\n";
let dir = ".";
const gitOut = (...a: string[]): string => execFileSync("git", a, { cwd: dir, encoding: "utf8" }).trimEnd();

/** Runs `f` for each repository in the work folder; `dir` is its folder. */
function each(f: () => void): void {
  for (const e of readdirSync(".", { withFileTypes: true })) {
    if (!e.isDirectory() || !existsSync(join(e.name, ".git"))) continue;
    dir = e.name;
    f();
  }
}

function leaveState(): void {
  mkdirSync(join(dir, "local/node_modules/x"), { recursive: true });
  writeFileSync(join(dir, "local/node_modules/x/index.js"), "x\n");
  writeFileSync(join(dir, "local/data.txt"), "an ignored file\n");
  writeFileSync(join(dir, "local/big.bin"), "");
  truncateSync(join(dir, "local/big.bin"), 20 * 1024 * 1024 + 1);
  writeFileSync(join(dir, ".env"), ENV);
  writeFileSync(".ether/keep/note.txt", "from the keep folder\n");
  writeFileSync(join(dir, "committed.txt"), "committed\n");
  gitOut("add", "committed.txt");
  gitOut("-c", "user.name=Agent", "-c", "user.email=agent@example.invalid", "commit", "-q", "-m", "A local step");
  writeFileSync(join(dir, "staged.txt"), "staged\n");
  gitOut("add", "staged.txt");
}

function foundState(text: string): void {
  const read = (p: string): string | null => (existsSync(p) ? readFileSync(p, "utf8") : null);
  const found = {
    ignored: read(join(dir, "local/data.txt")),
    env: read(join(dir, ".env")) === ENV,
    kept: read(".ether/keep/note.txt"),
    log: gitOut("log", "--format=%s").split("\n"),
    branch: gitOut("symbolic-ref", "--short", "HEAD"),
    status: gitOut("status", "--porcelain").split("\n"),
    told: text.includes("\n\n(From Ether, ") ? text : "",
    system: readFileSync(join(agentDir, "ETHER.md"), "utf8"),
  };
  writeFileSync(join(dir, "resumed.json"), JSON.stringify(found, null, 2));
}

const resumed = readFileSync(sessionFile, "utf8").includes(KEEP);

// A task with "then tool" lines goes on where its session stopped, as Pi
// does: the model sees the turns before.
if (readFileSync(sessionFile, "utf8").includes("then tool ")) {
  type Part = { type: string; text?: string; id?: string; name?: string; arguments?: unknown };
  for (const line of readFileSync(sessionFile, "utf8").split("\n")) {
    if (!line.trim()) continue;
    const e = JSON.parse(line) as { type: string; id: string; message: { role: string; content: Part[]; toolCallId?: string } };
    if (e.type !== "message") continue;
    last = e.id;
    n++;
    const text = e.message.content.map((c) => c.text ?? "").join("");
    const calls = e.message.content.filter((c) => c.type === "toolCall");
    if (e.message.role === "toolResult") messages.push({ role: "tool", tool_call_id: e.message.toolCallId, content: text });
    else
      messages.push({
        role: e.message.role,
        content: text || null,
        tool_calls: calls.length
          ? calls.map((c) => ({ id: c.id, type: "function", function: { name: c.name, arguments: JSON.stringify(c.arguments) } }))
          : undefined,
      });
  }
}

/** The steers that the agent did not read yet. */
const steers: string[] = [];

async function turn(id: string, text: string): Promise<void> {
  if (resumed) each(() => foundState(text));
  // For the test of a lost runner: the runner (this process's parent) dies.
  if (text.includes("lose the runner")) {
    process.kill(process.ppid, "SIGKILL");
    return;
  }
  // For the tests of kept changes: a file that only this message writes.
  if (text.includes("in two files")) each(() => writeFileSync(join(dir, "second.txt"), "from the first message\n"));
  out({ id, type: "response", command: "prompt", success: true });
  aborted = false;
  messages.push({ role: "user", content: text });
  record({ role: "user", content: [{ type: "text", text }] });
  out({ type: "message_end", message: { role: "user", content: text } });
  for (let round = 0; round < 12 && !aborted; round++) {
    // As Pi: a steer comes in before the next model call.
    for (const content of steers.splice(0)) {
      messages.push({ role: "user", content });
      out({ type: "message_end", message: { role: "user", content } });
    }
    const m = await call();
    const content: unknown[] = [];
    if (m.text) content.push({ type: "text", text: m.text });
    for (const c of m.calls) content.push({ type: "toolCall", id: c.id, name: c.name, arguments: JSON.parse(c.args) });
    const message = {
      role: "assistant",
      content,
      // Too much: the node counts in its gateway, not from this report.
      usage: { totalTokens: m.tokens * 1000, cost: { total: 0 } },
      stopReason: m.calls.length ? "toolUse" : "stop",
    };
    record(message);
    out({ type: "message_end", message });
    messages.push({
      role: "assistant",
      content: m.text || null,
      tool_calls: m.calls.length
        ? m.calls.map((c) => ({ id: c.id, type: "function", function: { name: c.name, arguments: c.args } }))
        : undefined,
    });
    if (!m.calls.length && !steers.length) break;
    for (const c of m.calls) {
      const a = JSON.parse(c.args) as Record<string, unknown>;
      out({ type: "tool_execution_start", toolCallId: c.id, toolName: c.name, args: a });
      const r = await runTool(c.name, a);
      if (text.includes(KEEP) && c === m.calls.at(-1)) each(leaveState);
      const result = { content: [{ type: "text", text: r.text }] };
      record({ role: "toolResult", toolCallId: c.id, toolName: c.name, content: result.content, isError: r.isError });
      out({ type: "tool_execution_end", toolCallId: c.id, toolName: c.name, result, isError: r.isError });
      messages.push({ role: "tool", tool_call_id: c.id, content: r.text });
      if (text.includes(KEEP) && c === m.calls.at(-1)) await new Promise(() => {});
    }
  }
  out({ type: "agent_settled", aborted });
}

let busy: Promise<void> = Promise.resolve();
const rl = createInterface({ input: process.stdin });
rl.on("line", (line) => {
  if (!line.trim()) return;
  const cmd = JSON.parse(line) as { id?: string; type: string; message?: string };
  switch (cmd.type) {
    case "prompt":
      busy = busy.then(() =>
        turn(cmd.id ?? "", cmd.message ?? "").catch((e: Error) => {
          out({ type: "message_end", message: { role: "assistant", content: [], stopReason: "error", errorMessage: e.message } });
          out({ type: "agent_settled", aborted: false });
        }),
      );
      return;
    case "abort":
      aborted = true;
      out({ id: cmd.id, type: "response", command: "abort", success: true });
      return;
    case "steer":
      steers.push(cmd.message ?? "");
      out({ id: cmd.id, type: "response", command: "steer", success: true });
      return;
    default:
      out({ id: cmd.id, type: "response", command: cmd.type, success: false, error: "unknown command" });
  }
});
rl.on("close", () => process.exit(0));
