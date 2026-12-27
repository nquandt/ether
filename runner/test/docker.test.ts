import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { randomBytes } from "node:crypto";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, statSync, symlinkSync, writeFileSync } from "node:fs";
import { createServer, request } from "node:http";
import type { IncomingMessage } from "node:http";
import { connect, createServer as createTcp } from "node:net";
import type { AddressInfo, Socket } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import type { Duplex } from "node:stream";
import { after, before, test } from "node:test";

import { Broker, store } from "../../services/src/broker.ts";
import { collect, DockerDoor, MOUNT_FILES, volumeOf } from "../src/docker.ts";
import { pathOf } from "../src/gate.ts";
import { hostNames, httpPort } from "../src/names.ts";

const linux = process.platform === "linux" ? false : "the services VM runs Linux only";
const dir = mkdtempSync(join(tmpdir(), "ether-docker-"));
const sock = (n: string): string => (process.platform === "win32" ? `\\\\.\\pipe\\ether-${randomBytes(6).toString("hex")}-${n}` : join(dir, n));
const ENGINE = sock("engine");
const BROKER = sock("broker");

/** What reached the engine. */
const calls: { method: string; url: string; body: string; headers: IncomingMessage["headers"] }[] = [];
/** What it says is running. */
let running: unknown[] = [];

const engine = createServer((req, res) => {
  let body = "";
  req.on("data", (b: Buffer) => (body += b.toString()));
  req.on("end", () => {
    calls.push({ method: req.method!, url: req.url!, body, headers: req.headers });
    const say = (code: number, v?: unknown): void => {
      const t = v === undefined ? "" : JSON.stringify(v);
      res.writeHead(code, t ? { "Content-Type": "application/json" } : {}).end(t);
    };
    if (req.url!.includes("/containers/json")) return say(200, running);
    if (req.url!.includes("/containers/create")) return say(201, { Id: "c1", Warnings: null });
    if (req.url!.endsWith("/networks/0123456789ab")) return say(200, { Driver: "host" });
    if (req.url!.endsWith("c1/json")) return say(200, { Config: { Labels: labels } });
    if (req.url!.endsWith("/networks/shop")) return say(200, { Driver: "bridge" });
    if (/\/networks\/./.test(req.url!)) return say(404, { message: "no such network" });
    say(204);
  });
});
let labels: Record<string, string> = {};
// An attach: says what it got, in capitals, after the end of the input.
engine.on("upgrade", (req, s: Duplex, head) => {
  calls.push({ method: req.method!, url: req.url!, body: head.toString(), headers: req.headers });
  if (head.length) s.unshift(head);
  s.write("HTTP/1.1 101 UPGRADED\r\nConnection: Upgrade\r\nUpgrade: tcp\r\nContent-Type: application/vnd.docker.raw-stream\r\n\r\n");
  let t = "";
  s.on("data", (b: Buffer) => (t += b.toString()));
  s.on("end", () => s.end(t.toUpperCase()));
});

const broker = new Broker({ engine: ENGINE, mounts: join(dir, "mounts"), scoped: "/run/ether/docker.sock", memory: 1e9 });
const server = broker.server();
const project = join(dir, "work");
const reach = (): Promise<Socket> =>
  new Promise((ok, fail) => {
    const s = connect({ path: BROKER, allowHalfOpen: true }, () => ok(s));
    s.on("error", fail);
  });
const door = new DockerDoor({ url: "ws://none", proxy: null, token: null }, { project: () => [project], connect: reach, state: join(dir, "ports.json") });
let port = 0;

before(async () => {
  mkdirSync(project, { recursive: true });
  await new Promise<void>((ok) => engine.listen(ENGINE, ok));
  await new Promise<void>((ok) => server.listen(BROKER, ok));
  port = await door.listen(0);
});
after(() => {
  door.close();
  server.close();
  engine.close();
  rmSync(dir, { recursive: true, force: true });
});

interface Answer {
  code: number;
  body: { message?: string; Warnings?: string[] } & Record<string, unknown>;
}

/** A call of the Docker client; `at`: the sandbox's socket, or directly the broker. */
function call(method: string, path: string, body?: unknown, at: "door" | "broker" = "door", raw?: string, type = "application/json"): Promise<Answer> {
  return new Promise((ok, fail) => {
    const to = at === "door" ? { host: "127.0.0.1", port } : { socketPath: BROKER };
    const r = request({ ...to, method, path, agent: false, headers: { "Content-Type": type } }, (res) => {
      let t = "";
      res.on("data", (b: Buffer) => (t += b.toString()));
      res.on("end", () => ok({ code: res.statusCode!, body: t ? JSON.parse(t) : {} }));
    });
    r.on("error", fail);
    r.end(raw ?? (body === undefined ? undefined : JSON.stringify(body)));
  });
}

