// The broker: the only way from the sandbox to the Docker engine. The VM
// is the wall around the engine; the broker keeps an agent, and what it runs,
// from the VM itself: no privileged container, no path, namespace or device
// of the VM. The rules name what is permitted, so a field that a later engine
// adds is refused until somebody looks at it.
//
// It also answers four calls of its own, for the sandbox's side
// (runner/src/docker.ts):
//
//   GET  /ether/ports                    the published ports and the names
//   POST /ether/connect?port=            a stream to a published port, or
//        /ether/connect?container=&port=   to a port of a container (`Upgrade`)
//   PUT  /ether/mounts/<id>              the files of a small bind mount

import { closeSync, constants, existsSync, fchmodSync, fstatSync, ftruncateSync, lstatSync, mkdirSync, openSync, readdirSync, readFileSync, rmSync, statSync, symlinkSync, unlinkSync, writeFileSync } from "node:fs";
import { request } from "node:http";
import type { Server } from "node:http";
import { connect } from "node:net";
import type { Socket } from "node:net";
import { totalmem } from "node:os";
import { join, posix } from "node:path";

import { gate, readJson, Refusal } from "../../runner/src/gate.ts";
import type { Ask, Verdict } from "../../runner/src/gate.ts";
import { hostNames, httpPort } from "../../runner/src/names.ts";

type Obj = Record<string, unknown>;

/** Where the engine's own socket is, as a Compose file or Testcontainers names it. */
const SOCKETS = new Set(["/var/run/docker.sock", "/run/docker.sock"]);
/** One upload of files: 10 MB of content in base64, and the paths. */
const UPLOAD_MAX = 16 * 1024 * 1024;
/** An upload that no container uses goes away after this. */
const UNUSED_MS = 10 * 60_000;
const ID = /^[0-9a-f]{16}$/;
/** The most processes of a container that gives no number. */
const PIDS = 8192;

export interface BrokerOptions {
  /** The engine's socket. */
  engine: string;
  /** The folder of the copied files. */
  mounts: string;
  /** The socket that this broker also listens at: what a container gets in place of the engine's. */
  scoped: string;
  /** The most memory of one container. */
  memory?: number;
}

const no = (why: string): never => {
  throw new Refusal(403, `Ether: ${why}`);
};

const isObj = (v: unknown): v is Obj => typeof v === "object" && v !== null && !Array.isArray(v);

/** Not given, or what a client sends for "not given". */
function unset(v: unknown): boolean {
  return v === undefined || v === null || v === "" || v === false || v === 0 || (typeof v === "object" && Object.keys(v as object).length === 0);
}

/**
 * The object with the names of `known` in their own case. The engine takes a
 * field name in any case, and the last of two: so two are refused here, and
 * a letter that it could fold to an ASCII one.
 */
export function fold(o: unknown, known: string[], what: string): Obj {
  if (unset(o)) return {};
  if (!isObj(o)) throw new Refusal(400, `${what} is not an object`);
  const names = new Map(known.map((k) => [k.toLowerCase(), k]));
  const out = new Map<string, unknown>();
  const seen = new Set<string>();
  for (const [k, v] of Object.entries(o)) {
    const l = k.toLowerCase();
    if (/[^\x20-\x7e]/.test(k) || seen.has(l)) throw new Refusal(400, `the field "${k}" in ${what} is not valid`);
    seen.add(l);
    out.set(names.get(l) ?? k, v);
  }
  return Object.fromEntries(out);
}

