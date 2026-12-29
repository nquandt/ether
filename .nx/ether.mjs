// The projects of Nx: one per crate, from `cargo metadata`, and one per npm
// package. So a new crate needs no change here, unless it is in `reads`.
import { execFileSync } from "node:child_process";
import { readFileSync } from "node:fs";
import { dirname, join, relative } from "node:path";

// Files that a crate or its tests read outside the crate (`include_str!`, or
// at run time). Cargo knows only the first kind, and Nx neither: a file that
// is missing here means a test that does not run.
const reads = {
  ether: ["runner/**/*", "services/**/*", "web/openapi.json"],
  "ether-client": ["runner/**/*"],
  "ether-sandbox": [
    "runner/**/*",
    "services/**/*",
    "sandbox/**/*",
    "deploy/server/Dockerfile",
    // `the_server_image_has_every_embedded_folder` reads the source of all.
    "crates/**/*.rs",
  ],
};

// They change what a test does, so a kept result is only for the same value.
const env = ["RUNNER", "PI", "HOST_GROUP", "AZURITE", "S3", "BUCKETS_REQUIRED"].map((n) => ({
  env: `ETHER_TEST_${n}`,
}));

const outside = (globs) => globs.map((g) => `{workspaceRoot}/${g}`);

// With the system in it: a pass on macOS is no pass on Linux.
const rustc = { runtime: "rustc -vV" };

function crate(p, root, rust) {
  const inputs = ["rust", "^rust", rustc];
  const run = (command, more) => ({ command, cache: true, inputs, ...more });
  return {
    name: p.name,
    root,
    // A crate that uses this one has these files in its own key too.
    namedInputs: { rust: [...rust, ...(reads[p.name] ?? []).map((g) => `{workspaceRoot}/${g}`)] },
    targets: {
      // Not kept: Cargo does it, and a hit would leave `target/` without the program.
      build: { command: `cargo build --locked -p ${p.name}`, cache: false },
      test: run(`cargo test --locked -p ${p.name}`, { inputs: [...inputs, ...env] }),
      lint: run(`cargo clippy --locked -p ${p.name} --all-targets -- -D warnings`),
      format: run(`cargo fmt -p ${p.name} --check`, { inputs: ["default", rustc] }),
    },
  };
}

// The npm packages: `npm ci` runs before Nx, as it did before.
const node = { runtime: "node -p process.version+process.platform" };
const npm = (root, script, more) => ({
  command: `npm run ${script}`,
  options: { cwd: root },
  cache: true,
  inputs: ["default", "^default", node],
  ...more,
});
const packages = {
  web: {
    // Not `build`: `nx affected -t build` would also build each crate.
    bundle: npm("web", "build", { outputs: ["{projectRoot}/dist"], inputs: ["default", node, { env: "ETHER_BUILD_ID" }] }),
    test: npm("web", "test"),
  },
  // Its typecheck and its tests read services/src.
  runner: { lint: npm("runner", "typecheck"), test: npm("runner", "test") },
  services: {},
};

export const name = "ether";

export const createNodes = [
  "{Cargo.toml,web/package.json,runner/package.json,services/package.json}",
  (files, _, { workspaceRoot }) => {
    const { rust } = JSON.parse(readFileSync(join(workspaceRoot, "nx.json"), "utf8")).namedInputs;
    const out = execFileSync("cargo", ["metadata", "--no-deps", "--locked", "--format-version", "1"], {
      cwd: workspaceRoot,
      encoding: "utf8",
      maxBuffer: 1 << 28,
    });
    const crates = JSON.parse(out).packages.map((p) => {
      const root = relative(workspaceRoot, dirname(p.manifest_path)).replaceAll("\\", "/");
      const uses = p.dependencies.filter((d) => d.path && d.name !== p.name).map((d) => d.name);
      return [root, { ...crate(p, root, rust), implicitDependencies: [...new Set(uses)] }];
    });
    return files.map((f) => {
      if (f === "Cargo.toml") return [f, { projects: Object.fromEntries(crates) }];
      const root = dirname(f);
      const implicitDependencies = root === "runner" ? ["services"] : [];
      return [f, { projects: { [root]: { name: root, root, targets: packages[root], implicitDependencies } } }];
    });
  },
];
