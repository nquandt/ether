// A fake mise for tests: the two commands that the runner uses. The tools
// are the lines of .tool-versions in its folder; an installed one is a file
// in MISE_DATA_DIR. FAKE_MISE picks how it goes: `ok` (default), `blocked`,
// `github` (blocked at GitHub), `fault` (a connection fault on the first
// install only), `down` (one on each install), `partial` (only the first tool installs), `hang` (the install never
// ends), `bad` (the version file cannot be read).

import { existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";

const how = process.env.FAKE_MISE ?? "ok";
const data = process.env.MISE_DATA_DIR ?? ".";
const file = join(process.cwd(), ".tool-versions");
const tools = existsSync(file)
  ? readFileSync(file, "utf8").split("\n").filter(Boolean).map((l) => l.trim().split(" ") as [string, string])
  : [];
const mark = (name: string, version: string): string => join(data, `${name}-${version}`);
const fail = (lines: string[]): never => {
  process.stderr.write(`${lines.join("\n")}\n`);
  process.exit(1);
};

if (process.argv[2] === "ls") {
  if (how === "bad") fail(["mise::config::parse_error", "", "  × Invalid TOML in config file"]);
  const out: Record<string, unknown[]> = {};
  for (const [name, version] of tools) {
    if (!existsSync(mark(name, version))) out[name] = [{ version, requested_version: version, source: { path: file } }];
  }
  process.stdout.write(JSON.stringify(out));
} else {
  mkdirSync(data, { recursive: true });
  if (how === "hang") setInterval(() => {}, 3_600_000);
  else if (how === "blocked" || how === "github") {
    const url = how === "github" ? "https://github.com/a/b/releases/x" : "https://dl.example.com/x";
    fail([
      `mise WARN  HTTP GET ${url} attempt 1 failed after 1ms (transient): error; retrying in 1s`,
      "mise ░░░░░░░░░░░░░░░░ 0/1 · 3.0s",
      `mise ERROR Failed to install core:x@1: HTTP status client error (403 Forbidden) for url (${url})`,
      "mise ERROR Version: 1 linux-x64",
    ]);
  } else if (how === "down" || (how === "fault" && !existsSync(join(data, "tried")))) {
    writeFileSync(join(data, "tried"), "");
    fail([
      "mise ERROR Failed to install core:x@1: error sending request for url (https://dl.example.com/x)",
      "mise ERROR tcp connect error: Connection timed out (os error 110)",
    ]);
  } else {
    for (const [i, [name, version]] of tools.entries()) {
      if (how === "partial" && i > 0) fail([`mise ERROR Failed to install ${name}@${version}: no such version`]);
      writeFileSync(mark(name, version), "");
    }
  }
}