/** Fields of `HostConfig` that act in the container only, or that the engine checks. */
const FREE = [
  "ContainerIDFile", "PortBindings", "RestartPolicy", "AutoRemove", "VolumesFrom", "ConsoleSize", "Annotations", "CapDrop",
  "Dns", "DnsOptions", "DnsSearch", "ExtraHosts", "GroupAdd", "Cgroup", "Links", "OomScoreAdj", "PublishAllPorts", "ReadonlyRootfs",
  "StorageOpt", "Tmpfs", "ShmSize", "Sysctls", "Isolation", "CpuShares", "NanoCpus", "BlkioWeight", "CpuPeriod", "CpuQuota",
  "CpusetCpus", "CpusetMems", "KernelMemory", "KernelMemoryTCP", "MemoryReservation", "MemorySwappiness", "Ulimits", "CpuCount",
  "CpuPercent", "IOMaximumIOps", "IOMaximumBandwidth", "Init",
];
/** Fields with a rule in `host`. */
const RULED = ["LogConfig", "Binds", "Mounts", "NetworkMode", "PidMode", "IpcMode", "UTSMode", "UsernsMode", "CgroupnsMode", "CapAdd", "SecurityOpt", "Runtime", "VolumeDriver", "Memory", "MemorySwap", "PidsLimit"];
/** Fields that must not be set, and what to tell. */
const NEVER: Record<string, string> = {
  Privileged: "privileged containers are not permitted",
  Devices: "devices are not permitted",
  DeviceRequests: "devices (GPUs) are not permitted",
  DeviceCgroupRules: "device rules are not permitted",
  CgroupParent: "a cgroup parent is not permitted",
  OomKillDisable: "OomKillDisable is not permitted",
  BlkioWeightDevice: "devices are not permitted",
  BlkioDeviceReadBps: "devices are not permitted",
  BlkioDeviceWriteBps: "devices are not permitted",
  BlkioDeviceReadIOps: "devices are not permitted",
  BlkioDeviceWriteIOps: "devices are not permitted",
  CpuRealtimePeriod: "real-time CPU limits are not permitted",
  CpuRealtimeRuntime: "real-time CPU limits are not permitted",
};
const HOST = [...FREE, ...RULED, ...Object.keys(NEVER), "MaskedPaths", "ReadonlyPaths"];
/** What each container has. A file that drops all and adds some of these back is fine. */
const CAPS = new Set(["CHOWN", "DAC_OVERRIDE", "FSETID", "FOWNER", "MKNOD", "NET_RAW", "SETGID", "SETUID", "SETFCAP", "SETPCAP", "NET_BIND_SERVICE", "SYS_CHROOT", "KILL", "AUDIT_WRITE"]);
const MODES: Record<string, RegExp> = {
  PidMode: /^(container:.+)?$/,
  IpcMode: /^(none|private|shareable|container:.+)?$/,
  UTSMode: /^$/,
  UsernsMode: /^$/,
  CgroupnsMode: /^(private)?$/,
};
const NET_OPTIONS = new Set(["com.docker.network.driver.mtu", "com.docker.network.bridge.enable_icc", "com.docker.network.container_iface_prefix"]);
/** The parts of the API that an agent may use. */
const AREAS = new Set(["_ping", "version", "info", "events", "auth", "system", "containers", "exec", "images", "commit", "build", "session", "grpc", "networks", "volumes", "distribution"]);

/**
 * What an agent may do with one container. The engine takes a name with
 * slashes too (`web/db`, by a link), so a path of another shape is refused:
 * the rules below must see the same action as the engine.
 */
const CONTAINER = new Set(["json", "top", "logs", "changes", "stats", "attach", "export", "archive", "start", "stop", "restart", "kill", "pause", "unpause", "wait", "resize", "rename", "exec", "update"]);
/** Drivers that keep the log in the VM; others dial, or read files. */
const LOGS = new Set(["json-file", "local", "none"]);

export class Broker {
  private readonly o: BrokerOptions;
  private readonly memory: number;

  constructor(o: BrokerOptions) {
    this.o = o;
    this.memory = o.memory ?? Math.floor(totalmem() * 0.75);
  }

  server(): Server {
    return gate({ connect: () => this.dial({ path: this.o.engine }), look: (a) => this.look(a) });
  }

  private dial(to: { path: string } | { host: string; port: number }): Promise<Socket> {
    return new Promise((ok, fail) => {
      const s = connect({ ...to, allowHalfOpen: true }, () => {
        s.off("error", fail);
        ok(s);
      });
      s.once("error", fail);
    });
  }

