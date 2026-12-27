// The Docker engine of the services VM. Its downloads (image layers, the
// packages of a build) go through the VM's egress proxy, with the package
// rules of the thread; the VM has no other way out.

import { spawn } from "node:child_process";
import type { ChildProcess } from "node:child_process";
import { lookup } from "node:dns/promises";
import { existsSync, readFileSync, writeFileSync } from "node:fs";
import { request } from "node:http";

export const ENGINE_SOCKET = "/var/run/docker.sock";
/** What the engine and its containers trust; `services/runc` mounts it. */
const CA_BUNDLE = "/run/ether-ca.pem";
const SYSTEM_CA = "/etc/ssl/certs/ca-certificates.crt";
/** How long the engine may take to start. */
const START_MS = 60_000;

/** The proxy with its address in place of the name: a build step has the names of its own network only. */
export async function byAddress(proxy: string): Promise<string> {
  const u = new URL(proxy);
  const { address, family } = await lookup(u.hostname, { family: 4 });
  return `http://${family === 6 ? `[${address}]` : address}:${u.port || 80}`;
}

/** The environment of the engine, from the VM's. */
export async function engineEnv(env: NodeJS.ProcessEnv): Promise<Record<string, string>> {
  const out: Record<string, string> = { PATH: env.PATH ?? "", HOME: "/root" };
  const file = env.ETHER_EGRESS_CA_FILE;
  const ca = env.ETHER_EGRESS_CA ? Buffer.from(env.ETHER_EGRESS_CA, "base64").toString("utf8") : file && existsSync(file) ? readFileSync(file, "utf8") : "";
  if (ca) {
    writeFileSync(CA_BUNDLE, `${readFileSync(SYSTEM_CA, "utf8").trimEnd()}\n${ca}`);
    out.SSL_CERT_FILE = CA_BUNDLE;
  }
  if (env.ETHER_EGRESS_PROXY) {
    const proxy = await byAddress(env.ETHER_EGRESS_PROXY);
    Object.assign(out, { HTTP_PROXY: proxy, HTTPS_PROXY: proxy, NO_PROXY: "localhost,127.0.0.1", ETHER_BUILD_PROXY: proxy });
  }
  return out;
}

function ping(): Promise<boolean> {
  return new Promise((ok) => {
    const r = request({ socketPath: ENGINE_SOCKET, path: "/_ping", timeout: 2000 }, (res) => {
      res.resume();
      ok(res.statusCode === 200);
    });
    r.on("timeout", () => r.destroy());
    r.on("error", () => ok(false));
    r.end();
  });
}

/** Starts the engine, and comes back when it answers. */
export async function startEngine(env: NodeJS.ProcessEnv): Promise<ChildProcess> {
  const p = spawn("dockerd", ["--host", `unix://${ENGINE_SOCKET}`, "--log-level", "warn"], {
    env: await engineEnv(env),
    stdio: ["ignore", "inherit", "inherit"],
  });
  let gone: string | null = null;
  p.on("error", (e) => (gone = e.message));
  p.on("exit", (code, sig) => (gone ??= `exit ${code ?? sig}`));
  const end = Date.now() + START_MS;
  while (!(await ping())) {
    if (gone !== null) throw new Error(`the Docker engine did not start: ${gone}`);
    if (Date.now() > end) throw new Error("the Docker engine did not answer in time");
    await new Promise((ok) => setTimeout(ok, 100));
  }
  return p;
}
