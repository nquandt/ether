// The Docker socket of the sandbox. The engine runs in the services VM of
// this sandbox, which the node starts at the first connection: each request
// is one stream to the node (`/docker`, see stream.ts), which the node joins
// with the broker in that VM (services/src/broker.ts).
//
// The engine is on another machine, and `docker` and Compose expect it on
// this one. So this side:
//
// - copies the files of a small bind mount to that VM, and makes a volume in
//   place of an empty folder (a database's data). The project's folder is not
//   shared: the agent is told what to do in place of it.
// - listens at `localhost:<port>` for each port that a container publishes.
// - serves the web ports at HTTPS names (router.ts).
//
// The rules that protect the VM are not here: the agent may change what runs
// in its sandbox.

import { createHash, randomBytes } from "node:crypto";
import { existsSync, lstatSync, mkdirSync, readdirSync, readFileSync, readlinkSync, realpathSync, rmSync, statSync, writeFileSync } from "node:fs";
import { request } from "node:http";
import { createServer } from "node:net";
import type { Server } from "node:net";
import { basename, dirname, join, posix } from "node:path";
import type { Duplex } from "node:stream";

import type { Ports, Upload } from "../../services/src/broker.ts";
import { gate, Refusal } from "./gate.ts";
import type { Ask, Verdict } from "./gate.ts";
import type { Router } from "./router.ts";
import { dial, join as joined } from "./stream.ts";
import type { Way } from "./stream.ts";

/** The first connection can wait for the image of the services VM, and for its engine. */
const START_MS = 10 * 60_000;
/** The largest bind mount. */
export const MOUNT_BYTES = 10 * 1024 * 1024;
export const MOUNT_FILES = 1000;
/** Names the copied files of a container: `{"<id>": "<path in the sandbox>"}`. */
const COPIES = "ether.copies";
const SOCKETS = new Set(["/var/run/docker.sock", "/run/docker.sock"]);

/** What the programs of the agent need to find the containers. */
export const DOCKER_ENV: Record<string, string> = {
  TESTCONTAINERS_HOST_OVERRIDE: "localhost",
  TESTCONTAINERS_RYUK_CONTAINER_PRIVILEGED: "false",
};

/** For the agent: what is different from Docker on a usual computer. */
export const DOCKER_NOTE = `Docker works in this sandbox: \`docker\`, \`docker compose\` and \`docker build\`. The engine runs in a separate VM that starts at the first use, so the first command can take some seconds.
- A published port is at localhost:<port>. A web port is also at https://<container>.ether.test, and with Compose at https://<service>.<project>.ether.test. The label ether.port sets the port of that name.
- The project's folder cannot be a mount. Put the code in an image (\`docker build\`, \`docker compose up --build\`), or run the program in the sandbox and only its services, such as a database, in containers.
- A small mount, such as a configuration file, is a copy: restart the container after a change. An empty folder becomes a volume.
- The build context goes to the other VM: keep it small with a .dockerignore file (node_modules, target, .git).
- A container cannot connect to a program that runs in the sandbox. Privileged containers, host networking and devices are not permitted.`;

export interface DoorOptions {
  /** The folders of the project: never a mount. */
  project: () => string[];
  /** Serves the names; none: only ports. */
  router?: Router;
  /** Where the ports are kept, for the next run in this sandbox. */
  state?: string;
  log?: (s: string) => void;
  connect?: () => Promise<Duplex>;
}

export class DockerDoor {
  private readonly o: DoorOptions;
  private readonly connect: () => Promise<Duplex>;
  private readonly servers: Server[] = [];
  private readonly ports = new Map<number, Server[]>();
  private syncing: Promise<void> = Promise.resolve();

  constructor(way: Way, o: DoorOptions) {
    this.o = o;
    this.connect =
      o.connect ??
      (() =>
        dial(way, "/docker", START_MS).catch((e: Error) => {
          throw new Refusal(503, `Docker in this sandbox: ${e.message}`);
        }));
  }

