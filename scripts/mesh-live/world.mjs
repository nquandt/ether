// The outside world of the live mesh test (see mesh.mjs), all fake and local:
//
// - a model with the OpenAI chat shape that runs a script: the task's lines
//   that start with "$ " are shell commands, one tool call each; a line
//   "gate <name>" holds the model's answer until POST /gate/<name>. The last
//   answer repeats the output of every command.
// - GitHub's API for one connection (user, repository, branches, PRs), and
//   Git over HTTP (`git http-backend`) over the bare repositories in /git.
//
// GET /gates: the gates that a model call waits at now, and every call.
import { execFileSync, spawn } from "node:child_process";
import { createServer } from "node:http";
import { existsSync, mkdirSync, writeFileSync } from "node:fs";

const REPOS = "/git";
const git = (dir, ...a) => execFileSync("git", a, { cwd: dir, encoding: "utf8" }).trim();

const bare = `${REPOS}/team/app.git`;
if (!existsSync(bare)) {
  mkdirSync(bare, { recursive: true });
  git(bare, "init", "-q", "--bare");
  git(bare, "symbolic-ref", "HEAD", "refs/heads/main");
  git(bare, "config", "http.receivepack", "true");
  const seed = "/tmp/seed";
  mkdirSync(seed, { recursive: true });
  git(seed, "init", "-q");
  writeFileSync(`${seed}/README.md`, "# App\n");
  writeFileSync(`${seed}/.gitignore`, "/local/\n.env\n");
  git(seed, "add", "-A");
  git(seed, "-c", "user.name=Test", "-c", "user.email=test@example.invalid", "commit", "-qm", "First");
  git(seed, "push", "-q", bare, "HEAD:refs/heads/main");
}

// ---- The model ----

const open = new Set();
const waiting = new Map(); // gate -> resolvers
const calls = []; // { task, step }

const textOf = (c) => (typeof c === "string" ? c : (c ?? []).map((p) => p.text ?? "").join("\n"));

function reach(gate) {
  if (open.has(gate)) return Promise.resolve();
  return new Promise((ok) => waiting.set(gate, [...(waiting.get(gate) ?? []), ok]));
}

async function answer(req) {
  const msgs = req.messages ?? [];
  const at = msgs.findLastIndex((m) => m.role === "user" && /^(\$|gate) /m.test(textOf(m.content)));
  if (at < 0) return { text: "Nothing to do." };
  const lines = textOf(msgs[at].content).split("\n");
  const results = msgs.slice(at).filter((m) => m.role === "tool").map((m) => textOf(m.content));
  calls.push({ task: lines[0], step: results.length });
  let n = 0;
  for (const l of lines) {
    if (l.startsWith("gate ") && n === results.length) await reach(l.slice(5).trim());
    if (!l.startsWith("$ ")) continue;
    if (n++ === results.length) return { command: l.slice(2) };
  }
  return { text: `Done: ${lines[0]}\n\n${results.join("\n")}` };
}

async function chat(req, res) {
  const gone = new Promise((ok) => res.on("close", () => ok(null)));
  const a = await Promise.race([answer(req), gone]);
  if (!a) return;
  const id = `w-${Math.random().toString(36).slice(2, 10)}`;
  const delta = a.command
    ? { role: "assistant", tool_calls: [{ index: 0, id: `call_${id}`, type: "function", function: { name: "bash", arguments: JSON.stringify({ command: a.command }) } }] }
    : { role: "assistant", content: a.text };
  const chunk = (d, finish, usage) =>
    `data: ${JSON.stringify({ id, object: "chat.completion.chunk", model: "script", choices: [{ index: 0, delta: d, finish_reason: finish }], ...(usage && { usage }) })}\n\n`;
  res.writeHead(200, { "content-type": "text/event-stream" });
  res.write(chunk(delta, null));
  res.write(chunk({}, a.command ? "tool_calls" : "stop", { prompt_tokens: 100, completion_tokens: 10, total_tokens: 110 }));
  res.end("data: [DONE]\n\n");
}

// ---- GitHub ----

