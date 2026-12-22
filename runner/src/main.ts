#!/usr/bin/env node
// ether-runner: the program inside a run sandbox. It dials the node, takes
// the stage, runs the harness (Pi in RPC mode) as its child, and carries the
// run over one WebSocket: turns down, events and checkpoints up, Ether tool
// calls and model calls both ways. See docs/architecture.md, "The runner
// protocol".
//
// Start settings (environment):
//   ETHER_RUNNER_URL     the node's `/runner` address (ws://host:port/runner)
//   ETHER_RUNNER_TOKEN   the runner token, only where the sandbox's egress
//                        does not add it; removed from the environment at once
//   ETHER_RUNNER_RUN, ETHER_RUNNER_EPOCH   the run and its sandbox's epoch
//                        (a gateway that adopts the sandbox sends a newer one)
//   ETHER_RUNNER_STATE   a folder for the spool and Pi's agent folder
//   ETHER_RUNNER_PI      the Pi command as a JSON array (default ["pi"])
//   ETHER_RUNNER_MISE    the mise command as a JSON array (default: the one of
//                        the sandbox image, if it is there; [] turns the
//                        install of the project's tools off, see tools.ts)
//   ETHER_RUNNER_SETUP_MS  the time limit of the project's setup (ms)
//   ETHER_RUNNER_SPOOL_MAX, ETHER_RUNNER_BACKOFF_MS, ETHER_RUNNER_BREAK_MS,
//   ETHER_RUNNER_PING_MS  limits (bytes, ms)
//   ETHER_IMAGE_DIGEST   the sandbox image digest, for hello
//   ETHER_EGRESS_PROXY   the sandbox's egress proxy (`http://host:port`), set
//                        by the sandbox group: the connection goes through
//                        it (see relay.ts), and the proxy adds the token
//   ETHER_EGRESS_CA, ETHER_EGRESS_CA_FILE   the egress layer's CA: the tools
//                        the runner starts trust it and use the proxy (see
//                        egress.ts)
//
// Exit codes: 0 stopped by the node, 1 a failure, 2 refused, 3 superseded,
// 4 no connection to the node for too long (only with ETHER_RUNNER_BREAK_MS;
// by default the runner keeps trying while its sandbox lives).