  /** Listens at a socket file, or at a loopback port (0: any). Gives the port, or 0. */
  async listen(at: string | number): Promise<number> {
    if (typeof at === "string") {
      mkdirSync(dirname(at), { recursive: true });
      rmSync(at, { force: true });
    }
    const s = gate({ connect: this.connect, look: (a) => this.look(a), after: (a, code) => this.after(a, code), closed: () => void this.sync().catch(() => {}) });
    await new Promise<void>((ok, fail) => {
      s.once("error", fail);
      if (typeof at === "string") s.listen(at, ok);
      else s.listen(at, "127.0.0.1", ok);
    });
    this.servers.push(s);
    // The containers of an earlier run in this sandbox: the services VM
    // sleeps, and the first connection to a port wakes it.
    const kept = this.o.state && existsSync(this.o.state) ? (JSON.parse(readFileSync(this.o.state, "utf8")) as Ports) : null;
    if (kept) await this.apply(kept);
    const a = s.address();
    return typeof a === "object" && a ? a.port : 0;
  }

  close(): void {
    for (const s of [...this.servers, ...[...this.ports.values()].flat()]) s.close();
    this.o.router?.close();
  }

  // Requests.

  private async look(a: Ask): Promise<Verdict> {
    const [, area, ref, act] = a.path.split("/");
    if (area === "ether") throw new Refusal(404, "no such call");
    if (a.path === "/containers/create" && a.method === "POST") return this.create(await a.json());
    // A changed file shows in the container after a restart, as with a real mount.
    if (area === "containers" && a.method === "POST" && (act === "start" || act === "restart")) await this.again(ref);
    return undefined;
  }

  /** The client hears that a container started when its ports are open here. */
  private async after(a: Ask, code: number): Promise<void> {
    const [, area, ref, act = ""] = a.path.split("/");
    if (code >= 400 || area !== "containers" || a.method === "GET" || a.method === "HEAD") return;
    if (a.method !== "DELETE" && ref !== "prune" && !["start", "restart", "stop", "kill", "pause", "unpause", "rename", "wait"].includes(act)) return;
    const taken = await this.sync();
    if ((act === "start" || act === "restart") && taken.length) {
      await this.call("POST", `/containers/${encodeURIComponent(ref)}/kill`).catch(() => {});
      throw new Refusal(500, `Ports are not available: a program in this sandbox already listens at ${taken.map((p) => `127.0.0.1:${p}`).join(", ")}`);
    }
  }

  private async create(b: Record<string, unknown> | null): Promise<Verdict> {
    if (!b) return undefined;
    const h = (b.HostConfig ?? {}) as { Binds?: string[] | null; Mounts?: Mount[] | null; PortBindings?: Record<string, unknown> | null };
    const copies: Record<string, string> = {};
    const tell: string[] = [];
    const one = async (path: string, make: boolean): Promise<{ type: "bind" | "volume"; source: string }> => {
      const p = this.plan(path, make);
      if (p.kind === "socket") return { type: "bind", source: path };
      if (p.kind === "volume") {
        tell.push(`${path} is the volume ${p.name} in this sandbox: its files are not in the folder. To delete the data: docker volume rm ${p.name}`);
        return { type: "volume", source: p.name };
      }
      const id = randomBytes(8).toString("hex");
      await this.upload(id, p.files);
      copies[id] = path;
      tell.push(`the container has a copy of ${path}: a change on one side does not show on the other. A restart of the container copies the files again`);
      return { type: "bind", source: `/ether/mounts/${id}/f` };
    };
    if (Array.isArray(h.Binds)) {
      for (const [i, v] of h.Binds.entries()) {
        const m = /^(\/[^:]*):([^:]+)(?::(.*))?$/.exec(String(v));
        if (!m) continue;
        const r = await one(m[1], true);
        h.Binds[i] = `${r.source}:${m[2]}${(m[3] ?? "").split(",").includes("ro") ? ":ro" : ""}`;
      }
    }
    if (Array.isArray(h.Mounts)) {
      for (const [i, m] of h.Mounts.entries()) {
        if (m?.Type !== "bind" || typeof m.Source !== "string") continue;
        const r = await one(m.Source, m.BindOptions?.CreateMountpoint === true);
        h.Mounts[i] = { Type: r.type, Source: r.source, Target: m.Target, ReadOnly: m.ReadOnly };
      }
    }
    const udp = Object.keys(h.PortBindings ?? {}).filter((p) => p.endsWith("/udp"));
    if (udp.length) tell.push(`${udp.join(", ")}: a UDP port is not reachable from the sandbox, only from other containers`);
    if (Object.keys(copies).length) b.Labels = { ...(b.Labels as object | null), [COPIES]: JSON.stringify(copies) };
    return {
      json: b,
      reply: (r) => {
        // The VM has no swap, so the engine's warning about it is on every container and says nothing.
        const own = ((r.Warnings as string[] | null) ?? []).filter((w) => !/swap limit/.test(w));
        r.Warnings = [...own, ...tell.map((t) => `Ether: ${t}`)];
      },
    };
  }

