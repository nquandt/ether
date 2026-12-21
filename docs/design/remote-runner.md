# Remote sandbox runner (Container Apps)

Status: design, 2026-12-20. Not built. Decided (see "Runner in the sandbox" in [decisions.md](../decisions.md#runner-in-the-sandbox-2026-12-20)):

- the in-sandbox runner, which owns the workspace;
- Git through the node's Git proxy;
- Pi first through `pi --mode rpc -na` inside the sandbox, the SDK later behind a gate test;
- Ether's own harness-neutral protocol;
- one execution model for every kind, the Container Apps kind first.

Also decided: model calls and Git calls over the runner connection, and the node key from a secret store in the cloud. The rest of this page is a draft until the owner answers the open questions at the end.

Goal: agent runs work when the Ether node itself runs in Azure Container Apps, and each run executes in an Azure Container Apps sandbox (a sandbox in a sandbox group, the dynamic sessions feature). This page says what is missing, the design, how it behaves in the cloud and on one computer, and the first milestone. Nothing here calls Azure. The Azure parts are marked "confirm" until the proof test and the preflight say they hold.

The design follows a pattern that worked in an earlier internal project: the harness lives inside the sandbox, next to a small runner that dials out to the control side. The node never connects in to a sandbox.

**The rule for the node: control plane only.** The node holds the leases, the store, the checkpoints, the credentials, and the effects at the Git host (the PR and its comments). It does no workspace work: no clone, no diff, no commit, no push from a working tree. Everything the node adds beyond the control plane is an optimization, such as the Git mirror cache in section 6, and everything works with it off.

## 1. The two gaps

Execution today is host-local, and the inference gateway is loopback-only. Both assume that the sandbox runs on the node's own computer.

**Gap 1: execution transport.** The node runs `docker run -i` or `msb run --stream` as a child process ([harness.rs](../../crates/ether/src/harness.rs) `Pi::start`). It:

- clones the repository on the node with the Git credential, then bind-mounts the clone at `/work` and Pi's agent folder at `/root/.pi/agent`;
- talks to `pi --mode rpc` over the child's stdin and stdout, one JSON value per line (`Pi::send`, `Pi::next`);
- reads Pi's session from the mounted folder (`Pi::session`, the newest `.jsonl`), and the change with `git diff` in the mounted clone ([runner.rs](../../crates/ether/src/runner.rs) `Job::diff`);
- commits and pushes from the same clone (`Job::ship`).

A Container Apps sandbox has none of this: no child process of the node, no stdin pipe, no bind mount, no shared disk.

**Gap 2: gateway reachability.** Pi calls models only at `<gateway>/gw/<run token>/...`, and the node adds the real credential ([gateway.rs](../../crates/ether/src/gateway.rs) `handle`; [harness.rs](../../crates/ether/src/harness.rs) `models_json`, `gateway_base`). Since PR #64 the gateway listens on loopback only (plus the Docker bridge on Linux). A sandbox in a sandbox group cannot reach the node's loopback.

**What stays.** The inference gateway pattern stays and now covers Git as well:

- no model key and no Git credential in the sandbox;
- a run token as the sandbox's only key, for models and for Git;
- the path allowlist, the per-run limits and the `gwcall` audit of the open gateway-hardening work.

Only how the sandbox reaches the gateway changes.

## 2. The model: a runner inside the sandbox that dials out

The sandbox image gets one more program: **`ether-runner`**. The node starts a sandbox with the runner as its entry point and gives it three values:

- the node's sandbox address;
- the run ID with its lease epoch;
- a runner token for this one sandbox.

The runner:

1. **Dials out** to the node over a private route (section 7): one WebSocket to the node's sandbox listener. The node needs no inbound access to the sandbox, and no platform exec stream is used.
2. **Makes the workspace itself** (section 5). It clones `/work` through the node's Git proxy, checks out the base and the run branch, and applies the saved change. It owns `/work` and the harness's session folder inside the sandbox.
3. **Runs the harness** through a harness adapter. Pi is the first adapter: `pi --mode rpc -na` runs as the runner's own child. Its stdin and stdout are local to the sandbox and never cross the boundary. Pi's SDK replaces the child later, behind a gate test (section 3).
4. **Streams events up** (text, messages with usage, tool starts and ends, settled) and takes **commands down** (a turn, steer, the result of an Ether tool, ship, cancel, stop).
5. **Pushes a checkpoint out** at each checkpoint: the session and the change, which the runner computes in `/work`. The node commits it to the store, as it does today. A run then resumes on any node from the store, never from the sandbox.
6. **Ships**: when the node says `ship`, the runner commits and pushes the run branch through the Git proxy (section 5).
7. **Serves Ether's tools** (`ask_person`, the recall tools, later the tool registry) as the adapter's tools (section 3). A call goes up the connection as a tool call; the node runs it with its own checks and sends the result down.
8. **Carries model calls and Git calls** to the run-scoped gateway and Git proxy (sections 6 and 7).
9. **Ends itself** when the node says so. It also ends when it cannot reach its node for 60 s: it cancels the harness and exits. The node or the sweep deletes the sandbox (section 5); the runner never does.

### The protocol is Ether's own and harness-neutral

The node speaks one protocol to every runner; Pi's shapes stay inside the Pi adapter.

| Direction | Message | Meaning |
| --- | --- | --- |
| up | `hello` | Protocol version, run ID, epoch, runner token, runner version, harness name and version, and the operations each side knows |
| down | `stage` | The Git block: the remote as a path on the runner's local forward, the base, the run branch, the commit author (name and email), the clone options (partial clone, a reference repository). Also: the saved diff with its base and start, the saved session (opaque to the node), a pending answer, the instructions, the model, and the tool list (chunked) |
| down | `turn`, `steer` | A new prompt; a message into the running turn |
| down | `ship` | Commit with this message and push the run branch |
| down | `cancel`, `stop` | Abort the turn; end the harness and close |
| up | `text`, `message`, `tool_start`, `tool_end`, `settled`, `error` | Harness events in neutral form (see below) |
| up | `shipped` | The commit that is now the head of the run branch, and whether a push happened; or the push's error |
| up / down | `tool_call` / `tool_result` | A call of an Ether tool, and its result from the node |
| up | `ckpt` | A checkpoint: the session (opaque bytes, tagged with the harness and its session format version) and the change (diff against base, diff against start, numstat) |
| both | `ping`, `ack` | Liveness; the node acks each event and checkpoint after it has handled or committed it |

The harness events in neutral form:

- `text`: a text delta;
- `message`: a finished message with its text, usage, cost and stop reason;
- `tool_start`: a tool with its name and arguments;
- `tool_end`: the end of a tool with its result and error flag;
- `settled`: the harness will not continue by itself (with `aborted`);
- `error`: a harness failure with its reason.

How the connection behaves:

- **One WebSocket**, opened by the runner, to `/runner` on the sandbox listener. WebSocket, because a sandbox with egress in deny mode may allow only plain HTTP with an upgrade to one host (seen in the earlier project; confirm in the proof test).
- **Refusals.** The node refuses a wrong token, an old epoch (a fenced run), and a second connection for the same sandbox.
- **Reconnect.** The runner keeps unacked messages. After a short network break it reconnects with the last ack and sends the rest. A break longer than 60 s ends the run on that sandbox.
- **Checkpoint order.** The runner sends `ckpt` right before the event that caused it: a finished assistant message, and the end of a tool that can change files (`write`, `edit`, `bash`). These are the points where the node commits today (`on_assistant`, `on_tool`), so the step, the session and the diff still go into one store commit.
- **Session operations move into the adapter.** Today the node edits Pi's session format itself:
  - `with_cwd` moves a session to a new folder;
  - `with_answer` adds the answer of an open `ask_person` as its result.

  With the neutral protocol the node stores the session as opaque bytes. `stage` carries the session plus a pending answer, and the Pi adapter applies both. The node keeps its own copies only until the stdio path is removed.
- **Additive changes only**, as on the supervisor channel: both sides list their operations in `hello`; an unknown operation gets "unknown".

### The platform exec stream: a note

The platform's exec stream could carry a harness's stdin and stdout from the node. It is not part of this design, for four reasons:

- The earlier project never tested its non-TTY mode, and a TTY changes bytes.
- The node would need the exec right and a long-lived stream into each sandbox.
- Files would need another path.
- It does not solve gap 2.

It stays a note in case the private route fails in the proof test.

## 3. Pi in the runner: `pi --mode rpc -na` first, the SDK behind a gate

Pi 1.5.2 (the version in the sandbox image) has two ways in:

- **RPC mode:** `pi --mode rpc`, JSON lines on stdin and stdout, as the node uses today.
- **The SDK:** `createAgentSession` makes an in-process `AgentSession`. It has:
  - `prompt`, `steer`, `followUp` and `abort`;
  - `subscribe`, with the same session events that RPC mode prints (`message_update`, `message_end`, `tool_execution_start`, `tool_execution_end`, `agent_settled`);
  - custom tools (`customTools`, `defineTool`);
  - a `SessionManager` that writes the same JSONL session files (format version 3) as the CLI (`SessionManager.create(cwd, dir)`, `SessionManager.open(path)`).

  See `docs/sdk.md` and `docs/session-format.md` in the package.

| | **SDK: the runner embeds Pi** | **RPC: the runner spawns `pi --mode rpc -na`** |
| --- | --- | --- |
| Ether tools | Native tools of the session: a tool's `execute` sends `tool_call` and awaits `tool_result` | One generic extension that the adapter writes into the sandbox; each tool's `execute` calls the adapter on its loopback port, which sends `tool_call` and returns `tool_result`. `ask_person` becomes such a tool too, with no UI dialog |
| Neutral protocol | The adapter maps typed session events and calls | The adapter parses Pi's lines and writes Pi commands; the bytes never leave the sandbox |
| Session file | Known path (`session.sessionFile`); `SessionManager.open` to resume | `--session-dir` and `--session <file>`, as today |
| Repository files | Not proved: no SDK equivalent of `-na` has been found yet | `-na` keeps the repository's extensions, skills and settings out of the run, as today |
| Coupling to Pi | The SDK's TypeScript API; a break shows as a type error at build | The RPC contract (documented JSON lines); looser |
| Failure | Pi and the runner are one process; a Pi crash ends the runner (the run resumes from the store) | The runner outlives a Pi crash and reports it |

**Decided: RPC mode first, inside the sandbox.** Safety wins: `-na` is proved, and the SDK's equivalent is not. The adapter runs `pi --mode rpc -na` as its own child with the arguments that `Pi::start` builds today. The stdio pipe is local to the sandbox; the node only sees Ether's protocol.

**The switch to the SDK** is an adapter change behind two gates:

1. **No repository files.** A test opens an SDK session in a workspace that holds a `.pi/` folder (an extension, a skill, a prompt template and settings) plus context files. It must prove that the session loads none of them, and no more of them than the RPC adapter with `-na` loads (through an Ether-owned resource loader, or an SDK option). The same test runs against the RPC adapter as the baseline. The switch waits until it passes.
2. **Tool parity.** The CLI loads `codemode`, `tool_search` and MCP as built-in extensions; SDK sessions do not. The SDK adapter adds the same ones (`createCodemodeExtension`, `createToolSearchExtension`), or the pull request that switches states the change in the run's tool set.

Also to check at the switch:

- the system prompt addition (`--append-system-prompt` today);
- the `ether` provider and model from `models.json`;
- retry and compaction defaults equal to the CLI's.

**The runner is written in TypeScript** on the image's Node, so the SDK switch replaces the adapter, not the runner. The protocol types are written once as a JSON schema and checked on both sides (Rust on the node).

**Version pinning.**

- **One Pi version in two places.** The sandbox image pins Pi by exact version (`PI_VERSION`, today 1.5.2), as now. The runner's `package.json` pins `@earendil-works/pi-coding-agent` to the same exact version, with a lockfile (for the SDK types and, later, the SDK). A test fails the build if the two differ, like `the_image_names_follow_the_pi_version`.
- **A session check in CI.** CI runs one Echo-model run through the runner and checks the session file: it opens again, and the adapter's `with_cwd` and `with_answer` give a session that resumes.
- **Session format versions.** `hello` reports the harness name and version and the session format version, and each checkpoint tags its session with them. A node refuses to stage a session whose format version the runner does not list as readable. Pi migrates older session versions on load, so a newer Pi reads older sessions.
- **Upgrades.** A Pi upgrade is one pull request: the image tag, the runner pin and the tests.

## 4. One execution model for all kinds, or only for the cloud

Today there are three kinds: microsandbox (the default), Docker (the fallback) and Host (tests only), all through a node-side clone, bind mounts and the child's stdio. There are two choices:

- **A. The runner for every kind.** Docker, microsandbox and Host start `ether-runner`. No bind mounts, no stdio pipe, no clone on the node.
- **B. The runner only for the cloud kind.** The local kinds stay as they are.

| | **A. The runner for every kind** | **B. The runner only for the cloud kind** |
| --- | --- | --- |
| Code paths | One: workspace, harness, events, Ether tools, checkpoints, Git, gateway, resume. A local driver only creates and deletes a sandbox | Two: the stdio path and the runner path, each with its own bugs and tests |
| Resume | The same everywhere: every run checkpoints from inside the sandbox, so CI proves the cloud's resume on every local run | Local runs resume from node-local files; the cloud path is proved only where Azure is |
| Security | No node folder and no credential in any sandbox. The gateway and the Git proxy bind a run token to its runner connection. This gives Docker Desktop and microsandbox the binding that gateway-hardening leaves out (it binds by address on Docker Engine on Linux only). Egress can shrink to the sandbox listener | The local gaps stay: no binding on Docker Desktop and microsandbox, and node folders shared into the sandbox |
| Local performance | A clone through the Git proxy per run start, over loopback. After the first run of a repository it is served from the node's mirror cache (section 6), with no fetch from the host. A partial clone (`--filter=blob:none`), or a reference to the read-only mirror for Docker and microsandbox, keeps time and disk per run near the size of the working tree. A checkpoint is a diff and the session, about what the node computes today. With the cache off, each run start fetches from the host, which is still correct | No change |
| Debugging | `/work` lives in the sandbox and the node holds no clone. The run shows the change as today (the checkpoint's diff). For a closer look at a running run: `docker exec` or `msb` into the sandbox on one computer, the platform's console in the cloud. After a run: its branch, or the diff in the store | The clone is on the node during the run |
| Cost to build | Larger: the runner, the protocol, the Git proxy, and the move of every kind | Smaller first, then a second path to keep forever |

**Decided: A, in two steps.**

1. Build the runner, the Git proxy and the cloud kind first (the milestone in section 10). The runner also runs under the Docker driver in CI from day one, since that is how the protocol is tested.
2. After the milestone, move Docker and microsandbox onto the runner. The current local path stays until the moved kinds pass the same tests (`tests/` resume, githost, gateway, and a real run per kind): the node-side clone in the node's work folder, the bind mounts of the clone and Pi's folder, and the stdio pipe. Then it is removed. Host becomes the runner as a plain Node process on loopback.

The reasons:

- one resume path, proved on every run;
- no workspace work on the node;
- a binding per connection for every kind, which closes the open binding gap;
- no node folder and no credential in any sandbox.

The cost, a clone per run start, is small with the mirror cache and a partial clone.

A note on the runner token inside the sandbox: the agent's `bash` runs as a child of the runner and could read the runner's environment. The runner reads its token at start and removes it from its environment. The node accepts only one connection per sandbox, so a copied token cannot open a second one. Running the agent's tools as another user in the image is a later hardening.

## 5. The driver, the call sites, the workspace and recovery

The runner protocol carries the run, so the driver only makes, finds and deletes sandboxes.

```rust
/// Makes and deletes sandboxes of one kind. Every kind starts `ether-runner`.
#[async_trait]
pub trait SandboxDriver: Send + Sync {
    fn kind(&self) -> SandboxKind;
    /// Whether this node can run sandboxes, for its slots (`check_slots`).
    async fn probe(&self) -> Result<bool, String>;
    /// Starts a sandbox for `run` at `epoch`; its runner dials the node with
    /// the token in `boot`. The name and labels carry the run and the epoch.
    async fn create(&self, run: &str, epoch: u64, boot: &RunnerBoot) -> Result<SandboxRef, String>;
    /// Deletes a sandbox; no error if it is gone.
    async fn destroy(&self, sb: &SandboxRef) -> Result<(), String>;
    /// This deployment's sandboxes that the driver sees, with their labels, for the sweep.
    async fn list(&self) -> Result<Vec<SandboxRef>, String>;
}

/// The node's side of one runner connection (harness-neutral).
pub struct RunnerConn { /* the WebSocket, the ack state, the gateway and Git routes */ }
impl RunnerConn {
    pub async fn stage(&mut self, s: Staging) -> Result<(), String>; // Git block, diff, session, answer, tools
    pub async fn send(&mut self, m: Down) -> Result<(), String>;     // turn, steer, tool_result, ship, cancel
    pub async fn next(&mut self) -> Option<Up>;                      // events, tool_call, ckpt, shipped, exit
    pub async fn ack(&mut self, seq: u64);
    pub async fn stop(self);
}
```

- **Interrupt** is `cancel` (abort the turn) or `stop`.
- **Resume** is a new sandbox staged from the store. There is no re-attach to a living sandbox in V1 (a later optimization).
- **A run that waits for `ask_person`** keeps today's two ways. While the sandbox lives, the answer goes down as `tool_result`. If the run was suspended or moved, the answer goes into `stage` and the adapter adds it to the session.
- **Kinds:**
  - `Docker`: `docker run` with the runner as the command, no mount of a clone;
  - `Microsandbox`: `msb run` the same way;
  - `Host`: the runner as a plain process;
  - a new `ContainerAppsSandbox`: a sandbox in one sandbox group, through its data-plane API, with the node's managed identity.

### Call sites that change

| Where | Today | With the runner |
| --- | --- | --- |
| [runner.rs](../../crates/ether/src/runner.rs) `place` (~507) | Slots are this computer's sandboxes | Unchanged; for the cloud kind `slots` is a concurrency cap |
| `run_inner` workspace (~1190–1264) | Clone into the node's work folder with the Git credential, check out the branch, apply the saved diff; the harness works there | None on the node. `stage` carries the Git block (proxy remote, base, branch, author) and the saved diff with its base and start. The runner clones and applies the diff (see "The workspace") |
| `run_inner` gateway (~1293) | `gateway::open` (gateway-hardening: `open_run`, then `bind_source` for Docker on Linux) | `open_run`, which now also opens the run's Git scope (the repository and the run branch). Then the token is bound to the runner connection, a new kind of binding next to `bind_source` |
| `run_inner` harness (~1294–1311) | `Spec`, `Pi::start` | `driver.create`, wait for `hello`, then `stage` with the instructions, model and tool list that `Spec` holds today |
| `run_inner` end (~1312–1316) | `drive`, then `pi.session()`, `pi.stop()` | `drive`, then the last checkpoint's session, `conn.stop()`, `driver.destroy()` |
| `drive` (~1435), `check` (~1515) | Pi's events by name; `pi.send` of `prompt`, `steer`, `abort`, `extension_ui_response` | Neutral events; `turn`, `steer`, `cancel`, `tool_result`. `ckpt` is held for the next step's commit, then acked |
| `on_assistant` (~1601), `on_tool` (~1724), `diff` (~1830) | `pi.session()` reads a file; `self.diff(ws)` runs git in the node's clone | Both come from the held checkpoint; the runner runs the same `git diff` in `/work` |
| `on_ui` (~1767) | Pi's UI dialog becomes a question | A `tool_call` of `ask_person` becomes the question; the answer is a `tool_result` |
| Answer after a suspend (~1146) | `harness::with_answer` on the saved session | The answer goes into `stage`; the adapter applies it |
| `ship` (~1331, ~1861) | Commit, `ls-remote`, push and open the PR, all from the node's clone | The node sends `ship` with the commit message. The runner commits and pushes through the Git proxy and answers `shipped`. The node records the Push step from the proxy's audit, checks the branch head with `ls-remote`, and opens the PR as an outbox effect (see "Exactly one PR") |
| `GitCtx` (~866) `auth`, `author` | Builds the clone and push URL and header; the author for the commit | `auth` serves only the Git proxy and the node's `ls-remote`. `author` goes into `stage` |
| [harness.rs](../../crates/ether/src/harness.rs) `Pi::start`, `send`, `next`, `session`, `stop`, `with_cwd`, `with_answer` | Spawn, stdio, session edits | Move into the runner's Pi adapter (which still spawns `pi --mode rpc -na`, inside the sandbox); removed from the node with the stdio path |
| `gateway_base` (~102), [node.rs](../../crates/ether/src/node.rs) (~340) | A host name per kind | The address the runner dials, per kind. Pi and git use the runner's local forward (section 7), the same for every kind |
| `check_slots` (~529) | `msb doctor`, `docker info` | `driver.probe()`; for the cloud kind, a list call on the sandbox group |
| [gateway.rs](../../crates/ether/src/gateway.rs) | `/gw/<run token>/...` for models; `ether_tool` (recall over `/gw/.../ether/...`) | Adds `/git/<run token>/...`, the Git proxy (section 6). Ether tools arrive as `tool_call` on the connection; `/gw` serves model calls only |
| [config.rs](../../crates/ether/src/config.rs) `sandbox` | `microsandbox`, `docker`, `host` | Adds the cloud kind and its settings: the sandbox group's resource ID, the image, the node's private sandbox address. Adds the Git proxy's limits and the mirror cache (on or off, a size cap) |

This also changes the tool design in "Agent tools" in [decisions.md](../decisions.md). The registry's Pi exposure becomes the tools of the runner's Pi adapter, fed by the tool list in `stage` and called over the runner connection: through the adapter's generic extension while it runs RPC mode, and as native tools after the SDK switch. It is updated there. The MCP endpoint per run token is unchanged.

**No code in this pull request**, for two reasons:

- The open gateway-hardening work changes the same lines (`run_inner` around `Pi::start`, and `harness.rs`), so a trait now would collide with it.
- With the runner, Pi's start and the workspace move out of the node, so a trait over today's kinds would be rewritten in the build slice.

### The workspace

The runner makes `/work` in the sandbox. The node holds no working clone.

1. **Clone through the proxy.** `git clone <forward>/git/<host>/<owner>/<repo>.git /work`, with `--filter=blob:none` when `stage` asks for a partial clone, or `--reference` to a read-only mirror when the driver gave one (section 6). The remote in `/work/.git/config` is the runner's local forward with no token and no credential. The forward adds the run token on the way to the node, and the node adds the Git credential.
2. **Check out.** The runner fetches the base, and the run branch if it exists on the remote (`git ls-remote` through the proxy). It checks out the run branch from the remote if it exists, else creates it from the base.
3. **Apply the saved diff** by the same start rule as `run_inner` today: if the head equals the diff's start, apply the diff against start; else apply the diff against base on the base. A diff that does not apply is reported as an `error` before the first turn, as today.
4. **Author.** `stage` carries the commit author that `GitCtx` makes today: the person the run acts as, with their host identity, or "<worker> (Ether agent)" for an agent. The runner sets it with `-c user.name` and `-c user.email` at each commit. Nothing goes into a global Git config.
5. **Checkpoints** run `git diff` against base and start and `--numstat` in `/work`, as `Job::diff` does on the node today.
6. **Ship.** On `ship` the runner runs `git add -A`, commits with the given message and the author if anything changed, and pushes `HEAD:refs/heads/<run branch>` through the proxy, with no force. It answers `shipped` with the head commit and whether a push happened. A push that finds the remote at the same commit sends nothing.

The agent's own `git` in `bash` uses the same remote, so it is under the same policy: it can fetch the repository and push only the run branch.

### Recovery

- **Out, at each checkpoint:** the session and the diff go over the connection into the store with the step. A node that dies loses at most the steps after the last commit, as today.
- **Resume elsewhere:** the next node to take the run (lease expired, `RunTake` with a new epoch) opens a new run token and stages a new sandbox from the store. The runner clones through the proxy and applies the saved diff, and the adapter opens the saved session. Nothing is read back from the old sandbox. A run that ended its turns but lost its sandbox before ship is resumed the same way, only to ship.
- **Exactly one PR.**
  - **Push.** Only the runner pushes, and only on `ship`, only the run branch (the proxy refuses every other ref) and with no force. The old epoch's run token is closed when the run is taken, so a sandbox of an old epoch can no longer push.
  - **Push step.** The node records the Push step from the proxy's audit of that receive-pack (old and new commit).
  - **PR.** The node checks the head with `ls-remote` and opens the PR as an effect in the outbox of PR #65 (open). The effect is idempotent: `open_pull` returns the open PR of the branch if there is one, and a marker in the PR body names the run, so a retry from any node finds the same PR. The run keeps its `pr`, and Inbox items keep their `key_id` IDs.
  - **A node that dies during ship** leaves nothing, a pushed branch, or a PR. The next node resumes, ships again (a push is then a no-op or a fast-forward), and the effect finds the PR. No new idempotency key is needed.
- **What the node does here is orchestration, not workspace work:** the leases, the store, the checkpoints it receives, the PR and comment effects, and `ls-remote` checks of the branch head. None of it needs a working tree.
- **Old sandboxes.**
  - A sandbox's name and labels carry the run ID and the epoch.
  - Before it creates a sandbox, the node deletes the run's sandboxes of an older epoch.
  - Every few minutes the leader of the deployment space sweeps: a sandbox whose run is not running, or whose epoch is older than the run's, is deleted.
  - A dead node's runner has already exited, 60 s after it lost the node.
  - As a backstop, cloud sandboxes get the platform's idle-suspend policy, and the sweep deletes suspended ones.

## 6. The Git proxy

Git follows the same rule as models: the sandbox gets a run token and a path on the node; the node adds the credential on the way out.

**The route.** On the sandbox listener: `/git/<run token>/<host>/<owner>/<repo>.git/...`, a Git smart-HTTP reverse proxy. It serves only:

- `GET info/refs?service=git-upload-pack` and `POST git-upload-pack` (fetch, clone, `ls-remote`);
- `GET info/refs?service=git-receive-pack` and `POST git-receive-pack` (push).

Every other path is a 404, and every other service, Git LFS included, is refused for now. The node sends the request to the real remote of the run's Git connection. It drops any `Authorization` header from the sandbox and adds the credential that `git_conn` and `GitCtx::auth` pick today: a GitHub app or personal token, an ADO credential, and later a managed identity for ADO. The `Git-Protocol` header passes through, so protocol v2 works for fetch.

**Policy, per run token:**

- **The repository.** Only the run's project repository. `<host>/<owner>/<repo>` must equal it, or the call is a 404.
- **Fetch.** Upload-pack serves any ref of that repository.
- **Push.** The proxy reads the ref-update commands at the start of the receive-pack request: the pkt-lines before the pack, at most 64 KiB, or the call is refused. It allows exactly one command, for `refs/heads/<run branch>`:
  - Refused: any other branch, any tag, and a delete (new commit all zeros).
  - Push options are refused, too.
  - The proxy forwards the commands unchanged, so the host applies them as compare-and-swap on the old commit.
- **Force push on the run branch.** The runner never force-pushes. The proxy does not check ancestry, because that needs the whole pack before forwarding. So a push that rewrites the run branch (from the agent's `bash`) reaches the host. The branch belongs to the run, the rewrite shows in the Push step (old and new commit), and the PR shows the result. Fast-forward only is possible: the proxy would spool the pack to disk, check it, then forward it. This is an open question for the owner.
- **Streaming.** Packs stream both ways and are never held in memory; the gateway's 64 MiB body limit does not apply to `/git`. The limits are counted while the bytes stream:
  - a push request at most 512 MiB;
  - one fetch response at most 4 GiB;
  - at most 4 open Git calls per run token.

  These are starting values, settable per deployment. A stream over its limit is cut and the call fails.
- **Audit.** Each Git call is logged like `gwcall`, as `gitcall`: run, epoch, service, repository, the ref commands of a push, bytes in and out, the result (for a push, the `ok`/`ng` of the report-status that streams back), and the duration.
- **Binding.** The run token is bound to the runner connection, as for model calls. The same token is closed at finish and when the run is taken with a new epoch.

**The mirror cache (an optimization).**

- **Fetch-through.** The node may keep one bare mirror per repository in its data folder. On an upload-pack call the proxy first fetches the repository from the host into the mirror, with the credential. Fetches of the same repository are coalesced: one at a time, and the waiting calls use its result. Then the proxy serves the upload-pack from the mirror (`git upload-pack --stateless-rpc`, with `uploadpack.allowFilter` for partial clones).
- **Pushes always go to the host.** After a push the proxy may fetch the run branch into the mirror.
- **Size.** The cache has a size cap and drops whole repositories, least recently used first.
- **A read-only reference, locally.** A local driver may also give the sandbox the mirror read-only (a read-only mount for Docker and microsandbox, or the path for Host). The runner then clones with `--reference` (Git's alternates), and the clone holds only the objects the run makes. While a run may use the mirror as a reference, the cache never prunes objects (garbage collection with prune off). The runner can use `--dissociate` when a copy is wanted.
- **Optional.** Nothing depends on the cache. With it off, the proxy forwards every call to the host, and everything works, only slower.

**Later: package feeds the same way.** A private package feed (NuGet, npm, a container registry) would be a route per feed on the sandbox listener: `/feed/<run token>/<feed>/...`, with the credential added on the node. This is the same pattern as `/gw` and `/git`, so the sandbox needs no feed credential and no egress rule for the feed host. It is not built now; until then a project that needs a feed gets an egress rule for that host only.

## 7. Gateway and Git reachability

**A private route.** The sandbox group is connected to a subnet of the deployment's VNet, and the Ether app's environment is in the same VNet. The node's sandbox listener has a private address there and no public ingress. (A sandbox's VNet connection is chosen when it is made and cannot change. Its address in the subnet is a NAT that may change on suspend and resume. Seen in the earlier project; confirm.)

**The sandbox listener.** Today's gateway listener (`gateway_http`) grows into the sandbox listener:

- `/gw/<run token>/...`, as today;
- `/git/<run token>/...`, the Git proxy;
- `/runner`, the WebSocket.

In the cloud it binds the private address; locally, loopback and the Docker bridge as now. The public listener still answers 404 for all three.

**Model calls and Git calls go through the runner connection.** The runner listens on `127.0.0.1` inside the sandbox:

- Pi's `models.json` uses this local forward as the gateway base, with the run token as today.
- The `/work` remote uses it with no token; the forward adds the token.
- The same port serves the tool extension's calls.

The runner sends each call on the connection as a stream, and the node hands it to the same gateway or Git proxy code, with the same checks: the path allowlist, the limits, the audit and the token check. The binding to the sandbox is the connection itself. A token that arrives on another runner's connection, or on the plain `/gw` or `/git` port from a cloud sandbox, is refused. This replaces binding by source address, which a NAT makes useless in the cloud. Responses stream back on the same connection (server-sent events for models, the pack for Git). The connection multiplexes calls with flow control per call, so a large pack does not hold up a model stream or the events.

Decided: model calls over the runner connection, with the token bound to the connection. Git calls go the same way. Documented fallback, if streams over the connection are too slow: Pi and git call `/gw` and `/git` on the private address directly. The token is then bound to the sandbox identity, if the platform gives one that the node can check (for example a header that the platform's egress proxy sets per sandbox; confirm), else unbound, with the other checks.

**Egress.** Each cloud sandbox gets an egress policy that denies everything except the node's sandbox listener:

- the Git host is not in the sandbox's allowlist, since Git goes through the node;
- the model providers and package feeds are not in it either; the image carries the tools;
- a project that needs a package feed gets a rule for that host only, as a later setting, until feed routes exist (section 6).

Model keys and Git credentials stay on the node.

## 8. Identity and rights

- **The sandbox group.** The node's managed identity gets the sandbox group's data-plane role (create, list, delete sandboxes) **scoped to that one sandbox group**; nothing at the resource group or the subscription. It needs no exec right, since the runner dials out.
- **The image.** The sandbox image comes from the public registry (built by CI), or from a registry that the sandbox group pulls from with its own identity. The node holds no registry credential.
- **The runner token** is made per sandbox and kept in the node's memory and the sandbox's start settings. It works only for that run and epoch, and dies with the run. It cannot call a model or Git by itself, and the run token works only on that connection.
- **Git credentials** stay where they are today: the run's Git connection on the node.
- **Storage** stays on Entra with no secret (managed identity), as decided for the bucket.

## 9. How it behaves: the cloud and one computer

### a. The cloud: a server container and a sandbox group

- **The node.** One Ether server container app (section 11) in a VNet. Its sandbox listener has a private address; the web and API have the public ingress.
- **Outbound from the server container:** the Git host, the model providers, the bucket, Key Vault, and the sandbox group's data-plane API. This is the only place that talks to the Git host.
- **The sandboxes.** The node creates each run's sandbox in the sandbox group, which is connected to a subnet of the same VNet. The egress of each sandbox denies everything but the node's sandbox listener; the Git host is not allowed.
- **A run.** The runner dials `/runner`, clones `/work` through the proxy over the connection, runs Pi, sends checkpoints, and pushes on `ship`. The node opens the PR.
- **The mirror cache** lives on the container's local disk. A restart or a new revision loses it, which is fine: the first run of each repository after it fetches from the host again. There are no read-only references in the cloud (no shared disk), so the runner clones with `--filter=blob:none` when the repository is large.
- **A node that dies.** Its runners exit after 60 s. Another node takes the runs and stages new sandboxes from the store; the sweep deletes the old ones.

### b. One computer: many sandboxes at once

- **The node.** One node on the computer, with N slots. Its sandbox listener is on loopback, plus the Docker bridge on Linux, as the gateway listener is today.
- **The sandboxes.** N sandboxes at once (Docker or microsandbox), each with its own runner, its own connection, its own run token and its own clone in `/work`, all through the same Git proxy.
- **One fetch serves all.** The first run start of a repository fetches it from the host into the mirror. Runs that start at the same moment wait for that one fetch, then clone from the mirror over loopback.
- **Disk per run:**
  - a full clone costs the repository's size per run;
  - a partial clone (`--filter=blob:none`) costs the history's commits and trees plus the blobs of the checked-out files;
  - a reference to the read-only mirror costs about the working tree plus the objects the run makes. The driver mounts the mirror read-only; the runner clones with `--reference`.
- **Runs stay apart.** Each run token reaches only its run's repository and pushes only its run's branch. Two runs of the same repository share the mirror but never a working tree, and neither can push the other's branch.
- **Host kind (tests).** The runner is a plain process on the computer. Its `/work` is a folder of its own under the node's work folder, and it dials the node on loopback. The flow is the same; it can use the mirror folder as a reference directly. Host gives no isolation and stays for tests only.
- **With the cache off,** each run start fetches from the host through the proxy. It is slower, and correct.

## 10. First milestone

**Before it: a transport proof test.**

1. **Locally, in CI:** the runner under the Docker driver against a node on loopback.
   - Events and tool calls with very long payloads, Unicode, `\r` and empty strings arrive unchanged both ways.
   - A dropped connection reconnects and resends from the last ack.
   - A fenced epoch and a second connection are refused.
   - A fake model's server-sent events stream through the gateway forward.
   - Git through the proxy against a local test Git host: a clone (full, and partial), a push of the run branch, and a refused push of another branch, a tag and a delete. A pack larger than 64 MiB streams through, and no credential appears in the sandbox (its environment and `/work/.git/config`).
   - The same Git checks pass with the mirror cache on and off.
   - One Echo-model run through the Pi adapter (`pi --mode rpc -na` in the container) checkpoints, is killed, and resumes in a new container from the saved session.
2. **On Azure, with a throwaway runner image:**
   - A sandbox in the sandbox group dials a test listener in the VNet over the private route, with egress denied except that listener, and repeats the corpus, Git included.
   - It also holds the connection idle past the platform's idle-suspend interval, to learn whether an outbound connection keeps the sandbox awake. This is unknown; if it does not, the node pings the sandbox through the data-plane API while a turn runs.

**The milestone: one real run against a disposable test repository.** The node runs in a container app with the cloud kind and a real model through the gateway.

1. Start a run. The runner dials the node, clones through the Git proxy, starts `pi --mode rpc -na` in the sandbox, and a turn streams into the thread.
2. Kill the node in the middle of the run, after at least one checkpoint with a file change.
3. A second node (or the same app after its restart, with an empty mirror cache) takes the run. Check: the patch and the session come from the store, not the old sandbox; Pi resumes in a new sandbox and finishes.
4. Check: at most one PR on the test repository, the branch has the change once, the push came through the proxy (`gitcall`), and no sandbox of the run is left in the group.

**Azure preflight (checklist only).**

- [ ] The subscription can create a sandbox group in the chosen region.
- [ ] A role assignment of the sandbox group's data-plane role, scoped to that group, can be made for the node's managed identity.
- [ ] The sandbox group can connect to a subnet of the VNet that the Ether app's environment uses.
- [ ] The sandbox group can pull the public sandbox image.
- [ ] The Container Apps environment can keep the sandbox listener's port internal (VNet only) while the web port is public; else plan an internal-only environment with the web through a tunnel.
- [ ] The Ether app can reach the Git host and the model providers outbound from the VNet (no route or firewall in the way).
- [ ] The node's managed identity can read its key from Key Vault.

No VM sizing and no quota work.

## 11. Server packaging (summary)

- **An Ether server image**: the `ether` binary and the web files, running the node in the foreground. Built by CI and pushed to a public registry, like the sandbox image; never built by a cloud build task.
- **The node key from a secret store**: Key Vault, read with the node's managed identity at start (decided). The certificate and config come in the same way or as app settings.
- **SQLite on local disk.** SQLite stays on the container's local disk with the store in the bucket, as today; never on a network share (file locks on SMB are not safe for SQLite). The space files come back from the bucket at start, as after a failover. The Git mirror cache is also on local disk, and is lost on restart (section 6).
- **One replica per app.** More nodes means more apps, each with its own node key. During a revision change two copies may overlap for a moment; the leases fence the old one, and its runs hand over as in a clean stop.
- **Updates by image tag.** A new update policy, "managed by the image": the node never downloads or swaps itself, and the Updates page shows the version and says that the image tag decides it.
- **No supervisor in a container.** The supervisor swaps programs, repairs service settings and holds listeners on a computer. In a container the platform starts and restarts the app, the image is the version, and a rollback is the previous tag. The app is the container's main process; the supervisor decision applies to installs on a computer only.
- **Ingress**: the web app and API as the public ingress (behind an access proxy, as today), and the sandbox listener on a second port reachable only inside the VNet. Whether the platform keeps one port internal while the main one is public, or the whole environment must be internal with the web through a tunnel, is a preflight check.

## Build steps after the design is agreed

1. The protocol schema, `ether-runner` with the Pi RPC adapter (`-na`), the workspace in the runner, Ether tools through the adapter, and the local proof (part 1) in CI.
2. The Git proxy (routes, policy, streaming, limits, `gitcall`) and the binding per connection for `/gw` and `/git`; the driver interface; Docker on the runner behind a setting; Ether tools as `tool_call`.
3. The cloud kind, the sweep, the Azure proof (part 2), then the milestone.
4. The server image, container mode and the "managed by the image" policy.
5. The mirror cache (fetch-through, then the read-only reference for local drivers).
6. Microsandbox and Host on the runner. The node-side clone, the bind mounts, the stdio path and the node's Pi session edits are removed once they pass the same tests.

Follow-ups:

- Measure a partial clone (`--filter=blob:none`) against a full clone on a large repository, with and without the mirror cache, for run start time, disk per run, and lazy blob fetches during a run.
- The SDK gate test (section 3), then the SDK adapter.
- Package feed routes (section 6).

## Open questions for the owner

- Where does this go: V1 (as a deployment option) or right after V1?
- Force push on the run branch: allow it, as designed (the proxy checks the ref but not ancestry, and the Push step shows the rewrite)? Or fast-forward only, which costs one copy of each pushed pack on the node's disk before it is forwarded?
