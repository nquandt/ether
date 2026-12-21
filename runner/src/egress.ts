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
import { accessSync, constants, copyFileSync, existsSync, readFileSync, writeFileSync } from "node:fs";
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

const LOOPBACK = "127.0.0.1,localhost,::1";

/**
 * The environment for the sandbox's tools, from the runner's own: the
 * proxy, and the CA files written in `state`. Empty when the sandbox has no
 * egress layer.
 */
export function egressEnv(
  env: NodeJS.ProcessEnv,
  state: string,
  systemBundles: string[] = SYSTEM_BUNDLES,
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
  for (const k of BUNDLE_VARS) out[k] = bundle;
  out.NODE_EXTRA_CA_CERTS = caFile;
  out.NODE_USE_SYSTEM_CA = "1";
  if (process.platform === "win32") {
    // Git for Windows may use Schannel, which reads only the Windows store.
    out.GIT_CONFIG_COUNT = "1";
    out.GIT_CONFIG_KEY_0 = "http.sslBackend";
    out.GIT_CONFIG_VALUE_0 = "openssl";
  }
  return out;
}

/** Adds the CA to the system store where the runner may (root in an image); false where it may not. */
export function installSystemCa(caFile: string): boolean {
  const dir = "/usr/local/share/ca-certificates";
  const tool = ["/usr/sbin/update-ca-certificates", "/usr/bin/update-ca-certificates"].find((p) => existsSync(p));
  if (!tool || !existsSync(dir)) return false;
  try {
    accessSync(dir, constants.W_OK);
    copyFileSync(caFile, join(dir, "ether-egress-ca.crt"));
  } catch {
    return false;
  }
  return spawnSync(tool, [], { stdio: "ignore" }).status === 0;
}
