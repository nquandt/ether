#!/usr/bin/env node
// The live test of a local mesh: real nodes, real sandboxes, real stops.
//
//   node scripts/mesh-live/mesh.mjs setup <new ether> <old ether> <sandbox image>
//   node scripts/mesh-live/mesh.mjs run <spread|lost|kept|update> [options]
//   node scripts/mesh-live/mesh.mjs clean
//
// `ether` is a Linux binary (x86-64); the old one is the last release.
// Options of `run`: `--kind docker|microsandbox` (default docker), `--seal`
// (every node gets one ETHER_CHECKPOINT_KEY), `--stdio` (with
// ETHER_SANDBOX_RUNNER=0), `--leader` (`lost`: the machine that stops also
// leads the space), `--clean` (`lost`: its node stops cleanly), `--keep` (leave the
// machines after the test).
//
// A machine is a privileged container with its own Docker engine and
// microsandbox (Dockerfile), a data folder and a node key of its own. The
// machines share one folder volume: the referee and the bucket. `docker
// kill` of a machine is a power cut: its node and its sandboxes stop at
// once. The model and the Git host are fake (world.mjs). Needs Docker with
// privileged containers (and /dev/kvm in them for microsandbox), and Node 22.
//
// Everything that it makes is named `ethermesh-...`; `clean` removes it.
import { execFileSync, spawnSync } from "node:child_process";
import { randomBytes } from "node:crypto";
import { dirname } from "node:path";
import { fileURLToPath } from "node:url";
import { parseArgs } from "node:util";

const HERE = dirname(fileURLToPath(import.meta.url));
const NET = "ethermesh-net";
const WORLD = "ethermesh-world";
const MACHINE = "ethermesh-machine";
/** The names of the image: of the old version (the last release), then of the new one. */
const SANDBOX = "ether-sandbox:pi-1.5.2";
const SANDBOX_GHCR = `ghcr.io/nquandt/${SANDBOX}`;
const NEW = "$(/files/ether-new node sandbox-image --name)";
/** A guard only: it turns a hang into a failure. */
const GUARD = 240_000;

const { values: opt, positionals } = parseArgs({
  allowPositionals: true,
  options: {
    kind: { type: "string", default: "docker" },
    seal: { type: "boolean", default: false },
    leader: { type: "boolean", default: false },
    clean: { type: "boolean", default: false },
    stdio: { type: "boolean", default: false },
    keep: { type: "boolean", default: false },
  },
});

const env = { ...process.env, MSYS_NO_PATHCONV: "1" };
const docker = (...a) =>
  execFileSync("docker", a, { encoding: "utf8", env, maxBuffer: 1 << 28, stdio: ["ignore", "pipe", "pipe"] }).trim();
const quiet = (...a) => spawnSync("docker", a, { encoding: "utf8", env, maxBuffer: 1 << 28 }).stdout.trim();
const start = Date.now();
const secs = (from) => `${((Date.now() - from) / 1000).toFixed(1)} s`;
const log = (s) => console.log(`[${secs(start).padStart(8)}] ${s}`);
function check(ok, what) {
  log(`${ok ? "ok  " : "FAIL"} ${what}`);
  if (!ok) throw new Error(what);
}

async function until(what, f) {
  const end = Date.now() + GUARD;
  for (;;) {
    const v = await f();
    if (v) return v;
    if (Date.now() > end) throw new Error(`no ${what}`);
    await new Promise((ok) => setTimeout(ok, 100));
  }
}

// ---- Set up and clean ----

const mine = (...ls) => quiet(...ls).split("\n").filter((n) => n.startsWith("ethermesh-"));

function removeContainers() {
  const c = mine("ps", "-a", "--format", "{{.Names}}").filter((n) => n !== "ethermesh-build");
  if (c.length) docker("rm", "-f", ...c);
}

function clean() {
  removeContainers();
  for (const n of mine("network", "ls", "--format", "{{.Name}}")) docker("network", "rm", n);
  for (const v of mine("volume", "ls", "--format", "{{.Name}}")) quiet("volume", "rm", v);
}

/** Runs `sh -c cmd` in a short container with the shared files. */
const files = (cmd) => docker("run", "--rm", "--name", "ethermesh-files", "-v", "ethermesh-files:/files", MACHINE, "sh", "-c", cmd);

