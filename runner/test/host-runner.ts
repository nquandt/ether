// The runner as a host sandbox's command in the node's tests
// (crates/ether-e2e/tests/runpath.rs): ether-runner with the fake Pi
// (or the Pi command in ETHER_TEST_RUNNER_PI) and a short reconnect backoff.

import { resolve } from "node:path";
import { fileURLToPath } from "node:url";

import { run, settingsFromEnv } from "../src/main.ts";

process.env.ETHER_RUNNER_PI ??=
  process.env.ETHER_TEST_RUNNER_PI ?? JSON.stringify(["node", fileURLToPath(new URL("./fake-pi.ts", import.meta.url))]);
// The repository of the tests declares a tool: a fake mise "installs" it.
process.env.ETHER_RUNNER_MISE ??= JSON.stringify(["node", fileURLToPath(new URL("./fake-mise.ts", import.meta.url))]);
// Never the tools of a sandbox that the test itself runs in.
process.env.MISE_DATA_DIR = resolve(process.env.ETHER_RUNNER_STATE ?? "state", "mise");
process.env.ETHER_RUNNER_BACKOFF_MS ??= "20";

run(settingsFromEnv()).then(
  (code) => process.exit(code),
  (e: Error) => {
    process.stderr.write(`ether-runner: ${e.stack ?? e.message}\n`);
    process.exit(1);
  },
);