const create = (HostConfig: unknown, more = {}, at: "door" | "broker" = "broker"): Promise<Answer> => call("POST", "/v1.51/containers/create?name=x", { Image: "a", HostConfig, ...more }, at);
const sent = (): Record<string, any> => JSON.parse(calls.findLast((c) => c.url.endsWith("create?name=x") || c.url.includes("/create"))!.body);

test("the broker refuses what reaches the VM", async () => {
  for (const [host, why] of [
    [{ Privileged: true }, /privileged/],
    [{ privileged: true }, /privileged/],
    [{ PRIVILEGED: "true" }, /privileged/],
    [{ PidMode: "host" }, /PidMode/],
    [{ IpcMode: "host" }, /IpcMode/],
    [{ UTSMode: "host" }, /UTSMode/],
    [{ UsernsMode: "host" }, /UsernsMode/],
    [{ CgroupnsMode: "host" }, /CgroupnsMode/],
    [{ NetworkMode: "host" }, /network of the host/],
    // The same network by its ID.
    [{ NetworkMode: "0123456789ab" }, /network of the host/],
    [{ Devices: [{ PathOnHost: "/dev/sda" }] }, /devices/],
    [{ DeviceRequests: [{ Count: -1 }] }, /devices/],
    [{ DeviceCgroupRules: ["b *:* rwm"] }, /device rules/],
    [{ CapAdd: ["SYS_ADMIN"] }, /SYS_ADMIN/],
    [{ CapAdd: ["ALL"] }, /ALL/],
    [{ SecurityOpt: ["seccomp=unconfined"] }, /seccomp/],
    [{ SecurityOpt: ["apparmor:unconfined"] }, /apparmor/],
    [{ MaskedPaths: [] }, /masked/],
    [{ ReadonlyPaths: [] }, /masked/],
    [{ CgroupParent: "/x" }, /cgroup parent/],
    [{ Runtime: "io.containerd.runc.v2" }, /runtime/],
    [{ VolumeDriver: "other" }, /volume driver/],
    [{ NewField: true }, /NewField/],
    [{ LogConfig: { type: "syslog", Config: { "syslog-address": "unix:///run/docker.sock" } } }, /log driver/],
    [{ Binds: ["/:/host"] }, /mount of the path/],
    [{ Binds: ["/ether/mounts/0123456789abcdef/../x:/a"] }, /mount of the path/],
    [{ Binds: ["../x:/a"] }, /mount of the path/],
    [{ Mounts: [{ Type: "bind", Source: "/etc", Target: "/a" }] }, /mount of the path/],
    [{ mounts: [{ type: "bind", source: "/etc", target: "/a" }] }, /mount of the path/],
    [{ Mounts: [{ Type: "volume", Target: "/a", VolumeOptions: { DriverConfig: { Options: { type: "none", o: "bind", device: "/" } } } }] }, /options of a volume/],
    [{ Mounts: [{ Type: "npipe", Source: "x", Target: "/a" }] }, /type "npipe"/],
  ] as [unknown, RegExp][]) {
    const n = calls.length;
    const a = await create(host);
    assert.equal(a.code, 403, JSON.stringify(host));
    assert.match(a.body.message!, why);
    assert.ok(!calls.slice(n).some((c) => c.url.includes("create")), "it did not reach the engine");
  }
  // The engine would take the last of the two.
  assert.equal((await call("POST", "/containers/create", undefined, "broker", '{"HostConfig":{"Privileged":false},"hostConfig":{"Privileged":true}}')).code, 400);
  assert.equal((await call("POST", "/containers/create", undefined, "broker", '{"HostConfig":{"\\u212anown":1}}')).code, 400);
  assert.equal((await create({}, { NetworkingConfig: { EndpointsConfig: { host: {} } } })).code, 403);
});