  /** What a mount of `path` becomes. `make`: a path that is not there is a new folder. */
  private plan(path: string, make: boolean): { kind: "socket" } | { kind: "volume"; name: string } | { kind: "copy"; files: Upload } {
    if (SOCKETS.has(path)) return { kind: "socket" };
    const clean = posix.normalize(path).replace(/(.)\/$/, "$1");
    if (/^\/(proc|sys|dev)(\/|$)/.test(clean)) throw new Refusal(403, `Ether: a mount of ${path} is not possible: the containers run on another machine`);
    if (!existsSync(path)) {
      if (!make) throw new Refusal(400, `invalid mount config for type "bind": bind source path does not exist: ${path}`);
      return { kind: "volume", name: volumeOf(clean) };
    }
    const real = realpathSync(path);
    if (statSync(real).isDirectory()) {
      const inside = this.o.project().some((d) => existsSync(d) && within(realpathSync(d), real));
      if (inside) {
        throw new Refusal(
          403,
          `Ether: a mount of the project folder (${path}) is not possible: the containers run on another machine. Copy the code into an image (docker build), or run this program in the sandbox and only its services (a database) in Docker`,
        );
      }
      if (!readdirSync(real).length) return { kind: "volume", name: volumeOf(clean) };
    }
    return { kind: "copy", files: collect(real, path) };
  }

  private async upload(id: string, files: Upload): Promise<void> {
    await this.call("PUT", `/ether/mounts/${id}`, files);
  }

  /** Copies the files of a container again. */
  private async again(ref: string): Promise<void> {
    const c = (await this.call("GET", `/containers/${encodeURIComponent(ref)}/json`).catch(() => null)) as { Config?: { Labels?: Record<string, string> } } | null;
    const said = c?.Config?.Labels?.[COPIES];
    if (!said) return;
    for (const [id, path] of Object.entries(JSON.parse(said) as Record<string, string>)) {
      // A file that is not there any more: the container keeps its copy.
      if (existsSync(path)) await this.upload(id, collect(realpathSync(path), path));
    }
  }

  // Ports and names.

  /** Opens and closes ports as the containers have them now; gives the ones that another program holds. */
  private sync(): Promise<number[]> {
    const r = this.syncing.then(async () => this.apply((await this.call("GET", "/ether/ports")) as Ports));
    this.syncing = r.then(
      () => {},
      () => {},
    );
    return r;
  }

  private async apply(now: Ports): Promise<number[]> {
    if (this.o.state) writeFileSync(this.o.state, JSON.stringify(now));
    for (const [p, s] of this.ports) {
      if (now.ports.includes(p)) continue;
      for (const one of s) one.close();
      this.ports.delete(p);
    }
    const taken: number[] = [];
    for (const p of now.ports) {
      if (this.ports.has(p)) continue;
      const up = [await this.port(p, "127.0.0.1")];
      if (!up[0]) {
        taken.push(p);
        continue;
      }
      up.push(await this.port(p, "::1"));
      this.ports.set(p, up.filter((s) => s !== null));
    }
    await this.o.router?.serve(now.names, (container, port) => this.stream(`container=${container}&port=${port}`)).catch((e: Error) => this.o.log?.(`the names of the containers: ${e.message}`));
    return taken;
  }

