# Remote sandbox runner

Status: built, for the local kinds and for the ACA sandbox group, and seen live on Azure (2026-12-21). The page keeps the design of 2026-12-20, so parts of it speak of the ACA group as later work. What the code does today is in [architecture.md](../architecture.md), and the Azure steps are in [deploy-azure.md](../deploy-azure.md). Decided (see "Runner in the sandbox" in [decisions.md](../decisions.md#runner-in-the-sandbox-2026-12-20)):

- the in-sandbox runner, which owns the workspace;
- Git through the node's Git proxy;
- Pi first through `pi --mode rpc -na` inside the sandbox, the SDK later behind a gate test;
- Ether's own harness-neutral protocol;
- one execution model for every kind.

Also decided: model calls and Git calls go over the runner connection, and in the cloud the node key comes from a secret store. The last open questions were answered on 2026-12-20 (section 13):

- the local part is V1, and the ACA group comes after V1 (changed: both are built);
- force push on the run branch is allowed, with the ref check only;
- a sandbox stays up after a turn: 15 minutes on every kind, then up to 48 hours suspended on a group that can suspend (the 10-minute window below is the first plan).

The page is the design; details may still change in the build.

**Scope.** The focus is the owner's personal deployment and local nodes. The runner, the Git route and egress deny come first for the local kinds (Docker, microsandbox, Host). The Azure Container Apps (ACA) sandbox group came after them, on the same sandbox-group interface (section 5).

Goal: agent runs work the same way whether the sandbox is on the node's computer or in a cloud sandbox group (ACA sandboxes, a sandbox in a sandbox group), and whether the node itself runs on a computer or in a container app. This page says:

- what is missing;
- the design;
- what each platform gives;
- how it behaves in the cloud and on one computer;
- the milestones.

**How facts are marked**, where it matters:

- **[seen on Azure by an earlier internal project]**: observed in practice;
- **[docs]**: from the platform's documentation;
- **[unverified]**: neither; the preflight or the proof test settles it.

The design follows a pattern that worked in an earlier internal project: the harness lives inside the sandbox, next to a small runner that dials out to the control side. The node never connects in to a sandbox.

**The rule for the node: control plane only.**

- **What the node holds:** the leases, the store, the checkpoints, the credentials, and the effects at the Git host (the PR and its comments).
- **What it does not do:** no workspace work. No clone, no diff, no commit, no push from a working tree.
- **Optimizations:** anything the node adds beyond the control plane is an optimization, such as the Git mirror cache in section 6. Everything works with it off.

**The frame: one sandbox-group shape everywhere; dispatch is the only difference** (owner, 2026-12-20).

- **The backend is a sandbox group.** The interface (section 5) is modelled on the ACA sandbox group's data plane: create a sandbox from a spec, destroy, list by label, inspect, stop and resume, exec, keepalive. The spec holds the image digest, the labels, the size and an egress policy.
- **One egress policy object.** For every kind it holds: default deny, allow rules, and transform rules that add a header on a matching route (the runner token; later feed credentials).
- **A local sandbox group per machine.** Each node with slots runs a local group with the same operations, backed by microsandbox, Docker or a host process. Its egress layer is a small local proxy that applies the same policy object, header transform included. So the runner token stays outside the sandbox locally too, as on ACA. `keepalive` is a no-op locally. The local proxy passes WebSocket upgrades. One conformance suite runs against the local group now and the ACA group later.
- **Dispatch differs:**
  - **Cloud:** one server node (or a few) and one sandbox group. Every sandbox goes to that group, and the platform places it. The dispatch policy is "always the group".
  - **Local:** placement is which node takes the run. The existing run lease (`RunTake`) decides it: a node with a free slot and the needed capability takes the run and creates the sandbox in its own machine's group. The runner dials that node's own sandbox listener, so no sandbox traffic crosses the mesh. See "Dispatch" in section 5.

```mermaid
flowchart LR
  subgraph Local["Local: dispatch is which node takes the run"]
    direction TB
    Q1[("Run queue<br/>(space store)")]
    subgraph MA["Machine A"]
      NA["Node A<br/>listener + Git proxy"] --> GA["Local sandbox group<br/>(microsandbox / Docker / host)<br/>egress proxy: deny, allow, header"]
      GA --> SA1["sandbox: runner + Pi"]
      GA --> SA2["sandbox: runner + Pi"]
      SA1 -. "dials out" .-> NA
      SA2 -. "dials out" .-> NA
    end
    subgraph MB["Machine B"]
      NB["Node B<br/>listener + Git proxy"] --> GB["Local sandbox group"]
      GB --> SB1["sandbox: runner + Pi"]
      SB1 -. "dials out" .-> NB
    end
    Q1 -- "RunTake by A" --> NA
    Q1 -- "RunTake by B" --> NB
  end
  subgraph Cloud["Cloud: dispatch is always the group"]
    direction TB
    Q2[("Run queue<br/>(space store)")] -- "RunTake" --> NS["Server node(s)<br/>listener + Git proxy"]
    NS -- "create / list / delete" --> AG["ACA sandbox group<br/>egress: deny, allow, header"]
    AG --> SC1["sandbox: runner + Pi"]
    AG --> SC2["sandbox: runner + Pi"]
    SC1 -. "dials out (VNet)" .-> NS
    SC2 -. "dials out (VNet)" .-> NS
  end
```

## 1. The two gaps

Execution today is host-local, and the inference gateway is loopback-only. Both assume that the sandbox runs on the node's own computer.

**Gap 1: execution transport.** The node runs `docker run -i` or `msb run --stream` as a child process ([harness.rs](../../crates/ether-sandbox/src/harness.rs) `Pi::start`). It:

- clones the repository on the node with the Git credential, then bind-mounts the clone at `/work` and Pi's agent folder at `/root/.pi/agent`;
- talks to `pi --mode rpc` over the child's stdin and stdout, one JSON value per line (`Pi::send`, `Pi::next`);
- reads Pi's session from the mounted folder (`Pi::session`, the newest `.jsonl`), and the change with `git diff` in the mounted clone ([ship.rs](../../crates/ether-run/src/runner/ship.rs) `Job::diff`);
- commits and pushes from the same clone (`Job::ship`).

A cloud sandbox has none of this: no child process of the node, no stdin pipe, no bind mount, and no shared disk.

**Gap 2: gateway reachability.** Pi calls models only at `<gateway>/gw/<run token>/...`, and the node adds the real credential ([ether-model-gateway](../../crates/ether-model-gateway/src/lib.rs) `serve`; [harness.rs](../../crates/ether-sandbox/src/harness.rs) `models_json`, `gateway_base`). Since PR #64 the gateway listens on loopback only (plus the Docker bridge on Linux). A cloud sandbox cannot reach the node's loopback.

**A local gap too (closed on 2026-12-23, [decisions.md](../decisions.md#the-runner-on-every-local-sandbox-2026-12-23)): egress is wide open.** Without the runner, microsandbox runs with `--net public,host` and Docker with the default bridge ([harness.rs](../../crates/ether-sandbox/src/harness.rs) `Pi::start`). A local sandbox can reach the internet and the host. With the runner it needs only the node's sandbox listener (section 7).

**What stays.** The inference gateway pattern stays and now covers Git as well:

- no model key and no Git credential in the sandbox;
- a run token as the sandbox's only key, for models and for Git;
- the path allowlist, the per-run limits and the `gwcall` audit of the open gateway-hardening work.

Only how the sandbox reaches the gateway changes.

## 2. The model: a runner inside the sandbox that dials out

The sandbox image gets one more program: **`ether-runner`**. The node starts a sandbox with the runner as its entry point. It gives the runner:

- the node's sandbox address;
- the run ID with its lease epoch;
- a runner token for this one sandbox. The token is added outside the sandbox by the group's egress (section 8).

**One sandbox per run attempt.** A sandbox serves one run at one epoch and is disposable. All durable state is in the store.

The runner:

1. **Dials out** to the node: one WebSocket to the node's sandbox listener (section 7). The node needs no inbound access to the sandbox, and no platform exec stream carries the run.
2. **Makes the workspace itself** (section 5). It clones `/work` through the node's Git proxy, checks out the base and the run branch, and applies the saved change. It owns `/work` and the harness's session folder inside the sandbox.
3. **Runs the harness** through a harness adapter. Pi is the first adapter: `pi --mode rpc -na` as the runner's own child. Its stdin and stdout are local to the sandbox and never cross the boundary. Pi's SDK replaces the child later, behind a gate test (section 3).
4. **Streams events up** (text, messages with usage, tool starts and ends, settled) and takes **commands down** (a turn, steer, the result of an Ether tool, park, ship, cancel, stop).
5. **Pushes a checkpoint out** at each checkpoint: the session and the change, which it computes in `/work`. The node commits it to the store, as it does today. A run then resumes on any node from the store, never from the sandbox.
6. **Ships**: on `ship` it commits and pushes the run branch through the Git proxy (section 5).
7. **Serves Ether's tools** (`ask_person`, the recall tools, later the tool registry) as the adapter's tools (section 3). A call goes up the connection as a tool call; the node runs it with its own checks and sends the result down. A tool with a `route` in the stage (the recall tools: `recall`, `thread`) goes up instead as a `model_call` on `ether/<route>`: the node serves it through the gateway's tool route with the run token bound to the connection, so it reads only what the run's person can read now (built: PR "Recall runs on the runner").
8. **Carries model calls and Git calls** to the run-scoped gateway and Git proxy (sections 6 and 7).
9. **Ends itself** when the node says so, or when the node refuses it (another sandbox serves the run now). While its sandbox lives it keeps trying to reach a gateway; a gateway restart does not end it (section 14). The node or the sweep deletes the sandbox (section 5); the runner never does.

### The protocol is Ether's own and harness-neutral

The node speaks one protocol to every runner; Pi's shapes stay inside the Pi adapter.

| Direction | Message | Meaning |
| --- | --- | --- |
| up | `hello` | Protocol version; run ID and epoch; runner token; runner version, harness name and version, session format versions it reads; image digest; the last ack it holds; the operations each side knows |
| down | `stage` | The Git block (see below), the saved diff with its base and start, the saved session (opaque to the node), a pending answer, a restore note, the instructions, the model, the tool list (chunked) |
| down | `turn`, `steer` | A new prompt; a message into the running turn |
| down | `park` | Checkpoint now, stop the harness cleanly, answer `parked`; the node then destroys or suspends the sandbox |
| down | `ship` | Commit with this message and push the run branch |
| down | `cancel`, `stop` | Abort the turn; end the harness and close |
| down | `superseded` | This connection is replaced by a newer one of the same sandbox; close it |
| down | `moved` | Protocol 2. This gateway does not serve the run now (it drains, or another gateway holds the run): close and dial the stable name again after `after_ms` (section 14) |
| up | `text`, `message`, `tool_start`, `tool_end`, `tool_quiet`, `settled`, `error` | Harness events in neutral form (see below) |
| up | `parked`, `shipped` | Parking is done, with the last checkpoint's sequence; the head commit of the run branch and whether a push happened, or the push's error |
| up / down | `tool_call` / `tool_result` | A call of an Ether tool, and its result from the node |
| up | `ckpt` | A checkpoint: the session (opaque bytes, tagged with the harness and its session format version), the change (diff against base, diff against start, numstat), and a hash of each |
| both | `ping`, `ack` | Liveness; the node acks each event and checkpoint after it has handled or committed it |

The Git block in `stage` holds:

- the remote, as a path on the runner's local forward;
- the base and the run branch;
- the commit author (name and email);
- the clone options (partial clone, a reference repository).

The harness events in neutral form:

- `text`: a text delta;
- `message`: a finished message with its text, usage, cost and stop reason;
- `tool_start`: a tool with its name and arguments;
- `tool_end`: the end of a tool with its result and error flag;
- `tool_quiet`: a command gives no output for a long time (`quiet_ms`), or it gives output again (null). Only to a node that names it in `welcome`;
- `settled`: the harness will not continue by itself (with `aborted`);
- `error`: a harness failure with its reason.

**The connection:**

- **One WebSocket**, opened by the runner, to `/runner` on the sandbox listener: HTTP with an upgrade, on one host and one port. The runner dials a stable name, never one node's address. On ACA it is `wss://<gateway app FQDN>/runner`, through the environment's ingress (section 14).
- **Refusals.** The node refuses a token that is forged, expired or for another run, and a sandbox that is no longer the run's sandbox (a fenced run).
- **Supersede.** A second connection of the same sandbox replaces the first: the node sends `superseded` on the old one and closes it. A runner that reconnects after a network break therefore always wins over its own dead socket. The token is signed by the deployment and names the run, the sandbox and its epoch (section 14), and is not visible inside the sandbox where the group's egress adds it (section 8); on ACA it is in the runner's environment. The runner removes it for the processes that it starts, but the agent is root in the sandbox, so count it as known to the agent. It opens only this run's connection, and the node limits what that connection can hold in memory.
- **Spool.** The runner keeps a durable spool of unacked events and checkpoints, in a file in the sandbox, with a cap (64 MiB to start). When the spool is full, the runner pauses the harness: it stops reading Pi's output, and the pipe holds Pi back. The harness goes on when acks free room.
- **Reconnect.** After a break, the runner reconnects with backoff (1 s doubling to 15 s), sends its last ack in `hello`, and replays the rest. It keeps trying while its sandbox lives. A `moved` frame makes it reconnect at once (after `after_ms`). The wait ends with a `welcome` (from the same or another gateway), `superseded` or `refused`. A model call that has no answer head yet is sent again after the reconnect; a call that was already answering, and a Git call, fail, and the harness or Git retries it.
- **Fallback transport.** Server-sent events down plus HTTP POST up, on the same listener with the same token and acks. It is documented and kept in the protocol tests. It is used only if a platform breaks WebSocket upgrades.
- **Additive changes only**, as on the supervisor channel: both sides list their operations in `hello`, and an unknown operation gets "unknown".

**Checkpoints:**

- **Order.** The runner sends `ckpt` right before the event that caused it: a finished assistant message, or the end of a tool that can change files (`write`, `edit`, `bash`). These are the points where the node commits today (`on_assistant`, `on_tool`), so the step, the session and the diff still go into one store commit.
- **Committed only with all its bytes.** A checkpoint is chunked. The node commits it only when every chunk has arrived and the hashes match, then acks. The runner drops it from the spool only after the ack.
- **The snapshot never touches the repository's state.** The runner computes the change with a temporary index (`GIT_INDEX_FILE` set to a file outside `/work/.git`, `git add -A` into it, `git diff --cached` against base and start). The repository's refs, its index and the agent's staging stay as they are.
- **Step files.** What the diff does not hold (ignored and secret files, local commits, the keep folder) goes with the same checkpoint, as pieces in the bucket: [step-files.md](step-files.md).
- **A restore note.** When a run resumes from a checkpoint, `stage` carries a restore note, which the adapter adds to the session. It names the tool calls that started after that checkpoint (the node saw their `tool_start`) and marks their outcome as unknown. The agent is told to check the state before it repeats any of them. Nothing is re-run silently.

**Session operations move into the adapter.** Today the node edits Pi's session format itself:

- `with_cwd` moves a session to a new folder;
- `with_answer` adds the answer of an open `ask_person` as its result.

With the neutral protocol the node stores the session as opaque bytes. `stage` carries the session, a pending answer and the restore note, and the Pi adapter applies them. The node keeps its own copies only until the stdio path is removed.

**Update at a safe point.**

- `hello` reports the runner version, the harness version and the image digest.
- If they are older than what the node pins, the node parks the run at the next turn end and stages it into a new sandbox from the current image.
- A turn is never cut for an update.

### Park: between turns and while a person answers

**Parking** means: the node sends `park`, the runner checkpoints, stops the harness and answers `parked`, and the node deletes the sandbox. The next turn, or an answer, then stages a new sandbox from the store; the answer goes into `stage`, and the adapter adds it to the session.

**While a run waits on `ask_person`:** the sandbox stays up for an idle window, 10 min by default (`sandbox_idle_ms`). An answer within it goes to the living sandbox. At the end of the window the node parks the run. A node that is out of slots parks its oldest waiting run first, before a queued run waits.

**After a turn ends:** the sandbox is kept for the next message of the thread, first warm, then suspended. See section 15.

There is no warm pool of empty sandboxes in V1. One sandbox starts when a person begins to type (section 15). Nothing depends on a kept sandbox: the checkpoint is the state, and a parked run resumes from it.

After a park, only what Git sees in `/work` comes back. The restore note tells the agent that tools it installed, and ignored files, are gone (section 15, "What a new sandbox has").

### The platform exec stream: a note

The platform's exec stream could carry a harness's stdin and stdout from the node. It is not the transport of this design, for four reasons:

- The earlier project never tested its non-TTY mode, and a TTY changes bytes.
- The node would need a long-lived stream into each sandbox.
- Files would need another path.
- It does not solve gap 2.

The exec stream is still used on ACA, as a no-op keepalive (section 9), and every group offers it for diagnostics.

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

- **The image, by digest.** The node pins the sandbox image by digest, not by tag. The image pins Pi by exact version (`PI_VERSION`, today 1.5.2), as now. The runner's `package.json` pins `@earendil-works/pi-coding-agent` to the same exact version, with a lockfile. A test fails the build if the two differ, like `the_image_names_follow_the_pi_version`.
- **A session check in CI.** CI runs one Echo-model run through the runner and checks the session file: it opens again, and the adapter's `with_cwd` and `with_answer` give a session that resumes.
- **Session format versions.** `hello` lists the session format versions that the runner reads, and each checkpoint tags its session with its own. A node refuses to stage a session whose format version the runner does not list. Pi migrates older session versions on load, so a newer Pi reads older sessions.
- **Upgrades.** A Pi upgrade is one pull request: the image and its digest, the runner pin and the tests. Running runs move at a safe point (section 2).

## 4. One execution model for all kinds, or only for the cloud

Today there are three kinds: microsandbox (the default), Docker (the fallback) and Host (tests only). All of them work through a node-side clone, bind mounts and the child's stdio. There are two choices:

- **A. The runner for every kind.** Docker, microsandbox and Host start `ether-runner`. No bind mounts, no stdio pipe, no clone on the node.
- **B. The runner only for the cloud kind.** The local kinds stay as they are.

| | **A. The runner for every kind** | **B. The runner only for the cloud kind** |
| --- | --- | --- |
| Code paths | One: workspace, harness, events, Ether tools, checkpoints, Git, gateway, resume. A sandbox group only creates, lists and deletes sandboxes | Two: the stdio path and the runner path, each with its own bugs and tests |
| Resume | The same everywhere: every run checkpoints from inside the sandbox, so CI proves the cloud's resume on every local run | Local runs resume from node-local files; the cloud path is proved only where Azure is |
| Security | No node folder and no credential in any sandbox. The gateway and the Git proxy bind a run token to its runner connection, which also gives Docker Desktop and microsandbox a binding (gateway-hardening binds by address on Docker Engine on Linux only). Egress shrinks to the sandbox listener | The local gaps stay: no binding on Docker Desktop and microsandbox, node folders shared into the sandbox, and wide-open egress |
| Local performance | A clone through the Git proxy per sandbox start, over loopback, served from the node's mirror cache after the first run of a repository (section 6). A partial clone (`--filter=blob:none`), or a reference to the read-only mirror, keeps time and disk per run near the size of the working tree. microsandbox boots in under 100 ms [docs]. A checkpoint is a diff and the session, about what the node computes today. With the cache off, each start fetches from the host, which is still correct | No change |
| Debugging | `/work` lives in the sandbox, and the node holds no clone. The run shows the change as today (the checkpoint's diff). For a closer look at a running run: `docker exec` or `msb` into the sandbox on one computer, the platform's console in the cloud. After a run: its branch, or the diff in the store | The clone is on the node during the run |
| Cost to build | Larger: the runner, the protocol, the Git proxy, local egress deny, and the move of every kind | Smaller first, then a second path to keep forever |

**Decided: A, local kinds first.**

1. Build the runner, the Git proxy and egress deny for the local kinds (Docker, microsandbox, Host), behind a setting.
2. The current local path stays until the moved kinds pass the same tests (`tests/` resume, githost, gateway, and a real run per kind). The current local path means the node-side clone in the node's work folder, the bind mounts of the clone and Pi's folder, and the stdio pipe. Then it is removed. Host becomes the runner as a plain Node process on loopback.
3. The ACA group comes after, from the work team, against the same sandbox-group interface and conformance suite (section 5).

The reasons:

- one resume path, proved on every run;
- no workspace work on the node;
- a binding per connection for every kind, which closes the open binding gap;
- no node folder and no credential in any sandbox;
- egress closed locally too.

The cost, a clone per sandbox start, is small with the mirror cache and a partial clone.

## 5. The sandbox group, dispatch, the call sites, the workspace and recovery

The runner protocol carries the run, so the node's backend only makes, finds and deletes sandboxes. That backend is a **sandbox group**, shaped like the ACA sandbox group's data plane. It has two kinds of implementation: the **local group**, one per machine (backed by microsandbox, Docker or host processes), and later the **ACA group** (one per cloud deployment, built by the work team). **A group holds no run state:** all it knows about a sandbox is in its name and labels, so any node that can reach the group can list and delete what another node made.

```rust
/// The same object for every kind. Evaluated by the platform on ACA and by
/// the local group's egress proxy on a machine.
pub struct EgressPolicy {
    pub default: Action,                // Deny
    pub allow: Vec<Route>,              // host or IP, port, scheme; the node's sandbox listener
    pub transform: Vec<HeaderTransform>,// on a matching route, set a header (the runner token; later feed credentials)
}
pub struct HeaderTransform { pub route: Route, pub header: String, pub value: Secret }

pub struct SandboxSpec {
    pub name: String,                     // ether-<deployment>-<run>-e<epoch>
    pub image: String,                    // by digest
    pub labels: BTreeMap<String, String>, // ether.deployment, ether.run, ether.epoch, ether.node, ether.kind
    pub size: Size,                       // cpu, memory, disk, pids (section 9)
    pub egress: EgressPolicy,
    pub env: BTreeMap<String, String>,    // not secret
    pub reference: Option<PathBuf>,       // local group only: the Git mirror, read-only
}

/// What a group can do, from `probe`.
pub struct Capabilities {
    pub kinds: Vec<SandboxKind>,     // the backends this group has (local: microsandbox, docker, host)
    pub images: Vec<String>,         // image digests present or pullable
    pub max_sandboxes: u32,          // slots (local) or the group's cap (ACA)
    pub needs_keepalive: bool,       // ACA: yes; local: no (keepalive is a no-op)
    pub suspend: bool,
    pub snapshot: bool,              // later, never for correctness
    pub stage_file: bool,
    pub transform_on_upgrade: bool,  // header transform works on a WebSocket upgrade (else: section 8 fallback)
}

pub enum SandboxState { Starting, Running, Suspended, Stopped, Unknown }

/// A sandbox group: the local one on this machine, or an ACA sandbox group.
#[async_trait]
pub trait SandboxGroup: Send + Sync {
    async fn probe(&self) -> Result<Capabilities, GroupError>;
    /// Idempotent per name (run and epoch): a second call returns the same
    /// sandbox. Returns when the sandbox is running.
    async fn create(&self, spec: &SandboxSpec) -> Result<SandboxRef, GroupError>;
    /// No error if the sandbox is gone.
    async fn destroy(&self, sb: &SandboxRef) -> Result<(), GroupError>;
    /// Sandboxes with all of these labels. A state the group cannot read is
    /// `Unknown`, never `Stopped`.
    async fn list(&self, labels: &BTreeMap<String, String>) -> Result<Vec<SandboxInfo>, GroupError>;
    async fn inspect(&self, sb: &SandboxRef) -> Result<Option<SandboxInfo>, GroupError>;
    async fn stop(&self, sb: &SandboxRef) -> Result<(), GroupError>;   // suspend where the backend can
    async fn resume(&self, sb: &SandboxRef) -> Result<(), GroupError>;
    async fn exec(&self, sb: &SandboxRef, argv: &[&str]) -> Result<ExecOutput, GroupError>;
    /// ACA: a no-op exec that resets the idle timer. Local: does nothing.
    async fn keepalive(&self, sb: &SandboxRef) -> Result<(), GroupError>;
    async fn set_egress(&self, sb: &SandboxRef, p: &EgressPolicy) -> Result<(), GroupError>;
    /// Optional: put a file into a sandbox (`Unsupported` where the group has none).
    async fn stage_file(&self, sb: &SandboxRef, path: &str, bytes: &[u8]) -> Result<(), GroupError>;
}

/// `Gone`, `RateLimited { retry_after }`, `Unsupported`, `Quota`, `Other(String)`.
pub enum GroupError { /* ... */ }

/// The node's side of one runner connection (harness-neutral).
pub struct RunnerConn { /* the WebSocket, the ack state, the gateway and Git routes */ }
impl RunnerConn {
    pub async fn stage(&mut self, s: Staging) -> Result<(), String>; // Git block, diff, session, answer, note, tools
    pub async fn send(&mut self, m: Down) -> Result<(), String>;     // turn, steer, tool_result, park, ship, cancel
    pub async fn next(&mut self) -> Option<Up>;                      // events, tool_call, ckpt, parked, shipped, exit
    pub async fn ack(&mut self, seq: u64);
    pub async fn stop(self);
}
```

**What the node does with it:**

- **Rate limits.** The node retries `RateLimited` (an HTTP 429 on ACA create) with the given wait, with backoff, and never has more than `max_sandboxes` creates in flight.
- **Keepalive.** It calls `keepalive` while a turn runs, on every kind; on the local group the call does nothing.
- **Optimizations.** `stop`/`resume` (the park fast path) and snapshots are optimizations only; no correctness depends on them.

**Names and labels.**

- **The name** is `ether-<deployment>-<run>-e<epoch>`, shortened to the platform's limit by a hash suffix if needed.
- **The labels** are `ether.deployment`, `ether.run`, `ether.epoch`, `ether.node` (the node that made it) and `ether.kind`.
- **Create is idempotent by name,** so a node that retries after a lost answer does not make a second sandbox.

### The local sandbox group

One per machine, inside the node (no second service). It has the same operations as the ACA group, on these backends:

- **microsandbox:** `msb run` with the runner as the command, labels, and `ls`, `stop`, `rm` by label [docs, 0.8.x]. Network: default egress deny plus one allow rule, to this sandbox's port on the egress proxy [docs; that one rule can name only that port without the `host` profile: a local check].
- **Docker:** `docker run` with the runner as the command, Docker labels, `--network` set to the group's internal network (no route out). The egress proxy runs on that network as a small container from the same image (`ether-runner egress`), and is the only route to the node.
- **Host (tests):** the runner as a plain process, with a label file in its folder. It is given the egress proxy's address, but nothing stops a host process from going elsewhere. No isolation, tests only.

**The egress proxy** applies each sandbox's `EgressPolicy`:

- it allows only the routes in `allow` (the node's sandbox listener), and refuses the rest;
- it adds the headers of `transform` on matching requests, so the runner token is set outside the sandbox;
- it passes WebSocket upgrades and streams both ways.

It knows the sandbox of each request by the proxy port it reaches (microsandbox, Host: one port per sandbox, named in its allow rule), or by its source address on the internal network (Docker: the group maps addresses with `inspect`). The proxy runs in the node process for microsandbox and Host, and as the small container for Docker. It is the same code as the policy evaluator of the conformance suite's fake group.

**Group conformance suite.** One test set that every group passes. It runs in CI against a fake group (in memory, with the capabilities set per test and faults on demand) and against the local group on Docker. It runs on a developer computer against the local group on microsandbox and Host, and the work team runs it against the ACA group. It covers:

- create is idempotent per name and returns a running sandbox;
- destroy succeeds when the sandbox is gone;
- list by labels, with `Unknown` kept;
- the size is applied;
- egress: only the allowed route is reachable, a WebSocket upgrade works, and any other host is refused;
- the header transform: the header arrives at the listener, and is not visible inside the sandbox;
- `RateLimited` is passed up with its wait.

The node's own tests (resume, park, sweep, ship, dispatch) run against the fake group.

### Dispatch

The only part that differs between the cloud and one computer.

**Cloud: always the group.** The server node(s) take runs by `RunTake` as today, and every sandbox goes to the one ACA sandbox group, which places it. A server node's slot count is the group's cap divided among the server nodes (one server node: the whole cap).

**Local: which node takes the run.**

- **Every node with slots advertises** its sandbox capacity in its node record (the referee's `nodes/<id>.json`, already written for auto-join), refreshed every 10 s:
  - slots and free slots;
  - the kinds its local group has (from `probe`);
  - the image digests it has;
  - its labels (set by the owner, for example `gpu`, `big-disk`, `windows`);
  - the repositories in its Git mirror cache.

  A record older than 30 s counts as offline.
- **A run may say what it needs:** a kind, an image digest (the node's pinned one by default), labels. A project or the owner may name a **preferred machine**.
- **The claim rule.** In `place`, a node takes a queued run with `RunTake` only if:
  1. it has a free slot and is not draining for an update (as today);
  2. its group has the kind, and the image (or can pull it);
  3. it has every label the run needs.

  Among the nodes that pass, preference is a short **hold**, not a negotiation. A node that is not the preferred one waits before it claims (5 s), if a live record shows that a better node has a free slot. A better node is first the preferred machine, then a node that has the repository in its mirror cache. The lease decides any race, as today. After the hold any qualified node takes the run, so a preference never blocks a run.
- **The sandbox is made on the node that took the run,** in its own machine's group. The runner dials that node's own sandbox listener, so no sandbox traffic crosses the mesh. A resume after a node loss is a new claim by the same rule.
- **A run no node can place stays queued,** with the reason in the run, for example "Waiting for a node with: label gpu" or "Waiting for a free slot (2 nodes, all busy)". The UI shows it on the run and in the thread. The node that leads the space computes the reason from the node records.

### Call sites that change

| Where | Today | With the runner |
| --- | --- | --- |
| [place.rs](../../crates/ether-run/src/runner/place.rs) `place` (~507) | Slots are this computer's sandboxes | Unchanged; the slot count comes from section 9 |
| `run_inner` workspace (~1190–1264) | Clone into the node's work folder with the Git credential, check out the branch, apply the saved diff; the harness works there | None on the node. `stage` carries the Git block and the saved diff with its base and start. The runner clones and applies the diff (see "The workspace") |
| `run_inner` gateway (~1293) | `gateway::open` (gateway-hardening: `open_run`, then `bind_source` for Docker on Linux) | `open_run`, which also opens the run's Git scope (the repository and the run branch). The token is bound to the runner connection, a new kind of binding next to `bind_source` |
| `run_inner` harness (~1294–1311) | `Spec`, `Pi::start` | `group.create(spec)` on this node's group (section 5, Dispatch), wait for `hello`, then `stage` with the instructions, model and tool list that `Spec` holds today |
| `run_inner` end (~1312–1316) | `drive`, then `pi.session()`, `pi.stop()` | `drive`, then `park` (or `stop`), `group.destroy()` |
| `drive` (~1435), `check` (~1515) | Pi's events by name; `pi.send` of `prompt`, `steer`, `abort`, `extension_ui_response` | Neutral events; `turn`, `steer`, `cancel`, `tool_result`. A `ckpt` is held for the next step's commit, then acked. A wall-time cap per run (section 9) |
| `on_assistant` (~1601), `on_tool` (~1724), `diff` (~1830) | `pi.session()` reads a file; `self.diff(ws)` runs git in the node's clone | Both come from the held checkpoint; the runner makes the diff in `/work` with a temporary index |
| `on_ui` (~1767) | Pi's UI dialog becomes a question | A `tool_call` of `ask_person` becomes the question; the answer is a `tool_result` within the grace, else the run parks |
| Answer after a suspend (~1146) | `harness::with_answer` on the saved session | The answer goes into `stage`, and the adapter applies it |
| `ship` (~1331, ~1861) | Commit, `ls-remote`, push and open the PR, all from the node's clone | The node sends `ship`. The runner commits and pushes through the Git proxy and answers `shipped`. The node records the Push step from the proxy's audit, checks the branch head through the host API, and opens the PR as an outbox effect (see "Exactly one PR") |
| `GitCtx` (~866) `auth`, `author` | Builds the clone and push URL and header; the author for the commit | `auth` serves only the Git proxy and the node's host API calls. `author` goes into `stage` |
| [harness.rs](../../crates/ether-sandbox/src/harness.rs) `Pi::start`, `send`, `next`, `session`, `stop`, `with_cwd`, `with_answer` | Spawn, stdio, session edits | Move into the runner's Pi adapter (which still spawns `pi --mode rpc -na`, inside the sandbox); removed from the node with the stdio path |
| `gateway_base` (~102), [node.rs](../../crates/ether/src/node.rs) (~340) | A host name per kind | The address the runner dials, per kind. Pi and git use the runner's local forward (section 7), the same for every kind |
| `check_slots` (~529) | `msb doctor`, `docker info` | `group.probe()`; the slot count from section 9, and the node record's capacity (section 5, Dispatch) |
| [gateway.rs](../../crates/ether-model-gateway/src/lib.rs) | `/gw/<run token>/...` for models; `ether_tool` (recall over `/gw/.../ether/...`) | Adds `/git/<run token>/...`, the Git proxy (section 6), and `/runner`. Ether tools arrive as `tool_call` on the connection; the recall tools are routed (`model_call` on `ether/recall`, `ether/thread`), so `ether_tool` serves both paths |
| [config.rs](../../crates/ether-config/src/config.rs) `sandbox` | `microsandbox`, `docker`, `host` | Adds the image digest, the limits of section 9, the Git proxy's limits and the mirror cache (on or off, a size cap). Later the ACA kind's settings: the sandbox group's resource ID and the node's private sandbox address |

This also changes the tool design in "Agent tools" in [decisions.md](../decisions.md). The registry's Pi exposure becomes the tools of the runner's Pi adapter, fed by the tool list in `stage` and called over the runner connection. While the adapter runs RPC mode, the tools come through its generic extension; after the SDK switch, they are native tools. It is updated there. The MCP endpoint per run token is unchanged.

**No code in this pull request**, for two reasons:

- The open gateway-hardening work changes the same lines (`run_inner` around `Pi::start`, and `harness.rs`), so a trait now would collide with it.
- With the runner, Pi's start and the workspace move out of the node, so a trait over today's kinds would be rewritten in the build slice.

### The workspace

The runner makes `/work` in the sandbox. The node holds no working clone.

0. **A list of repositories.** The stage has a list `repos`. The steps below are for each of them, four at once; each has its own folder in `/work` ([several-repositories.md](several-repositories.md)). `ready`, `ckpt` and `shipped` have a list too.
1. **Clone through the proxy.** `git clone <forward>/git/<host>/<owner>/<repo>.git /work/<repo>`. The clone uses `--filter=blob:none` when `stage` asks for a partial clone, or `--reference` to the read-only mirror when the local group mounted one (section 6). The remote in `/work/<repo>/.git/config` is the runner's local forward, with no token and no credential. The forward adds the run token on the way to the node, and the node adds the Git credential.
2. **Check out.** The runner fetches the base, and the run branch if it exists on the remote. It checks out the run branch from the remote if it exists, else creates it from the base.
3. **Apply the saved diff** by the same start rule as `run_inner` today:
   - if the head equals the diff's start, the runner applies the diff against start;
   - else it applies the diff against base on the base;
   - a diff that does not apply is reported as an `error` before the first turn, as today.
4. **Author.** `stage` carries the commit author that `GitCtx` makes today: the person the run acts as, with their host identity, or "<worker> (Ether agent)" for an agent. The runner sets it with `-c user.name` and `-c user.email` at each commit. Nothing goes into a global Git config.
5. **Checkpoints** make the change with a temporary index (section 2), so the agent's index and refs stay untouched.
6. **Ship.** On `ship`, the runner:
   - runs `git add -A` and commits with the given message and the author, if anything changed;
   - pushes `HEAD:refs/heads/<run branch>` through the proxy, with `--force-with-lease` against the head it last fetched or pushed (so an agent's rebase ships, and a concurrent change is not overwritten);
   - answers `shipped` with the head commit and whether a push happened.

   A push that finds the remote at the same commit sends nothing.

The agent's own `git` in `bash` uses the same remote, so it is under the same policy: it can fetch the repository and push only the run branch.

### Recovery

- **Out, at each checkpoint:** the session, the diff and the names of the [step files](step-files.md) go over the connection into the store with the step. A node that dies loses at most the steps after the last commit, as today.
- **Reattach first:** if the run's sandbox still lives (a gateway restarted, not the machine), the next gateway takes the lease and adopts that sandbox; nothing is staged again (section 14).
- **Resume elsewhere:** when the sandbox is gone (its machine stopped), the next node to take the run (lease expired, `RunTake` with a new epoch) opens a new run token. It stages a new sandbox from the store, with a restore note for the tool calls after the checkpoint. The runner clones through the proxy, applies the saved diff, brings the local commits and the other files back, and the adapter opens the saved session. Nothing is read back from the old sandbox. A run that ended its turns but lost its sandbox before ship is resumed the same way, only to ship.
- **Exactly one PR.**
  - **Push.** Only the runner pushes, only on `ship`, only to the run branch (the proxy refuses every other ref, and the default and protected branches always), with a lease on the head it last saw. The old epoch's run token is closed when the run is taken, so a sandbox of an old epoch can no longer push.
  - **Push step.** The node records the Push step from the proxy's audit of that receive-pack (old and new head), marked "rewrote history" when the new head does not contain the old one.
  - **PR.** The node checks the run branch's head through the host API: it must equal the commit in `shipped`. It then opens the PR as an effect in the outbox of PR #65 (open). The effect is idempotent: `open_pull` returns the open PR of the branch if there is one, and a marker in the PR body names the run, so a retry from any node finds the same PR. The run keeps its `pr`, and Inbox items keep their `key_id` IDs.
  - **A node that dies during ship** leaves nothing, a pushed branch, or a PR. The next node resumes, ships again (a push is then a no-op or a fast-forward), and the effect finds the PR. No new idempotency key is needed.
- **What the node does here is orchestration, not workspace work:** the leases, the store, the checkpoints it receives, the PR and comment effects, and checks of the branch head through the host API. None of it needs a working tree.
- **The orphan sweep.** The leader of the deployment space runs it every few minutes, under its lease, for every kind, the local ones too: a node crash can leave microsandbox VMs and Docker containers today.
  - It lists the deployment's sandboxes by the `ether.deployment` label.
  - It deletes each sandbox whose run is not running, that is not the run's current sandbox and has an older epoch than the run's, or that is parked past its cap. The run's current sandbox is kept after a reattach, though its epoch is then older than the lease's.
  - A sandbox in state `Unknown` is left for the next pass, never treated as stopped.
  - Before it creates a sandbox, the node also deletes the run's sandboxes of an older epoch.
  - At start a node deletes the sandboxes it made itself, except the current sandbox of a live run: another gateway (or this one) may adopt it.
  - On ACA, the platform's auto-suspend is the backstop, and the sweep deletes suspended sandboxes past the park cap.

## 6. The Git proxy

Git follows the same rule as models: the sandbox gets a run token and a path on the node; the node adds the credential on the way out.

**The route.** On the sandbox listener: `/git/<run token>/<host>/<owner>/<repo>.git/...`, a Git smart-HTTP reverse proxy. It serves only:

- `GET info/refs?service=git-upload-pack` and `POST git-upload-pack` (fetch, clone, `ls-remote`);
- `GET info/refs?service=git-receive-pack` and `POST git-receive-pack` (push).

Every other path is a 404. The dumb HTTP protocol, other services and Git LFS are refused for now. The node sends the request to the real remote of the run's Git connection. It drops any `Authorization` header from the sandbox and adds the credential that `git_conn` and `GitCtx::auth` pick today: a GitHub app or personal token, an ADO token, or on an Entra connection the token of the sandbox's acting identity (an Agent ID agent user or the person; built: [sandbox.rs](../../crates/ether-identity/src/sandbox.rs) `token_for_sandbox`, minted from the deployment's identity). The `Git-Protocol` header passes through, so protocol v2 works for fetch.

**Policy, per run token:**

- **The repository.** Only the repositories of the run. `<host>/<owner>/<repo>` must equal one of them, or the call is a 404.
- **Fetch.** Upload-pack serves any ref of that repository.
- **Push.** The proxy reads the ref-update commands at the start of the receive-pack request: the pkt-lines before the pack, at most 64 KiB, or the call is refused. It allows exactly one command, for `refs/heads/<run branch>`.
  - Refused: a push to the repository's default branch or a protected branch (from the host API, cached per run), even if a run branch were named so; any other branch; any tag; a delete (new commit all zeros); and push options.
  - The proxy forwards the commands unchanged, so the host applies them as compare-and-swap on the old commit.
- **Policy can only narrow.** A project or deployment setting may make the policy stricter (for example fetch only the base and the run branch, or a lower size cap). No setting widens it beyond the above.
- **Force push on the run branch: allowed, with the ref check only** (decided 2026-12-20).
  - The run branch is Ether's own branch, and agents rebase.
  - The proxy does not check ancestry; a forced update of the run branch is forwarded like any other.
  - The Push step records the old and the new head. After the push the node asks the host API whether the new head contains the old one (a compare call); if not, the run shows "rewrote history" on the step.
  - A forced update of any other ref is refused, like every push to another ref.
- **Streaming and caps.** Packs stream both ways and are never held in memory; the gateway's 64 MiB body limit does not apply to `/git`. The caps are counted while the bytes stream:
  - a push request body at most 512 MiB;
  - one fetch response at most 4 GiB;
  - at most 4 open Git calls per run token.

  These are starting values, settable per deployment (narrower only per project). A stream over its cap is cut and the call fails.
- **Audit.** Each Git call is logged like `gwcall`, as `gitcall`: run, epoch, service, repository, the ref commands of a push, bytes in and out, the result (for a push, the `ok`/`ng` of the report-status that streams back), and the duration.
- **Binding.** The run token is bound to the runner connection, as for model calls. The token is closed at finish and when the run is taken with a new epoch.

**The mirror cache (an optimization).**

- **Fetch-through.** The node may keep one bare mirror per repository in its data folder. On an upload-pack call the proxy first fetches the repository from the host into the mirror, with the credential. Fetches of the same repository are coalesced: one at a time, and the waiting calls use its result. Then the proxy serves the upload-pack from the mirror (`git upload-pack --stateless-rpc`, with `uploadpack.allowFilter` for partial clones).
- **Pushes always go to the host.** After a push the proxy may fetch the run branch into the mirror.
- **Size.** The cache has a size cap and drops whole repositories, least recently used first.
- **A read-only reference, locally.** The local group may give the sandbox the mirror read-only (`SandboxSpec.reference`: a read-only mount for Docker and microsandbox, the path for Host). The runner then clones with `--reference` (Git's alternates), and the clone holds only the objects the run makes. While any sandbox may use the mirror as a reference, the cache never prunes objects (garbage collection with prune off). The runner can use `--dissociate` when a copy is wanted.
- **Optional.** Nothing depends on the cache. With it off, the proxy forwards every call to the host, and everything works, only slower.

**Later: package feeds the same way.** A private package feed (NuGet, npm, a container registry) would be a route per feed on the sandbox listener: `/feed/<run token>/<feed>/...`, with the credential added on the node. This is the same pattern as `/gw` and `/git`: the sandbox needs no feed credential and no egress rule for the feed host. It is not built now. Until then, a project that needs a feed gets an egress rule for that host only.

## 7. Reachability and egress

**One host, one port.** The sandbox listener (today's `gateway_http`, grown) serves every route a sandbox uses, on one address and one port:

- `/runner`: the WebSocket, and the fallback transport;
- `/gw/<run token>/...`: models;
- `/git/<run token>/...`: Git.

On ACA the listener is the gateway app's HTTP ingress, on its own FQDN with HTTPS on port 443, reachable only from the VNet (section 14). The sandbox's egress allows that host with an HTTP rule. A private DNS zone in the VNet resolves the FQDN to the environment's static IP. The web app's listener answers 404 for all three routes.

**Model calls and Git calls go through the runner connection.** The runner listens on `127.0.0.1` inside the sandbox:

- Pi's `models.json` uses this local forward as the gateway base, with the run token as today.
- The `/work` remote uses it with no token; the forward adds the token.
- The same port serves the tool extension's calls.

The runner sends each call on the connection as a stream, and the node hands it to the same gateway or Git proxy code, with the same checks: the path allowlist, the limits, the audit and the token check. The binding to the sandbox is the connection itself. A token that arrives on another runner's connection, or on a plain `/gw` or `/git` call without a runner connection, is refused. This replaces binding by source address, which a NAT makes useless in the cloud. Responses stream back on the same connection (server-sent events for models, the pack for Git). The connection multiplexes calls with flow control per call, so a large pack does not hold up a model stream or the events.

Decided: model calls over the runner connection, with the token bound to the connection. Git calls go the same way. The documented fallback, if streams over the connection are too slow: Pi and git call `/gw` and `/git` on the listener directly, with the token bound to the sandbox identity if the platform gives one that the node can check (for example a header that ACA's egress adds, below), else unbound, with the other checks.

**Egress in the cloud (ACA, the work team's group):**

- **The private route.** The sandbox group is connected to a subnet of the deployment's VNet, and the Ether app's environment is in the same VNet. A sandbox's VNet connection is chosen when it is made and cannot change. Its address in the subnet is a NAT that may change on suspend and resume [seen on Azure by an earlier internal project].
- **Deny mode, one rule.** Each sandbox's egress policy denies everything except the sandbox listener. The Git host, the model providers and package feeds are not allowed. There is no inbound to a sandbox at all [seen on Azure by an earlier internal project].
- **A header added on the route.** A Transform egress rule can add a header to requests on the allowed route [docs], only on ports 80 and 443 through the group's proxy. Whether it reaches a WebSocket upgrade over HTTPS is not checked [unverified], so on ACA the runner token stays in the runner's environment (section 8, the fallback).

**Egress locally (the first build): the local group's egress proxy** (section 5) applies the same `EgressPolicy` as ACA, instead of today's `--net public,host` and the default Docker bridge:

- **microsandbox:** default egress deny plus one allow rule, to this sandbox's port on the egress proxy [docs, 0.8.x; one port without the `host` profile: a local check].
- **Docker:** the group's internal network with no route out; the egress proxy container is the only way to the node.
- **Host:** the runner is pointed at the proxy, with no enforcement (tests only).
- **WebSocket upgrades** pass through the proxy; the conformance suite checks it.

Model keys and Git credentials stay on the node on every kind.

## 8. Identity, secrets and rights

**The runner token is added outside the sandbox, on every kind.** It is a header transform in the sandbox's `EgressPolicy`, on the route to the sandbox listener:

- **On ACA,** a Transform rule on a WebSocket upgrade over HTTPS is not proven, so ACA uses the fallback below (`transform_on_upgrade` false).
- **On the local group,** the egress proxy adds it.
- **Inside the sandbox,** the runner holds only a placeholder, so the agent cannot read the token at all.
- **Fallback, where a transform cannot reach an upgrade** (`transform_on_upgrade` false): the token is in the runner's environment at start. The runner reads it and removes it from its environment before it starts the harness, so the agent's `bash`, a child of the runner, does not inherit it.
- **The token's scope.** It is made per sandbox and signed with the deployment's runner key (section 14). It names the run, the sandbox and the sandbox's epoch, and has an end time. It works only while that sandbox is the run's sandbox. It cannot call a model or Git by itself: the run token works only on its connection.

**ACA identity (the work team's group):**

- **The node's role.** The node's managed identity needs the sandbox group's data-plane role. The only data-plane role is SandboxGroup Data Owner [docs]. It is acceptable because it is assigned on one sandbox group that holds only this deployment's Ether sandboxes; nothing at the resource group or the subscription. A narrower role is a preflight check. The node needs exec only for the keepalive (section 9), which the same role covers.
- **The sandbox's identity.** A sandbox inherits the sandbox group's managed identity unless its identity lifecycle is `none` [docs]. The ACA group sets `none` on every sandbox, so the agent gets no Azure token. The preflight checks that this blocks the identity endpoint.
- **Not session pools.** ACA dynamic sessions (session pools) are not used: they have no egress allowlist and no suspend [docs].
- **The image.** The sandbox image comes from the public registry (built by CI) and is pinned by digest. On ACA the disk image is made from that digest in CI or at deploy, never at run time. The node holds no registry credential.

**Everywhere:**

- Git credentials stay where they are today: the run's Git connection on the node.
- Storage stays on Entra with no secret (managed identity), as decided for the bucket.

## 9. What each platform gives, and the limits

The local group's backends and the ACA group, behind the same interface:

| | Local group: Docker | Local group: microsandbox 0.8.x | Local group: Host (tests) | ACA sandbox group (later) |
| --- | --- | --- | --- | --- |
| Isolation | Container | A microVM per sandbox, boot under 100 ms [docs] | None | A sandbox per run, its own disk image |
| Labels, list and delete by label | Yes | Yes (`ls`, `stop`, `rm` by label) [docs] | A label file | Through the data-plane API [docs] |
| `EgressPolicy` enforced by | The egress proxy container on an internal network | Deny plus one allow rule to the egress proxy [docs] | Nothing (the proxy address only) | The platform: deny mode, HTTP on port 80 to one host or IP [seen on Azure by an earlier internal project] |
| Header transform (runner token) | The egress proxy | The egress proxy (microsandbox's own host-side placeholders [docs] are not needed) | The egress proxy | Transform rule [docs; on an upgrade unverified] |
| `keepalive` | No-op | No-op | No-op | Yes: only management calls (exec, file operations, resume) reset the auto-suspend timer; outbound traffic does not [seen on Azure by an earlier internal project] |
| `stop` / `resume` | Pause | Not used: a paused sandbox keeps all its memory (measured 2027-01-01) | No | Suspend and resume [docs] |
| `snapshot` | Commit (not used) | Snapshots [docs] (later, not for correctness) | No | Not used |
| `exec` | Yes | Streamed exec [docs] | Yes | Yes |
| Limits | CPU, memory, pids | CPU, memory, disk [docs]; pids is a local check | None | Sizes per sandbox [docs] |
| How the node drives it | CLI | CLI or SDK; there is no HTTP server any more [docs] | Process | Data-plane API with managed identity |
| Platforms | Linux, macOS, Windows | Linux with KVM, macOS on Apple silicon, Windows (preview) [docs] | All | Azure |

**Keepalive on ACA.** The runner's WebSocket does not keep a sandbox awake. While a run uses its sandbox (from the create until park or stop), the node runs a no-op exec in it every third of the auto-suspend interval (`keepalive`; 100 s at the default 300 s, which the node sets on each create). A parked sandbox gets none and suspends or is destroyed. Keepalive calls count against the platform's management API limit (3,000 calls a minute [docs]): at one call per 100 s, that allows far more sandboxes than a deployment runs.

**Limits (starting values, settable):**

- **Slots.** The default comes from the computer's memory, about one slot per 4 GiB, with a hard maximum (16). The `slots` setting can lower it. With no working backend, 0 slots, as today. On a server node in the cloud, slots are the ACA group's cap divided among the server nodes.
- **Per local sandbox:** 2 CPUs, 4 GiB of memory, 512 processes (pids), and a disk cap where the backend has one.
- **Per ACA sandbox:** size M by default, with a per-project override.
- **A wall-time cap per run,** enforced by the node: the run is parked and marked "stopped: time limit", with its work kept.
- **ACA create** answers 429 when busy: the group returns `RateLimited`, and the node backs off.

## 10. How it behaves: one computer, and the cloud

### a. One computer: many sandboxes at once (the first build)

- **The node.** One node on the computer, with N slots (section 9) and its machine's local sandbox group. Its sandbox listener is on loopback, plus the Docker bridge on Linux, as the gateway listener is today.
- **More machines.** Each machine runs its own node and its own local group. A run goes to the node that claims it by the rule in section 5 ("Dispatch"), and its sandbox and all its traffic stay on that machine.
- **The sandboxes.** N sandboxes at once (Docker or microsandbox), each with its own runner, its own connection, its own run token and its own clone in `/work`, all through the same Git proxy. Egress is deny with one endpoint, through the local group's egress proxy, which also adds the runner token (sections 7 and 8).
- **One fetch serves all.** The first sandbox start of a repository fetches it from the host into the mirror. Sandboxes that start at the same moment wait for that one fetch, then clone from the mirror over loopback.
- **Disk per sandbox:**
  - a full clone costs the repository's size per sandbox;
  - a partial clone (`--filter=blob:none`) costs the history's commits and trees plus the blobs of the checked-out files;
  - a reference to the read-only mirror costs about the working tree plus the objects the run makes. The local group mounts the mirror read-only; the runner clones with `--reference`.
- **Between turns.** The sandbox stays up for the idle window (10 min by default), and a turn or an answer within it reuses the sandbox. After the window, or on a node restart, the run is parked. The next turn then boots a new sandbox (under 100 ms for microsandbox [docs]) and clones from the mirror.
- **Runs stay apart.** Each run token reaches only its run's repositories and pushes only its run's branch. Two runs of the same repository share the mirror but never a working tree, and neither can push the other's branch.
- **A crash.** A node that crashes leaves sandboxes behind. The next leader's sweep removes them by label.
- **Host kind (tests).** The runner is a plain process on the computer. Its `/work` is a folder of its own under the node's work folder, and it dials the node on loopback. The flow is the same, and it can use the mirror folder as a reference directly. Host gives no isolation and stays for tests only.
- **With the cache off,** each sandbox start fetches from the host through the proxy. It is slower, and correct.

### b. The cloud: a server container and an ACA sandbox group (the work team, later)

- **The node.** One Ether server container app (section 12) in a VNet, or a few; dispatch is always the one sandbox group. Two apps from one image: the web app (control role) has the web and the API; the gateway app (gateway role) has the sandbox listener on its own FQDN, VNet only (section 14).
- **Outbound from the server container:** the Git host, the model providers, the bucket, Key Vault, and the sandbox group's data-plane API. This is the only place that talks to the Git host.
- **The sandboxes.** The node creates each run attempt's sandbox in the sandbox group, connected to a subnet of the same VNet. Each has identity lifecycle `none` and deny-mode egress with one rule, to the listener; the Git host is not allowed.
- **A run.** The runner dials `/runner`, clones `/work` through the proxy over the connection, runs Pi, and sends checkpoints. It pushes on `ship`, and the node opens the PR. While a turn runs, the node keeps the sandbox awake with a no-op exec every 4 min.
- **Between turns.** The sandbox is parked: suspended up to the cap, then destroyed.
- **The mirror cache** lives on the container's local disk. A restart or a new revision loses it, which is fine: the first run of each repository after it fetches from the host again. There are no read-only references in the cloud (no shared disk), so the runner clones with `--filter=blob:none` when the repository is large.
- **A gateway that restarts.** Its runners keep dialing the gateway FQDN. A clean stop sends them `moved` and frees the leases at once; a crash frees them when they expire. The new gateway adopts each sandbox that still lives (section 14).
- **A machine that dies.** Its sandboxes die with it. Another node takes the runs and stages new sandboxes from the store; the sweep deletes the old ones.

## 11. Proof tests, milestones and the preflight

**Proof test, local, in CI:** the runner in the local group on Docker against a node on loopback, and the group conformance suite against the fake group and the local group on Docker. Dispatch against the fake group with two nodes: the claim rule, the hold for a preferred machine, and a run that no node can place stays queued with its reason.

- **Transport.** Events and tool calls with very long payloads, Unicode, `\r` and empty strings arrive unchanged both ways.
- **Connection.**
  - A dropped connection reconnects with backoff and replays from the last ack.
  - A full spool pauses the harness.
  - A second connection supersedes the first, and an older epoch is refused.
  - The fallback transport (SSE down, POST up) passes the same corpus.
- **Gateway.** A fake model's server-sent events stream through the gateway forward.
- **Git, against a local test Git host:**
  - a clone, full and partial;
  - a push of the run branch;
  - a forced update of the run branch passes and is marked "rewrote history";
  - a refused push (forced or not) of another branch, the default branch, a tag and a delete;
  - a pack larger than 64 MiB streams through;
  - no credential appears in the sandbox (its environment and `/work/.git/config`);
  - the same checks pass with the mirror cache on and off.
- **Egress.** Only the listener is reachable, with a WebSocket upgrade; any other host is refused.
- **Checkpoints.**
  - A checkpoint leaves the repository's index and refs untouched.
  - A checkpoint cut short is not committed.
  - A resume carries the restore note.
- **A run.** One Echo-model run through the Pi adapter (`pi --mode rpc -na` in the container) checkpoints; takes a second turn within the idle window in the same sandbox; parks at the window's end (set short in the test); takes a third turn in a new sandbox; is killed, and resumes in a new container from the saved session.

**Milestone 1 (local, the first build): one real run on the owner's node against a disposable test repository.** microsandbox (or Docker) with the runner, the Git proxy, egress deny, and a real model through the gateway.

1. Start a run. The runner dials the node, clones through the Git proxy, starts `pi --mode rpc -na` in the sandbox, and a turn streams into the thread.
2. Kill the node in the middle of the run, after at least one checkpoint with a file change.
3. The node starts again (or a second local node takes the run). Check: the patch and the session come from the store, not the old sandbox; the sweep removes the old sandbox; Pi resumes in a new sandbox and finishes.
4. Check: at most one PR on the test repository, the branch has the change once, the push came through the proxy (`gitcall`), and no sandbox of the run is left.

**Milestone 2 (ACA, the work team): the same run with the node in a container app and the ACA group.**

- First, a proof on Azure with a throwaway runner image: a sandbox in the sandbox group dials a test listener in the VNet over the private route, with egress denied except that listener, and repeats the corpus, Git included. The keepalive keeps a sandbox awake through a turn longer than the auto-suspend interval, and a sandbox with no keepalive suspends.
- Then the four steps of milestone 1, with an empty mirror cache after the node's restart, and no sandbox of the run left in the group.

**ACA preflight (a checklist for the work team; run nothing now):**

- [ ] The subscription can create a sandbox group in the chosen region; pricing for the expected sandbox hours and size M.
- [ ] A role assignment of SandboxGroup Data Owner, scoped to that group, can be made for the node's managed identity. Is there a narrower role, and which API version is GA?
- [ ] The sandbox group can connect to a subnet of the VNet that the Ether app's environment uses.
- [ ] The sandbox group can pull the public sandbox image by digest, and the disk image is made from it in CI or at deploy.
- [ ] Does the image's entrypoint run, or is a command per sandbox needed (and can it carry the runner's settings)?
- [ ] Deny-mode egress: still HTTP on port 80 to one host or IP only, or do TLS, other ports or a CIDR rule work now?
- [ ] A Transform egress rule adds a header on a WebSocket upgrade to a private VNet address.
- [ ] The idle timer: which calls reset it, the auto-suspend range, and the maximum sandbox lifetime.
- [ ] After a memory resume, is the runner's socket dead (expected) and does it reconnect?
- [ ] Identity lifecycle `none` blocks the identity endpoint (`IDENTITY_ENDPOINT`) inside the sandbox.
- [ ] Cold start to the runner's `hello` under 15 s, and 20 creates in parallel (with 429 handling).
- [ ] The size limit of the file API (for `stage_file`, the fallback staging path).
- [ ] The Container Apps environment can keep the sandbox listener's port internal (VNet only) while the web port is public; else plan an internal-only environment with the web through a tunnel.
- [ ] The Ether app can reach the Git host and the model providers outbound from the VNet (no route or firewall in the way).
- [ ] The node's managed identity can read its key from Key Vault.

No VM sizing and no quota work.

**Local checks for microsandbox (the first build):**

- [ ] One allow rule reaches only the host gateway's listener port, without the `host` profile.
- [ ] The pids limit is applied.
- [ ] VMs left after a host reboot are found and removed by label.
- [ ] `msb` works when the node runs as the Windows service account.

## 12. Server packaging (summary)

- **An Ether server image**: the `ether` binary and the web files, running the node in the foreground. Built by CI and pushed to a public registry, like the sandbox image; never built by a cloud build task.
- **The node key from a secret store**: Key Vault, read with the node's managed identity at start (decided). The certificate and config come in the same way or as app settings.
- **SQLite on local disk.** SQLite stays on the container's local disk with the store in the bucket, as today; never on a network share (file locks on SMB are not safe for SQLite). The space files come back from the bucket at start, as after a failover. The Git mirror cache is also on local disk, and is lost on restart (section 6).
- **One replica per app.** More nodes means more apps, each with its own node key. During a revision change two copies may overlap for a moment; the leases fence the old one, and its runs hand over as in a clean stop: the runners get `moved` and the new copy adopts their sandboxes (section 14).
- **Updates by image tag.** A new update policy, "managed by the image": the node never downloads or swaps itself, and the Updates page shows the version and says that the image tag decides it.
- **No supervisor in a container.** The supervisor swaps programs, repairs service settings and holds listeners on a computer. In a container the platform starts and restarts the app, the image is the version, and a rollback is the previous tag. The app is the container's main process; the supervisor decision applies to installs on a computer only.
- **Ingress**: two container apps from the same image (section 14). The web app (control role) has the web and the API. The gateway app (gateway role) has the sandbox listener on its own FQDN, reachable only inside the VNet.

## Work team hand-off

The work team listed what blocks an ACA deployment for them. Each item, what the design does with it, and what is left for them.

1. **Pi transport.** They planned exec streaming without a TTY, with an outbound bridge as the fallback.
   - **In the design:** the outbound bridge from the start. The runner dials the node, and Pi runs as the runner's child process. No exec stream carries the run, so the non-TTY question does not arise (section 2).
   - **Their first proof:** one runner `hello` and one Pi turn over the WebSocket, from a disposable sandbox.
2. **Workspace and checkpoints.** They assumed Git and the push on the control app.
   - **Owner decision:** clone, commit and push run in the sandbox, through the node's Git route. Credentials are still never in the sandbox (sections 5 and 6).
   - The node opens the PR and writes comments through the outbox. A checkpoint is the session and the diff, sent to the store.
   - The milestone has the kill-and-resume test, with exactly one PR (section 11).
3. **Gateway reachability and isolation.** They assumed private HTTPS.
   - **In the design:** one private host, the gateway app's FQDN, serves `/runner`, `/gw` and `/git` over HTTPS (sections 7 and 14).
   - **Added to the preflight below:** a sandbox cannot reach Blob storage, the identity endpoint (identity lifecycle `none`), or any other private service in the VNet.
   - One replica first (section 12).
4. **Lifecycle and fencing.**
   - **In the design:** names and labels per run and epoch, and the orphan sweep under the leader's lease (section 5).
   - The run token is bound to the runner connection and closed when the run is taken with a new epoch, so a fenced run can use neither the gateway nor the Git route. A push from an old epoch is refused.
5. **Packaging and provisioning: left for the work team.**
   - the server image and the pinned runner (sandbox) image, by digest;
   - templates for the app, the sandbox group, Blob storage and the network;
   - the node key in Key Vault;
   - one live revision holding the node identity at a time (single-revision mode);
   - quota and role (RBAC) preflight;
   - a live check of managed-identity access to Blob.
6. **Before real teams: authorization and operations.**
   - **Project authorization** is PR #72: membership, agent assignment and a signed forward.
   - **Still open** (in [roadmap.md](../roadmap.md), "After V1"):
     - offboarding (remove a person: sessions revoked, memberships removed, devices removed);
     - an audit view of run and Git actions (`gwcall`, `gitcall`);
     - a tested backup restore.
   - **One deployment per trust boundary.** Separate trust boundaries get separate deployments.

**Isolation checks for the ACA preflight** (added with this hand-off):

- [x] From a sandbox: Blob storage of the deployment is not reachable (by name and by private address).
- [x] From a sandbox: the identity endpoint gives no token (identity lifecycle `none`).
- [x] From a sandbox: no other private address in the VNet answers, only refusals of the egress proxy.
- [x] HTTPS to the gateway app's FQDN through deny-mode egress with an HTTP rule for that host, a WebSocket upgrade included.

All four passed on the test deployment on 2026-12-21 with `sandbox/isolation-check.sh` (30 checks), run in a thread. Each deployment runs it once: [deploy-azure.md](../deploy-azure.md#check-the-isolation-of-a-sandbox).

## Build steps after the design is agreed

Local kinds first (the owner's deployment and local nodes):

1. The protocol schema; `ether-runner` with the Pi RPC adapter (`-na`), the workspace in the runner, the spool, park, supersede, checkpoints with a temporary index and the restore note; Ether tools through the adapter.
2. The sandbox-group interface, the `EgressPolicy` object, the fake group and the conformance suite; the local group on Docker with its egress proxy (deny, allow, header transform), the runner behind a setting; the local proof in CI.
3. The Git proxy (routes, policy, streaming, caps, `gitcall`) and the binding per connection for `/gw` and `/git`; Ether tools as `tool_call`.
4. microsandbox and Host in the local group (egress deny, labels, the sweep for every kind, the slot defaults and limits, the idle window); dispatch across local nodes (capacity in the node record, the claim rule, the queued reason in the UI); milestone 1.
5. The mirror cache (fetch-through, then the read-only reference in the local group).
6. The node-side clone, the bind mounts, the stdio path and the node's Pi session edits are removed once every local kind passes the same tests.

Then the work team:

7. The ACA group against the same interface and conformance suite (dispatch: always the group), with the preflight first; the server image, container mode and the "managed by the image" policy; milestone 2.

Follow-ups:

- Measure a partial clone (`--filter=blob:none`) against a full clone on a large repository, with and without the mirror cache: start time, disk per sandbox, and lazy blob fetches during a run.
- The SDK gate test (section 3), then the SDK adapter.
- Package feed routes (section 6).
- Snapshot or fork for a faster start, never for correctness.

## 13. Answered questions (2026-12-20)

The owner delegated these runner and Pi choices; the answers are recorded in [decisions.md](../decisions.md#runner-in-the-sandbox-2026-12-20).

1. **V1 scope.** The local part is V1: the runner, the Git route, local egress deny, local sandbox groups and dispatch. The ACA group comes after V1, built by the work team, with the server image and container mode.
2. **Force push on the run branch.** It is allowed, with the ref check only. It is Ether's own branch, and agents rebase. The Push step records the old and the new head and shows "rewrote history" in the run. A force push is never allowed on any other branch.
3. **Local parking.** A local sandbox stays up for an idle window after a turn: 10 min by default, a setting. An answer or a new turn within the window reuses it. The window's end, or a node restart, parks it (checkpoint, then delete). The cloud keeps park after each turn, with the optional suspend fast path.

## 14. Run owners: control and gateway roles, reattach, drain

Status: built (2026-12-21). A run must live through a gateway restart, and the control plane stays mostly stateless. The pattern: one owner per run at a time, routing by a stable name, the state in the store, and clients that reconnect after a deploy.

**Two roles, one image.** A node has the `control` role, the `gateway` role, or both (`roles` in the config, `ETHER_ROLES` in a container, for example `control` or `control,gateway`).

- **Control** serves the web app and the API. It keeps no run state: it reads the space store and writes run commands (a message, an answer, Stop) into the run record.
- **Gateway** owns runs. It takes the run lease and serves `/runner`, `/gw` and `/git`: the credentials, the repository and branch rules, and the `gwcall` and `gitcall` audit.
- **Both** is the default, so a computer or a single-node deploy works as before.
- A control-only node takes no run and answers 404 on the sandbox routes. A gateway-only node serves no web app or API on its HTTP listener (the issuer documents and `/api/v1/version`, the health probe, stay).

**The owner rule.** The owner of a run is the gateway node on the same machine as the run's sandbox group. For ACA, the gateway app owns the runs of the ACA group. Only gateway nodes place runs (`RunTake`), so the lease is always on a gateway node that serves the run's group.

**Run commands go through the store.** Control writes Stop, an answer or a message into the run record. The owner reads it at its next check, each second. This is the path for a control node too: the write goes to the space's leader over the mesh, and the owner sees it. A command written this way also reaches a new owner after a move, which a call to one node would not.

**The stable name.** The runner dials one name for the gateway, set in the node config: `aca.node_url` (`ETHER_ACA_NODE_URL`), on Azure `https://<gateway app FQDN>`. It never dials one node's IP. Locally the name is the node's own sandbox listener.

**A self-verifying runner token.** The runner token is signed with the deployment's runner key (HMAC-SHA256; the key is a secret record in the deployment space, made on first use). It names the deployment, the space, the run, the sandbox and the sandbox's epoch, and has an end time (7 days). Any gateway node can check it with no memory of the sandbox. The run's gateway token stays bound to the connection, as before.

**The store holds the sandbox and the ack.** The run record has two more fields, written in the run's fenced commits:

- `runner_sandbox`: the name of the run's current sandbox;
- `runner_ack`: the highest runner sequence that the run has committed.

The node acks a frame to the runner only after a commit holds it, so the runner drops only what the store has. A new owner starts its dedup at `runner_ack`. No frame is handed on twice, and none is lost.

**What a gateway does with a `/runner` connection.** It checks the token, then reads the run:

1. **It holds the lease** (it has the slot): it serves the connection.
2. **The run's sandbox is another one, or the run is not running:** `refused` (`fenced`). The runner exits.
3. **The lease is free or expired:** it takes the lease with a new epoch and adopts the same sandbox. Nothing is created or staged again (a second `stage` and a turn the runner has seen are ignored). `welcome` carries the new epoch and `runner_ack`; the runner replays what is after it.
4. **Another live node holds the lease:** `moved`, with `after_ms` until that lease ends (at most 5 s). The runner dials the stable name again.

**Why `moved`, not a forward over the mesh.** In deny-mode egress the sandbox reaches only the stable name, so a redirect to a node address would be refused. A forward would put every model and Git stream through two nodes. The case is short: it happens while two copies overlap in a revision change, and the old copy drains (below) or its lease expires. A holder that lost its runner frees the lease when its reconnect window ends, if the sandbox still lives, so the wait always ends.

**Placement prefers a live sandbox.** When a gateway places a run whose lease ended, it looks at `runner_sandbox` in its group. If that sandbox runs, it adopts it, with the same steps as above. If the sandbox is gone, it stages a new one from the last checkpoint (`CONTINUE_MOVED`), as before.

**Drain.** On SIGTERM or a clean stop, each run of the node hands over. For a run through the runner on a shared group (ACA), the node sends `moved` (`after_ms` 0), keeps the sandbox, commits the last ack, and frees the lease at once. The runner dials the stable name again, and the next gateway adopts the sandbox. The move does not wait for the lease to expire. On a machine's own group the sandbox stops with the node, as before.

**A machine that stops takes its sandboxes with it.** Another node then restages the run from the last checkpoint, as before. That path stays.

**Protocol 2.** `moved` and the `epoch` in `welcome` are protocol version 2. Both sides speak 1 and 2 and use the highest they share. A version-1 runner gets no `moved` and keeps its epoch.

**On Azure: two apps** ([deploy/azure/main.bicep](../../deploy/azure/main.bicep), [deploy-azure.md](../deploy-azure.md)):

- **The web app** has the control role. Its ingress is public, or internal with a front door before it. The app uses `ETHER_BASE_URL` for its own redirects, so Easy Auth in front of it works.
- **The gateway app** has the gateway role and HTTP ingress on its own FQDN. In the internal environment, ingress `external` means reachable in the VNet only. Ingress IP rules allow only the sandbox subnet.
- **Private DNS.** A private DNS zone for the environment's default domain, with a wildcard and an apex A record to the environment's static IP, linked to the VNet. So a sandbox resolves the gateway FQDN.
- `ETHER_ACA_NODE_URL` is `https://<gateway app FQDN>`. The egress rule is an HTTP rule for that host. No extra port and no TCP transport rule.
- The environment stays internal. For a real project, front the web app with a public VNet environment or Azure Front Door with Private Link. A Cloudflare tunnel is fine for tests.

```mermaid
flowchart LR
  P["People"] --> W["Web app<br/>(control role)"]
  W -- "reads, writes run commands" --> S[("Space store")]
  G["Gateway app<br/>(gateway role)"] -- "run lease, commits, runner_ack" --> S
  G -- "create, inspect" --> AG["ACA sandbox group"]
  AG --> SB["sandbox: runner + Pi"]
  SB -. "wss://gateway FQDN/runner<br/>(private DNS, VNet only)" .-> G
  G2["New gateway copy"] -. "adopts after moved<br/>or lease expiry" .-> SB
```

**Proof tests** ([tests/owner.rs](../../crates/ether-e2e/tests/owner.rs): two nodes in one process and mesh, with a shared fake sandbox group; the runner is played by the test):

- a gateway that crashes: the same sandbox reattaches to the other gateway with the next epoch, and no frame is handed on twice or lost;
- a drain sends `moved`, and the other gateway takes the run before the lease would expire;
- a control-only node's Stop ends the run on its owner;
- a forged, expired or other-run token is refused;
- a sandbox that is gone (its machine died) is restaged from the checkpoint.

The runner's tests cover the reconnect while the sandbox lives and `moved` ([runner/test](../../runner/test)).

## 15. Keep the sandbox between turns

The next message of a thread reuses the sandbox of the one before, so installed tools, `node_modules`, build output and caches are still there, and the follow-up starts at once.

**Why both a warm and a suspended window** (measured on Azure, 2026-12-21). A sandbox reaches the gateway through the VNet only 11 to 13 s after its start, and again 11 to 14 s after a resume. A stop takes 5 to 6 s, a resume 2 to 3 s; memory, processes and disk stay. So suspend keeps the state but not the start time: only a sandbox that still runs answers at once.

**The checkpoint stays the state.** Before a sandbox goes idle, the run is shipped, or its changes are kept and saved, and its session is committed. A kept sandbox is a cache: each problem with it ends in a new sandbox from the checkpoint, at the same lease epoch, and the run does not fail.

### The states

One record per kept sandbox, `KeptSandbox` (kind `kept`), in the space of its thread. Its ID is the sandbox name. It names the thread, the run and epoch that created the sandbox (`origin`, `since`: the labels and the runner token say the same), the holder node, a fingerprint, the last ack, the ends of the two windows, and `run`: the run that uses it now, or none.

"A living sandbox with no run" is a state of its own (`run` is none). A sandbox that starts before the first message is in this state too, with no thread (see [below](#before-the-message-a-sandbox-for-a-person-who-types)).

```mermaid
stateDiagram-v2
  [*] --> InUse: a run creates it
  InUse --> Warm: done, shipped or kept, committed
  Warm --> InUse: next message (claim)
  Warm --> Suspended: warm window over, or its slot is needed
  Suspended --> InUse: next message (claim, resume)
  Warm --> Deleted: no suspend, access lost, quota
  Suspended --> Deleted: window over, cap, quota, access lost
  InUse --> Deleted: failed, stopped, parked, or the reuse failed
  Deleted --> [*]
```

| Setting | Default | 0 means |
| --- | --- | --- |
| `sandbox_warm_ms` (`ETHER_SANDBOX_WARM_MS`) | 15 min; it starts again after each turn | not warm |
| `sandbox_keep_ms` (`ETHER_SANDBOX_KEEP_MS`) | 48 h, after the warm window; only on a group with `suspend` (Azure, not microsandbox) | not suspended: deleted at the end of the warm window |
| `sandbox_kept_max` (`ETHER_SANDBOX_KEPT_MAX`) | 20 suspended sandboxes per node on a shared group, the node's slots on a machine's own group | none suspended |

| `sandbox_typing_ms` (`ETHER_SANDBOX_TYPING_MS`) | 2 min, from the first key of a message | no sandbox starts before the message |

With the warm and the suspended window 0, a sandbox is deleted at the end of its run, as before. No sandbox is kept past 6 days after its first run started, because its runner token ends after 7.

- **Who changes the state.** Each change is a compare-and-set on the record's version, in one write with what belongs to it. "Done" and "idle" are one write. The claim is one write with the new run's `runner_sandbox`. A give-up deletes the record first, then the sandbox. So of a claim, a give-up and a sweep, one wins, and the others leave the sandbox alone.
- **Warm.** The runner stays connected and the node's keepalive runs (every 100 s on ACA, whose own auto-suspend is 300 s), so the group does not suspend it early. The keepalive stops when the warm window ends.
- **Suspended.** Only where the group can suspend. Microsandbox cannot: `msb pause` keeps all the memory of the sandbox, so there an idle sandbox is deleted at the end of the warm window, or sooner when a run needs its slot. The thread goes on from the checkpoint. Issue #363 has the plan to save a snapshot first. Elsewhere, the node calls `stop` on the group. The runner notices the clock jump after the resume and dials again at once.

### When a sandbox is reused

All of these must hold; else the run gets a new sandbox:

- the run is new (not a retry or a move) and continues the thread's session;
- the record is idle, in its windows, in the same space and thread, and this node holds it (or its holder is gone);
- the fingerprint is equal: deployment, space, thread, project and its settings (the list of repositories with host and base branch, acting identity, Git policy, needs), repository, agent and its Agent ID, acting identity and person, sandbox kind, image, node version, the gateway's stable name, and egress policy;
- the project is not archived, and the person or the agent still has access.

The claim then binds the sandbox to the new run ([sandbox.rs](../../crates/ether-identity/src/sandbox.rs)), and only within the same space and acting identity.

**The working tree.** The node sends `next` with the new stage. The runner stops the old harness, and brings each repository to what a new clone would have: it fetches the base, asks the remote for the run branch, and checks out the pushed branch, or the base if the branch is gone (merged and deleted). A push or a merge by a person is thus taken in. The tree must be clean before and after (Git-ignored files stay), with no merge or rebase under way. Then it answers `ready` with the head, runs the project's setup and starts the harness with the session of the checkpoint. The setup costs little in a kept sandbox: it asks mise what is missing, and installs nothing when the tools are there. The agent's instructions still have the install hint. An error in `ready`, a runner that does not connect in 45 s, or no `ready` in 120 s ends in a new sandbox.

**Kept changes** (`git.kept` in the stage). The message before pushed nothing ([decisions.md](../decisions.md#the-end-of-a-message-open-the-pr-or-keep-the-changes-2026-12-21)), so the tree is not clean and that is right. If the run branch on the remote is where the runner last saw it, the work folder stays as it is, with its start commit. If someone pushed to the branch, the runner answers `ready` with an error, and a new sandbox puts the change back from the checkpoint. With `ship_only` in the stage, no setup runs and no harness starts: only `ship` follows. Both fields are additive.

`next` and `ready` are additive: the runner names `ready` in the `ops` of its hello, and a sandbox whose runner does not know it is not kept.

### Tokens between runs

| | In the sandbox | At the end of the run | For the next run |
| --- | --- | --- | --- |
| Runner token | no (ACA: in the runner's memory) | stays: it only says which sandbox calls | the same one |
| Run token (models, feeds, Git route) | never | dead (`gateway::finish`), before the sandbox is idle | a new one, bound to the runner's new connection slot |
| Egress key | never: the egress proxy adds it | dead with the run token | a new one |
| Step files of the thread (store and read, over the connection) | - | closed (`close_files`) | the new slot has the new run's scope |

1. **End of the run.** `gateway::finish` removes the run token, its Git route and its egress key. The connection stays up but names a dead token: a model or Git call on it is refused. So is a call that the egress proxy still sends with the old key.
2. **Idle.** The node makes a new egress key and sets it with `set_egress`. No run has this key, so it opens nothing.
3. **The next run.** The node registers the sandbox with a new slot that holds the new run token, and binds the idle key to that token. The runner dials again (`moved`) and gets the new slot. The runner's token still names the run that created the sandbox; the slot and the store lookup know it as the `origin`.

ACA applies a new policy 1 to 3 s late. That is why the new key is set when the sandbox goes idle, not when the next message comes. If the message comes sooner, or the key is not known (the node restarted), the node sets a key and waits 4 s before `next`. An application that is later still gives refused calls, never more rights: the old key is dead for ever.

Background processes that the agent left keep running. While the sandbox is idle they reach neither models, nor Git, nor feeds. In the next run they act with that run's rights, which is the same thread, agent, project and person.

### Slots, the cap and the quota

- A warm sandbox counts against the node's slots, but a queued run does not wait for it. When a run starts and there is no slot left for a new sandbox, the oldest warm one is suspended in the background (or deleted, where it cannot be suspended).
- A suspended sandbox takes no slot. At the cap, the one that has been idle longest is deleted.
- When the group answers a create or a resume with a quota error, the node deletes its longest-idle kept sandbox and tries again, until none is left.

### The end of a kept sandbox

- **On time:** the holder deletes it at the end of its window.
- **Early:** every 30 s the holder checks its idle ones. It deletes a sandbox whose thread is gone (a closed quick chat), whose project is archived, whose agent is stopped or gone or no longer in the project, or whose person is gone or no longer a member. (Ether has no archive state for a thread.)
- **The holder stops or moves:** on a shared group a stop frees the record (`node` is empty), and another gateway takes it over within 30 s. The same goes for a holder with no live node record. On a machine's own group a stop deletes them, and a start deletes what a crash left.
- **The sweep** reads the record of each sandbox whose creating run has ended. It keeps an idle one in its window, and one that its present run uses. It deletes the rest.
- **Azure's own auto-delete** is the safety net if no gateway runs: `keep` + 1 h after the suspend. It counts from the suspend, so it never ends a long run.

### Before the message: a sandbox for a person who types

The start of a sandbox takes time: on ACA the gateway is reachable 11 to 13 s after the create. A person needs some seconds to write a message. So the sandbox starts at the first key (issue #122).

**The hint.** The web app calls `POST /typing` once when a text field is no longer empty (after 300 ms), with where the message goes: the thread, or the project, the agent and the repositories of a new chat. It calls again only when the place changes, or with a key after two minutes. It does not wait for the answer and shows no error. An older node answers 404. The node answers 204 also when it starts nothing. It checks first that this person may start a run there, with the checks of the message itself.

**Which node.** For a thread: the node that holds its sandbox. For a new chat: the preferred machine of the project, else this node, else the node with the most free slots (from a web node that runs no sandbox). The hint goes there over the mesh with the person's session, as a forwarded request does, and at most one time.

**The waiting sandbox** is a `KeptSandbox` with an empty `thread`; `person` is who types. Its fingerprint is the one of the first run, with no thread. Because it is a kept sandbox:

- the claim is the same compare-and-set. A run of this person with the same fingerprint takes it, and the claim writes the thread into the record. The run then sends the plain `stage`, not `next`: nothing ran in it before. If the group is still making it, the run waits for that and starts no second one;
- the check every 30 s deletes it when the person, the agent or the project loses access. A clean stop deletes it. After a crash, the record is there and another gateway (or the next start of the machine) deletes the sandbox. The record is written before the create, so there is no sandbox without one.

**No rights before the message.** No run exists, so there is no run token for models, Git, packages or tools. The connection slot has no token: a model or Git call answers 403, and the step files are closed. The egress key in the policy belongs to no run, so the egress gateway refuses it. The runner has no stage: no repository, instruction or setup command is there. The run brings all of this with its claim. The runner token only says which sandbox calls.

**A suspended sandbox of a thread** is resumed in the same way. It has no token until the message comes. With no message it is suspended again after two minutes, for the rest of its window.

**Limits.** At most one waits for a person on a node: another place ends the first one. It takes a free slot. With none, the warm sandbox of the same person that is idle longest is suspended for it (issue #273); never one of another person, of a thread that a project started or of a run, and never one that would be deleted because nothing is kept suspended here. A run does not wait for it: when a run needs the slot or the group is full, the waiting ones go first. If the message needs another sandbox (another project, agent, repository, image, size or node), the waiting one is deleted and the run starts as always.

**Not built:** a thread with no kept sandbox gets none before the message; with several gateways, a sandbox that is resumed on one and a new one on another can wait for the same person at the same time, for two minutes at most.

### What a new sandbox has

When a new sandbox continues a thread or a run, the restore note in the agent's instructions says what is gone, and the runner adds the files that were not saved or did not come back ([step-files.md](step-files.md)). A test holds this table ([kept.test.ts](../../runner/test/kept.test.ts), "what a rebuilt sandbox has and what it loses"):

| | In a new sandbox |
| --- | --- |
| The session | back |
| Changes to tracked files; new files | back, not committed |
| Local commits that were not pushed, and the agent's other branches | back |
| Files that Git ignores, and the keep folder `.ether/keep/` | back, up to the limits; what is over them is named |
| Secret files (`.env` and such) | back, if the deployment has a key for them and the run acts as the same identity |
| Cache and build folders (`node_modules`, `target`) | lost; the agent is told which |
| Stashes | lost |
| Installed tools, processes, files outside the work folder | lost |

With no repository, the files in the work folder come back in the same way.
