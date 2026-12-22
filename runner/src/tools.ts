// The project's tools: after the clone and before the harness starts, the
// runner installs what the repository declares (Rust, .NET, Go, Node and so
// on) with mise, which the sandbox image has. A repository that declares
// nothing costs a few file checks and no process.
//
// mise reads its own files and .tool-versions by default. It reads the files
// of other tools (rust-toolchain.toml, global.json, .nvmrc, go.mod) only for
// the tools that a setting names (IDIOMATIC). mise walks up from the work
// folder, and only the folder itself is checked here.
//
// A failure does not end the run: it goes to the thread and to the agent.

import { existsSync } from "node:fs";
import { homedir } from "node:os";
import { basename, delimiter, join } from "node:path";

import { connectionFault } from "./setup.ts";
import type { Out, Setup } from "./setup.ts";

/** mise in the sandbox image. A host sandbox has none there: nothing is installed on a person's machine. */
export const IMAGE_MISE = "/opt/ether-runner/bin/mise";
/** Where the image keeps mise's data (the installed tools and the shims). */
export const MISE_DATA = "/opt/mise";
/** The tools whose own version files mise reads. */
export const IDIOMATIC = ["rust", "dotnet", "node", "go"];

/** Where cargo install, go install, dotnet tool install -g and pip --user put programs, in the home folder. */
export const USER_BINS = [".cargo/bin", "go/bin", ".dotnet/tools", ".local/bin"];

/** For the agent: how to get a tool that is not there. */
export const INSTALL_HINT =
  "You may install tools in this sandbox; the next command finds them. " +
  "A tool or language version: `mise use -g <tool>@<version>` (with -g the repository does not change). " +
  "System packages: `apt-get update && apt-get install -y <package>`. " +
  "Or use npm, pip, cargo, go and dotnet as usual. " +
  "If a host is blocked, say so; do not look for a way around it.";

/** The files that may declare tools. Without one of them the step does nothing. */
export const VERSION_FILES = [
  "mise.toml",
  ".mise.toml",
  "mise/config.toml",
  ".mise/config.toml",
  ".config/mise.toml",
  ".config/mise/config.toml",
  ".tool-versions",
  "rust-toolchain.toml",
  "global.json",
  ".nvmrc",
  ".node-version",
  ".go-version",
  "go.mod",
  "go.work",
];

/**
 * The environment of mise, for the runner and everything it starts, so the
 * agent's shell finds the same tools: the shims come first on PATH, then the
 * folders where the package managers put the programs that the agent installs
 * (pip and npm -g use /usr/local/bin). A value that the environment has
 * already stays.
 */
export function miseEnv(env: NodeJS.ProcessEnv, work: string): Record<string, string> {
  const data = env.MISE_DATA_DIR || MISE_DATA;
  const shims = join(data, "shims");
  const home = env.HOME || homedir();
  const first = [shims, ...USER_BINS.map((d) => join(home, d))];
  const path = (env.PATH ?? "").split(delimiter).filter((p) => p && !first.includes(p));
  return {
    MISE_DATA_DIR: data,
    MISE_IDIOMATIC_VERSION_FILE_ENABLE_TOOLS: env.MISE_IDIOMATIC_VERSION_FILE_ENABLE_TOOLS || IDIOMATIC.join(","),
    // package.json is in most repositories and seldom means "install Node".
    MISE_IDIOMATIC_VERSION_FILE_DISABLE_FILES: env.MISE_IDIOMATIC_VERSION_FILE_DISABLE_FILES || "node:package.json",
    // The sandbox runs the repository's code anyway.
    MISE_TRUSTED_CONFIG_PATHS: env.MISE_TRUSTED_CONFIG_PATHS || work,
    // No question that nobody can answer.
    MISE_YES: env.MISE_YES || "1",
    // `go install` puts programs in ~/go/bin, not in the folder of one Go version.
    MISE_GO_SET_GOBIN: env.MISE_GO_SET_GOBIN || "false",
    // Debian's pip refuses to install beside the system's packages; this
    // system is one run's sandbox.
    PIP_BREAK_SYSTEM_PACKAGES: env.PIP_BREAK_SYSTEM_PACKAGES || "1",
    PATH: [...first, ...path].join(delimiter),
  };
}