/** Puts both binaries and the sandbox image (as a tar) in one volume. */
function setup(neu, old, image) {
  docker("build", "-q", "-t", MACHINE, HERE);
  docker("create", "--name", "ethermesh-files", "-v", "ethermesh-files:/files", MACHINE);
  docker("cp", neu, "ethermesh-files:/files/ether-new");
  docker("cp", old, "ethermesh-files:/files/ether-old");
  docker("rm", "ethermesh-files");
  files(`chmod 755 /files/ether-*; echo ${image} > /files/image`);
  const pipe = `docker save ${image} | docker run -i --rm --name ethermesh-files -v ethermesh-files:/files ${MACHINE} dd of=/files/image.tar bs=1M`;
  const save = spawnSync(pipe, { shell: true, env, encoding: "utf8" });
  if (save.status) throw new Error(save.stderr);
}

// ---- The world ----

let world;
async function call(path, body) {
  const r = await fetch(world + path, body && { method: "POST", body: JSON.stringify(body) });
  return r.json();
}
const openGate = (g) => call(`/gate/${g}`, {});

// ---- A machine ----

let session = null;
let key = null;
let project, backend;

class Machine {
  constructor(name) {
    this.name = name;
    this.box = `ethermesh-${name}`;
  }
  sh(cmd) {
    return docker("exec", this.box, "sh", "-c", cmd);
  }
  async boot(ether) {
    docker("run", "-d", "--privileged", "--name", this.box, "--hostname", this.name, "--network", NET,
      "-p", "127.0.0.1::4747", "-v", "ethermesh-store:/store", "-v", "ethermesh-files:/files:ro",
      "-v", `ethermesh-docker-${this.name}:/var/lib/docker`, "-v", `ethermesh-msb-${this.name}:/root/.microsandbox`, MACHINE);
    await this.engine();
    // The volumes keep the sandbox image between tests, but no sandbox.
    this.sh("docker ps -aq | xargs -r docker rm -f; msb ls -q | xargs -r -n1 msb rm --force");
    const load = `docker load -qi /files/image.tar; for n in ${SANDBOX} ${SANDBOX_GHCR} ${NEW}; do docker tag $(cat /files/image) $n; done`;
    if (opt.kind === "docker") {
      this.sh(`docker image inspect ${NEW} >/dev/null 2>&1 || { ${load}; }`);
    } else {
      this.sh(`case "$(msb image ls)" in *${NEW}*) ;; *) ${load}; docker save ${SANDBOX_GHCR} ${NEW} -o /tmp/i.tar; msb load -i /tmp/i.tar; rm /tmp/i.tar;; esac`);
    }
    this.use(ether);
  }
  engine() {
    return until(`Docker engine on ${this.name}`, () => quiet("exec", this.box, "docker", "info", "--format", "{{.ServerVersion}}"));
  }
  /** The program of the next start: `new` or `old`. */
  use(which) {
    this.sh(`cp /files/ether-${which} /usr/local/bin/ether.tmp && mv /usr/local/bin/ether.tmp /usr/local/bin/ether`);
  }
  /** Makes the node: its key, its config and its membership. */
  join(owner) {
    this.sh(`ether --data /data node setup --referee /store --network direct --http 0.0.0.0:4747 --name ${this.name}`);
    const cfg = {
      ...JSON.parse(this.sh("cat /data/config.json")),
      sandbox: opt.kind,
      slots: 1,
      git_hosts: { github_api: `http://${WORLD}/api`, github_git: `http://${WORLD}` },
    };
    execFileSync("docker", ["exec", "-i", this.box, "sh", "-c", "cat > /data/config.json"], { input: JSON.stringify(cfg), env });
    this.id = this.sh("ether --data /data node id").split("\n").at(-1).trim();
    this.member = owner.sh(`ether owner --dir /owner sign --node ${this.id} --name ${this.name}`).split("\n").at(-1).trim();
  }
  async run() {
    const e = { ...(opt.stdio ? { ETHER_SANDBOX_RUNNER: "0" } : { ETHER_SANDBOX_RUNNER: "1" }), ...(key && { ETHER_CHECKPOINT_KEY: key }) };
    const vars = Object.entries(e).flatMap(([k, v]) => ["-e", `${k}=${v}`]);
    docker("exec", "-d", ...vars, this.box, "sh", "-c", `exec ether --data /data node run --member '${this.member}' >>/var/log/ether.log 2>&1`);
    this.url = `http://${docker("port", this.box, "4747/tcp").split("\n")[0]}`;
    await until(`answer of ${this.name}`, async () => (await fetch(`${this.url}/api/v1/version`).catch(() => null))?.ok);
  }
  /** The node reaches the leaders: it knows who is signed in. */
  joined() {
    return until(`${this.name} in the mesh`, async () => (await this.send("GET", "/me").catch(() => null))?.status === 200);
  }
  /** A power cut. */
  kill() {
    docker("kill", this.box);
    log(`${this.name}: killed (the whole machine)`);
  }
  async powerOn() {
    docker("start", this.box);
    await this.engine();
    await this.run();
    await this.joined();
  }
  /** A clean stop of the node; the machine stays on. */
  async stop() {
    this.sh("pkill -TERM -x ether");
    await until(`stop of ${this.name}`, () => quiet("exec", this.box, "sh", "-c", "pgrep -x ether || echo none") === "none");
  }
  sandboxes() {
    const ls = opt.kind === "docker" ? ["docker", "ps", "-a", "--format", "{{.Names}}"] : ["msb", "ls", "-q"];
    const names = quiet("exec", this.box, ...ls).split("\n");
    return names.filter((n) => n && !n.startsWith("ether-egress-"));
  }
  logs() {
    return this.sh("cat /var/log/ether.log");
  }
  async send(method, path, body) {
    const r = await fetch(`${this.url}/api/v1${path}`, {
      method,
      signal: AbortSignal.timeout(30_000),
      headers: { ...(session && { cookie: session }), ...(body && { "content-type": "application/json" }) },
      ...(body && { body: JSON.stringify(body) }),
    });
    const set = r.headers.get("set-cookie");
    if (set) session = set.split(";")[0];
    const text = await r.text();
    return { status: r.status, text };
  }
  async ok(method, path, body) {
    const { status, text } = await this.send(method, path, body);
    if (status >= 300) throw new Error(`${this.name}: ${method} ${path}: ${status} ${text}`);
    return text && JSON.parse(text);
  }
}