  /** A call to the engine; null: it has no such thing. */
  async engine(method: string, path: string): Promise<unknown> {
    return new Promise((ok, fail) => {
      const r = request({ socketPath: this.o.engine, method, path }, (res) => {
        let t = "";
        res.setEncoding("utf8");
        res.on("data", (s: string) => (t += s));
        res.on("error", fail);
        res.on("end", () => {
          const code = res.statusCode ?? 0;
          if (code === 404) return ok(null);
          if (code >= 400) return fail(new Error(`the engine answered ${code}: ${t.slice(0, 500)}`));
          ok(t ? JSON.parse(t) : {});
        });
      });
      r.on("error", fail);
      r.end();
    });
  }

  async look(a: Ask): Promise<Verdict> {
    const [, area = "", ref = "", act = "", ...more] = a.path.split("/");
    if (area === "ether") return this.own(a, ref, act);
    if (!AREAS.has(area)) no(`/${area} is not available in a sandbox`);
    // The engine reads options from such a body as from the query.
    if (/form/i.test(a.type)) no("a form is not a request of the Docker API");
    if (area === "containers" && a.path.split("/").length > 3 && !(CONTAINER.has(act) && more.length === 0) && !(act === "attach" && more.join("/") === "ws")) {
      no(`the path ${a.path} is not available in a sandbox`);
    }
    const post = a.method === "POST";
    if (a.path === "/containers/create" && post) return { json: await this.create(await a.json()) };
    if (area === "containers" && act === "update" && post) return { json: this.host(await a.json(), "the update") };
    if (area === "containers" && act === "exec" && post) {
      const b = fold(await a.json(), ["Privileged"], "the exec");
      if (!unset(b.Privileged)) no("a privileged exec is not permitted");
      return { json: b };
    }
    if (a.path === "/volumes/create" && post) {
      const b = fold(await a.json(), ["Driver", "DriverOpts", "ClusterVolumeSpec"], "the volume");
      this.volume(b.Driver, b.DriverOpts);
      if (!unset(b.ClusterVolumeSpec)) no("cluster volumes are not permitted");
      return { json: b };
    }
    if (a.path === "/networks/create" && post) return { json: this.network(await a.json()) };
    if (area === "build" && post && !ref) {
      // Go reads the first value of a name; here no value may be wrong.
      if (a.query.getAll("networkmode").some((v) => v !== "" && v !== "default" && v !== "none" && v !== "bridge")) no("a build uses the default network only");
      if (a.query.getAll("allow").some(Boolean)) no("a build entitlement is not permitted");
      if (a.query.getAll("cgroupparent").some(Boolean)) no("a cgroup parent is not permitted");
    }
    return undefined;
  }

  /** The rules of `HostConfig`, and of an update, which has the same fields. */
  host(from: unknown, what: string): Obj {
    const h = fold(from, HOST, what);
    for (const [k, v] of Object.entries(h)) {
      if (k in NEVER && !unset(v)) no(NEVER[k]);
      if (!HOST.includes(k) && !unset(v)) no(`the option ${k} is not known`);
      if (k in MODES && !(unset(v) || (typeof v === "string" && MODES[k].test(v)))) no(`${k} "${String(v)}" is not permitted`);
    }
    // An empty list takes the engine's protection away.
    if ((h.MaskedPaths ?? null) !== null || (h.ReadonlyPaths ?? null) !== null) no("a change of the masked paths is not permitted");
    for (const c of list(h.CapAdd, "CapAdd")) {
      if (!CAPS.has(String(c).toUpperCase().replace(/^CAP_/, ""))) no(`the capability ${String(c)} is not permitted`);
    }
    for (const s of list(h.SecurityOpt, "SecurityOpt")) {
      if (!/^(no-new-privileges([:=](true|false))?|label[:=].*)$/.test(String(s))) no(`the security option "${String(s).slice(0, 80)}" is not permitted`);
    }
    const log = fold(h.LogConfig, ["Type"], "LogConfig").Type;
    if (!unset(log) && !LOGS.has(String(log))) no(`the log driver "${String(log)}" is not permitted`);
    // For an update, a value that is not positive takes the limit away.
    if ((h.PidsLimit ?? null) !== null && !(Number(h.PidsLimit) > 0)) h.PidsLimit = PIDS;
    if (!unset(h.Runtime) && h.Runtime !== "runc") no("another runtime is not permitted");
    this.volume(h.VolumeDriver, null);
    if ("Memory" in h && !unset(h.Memory)) h.Memory = Math.min(Number(h.Memory), this.memory);
    if (Number(h.MemorySwap) > 0) h.MemorySwap = Math.max(Math.min(Number(h.MemorySwap), 2 * this.memory), Number(h.Memory) || 0);
    return h;
  }

