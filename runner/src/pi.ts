// The Pi adapter: `pi --mode rpc -na` as the runner's own child. Pi's JSON
// lines stay inside the sandbox; the adapter turns them into the protocol's
// neutral events, and the runner's commands into Pi commands.

import { spawn } from "node:child_process";
import type { ChildProcessWithoutNullStreams } from "node:child_process";
import { mkdirSync, readdirSync, readFileSync, statSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

import type { DurableNoSeq, Json, Stage } from "./protocol.ts";
import { withAnswer, withCwd } from "./session.ts";

export const HARNESS = "pi";
/** The tools whose end may change files: a checkpoint goes first. */
const CHANGES_FILES = new Set(["write", "edit", "bash", "ether_subagent_take", "ether_helper_take"]);

/** A command with no output for this long is quiet: it can be one that never ends. */
export const QUIET_MS = 10 * 60_000;

/** The generic Ether tools extension, written into the agent folder. */
const EXTENSION = join(dirname(fileURLToPath(import.meta.url)), "..", "assets", "ether-tools.ts");

export interface PiEvent {
  frame: DurableNoSeq;
  /** Send a checkpoint right before this event. */
  ckpt: "message" | "tool" | null;
}

export interface PiOptions {
  /** The Pi command, for example ["pi"]. */
  argv: string[];
  agentDir: string;
  stage: Stage;
  /** The runner's loopback base. */
  forward: string;
  /** For tests: the time of {@link QUIET_MS}. */
  quietMs?: number;
  onEvent: (e: PiEvent) => void;
  /** Pi exited; `expected` when the runner stopped it. */
  onExit: (reason: string, expected: boolean) => void;
}

/** Pi's models.json: one provider, the runner's loopback forward. */
export function modelsJson(forward: string, api: string, model: string, entry?: { [k: string]: Json }): Json {
  return {
    providers: {
      ether: {
        name: "Ether gateway",
        // The segment after /gw stands where the run token was: the node
        // adds the token of the connection, so none is in the sandbox.
        baseUrl: `${forward}/gw/run`,
        api,
        apiKey: "ether-runner",
        models: [entry ?? { id: model, name: model, contextWindow: 200000, maxTokens: 16384 }],
      },
    },
  };
}

/** The newest .jsonl under a folder. */
export function newestJsonl(dir: string): string | null {
  let best: { t: number; p: string } | null = null;
  const stack = [dir];
  while (stack.length) {
    const d = stack.pop()!;
    let names: string[];
    try {
      names = readdirSync(d);
    } catch {
      continue;
    }
    for (const n of names) {
      const p = join(d, n);
      const st = statSync(p);
      if (st.isDirectory()) stack.push(p);
      else if (n.endsWith(".jsonl") && (!best || st.mtimeMs >= best.t)) best = { t: st.mtimeMs, p };
    }
  }
  return best?.p ?? null;
}

function textOf(content: unknown): string {
  if (!Array.isArray(content)) return typeof content === "string" ? content : "";
  return content
    .filter((c: { type?: string }) => c?.type === "text")
    .map((c: { text?: string }) => c.text ?? "")
    .join("\n");
}

export class Pi {
  private child: ChildProcessWithoutNullStreams | null = null;
  private buf = "";
  private stopping = false;
  private paused = false;
  private errors: string[] = [];
  private args = new Map<string, Json>();
  /** The commands that run: the time of silence of each (ms). */
  private quiet = new Map<string, { timer: NodeJS.Timeout; silent: number; told: boolean }>();
  /** The tool calls whose end Pi has told. */
  readonly ended = new Set<string>();
  /** The messages that the agent read in this turn, with the prompt. */
  private heard = 0;
  private readonly o: PiOptions;

  constructor(o: PiOptions) {
    this.o = o;
  }

  get running(): boolean {
    return this.child !== null;
  }

  /** Writes the agent folder and starts Pi. */
  start(): void {
    const { agentDir, stage } = this.o;
    const sessions = join(agentDir, "sessions");
    mkdirSync(sessions, { recursive: true });
    writeFileSync(join(agentDir, "models.json"), JSON.stringify(modelsJson(this.o.forward, stage.api, stage.model, stage.model_entry), null, 2));
    // The gateway holds a call while the model's service is over its rate
    // limit, longer than Pi's own limit of 5 minutes for an answer.
    writeFileSync(join(agentDir, "settings.json"), JSON.stringify({ httpIdleTimeoutMs: 0 }));
    writeFileSync(join(agentDir, "ether-tools.json"), JSON.stringify({ url: this.o.forward, tools: stage.tools }, null, 2));
    writeFileSync(join(agentDir, "ether-tools.ts"), readFileSync(EXTENSION, "utf8"));
    writeFileSync(join(agentDir, "ETHER.md"), stage.instructions);
    let resume = false;
    if (stage.session) {
      let s = withCwd(stage.session.data, stage.work);
      if (stage.answer !== null) s = withAnswer(s, stage.answer) ?? s;
      writeFileSync(join(sessions, "resume.jsonl"), s);
      resume = true;
    }
    const args = [
      "--mode", "rpc",
      "--provider", "ether",
      "--model", stage.model,
      "-na",
      "-e", join(agentDir, "ether-tools.ts"),
      "--append-system-prompt", join(agentDir, "ETHER.md"),
      "--session-dir", sessions,
    ];
    if (resume) args.push("--session", join(sessions, "resume.jsonl"));
    const [cmd, ...pre] = this.o.argv;
    const env = { ...process.env, PI_CODING_AGENT_DIR: agentDir };
    const child = spawn(cmd, [...pre, ...args], { cwd: stage.work, env, stdio: ["pipe", "pipe", "pipe"] });
    this.child = child;
    child.stdout.on("data", (b: Buffer) => this.onData(b));
    child.stderr.on("data", (b: Buffer) => {
      for (const l of b.toString("utf8").split("\n")) {
        if (!l.trim()) continue;
        process.stderr.write(`[pi] ${l}\n`);
        this.errors.push(l);
        if (this.errors.length > 5) this.errors.shift();
      }
    });
    child.on("error", (e) => this.errors.push(e.message));
    // A write to a Pi that has exited fails with EPIPE: its exit is reported
    // by "close" below, and the write error must not end the runner.
    child.stdin.on("error", () => {});
    child.on("close", () => {
      this.child = null;
      for (const id of [...this.quiet.keys()]) this.unwatch(id);
      const reason = this.errors.length ? `the harness stopped: ${this.errors.join(" / ")}` : "the harness stopped";
      this.o.onExit(reason, this.stopping);
    });
  }

  /** The saved session, to checkpoint. */
  session(): string | null {
    const p = newestJsonl(join(this.o.agentDir, "sessions"));
    return p ? readFileSync(p, "utf8") : null;
  }

  send(v: Json): void {
    this.child?.stdin.write(JSON.stringify(v) + "\n");
  }

  prompt(id: string, text: string): void {
    this.heard = 0;
    this.send({ id, type: "prompt", message: text });
  }

  steer(text: string): void {
    this.send({ type: "steer", message: text });
  }

  abort(): void {
    this.send({ type: "abort" });
  }

  /** Stops reading Pi's output: the pipe fills and holds Pi back. */
  pause(): void {
    if (this.paused) return;
    this.paused = true;
    this.child?.stdout.pause();
  }

  resume(): void {
    if (!this.paused) return;
    this.paused = false;
    this.child?.stdout.resume();
  }

  /** Ends Pi: closes its input, then kills it if it does not exit. */
  stop(): Promise<void> {
    const c = this.child;
    if (!c) return Promise.resolve();
    this.stopping = true;
    return new Promise((resolve) => {
      c.once("close", () => resolve());
      c.stdin.end();
      const t = setTimeout(() => c.kill("SIGKILL"), 5000);
      t.unref();
    });
  }

  /** Tells when the command of the call `id` gives no output for a long time. */
  private watch(id: string): void {
    const limit = this.o.quietMs ?? QUIET_MS;
    // The clock of a timer can be slow in a small VM: on Windows it lost a
    // fifth of the time. So the time of day counts, in steps: when the
    // computer slept, only a part of that time counts.
    const step = Math.min(15_000, limit / 5);
    let last = Date.now();
    const timer = setInterval(() => {
      const now = Date.now();
      q.silent += Math.min(Math.max(now - last, 0), 2 * step);
      last = now;
      if (q.told || q.silent < limit) return;
      q.told = true;
      this.o.onEvent({ frame: { type: "tool_quiet", id, quiet_ms: limit }, ckpt: null });
    }, step);
    timer.unref();
    const q = { timer, silent: 0, told: false };
    this.quiet.set(id, q);
  }

  /** The command gave output. */
  private heardFrom(id: string): void {
    const q = this.quiet.get(id);
    if (!q) return;
    q.silent = 0;
    if (!q.told) return;
    q.told = false;
    this.o.onEvent({ frame: { type: "tool_quiet", id, quiet_ms: null }, ckpt: null });
  }

  private unwatch(id: string): void {
    clearInterval(this.quiet.get(id)?.timer);
    this.quiet.delete(id);
  }

  private onData(b: Buffer): void {
    this.buf += b.toString("utf8");
    let nl: number;
    while ((nl = this.buf.indexOf("\n")) >= 0) {
      const line = this.buf.slice(0, nl).replace(/\r$/, "");
      this.buf = this.buf.slice(nl + 1);
      if (!line.trim()) continue;
      let v: Record<string, unknown>;
      try {
        v = JSON.parse(line);
      } catch {
        continue;
      }
      this.onLine(v);
    }
  }

  /** One of Pi's records, as a neutral event. */
  private onLine(v: Record<string, unknown>): void {
    const emit = (frame: DurableNoSeq, ckpt: PiEvent["ckpt"] = null) => this.o.onEvent({ frame, ckpt });
    switch (v.type) {
      case "response":
        if (v.success === false) emit({ type: "error", reason: `Pi refused ${String(v.command)}: ${JSON.stringify(v.error)}` });
        return;
      case "message_update": {
        const e = v.assistantMessageEvent as { type?: string; delta?: string } | undefined;
        if (e?.type === "text_delta") emit({ type: "text", delta: e.delta ?? "" });
        return;
      }
      case "message_end": {
        const m = v.message as {
          role?: string;
          content?: unknown;
          usage?: { totalTokens?: number; cost?: { total?: number } };
          stopReason?: string;
          errorMessage?: string;
        };
        if (m?.role === "user") this.heard++;
        if (m?.role !== "assistant") return;
        emit(
          {
            type: "message",
            text: textOf(m.content),
            tokens: m.usage?.totalTokens ?? 0,
            cost: m.usage?.cost?.total ?? 0,
            stop_reason: m.stopReason ?? "stop",
            error: m.stopReason === "error" ? (m.errorMessage ?? "the model call failed") : null,
          },
          "message",
        );
        return;
      }
      case "tool_execution_start": {
        const id = String(v.toolCallId ?? "");
        const args = (v.args ?? null) as Json;
        this.args.set(id, args);
        emit({ type: "tool_start", id, name: String(v.toolName ?? "tool"), args });
        // The other tools end by themselves, or wait for a person or a subagent.
        if (v.toolName === "bash") this.watch(id);
        return;
      }
      case "tool_execution_update":
        this.heardFrom(String(v.toolCallId ?? ""));
        return;
      case "tool_execution_end": {
        const id = String(v.toolCallId ?? "");
        const name = String(v.toolName ?? "tool");
        const args = (v.args ?? this.args.get(id) ?? null) as Json;
        this.args.delete(id);
        this.ended.add(id);
        this.unwatch(id);
        const result = v.result as { content?: unknown } | undefined;
        emit(
          { type: "tool_end", id, name, args, result: textOf(result?.content), is_error: v.isError === true },
          CHANGES_FILES.has(name) ? "tool" : null,
        );
        return;
      }
      case "extension_ui_request":
        // Ether's tools have no UI dialogs; any other dialog is cancelled.
        if (["select", "input", "confirm", "editor"].includes(String(v.method))) {
          this.send({ type: "extension_ui_response", id: String(v.id), cancelled: true });
        }
        return;
      case "agent_settled":
        // Pi keeps a steer that comes after its last answer, and no turn reads it.
        emit({ type: "settled", aborted: v.aborted === true, steers: Math.max(0, this.heard - 1) });
        return;
      default:
        return;
    }
  }
}