/** The world and `n` machines whose nodes are members of a new Ether. */
async function mesh(n, ether = "new") {
  removeContainers();
  quiet("volume", "rm", "ethermesh-store");
  quiet("network", "create", NET);
  docker("run", "-d", "--name", WORLD, "--network", NET, "-p", "127.0.0.1::80", "-v", `${HERE}:/mesh:ro`,
    "--user", "root", "--entrypoint", "node", files("cat /files/image"), "/mesh/world.mjs");
  world = `http://${docker("port", WORLD, "80/tcp").split("\n")[0]}`;
  await until("world", () => call("/gates").catch(() => null));
  if (opt.seal) key = randomBytes(32).toString("base64");
  const ms = Array.from({ length: n }, (_, i) => new Machine(`m${i + 1}`));
  await Promise.all(ms.map((m) => m.boot(ether)));
  ms[0].sh("ether owner --dir /owner init");
  for (const m of ms) m.join(ms[0]);
  for (const m of ms) await m.run();
  const code = await until("claim code", () =>
    /Code: (\S+)/.exec(quiet("exec", ms[0].box, "ether", "--data", "/data", "node", "claim"))?.[1]);
  await ms[0].ok("POST", "/claim", { code, name: "Ana" });
  const b = { name: "Script", kind: "openai_compatible", base_url: `http://${WORLD}/v1`, models: ["script"], default_model: "script", secret: "test" };
  backend = (await ms[0].ok("POST", "/backends", b)).id;
  await ms[0].ok("POST", "/git", { host: "github", token: "test-token" });
  project = (await ms[0].ok("POST", "/projects", { name: "App", host: "github", repo: "team/app" })).id;
  for (const m of ms) await m.joined();
  await fresh(ms);
  log(`${n} machines are up (${ether} version, ${opt.kind}${opt.stdio ? ", stdio" : ""}${key ? ", with a key" : ""})`);
  return ms;
}

/** Dispatch sees the other machines once each node read their records: a node
 * writes its own and reads the others in one pass, so after two passes. */
async function fresh(ms) {
  for (let pass = 0; pass < 2; pass++) {
    const records = () => ms.map((m) => ms[0].sh(`cat /store/nodes~${m.id}.json.obj | tr -d '\\0'`));
    const before = records();
    await until("new node records", () => records().every((r, i) => r !== before[i]));
  }
}

// ---- Threads and runs ----

