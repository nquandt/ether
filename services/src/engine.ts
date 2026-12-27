// The Docker engine of the services VM. Its downloads (image layers, the
// packages of a build) go through the VM's egress proxy, with the package
// rules of the thread; the VM has no other way out.

import { spawn } from "node:child_process";
import type { ChildProcess } from "node:child_process";
import { lookup } from "node:dns/promises";
import { existsSync, mkdirSync, readFileSync, renameSync, writeFileSync } from "node:fs";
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

/**
 * After a sleep of this VM each container runs again that ran before it, as
 * the thread left it: an agent does not know that its database slept. The
 * engine itself starts only the ones with a restart policy.
 */
export async function keepRunning(file: string, log: (s: string) => void): Promise<{ end: () => void }> {
  const call = (method: string, path: string): Promise<string> =>
    new Promise((ok, fail) => {
      const r = request({ socketPath: ENGINE_SOCKET, method, path }, (res) => {
        let t = "";
        res.setEncoding("utf8");
        res.on("data", (s: string) => (t += s));
        res.on("end", () => ((res.statusCode ?? 0) < 400 ? ok(t) : fail(new Error(t))));
      });
      r.on("error", fail);
      r.end();
    });
  const was = existsSync(file) ? (JSON.parse(readFileSync(file, "utf8")) as string[]) : [];
  const gone = (await Promise.allSettled(was.map((id) => call("POST", `/containers/${id}/start`)))).filter((r) => r.status === "rejected");
  for (const g of gone) log(`a container did not start again: ${(g.reason as Error).message.trim()}`);

  let ended = false;
  let busy: Promise<void> = Promise.resolve();
  const save = (): void => {
    busy = busy.then(async () => {
      const all = JSON.parse(await call("GET", "/containers/json")) as { Id: string }[];
      // The end of this VM stops them all: that is not what the agent did.
      if (ended) return;
      writeFileSync(`${file}.new`, JSON.stringify(all.map((c) => c.Id)));
      renameSync(`${file}.new`, file);
    }).catch((e: Error) => log(e.message));
  };
  const filters = encodeURIComponent(JSON.stringify({ type: ["container"], event: ["start", "die", "destroy"] }));
  const events = request({ socketPath: ENGINE_SOCKET, path: `/events?filters=${filters}` }, (res) => {
    save();
    res.on("data", save);
    res.on("error", () => {});
  });
  events.on("error", () => {});
  events.end();
  return {
    end: () => {
      ended = true;
      events.destroy();
    },
  };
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
  // A build step asks for these by itself (`RUN --network=host`), past the broker.
  mkdirSync("/etc/docker", { recursive: true });
  writeFileSync("/etc/docker/daemon.json", JSON.stringify({ builder: { entitlements: { "network-host": false, "security-insecure": false } } }));
  // A port that the engine picks is open in the sandbox too, under the same
  // number: not one that the sandbox gives to its own connections.
  writeFileSync("/proc/sys/net/ipv4/ip_local_port_range", "24000 31999");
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