  private volume(driver: unknown, options: unknown): void {
    if (!unset(driver) && driver !== "local") no(`the volume driver "${String(driver)}" is not permitted`);
    if (!unset(options)) no("options of a volume driver are not permitted; use a volume with no options");
  }

  private network(from: unknown): Obj {
    const b = fold(from, ["Driver", "Options", "ConfigFrom", "ConfigOnly", "Ingress", "IPAM", "Scope"], "the network");
    if (!unset(b.Driver) && b.Driver !== "bridge") no(`the network driver "${String(b.Driver)}" is not permitted`);
    if (![b.ConfigFrom, b.ConfigOnly, b.Ingress].every(unset) || (!unset(b.Scope) && b.Scope !== "local")) no("this kind of network is not permitted");
    for (const k of Object.keys(isObj(b.Options) ? b.Options : {})) if (!NET_OPTIONS.has(k)) no(`the network option ${k} is not permitted`);
    const ipam = fold(b.IPAM, ["Driver", "Options"], "IPAM");
    if ((!unset(ipam.Driver) && ipam.Driver !== "default") || !unset(ipam.Options)) no("this IPAM driver is not permitted");
    return b;
  }

  /** The network of the VM itself has more than one name: the engine knows them. */
  private async notHost(name: string): Promise<void> {
    if (["", "default", "bridge", "none"].includes(name) || name.startsWith("container:")) return;
    const n = name === "host" ? { Driver: "host" } : ((await this.engine("GET", `/networks/${encodeURIComponent(name)}`)) as { Driver?: string } | null);
    if (n?.Driver === "host") no("the network of the host is not permitted; publish a port with -p");
  }

