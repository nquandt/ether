// The runner as a host sandbox's command in the node's tests
// (crates/ether/tests/runpath.rs): ether-runner with the fake Pi
// (or the Pi command in ETHER_TEST_RUNNER_PI) and a short reconnect backoff.

import { fileURLToPath } from "node:url";

import { run, settingsFromEnv } from "../src/main.ts";

process.env.ETHER_RUNNER_PI ??=
  process.env.ETHER_TEST_RUNNER_PI ?? JSON.stringify(["node", fileURLToPath(new URL("./fake-pi.ts", import.meta.url))]);
process.env.ETHER_RUNNER_BACKOFF_MS ??= "20";

run(settingsFromEnv()).then(
  (code) => process.exit(code),
  (e: Error) => {
    process.stderr.write(`ether-runner: ${e.stack ?? e.message}\n`);
    process.exit(1);
  },
);