import { spawn } from "node:child_process";
import { existsSync, mkdirSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { pathToFileURL } from "node:url";

import { Conn } from "./conn.ts";
import { Forward } from "./forward.ts";
import { Relay } from "./relay.ts";
import { HARNESS, newestJsonl, Pi } from "./pi.ts";
import type { PiEvent } from "./pi.ts";
import { isDownType, UP_TYPES } from "./protocol.ts";
import type { Down, Stage } from "./protocol.ts";
import { fitting, SESSION_FORMAT, SESSION_FORMATS } from "./session.ts";
import { DEFAULT_CAP, Spool } from "./spool.ts";
import { egressEnv, githubNote, installSystemCa } from "./egress.ts";
import { FileLink, StoreError } from "./filelink.ts";
import { StepFiles } from "./files.ts";
import { repoName } from "./manifest.ts";
import { DEFAULT_SETUP_MS, Setup } from "./setup.ts";
import { IMAGE_MISE, INSTALL_HINT, installTools, miseEnv } from "./tools.ts";
import { change, checkpoint, head, prepare, ship, withSession } from "./workspace.ts";
import type { Step } from "./setup.ts";
import type { Points } from "./workspace.ts";

const PKG = JSON.parse(readFileSync(new URL("../package.json", import.meta.url), "utf8")) as {
  version: string;
  ether: { piVersion: string };
};
export const RUNNER_VERSION = PKG.version;
export const PI_VERSION = PKG.ether.piVersion;

export interface Settings {
  url: string;
  token: string | null;
  run: string;
  epoch: number;
  state: string;
  pi: string[];
  /** The mise command; empty: no install of the project's tools. */
  mise: string[];
  setupMs: number;
  image: string | null;
  spoolMax: number;
  backoffMs: number;
  breakMs: number;
  pingMs: number;
  /** The egress proxy, if the sandbox has one. */
  egress: string | null;
}

/** The start settings from the environment. The token leaves the environment, so no child inherits it. */
export function settingsFromEnv(env: NodeJS.ProcessEnv = process.env): Settings {
  const need = (k: string): string => {
    const v = env[k];
    if (!v) throw new Error(`${k} is not set`);
    return v;
  };
  const num = (k: string, d: number): number => (env[k] ? Number(env[k]) : d);
  const token = env.ETHER_RUNNER_TOKEN ?? null;
  delete env.ETHER_RUNNER_TOKEN;
  return {
    url: need("ETHER_RUNNER_URL"),
    token,
    run: need("ETHER_RUNNER_RUN"),
    epoch: Number(need("ETHER_RUNNER_EPOCH")),
    // A relative folder is from the runner's working folder.
    state: resolve(env.ETHER_RUNNER_STATE ?? join(tmpdir(), "ether-runner")),
    pi: env.ETHER_RUNNER_PI ? (JSON.parse(env.ETHER_RUNNER_PI) as string[]) : ["pi"],
    mise: env.ETHER_RUNNER_MISE ? (JSON.parse(env.ETHER_RUNNER_MISE) as string[]) : existsSync(IMAGE_MISE) ? [IMAGE_MISE] : [],
    setupMs: num("ETHER_RUNNER_SETUP_MS", DEFAULT_SETUP_MS),
    image: env.ETHER_IMAGE_DIGEST ?? null,
    spoolMax: num("ETHER_RUNNER_SPOOL_MAX", DEFAULT_CAP),
    backoffMs: num("ETHER_RUNNER_BACKOFF_MS", 1000),
    breakMs: num("ETHER_RUNNER_BREAK_MS", 0),
    pingMs: num("ETHER_RUNNER_PING_MS", 15000),
    egress: env.ETHER_EGRESS_PROXY || null,
  };
}

/** The harness's version: `pi --version`, else the pinned one. */
function harnessVersion(argv: string[]): Promise<string> {
  return new Promise((resolve) => {
    const [cmd, ...pre] = argv;
    let out = "";
    const p = spawn(cmd, [...pre, "--version"], { stdio: ["ignore", "pipe", "ignore"] });
    p.stdout.on("data", (b: Buffer) => (out += b.toString("utf8")));
    p.on("error", () => resolve(PI_VERSION));
    p.on("close", (code) => {
      const v = out.trim().split(/\s+/).pop();
      resolve(code === 0 && v ? v : PI_VERSION);
    });
  });
}

function log(s: string): void {
  process.stderr.write(`ether-runner: ${s}\n`);
}

/** Runs until the node stops the runner; the exit code. */
export async function run(s: Settings): Promise<number> {
  mkdirSync(s.state, { recursive: true });
  // The egress layer: git, Pi and the agent's tools use the proxy and trust
  // its CA. No credential: the node adds it outside the sandbox.
  const egress = egressEnv(process.env, s.state);
  Object.assign(process.env, egress);
  if (egress.NODE_EXTRA_CA_CERTS && !installSystemCa(egress.NODE_EXTRA_CA_CERTS)) {
    log("the egress CA is not in the system store (not root): the tools take it from the environment");
  }
  const agentDir = join(s.state, "agent");
  const spool = new Spool(join(s.state, "spool"), s.spoolMax);
  const piVersion = await harnessVersion(s.pi);

  let stage: Stage | null = null;
  let pi: Pi | null = null;
  let points: Points = { base: null, start: null };
  /** What the next turn says first: this sandbox's setup and restore notes. */
  let news = "";
  /** The step files, if the node keeps them. */
  let files: StepFiles | null = null;
  /** Pieces of a step go up now. */
  let saving = false;
  let turn: string | null = null;
  const turns = new Set<string>();
  /** The runs that `next` named. */
  const nexts = new Set<string>();
  let parked = false;
  let ended = false;
  // A stop, a park or a cancel ends the project's setup at once; it does not
  // wait behind it in the queue.
  let stopSetup = new AbortController();
  let finish: (code: number) => void = () => {};
  const finished = new Promise<number>((r) => (finish = r));

  // Pi's events, park, ship and stop run one at a time, in order.
  let queue: Promise<void> = Promise.resolve();
  const serial = (f: () => void | Promise<void>): void => {
    queue = queue.then(f).catch((e: Error) => {
      log(e.message);
      conn.sendDurable({ type: "error", reason: e.message });
    });
  };

  const end = async (code: number): Promise<void> => {
    if (ended) return;
    ended = true;
    link.close();
    conn.close();
    forward.close();
    relay?.close();
    await pi?.stop();
    finish(code);
  };

  const sendCkpt = async (reason: "message" | "tool" | "park"): Promise<number | null> => {
    if (!stage) return null;
    const session = (): string | null => {
      const p = newestJsonl(join(agentDir, "sessions"));
      return p ? readFileSync(p, "utf8") : null;
    };
    const before = session();
    const done = new Set(pi?.ended);
    const c = await change(stage.work, join(s.state, "ckpt-index"), points);
    const body = checkpoint(HARNESS, SESSION_FORMAT, reason, null, points, c);
    if (files && link.on) {
      // The harness waits, and the connection stays free for the other
      // frames. The checkpoint goes up only when the store has its files.
      saving = true;
      pi?.pause();
      try {
        body.files = { manifest: await files.step(c) };
      } catch (e) {
        if (!(e instanceof StoreError)) throw e;
        // The checkpoint before this one stays, with its own files.
        log(`no checkpoint for this step: the store did not take its files (${e.message})`);
        return null;
      } finally {
        saving = false;
        if (!spool.full) pi?.resume();
      }
    }
    return conn.sendCkpt(JSON.stringify(withSession(body, fitting(before, session(), done))));
  };

  /**
   * Sets the project up in the sandbox: what the agent must know of it.
   * `always` is the same for each message of a thread and goes into the
   * system prompt. `now` is what this start found, and goes after the text of
   * the next turn: a system prompt that changes makes the harness edit the
   * start of the conversation, and newer Claude models then refuse their own
   * earlier thinking.
   */
  const setUp = async (work: string): Promise<{ always: string; now: string | null }> => {
    const hints = (...l: (string | null)[]): string => l.filter(Boolean).map((n) => `\n\n${n}`).join("");
    const github = githubNote(process.env);
    if (!s.mise.length) return { always: hints(github), now: null };
    const always = hints(github, INSTALL_HINT);
    let now: string | null;
    Object.assign(process.env, miseEnv(process.env, work));
    const onStep = (step: Step): void => void conn.sendDurable({ type: "setup", ...step });
    try {
      const setup = new Setup({ work, env: process.env, limitMs: s.setupMs, signal: stopSetup.signal, onStep });
      now = await installTools(setup, s.mise);
    } catch (e) {
      const why = (e as Error).message;
      onStep({ state: "failed", title: "Could not set up the project", detail: why });
      now = `The runner could not set up the project: ${why}`;
    }
    return { always, now };
  };

  const onPi = (from: Pi, e: PiEvent): void =>
    serial(async () => {
      // An event of a harness that `next` replaced.
      if (from !== pi) return;
      if (e.ckpt) await sendCkpt(e.ckpt);
      conn.sendDurable(e.frame);
      if (e.frame.type === "settled") turn = null;
      // A full spool holds the harness back until acks free room.
      if (spool.full && pi) {
        const p = pi;
        p.pause();
        void spool.room().then(() => p.resume());
      }
    });

  /** Gets the work folder ready for `d`. */
  const ready = async (d: Stage, kept: boolean): Promise<Stage> => {
    // A relative work folder is from the runner's working folder (a host
    // sandbox's own folder).
    const st: Stage = { ...d, work: resolve(d.work) };
    stage = st;
    forward.setTools(st.tools);
    const before = files;
    files = st.files && link.on ? new StepFiles({ work: st.work, state: s.state, link, files: st.files, repo: st.git && repoName(st.git.remote) }) : null;
    // A kept work folder has its files: nothing comes from the store.
    if (kept) await files?.adopt(before);
    else await files?.load();
    const diff = files && !kept ? await files.change(st.diff) : st.diff;
    const { note: merged, ...at } = await prepare(st.work, { ...st, diff }, forward.url, kept, points);
    points = at;
    const note = [merged, await files?.restore(points, kept)].filter(Boolean).join("\n\n");
    if (note) st.restore = st.restore ? `${st.restore}\n\n${note}` : note;
    return st;
  };

  /** Sets the project up and starts the harness, if a turn follows. */
  const start = async (st: Stage): Promise<void> => {
    if (st.ship_only) return;
    // In a kept sandbox the tools are there: a look, and no install.
    const setup = await setUp(st.work);
    st.instructions += setup.always;
    news = [st.restore, setup.now].filter(Boolean).join("\n\n");
    const p: Pi = new Pi({
      argv: s.pi,
      agentDir,
      stage: st,
      forward: forward.url,
      onEvent: (e) => onPi(p, e),
      onExit: (reason, expected) => {
        if (expected || ended) return;
        turn = null;
        serial(() => void conn.sendDurable({ type: "error", reason }));
      },
    });
    pi = p;
    p.start();
  };

  const onDown = (d: Down): void => {
    if (!isDownType(d.type)) {
      conn.sendLive({ type: "unknown", op: String((d as { type: unknown }).type) });
      return;
    }
    switch (d.type) {
      case "stage":
        serial(async () => {
          if (stage) return;
          await start(await ready(d, false));
        });
        return;
      case "next":
        if (nexts.has(d.run)) return;
        nexts.add(d.run);
        // What stopped the run before does not stop this one.
        stopSetup = new AbortController();
        serial(async () => {
          const old = pi;
          pi = null;
          turn = null;
          turns.clear();
          parked = false;
          let st: Stage;
          try {
            await old?.stop();
            // The session comes with the stage: the store has the newest one.
            rmSync(join(agentDir, "sessions"), { recursive: true, force: true });
            st = await ready(d.stage, true);
          } catch (e) {
            conn.sendDurable({ type: "ready", run: d.run, head: null, error: (e as Error).message });
            return;
          }
          // The work folder is right: from here it is like a new sandbox.
          conn.sendDurable({ type: "ready", run: d.run, head: await head(st.work), error: null });
          await start(st);
        });
        return;
      case "turn":
        serial(() => {
          if (turns.has(d.id)) return;
          if (!pi?.running) throw new Error("a turn before the stage, or after the harness stopped");
          turns.add(d.id);
          turn = d.id;
          pi.prompt(d.id, news ? `${d.text}\n\n(From Ether, about this sandbox)\n${news}` : d.text);
          news = "";
        });
        return;
      case "steer":
        serial(() => pi?.steer(d.text));
        return;
      case "cancel":
        stopSetup.abort();
        // A step with much to save must not hold a cancel back.
        if (saving) pi?.abort();
        serial(() => pi?.abort());
        return;
      case "park":
        stopSetup.abort();
        serial(async () => {
          if (parked) return;
          const seq = await sendCkpt("park");
          await pi?.stop();
          parked = true;
          turn = null;
          conn.sendDurable({ type: "parked", ckpt: seq });
        });
        return;
      case "ship":
        serial(async () => {
          const r = stage
            ? await ship(stage.work, d.message, stage.git, forward.url, points.start)
            : { head: null, pushed: false, error: "nothing staged" };
          conn.sendDurable({ type: "shipped", ...r });
        });
        return;
      case "stop":
        stopSetup.abort();
        link.close();
        serial(() => end(0));
        return;
      case "tool_result":
      case "model_head":
      case "model_body":
      case "model_end":
        forward.onDown(d);
        return;
      case "file_ref":
      case "file_data":
        link.onDown(d);
        return;
      case "unknown":
        log(`the node does not know \`${d.op}\``);
        return;
      default:
        return;
    }
  };

  // Through the egress proxy where the sandbox has one: the relay sets the
  // Host line that Node's WebSocket cannot.
  let relay: Relay | null = null;
  let url = s.url;
  if (s.egress && url.startsWith("ws://")) {
    const u = new URL(url);
    relay = new Relay(s.egress, u.host);
    await relay.listen();
    url = `ws://127.0.0.1:${relay.port}${u.pathname}${u.search}`;
  }

  const conn: Conn = new Conn({
    url,
    token: s.token,
    spool,
    hello: () => ({
      run: s.run,
      epoch: s.epoch,
      runner: { version: RUNNER_VERSION },
      harness: { name: HARNESS, version: piVersion, session_formats: SESSION_FORMATS },
      image: s.image,
      ops: [...UP_TYPES],
    }),
    state: () => ({
      staged: pi?.running ?? false,
      turn,
      pending_tools: forward.pendingTools(),
      parked,
    }),
    onDown,
    onLost: () => {
      forward.lost();
      link.lost();
    },
    onEnd: (code, reason) => {
      log(reason);
      void end(code);
    },
    backoffMs: s.backoffMs,
    breakMs: s.breakMs,
    pingMs: s.pingMs,
    log,
  });
  const link = new FileLink(conn);
  // An Ether tool call goes up after the harness's events before it.
  const forward = new Forward(conn, (f) => serial(() => void conn.sendDurable(f)));
  await forward.listen();
  conn.start();
  return finished;
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  let s: Settings;
  try {
    s = settingsFromEnv();
  } catch (e) {
    log((e as Error).message);
    process.exit(1);
  }
  run(s).then(
    (code) => process.exit(code),
    (e: Error) => {
      log(e.stack ?? e.message);
      process.exit(1);
    },
  );
}