test("the broker refuses the other ways to the VM", async () => {
  for (const [method, path, body] of [
    ["POST", "/volumes/create", { Name: "v", DriverOpts: { type: "none", o: "bind", device: "/" } }],
    ["POST", "/volumes/create", { Name: "v", driver: "plug" }],
    ["POST", "/networks/create", { Name: "n", Driver: "macvlan" }],
    ["POST", "/networks/create", { Name: "n", Options: { "com.docker.network.bridge.name": "eth0" } }],
    ["POST", "/containers/x/exec", { Cmd: ["sh"], privileged: true }],
    ["POST", "/containers/x/update", { Devices: [{ PathOnHost: "/dev/sda" }] }],
    ["POST", "/build?networkmode=host", undefined],
    ["POST", "/build?networkmode=default&networkmode=host", undefined],
    ["POST", "/v1.51/build?allow=security.insecure", undefined],
    // The engine takes the name of a linked container: `web/db`.
    ["POST", "/containers/web/db/exec", { Cmd: ["sh"], Privileged: true }],
    ["POST", "/containers/web/db/update", { Devices: [{ PathOnHost: "/dev/sda" }] }],
    ["POST", "/containers/web%2Fdb/exec", { Cmd: ["sh"], Privileged: true }],
    ["POST", "/containers/web/exec/exec", { Cmd: ["sh"], Privileged: true }],
    ["POST", "/containers/x/checkpoints", {}],
    ["POST", "/swarm/init", {}],
    ["GET", "/plugins", undefined],
    ["GET", "/v1/plugins", undefined],
  ] as [string, string, unknown][]) {
    const n = calls.length;
    assert.equal((await call(method, path, body, "broker")).code, 403, `${method} ${path}`);
    assert.equal(calls.length, n, "it did not reach the engine");
  }
  // The engine reads the options of a build from a form too.
  for (const type of ["application/x-www-form-urlencoded", "Multipart/Form-Data; boundary=a"]) {
    const n = calls.length;
    assert.equal((await call("POST", "/build", undefined, "broker", "networkmode=host", type)).code, 403);
    assert.equal(calls.length, n, "it did not reach the engine");
  }
  await call("POST", "/containers/x/update", { PidsLimit: -1 }, "broker");
  assert.equal(JSON.parse(calls.at(-1)!.body).PidsLimit, 8192, "an update does not take the limit away");
  for (const path of ["//containers/create", "/containers/../swarm", "/containers/%2e%2e/swarm", "/a\\b", "/%zz"]) assert.throws(() => pathOf(path), path);
  assert.equal(pathOf("/v1.51/images/ghcr.io%2Fa%2Fb/json").path, "/images/ghcr.io/a/b/json");
});

test("usual containers pass, with limits", async () => {
  const host = {
    Binds: ["data:/var/lib/data", "logs:/logs:ro"],
    CapDrop: ["ALL"],
    CapAdd: ["CAP_CHOWN", "NET_BIND_SERVICE"],
    SecurityOpt: ["no-new-privileges:true"],
    NetworkMode: "shop",
    Mounts: [{ Type: "tmpfs", Target: "/t" }],
    // What the client always sends.
    CgroupParent: "",
    Devices: [],
    MaskedPaths: null,
    Privileged: false,
  };
  assert.equal((await create(host)).code, 201);
  assert.deepEqual({ ...sent().HostConfig, Memory: 0, PidsLimit: 0 }, { ...host, Memory: 0, PidsLimit: 0 });
  assert.equal(sent().HostConfig.Memory, 1e9);
  assert.equal(sent().HostConfig.PidsLimit, 8192);
  await create({ Memory: 5e9 });
  assert.equal(sent().HostConfig.Memory, 1e9);
  await create({ Binds: ["/var/run/docker.sock:/var/run/docker.sock"] });
  assert.deepEqual(sent().HostConfig.Binds, ["/run/ether/docker.sock:/var/run/docker.sock"], "a container gets the broker, not the engine");
});

test("a small mount is a copy, and a restart copies it again", { skip: linux }, async () => {
  const conf = join(project, "nginx.conf");
  writeFileSync(conf, "one");
  const a = await create({ Binds: [`${conf}:/etc/nginx/nginx.conf:ro,z`] }, {}, "door");
  assert.equal(a.code, 201);
  assert.match(a.body.Warnings![0], /has a copy of .*nginx\.conf/);
  const [bind] = sent().HostConfig.Binds as string[];
  const [src, dst, mode] = bind.split(":");
  assert.equal(`${dst}:${mode}`, "/etc/nginx/nginx.conf:ro");
  assert.equal(readFileSync(src, "utf8"), "one");
  const ino = statSync(src).ino;

  labels = sent().Labels;
  writeFileSync(conf, "two!");
  assert.equal((await call("POST", "/v1.51/containers/c1/restart")).code, 204);
  assert.equal(readFileSync(src, "utf8"), "two!");
  assert.equal(statSync(src).ino, ino, "the container has this same file");
  // No change here: what the container wrote stays.
  writeFileSync(src, "from the container");
  await call("POST", "/v1.51/containers/c1/restart");
  assert.equal(readFileSync(src, "utf8"), "from the container");
  labels = {};

  mkdirSync(join(project, "init/sub"), { recursive: true });
  writeFileSync(join(project, "init/sub/a.sql"), "select 1");
  await create({ Mounts: [{ Type: "bind", Source: join(project, "init"), Target: "/i" }] }, {}, "door");
  assert.equal(readFileSync(join(sent().HostConfig.Mounts[0].Source, "sub/a.sql"), "utf8"), "select 1");
});

