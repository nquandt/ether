// Which files are secret files. Such a file never goes into the diff that
// people see, or into a commit of the runner; a checkpoint keeps it sealed.
// See docs/design/step-files.md, "Secret files".

import { closeSync, openSync, readSync } from "node:fs";
import { join } from "node:path";

const NAMES = new Set(["credentials", "credentials.json", ".npmrc", ".pypirc", ".netrc", "_netrc", ".git-credentials"]);
/** `.env.example` and the like: templates that belong in the repository. */
const TEMPLATE = /\.(example|sample|template|dist|defaults)$/i;

/** Whether a file with this path has the name of a secret file. */
export function isSecretName(path: string): boolean {
  const n = path.slice(path.lastIndexOf("/") + 1).toLowerCase();
  if (/^\.env(\..+)?$/.test(n)) return !TEMPLATE.test(n);
  return NAMES.has(n) || /\.(pem|key|p12|pfx|jks|keystore)$/.test(n) || /^id_(rsa|dsa|ecdsa|ed25519)$/.test(n);
}

/**
 * Two of the names are also those of ordinary repository files: `.npmrc` is
 * secret only with a literal token or password, `.pem` only with a private
 * key. Every other name is secret whatever it holds.
 */
export function holdsSecret(path: string, content: () => Buffer): boolean {
  const n = path.slice(path.lastIndexOf("/") + 1).toLowerCase();
  if (n === ".npmrc") {
    return /^[^#;\n]*(_authToken|_auth|_password)\s*=\s*"?(?!\$\{)[^\s"]/m.test(content().toString("latin1"));
  }
  if (n.endsWith(".pem")) return /PRIVATE KEY/.test(content().toString("latin1"));
  return true;
}

/** Whether a new, not ignored file of the work folder is a secret file. */
export function isSecretFile(work: string, path: string): boolean {
  if (!isSecretName(path)) return false;
  return holdsSecret(path, () => {
    const b = Buffer.alloc(1024 * 1024);
    let fd: number;
    try {
      fd = openSync(join(work, path), "r");
    } catch {
      // Not readable: taken for a secret by its name.
      return Buffer.from("PRIVATE KEY\n_auth=x\n");
    }
    try {
      return b.subarray(0, readSync(fd, b, 0, b.length, 0));
    } catch {
      // A folder (a submodule) with such a name.
      return b.subarray(0, 0);
    } finally {
      closeSync(fd);
    }
  });
}
