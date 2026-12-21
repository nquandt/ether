# Decisions and open questions

This file lists the owner's decisions up to 2026-12-20. The architecture page gives the detail and the reasons. "Draft" means a proposal that the owner has not decided yet.

## Product

- **One product.** One platform, one backend (some internal services are OK) and one web client. Desktop and phone apps come later, so the client and the server stay separate.
- **Two rhythms.** Quick personal chats that go to history, and focused project work with platform tools (MCP) scoped to the project.
- **Not a "factory".** Ether is a project and product environment where people and team agents work together.
- **Design first.** Describe, diagram and decide everything before any build. No code until the owner says the design is done.

## Vocabulary and identity

- **Team** (an Entra group) owns projects and agents.
- **Agent:** has its own Entra agent identity and the team's groups by default. It works like a coworker of the team.
- **Persona:** a role in one session (QA, worker, PO). It is the same agent, and it may narrow access but never widen it.
- **Assistant:** one "Ether assistant" identity for all users. It always acts on behalf of the person (their spend, their PRs).
- One Agent ID blueprint per deployment. Agent ID sits behind an adapter.
- Agent work is paid from the agent or team budget. Budgets warn at 80% and stop at 100%.
- Per-agent kill switch: Ether suspends the agent (the gateway refuses, tokens are dropped, sessions pause), plus Entra disable. Never disable the blueprint.

## Access

- **Read** follows the agent's identity. Agents may read other teams' repos to learn patterns.
- **Write** follows the project when a session starts in one: only the project's repos.
- A direct chat with an agent (no project) is read-only.
- Cross-repo changes (migrations) get a dedicated project and agent, closed afterwards.
- Reading a project's threads needs project membership. Making an agent work also needs a place on the agent's caller list, checked at every prompt from every channel.
- Adding an agent to a project needs a sponsor of the agent. A repo joins a project only if the project's agents can already reach it.
- In work organizations, team-agent credentials never live on a computer that one person controls.

## Nodes and topology

- **One node type.** No server/worker split in the product: just "node", one distribution. Every node can serve. The only setting is sandbox capacity, a number (0 = serves or leads but runs no sandboxes).
- **The daemon is written in Rust.**
- **iroh stays** for node-to-node and CLI links. A node key is the address. Home users may use public relays; companies host their own relay. Browsers use HTTPS.
- A cloud **referee** for leader resolution is acceptable. The referee configuration is separate from the store configuration.
- A shared node that you opt in to can lead your personal space, so personal agents continue when your laptop closes.
- First setup is `ether setup`, a terminal UI over the node's local socket. There is no localhost setup web page.
- Draft: one leader per space chosen by a bucket lease with an epoch; the SQLite log ships to the bucket; any node forwards writes.

## Sessions

- A session is a lease (owner node + epoch), not a process. The leader follows available compute.
- Commit every loop step, so that a session resumes on another node at the exact step. A returning node is fenced and drops its extra step.
- Draft: an Ether step log per model request at the gateway and the shim; a durable harness as a separate track. Harness order: Pi first, OMP second.

## Inference

- A swappable system layer, not a harness feature. Fixed front shapes (OpenAI chat, Responses, Anthropic Messages, model list with aliases).
- Backends: personal login, API key, an endpoint (Foundry, AI gateways, LiteLLM, OpenRouter, Bedrock), or pass-through to an enterprise gateway.
- Personal model logins are for one person's own sessions only, never for agents. The deployer must check each provider's terms.

## Channels and plugins

- Ether is the client. Teams, Slack, email and others are channels into the same agents and threads.
- Plugins let teams build features inside Ether (pages, menu entries, run templates, automations). Footing is an optional plugin, never built in. Each rule is an Agent Skill.

## Scope

- V1: "a team agent ships PRs" on one or more nodes. Work item → agent → PR → CI and review comments back to the same run → people review and merge in the Git host. Ether never merges.
- Multi-node support is in V1 from the start (2026-12-19). It was V3 after the review.
- The personal space, with the Assistant and personal model logins, is in V1 (2026-12-19). It was V2.
- V2: plugins v1 and quick chat.
- In work organizations, the tracker (GitHub or Azure DevOps) is the source of truth.

## V1 build (2026-12-19)

See [v1-build-spec.md](v1-build-spec.md).

