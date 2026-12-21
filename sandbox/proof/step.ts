// The runner's own setup of a project, without a node: the egress variables,
// then the install of the declared tools (runner/src/tools.ts), then a
// command with the environment that the agent's shell would have.
//
//   node step.ts <project folder> <sh command>
//
// Used by toolchains.sh in a container of the sandbox image.

import { spawnSync } from "node:child_process";
import { mkdtempSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { pathToFileURL } from "node:url";

const src = process.env.ETHER_RUNNER_SRC ?? "/opt/ether-runner/src";
const load = (f: string) => import(pathToFileURL(join(src, f)).href);
const { egressEnv, installSystemCa } = await load("egress.ts");
const { DEFAULT_SETUP_MS, Setup } = await load("setup.ts");
const { IMAGE_MISE, installTools, miseEnv } = await load("tools.ts");

const [work, command] = process.argv.slice(2);
const egress = egressEnv(process.env, mkdtempSync(join(tmpdir(), "egress-")));
Object.assign(process.env, egress);
if (egress.NODE_EXTRA_CA_CERTS) installSystemCa(egress.NODE_EXTRA_CA_CERTS);
Object.assign(process.env, miseEnv(process.env, work));

let failed = false;
const note = await installTools(
  new Setup({
    work,
    env: process.env,
    limitMs: DEFAULT_SETUP_MS,
    signal: new AbortController().signal,
    onStep: (s: { state: string; title: string; detail: string | null }) => {
      if (s.state === "failed") failed = true;
      console.log(`[${s.state}] ${s.title}${s.detail ? `\n    ${s.detail.replaceAll("\n", "\n    ")}` : ""}`);
    },
  }),
  [process.env.ETHER_PROOF_MISE ?? IMAGE_MISE],
);
if (!note) console.log("[nothing to install]");
if (failed) process.exit(3);
const r = spawnSync("bash", ["-c", command], { cwd: work, stdio: "inherit" });
process.exit(r.status ?? 1);