  private async create(from: unknown): Promise<Obj> {
    const b = fold(from, ["HostConfig", "NetworkingConfig"], "the container");
    const h = this.host(b.HostConfig, "HostConfig");
    if (unset(h.Memory)) h.Memory = this.memory;
    h.PidsLimit ??= PIDS;
    const mode = unset(h.NetworkMode) ? "" : String(h.NetworkMode);
    await this.notHost(mode);
    const net = fold(b.NetworkingConfig, ["EndpointsConfig"], "NetworkingConfig");
    for (const n of Object.keys(isObj(net.EndpointsConfig) ? net.EndpointsConfig : {})) await this.notHost(n);
    h.Binds = list(h.Binds, "Binds").map((v) => {
      const s = String(v);
      if (/^[a-zA-Z0-9][\w.-]*:\//.test(s)) return s;
      const at = s.indexOf(":");
      return at < 0 ? no(`the mount "${s}" is not valid`) : this.source(s.slice(0, at)) + s.slice(at);
    });
    h.Mounts = list(h.Mounts, "Mounts").map((v) => {
      const m = fold(v, ["Type", "Source", "VolumeOptions", "BindOptions"], "a mount");
      if (m.Type === "bind") return { ...m, Source: this.source(String(m.Source)) };
      if (m.Type !== "volume" && m.Type !== "tmpfs" && m.Type !== "image") no(`a mount of the type "${String(m.Type)}" is not permitted`);
      const d = fold(fold(m.VolumeOptions, ["DriverConfig"], "VolumeOptions").DriverConfig, ["Name", "Options"], "DriverConfig");
      this.volume(d.Name, d.Options);
      return m;
    });
    return { ...b, HostConfig: h, NetworkingConfig: net };
  }

  /** The source of a bind: only files that came through `/ether/mounts`, and this broker's own socket. */
  private source(path: string): string {
    if (SOCKETS.has(path)) return this.o.scoped;
    const [id, ...rest] = path.startsWith("/ether/mounts/") ? path.slice(14).split("/") : [];
    if (!id || !ID.test(id) || rest.length !== 1 || rest[0] !== "f") no(`a mount of the path "${path}" is not permitted here`);
    const is = lstatSync(join(this.o.mounts, id!, "f"), { throwIfNoEntry: false });
    if (!is) throw new Refusal(404, "the files of this mount are not there");
    // The engine would follow a link to a path of the VM.
    if (!is.isFile() && !is.isDirectory()) no("a mount is a file or a folder");
    return posix.join(this.o.mounts, id!, "f");
  }

  // The calls of the sandbox's side.

  private async own(a: Ask, what: string, id: string): Promise<Verdict> {
    if (what === "ports" && a.method === "GET") return { answer: await this.ports() };
    if (what === "connect" && a.upgrade) {
      const port = Number(a.query.get("port"));
      const c = a.query.get("container");
      const all = await this.running();
      if (c === null) {
        if (!all.some((r) => r.ports.some((p) => p.public === port))) throw new Refusal(404, "no container publishes this port");
        return { stream: await this.dial({ host: "127.0.0.1", port }) };
      }
      const ip = all.find((r) => r.id === c)?.ip;
      if (!ip || !(port > 0 && port < 65536)) throw new Refusal(404, "this container does not run");
      return { stream: await this.dial({ host: ip, port }) };
    }
    if (what === "mounts" && a.method === "PUT" && ID.test(id)) {
      const b = await readJson(a.body as AsyncIterable<Buffer>, UPLOAD_MAX);
      if (!existsSync(join(this.o.mounts, id))) await this.sweep();
      store(join(this.o.mounts, id), b as unknown as Upload);
      return { answer: {} };
    }
    throw new Refusal(404, "no such call");
  }

  private async running(): Promise<Running[]> {
    const all = (await this.engine("GET", "/containers/json")) as Listed[];
    return all.map((c) => ({
      id: c.Id,
      names: (c.Names ?? []).map((n) => n.slice(1)).filter((n) => !n.includes("/")),
      labels: c.Labels ?? {},
      ports: (c.Ports ?? []).filter((p) => p.Type === "tcp").map((p) => ({ private: p.PrivatePort, public: p.PublicPort ?? null })),
      ip: Object.values(c.NetworkSettings?.Networks ?? {}).map((n) => n.IPAddress).find(Boolean) ?? null,
    }));
  }

  async ports(): Promise<Ports> {
    const all = await this.running();
    const names: Ports["names"] = {};
    for (const c of all) {
      if (!c.ip) continue;
      const port = httpPort(c.labels, c.ports.map((p) => p.private));
      for (const n of c.names.flatMap((n) => hostNames(n, c.labels))) names[n] ??= { container: c.id, port };
    }
    return { ports: [...new Set(all.flatMap((c) => c.ports.map((p) => p.public)).filter((p) => p !== null))].sort((a, b) => a - b), names };
  }

  /** Removes the uploads that no container uses. */
  private async sweep(): Promise<void> {
    mkdirSync(this.o.mounts, { recursive: true });
    const all = (await this.engine("GET", "/containers/json?all=true")) as Listed[];
    const used = new Set(all.flatMap((c) => c.Mounts ?? []).map((m) => m.Source ?? ""));
    for (const id of readdirSync(this.o.mounts)) {
      const d = join(this.o.mounts, id);
      if (!used.has(posix.join(this.o.mounts, id, "f")) && Date.now() - statSync(d).mtimeMs > UNUSED_MS) rmSync(d, { recursive: true, force: true });
    }
  }
}

interface Listed {
  Id: string;
  Names?: string[];
  Labels?: Record<string, string>;
  Ports?: { PrivatePort: number; PublicPort?: number; Type: string }[];
  NetworkSettings?: { Networks?: Record<string, { IPAddress?: string }> };
  Mounts?: { Source?: string }[];
}

interface Running {
  id: string;
  names: string[];
  labels: Record<string, string>;
  ports: { private: number; public: number | null }[];
  ip: string | null;
}

/** The answer of `GET /ether/ports`. */
export interface Ports {
  /** Published TCP ports. */
  ports: number[];
  /** `web.shop.ether.test`: the container and its web port. */
  names: Record<string, { container: string; port: number }>;
}

function list(v: unknown, what: string): unknown[] {
  if (v === undefined || v === null) return [];
  if (!Array.isArray(v)) throw new Refusal(400, `${what} is not a list`);
  return v;
}

/** The files of a mount. The first entry is the file or the folder itself, with the path "". */
export interface Upload {
  /** Of all the rest. The same again changes nothing: a container may have written to its copy. */
  hash: string;
  entries: { path: string; mode: number; dir?: boolean; link?: string; data?: string }[];
}

/**
 * Writes the files over the ones that are there: a mount of one file is
 * that file, so a new one in its place would not show in the container. A
 * container can write there too, and must not lead this program out of the
 * folder by a link, or to a device by a node that it made: each step is from
 * an open folder and follows no link, and only a file gets content.
 */
export function store(dir: string, up: Upload): void {
  const mark = `${dir}/hash`;
  if (typeof up?.hash !== "string" || !Array.isArray(up.entries)) throw new Refusal(400, "the files are not valid");
  if (existsSync(mark) && readFileSync(mark, "utf8") === up.hash) return;
  mkdirSync(dir, { recursive: true, mode: 0o711 });
  const flags = constants.O_DIRECTORY | constants.O_NOFOLLOW;
  for (const e of up.entries) {
    const parts = e.path === "" ? [] : String(e.path).split("/");
    if (parts.some((p) => p === "" || p === "." || p === ".." || p.includes("\0"))) throw new Refusal(400, "a path is not valid");
    if (e.link !== undefined && parts.length === 0) throw new Refusal(400, "a mount is a file or a folder");
    const steps = ["f", ...parts];
    const last = steps.pop()!;
    let fd = openSync(dir, flags);
    try {
      for (const s of steps) {
        const next = openSync(`/proc/self/fd/${fd}/${s}`, flags);
        closeSync(fd);
        fd = next;
      }
      const at = `/proc/self/fd/${fd}/${last}`;
      const was = lstatSync(at, { throwIfNoEntry: false });
      if (was && (e.dir ? !was.isDirectory() : !was.isFile() || e.link !== undefined)) {
        if (was.isDirectory()) throw new Refusal(409, `"${e.path}" was a folder and is a file now: create the container again`);
        unlinkSync(at);
      }
      if (e.link !== undefined) {
        symlinkSync(e.link, at);
        continue;
      }
      if (e.dir && !was?.isDirectory()) mkdirSync(at);
      const f = openSync(at, e.dir ? flags : constants.O_WRONLY | constants.O_CREAT | constants.O_NOFOLLOW | constants.O_NONBLOCK);
      try {
        // Looked at again: a container can change it after the look above.
        if (!e.dir && !fstatSync(f).isFile()) throw new Refusal(409, `"${e.path}" is not a file`);
        if (!e.dir) ftruncateSync(f);
        if (!e.dir) writeFileSync(f, Buffer.from(e.data ?? "", "base64"));
        fchmodSync(f, e.mode & 0o777);
      } finally {
        closeSync(f);
      }
    } finally {
      closeSync(fd);
    }
  }
  writeFileSync(mark, up.hash);
}