async function thread(m, text) {
  const { thread: t } = await m.ok("POST", "/threads", { project, text, backend });
  return `/s/${t.space}/threads/${t.id}`;
}
const steps = (v) =>
  v.steps.map((s) => `    ${s.seq} ${s.kind} ${s.title.slice(0, 110)}${s.kind === "error" ? `: ${s.detail}` : ""}`).join("\n");
/** The model call that waits at the gate `g`, of a run in the thread. */
const atGate = (g, m, path) =>
  wait(m, path, `model call at gate ${g}`, async () => (await call("/gates")).waiting.includes(g));
/** The thread once `ok` holds; a failed run ends the wait. */
const wait = (m, path, what, ok) =>
  until(what, async () => {
    const v = await m.ok("GET", path).catch(() => null);
    if (v && (await ok(v))) return v;
    if (v?.run?.state === "failed") throw new Error(`the run failed: ${JSON.stringify(v.run.error)}\n${steps(v)}`);
  });
const done = (m, path, run) => wait(m, path, "end of the run", (v) => v.run.state === "done" && (!run || v.run.id === run));
const errors = (v) => v.steps.filter((s) => s.kind === "error").length;
const lastText = (v) => v.messages.filter((x) => x.author !== "person").at(-1)?.body ?? "";
const holder = (ms, v) => ms.find((m) => m.id === v.run.holder);
/** The leader of the team space, as its lease on the referee says. */
const leader = (ms) => {
  const f = "ethermesh-store:/store";
  const lease = JSON.parse(docker("run", "--rm", "--name", "ethermesh-files", "-v", f, MACHINE, "cat", "/store/spaces~default~lease.obj"));
  return ms.find((m) => m.id === lease.holder);
};

// ---- #134: runs spread to the machine with a free slot ----

async function spread() {
  const ms = await mesh(3);
  // One slot each. All three runs enter at one node, and wait at a gate.
  const names = ["one", "two", "three"];
  const paths = [];
  for (const n of names) paths.push(await thread(ms[0], `Task ${n}\n$ cd app; echo ${n} > ${n}.txt\ngate ${n}\n$ cat app/${n}.txt`));
  const t = Date.now();
  for (const [i, n] of names.entries()) await atGate(n, ms[0], paths[i]);
  log(`three runs are in their turn ${secs(t)} after the last message`);
  const at = [];
  for (const p of paths) at.push(holder(ms, await ms[1].ok("GET", p))?.name);
  check(new Set(at).size === 3, `three runs on three machines: ${at}`);
  for (const m of ms) check(m.sandboxes().length === 1, `${m.name} has one sandbox: ${m.sandboxes()}`);
  // A fourth run waits, says why, and goes to the machine that gets free.
  const four = await thread(ms[2], "Task four\n$ echo four > four.txt");
  const w = await wait(ms[2], four, "the reason of the wait", (v) => v.run.waiting);
  check(w.run.state === "queued", `the fourth run waits: ${JSON.stringify(w.run.waiting)}`);
  await openGate("two");
  const v2 = await done(ms[0], paths[1]);
  const v4 = await done(ms[0], four);
  check(holder(ms, v4) === holder(ms, v2), `the fourth run went to ${holder(ms, v4)?.name}, which was free first`);
  await openGate("one");
  await openGate("three");
  for (const p of [...paths, four]) {
    const v = await done(ms[1], p);
    check(errors(v) === 0, `"${v.thread.title}" is done on ${holder(ms, v)?.name}, no error, ${v.thread.prs?.length} PR`);
  }
}

// ---- #135: a machine stops in the middle of a turn ----

const WORK = [
  "$ cd app; echo changed >> README.md; mkdir -p local; echo ignored > local/data.txt; echo TOKEN=only-in-the-env-file > .env; echo new > new.txt",
  "$ cd app; echo committed > committed.txt; git add committed.txt; git -c user.name=Agent -c user.email=agent@example.invalid commit -qm 'A local step' -- committed.txt; echo ready",
].join("\n");
const LOOK = "$ cd app; for f in README.md local/data.txt .env new.txt committed.txt; do echo \"$f=$(tail -n1 $f)\"; done; git log --format='log=%s' -3; cat /tmp/mark || echo no mark";
const FOUND = ["README.md=changed", "local/data.txt=ignored", ".env=TOKEN=only-in-the-env-file", "new.txt=new", "committed.txt=committed", "log=A local step"];

