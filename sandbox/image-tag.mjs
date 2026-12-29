// Prints the tag of the sandbox image that these files make, the same as
// `tag` in crates/ether-sandbox/src/sandbox_image.rs (the sandbox image workflow
// checks that they agree). With `services`: the tag of the image of the
// services VM, as `image` in crates/ether-sandbox/src/services_image.rs. Run it in the root
// of the repository.
import { createHash } from "node:crypto";
import { readFileSync, readdirSync } from "node:fs";

const dir = (d) => readdirSync(d).map((f) => `${d}/${f}`);
const services = process.argv[2] === "services";
const files = (services
  ? ["services/Dockerfile", "services/runc", "services/package.json", ...dir("services/src"), "runner/package.json", ...["gate", "names", "stream"].map((f) => `runner/src/${f}.ts`)]
  : ["sandbox/Dockerfile", "sandbox/ask.ts", "runner/package.json", ...dir("runner/src"), ...dir("runner/assets")]
).sort();
const h = createHash("sha256");
for (const f of files) h.update(`${f}\0${readFileSync(f, "utf8").replaceAll("\r\n", "\n")}\0`);
const first = (file, re) => re.exec(readFileSync(file, "utf8"))[1].trim();
const name = services
  ? `docker-${first("services/Dockerfile", /^FROM docker:([0-9.]+)-dind@/m)}`
  : `pi-${first("sandbox/Dockerfile", /^ARG PI_VERSION=(.+)$/m)}`;
console.log(`${name}-r${h.digest("hex").slice(0, 12)}`);
