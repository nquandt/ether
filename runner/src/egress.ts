// The egress layer, as the sandbox sees it. Calls to the ruled hosts
// (GitHub, Azure DevOps, the configured feeds) go out through a proxy that
// terminates TLS: the node's egress proxy with a leaf of the deployment's
// egress CA (local groups), or the platform's egress proxy with its own CA
// (ACA). The node adds the credential outside the sandbox, so no token is
// ever here. The runner makes every tool it starts (git, Pi, the agent's
// shell) use the proxy and trust that CA:
//
//   ETHER_EGRESS_CA        the CA certificate (base64 of the PEM): public
//   ETHER_EGRESS_CA_FILE   or a CA file that the platform put in the sandbox
//   ETHER_EGRESS_PROXY     the proxy (`http://host:port`), local groups only
//   ETHER_EGRESS_GITHUB    which public GitHub repositories it may read
//
// The CA goes into a bundle with the system's roots, which the usual
// variables name (OpenSSL, curl, Python, pip, npm, Cargo, Git); Node takes
// the CA alone (NODE_EXTRA_CA_CERTS) and the system store
// (NODE_USE_SYSTEM_CA). Where the runner may write the system store (root
// in an image), the CA goes there too, for clients that read only it.
// Clients that carry their own roots (rustls with webpki-roots) or pin a
// certificate do not take it: the node's bypass list passes their hosts
// through undecrypted.