function hasAll(v) {
  const text = lastText(v);
  const missing = FOUND.filter((f) => !text.includes(f));
  check(!missing.length, missing.length ? `the agent does not find: ${missing.join(" | ")}\n${text}` : `the agent finds ${FOUND.join(", ")}`);
}

async function lost() {
  const ms = await mesh(2);
  const want = opt.leader ? leader(ms) : ms.find((m) => m !== leader(ms));
  await ms[0].ok("PATCH", `/projects/${project}`, { prefer_node: want.id });
  const p = await thread(ms[0], `Task lost\n${WORK}\ngate lost\n${LOOK}`);
  await atGate("lost", ms[0], p);
  const v1 = await wait(ms[0], p, "both steps", (v) => v.steps.filter((s) => s.title.includes("echo")).length >= 2);
  const a = holder(ms, v1);
  const b = ms.find((m) => m !== a);
  check(a === want, `the run is on ${a.name}; the leader of the space is ${leader(ms)?.name}`);
  const t = Date.now();
  if (opt.clean) await a.stop().then(() => log(`${a.name}: its node stopped in ${secs(t)}`));
  else a.kill();
  await wait(b, p, "the run on the other machine", (v) => v.run.holder === b.id);
  log(`${b.name} took the run ${secs(t)} after the kill`);
  await openGate("lost");
  const v = await done(b, p);
  log(`the run is done ${secs(t)} after the kill\n${steps(v)}`);
  check(v.run.id === v1.run.id && v.run.holder === b.id, `the same run ended on ${b.name}, epoch ${v.run.lease_epoch}`);
  hasAll(v);
  const pr = await wait(b, p, "the PR", (x) => x.thread.prs?.length);
  const refs = docker("exec", WORLD, "git", "-C", "/git/team/app.git", "log", "--all", "--format=", "--name-only").split("\n");
  check(refs.includes("committed.txt") && refs.includes("new.txt") && !refs.includes(".env"), `PR ${pr.thread.prs[0].number}; pushed files: ${[...new Set(refs)].filter(Boolean)}`);
  // The dead machine comes back. It must not go on with the run.
  if (opt.clean) await a.run().then(() => a.joined());
  else await a.powerOn();
  const again = await a.ok("GET", p);
  check(again.run.state === "done" && again.run.lease_epoch === v.run.lease_epoch, `${a.name} is back and shows the run as done`);
  await until(`no old sandbox on ${a.name}`, () => a.sandboxes().length === 0);
  check(true, `${a.name} removed its old sandbox`);
}

// ---- #135: the next message and the kept sandbox ----

async function kept() {
  const ms = await mesh(3);
  const p = await thread(ms[0], `Task kept\n${WORK}\n$ echo mark-of-the-sandbox > /tmp/mark`);
  const v1 = await done(ms[0], p);
  const a = holder(ms, v1);
  log(`the first turn was on ${a.name}\n${steps(v1)}`);
  const next = async (m, text) => (await m.ok("POST", `${p}/messages`, { text })).run.id;
  // The message enters at a node that does not have the sandbox.
  const other = ms.find((m) => m !== a);
  let t = Date.now();
  let v = await done(other, p, await next(other, `Again\n${LOOK}`));
  log(`the second turn took ${secs(t)}\n${steps(v)}`);
  check(v.run.holder === a.id, `the message to ${other.name} went to ${a.name}`);
  check(lastText(v).includes("mark-of-the-sandbox"), "it is the same sandbox");
  hasAll(v);
  check(errors(v) === 0, "no error");
  // The machine is off: another one makes a new sandbox with the files.
  const rest = ms.filter((m) => m !== a);
  t = Date.now();
  a.kill();
  const run = await until("the message taken", () => next(rest[0], `Once more\n${LOOK}`).catch(() => null));
  log(`the message was taken ${secs(t)} after the kill`);
  v = await done(rest[0], p, run);
  log(`the run is done ${secs(t)} after the kill\n${steps(v)}`);
  check(v.run.holder !== a.id, `it ran on ${holder(ms, v)?.name}`);
  check(lastText(v).includes("no mark"), "it is a new sandbox");
  hasAll(v);
  check(errors(v) === 0, "no error");
}

// ---- #136: an update, one node at a time ----

