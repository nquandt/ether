// The install of the project's tools, with a fake mise (fake-mise.ts). No
// test waits for time to pass: the clock is given, and a hung install ends
// by its limit or by the signal.

import assert from "node:assert/strict";
import { mkdtempSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { delimiter, join } from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";

import { blockedHosts, excerpt, Setup, took } from "../src/setup.ts";
import type { SetupOptions, Step } from "../src/setup.ts";
import { installTools, miseEnv, USER_BINS } from "../src/tools.ts";

const FAKE = [process.execPath, fileURLToPath(new URL("./fake-mise.ts", import.meta.url))];

/** A work folder with `files`, and the options of an install in it. */
function project(files: Record<string, string>, how = "ok", o: Partial<SetupOptions> = {}, mise = FAKE) {
  const work = mkdtempSync(join(tmpdir(), "tools-"));
  for (const [k, v] of Object.entries(files)) writeFileSync(join(work, k), v);
  const steps: Step[] = [];
  const stop = new AbortController();
  const opts: SetupOptions = {
    work,
    env: { ...process.env, MISE_DATA_DIR: mkdtempSync(join(tmpdir(), "mise-")), FAKE_MISE: how },
    limitMs: 600_000,
    signal: stop.signal,
    onStep: (s) => steps.push(s),
    now: () => 0,
    ...o,
  };
  const install = (): Promise<string | null> => installTools(new Setup(opts), mise);
  return { opts, install, steps, stop };
}

test("a repository that declares no tools starts no process", async () => {
  const p = project({ "README.md": "# app\n", "package.json": "{}" }, "ok", {}, ["no-such-program"]);
  assert.equal(await p.install(), null);
  assert.deepEqual(p.steps, []);
});

test("the declared tools are installed, and the thread and the agent are told", async () => {
  let t = 0;
  const p = project({ ".tool-versions": "go 1.24.5\nnode 22.12.0\n" }, "ok", { now: () => (t += 9_500) });
  const note = await p.install();
  assert.deepEqual(p.steps, [
    { state: "running", title: "Installing go 1.24.5, node 22.12.0", detail: null },
    { state: "done", title: "Installed go 1.24.5, node 22.12.0 (29 s)", detail: "From .tool-versions" },
  ]);
  assert.match(note!, /installed and on PATH.*go 1\.24\.5, node 22\.12\.0/);
  // They are there now: a second look installs nothing and shows nothing.
  p.steps.length = 0;
  assert.equal(await p.install(), null);
  assert.deepEqual(p.steps, []);
});

test("a file that declares nothing mise can read shows nothing", async () => {
  const p = project({ "go.mod": "module x\n\ngo 1.24\n" });
  assert.equal(await p.install(), null);
  assert.deepEqual(p.steps, []);
});

test("a blocked host is named, with the error and without the noise", async () => {
  const p = project({ ".tool-versions": "x 1\n" }, "blocked");
  const note = await p.install();
  const last = p.steps.at(-1)!;
  assert.equal(last.state, "failed");
  assert.equal(last.title, "Could not install x 1 (0 ms)");
  assert.match(last.detail!, /^Blocked: dl\.example\.com\. .*Settings, Network access/);
  assert.doesNotMatch(last.detail!, /ETHER_EGRESS_FEEDS/);
  assert.match(last.detail!, /Failed to install core:x@1/);
  assert.doesNotMatch(last.detail!, /retrying|░|Version:/);
  assert.match(note!, /failed.*\n.*Blocked: dl\.example\.com/s);
});

test("after a connection fault the install runs once more, and the step says so", async () => {
  const p = project({ ".tool-versions": "x 1\n" }, "fault");
  const note = await p.install();
  assert.deepEqual(p.steps, [
    { state: "running", title: "Installing x 1", detail: null },
    { state: "running", title: "Installing x 1, second try after a connection fault", detail: null },
    { state: "done", title: "Installed x 1 on the second try, after a connection fault (0 ms)", detail: "From .tool-versions" },
  ]);
  assert.match(note!, /installed and on PATH/);
});

test("a second connection fault is the end, and a refusal gets no second try", async () => {
  const down = project({ ".tool-versions": "x 1\n" }, "down");
  await down.install();
  assert.equal(down.steps.length, 3);
  assert.equal(down.steps.at(-1)!.title, "Could not install x 1 in two tries (0 ms)");
  assert.match(down.steps.at(-1)!.detail!, /Connection timed out/);
  for (const how of ["blocked", "github"]) {
    const p = project({ ".tool-versions": "x 1\n" }, how);
    await p.install();
    assert.deepEqual(p.steps.map((s) => s.state), ["running", "failed"]);
  }
});

test("a tool from GitHub says that a feed does not help", async () => {
  const p = project({ ".tool-versions": "x 1\n" }, "github");
  await p.install();
  assert.match(p.steps.at(-1)!.detail!, /^Blocked: github\.com\. .*ETHER_EGRESS_GITHUB/);
  assert.doesNotMatch(p.steps.at(-1)!.detail!, /ETHER_EGRESS_FEEDS/);
});

test("of several tools only the missing ones are named as failed", async () => {
  const p = project({ ".tool-versions": "a 1\nb 2\n" }, "partial");
  await p.install();
  assert.equal(p.steps.at(-1)!.title, "Could not install b 2 (0 ms)");
  assert.match(p.steps.at(-1)!.detail!, /no such version/);
});

test("a version file that mise cannot read is a failure of the step only", async () => {
  const p = project({ "mise.toml": "[tools\n" }, "bad");
  const note = await p.install();
  assert.equal(p.steps.length, 1);
  assert.match(p.steps[0].title, /^Could not read the project's tool versions/);
  assert.match(p.steps[0].detail!, /Invalid TOML/);
  assert.ok(note);
});

test("a hung install ends at the time limit", async () => {
  // The clock: 0 at the start and for the look, then past the limit.
  const times = [0, 0, 0];
  const p = project({ ".tool-versions": "x 1\n" }, "hang", { limitMs: 600_000, now: () => times.shift() ?? 600_000 });
  await p.install();
  assert.equal(p.steps.at(-1)!.title, "Could not install x 1 (10 min 0 s)");
  assert.match(p.steps.at(-1)!.detail!, /did not finish within 10 min 0 s/);
});

test("a stop ends a hung install at once", async () => {
  const p = project({ ".tool-versions": "x 1\n" }, "hang");
  const onStep = p.opts.onStep;
  p.opts.onStep = (s) => {
    onStep(s);
    if (s.state === "running") p.stop.abort();
  };
  await p.install();
  assert.equal(p.steps.at(-1)!.state, "failed");
  assert.equal(p.steps.at(-1)!.detail, "The run was stopped.");
});

test("no mise at the given path is a failure of the step only", async () => {
  const p = project({ ".tool-versions": "x 1\n" }, "ok", {}, [join(tmpdir(), "no-such-mise")]);
  await p.install();
  assert.equal(p.steps.at(-1)!.state, "failed");
  assert.match(p.steps.at(-1)!.detail!, /ENOENT/);
});

test("the environment puts the shims first, once, and keeps what is set", () => {
  const first = [join("/opt/mise", "shims"), ...USER_BINS.map((d) => join("/root", d))];
  const env = miseEnv({ HOME: "/root", PATH: ["/usr/bin", ...first, "/bin"].join(delimiter) }, "/work");
  assert.equal(env.PATH, [...first, "/usr/bin", "/bin"].join(delimiter));
  assert.equal(env.MISE_IDIOMATIC_VERSION_FILE_ENABLE_TOOLS, "rust,dotnet,node,go");
  assert.equal(env.MISE_TRUSTED_CONFIG_PATHS, "/work");
  assert.equal(miseEnv({ MISE_DATA_DIR: "/d", PATH: "" }, "/w").PATH.split(delimiter)[0], join("/d", "shims"));
});

test("the excerpt keeps what failed, else the last lines", () => {
  assert.equal(excerpt("one\ntwo\n\u001b[31mmise ERROR it broke\u001b[0m\nthree\n"), "mise ERROR it broke");
  assert.equal(excerpt("one\ntwo\n"), "one\ntwo");
  assert.equal(excerpt(`error ${"x".repeat(1000)}`).length, 401);
});

// The lines are from mise 2026.12.12 behind the egress gateway.
test("a refused host is found where mise and rustup name it", () => {
  const retry = (h: string): string =>
    `mise WARN  HTTP GET https://${h}/x attempt 1 failed after 1ms (transient): error sending request; retrying in 1s`;
  // A refused tunnel: the last error has no host.
  const tunnel = "mise ERROR Failed to install core:node@20.18.1: error sending request: client error (Connect): tunnel error: unsuccessful";
  assert.deepEqual(blockedHosts([retry("nodejs.org"), retry("nodejs.org"), tunnel].join("\n")), ["nodejs.org"]);
  // rustup's script.
  const curl = "mise rust@1.90.0 warn: curl: (22) The requested URL returned error: 403";
  const loader = "mise rust@1.90.0 error: command failed: downloader https://static.rust-lang.org/rustup-init /tmp/x";
  assert.deepEqual(blockedHosts(`${curl}\n${loader}`), ["static.rust-lang.org"]);
  // GitHub was only asked because the first host did not answer.
  const git = "fatal: unable to access 'https://github.com/golang/go/': The requested URL returned error: 403";
  assert.deepEqual(blockedHosts(`${retry("mise-versions.jdx.dev")}\n${git}`), ["mise-versions.jdx.dev"]);
  assert.deepEqual(blockedHosts(git), ["github.com"]);
  // A host that is down or a missing version is not a refusal.
  assert.deepEqual(blockedHosts(`${retry("a.example.com")}\n404 Not Found for url (https://b.example.com/x)`), []);
});

test("a time reads well", () => {
  assert.deepEqual([850, 19_200, 185_000].map(took), ["850 ms", "19 s", "3 min 5 s"]);
});