import { spawnSync } from "node:child_process";
import { createHash, X509Certificate } from "node:crypto";
import { accessSync, constants, existsSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";

/** The system root bundles, in the order the runner looks for one. */
export const SYSTEM_BUNDLES = [
  "/etc/ssl/certs/ca-certificates.crt",
  "/etc/pki/tls/certs/ca-bundle.crt",
  "/etc/ssl/cert.pem",
];

/** The variables that take a bundle (the CA and the system roots). */
export const BUNDLE_VARS = [
  "SSL_CERT_FILE",
  "CURL_CA_BUNDLE",
  "REQUESTS_CA_BUNDLE",
  "GIT_SSL_CAINFO",
  "PIP_CERT",
  "NPM_CONFIG_CAFILE",
  "CARGO_HTTP_CAINFO",
];

const LOOPBACK = "127.0.0.1,localhost,.localhost,.ether.test,::1";
// Java compares the host as it is in the URL, so IPv6 has its brackets.
const JAVA_NON_PROXY_HOSTS = "127.0.0.1|localhost|*.localhost|*.ether.test|[::1]";
const JKS_MAGIC = 0xfeedfeed;
// The store holds public certificates only; this password is for JKS integrity.
const JKS_PASSWORD = "changeit";
const JKS_WHITENING = "Mighty Aphrodite";

/**
 * The environment for the sandbox's tools, from the runner's own: the
 * proxy, and the CA files written in `state`. Empty when the sandbox has no
 * egress layer.
 */
export function egressEnv(
  env: NodeJS.ProcessEnv,
  state: string,
  systemBundles: string[] = SYSTEM_BUNDLES,
  /** One more CA: the one of the containers' names (router.ts). */
  names: string | null = null,
): Record<string, string> {
  const out: Record<string, string> = {};
  const proxy = env.ETHER_EGRESS_PROXY;
  let ca: string | null = null;
  if (env.ETHER_EGRESS_CA) {
    ca = Buffer.from(env.ETHER_EGRESS_CA, "base64").toString("utf8");
  } else if (env.ETHER_EGRESS_CA_FILE && existsSync(env.ETHER_EGRESS_CA_FILE)) {
    ca = readFileSync(env.ETHER_EGRESS_CA_FILE, "utf8");
  }
  if (ca === null) return out;
  if (!ca.includes("-----BEGIN CERTIFICATE-----")) throw new Error("ETHER_EGRESS_CA is not a PEM certificate");
  if (names) ca = `${ca.trimEnd()}\n${names}`;
  if (proxy) {
    for (const k of ["HTTPS_PROXY", "HTTP_PROXY", "https_proxy", "http_proxy"]) out[k] = proxy;
    out.NO_PROXY = out.no_proxy = LOOPBACK;
  }
  const caFile = join(state, "egress-ca.pem");
  writeFileSync(caFile, ca);
  const system = systemBundles.find((p) => existsSync(p));
  const roots = system ? readFileSync(system, "utf8") : "";
  const bundle = join(state, "egress-bundle.pem");
  writeFileSync(bundle, `${roots}${roots.endsWith("\n") || !roots ? "" : "\n"}${ca}`);
  const trustStore = join(state, "egress-truststore.jks");
  writeFileSync(trustStore, jksTrustStore(roots, ca));
  for (const k of BUNDLE_VARS) out[k] = bundle;
  out.NODE_EXTRA_CA_CERTS = caFile;
  out.NODE_USE_SYSTEM_CA = "1";
  const javaOptions: string[] = [];
  if (proxy) {
    const parsed = new URL(proxy);
    if (!parsed.hostname || !["http:", "https:"].includes(parsed.protocol)) {
      throw new Error("ETHER_EGRESS_PROXY must be an HTTP proxy URL");
    }
    let host = parsed.hostname;
    if (host.startsWith("[") && host.endsWith("]")) host = host.slice(1, -1);
    const port = parsed.port || (parsed.protocol === "https:" ? "443" : "80");
    javaOptions.push(
      `-Dhttp.proxyHost=${host}`,
      `-Dhttp.proxyPort=${port}`,
      `-Dhttps.proxyHost=${host}`,
      `-Dhttps.proxyPort=${port}`,
      `-Dhttp.nonProxyHosts=${JAVA_NON_PROXY_HOSTS}`,
      "-Daether.connector.http.useSystemProperties=true",
    );
  }
  javaOptions.push(
    javaProperty("javax.net.ssl.trustStore", trustStore),
    "-Djavax.net.ssl.trustStoreType=JKS",
    `-Djavax.net.ssl.trustStorePassword=${JKS_PASSWORD}`,
  );
  out.JAVA_TOOL_OPTIONS = [env.JAVA_TOOL_OPTIONS?.trim(), ...javaOptions].filter(Boolean).join(" ");
  if (process.platform === "win32") {
    // Git for Windows may use Schannel, which reads only the Windows store.
    out.GIT_CONFIG_COUNT = "1";
    out.GIT_CONFIG_KEY_0 = "http.sslBackend";
    out.GIT_CONFIG_VALUE_0 = "openssl";
  }
  return out;
}

/** Write JKS v2 trusted-certificate entries and its SHA-1 integrity digest. */
function jksTrustStore(roots: string, ca: string): Buffer {
  const pems = (s: string) => s.match(/-----BEGIN CERTIFICATE-----[^]*?-----END CERTIFICATE-----/g) ?? [];
  const own = pems(ca);
  const certificates = [...own, ...pems(roots)];

  const entries: Buffer[] = [];
  const seen = new Set<string>();
  for (const [i, certificate] of certificates.entries()) {
    let der: Buffer;
    try {
      der = Buffer.from(new X509Certificate(certificate).raw);
    } catch {
      // One bad root of the image must not stop the sandbox.
      if (i >= own.length) continue;
      throw new Error("ETHER_EGRESS_CA is not a PEM certificate");
    }
    const fingerprint = createHash("sha256").update(der).digest("hex");
    if (seen.has(fingerprint)) continue;
    seen.add(fingerprint);
    entries.push(jksEntry(`ether-root-${entries.length}`, der));
  }

  const header = Buffer.alloc(12);
  header.writeUInt32BE(JKS_MAGIC, 0);
  header.writeUInt32BE(2, 4);
  header.writeUInt32BE(entries.length, 8);
  const body = Buffer.concat([header, ...entries]);
  const passwordBytes = Buffer.from([...JKS_PASSWORD].flatMap((character) => [0, character.charCodeAt(0)]));
  const digest = createHash("sha1")
    .update(passwordBytes)
    .update(JKS_WHITENING, "ascii")
    .update(body)
    .digest();
  return Buffer.concat([body, digest]);
}

function jksEntry(alias: string, certificate: Buffer): Buffer {
  const tag = Buffer.alloc(4);
  tag.writeUInt32BE(2, 0); // trusted certificate entry
  const timestamp = Buffer.alloc(8);
  timestamp.writeBigInt64BE(BigInt(Date.now()), 0);
  const certLength = Buffer.alloc(4);
  certLength.writeUInt32BE(certificate.length, 0);
  return Buffer.concat([
    tag,
    javaUtf(alias),
    timestamp,
    javaUtf("X.509"),
    certLength,
    certificate,
  ]);
}

function javaUtf(value: string): Buffer {
  const encoded = Buffer.from(value, "ascii");
  const length = Buffer.alloc(2);
  length.writeUInt16BE(encoded.length, 0);
  return Buffer.concat([length, encoded]);
}

/** The JVM takes quotes in the variable, but no escapes. */
function javaProperty(key: string, value: string): string {
  return `-D${key}="${value}"`;
}

/**
 * For the agent: what of GitHub this sandbox may read and write
 * (`ETHER_EGRESS_GITHUB`, the deployment's setting: `on`, `off`, or owners
 * and repositories). Null when the node says nothing: no egress layer.
 */
export function githubNote(env: NodeJS.ProcessEnv): string | null {
  const open = env.ETHER_EGRESS_GITHUB;
  if (!open) return null;
  const how =
    "clone and fetch over https, release files, raw files, archives, " +
    "and GET on api.github.com/repos/<owner>/<repo>. No token is needed";
  const write =
    "You may write only to this run's own repository, if it has one. " +
    "Another private repository answers as if it does not exist; do not look for a way around it.";
  if (open === "off") {
    return "GitHub from this sandbox: you may read and write only this run's own repository. An administrator can open public repositories (ETHER_EGRESS_GITHUB).";
  }
  const which = open === "on" ? "any public repository" : `the public repositories of this list: ${open.replaceAll(",", ", ")}`;
  return `GitHub from this sandbox: you may read ${which} (${how}). ${write}`;
}

/**
 * Adds the CAs to the system store where the runner may (root in an image);
 * false where it may not. The store takes one certificate per file.
 */
export function installSystemCa(caFile: string): boolean {
  const dir = "/usr/local/share/ca-certificates";
  const tool = ["/usr/sbin/update-ca-certificates", "/usr/bin/update-ca-certificates"].find((p) => existsSync(p));
  if (!tool || !existsSync(dir)) return false;
  try {
    accessSync(dir, constants.W_OK);
    const all = readFileSync(caFile, "utf8").match(/-----BEGIN CERTIFICATE-----[^]*?-----END CERTIFICATE-----/g) ?? [];
    for (const [i, c] of all.entries()) writeFileSync(join(dir, `ether-egress-ca${i ? `-${i}` : ""}.crt`), `${c}\n`);
  } catch {
    return false;
  }
  return spawnSync(tool, [], { stdio: "ignore" }).status === 0;
}