- Rust for the whole node: daemon, API, leader, gateway and web server. Crates: `tokio`, `axum`, `rusqlite`, `iroh`.
- Harness: Pi first. The quality bench runs later.
- Identity: an adapter from the first commit. A local adapter first, then Entra Agent ID.
- Git host: GitHub first, and Azure DevOps through the same adapter in V1.
- Durability: commit every loop step and resume on another node at the exact step, in V1.
- Web client: web tooling (TypeScript, React, TanStack). A native desktop client, maybe GPUI, is for later.
- Client contract: generated and checked in CI. OpenAPI made from the Rust types, with an RPC framework (ConnectRPC) as the alternative.
- Personal Git identity: an app connection is preferred (GitHub App user token, Entra delegated access on Azure DevOps). A PAT is allowed if the person chooses it.
- The design is done (2026-12-19). Code starts with build step 1.
- Agent Git identity: the deployer chooses one shared identity (one GitHub App or one service principal for all agents) or one identity per agent.
- Store (2026-12-19): Ether's own store inside the node, not sqliteless. The leader of a space owns that space's SQLite file (one file per space). Ether takes the sqliteless patterns and may build the Litestream function into the node.
- Write safety: one writer per space; Litestream-style shipping to the bucket in V1. Extended write safety later.
- Who acts: the person in the personal space; the project's agent in a project. Agents are defined per permission scope (one agent for many projects, or many agents). A person who uses Ether only for themselves may set projects to act on behalf of the owner (the default in a single-user setup). This is allowed only while the project has one member; a project with more than one member requires an agent.

- When no node is on, Ether is paused. Each schedule has a missed-run policy (default: run once). Each event trigger has a late-event policy (default: deliver late). Only a new leader catches up from the Git host, from a watermark per source. A gap longer than the pause limit (default 5 min) is a pause; a shorter gap is a failover. Event intake adapters come after V1.
- Failed step: Ether retries one time by itself, then stops and asks.
- Node trust (2026-12-19): iroh proves the node key; Ether decides membership. The owner key signs node certificates on the owner's device, and no node holds a signing key. Removal list entries last until the node's last certificate expires. Space checks on the leader, a key for each space in the bucket, and the person's own token in a personal space.
- Owner key: a synced passkey by default, a recovery key shown one time, and `ether setup --reset-trust` as the last option. Optional for indie and personal users: Azure Key Vault as the signer. Cloudflare keeps only an encrypted backup: it has no service that signs with a key that never leaves it (checked 2026-12-19).

## Sandboxes (2026-12-20)

- Sandbox drivers sit behind one interface: an OCI image, mounts, ports, limits and stdio.
- V1 default: **microsandbox** (`msb`, a microVM per run; Linux with KVM, macOS on Apple silicon, Windows with Windows Hypervisor Platform). Runs that need Docker get a Docker engine inside the VM, not the host socket.
- V1 fallback: a Docker-compatible engine (Docker Desktop, Docker Engine, Podman, OrbStack, Colima, nerdctl with a Docker socket), where microsandbox does not run.
- No driver: the node cannot run sandboxes. It serves and leads with 0 slots. Ether never falls back to host mode by itself; `--sandbox host` is for tests only.
- Later drivers: Docker Sandboxes (`sbx`), ACA sessions in the cloud, OS-native drivers. Other people can write drivers for the same interface.
- microsandbox: https://microsandbox.dev/, source at https://github.com/superradcompany/microsandbox. It is beta, and its Windows support is a preview.
- **The model gateway has a listener of its own** (2026-12-20). `/gw/<run token>/...` (and the recall tools under it) was on the listener of the web app and the API, which a tunnel serves, so a leaked run token worked from the internet while its run lived. Now the gateway listens only on `gateway_http` in the node config: by default `127.0.0.1:4748`, plus the Docker bridge gateway with the Docker sandbox on Linux, the addresses that each sandbox kind uses to reach the host. The main listener answers 404 for `/gw`, and the gateway listener serves nothing else. Run tokens, routes and the checks at each call do not change. See "The model gateway port" in [install.md](install.md).

## Install scopes (2026-12-20)

See [install.md](install.md).

