#!/usr/bin/env node
// The plain setup: runs the checks of the crates and packages that a change
// touches, from `cargo metadata`, with no Nx and no kept results.
//
//   affected.mjs <base> [--list] [--nextest]
import { execFileSync, spawnSync } from "node:child_process";
import { relative, dirname } from "node:path";

const [base, ...flags] = process.argv.slice(2);
const sh = (c, a) => execFileSync(c, a, { encoding: "utf8", maxBuffer: 1 << 28 });
const lines = (s) => s.split("\n").filter(Boolean);
const files = [
  ...lines(sh("git", ["diff", "--name-only", "--no-renames", "--merge-base", base])),
  ...lines(sh("git", ["ls-files", "--others", "--exclude-standard"])),
];

// The same table as `reads` in .nx/ether.mjs.
const reads = {
  ether: /^(runner|services)\/|^web\/openapi\.json$/,
  "ether-client": /^runner\//,
  "ether-sandbox": /^(runner|services|sandbox)\/|^deploy\/server\/Dockerfile$|^crates\/.*\.rs$/,
};
const all = /^(Cargo\.(toml|lock)|rust-toolchain\.toml|\.cargo\/.*|scripts\/clean-env\.sh)$/;

const meta = JSON.parse(sh("cargo", ["metadata", "--no-deps", "--locked", "--format-version", "1"]));
const crates = meta.packages.map((p) => ({
  name: p.name,
  root: relative(meta.workspace_root, dirname(p.manifest_path)) + "/",
  uses: p.dependencies.filter((d) => d.path).map((d) => d.name),
}));
const hit = new Set(
  crates.filter((c) => files.some((f) => all.test(f) || f.startsWith(c.root) || reads[c.name]?.test(f))).map((c) => c.name),
);
for (let n = -1; n !== hit.size; ) {
  n = hit.size;
  for (const c of crates) if (c.uses.some((u) => hit.has(u))) hit.add(c.name);
}
const web = files.some((f) => f.startsWith("web/"));
const runner = files.some((f) => /^(runner|services)\//.test(f));
console.log(JSON.stringify({ crates: [...hit], web, runner }));
if (flags.includes("--list")) process.exit();

let bad = false;
const run = (cwd, c, ...a) => {
  if (spawnSync(c, a, { cwd, stdio: "inherit" }).status !== 0) bad = true;
};
if (hit.size) {
  // All of them: the same features as in the last build, so no dependency compiles again.
  const p = hit.size === crates.length ? ["--workspace"] : [...hit].flatMap((c) => ["-p", c]);
  run(".", "cargo", "fmt", "--all", "--check");
  run(".", "cargo", "clippy", ...p, "--all-targets", "--locked", "--", "-D", "warnings");
  if (flags.includes("--nextest")) {
    run(".", "cargo", "nextest", "run", ...p, "--locked", "--no-fail-fast", "--no-tests=pass", "-E", "not binary(supervisor)");
    if (hit.has("ether-supervisor")) run(".", "cargo", "test", "--locked", "-p", "ether-supervisor", "--test", "supervisor");
  } else run(".", "cargo", "test", ...p, "--locked", "--no-fail-fast");
}
if (web) run("web", "npm", "run", "build"), run("web", "npm", "test");
if (runner) run("runner", "npm", "run", "typecheck"), run("runner", "npm", "test");
process.exit(bad ? 1 : 0);
