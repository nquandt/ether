// The setup of a run's sandbox after the clone and before the harness starts,
// as the thread shows it: what runs now, then how it ended and how long it
// took: the install of the project's tools (tools.ts), then the command that
// the project sets (command.ts), each on its own Setup with its own time
// limit, and with the same stop, output and handling of a failure. The tools
// of several repositories are installed one after the other on one Setup.

import { spawn } from "node:child_process";
import type { ChildProcess } from "node:child_process";

/** The time for the whole setup. */
export const DEFAULT_SETUP_MS = 10 * 60 * 1000;
/** The end of a command's output that is kept for the error. */
const KEEP = 256 * 1024;
const MAX_LINES = 12;
const MAX_LINE = 400;

export interface Step {
  state: "running" | "done" | "failed";
  title: string;
  detail: string | null;
}

export interface SetupOptions {
  /** The folder where the commands run; `at` changes it. */
  work: string;
  env: NodeJS.ProcessEnv;
  /** For all steps together. */
  limitMs: number;
  /** Aborted when the run stops: the command ends at once. */
  signal: AbortSignal;
  onStep: (s: Step) => void;
  now?: () => number;
}

export interface Out {
  code: number | null;
  out: string;
  err: string;
  /** Why the runner ended it, if it did. */
  ended: "limit" | "stop" | null;
}

function kill(p: ChildProcess): void {
  try {
    // The whole group: mise starts rustup, tar and scripts.
    if (process.platform !== "win32" && p.pid) process.kill(-p.pid, "SIGKILL");
    else p.kill("SIGKILL");
  } catch {
    // It has exited.
  }
}

export class Setup {
  work: string;
  /** What the titles name, with several repositories. */
  #of = "";
  readonly #o: SetupOptions;
  readonly #now: () => number;
  readonly #start: number;
  #step: number;

  constructor(o: SetupOptions) {
    this.work = o.work;
    this.#o = o;
    this.#now = o.now ?? (() => performance.now());
    this.#start = this.#step = this.#now();
  }

  /** The next steps are for this folder; the titles name it as `name`. */
  at(work: string, name: string | null): void {
    this.work = work;
    this.#of = name ? ` for ${name}` : "";
  }

  /** Whether the run stopped, or the time for the whole setup is over. */
  get over(): boolean {
    return this.#o.signal.aborted || this.#now() - this.#start >= this.#o.limitMs;
  }

  /** The clock of the next step starts here. */
  begin(): void {
    this.#step = this.#now();
  }

  running(title: string): void {
    this.#o.onStep({ state: "running", title: title + this.#of, detail: null });
  }

  done(title: string, detail: string | null): void {
    this.#o.onStep({ state: "done", title: this.#timed(title), detail });
  }

  /**
   * Shows the failure in the thread. Returns its text, for the agent. `said`
   * is what the output says, if not the useful lines of mise.
   */
  failed(title: string, r: Out, said?: string): string {
    const text = `${r.err}\n${r.out}`;
    const blocked = blockedHosts(text);
    const parts: string[] = [];
    if (r.ended === "limit") parts.push(`It did not finish within ${took(this.#o.limitMs)}, so it was stopped.`);
    if (r.ended === "stop") parts.push("The run was stopped.");
    if (blocked.length) parts.push(blockedText(blocked));
    const why = said ?? (r.ended === "stop" ? "" : excerpt(text));
    if (why) parts.push(why);
    const detail = parts.join("\n");
    this.#o.onStep({ state: "failed", title: this.#timed(title), detail: detail || null });
    return detail;
  }