test("a copy does not leave its folder by a link of a container", { skip: linux }, () => {
  const at = join(dir, "mounts-x");
  const out = join(dir, "outside");
  mkdirSync(out);
  const files = (data: string): Parameters<typeof store>[1] => ({
    hash: data,
    entries: [{ path: "", mode: 0o755, dir: true }, { path: "s", mode: 0o755, dir: true }, { path: "s/a", mode: 0o644, data: Buffer.from(data).toString("base64") }],
  });
  store(at, files("1"));
  rmSync(join(at, "f/s"), { recursive: true });
  symlinkSync(out, join(at, "f/s"));
  store(at, files("2"));
  assert.ok(!existsSync(join(out, "a")));
  assert.equal(readFileSync(join(at, "f/s/a"), "utf8"), "2");
  for (const path of ["../x", "a/../../x", "/etc/x", "a//b"]) assert.throws(() => store(join(dir, "mounts-y"), { hash: path, entries: [{ path: "", mode: 0o755, dir: true }, { path, mode: 0o644, data: "" }] }), path);
});

test("a mount itself is a file or a folder, and only a file gets content", { skip: linux }, async () => {
  const id = "/ether/mounts/0123456789abcdef";
  const bind = { Binds: [`${id}/f:/host`] };
  const link = { hash: "l", entries: [{ path: "", mode: 0o777, link: "/" }] };
  assert.equal((await call("PUT", id, link, "broker")).code, 400);
  assert.equal((await create(bind)).code, 404);
  const file = { hash: "f", entries: [{ path: "", mode: 0o644, data: "" }] };
  assert.equal((await call("PUT", id, file, "broker")).code, 200);
  assert.equal((await create(bind)).code, 201);
  const at = sent().HostConfig.Binds[0].split(":")[0] as string;
  assert.equal((await call("PUT", id, link, "broker")).code, 400);
  assert.ok(statSync(at).isFile(), "the file did not become a link");
  rmSync(at);
  symlinkSync("/", at);
  assert.equal((await create(bind)).code, 403, "also not by another way");

  // A pipe is here what a device is there: a container can make either one.
  const to = join(dir, "mounts-p");
  const files = (hash: string): Parameters<typeof store>[1] => ({ hash, entries: [{ path: "", mode: 0o755, dir: true }, { path: "a", mode: 0o644, data: "YQ==" }] });
  store(to, files("1"));
  rmSync(join(to, "f/a"));
  execFileSync("mkfifo", [join(to, "f/a")]);
  store(to, files("2"));
  assert.ok(statSync(join(to, "f/a")).isFile());
  assert.equal(readFileSync(join(to, "f/a"), "utf8"), "a");
});

test("the project folder is not a mount, and an empty folder is a volume", async () => {
  const unix = (p: string): string => p; // The door reads the paths of its own system.
  if (process.platform !== "win32") {
    for (const src of [project, dir, "/"]) {
      const a = await create({ Binds: [`${unix(src)}:/app`] }, {}, "door");
      assert.equal(a.code, 403);
      assert.match(a.body.message!, /project folder.*docker build/);
    }
    assert.equal((await create({ Binds: ["/proc:/p"] }, {}, "door")).code, 403);
  }
  const data = "/not-there/pg-data";
  const a = await create({ Binds: [`${data}:/var/lib/postgresql/data:rw`] }, {}, "door");
  assert.equal(a.code, 201);
  const name = volumeOf(data);
  assert.match(name, /^ether-pg-data-[0-9a-f]{8}$/);
  assert.deepEqual(sent().HostConfig.Binds, [`${name}:/var/lib/postgresql/data`]);
  assert.match(a.body.Warnings![0], new RegExp(`docker volume rm ${name}`));
  // `--mount type=bind` with a path that is not there: as in Docker.
  const b = await create({ Mounts: [{ Type: "bind", Source: data, Target: "/d" }] }, {}, "door");
  assert.equal(b.code, 400);
  assert.match(b.body.message!, /does not exist/);
});

