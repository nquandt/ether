import assert from "node:assert/strict";
import { mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";

import { BUNDLE_VARS, egressEnv, githubNote } from "../src/egress.ts";

const PEM = "-----BEGIN CERTIFICATE-----\nMIIB\n-----END CERTIFICATE-----\n";

test("the agent is told which of GitHub it may read and that it writes only to its own repository", () => {
  assert.equal(githubNote({}), null);
  const on = githubNote({ ETHER_EGRESS_GITHUB: "on" })!;
  assert.match(on, /may read any public repository \(clone and fetch.*release files.*api\.github\.com/);
  assert.match(on, /write only to this run's own repository/);
  assert.match(on, /private repository answers as if it does not exist/);
  const list = githubNote({ ETHER_EGRESS_GITHUB: "rust-lang,acme/app" })!;
  assert.match(list, /of this list: rust-lang, acme\/app/);
  assert.match(list, /write only to this run's own/);
  const off = githubNote({ ETHER_EGRESS_GITHUB: "off" })!;
  assert.match(off, /read and write only this run's own repository/);
  assert.doesNotMatch(off, /any public/);
});

test("no egress layer: nothing changes", () => {
  const d = mkdtempSync(join(tmpdir(), "eg-"));
  assert.deepEqual(egressEnv({ ETHER_EGRESS_PROXY: "http://127.0.0.1:9" }, d), {});
});

test("the CA goes into a bundle with the system roots, and the tools use the proxy", () => {
  const d = mkdtempSync(join(tmpdir(), "eg-"));
  const roots = join(d, "roots.pem");
  writeFileSync(roots, "ROOTS");
  const env = egressEnv(
    { ETHER_EGRESS_CA: Buffer.from(PEM).toString("base64"), ETHER_EGRESS_PROXY: "http://127.0.0.1:9" },
    d,
    [join(d, "missing.pem"), roots],
  );
  for (const k of BUNDLE_VARS) assert.equal(env[k], join(d, "egress-bundle.pem"), k);
  assert.equal(readFileSync(join(d, "egress-bundle.pem"), "utf8"), `ROOTS\n${PEM}`);
  assert.equal(readFileSync(env.NODE_EXTRA_CA_CERTS, "utf8"), PEM);
  assert.equal(env.NODE_USE_SYSTEM_CA, "1");
  assert.equal(env.HTTPS_PROXY, "http://127.0.0.1:9");
  assert.equal(env.NO_PROXY, "127.0.0.1,localhost,.localhost,.ether.test,::1");
  // No credential of any kind.
  assert.ok(!Object.keys(env).some((k) => /TOKEN|PASSWORD|SECRET/.test(k)));
});

test("a platform CA file, with no proxy of the node", () => {
  const d = mkdtempSync(join(tmpdir(), "eg-"));
  const f = join(d, "platform.crt");
  writeFileSync(f, PEM);
  const env = egressEnv({ ETHER_EGRESS_CA_FILE: f }, d, []);
  assert.equal(env.HTTPS_PROXY, undefined);
  assert.equal(readFileSync(env.SSL_CERT_FILE, "utf8"), PEM);
});

test("a CA that is not PEM is refused", () => {
  const d = mkdtempSync(join(tmpdir(), "eg-"));
  assert.throws(() => egressEnv({ ETHER_EGRESS_CA: Buffer.from("nope").toString("base64") }, d));
});
