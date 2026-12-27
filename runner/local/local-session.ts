// The Ether extension of a local session (`ether chat`). Pi loads it itself,
// with its own TUI. It talks to the `ether chat` process that started Pi, on
// loopback: ETHER_CHAT_URL has the address and a token for this start.
//
// - It gives Pi the person's model, through Ether.
// - It tells what is said and done, for the thread in Ether.
// - It takes what the person writes, answers or stops in the web app.
// - It asks the person before a command, and before a change outside the
//   start folder. ETHER_CHAT_AUTO=1 (`ether chat --auto`) or `/auto` turns that
//   off. ETHER_CHAT_AUTO=again: it was off before a restart. The person says
//   once that it is off again.
// - With ETHER_CHAT_HOLDER=1 the terminal of Pi belongs to a background
//   process, and the person's window comes and goes. This stops Pi's screen
//   when no window is there, and starts it again for a new one, so that the
//   new terminal gets all modes and the whole screen.
// - With ETHER_CHAT_AGAIN=1 the session was at work when its process ended:
//   the agent goes on, and first hears what happened.
// - It listens at ETHER_CHAT_PI while Pi lives: a new Pi of the same session
//   waits for that end.

import { existsSync, realpathSync, rmSync } from "node:fs";
import { createServer } from "node:net";
import { homedir } from "node:os";
import { basename, dirname, isAbsolute, join, relative, resolve, sep } from "node:path";

const base = process.env.ETHER_CHAT_URL ?? "";
const held = process.env.ETHER_CHAT_HOLDER === "1";
const startsAuto = process.env.ETHER_CHAT_AUTO === "1";
/** Longer than the last requests of Pi and the end of its screen need. */
const LAST_MS = 5000;
/** The providers as a sandbox has its one in its models.json. */
const providers = JSON.parse(process.env.ETHER_CHAT_MODELS ?? "{}");

const YES = "Yes";
const ALWAYS = "Yes, and do not ask again in this session";
const NO = "No";
const RESTARTED =
  "The computer or the program of this session restarted in the middle of your work. A command that ran then was cut off, and you may not have its result. " +
  "Look at what is done before you repeat a command. A question that was open has no answer: if you still need the step, ask for it again. Then go on with the work.";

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

/** Nobody listens at the address of the process that started Pi. */
const gone = (e) => e?.cause?.code === "ECONNREFUSED";