  /** Runs a command in the work folder, for at most the time that is left. */
  exec(argv: string[]): Promise<Out> {
    const o = this.#o;
    const limitMs = Math.max(1, o.limitMs - (this.#now() - this.#start));
    return new Promise((resolve) => {
      let ended: Out["ended"] = null;
      let out = "";
      let err = "";
      if (o.signal.aborted) return resolve({ code: null, out, err, ended: "stop" });
      const [cmd, ...args] = argv;
      const p = spawn(cmd, args, {
        cwd: this.work,
        env: { ...o.env, NO_COLOR: "1" },
        stdio: ["ignore", "pipe", "pipe"],
        detached: process.platform !== "win32",
      });
      p.stdout.on("data", (b: Buffer) => (out = (out + b.toString("utf8")).slice(-KEEP)));
      p.stderr.on("data", (b: Buffer) => (err = (err + b.toString("utf8")).slice(-KEEP)));
      const end = (why: "limit" | "stop"): void => {
        ended ??= why;
        kill(p);
      };
      const stop = (): void => end("stop");
      const timer = setTimeout(() => end("limit"), limitMs);
      o.signal.addEventListener("abort", stop, { once: true });
      const done = (code: number | null, extra = ""): void => {
        clearTimeout(timer);
        o.signal.removeEventListener("abort", stop);
        resolve({ code, out, err: err + extra, ended });
      };
      p.on("error", (e) => done(null, e.message));
      p.on("close", (code) => done(code));
    });
  }

  #timed(title: string): string {
    return `${title}${this.#of} (${took(this.#now() - this.#step)})`;
  }
}

/** 850 ms, 19 s, 3 min 5 s. */
export function took(ms: number): string {
  if (ms < 1000) return `${Math.round(ms)} ms`;
  const s = Math.round(ms / 1000);
  return s < 60 ? `${s} s` : `${Math.floor(s / 60)} min ${s % 60} s`;
}

/**
 * The useful part of mise's output: the lines that say what failed, without
 * progress, retries and advice, and without repeats; else its last lines.
 */
export function excerpt(text: string): string {
  const lines = text
    .replace(/\u001b\[[0-9;?]*[A-Za-z]/g, "")
    .split(/[\r\n]+/)
    .map((l) => l.trimEnd())
    .filter((l) => l.trim() && !/^mise [░█]|^mise ERROR (Version:|Run with)|retrying in|mise-versions endpoint=/.test(l.trim()));
  const said = lines.filter((l) => /error|fail|denied|refused|forbidden|not found|no such|invalid|timed out|✗/i.test(l));
  const from = said.length ? said : lines;
  return [...new Set(from.map((l) => (l.length > MAX_LINE ? `${l.slice(0, MAX_LINE)}…` : l)))].slice(-MAX_LINES).join("\n");
}

/** The Git hosts of the egress layer. They have their own rule and are never a feed. */
const GIT_HOSTS = /^(github\.com|api\.github\.com|codeload\.github\.com|raw\.githubusercontent\.com|dev\.azure\.com|.*\.visualstudio\.com)$/;

/**
 * The hosts that the egress layer refused, from mise's output: a 403 on the
 * call, or a refused tunnel (mise names that host only on its retry lines,
 * and rustup's script only on the line after curl's error). Empty when
 * nothing says that a call was refused.
 */
export function blockedHosts(text: string): string[] {
  if (!/\b403\b|tunnel error/i.test(text)) return [];
  const curl = /curl: .*\b403\b/.test(text);
  const hosts = new Set<string>();
  for (const l of text.split(/[\r\n]+/)) {
    const refused =
      /\b403\b|tunnel error/i.test(l) ||
      /HTTP [A-Z]+ https:.* failed .*error sending request/.test(l) ||
      (curl && /downloader https:/.test(l));
    if (!refused) continue;
    for (const m of l.matchAll(/https?:\/\/([a-z0-9.-]+)/gi)) hosts.add(m[1].toLowerCase());
  }
  // mise asks GitHub when its own list of versions does not answer: then the
  // first host is the one to allow.
  const all = [...hosts];
  const feeds = all.filter((h) => !GIT_HOSTS.test(h));
  return feeds.length ? feeds : all;
}

/**
 * The output says that a connection failed on the way: a time-out, a reset
 * or no name. A refusal is an answer, not a fault: a second try gets the same.
 */
export function connectionFault(r: Out): boolean {
  const text = `${r.err}\n${r.out}`;
  if (r.code === 0 || r.ended || blockedHosts(text).length) return false;
  return /connect error|connection (timed out|reset|closed)|operation timed out|could not (connect|resolve)|failed to connect|failed to lookup address|dns error|network is unreachable|curl: \((6|7|28|35|52|56)\)/i.test(
    text,
  );
}

function blockedText(hosts: string[]): string {
  const next = hosts.every((h) => GIT_HOSTS.test(h))
    ? "This tool comes from there. Besides its own repository, a run may read only the public GitHub repositories that the deployment opens (ETHER_EGRESS_GITHUB)."
    : 'An owner can allow this public package host in Settings, Network access for this project or all projects, unless the deployment has locked that list.';
  return `Blocked: ${hosts.join(", ")}. ${next}`;
}