interface Wanted {
  name: string;
  version: string;
  from: string;
}

/** The tools that the repository declares and the sandbox does not have. */
async function missing(s: Setup, mise: string[]): Promise<{ wanted: Wanted[]; out: Out }> {
  const out = await s.exec([...mise, "ls", "--current", "--missing", "--json"]);
  const wanted: Wanted[] = [];
  if (out.code === 0) {
    type Listed = Record<string, { version?: string; requested_version?: string; source?: { path?: string } }[]>;
    const all = JSON.parse(out.out || "{}") as Listed;
    for (const [name, versions] of Object.entries(all)) {
      for (const v of versions) {
        wanted.push({
          name,
          version: v.requested_version ?? v.version ?? "",
          from: v.source?.path ? basename(v.source.path) : "",
        });
      }
    }
  }
  return { wanted, out };
}

function names(w: Wanted[]): string {
  return w.map((t) => `${t.name} ${t.version}`.trim()).join(", ");
}

function sources(w: Wanted[]): string {
  return [...new Set(w.map((t) => t.from).filter(Boolean))].join(", ");
}

/**
 * Installs the tools of each repository, one after the other in the one time
 * limit of `s`. Returns what the agent must know, or null.
 */
export async function installAll(s: Setup, mise: string[], repos: { folder: string; dir: string }[]): Promise<string | null> {
  const notes: string[] = [];
  const left: string[] = [];
  const many = repos.length > 1;
  for (const r of repos) {
    if (notes.length && s.over) {
      if (declares(r.dir)) left.push(r.folder);
      continue;
    }
    s.at(r.dir, many ? r.folder : null);
    const n = await installTools(s, mise);
    if (n) notes.push(many ? `In ${r.folder}: ${n}` : n);
  }
  if (left.length) notes.push(`There was no time left to install the tools of these repositories: ${left.join(", ")}.`);
  return notes.join("\n\n") || null;
}

function declares(dir: string): boolean {
  return VERSION_FILES.some((f) => existsSync(join(dir, f)));
}

/**
 * Installs the tools that the repository declares with the `mise` command.
 * After a connection fault it tries once more, and the step says so.
 * Returns what the agent must know, or null when there was nothing to install.
 */
export async function installTools(s: Setup, mise: string[]): Promise<string | null> {
  if (!declares(s.work)) return null;
  s.begin();
  const failed = (title: string, wanted: Wanted[], r: Out): string => {
    const detail = s.failed(title, r);
    return (
      `The runner tried to install the project's tools${wanted.length ? ` (${names(wanted)})` : ""} and failed. ` +
      `They may be missing, so builds and tests may not run. Say so in your summary if it matters.\n${detail}`
    );
  };

  const first = await missing(s, mise);
  if (first.out.code !== 0) return failed("Could not read the project's tool versions", [], first.out);
  const wanted = first.wanted;
  if (!wanted.length) return null;
  s.running(`Installing ${names(wanted)}`);
  let r = await s.exec([...mise, "install", "--yes"]);
  const again = connectionFault(r);
  if (again) {
    s.running(`Installing ${names(wanted)}, second try after a connection fault`);
    r = await s.exec([...mise, "install", "--yes"]);
  }
  const tried = again ? " on the second try, after a connection fault" : "";
  if (r.code !== 0) {
    // Of several tools, some may be there.
    const after = r.ended ? null : await missing(s, mise);
    const still = after?.out.code === 0 && after.wanted.length ? after.wanted : wanted;
    return failed(`Could not install ${names(still)}${again ? " in two tries" : ""}`, still, r);
  }
  const from = sources(wanted);
  s.done(`Installed ${names(wanted)}${tried}`, from ? `From ${from}` : null);
  return `The project's tools are installed and on PATH through mise: ${names(wanted)}${from ? ` (from ${from})` : ""}.`;
}
