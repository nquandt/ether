import assert from "node:assert/strict";
import { mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";

import { BUNDLE_VARS, egressEnv } from "../src/egress.ts";

const PEM = "-----BEGIN CERTIFICATE-----\nMIIB\n-----END CERTIFICATE-----\n";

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
  assert.equal(env.NO_PROXY, "127.0.0.1,localhost,::1");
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
