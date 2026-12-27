// ether-services: the program in the services VM of a sandbox. It starts
// the Docker engine, and connects it to the node.
//
// Start settings (environment):
//   ETHER_SERVICES_URL    the node's address (`ws://host:port`)
//   ETHER_SERVICES_TOKEN  the token of this VM, only where its egress does
//                         not add it; removed from the environment at once
//   ETHER_EGRESS_PROXY, ETHER_EGRESS_CA, ETHER_EGRESS_CA_FILE   as in a
//                         sandbox (runner/src/egress.ts)
//
// The VM is of no use without its engine: when that ends, this ends.

import { connect } from "node:net";
import type { Socket } from "node:net";

import { ENGINE_SOCKET, startEngine } from "./engine.ts";
import { Link } from "./link.ts";
import type { Open } from "./link.ts";

const url = process.env.ETHER_SERVICES_URL;
if (!url) throw new Error("ETHER_SERVICES_URL is not set");
const token = process.env.ETHER_SERVICES_TOKEN ?? null;
delete process.env.ETHER_SERVICES_TOKEN;

function to(_o: Open): Promise<Socket> {
  return new Promise((ok, fail) => {
    const s = connect({ path: ENGINE_SOCKET, allowHalfOpen: true }, () => {
      s.off("error", fail);
      ok(s);
    });
    s.once("error", fail);
  });
}

const engine = await startEngine(process.env);
const link = new Link({ url, proxy: process.env.ETHER_EGRESS_PROXY || null, token }, to);
engine.on("exit", (code, sig) => {
  process.stderr.write(`ether-services: the Docker engine ended (${code ?? sig})\n`);
  process.exit(1);
});
for (const s of ["SIGTERM", "SIGINT"] as const) {
  process.on(s, () => {
    link.end();
    engine.kill("SIGTERM");
  });
}
await link.run();
engine.kill("SIGTERM");