test("a large mount gets a reason", () => {
  const big = join(dir, "big");
  mkdirSync(big);
  for (let i = 0; i <= MOUNT_FILES; i++) writeFileSync(join(big, `f${i}`), "");
  assert.throws(() => collect(big), /too large: at most 1000 files and 10 MB/);
});

test("an attach is a byte stream with two ends", { skip: process.platform === "win32" && "a Windows pipe does not close one direction" }, async () => {
  const got = await new Promise<string>((ok, fail) => {
    const r = request({ host: "127.0.0.1", port, method: "POST", path: "/v1.51/containers/c1/attach?stream=1", headers: { Connection: "Upgrade", Upgrade: "tcp" } });
    r.on("upgrade", (res, s: Duplex) => {
      assert.equal(res.statusMessage, "UPGRADED");
      let t = "";
      s.on("data", (b: Buffer) => (t += b.toString()));
      s.on("end", () => ok(t));
      s.on("error", fail);
      s.end("hello");
    });
    r.on("error", fail);
    r.end();
  });
  assert.equal(got, "HELLO");
  // A request that changes something has its body looked at: it cannot hide behind an upgrade.
  const code = await new Promise<number>((ok, fail) => {
    const r = request({ socketPath: BROKER, method: "POST", path: "/containers/create", headers: { Connection: "Upgrade", Upgrade: "tcp", "Content-Length": 2 } }, (res) => ok(res.statusCode!));
    r.on("error", fail);
    r.end("{}");
  });
  assert.equal(code, 400);
});

test("a published port is open in the sandbox when the start is done", async () => {
  // The container: it answers with what it gets.
  const app = createTcp({ allowHalfOpen: true }, (s) => s.pipe(s));
  await new Promise<void>((ok) => app.listen(0, "127.0.0.1", ok));
  const p = (app.address() as AddressInfo).port;
  // Here the engine and the sandbox are one machine, so the port is taken.
  running = [{ Id: "c1", Names: ["/db"], Labels: {}, Ports: [{ PrivatePort: 5432, PublicPort: p, Type: "tcp" }], NetworkSettings: { Networks: { bridge: { IPAddress: "127.0.0.1" } } } }];
  const a = await call("POST", "/v1.51/containers/c1/start");
  assert.equal(a.code, 500);
  assert.match(a.body.message!, new RegExp(`already listens at 127.0.0.1:${p}`));
  assert.ok(calls.some((c) => c.url === "/containers/c1/kill"), "the container does not stay");

  const s = await door.stream(`port=${p}`);
  s.end("ping");
  let t = "";
  for await (const b of s) t += (b as Buffer).toString();
  assert.equal(t, "ping");
  await assert.rejects(door.stream("port=22"), /404/);
  await assert.rejects(door.stream("container=other&port=80"), /404/);
  app.close();

  const free = await new Promise<number>((ok) => {
    const x = createTcp().listen(0, "127.0.0.1", () => {
      const n = (x.address() as AddressInfo).port;
      x.close(() => ok(n));
    });
  });
  (running[0] as { Ports: { PublicPort: number }[] }).Ports[0].PublicPort = free;
  assert.equal((await call("POST", "/v1.51/containers/c1/start")).code, 204);
  const open = (): Promise<boolean> =>
    new Promise((ok) => {
      const c = connect(free, "127.0.0.1", () => (c.destroy(), ok(true)));
      c.on("error", () => ok(false));
    });
  assert.ok(await open());
  running = [];
  assert.equal((await call("DELETE", "/v1.51/containers/c1?force=1")).code, 204);
  assert.ok(!(await open()));
});

test("the names and the web port of a container", () => {
  const compose = { "com.docker.compose.service": "web", "com.docker.compose.project": "my_shop" };
  assert.deepEqual(hostNames("my_shop-web-1", compose), ["my-shop-web-1.ether.test", "web.my-shop.ether.test"]);
  assert.equal(httpPort({}, [5678]), 5678);
  assert.equal(httpPort({}, [9229, 3000]), 3000);
  assert.equal(httpPort({}, []), 80);
  assert.equal(httpPort({ "ether.port": "9229" }, [9229, 3000]), 9229);
});