export default function (pi) {
  for (const [name, provider] of Object.entries<any>(providers)) {
    pi.registerProvider(name, {
      ...provider,
      // Pi fills these in for a model in its models.json, but not here.
      models: provider.models.map((m) => ({ reasoning: false, input: ["text"], ...m })),
    });
  }

  let ctx = null;
  /** Kinds of questions that the person answered for the whole session. */
  let always = new Set<string>();
  /** No questions at all. */
  let auto = startsAuto;
  /** It was in auto mode before a restart: a yes of the person turns that on again. */
  let autoAgain = process.env.ETHER_CHAT_AUTO === "again";
  /** The agent has to hear of the restart. */
  let again = process.env.ETHER_CHAT_AGAIN === "1";
  /** A signal of the computer ends Pi, not the person. */
  let signalled = false;
  /** Pi ends: an open question gets no answer. */
  let leaving = false;
  const showAuto = () => ctx?.ui.setStatus("ether-auto", auto ? "Auto: no questions (/auto off)" : undefined);
  /** Messages from the web app: Ether has them, so Pi's report of them is no news. */
  const fromWeb: string[] = [];
  /** The question that is open now, and how the web app answers it. */
  let open: { id: string; answer: (a: string) => void } | null = null;
  let polling: AbortController | null = null;
  let asked = 0;
  /** The process that started Pi is gone, so nothing of the session works. A new one waits for this end. */
  const alone = () => {
    if (leaving || !ctx) return;
    leaving = true;
    open?.answer(NO);
    ctx.abort();
    ctx.shutdown();
    setTimeout(() => process.exit(1), LAST_MS).unref();
  };
  const send = async (e) => {
    // The session goes on later as it was before the signal.
    if (signalled) return;
    try {
      const r = await fetch(`${base}/event`, {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify(e),
      });
      const out = await r.json();
      ctx?.ui.setStatus("ether", out.status);
      if (out.refused && !leaving) {
        leaving = true;
        ctx.ui.notify(out.refused, "error");
        ctx.shutdown();
      }
    } catch (e) {
      if (gone(e)) return alone();
      ctx?.ui.setStatus("ether", "Ether: this session is not saved now");
    }
  };

  /** Pi's screen. Without `held` it stays null. */
  let tui = null;
  /** This stopped the screen, not Pi (for an editor in the same terminal). */
  let off = false;
  const takeScreen = (c) => {
    // Pi gives its screen only to the maker of a widget.
    c.ui.setWidget("ether-screen", (t) => ((tui = t), { render: () => [], invalidate() {} }));
    c.ui.setWidget("ether-screen", undefined);
  };
  const hideScreen = () => {
    if (tui.stopped) return;
    // Pi stops its screen in this way to change it: it writes no transcript.
    tui.stop({ preserveScreen: true });
    off = true;
  };
  const showScreen = (mark: string) => {
    // Two starts with no stop between them would give each key twice.
    hideScreen();
    tui.terminal.write(mark);
    if (!off) return;
    off = false;
    tui.start();
    tui.requestRender(true);
  };

  const obey = (o) => {
    if (o.type === "show") showScreen(o.mark);
    else if (o.type === "hide") hideScreen();
    else if (o.type === "quit") {
      leaving = true;
      open?.answer(NO);
      ctx.abort();
      ctx.shutdown();
    } else if (o.type === "begin") {
      // The first message of a start from the web app: Ether does not have it, so Pi's report is its news.
      pi.sendUserMessage(o.text);
    } else if (o.type === "say") {
      ctx.ui.notify("A message from the web app", "info");
      fromWeb.push(o.text.trim());
      // While the agent works, this comes before its next step; else it starts a turn.
      pi.sendUserMessage(o.text, { deliverAs: "steer" });
    } else if (o.type === "stop") {
      ctx.ui.notify("Stopped from the web app", "info");
      open?.answer(NO);
      ctx.abort();
    } else if (o.type === "answer" && open?.id === o.question) {
      ctx.ui.notify(`Answered in the web app: ${o.answer}`, "info");
      open.answer(o.answer);
    }
  };
  const poll = async (signal: AbortSignal) => {
    while (!signal.aborted) {
      try {
        const r = await fetch(`${base}/orders`, { signal });
        for (const o of await r.json()) obey(o);
      } catch (e) {
        if (!signal.aborted && gone(e)) return alone();
        if (!signal.aborted) await new Promise((r) => setTimeout(r, 1000));
      }
    }
  };

  /** Asks in the terminal and in the web app: the first answer counts. */
  const ask = async (c, text: string, options: string[]): Promise<string | undefined> => {
    const id = `${Date.now()}-${++asked}`;
    const dialog = new AbortController();
    const web = new Promise<string>((done) => {
      open = { id, answer: (a) => (done(a), dialog.abort()) };
    });
    void send({ type: "question", question: { id, text, options } });
    // A dialog that the web app closes gives no answer: then `web` has it.
    const here = c.ui.select(text, options, { signal: dialog.signal }).then((a) => (dialog.signal.aborted ? web : a));
    try {
      return await Promise.race([web, here]);
    } finally {
      open = null;
      void send({ type: "question", question: null });
    }
  };

  // Only the terminal runs this: a message from the web app is never a command.
  pi.registerCommand("auto", {
    description: "Turn the questions before commands and changes off or on (/auto on, /auto off)",
    handler: async (text, c) => {
      const want = text.trim().toLowerCase();
      if (!["", "on", "off"].includes(want)) return c.ui.notify("Use /auto, /auto on or /auto off", "warning");
      auto = want ? want === "on" : !auto;
      autoAgain = false;
      void send({ type: "auto", on: auto });
      // Off means that it asks about everything again.
      if (!auto) always.clear();
      ctx = c;
      showAuto();
      c.ui.notify(
        auto
          ? "Auto is on: the agent does not ask before commands and changes in this session"
          : "Auto is off: the agent asks before commands, and before changes outside the start folder",
        auto ? "warning" : "info",
      );
    },
  });

  const alive = process.env.ETHER_CHAT_PI;
  if (alive) {
    // An error is not worth the session: then a new Pi does not wait.
    createServer().on("error", () => {}).listen(alive).unref();
    // Pi's end does not close it. On Windows it is no file.
    if (process.platform !== "win32") process.on("exit", () => rmSync(alive, { force: true }));
  }
  // SIGHUP: Windows has it for a closed console, but there Pi does not hear it.
  for (const s of process.platform === "win32" ? ["SIGTERM"] : ["SIGTERM", "SIGHUP"]) {
    process.on(s, () => {
      signalled = true;
      leaving = true;
      open?.answer(NO);
    });
  }

  const detach = () => send({ type: "detach" });
  if (held) {
    pi.registerCommand("detach", {
      description: "Close this window; the session goes on in the background",
      handler: async () => void detach(),
    });
  }

  pi.on("session_start", async (_e, c) => {
    ctx = c;
    always = new Set();
    auto = startsAuto;
    showAuto();
    await send({
      type: "session",
      id: c.sessionManager.getSessionId(),
      file: c.sessionManager.getSessionFile(),
      auto: auto || autoAgain,
    });
    if (leaving) return;
    polling?.abort();
    polling = new AbortController();
    void poll(polling.signal);
    if (again) {
      again = false;
      // Not part of the start: Pi waits for this handler.
      setTimeout(() =>
        pi.sendMessage({ customType: "ether-restart", content: RESTARTED, display: true }, { triggerTurn: true }),
      );
    }
    if (!held) return;
    takeScreen(c);
    // Ctrl+Z means "to the background". There is no shell under this
    // terminal that could wake Pi again. On Windows it is Pi's undo.
    if (process.platform !== "win32") {
      c.ui.onTerminalInput((data) => {
        if (data !== "\x1a" && !/^\x1b\[122;5(:1)?u$/.test(data)) return;
        void detach();
        return { consume: true };
      });
    }
    await send({ type: "screen" });
  });
  pi.on("session_shutdown", async (e) => {
    polling?.abort();
    // Only the session that Pi opened first goes on after a restart.
    autoAgain = false;
    if (e.reason !== "quit") return;
    // Pi's own handler of a signal can come here before the one above.
    await new Promise((r) => setImmediate(r));
    await send({ type: "quit" });
  });
  pi.on("agent_start", () => send({ type: "working", on: true }));
  pi.on("agent_settled", (e) => send({ type: "working", on: false, stopped: e.aborted === true }));
  pi.on("message_end", (e) => {
    const m = e.message;
    if (m.role !== "user" && m.role !== "assistant") return;
    const error = m.stopReason === "error" ? (m.errorMessage ?? "the model call failed") : undefined;
    const text = textOf(m.content);
    const web = m.role === "user" ? fromWeb.indexOf(text.trim()) : -1;
    if (web >= 0) return void fromWeb.splice(web, 1);
    return send({ type: "message", role: m.role, text, error });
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
    if (autoAgain) title += "\n\nThe computer or the program restarted. Yes also turns auto mode on again: no more questions.";
    const answer = await ask(c, title, autoAgain ? [YES, NO] : [YES, ALWAYS, NO]);
    if (leaving) return { block: true, reason: "The session stopped before the person answered. Ask again." };
    if (autoAgain && answer === YES) {
      autoAgain = false;
      auto = true;
      showAuto();
      void send({ type: "auto", on: true });
    }
    if (answer === ALWAYS) always.add(kind);
    if (answer !== YES && answer !== ALWAYS) {
      return { block: true, reason: "The person refused this. Ask them what to do instead." };
    }
  });
}