const pulls = [];
const headOf = (b) => {
  try {
    return git(bare, "rev-parse", "--verify", "-q", `refs/heads/${b}`);
  } catch {
    return null;
  }
};
const pull = (p) => ({
  number: p.n, title: p.title, body: p.body, state: "open", merged_at: null,
  html_url: `https://github.example/team/app/pull/${p.n}`,
  head: { sha: headOf(p.head) ?? "", ref: p.head },
  base: { ref: p.base, repo: { private: true } },
});

function api(method, url, body) {
  const p = url.pathname.replace(/^\/api/, "");
  if (p === "/user") return { login: "ether-bot", id: 7, name: "Ether Bot" };
  const m = /^\/repos\/team\/app(?:\/(.*))?$/.exec(p);
  if (!m) return null;
  const rest = m[1] ?? "";
  if (rest === "") return { default_branch: "main", private: true };
  if (rest === "pulls" && method === "GET") {
    const head = (url.searchParams.get("head") ?? "").split(":")[1];
    return pulls.filter((x) => x.head === head).map(pull);
  }
  if (rest === "pulls") {
    pulls.push({ n: pulls.length + 1, head: body.head, base: body.base, title: body.title, body: body.body });
    return pull(pulls.at(-1));
  }
  if (/^pulls\/\d+$/.test(rest)) return pull(pulls[+rest.split("/")[1] - 1]);
  if (rest.endsWith("/check-runs")) return { total_count: 0, check_runs: [] };
  if (rest.startsWith("branches/")) {
    const sha = headOf(decodeURIComponent(rest.slice(9)));
    return sha && { name: rest.slice(9), commit: { sha } };
  }
  return []; // comments, reviews, the protected branches
}

// ---- Git over HTTP ----

function backend(req, res, url) {
  const h = req.headers;
  const cgi = spawn("git", ["http-backend"], {
    env: {
      PATH: process.env.PATH, GIT_PROJECT_ROOT: REPOS, GIT_HTTP_EXPORT_ALL: "1", REMOTE_USER: "ether",
      PATH_INFO: url.pathname, QUERY_STRING: url.search.slice(1), REQUEST_METHOD: req.method,
      CONTENT_TYPE: h["content-type"] ?? "", HTTP_CONTENT_ENCODING: h["content-encoding"] ?? "",
      GIT_PROTOCOL: h["git-protocol"] ?? "",
      ...(h["content-length"] && { CONTENT_LENGTH: h["content-length"] }),
    },
    stdio: ["pipe", "pipe", "inherit"],
  });
  cgi.stdin.on("error", () => {});
  req.pipe(cgi.stdin);
  let head = Buffer.alloc(0);
  let sent = false;
  cgi.stdout.on("data", (d) => {
    if (sent) return void res.write(d);
    head = Buffer.concat([head, d]);
    const end = head.indexOf("\r\n\r\n");
    if (end < 0) return;
    const fields = head.subarray(0, end).toString().split("\r\n").map((l) => l.split(": "));
    const status = fields.find(([k]) => k === "Status")?.[1];
    res.writeHead(status ? parseInt(status) : 200, Object.fromEntries(fields.filter(([k]) => k !== "Status")));
    sent = true;
    res.write(head.subarray(end + 4));
  });
  cgi.stdout.on("end", () => res.end());
}

createServer(async (req, res) => {
  const url = new URL(req.url, "http://world");
  if (url.pathname.startsWith("/team/")) return backend(req, res, url);
  let raw = "";
  for await (const d of req) raw += d;
  const body = raw ? JSON.parse(raw) : null;
  const json = (v, s = 200) => res.writeHead(s, { "content-type": "application/json" }).end(JSON.stringify(v));
  if (url.pathname === "/v1/chat/completions") return chat(body, res);
  if (url.pathname === "/gates") return json({ waiting: [...waiting.keys()], calls, pulls: pulls.length });
  if (url.pathname.startsWith("/gate/")) {
    const g = url.pathname.slice(6);
    open.add(g);
    for (const ok of waiting.get(g) ?? []) ok();
    waiting.delete(g);
    return json({});
  }
  const v = api(req.method, url, body);
  return v ? json(v) : json({ message: "Not Found" }, 404);
}).listen(80, () => console.log("world is up"));
