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
//   ETHER_DOCKER         the path of the Docker socket that the runner makes
//                        (see docker.ts); not set: no Docker in the sandbox
//
// Exit codes: 0 stopped by the node, 1 a failure, 2 refused, 3 superseded,
// 4 no connection to the node for too long (only with ETHER_RUNNER_BREAK_MS;
// by default the runner keeps trying while its sandbox lives).

import { spawn } from "node:child_process";
import { appendFileSync, existsSync, mkdirSync, readdirSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { pathToFileURL } from "node:url";

import { Conn } from "./conn.ts";
import { Forward } from "./forward.ts";
import { Relay } from "./relay.ts";
import { HARNESS, newestJsonl, Pi, QUIET_MS } from "./pi.ts";
import type { PiEvent } from "./pi.ts";
import { ABILITIES, isDownType, NODE_START, UP_TYPES } from "./protocol.ts";
import type { Checkpoint, Down, GitBlock, SetupWhat, ShippedRepo, Stage } from "./protocol.ts";
import { fitting, SESSION_FORMAT, SESSION_FORMATS } from "./session.ts";
import { DEFAULT_CAP, Spool } from "./spool.ts";
import { egressEnv, githubNote, installSystemCa } from "./egress.ts";
import { FileLink, LinkClosed, StoreError } from "./filelink.ts";
import { safePath, StepFiles } from "./files.ts";
import { repoName, shortName } from "./manifest.ts";
import { runCommand } from "./command.ts";
import { oomKills, stopReason } from "./oom.ts";
import { DEFAULT_SETUP_MS, Setup, took } from "./setup.ts";
import { IMAGE_MISE, INSTALL_HINT, installAll, miseEnv } from "./tools.ts";
import { take } from "./take.ts";
import { DOCKER_ENV, DOCKER_NOTE, DockerDoor } from "./docker.ts";
import { authority, Router } from "./router.ts";
import { change, checkpoint, head, leftBase, pool, prepare, ship, withSession } from "./workspace.ts";
import type { Step } from "./setup.ts";
import type { Change, Points } from "./workspace.ts";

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
  /** After how long with no output a command is quiet. */
  quietMs: number;
  image: string | null;
  spoolMax: number;
  backoffMs: number;
  breakMs: number;
  pingMs: number;
  /** The egress proxy, if the sandbox has one. */
  egress: string | null;
  /** Where the Docker socket goes; null: no Docker. */
  docker: string | null;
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
    quietMs: num("ETHER_RUNNER_QUIET_MS", QUIET_MS),
    image: env.ETHER_IMAGE_DIGEST ?? null,
    spoolMax: num("ETHER_RUNNER_SPOOL_MAX", DEFAULT_CAP),
    backoffMs: num("ETHER_RUNNER_BACKOFF_MS", 1000),
    breakMs: num("ETHER_RUNNER_BREAK_MS", 0),
    pingMs: num("ETHER_RUNNER_PING_MS", 15000),
    egress: env.ETHER_EGRESS_PROXY || null,
    docker: env.ETHER_DOCKER || null,
  };
}

/** A repository that is there. */
interface Live {
  /** Its folder below the work folder; "" is the work folder itself (the older form of `stage`, or no repository). */
  folder: string;
  dir: string;
  git: GitBlock | null;
  points: Points;
}

/** A repository that could not be cloned. */
interface Failed {
  folder: string;
  name: string;
  why: string;
}

/** Repositories that Git works on at the same time. */
const AT_ONCE = 4;

interface Wanted {
  folder: string;
  git: GitBlock | null;
  diff: Stage["diff"];
  change: boolean;
}

/** What `stage` names; the older form is one repository that is the work folder itself. */
function wanted(st: Stage): Wanted[] {
  if (!st.repos?.length) return [{ folder: "", git: st.git, diff: st.diff, change: st.files?.change ?? true }];
  for (const r of st.repos) {
    if (!safePath(r.folder) || r.folder.includes("/") || r.folder.toLowerCase() === ".ether") throw new Error(`not a folder name: ${r.folder}`);
  }
  return st.repos.map((r) => ({ folder: r.folder, git: r, diff: r.diff, change: r.change }));
}