- Ether installs in one of two scopes, on Windows, macOS and Linux: `ether install --scope user|system`.
- **User scope**: no admin rights. The node runs as the signed-in person and starts at their sign-in: a per-user scheduled task on Windows (hidden), a LaunchAgent on macOS, a systemd user unit on Linux (`loginctl enable-linger` keeps it running without a session; that needs admin once). Data in the person's data folder.
- **System scope**: admin rights once, at install. A system daemon that starts at boot with no one signed in and comes back after a crash or an automatic restart: a Windows service (automatic, delayed start; restart on failure), a LaunchDaemon on macOS, a systemd system unit with `Restart=always` and a dedicated `ether` user on Linux. Program and data in machine folders. Only the service account and the admins can read the data folder, because the keys live there.
- Why: a node on a shared or always-on computer must run with no one signed in, and must not depend on one person's profile. A person who only tries Ether, or has no admin rights, still gets a node that starts by itself.
- **The sandbox follows the scope.** In the system scope, microsandbox lives in the machine data folder (`msb` and its images and VMs), and the node runs every `msb` command with `MSB_HOME` set to it (`msb_home` in the config). So the service account owns the image store and the VMs. The installer downloads the pinned microsandbox release (0.8.7, SHA-256 pinned in the code from the release's checksums file) or copies a local one (`--msb <dir>`). Docker stays the fallback.
- **Windows service account**: the virtual account `NT SERVICE\ether` by default, LocalSystem with `--account system`. Not confirmed yet: whether microsandbox and Windows Hypervisor Platform work under the virtual account. The first real install confirms it; LocalSystem is the fallback.
- macOS system scope runs as root for now; a dedicated account comes later.
- The public address and the tunnel stay outside Ether for now. `--base-url` on `ether install` writes the public address into the config.
- A user-scope node moves to the system scope with `ether install --scope system --from-user`. It refuses while a node runs on the user data folder (the node holds a lock on `node.lock` in its data folder).

## Reach, storage and events (2026-12-20)

See [roadmap.md](roadmap.md).

- **Every combination of use is supported**: one computer or many, user or system scope, local folder or cloud store, any way to reach the node.
- **Storage: a local folder first, then a nudge to cloud storage.** A local folder bucket is the default, so a try-out needs no account. The app then asks the owner to add cloud storage (Azure Blob, R2, S3) with a short form that tests the connection. A deployment with more than one computer needs it.
- **No store replication between nodes without a shared store.** A shared bucket stays the source of truth and the referee keeps one leader. Each node keeping its own store and merging later needs a quorum or merge rules that runs, leases and PR ownership cannot use safely. It is a separate project, maybe never. A team whose laptops all close at night uses an always-on node; in the morning the first node to start takes the lease and catches up.
- **The tunnel stays outside Ether.** People reach a node in many ways (localhost, LAN, Tailscale, a tunnel with an access proxy, dev tunnels, a company proxy); if Ether contained a tunnel, it would own a second service, its updates and a provider token. Ether helps: a "Reach your Ether" guide, an `ether doctor` check, and later an optional helper that installs the tunnel connector as its own service.
- **Tunnel failover uses replicas.** A tunnel connector with the same tunnel on each node computer, each pointing at its own node: the provider sends requests to a connector that is up. Any node serves the web app and forwards writes to the leader.
- **Webhooks go to an event intake, never directly to a node.** V1 uses polling of open PRs (every 30 s) and catch-up from a watermark when a node takes the lease. After V1, an intake (a Cloudflare Worker with a queue first, then an Azure Function with Service Bus) checks the signature and keeps each event until the leader pulls it. Why: no inbound path to a node, no lost events while all nodes are off, one webhook URL for each app, events from systems with no catch-up, and later a wake for a stopped cloud node. Catch-up stays as the safety net; events are removed as duplicates by ID; polling slows down while the intake is healthy and goes back to 30 s when it is not.
- **Updates**: signed releases, an upstream or mirror source, and an `auto`, `notify` or `pinned` policy per deployment. See [updates.md](updates.md).
- **Sign-in**: "claim" is only the first setup; a new device signs in by approval from a signed-in device or with a code; sessions renew on use. See "Sign in on a new device" in [v1-progress.md](v1-progress.md).

## CLI client and daemon (2026-12-20)

See "The CLI: client and node" in [install.md](install.md).

- **One program, two roles.** "The ether CLI client is not necessarily the same as the daemon: one is the server and one is the client." `ether` stays one program (one install, one self-update); the roles split by command and by sign-in.
- **Client**: `ether login [<url>]` signs in as a person with device pairing (the CLI shows a code, a signed-in browser approves it). The CLI is then a device of that person, "CLI on <host>" in Your devices, and can be signed out there or with `ether logout`; `ether whoami` shows who and where. The session token is kept per OS user (Windows `%APPDATA%\ether\client.json`, else `~/.config/ether/client.json`, owner-only), never in the node's data folder. Client commands (`ether status`, `ether storage show|test|move`, `ether ticket`) go over the HTTP API with that person's rights, so owner-only rules apply as in the web. Storage credentials still come only from the environment and go to the node in the request body.
- **Node (daemon)**: `ether node setup|run|install|uninstall|doctor|claim|join|remove|id|up|sandbox-image|status` works on the node of this computer through its data folder and local socket, with the admin-only token. The earlier names (`ether run`, `ether install`, …) stay as aliases: installed services call `ether --data <dir> run …`, and a self-update must not break them.
- **Fallback**: a client command with no login uses the local socket when this user can read the node's `local.token` (a user-scope install, or an admin), as before.
- Why: on a system install the data folder is admin-only, so a normal user could run no client command; signing in as a person also gives the CLI the same rights as that person in the web, not the machine's.
- Behind Cloudflare Access, the CLI sends an Access service token from `CF_ACCESS_CLIENT_ID` and `CF_ACCESS_CLIENT_SECRET`. Nothing more for proxies.

## Recall across projects (2026-12-20)

The goal (owner): the Assistant knows every project in progress and can go back in history. "A year later, what did we do for that house project, what did it cost, what did we decide to buy, what was the plan", also when the project is archived or old. Ether never loses this information.

- **One SQLite file per space** (decided 2026-12-19). **Today that means two kinds of file**: the personal space of each person, and the one team space of the deployment, which holds **all** projects. A project has no file of its own yet: all projects share the team space file. "A space file per project" is an After-V1 item (see [roadmap.md](roadmap.md)). There is no central copy of data across spaces. A search fans out at read time over the spaces that the person can read **now**, so a person who leaves a project no longer finds it.
- **1. A full-text index in each space file.** SQLite FTS5 over messages, decisions and answers, plans, work items and PR titles, with the time, the thread and the project. Triggers on the object table keep it in step with every write, so it is part of the space file and of its snapshots in the bucket. An existing space file gets the index when it opens (a migration that fills it from the data).
- **2. A recall tool for the Assistant**, the agent of the personal space: it searches every space and project that the person can read, archived ones included, with filters for a date range, a project and a kind. It returns snippets with links (space, thread, message, date). The Assistant then reads the threads it needs and answers. The same search is a plain API, `GET /search?q=&from=&to=&space=&kind=`, and the web app has a simple search page behind the search icon of the sidebar.
- **3. Archive a project**: read-only, never deleted. An archived project leaves the main project list (an "Archived" group); its threads, work items and search stay. Writes to it are refused with a clear error, and no run, schedule or trigger starts in it. Unarchive brings it back. Only the owner of the deployment or the person who made the project archives or unarchives it.
- **4. After V1, document only:** at the end of a thread, a short summary (decisions, costs, next steps) written into the space, for better recall.

How it maps to the code today (checked 2026-12-20): there is one file per space, the personal space of each person and the team space (`team_space` of the deployment). Every project lives in that one team space file; no project has its own file. So the search reads the person's own space and the team space, and in the team space only the projects that the person is a member of. After V1, when each project gets its own space file, the same index moves with it, and an archived project's space needs no leader: reads and search come from its last copy in the bucket.

## Durability and joining (2026-12-20)

Decided by the owner after the cluster fixes (PR #51) showed that an answered write could be lost, that a follower made one round trip to the leader for each read and write of a request, and that a second node needed `ether join`.

- **Ship before answer.** The leader answers a write only once it is durable in the space's store: shipped to the bucket, or written to the local folder when there is no cloud bucket. Writes that come within about 200 ms of each other share one ship (`ship_group_ms` in the node config, 200 by default). The owner accepts 0.1 to 0.3 s more for each write. Reads do not change. A write that cannot be shipped within 10 s, or whose leader lost the lease before the ship, ends with 503 and `Retry-After`: it was not saved and may be sent again. Measured before and after on a local node with a folder bucket (see "What happens when a node goes away" in [install.md](install.md)).
- **A step that cannot run twice has a key.** Every effect outside the space (a PR, a push, a comment on the Git host, a run start, an Inbox item, a notification) either looks up an earlier result at the outside service (a PR by its branch, a push by the remote branch) or has an ID made from what it answers, written in the space with the step's state, so a retry, a restart or a new leader finds it and makes nothing twice. Writes that a follower forwards carry a request ID; the leader keeps the IDs of the last 10,000 writes of a space in the space file (`_ether_req`), and a write sent again with the same ID gets the first answer and is not applied a second time, also on a new leader after a failover.
- **Auto-join.** A node with a valid certificate signed by the owner key joins with no `ether join`: a node that calls shows its certificate in the hello of the call, and the node it calls checks it against the owner key and the removals; each node also writes its certificate and address to the referee (`nodes/<node ID>.json`), so a node finds the leader it must call, and every node lists the others, with no ticket. The leader takes its mesh calls and lists it under Nodes. A removed (revoked) or expired certificate stays refused. `ether join` keeps working.
- **A follower forwards the whole request.** For the API paths that serve shared data, a follower sends the whole HTTP request (method, path, headers, body) to the leader in one mesh call and streams the answer back, instead of one round trip for each read and write. The caller's identity comes from the follower's own check of the session, as a person ID in the mesh message; the leader never takes it from a header that a client can set. What is about the node itself (its version, updates, storage, the Nodes page), the event stream and the sign-in steps stay on the follower. Old and new nodes keep working together during a rolling upgrade: a node says what it can do in its hello (`http/1`, `req/1`), and a follower sends a leader of an older version the calls of each read and write, as before.

## Storage identity: Entra with no secret (2026-12-21)

- **A SAS that someone renews each year is not the default.** A forgotten renewal stops the whole deployment, and a SAS on disk is a secret to copy to every node.
- **The storage identity belongs to the deployment (its nodes), not to a person.** People sign in through the OpenID Connect support (an Entra tenant works there); the store does not use their accounts.
- **V1: Azure Blob with Entra and no secret.** The location says how a node gets its token, in its URL: `azure+https://<account>.blob.core.windows.net/<container>[/<prefix>]?auth=managed[&client=<client-id>]` or `?auth=federated&tenant=<tenant-id>&client=<client-id>` (or `ETHER_AZURE_AUTH`, `ETHER_AZURE_TENANT_ID`, `ETHER_AZURE_CLIENT_ID`). The tenant and client IDs are not secrets, so they may be in `config.json`. A node then needs no secret of its own: only these IDs and its node identity.
  - **Managed identity** when a node runs in Azure: the instance metadata service (IMDS), or the App Service and Container Apps identity endpoint (`IDENTITY_ENDPOINT` and `IDENTITY_HEADER`).
  - **Workload identity federation** everywhere else, with Ether as its own OpenID Connect issuer. The deployment publishes `<base URL>/.well-known/openid-configuration` and `<base URL>/.well-known/jwks.json`. A node signs a short client assertion (`iss` the base URL, `sub` `ether:<deployment ID>:storage`, `aud` `api://AzureADTokenExchange`, 5 minutes) and trades it at `https://login.microsoftonline.com/<tenant-id>/oauth2/v2.0/token` (client credentials, a `jwt-bearer` client assertion, scope `https://storage.azure.com/.default`) for a token. The node keeps the token until 5 minutes before it expires, and sends `Authorization: Bearer` and `x-ms-version` on each blob call.
  - **The role**: Storage Blob Data Contributor, on the container only.
- **Which key signs: a key of each node, bound to its node identity.** Each node makes its own RSA key (`issuer.key` in its data folder; Entra checks RS256) and never sends it anywhere. The JWKS lists the public key of each member node. A key is in the JWKS only with a signature by that node's node key, the key that the owner certified in its membership, and only while the owner has not removed that node. Why not the other choices:
  - *The owner key* stays off the nodes (on the owner's device or a passkey), and a node needs a new assertion every hour. It cannot sign them.
  - *One deployment issuer key that the owner key certifies, held by every node*, is a shared secret: it has to travel to each new node (the encrypted hand-over is after V1), and a node that the owner removes keeps it, so a removal would need a new key everywhere. With a key per node, a removal takes that node's key out of the JWKS and no other node changes; a stolen data folder gives one key that the owner can cut off; no private key ever leaves the node it was made on.
  - The binding signature means that a member node cannot put a key into the JWKS in another node's name, so a removal always takes effect.
- **How the JWKS learns a node's key.** A node that runs writes its key (with the binding signature) into the deployment space; every node serves the JWKS from there, plus its own key, plus the last list it saw (kept on disk for a restart). A new node whose key is not published yet sends it to the leader of the deployment space through a peer it knows, before it takes its leases. A node that knows no peer yet prints its key (`ether issuer-key`) and the owner adds it on a running node (`ether storage trust-key`), the same copy step as the membership. Entra reads the JWKS again when it sees a key ID it does not know; that can take some minutes. The node records in the store (`nodes/<node ID>.json`, auto-join) do not carry the issuer key: on a federated store a node can read or write them only once Entra takes its key, so they cannot be the way the key gets in. The deployment space can, through any peer, and a node's issuer key is bound to the same certified node key that its record names.
- **The issuer endpoints are public by design** and need no session. An access proxy in front of the node (Cloudflare Access or another) must let through only `/.well-known/openid-configuration` and `/.well-known/jwks.json`, nothing else.
- **Kept**: a SAS and the account key stay as they are for now.
- **The issuer and the token step are generic.** The assertion has a configurable subject and audience (`subject=` and `audience=` in the location URL), so other clouds can trade the same assertion later without a change to the issuer (AWS STS `AssumeRoleWithWebIdentity`, Google Cloud workload identity federation).
- **After V1** (see [roadmap.md](roadmap.md)): a service principal with a certificate that Ether rotates; a SAS or the account key as a "simple mode" with a warning 30 days before a SAS expires, and an encrypted hand-over of the credential to a joining node after its certificate check; S3 with AWS IAM federation and AWS compute roles.

## Agent tools (2026-12-20)

The owner left the design to the build, for the long term and the most flexibility. Today a run has three hand-written Pi tools: `ask_person` (`sandbox/ask.ts`, an RPC dialog that the runner sends to the Inbox) and, for the Assistant only, `recall_search` and `recall_read_thread` (`sandbox/recall.ts`, calls to `/gw/<run token>/ether/…`). Each new tool would mean a new file, a new switch arm in the gateway and a new line in the instructions. This decision replaces that with one registry.

### One registry in the node

- **Every agent tool is a row in one registry in the node.** A row has: a name (`ether_<noun>_<verb>`), a version, a JSON schema for the input and one for the output, `read` or `write`, the identities that may use it (the Assistant, a project agent, later a product-owned agent), a confirmation rule (`none` or `person`), and the API route that it wraps.
- **A tool wraps an API route; it adds no rights.** A tool call goes through the same permission check as the web app and the CLI, as the identity that the run acts for (the person for the Assistant, the agent for a project run). A tool never does more than that identity can do in the web app. A tool with no route behind it is not allowed: the route comes first, then the tool.
- **The schemas come from the same Rust types as the OpenAPI contract.** So a tool and its route cannot drift, and CI checks both.
- **One description per tool, written for a model.** Short, with when to use it and when not. The instructions of a run no longer list tools by hand.

### Two exposures of the same registry

- **Pi: one generic extension, `sandbox/ether.ts`.** At start it asks the gateway for the run's tool list (`GET /gw/<token>/tools`) and registers each tool with its schema. A call goes to `POST /gw/<token>/tools/<name>`. It replaces `recall.ts` and the hand-written tools over time. `ask_person` stays a harness dialog (it needs the RPC wait), but it is listed in the registry like the others.
- **Other harnesses: one MCP endpoint per run token**, on the gateway (`/gw/<token>/mcp`, streamable HTTP). Copilot, Claude Code and Codex connect to it later. Not one MCP server per tool, and not one per product.

### Core set and the long tail

- **About 8 to 10 core tools are always loaded** for each kind of run (the table below).
- **Two more tools reach the rest:** `ether_tools_search` (find a tool by words; returns names, one-line descriptions and schemas) and `ether_tool_call` (call a found tool by name and version). This is the MCP gateway pattern: the tool list stays small, so it does not fill the context, and the registry can grow.
- A tool that a run may not use is not in its list and not in its search. A call to it is refused with the same error as an unknown tool.

### Scope

- **A run's scope is fixed at run start**, in the node's run record:
  - the **Assistant**: everything the person can read now: their personal space, and every project they can read, archived ones included. It is checked live on each call, so a person who leaves a project loses it in the middle of a run.
  - a **project agent run**: only the project of that run, also when the agent is assigned to several projects. Never anyone's personal space. Inside its project it can search and read the whole history: every thread, work item, plan, decision and PR of the project, by people and by other agents, archived ones included, as a project member can. This is V1: an agent that cannot look back repeats work and misses earlier decisions.
- **Today the node enforces this on each tool call, not the storage.** All projects share the team space file, so a project agent's isolation from other projects is a check in the node. A space file per project (After V1) adds isolation by storage later. The personal space is its own file already, and only nodes that the person opted in to can read it.
- **Flow between scopes goes one way, through a person.** When the Assistant hands work to a project agent or writes into a project, only the text that it writes in that hand-over goes into the project. The confirm card shows that text to the person first. A project agent can never read from a personal space.
- **Lists are filtered by scope.** Search results and tool lists hold only what is in scope, so an out-of-scope tool or item is not even listed.

### How a run gets permission to call tools

How it works today: the node makes a random 32-byte run token for each run (`new_token` in `node.rs`), keeps a route for it in a map in memory (`gateway::open` and `close`), and writes it into Pi's `models.json` as the path `/gw/<token>` of the base URL and as the API key. Model keys and Git credentials stay on the node; the gateway adds them on the way out. Recall checks the person again on each call.

- **The token is a handle, not a credential with claims.** The node keeps the run record: the identity it acts as, the project, the tool list, the policy. The token carries nothing. It ends when the run ends; a resumed run gets a new token.
- **The same token opens the MCP endpoint.** No second secret.
- **Gap 1, decided: `/gw` moves off the public origin.** Today `/gw` is on the main API router, on the same port that a public tunnel serves, so a leaked run token works from the internet while the run lives. The fix: the node serves `/gw`, the tool routes and the MCP endpoint only on a separate listener that the sandbox reaches (bound to the host side of the sandbox network), and the public origin refuses `/gw`.
- **Gap 2, later: egress.** A microsandbox run has `--net public,host` today, so an agent can send data out. An egress policy for each run (an allow-list) is an After-V1 item.
- **Confirm cards are held by the node.** A write that needs a confirm waits in the node as an Inbox card. The run sees "waiting for the person". Nothing in the run's reach can approve it: no tool, no route on the gateway listener.

### Confirmation and audit

- **The Assistant's config writes need a confirm card**: make or archive a project, add or change an agent, a schedule or a trigger, record a decision, and every hand-over into a project. The card shows the exact input, in words, before the write.
- **Small writes log into the thread** with no card: a comment, a new work item, a note in the person's own space. The thread shows a folded line ("Made work item #12"), with Undo where the route allows it.
- **Project agents have no confirm card.** The project scope bounds them, and the existing approval rules for outside effects stay (PRs are reviewed and merged by people in the Git host; Ether never merges).
- **Every tool call is logged**: who (the identity and the person it acts for), the tool, its version, a SHA-256 digest of the input, the result (ok, refused, error, waiting) and the time. The log is in the space of the run, so it moves with the space and is searchable by the owner.

### Idempotency

- **A write tool follows "A step that cannot run twice has a key"** (Durability and joining). The tool call ID from the harness and the run's step make the request ID. A tool call that runs again after a resume, a retry or a failover gets the first answer and makes nothing twice. A write tool whose route has no request ID is not allowed in the registry.

### The first tool list

| Area | Tools | Assistant | Project agent |
| --- | --- | --- | --- |
| History | `ether_recall_search`, `ether_thread_read` | Core; all spaces the person reads | Core; this project only |
| Projects | `ether_project_list`, `ether_project_read`; `ether_project_create`, `ether_project_archive` | Core read; writes with a confirm | Read this project only |
| Work items | `ether_work_list`, `ether_work_read`, `ether_work_create`, `ether_work_comment` | Core; small writes logged | Core; this project |
| Threads and runs | `ether_thread_list`, `ether_run_status`, `ether_handover` (start work in a project with a written brief) | Core; hand-over with a confirm | Read this project's threads; no hand-over |
| Ask | `ask_person` | Core | Core |
| Outputs | `ether_output` (the run's result: a summary and at most 3 next-step hints) | Core | Core |
| Schedules and triggers | `ether_schedule_*`, `ether_trigger_*` | Long tail; writes with a confirm | Long tail; read only |
| Deployment | `ether_deployment_read` (nodes, version, models in words; no secrets) | Long tail; read only | No |
| Notes and decisions | `ether_note_*`, `ether_decision_*` | Core read; decisions with a confirm | Core; this project |

Core means always loaded; the rest are found with `ether_tools_search`. The table is a start; each row gets its API route first.

### Versions, removal and tools from products

- **A version is part of the name a run sees only when two versions live at once.** A change that breaks the input or output schema is a new version; the old one stays for runs that started with it (a resumed run keeps its tool list) and goes after 30 days with no calls. Additive changes keep the version.
- **Removal** marks a tool `retired`: it leaves new tool lists at once, old runs get a clear error, and the log keeps its name.
- **Tools from products later.** A plugin (V2) or a product-owned agent registers its own rows at deploy: scoped to its own routes, capped in number, under the same check, log and search. A plugin tool can never wrap a route that the plugin does not own.

### Outside MCP servers later

A person's or a project's own connectors (an issue tracker, a docs tool, a design tool) plug into the same gateway: the gateway calls them, and their tools appear in `ether_tools_search` with a source tag, under the same scope, confirmation rules and log. Their secrets stay on the node, as model keys do; nothing of them goes into the sandbox. Each connector is set per person (for the Assistant) or per project (for its agents), never across.

## Gateway limits (2026-12-20)

Before this, the gateway sent a POST for any path after the run token to the provider, so a live run token could call any POST endpoint of the provider (file uploads, batches, fine-tunes) with the owner's key. It never returned a secret; it still does not.

- **A path allowlist per backend kind**: only the model endpoints that Pi calls. Anthropic and a Pi login for `anthropic`: `v1/messages` (with `?beta=true`, as the Anthropic SDK sends it). OpenAI, OpenAI-compatible, Echo and the other Pi logins: `chat/completions`. GitHub Copilot: `chat/completions`, `responses` and `v1/messages` (the shape follows the model). The gateway checks the raw path: any percent encoding, a backslash, an empty, `.` or `..` part, and any other query are refused. Everything else gets 403 with the reason, and nothing goes upstream. `ether/…` tool paths keep their own checks.
- **Limits per run** (`gateway_limits` in the node config): at most 2,000 calls (`max_calls`, over all resumes of the run; then 429) and 32 MiB per request (`max_request_bytes`; then 413, since the same body would fail again). Why 32 MiB and not 8: Pi sends the whole conversation at each call and keeps each image up to 4.5 MiB, so two images in a history pass 8 MiB; 32 MB is also the most that the Anthropic API takes.
- **An audit record per call** (kind `gwcall`, parent the run, in the run's space): the call's number in the run, the backend kind, the path, the request size, the status and the time to the answer's headers. Never a header or a body. `GET /s/{space}/runs/{id}/gateway` gives the count and the last 500; no web view yet.
- **A token bound to its sandbox, where the address tells.** Docker Engine on Linux: the node listens on the bridge, the runner reads the container's address after the start and before the first prompt, and the gateway then takes the token only from that address (the peer address of the connection). Host processes and other containers are refused. Docker Desktop (Windows, macOS) sends the calls of every container from one address of its own, and rootless Docker from its network helper, so the gateway cannot tell containers apart: the token stays unbound there. Microsandbox: not bound (its calls come over the host's loopback); after V1, vsock. If the address is not found, the run goes on unbound and the node logs it.
- **After V1** (see [roadmap.md](roadmap.md#after-v1)): a channel per sandbox (vsock for microsandbox, a Unix socket for Docker on Linux) with a sandbox network allowlist; the port stays as the fallback for Docker Desktop.

## UI v1 (locked 2026-12-19)

See [design/ui-v1-2026-12-19](../design/ui-v1-2026-12-19/README.md) and [design/first-run-failures-2026-12-19](../design/first-run-failures-2026-12-19/README.md).

- The first-run and failure screens (rows 9 and 10) are locked.
- The PR card with auto-fix is in V1. The install coach, changes ordered for reading, and the project overview with Ask the project come after V1.
- Quick chat is V2. Sidebar shortcuts are polish after V1.

## Open questions

Topology and reach (owner questions, 2026-12-20; for after V1):

- **Two machines, one person or a team.** A space moves between nodes through the bucket, so the bucket must be shared storage (Azure Blob, R2, S3) when more than one machine is a node. A local folder bucket works for one machine only.
- **Phone.** The phone is a browser client. Any node that is on can serve it and forwards to the leader, but a node can read a personal space only if that space allows the node. Reach from outside the home or office needs HTTPS to a node: an always-on node (mini PC or small VM) behind a tunnel (for example Cloudflare Tunnel), or a tunnel connector on each node computer (see "Reach, storage and events").
- **Many circles.** A deployment is the trust boundary; a person is a record in one deployment. Proposal: the web client keeps a sign-in for each deployment and merges Inbox and Threads into one feed. No data moves between deployments. Later, a person key could replace a code for each deployment.
- **Work and home personal spaces.** Proposal: the same merged view first. Later, a linked space: one deployment gets read access to a space of another (the bucket path and the space key, encrypted to its nodes). The per-space log and key allow this without a redesign; it is a policy question.

- Quick chat: read-only or small writes; one Assistant per space or per user.
- Sidebar shortcuts (polish after V1): last tab on project click, icons on hover, pinned views.
