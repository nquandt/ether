// Prints the tag of the sandbox image that these files make, the same as
// `tag` in crates/ether/src/sandbox_image.rs (the sandbox image workflow
// checks that they agree). Run it in the root of the repository.
import { createHash } from "node:crypto";
import { readFileSync, readdirSync } from "node:fs";

const dir = (d) => readdirSync(d).map((f) => `${d}/${f}`);
const files = [
  "sandbox/Dockerfile", "sandbox/ask.ts", "runner/package.json", ...dir("runner/src"), ...dir("runner/assets"),
].sort();
const h = createHash("sha256");
for (const f of files) h.update(`${f}\0${readFileSync(f, "utf8").replaceAll("\r\n", "\n")}\0`);
const pi = /^ARG PI_VERSION=(.+)$/m.exec(readFileSync("sandbox/Dockerfile", "utf8"))[1].trim();
console.log(`pi-${pi}-r${h.digest("hex").slice(0, 12)}`);
