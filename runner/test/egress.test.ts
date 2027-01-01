import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";

import { BUNDLE_VARS, egressEnv, githubNote } from "../src/egress.ts";

const PEM = `-----BEGIN CERTIFICATE-----
MIIDDTCCAfWgAwIBAgIUadD6MuMxFYbUrGVZywKntVY986YwDQYJKoZIhvcNAQEL
BQAwFjEUMBIGA1UEAwwLcnVubmVyIHRlc3QwHhcNMjcwMTAxMjAzODA3WhcNMjcw
MTAyMjAzODA3WjAWMRQwEgYDVQQDDAtydW5uZXIgdGVzdDCCASIwDQYJKoZIhvcN
AQEBBQADggEPADCCAQoCggEBALj+1/HExo21IrnAI9MZ6cfLrvk8IvDajoYITyua
raPHM5CiVgoacwwZreogrsXCv8KjMrux5vQ5+zFSeGM2vg6ActwvCdNKx93bUT9k
OVGAY2cQhHEZ9LrNdNCtd0GLKRZEbTr4A+6Be5L6lgD8cNfgVWcPVyCtIbxDE5e7
oQSeEWdj4rILguuGgQVFRWfkV4x0cnnb4jTLLc5Bit9dH/kPlBvmGZ/SF7jU8AhY
heKjv0KO8ILXjvUdTdLlsENXW21Ywa67XN3HVL/aKlRbPFqolvwH0ogaiLD4Pq/T
CndtSNPBOOx1Rvga1TprX7L5Q1RlaHX8eMytkqytsLnvymMCAwEAAaNTMFEwHQYD
VR0OBBYEFDHhRVqh2bYNdNgH6asWDJqpMeWDMB8GA1UdIwQYMBaAFDHhRVqh2bYN
dNgH6asWDJqpMeWDMA8GA1UdEwEB/wQFMAMBAf8wDQYJKoZIhvcNAQELBQADggEB
AJHcvlu/n+n8GV0D6eDY0TkR6Zw6roPS2sC4HLDFk7NGHo7N3/ZmxVsQYI3o2aqC
ZtkZtOl53YruQN/mGHfmJU7Tu+AaRXLPVlk152KcaCRIgZwK5rPrcVj6Hp2yZLsC
ncJBU/5/e2TO3WIoyNtSCr25LAjjZuZx85QLi7Ts2+2EFxEiSXJZRWreUFgECHkx
tTJgv7lWVItRHk6uZ/sSLAP3nj/ftrMf8jrBcjv5LfujWpFJ7wkEWe4ekfvN3Ita
vYilB2DXOyV4uc60bkLuvFHvzLtYpbNkSLZs12KMKzN18Gbn0Hw2rXSXAiThQnDN
irBrpo4FA/p4XCFPxuE/F9U=
-----END CERTIFICATE-----
`;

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
  // A bad root of the image is left out of the store of Java.
  const bad = "-----BEGIN CERTIFICATE-----\nMIIB\n-----END CERTIFICATE-----\n";
  writeFileSync(roots, bad + PEM);
  const env = egressEnv(
    { ETHER_EGRESS_CA: Buffer.from(PEM).toString("base64"), ETHER_EGRESS_PROXY: "http://127.0.0.1:9", JAVA_TOOL_OPTIONS: "-Xmx64m" },
    d,
    [join(d, "missing.pem"), roots],
  );
  for (const k of BUNDLE_VARS) assert.equal(env[k], join(d, "egress-bundle.pem"), k);
  assert.equal(readFileSync(join(d, "egress-bundle.pem"), "utf8"), `${bad}${PEM}${PEM}`);
  assert.equal(readFileSync(env.NODE_EXTRA_CA_CERTS, "utf8"), PEM);
  assert.equal(env.NODE_USE_SYSTEM_CA, "1");
  assert.equal(env.HTTPS_PROXY, "http://127.0.0.1:9");
  assert.equal(env.NO_PROXY, "127.0.0.1,localhost,.localhost,.ether.test,::1");
  assert.match(env.JAVA_TOOL_OPTIONS, /-Dhttp\.proxyHost=127\.0\.0\.1/);
  assert.match(env.JAVA_TOOL_OPTIONS, /-Dhttp\.proxyPort=9/);
  assert.match(env.JAVA_TOOL_OPTIONS, /-Dhttps\.proxyHost=127\.0\.0\.1/);
  assert.match(env.JAVA_TOOL_OPTIONS, /-Dhttps\.proxyPort=9/);
  assert.match(env.JAVA_TOOL_OPTIONS, /-Dhttp\.nonProxyHosts=127\.0\.0\.1\|localhost\|\*\.localhost\|\*\.ether\.test\|\[::1\]/);
  assert.match(env.JAVA_TOOL_OPTIONS, /-Daether\.connector\.http\.useSystemProperties=true/);
  assert.match(env.JAVA_TOOL_OPTIONS, /^-Xmx64m /);
  assert.match(env.JAVA_TOOL_OPTIONS, /-Djavax\.net\.ssl\.trustStoreType=JKS/);
  assert.match(env.JAVA_TOOL_OPTIONS, /-Djavax\.net\.ssl\.trustStorePassword=changeit/);
  assert.match(env.JAVA_TOOL_OPTIONS, /-Djavax\.net\.ssl\.trustStore=/);
  const jks = readFileSync(join(d, "egress-truststore.jks"));
  assert.equal(jks.readUInt32BE(0), 0xfeedfeed);
  assert.equal(jks.readUInt32BE(4), 2);
  assert.equal(jks.readUInt32BE(8), 1); // duplicate system root and CA is stored once
  const content = jks.subarray(0, -20);
  const digest = createHash("sha1").update(Buffer.from("\0c\0h\0a\0n\0g\0e\0i\0t", "binary")).update("Mighty Aphrodite").update(content).digest();
  assert.deepEqual(jks.subarray(-20), digest);
  // No credential of any kind.
  assert.ok(!Object.keys(env).some((k) => /TOKEN|PASSWORD|SECRET/.test(k)));
});

test("a platform CA file, with no proxy of the node", () => {
  const d = mkdtempSync(join(tmpdir(), "eg-"));
  const f = join(d, "platform.crt");
  writeFileSync(f, PEM);
  const env = egressEnv({ ETHER_EGRESS_CA_FILE: f, JAVA_TOOL_OPTIONS: "-Xmx128m" }, d, []);
  assert.equal(env.HTTPS_PROXY, undefined);
  assert.equal(readFileSync(env.SSL_CERT_FILE, "utf8"), PEM);
  assert.equal(env.JAVA_TOOL_OPTIONS, `-Xmx128m -Djavax.net.ssl.trustStore="${join(d, "egress-truststore.jks")}" -Djavax.net.ssl.trustStoreType=JKS -Djavax.net.ssl.trustStorePassword=changeit`);
  assert.equal(readFileSync(join(d, "egress-truststore.jks")).readUInt32BE(8), 1);
  assert.doesNotMatch(env.JAVA_TOOL_OPTIONS, /proxyHost|proxyPort|aether\.connector/);
});

test("a CA that is not PEM is refused", () => {
  const d = mkdtempSync(join(tmpdir(), "eg-"));
  assert.throws(() => egressEnv({ ETHER_EGRESS_CA: Buffer.from("nope").toString("base64") }, d));
});
