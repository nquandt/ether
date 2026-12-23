// The project's setup command: after the install of the tools and before the
// harness starts, the runner runs the command that the project sets, such as
// `dotnet restore`. It has only what the run itself has: the same user, the
// same folder, the same network.
//
// A failure does not end the run: it goes to the thread and to the agent.

import type { Out, Setup } from "./setup.ts";

/** What the thread shows of the output: its end. */
const MAX_OUT = 3500;

/** The command in a title: its first line, not too long. */
export function short(command: string): string {
  const line = command.trim().split(/\r?\n/)[0];
  return line.length > 80 ? `${line.slice(0, 79)}…` : line;
}

/** The end of a command's output, from the start of a line, with no colors and no progress lines. */
export function tail(text: string, max = MAX_OUT): string {
  const plain = text
    .replace(/\u001b\[[0-9;?]*[A-Za-z]/g, "")
    .split("\n")
    // A progress bar writes its line again and again: the last one counts.
    .map((l) => l.replace(/\r+$/, "").split("\r").pop()!.trimEnd())
    .join("\n")
    .trim();
  if (plain.length <= max) return plain;
  const end = plain.slice(-max);
  const line = end.indexOf("\n");
  return `…\n${line >= 0 ? end.slice(line + 1) : end}`;
}

export interface Ran {
  /** What the agent must know. */
  note: string;
  /** False if the run stopped it: then it did not have its turn. */
  whole: boolean;
}

/** Runs the command with `s`, whose limit is the one of the project. */
export async function runCommand(s: Setup, command: string): Promise<Ran> {
  s.begin();
  s.running("Running the setup command");
  // One stream, so that the lines stay in order.
  const r: Out = await s.exec(["sh", "-c", `exec 2>&1\n${command}`]);
  const out = tail(`${r.out}\n${r.err}`);
  const name = `\`${short(command)}\``;
  if (r.code === 0) {
    s.done("Ran the setup command", out || null);
    return { note: `The project's setup command ran in this sandbox: ${name}.`, whole: true };
  }
  const how = r.ended || r.code === null ? [] : [`It ended with exit code ${r.code}.`];
  const detail = s.failed("The setup command failed", r, [...how, out].filter(Boolean).join("\n"));
  return {
    note:
      `The project's setup command failed: ${name}. ` +
      `Builds and tests may not run. Say so in your summary if it matters.\n${detail}`,
    whole: r.ended !== "stop",
  };
}