  /** A listener for one port; null: not possible. */
  private port(port: number, host: string): Promise<Server | null> {
    const s = createServer({ allowHalfOpen: true, pauseOnConnect: true }, (c) => {
      c.on("error", () => c.destroy());
      c.setNoDelay(true);
      this.stream(`port=${port}`).then(
        (to) => (c.destroyed ? to.destroy() : joined(c, to)),
        () => {
          c.destroy();
          void this.sync().catch(() => {});
        },
      );
    });
    return new Promise((ok) => {
      s.once("error", () => ok(null));
      s.listen(port, host, () => ok(s));
    });
  }

  /** A stream to a container. */
  async stream(query: string): Promise<Duplex> {
    const s = await this.connect();
    return new Promise((ok, fail) => {
      const r = request({ method: "POST", path: `/ether/connect?${query}`, headers: { host: "docker", connection: "Upgrade", upgrade: "tcp" }, createConnection: () => s as never });
      r.on("upgrade", (_res, sock: Duplex, first) => {
        if (first.length) sock.unshift(first);
        ok(sock);
      });
      r.on("response", (res) => {
        res.resume();
        s.destroy();
        fail(new Error(`the port is not open (${res.statusCode})`));
      });
      r.on("error", fail);
      r.end();
    });
  }

  /** One call to the broker. */
  private async call(method: string, path: string, body?: unknown): Promise<unknown> {
    const s = await this.connect();
    const b = body === undefined ? null : Buffer.from(JSON.stringify(body));
    return new Promise((ok, fail) => {
      const r = request({ method, path, headers: { host: "docker", connection: "close", ...(b ? { "content-length": b.length } : {}) }, createConnection: () => s as never }, (res) => {
        let t = "";
        res.setEncoding("utf8");
        res.on("data", (x: string) => (t += x));
        res.on("error", fail);
        res.on("end", () => {
          const code = res.statusCode ?? 502;
          let v: unknown = null;
          try {
            v = t ? JSON.parse(t) : null;
          } catch {
            return fail(new Refusal(502, "the answer is not JSON"));
          }
          if (code < 400) ok(v);
          else fail(new Refusal(code, (v as { message?: string } | null)?.message ?? `the engine answered ${code}`));
        });
      });
      r.on("error", fail);
      r.end(b ?? undefined);
    });
  }
}

interface Mount {
  Type?: string;
  Source?: string;
  Target?: string;
  ReadOnly?: boolean;
  BindOptions?: { CreateMountpoint?: boolean };
}

/** Whether `dir` is `at`, or below it. */
function within(dir: string, at: string): boolean {
  return dir === at || at === "/" || dir.startsWith(`${at}/`);
}

/** The volume in place of an empty folder: the same for the same folder. */
export function volumeOf(path: string): string {
  const name = basename(path).replace(/[^a-zA-Z0-9]+/g, "-").replace(/^-/, "") || "data";
  return `ether-${name.slice(0, 40)}-${createHash("sha256").update(path).digest("hex").slice(0, 8)}`;
}

/** The files of a small mount; `named` is how the agent wrote it. */
export function collect(from: string, named = from): Upload {
  const entries: Upload["entries"] = [];
  let bytes = 0;
  const add = (at: string, path: string): void => {
    const st = path === "" ? statSync(at) : lstatSync(at);
    const mode = st.mode & 0o777;
    if (entries.length > MOUNT_FILES || (st.isFile() && (bytes += st.size) > MOUNT_BYTES)) {
      throw new Refusal(
        413,
        `Ether: the mount ${named} is too large: at most ${MOUNT_FILES} files and ${MOUNT_BYTES / 1024 / 1024} MB, because the files are copied to another machine. Copy them into an image (docker build), or use a named volume`,
      );
    }
    if (st.isSymbolicLink()) entries.push({ path, mode, link: readlinkSync(at) });
    else if (st.isFile()) entries.push({ path, mode, data: readFileSync(at).toString("base64") });
    else if (st.isDirectory()) {
      entries.push({ path, mode, dir: true });
      for (const n of readdirSync(at).sort()) add(join(at, n), path ? `${path}/${n}` : n);
    } else if (path === "") throw new Refusal(400, `Ether: ${named} is not a file and not a folder`);
  };
  add(from, "");
  return { hash: createHash("sha256").update(JSON.stringify(entries)).digest("hex"), entries };
}