/** What the agent hears of repositories that are not there. */
function failedNote(failed: Failed[]): string | null {
  if (!failed.length) return null;
  const l = failed.map((f) => `- ${f.name} (folder ${f.folder}): ${f.why}`);
  return `These repositories could not be cloned, and their folders are not there. The others are. Say so if it matters for the task.\n${l.join("\n")}`;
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

/** The runner's own lines, in its state folder: the node reads the last ones
 *  when the runner never connects, before it deletes the sandbox. */
const LOG_FILE = "runner.log";
/** The file stops there (bytes). */
const LOG_MAX = 256 * 1024;
let logFile: string | null = null;
let logged = 0;

function log(s: string): void {
  const line = `ether-runner: ${s}\n`;
  process.stderr.write(line);
  if (!logFile || logged > LOG_MAX) return;
  logged += Buffer.byteLength(line);
  try {
    appendFileSync(logFile, `${new Date().toISOString()} ${line}`);
  } catch {
    logFile = null; // a full disk stops no run
  }
}

/** Runs until the node stops the runner; the exit code. */
export async function run(s: Settings): Promise<number> {
  mkdirSync(s.state, { recursive: true });
  logFile = join(s.state, LOG_FILE);
  log(`version ${RUNNER_VERSION} started`);
  // The egress layer: git, Pi and the agent's tools use the proxy and trust
  // its CA. No credential: the node adds it outside the sandbox.
  const names = join(s.state, "names");
  let router: Router | undefined;
  let namesCa: string | null = null;
  if (s.docker) {
    try {
      namesCa = authority(names);
      router = new Router({ dir: names });
    } catch (e) {
      log(`no HTTPS names for containers: ${(e as Error).message}`);
    }
  }
  const egress = egressEnv(process.env, s.state, undefined, namesCa);
  Object.assign(process.env, egress, s.docker ? DOCKER_ENV : {});
  if (egress.NODE_EXTRA_CA_CERTS && !installSystemCa(egress.NODE_EXTRA_CA_CERTS)) {
    log("the egress CA is not in the system store (not root): the tools take it from the environment");
  }
  const agentDir = join(s.state, "agent");
  const spool = new Spool(join(s.state, "spool"), s.spoolMax);
  const piVersion = await harnessVersion(s.pi);

  let stage: Stage | null = null;
  let pi: Pi | null = null;
  /** The run's repositories that are there. */
  let repos: Live[] = [];
  /** The ones that could not be cloned. */
  let lost: Failed[] = [];
  /** What the next turn says first: this sandbox's setup and restore notes. */
  let news = "";
  /** The setup command had its turn in this sandbox. */
  let commandRan = false;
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
    door?.close();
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
    // A repository whose folder the agent removed keeps its last checkpoint.
    const there = repos.filter((r) => !r.folder || existsSync(join(r.dir, ".git")));
    const made = await pool(AT_ONCE, there, async (r, i) => {
      // The agent can have merged the base into its branch.
      if (r.git) r.points.base = (await leftBase(r.dir, r.git.base)) ?? r.points.base;
      return change(r.dir, join(s.state, `ckpt-index-${i}`), r.points);
    });
    // What a subagent changed itself. The folders take turns: they share one index file.
    const own = new Map<string, string>();
    for (const [i, { folder }] of there.entries()) {
      const o = await files?.own(folder, made[i]);
      if (o !== undefined) own.set(folder, o);
    }
    const body: Checkpoint = stage.repos?.length
      ? {
          ...checkpoint(HARNESS, SESSION_FORMAT, reason, null, { base: null, start: null }, { diff_base: "", diff_start: "", numstat: "" }),
          repos: there.map(({ folder, points }, i) => {
            const { diff_base, diff_start, numstat } = made[i];
            return { folder, ...points, diff_base, diff_start, numstat, ...(own.has(folder) ? { own: own.get(folder)! } : {}) };
          }),
        }
      : checkpoint(HARNESS, SESSION_FORMAT, reason, null, there[0].points, made[0]);
    if (files && link.on) {
      // The harness waits, and the connection stays free for the other
      // frames. The checkpoint goes up only when the store has its files.
      saving = true;
      pi?.pause();
      try {
        body.files = { manifest: await files.step(new Map(there.map((r, i): [string, Change] => [r.folder, made[i]]))) };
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

  /** Tells the node how a part of the start goes. */
  const tell = (what: SetupWhat) => (step: Step): void => {
    // An older node would show the clone as one more step of the thread.
    if ((what === "clone" || what === "ready") && !conn.can(NODE_START)) return;
    conn.sendDurable({ type: "setup", ...step, what });
  };

  /**
   * Sets the project up in the sandbox: what the agent must know of it.
   * `always` is the same for each message of a thread and goes into the
   * system prompt. `now` is what this start found, and goes after the text of
   * the next turn: a system prompt that changes makes the harness edit the
   * start of the conversation, and newer Claude models then refuse their own
   * earlier thinking.
   */
  const setUp = async (work: string, command: Stage["setup"]): Promise<{ always: string; now: string | null }> => {
    const hints = (...l: (string | null)[]): string => l.filter(Boolean).map((n) => `\n\n${n}`).join("");
    const github = hints(githubNote(process.env), door ? DOCKER_NOTE : null).trim() || null;
    const env = { work, env: process.env, signal: stopSetup.signal };
    const after = async (tools: string | null): Promise<string | null> => {
      // Once in a sandbox: a kept one has what the command made.
      if (!command || commandRan) return tools;
      const dir = repos.length === 1 ? repos[0].dir : work;
      const r = await runCommand(new Setup({ ...env, work: dir, limitMs: command.limit_ms, onStep: tell("command") }), command.command);
      commandRan = r.whole;
      return [tools, r.note].filter(Boolean).join("\n\n");
    };
    if (!s.mise.length) return { always: hints(github), now: await after(null) };
    const always = hints(github, INSTALL_HINT);
    let now: string | null;
    Object.assign(process.env, miseEnv(process.env, work));
    const onStep = tell("tools");
    try {
      const setup = new Setup({ ...env, limitMs: s.setupMs, onStep });
      now = await installAll(setup, s.mise, repos);
    } catch (e) {
      const why = (e as Error).message;
      onStep({ state: "failed", title: "Could not set up the project", detail: why });
      now = `The runner could not set up the project: ${why}`;
    }
    return { always, now: await after(now) };
  };

  const onPi = (from: Pi, e: PiEvent): void =>
    serial(async () => {
      // An event of a harness that `next` replaced.
      if (from !== pi) return;
      if (e.ckpt) await sendCkpt(e.ckpt);
      if (e.frame.type === "tool_quiet" && !conn.can("tool_quiet")) return;
      conn.sendDurable(e.frame);
      if (e.frame.type === "settled") turn = null;
      // A full spool holds the harness back until acks free room.
      if (spool.full && pi) {
        const p = pi;
        p.pause();
        void spool.room().then(() => p.resume());
      }
    });

  /**
   * Gets the work folder ready for `d`: the repositories that could not be
   * cloned come back. Fails if none could be, and if one of a kept work
   * folder cannot be brought up to date.
   */
  const ready = async (d: Stage, kept: boolean): Promise<{ st: Stage; failed: Failed[] }> => {
    // A relative work folder is from the runner's working folder (a host
    // sandbox's own folder).
    const st: Stage = { ...d, work: resolve(d.work) };
    stage = st;
    forward.setTools(st.tools, st.work);
    const before = files;
    const want = wanted(st);
    const places = want.map(({ folder, git, change }) => ({ folder, change, ...(git ? repoName(git.remote) : { host: "", name: "" }) }));
    files = st.files && link.on ? new StepFiles({ work: st.work, state: s.state, link, files: st.files, repos: places }) : null;
    // A kept work folder has its files: nothing comes from the store.
    if (kept) await files?.adopt(before);
    else await files?.load();
    const cloned = want.filter((w) => w.git).map((w) => shortName(w.git!.remote));
    const what = cloned.length > 1 ? `${cloned.length} repositories` : cloned[0];
    const began = performance.now();
    if (what && !st.ship_only) tell("clone")({ state: "running", title: `Cloning ${what}`, detail: null });
    // One that could not be cloned the last time is cloned now.
    const stays = new Map(kept ? repos.map((r): [string, Live] => [r.folder, r]) : []);
    const notes: string[] = [];
    const failed: Failed[] = [];
    const live = await pool(AT_ONCE, want, async (w): Promise<Live | null> => {
      const dir = join(st.work, w.folder);
      const old = stays.has(w.folder);
      const fresh = !existsSync(dir) || !readdirSync(dir).length;
      try {
        const diff = files && !old ? await files.change(w.folder, w.diff) : w.diff;
        const { note, ...points } = await prepare(dir, { git: w.git, diff, ship_only: st.ship_only }, forward.url, old, stays.get(w.folder)?.points, st.work);
        if (note) notes.push(note);
        return { folder: w.folder, dir, git: w.git, points };
      } catch (e) {
        if (!w.folder || old || e instanceof LinkClosed || e instanceof StoreError) throw e;
        if (fresh) rmSync(dir, { recursive: true, force: true });
        failed.push({ folder: w.folder, name: shortName(w.git!.remote), why: (e as Error).message });
        return null;
      }
    });
    repos = live.filter((r) => r !== null);
    failed.sort((a, b) => (a.folder < b.folder ? -1 : 1));
    lost = failed;
    if (!repos.length) {
      throw new Error(failed.length === 1
        ? `could not clone ${failed[0].name}: ${failed[0].why}`
        : `none of the ${failed.length} repositories could be cloned:\n${failed.map((f) => `- ${f.name}: ${f.why}`).join("\n")}`);
    }
    if (what && !st.ship_only) {
      const time = ` (${took(performance.now() - began)})`;
      const detail = failed.map((f) => `Could not clone ${f.name}: ${f.why}`).join("\n");
      const title = failed.length ? `Cloned ${repos.length} of ${cloned.length} repositories` : `Cloned ${what}`;
      tell("clone")({ state: failed.length ? "failed" : "done", title: title + time, detail: detail || null });
    }
    const told = await files?.restore(new Map(repos.map((r) => [r.folder, r.points])), kept ? new Set(stays.keys()) : null);
    const note = [...notes.sort(), told].filter(Boolean).join("\n\n");
    if (note) st.restore = st.restore ? `${st.restore}\n\n${note}` : note;
    return { st, failed };
  };

  /** Sets the project up and starts the harness, if a turn follows. */
  const start = async ({ st, failed }: { st: Stage; failed: Failed[] }): Promise<void> => {
    if (st.ship_only) return;
    for (const f of failed) conn.sendDurable({ type: "setup", state: "failed", title: `Could not clone ${f.name}`, detail: f.why });
    // In a kept sandbox the tools are there: a look, and no install.
    const setup = await setUp(st.work, st.setup);
    st.instructions += setup.always;
    news = [failedNote(failed), st.restore, setup.now].filter(Boolean).join("\n\n");
    const oom = oomKills();
    const p: Pi = new Pi({
      argv: s.pi,
      agentDir,
      stage: st,
      forward: forward.url,
      quietMs: s.quietMs,
      onEvent: (e) => onPi(p, e),
      onExit: (reason, expected) => {
        if (expected || ended) return;
        turn = null;
        const why = stopReason(reason, oom, oomKills());
        serial(() => void conn.sendDurable({ type: "error", reason: why }));
      },
    });
    pi = p;
    p.start();
    tell("ready")({ state: "done", title: "Ready", detail: null });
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
          let now: { st: Stage; failed: Failed[] };
          try {
            await old?.stop();
            // The session comes with the stage: the store has the newest one.
            rmSync(join(agentDir, "sessions"), { recursive: true, force: true });
            now = await ready(d.stage, true);
          } catch (e) {
            conn.sendDurable({ type: "ready", run: d.run, head: null, error: (e as Error).message });
            return;
          }
          // The work folder is right: from here it is like a new sandbox.
          conn.sendDurable({ type: "ready", run: d.run, head: now.st.repos?.length ? null : await head(now.st.work), error: null });
          await start(now);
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
          const none = { head: null, pushed: false, error: null };
          if (!repos.length) return void conn.sendDurable({ type: "shipped", ...none, error: "nothing staged" });
          const done: ShippedRepo[] = [];
          for (const { folder, dir, git, points } of repos) {
            const gone = folder && !existsSync(join(dir, ".git"));
            const message = d.messages?.[folder] ?? d.message;
            const r = gone ? { ...none, error: `the folder ${folder} is gone, or it is no repository any more` } : await ship(dir, message, git, forward.url, points.start);
            done.push({ folder, ...r });
          }
          // With no turn nobody else says that kept changes were not there to ship.
          if (stage?.ship_only) {
            for (const { folder, why } of lost) {
              if (stage.repos?.find((r) => r.folder === folder)?.kept) done.push({ folder, ...none, error: why });
            }
          }
          if (stage?.repos?.length) return void conn.sendDurable({ type: "shipped", ...none, repos: done });
          const { folder: _, commits: __, ...one } = done[0];
          conn.sendDurable({ type: "shipped", ...one });
        });
        return;
      case "stop":
        stopSetup.abort();
        link.close();
        serial(() => end(0));
        return;
      case "tool_result":
        if (!d.take) return forward.onDown(d);
        // A subagent's change goes into the files between two steps. The same
        // answer may come twice, after a break of the connection.
        serial(async () => {
          if (!stage || !d.take || !forward.pendingTools().includes(d.call)) return;
          const fetch = async (refs: string[]): Promise<Buffer> => {
            const got = await Promise.all(refs.map((r) => link.get(r)));
            if (!got.every((b) => Buffer.isBuffer(b))) throw new Error("the store no longer has it");
            return Buffer.concat(got);
          };
          const into = repos
            .filter((r) => existsSync(join(r.dir, ".git")))
            .map(({ folder, dir, git }) => ({ folder, dir, base: git?.base ?? null, author: git?.author }));
          forward.onDown({ ...d, ...(await take(stage.work, into, d.take, join(s.state, "take-index"), fetch)) });
        });
        return;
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
  let door: DockerDoor | null = null;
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
      ops: [...UP_TYPES, ...ABILITIES],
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
  if (s.docker) {
    const u = new URL(s.url);
    const d = new DockerDoor(
      { url: `${u.protocol}//${u.host}`, proxy: s.egress, token: s.token },
      { project: () => (stage ? [stage.work, ...repos.map((r) => r.dir)] : []), router, state: join(s.state, "docker-ports.json"), log },
    );
    try {
      await d.listen(s.docker);
      door = d;
    } catch (e) {
      log(`no Docker: ${(e as Error).message}`);
    }
  }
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