async function update() {
  const ms = await mesh(3, "old");
  const versions = async () => (await Promise.all(ms.map((m) => m.ok("GET", "/version")))).map((v) => JSON.stringify(v)).join(" ");
  log(`versions: ${await versions()}`);
  const store = (cmd) => ms[0].sh(`cd /store && ${cmd}`);
  const sealed = () => store("ls").includes("store-key.json.obj");
  // Each stage: a run waits in its turn while the node that holds it is
  // stopped, updated and started again.
  const old = [...ms];
  const count = ms.length;
  for (let i = 1; i <= count; i++) {
    const n = `stage${i}`;
    // Both mixed pairs: first a new node under an old leader, last an old
    // node under a new leader (an old one restarts to give the lead away).
    if (i === count && leader(ms) === old[0]) {
      await old[0].stop();
      await old[0].run();
      await old[0].joined();
      await fresh(ms);
    }
    const m = old.find((x) => (i === 1 ? x !== leader(ms) : i < count ? x === leader(ms) : true)) ?? old[0];
    old.splice(old.indexOf(m), 1);
    await ms[0].ok("PATCH", `/projects/${project}`, { prefer_node: m.id });
    const p = await thread(ms[i % count], `Task ${n}\n$ cd app; echo ${n} > ${n}.txt\ngate ${n}\n$ cat app/${n}.txt`);
    await atGate(n, ms[0], p);
    const v1 = await wait(ms[0], p, "a step", (v) => v.steps.some((s) => s.title.includes("echo")));
    const at = holder(ms, v1);
    check(at === m, `run "${n}" is on ${m.name}, which is updated now; the leader is ${leader(ms)?.name}`);
    const t = Date.now();
    await m.stop();
    m.use("new");
    await m.run();
    await m.joined();
    log(`${m.name} runs the new version after ${secs(t)}; ${old.length} old left; the store is ${sealed() ? "sealed" : "clear"}`);
    if (old.length) check(!sealed(), "the store is clear while an old node runs");
    await openGate(n);
    const v = await done(ms[0], p);
    log(`the steps:\n${steps(v)}\n${lastText(v)}`);
    check(v.run.id === v1.run.id && lastText(v).includes(`\n${n}`) && errors(v) === 0, `run "${n}" is done on ${holder(ms, v)?.name}, epoch ${v.run.lease_epoch}`);
    // The run in either form: the last release has one repository per run.
    const repo = v.run.repos?.[0] ?? v.run;
    check(repo.branch && repo.pr?.number, `it has its branch and its PR ${repo.pr?.number}`);
    if (key && old.length) {
      const waits = ms.filter((x) => x.logs().includes("the encryption of the store waits")).map((x) => x.name);
      log(`the log says that the encryption waits: ${waits.join(" ") || "none"}`);
    }
  }
  const clear = () => store(`for f in *.obj; do [ "$(head -c8 "$f" | tr -d '\\0')" = ethseal1 ] || echo "$f"; done`).split("\n");
  if (key) {
    const t = Date.now();
    await until("a sealed store", sealed);
    // These stay clear (docs/architecture.md, "What the bucket shows").
    const known = /^(nodes~.*|(checkpoint|store)-key\.json|spaces~[^~]*~(lease|store~manifest))\.obj$/;
    await until("every object sealed", () => clear().every((f) => known.test(f)));
    log(`every space object in the bucket is sealed (${secs(t)} after the last update)`);
  } else check(!sealed(), "with no key the store stays clear");
  const readable = store("cat *.obj | tr -d '\\0'").includes("Task stage");
  check(readable === !key, `the text of a task is ${readable ? "" : "not "}readable in the bucket`);
  const last = await thread(ms[1], "Task last\n$ echo last");
  await done(ms[2], last);
  for (let i = 0; i < 3; i++) await ms[i].ok("GET", last);
  check(true, "a run after the update is done; every node shows it");
}

const tests = { spread, lost, kept, update };
const [cmd, ...args] = positionals;
if (cmd === "setup" && args.length === 3) setup(...args);
else if (cmd === "clean") clean();
else if (cmd === "run" && tests[args[0]]) {
  try {
    await tests[args[0]]();
    log(`PASS ${args[0]}`);
  } catch (e) {
    log(`FAIL ${args[0]}: ${e.stack}`);
    process.exitCode = 1;
  } finally {
    if (!opt.keep) removeContainers();
  }
} else {
  console.error("usage: mesh.mjs setup|run|clean (see the head of this file)");
  process.exitCode = 2;
}
