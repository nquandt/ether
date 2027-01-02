# Decisions and open questions

This file lists the owner's decisions up to 2026-12-22. The architecture page gives the detail and the reasons. "Draft" means a proposal that the owner has not decided yet.

## Product

- **One product.** One platform, one backend (some internal services are OK) and one web client. Desktop and phone apps come later, so the client and the server stay separate.
- **Two rhythms.** Quick personal chats that go to history, and focused project work with platform tools (MCP) scoped to the project.
- **Not a "factory".** Ether is a project and product environment where people and team agents work together.
- **Design first.** Describe, diagram and decide everything before any build. No code until the owner says the design is done.
- **Logo colors per deployment, not per person.** They say which Ether this is, and the tab icon and the app icon must be right before a sign-in. An owner sets them.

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
- In a team, a personal chat (the Assistant, quick chat, a project that acts as its owner) never uses a shared model: shared models are the agents' spend (2026-12-21). Each person adds a model of their own: a Copilot plan, an Anthropic or OpenAI API key, or a Pi login. In a deployment of one person the shared models are that person's, so their chats may use them.

### Whose quota a model call uses (owner, 2026-12-21)

- **V1, a person:** their own login (GitHub Copilot first; other provider logins later). An own API key is the exception, for example for OpenRouter.
- **V1, an agent:** its own connection. The owner adds one model connection per agent, each with its own key, and selects it on the agent. There is no new code for this, and Ether does not stop two agents from the same connection.
- **V1, measurement:** Ether measures each agent's use itself (tokens, estimated cost, monthly budget). How a team gets and rotates its keys is the team's choice.
- **Later, only when a team needs it:** the identity of the sandbox selects the identity of the model call ([roadmap.md](roadmap.md#after-v1), "Inference identity"). A company probably puts Azure AI Gateway or Foundry there. We design that adapter with the first team that has one, not before.

### Azure OpenAI with the node's identity (2026-12-23)

The first team has Foundry with keys disabled, and an Azure AI Gateway. One backend kind, `azure_openai`, shared only and set by an owner ([deploy-azure.md](deploy-azure.md#azure-openai-with-the-managed-identity)).

- **Two explicit connections, not a URL with an audience.** The connection fixes the token audience and the permitted hosts, so a token for one service never goes to another host. The endpoint is checked at the save, at the start of a run and at each call. No redirects. No fallback from the gateway to a direct call, or to a key.
- **The identity is the node's**, with the token cache of the storage and the vault. Not a person's sign-in and not an Agent ID: a schedule must run with nobody signed in. A quota per agent stays a later step ("Inference identity").
- **The name at Azure and the model are two fields.** A deployment or an alias can have any name; `catalog` says which model of Pi's catalog it is. The settings come from Pi's `azure` list, which leaves out what Azure does not take (for example a change of the thinking level inside a conversation).
- **The body is checked too** (`allowed` in [azure.rs](../crates/ether-model-hosts/src/azure.rs)): all runs share one identity, so code in a sandbox could else ask for any deployment, read an answer that another run stored, or let Azure fetch a URL or call an MCP server for it. Only the connected models, `store: false`, `function` and `custom` tools, and content that is in the request. This is what Pi sends.
- **Ether asks the model before it saves.** A missing role, a wrong name and an alias with no Responses API are then an error in the form, not in the first run.

### A rate limit makes a run wait (2026-12-23)

The first team met the rate limit of its Foundry deployment, and the run failed. The node ended a run at the first failed model call, so Pi's own retries never came, and the one retry of the run met the same limit at once.

- **The gateway waits, for every backend kind.** On 429, on 503 and 529 (no capacity), and on a rate limit in the first events of a stream that started with 200. It uses the service's own time (`retry-after-ms`, `retry-after`, or the time in the message), else 2 s, doubled up to 60 s. The sandbox sees only the final answer.
- **One pause for all runs of a backend and model.** They share one quota. After the pause one call goes, and each good answer lets one more go at a time, so the runs do not hit the limit again together. The state is in memory on each node: two gateways find the limit each for itself, with a random part in the pause.
- **At most 30 minutes for one call** (`gateway_limits.max_wait_secs`; 0: do not wait), and 10 minutes for a service with no capacity, which may be down. A service that says to wait longer ends the call at once. The run then fails with the reason, with no retry at once; a person can retry it.
- **A used-up plan does not wait** (`insufficient_quota`, `usage_limit_reached`, billing), and neither does Ether's own `max_calls`.
- **The run says that it waits** ("Waiting for the model's rate limit"), and the `gwcall` record has `waited_ms`.
- **Other failures of a call are Pi's to retry** (500, 502, a broken stream: three times, from 2 s). The run fails only when Pi gives up. Pi's own 5-minute limit for silence is off, since the gateway holds the call; the gateway has the same limit for the service. So the server image and the sandbox image must be of the same release: an older sandbox image hangs up after 5 minutes and asks again.

## Channels and plugins

- Ether is the client. Teams, Slack, email and others are channels into the same agents and threads.
- Plugins let teams build features inside Ether (pages, menu entries, run templates, automations). Footing is an optional plugin, never built in. Each rule is an Agent Skill.

## Scope

- V1: "a team agent ships PRs" on one or more nodes. Work item → agent → PR → CI and review comments back to the same run → people review and merge in the Git host. Ether never merges.
- Multi-node support is in V1 from the start (2026-12-19). It was V3 after the review.
- The personal space, with the Assistant and personal model logins, is in V1 (2026-12-19). It was V2.
- V2: plugins v1.
- Quick chat is in V1 (2026-12-20). It was V2.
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

- Sandbox drivers sit behind one interface: an OCI image, mounts, ports, limits and stdio. (Changed 2026-12-20: see "Runner in the sandbox".)
- V1 default: **microsandbox** (`msb`, a microVM per run; Linux with KVM, macOS on Apple silicon, Windows with Windows Hypervisor Platform). Runs that need Docker get a Docker engine inside the VM, not the host socket. (Changed 2026-12-26: a services VM, see below.)
- V1 fallback: a Docker-compatible engine (Docker Desktop, Docker Engine, Podman, OrbStack, Colima, nerdctl with a Docker socket), where microsandbox does not run. (Changed 2026-12-26: no fallback, see below.)
- No driver: the node cannot run sandboxes. It serves and leads with 0 slots. Ether never falls back to host mode by itself; `--sandbox host` is for tests only.
- Later drivers: Docker Sandboxes (`sbx`), ACA sessions in the cloud, OS-native drivers. Other people can write drivers for the same interface.
- microsandbox: https://microsandbox.dev/, source at https://github.com/superradcompany/microsandbox. It is beta, and its Windows support is a preview.
- **The model gateway has a listener of its own** (2026-12-20). `/gw/<run token>/...` (and the recall tools under it) was on the listener of the web app and the API, which a tunnel serves, so a leaked run token worked from the internet while its run lived. Now the gateway listens only on `gateway_http` in the node config: by default `127.0.0.1:4748`, the address that microsandbox uses to reach the host. The main listener answers 404 for `/gw`, and the gateway listener serves nothing else. Run tokens, routes and the checks at each call do not change. See "The model gateway port" in [install.md](install.md).

### No Docker sandbox kind, and Docker for the work of an agent (owner, 2026-12-26)

The Docker sandbox kind is gone ([#269](https://github.com/nquandt/ether/issues/269)). The services VM ([#270](https://github.com/nquandt/ether/issues/270)) works on microsandbox, not yet on Azure ([architecture.md](architecture.md#3c-docker-for-an-agent)). This replaces "V1 fallback" and "Runs that need Docker" above.

- **Two sandbox kinds:** microsandbox on a computer, Azure Container Apps in the cloud. Virtualization is a basic requirement of a computer that runs agents. A computer without it still serves and leads, with 0 slots.
- **What went with the Docker kind:** its forwarder container and networks, the gateway on the Docker bridge, and the run token that worked only from its container's address. A run through the runner has its token bound to the runner connection, on both kinds.
- **An old setting `docker` means microsandbox.** So a node of an older version starts after its update: with microsandbox if it runs there, else with 0 slots and the reason. [install.md](install.md#from-the-docker-sandbox-of-an-older-version) says how to remove what the old sandboxes left. Ether does not remove it by itself.
- **Docker stays a build tool:** for the sandbox image from source, and for the images in CI.
- **Docker for an agent is a services VM.** At the first `docker` command, the thread gets a second VM with an engine, and each service is a container of its own there. The agent's sandbox has only the client. A broker checks each request, and the services do not use the CPU and memory of the agent.
- **One design for both kinds.** Azure sandboxes accept no incoming connections, so both VMs connect out to Ether, which joins them. A proof on microsandbox comes first.
- **Downloads in the services VM** go through the egress proxy, as in a sandbox: the presets `docker`, `ghcr`, `mcr`, `quay` and `alpine` name the public registries and mirrors. `apt` in the images of Debian and Ubuntu asks over `http://`; the node takes that for a package host only, and reads it over HTTPS.
- **HTTPS names for the services (owner, 2026-12-27).** In the sandbox, `https://<service>.<project>.ether.test` reaches a web service with no port number and a certificate that verifies. `localhost:<port>` works too, for a database for example. Each sandbox makes its own certificate authority, which can sign only these local names. The names are in the hosts file of the sandbox, at 127.0.0.2, so they do not take port 80 or 443 of `localhost`. They do not end in `.localhost`: curl and browsers then use 127.0.0.1 and never read the hosts file. Between containers it stays plain HTTP by service name. The names work only in the sandbox: a link for a person is another feature.
- **No mount of the project (owner, 2026-12-27).** The code goes into an image; a container is for the services around it. Only small mounts are possible, as copies, and data folders, as volumes. A shared folder between the two VMs can come later.
- **On by default,** with a switch and a size in the project.
- **Not one VM for each service:** the networks, names and volumes of Compose would have to be built again. **Not the engine in the agent's VM:** the services would take its memory, and the agent would control the engine.

## Install scopes (2026-12-20)

See [install.md](install.md).

- Ether installs in one of two scopes, on Windows, macOS and Linux: `ether install --scope user|system`.
- **User scope**: no admin rights. The node runs as the signed-in person and starts at their sign-in: a per-user scheduled task on Windows (hidden), a LaunchAgent on macOS, a systemd user unit on Linux (`loginctl enable-linger` keeps it running without a session; that needs admin once). Data in the person's data folder.
- **System scope**: admin rights once, at install. A system daemon that starts at boot with no one signed in and comes back after a crash or an automatic restart: a Windows service (automatic, delayed start; restart on failure), a LaunchDaemon on macOS, a systemd system unit with `Restart=always` and a dedicated `ether` user on Linux. Program and data in machine folders. Only the service account and the admins can read the data folder, because the keys live there.
- Why: a node on a shared or always-on computer must run with no one signed in, and must not depend on one person's profile. A person who only tries Ether, or has no admin rights, still gets a node that starts by itself.
- **The sandbox follows the scope.** In the system scope, microsandbox lives in the machine data folder (`msb` and its images and VMs), and the node runs every `msb` command with `MSB_HOME` set to it (`msb_home` in the config). So the service account owns the image store and the VMs. The installer downloads the pinned microsandbox release (0.8.7, SHA-256 pinned in the code from the release's checksums file) or copies a local one (`--msb <dir>`).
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
- **A follower forwards the whole request.** For the API paths that serve shared data, a follower sends the whole HTTP request (method, path, headers, body) to the leader in one mesh call and streams the answer back, instead of one round trip for each read and write. The caller's identity: the person's own session credential goes in the mesh message, and the leader checks it (see "Access in V1"); the leader never takes it from a header that a client can set. What is about the node itself (its version, updates, storage, the list of nodes), the event stream and the sign-in steps stay on the follower. Old and new nodes keep working together during a rolling upgrade: a node says what it can do in its hello (`http/1`, `req/1`), and a follower sends a leader of an older version the calls of each read and write, as before.

## Access in V1 (2026-12-20)

Decided by the owner:

> Access in V1. (1) Project access is checked: a person reads or changes a project, its threads, items, runs and schedules only as a project member (or the deployment owner); an agent run starts only for a project in the agent's `projects` list. (2) The personal space has an opt-in: a node leads or follows a person's personal space only after that person opted the node in (the owner's space list on the node certificate stays as an upper limit). (3) A forwarded write to a personal space carries the person's own signed session proof, and the leader checks it; the leader no longer trusts a person ID that a follower sends. (4) Encryption: in V1 the personal spaces are encrypted with a key only opted-in nodes hold (a separate slice); the team space relies on storage access control (Entra, scoped to the container) in V1 and gets encryption after V1.

This replaces "the caller's identity comes from the follower's own check of the session" in "Durability and joining": the follower now forwards the person's own session credential, and the leader checks it.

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

- **Pi: native tools in the runner's Pi adapter** (changed 2026-12-20, see "Runner in the sandbox"). The node sends the run's tool list in the runner's `stage` message, and the adapter registers each tool with its schema. A call goes up the runner connection as `tool_call`; the node runs it with the checks below and sends `tool_result` down. While the adapter runs `pi --mode rpc`, the tools are registered by one generic extension that the adapter writes into the sandbox and that talks to the adapter on its loopback port (not to the node's `/gw`); after the switch to the SDK they are native tools of the session. Either way the tools replace `recall.ts` and the hand-written tools, and `ask_person` becomes a tool call like the others (no harness dialog).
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
- **Gap 2: egress.** A microsandbox run on the stdio path has `--net public,host`, so an agent can send data out. Runs through the runner have deny by default and the egress layer ([Egress layer](#egress-layer-2026-12-21)); since 2026-12-23 every kind uses the runner ([the local kinds](#the-runner-on-every-local-sandbox-2026-12-23)), so this gap is closed.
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
| End of the message | `keep_changes`, `open_pr` ([built](#the-end-of-a-message-open-the-pr-or-keep-the-changes-2026-12-21)) | Core, with a repository | Core |
| Files | `ether_file_save` ([built](#files-that-an-agent-shows-2026-12-23)) | Core | Core |
| Outputs | `ether_output` (the run's result: a summary and at most 3 next-step hints) | Core | Core |
| Schedules and triggers | `ether_schedule_*`, `ether_trigger_*` | Long tail; writes with a confirm | Long tail; read only |
| Deployment | `ether_deployment_read` (nodes, version, models in words; no secrets) | Long tail; read only | No |
| Notes and decisions | `ether_note_*`, `ether_decision_*` | Core read; decisions with a confirm | Core; this project |

Core means always loaded; the rest are found with `ether_tools_search`. The table is a start; each row gets its API route first.

### Versions, removal and tools from products

- **A version is part of the name a run sees only when two versions live at once.** A change that breaks the input or output schema is a new version; the old one stays for runs that started with it (a resumed run keeps its tool list) and goes after 30 days with no calls. Additive changes keep the version.
- **Removal** marks a tool `retired`: it leaves new tool lists at once, old runs get a clear error, and the log keeps its name.
- **Tools from products later.** A plugin (V2) or a product-owned agent registers its own rows at deploy: scoped to its own routes, capped in number, under the same check, log and search. A plugin tool can never wrap a route that the plugin does not own.

### As built (2026-12-23)

The first tools are built (issue #154, [ether-tools](../crates/ether-tools/src/lib.rs)). Where the build differs from the text above, or adds to it:

- **A small write of the Assistant needs no card only in a project that nobody else can read.** Text goes from a personal space to other people only through a card that shows it, so a work item or a comment in a shared project gets a card. The rule reads the members and the owners of the deployment at each call.
- **The key of a write is the run, the tool and the SHA-256 of its input**, not the call ID of the harness: a resumed run gives the same call a new ID. So the same write twice in one run is done once.
- **A repeated write whose card was answered says what the person decided.** The run does not start again by itself after an approval. The thread gets a line, and the next message has it.
- **A card is an object of its own (`toolcard`) in the person's space, not an Inbox item.** The web app shows it in the Inbox. An older node in the same deployment does not know the kind and leaves it alone.
- **Approve runs the saved input with the rights that the person has at that moment**, not those of the run. If the agent of the project changed since the card, the approval is refused.
- **A tool result is 60 kB at most.**
- **The hand-over goes to the agent of the project**, or to another agent that an owner gave the project, when the person or the Assistant names it. The card shows the agent, and only that agent does the work.
- **A thread from a hand-over has no link to the chat it came from**: its readers cannot open that chat, and its title can say too much.
- **A run of a project that acts as its owner has the scope of a project agent**, not of the Assistant.
- **Quick chat has the read tools and `ether_action_propose`** (at most 3 buttons). A button is a card that nobody waits for: it is not in the Inbox, and it goes with the chat.
- **`ask_person`, `keep_changes` and `open_pr` are in the list of the registry but keep their own path** (a durable `tool_call`), because their behavior depends on it. Their calls are steps of the thread, not records of the tool log.
- **The log keeps no input.** For a write it also keeps the answer, to give it again. The log of a quick chat goes with the chat.
- **Not built yet:** `ether_output`, notes and decisions, the MCP endpoint, Undo, retired versions, and tools for agents (add, change).

### Outside MCP servers later

A person's or a project's own connectors (an issue tracker, a docs tool, a design tool) plug into the same gateway: the gateway calls them, and their tools appear in `ether_tools_search` with a source tag, under the same scope, confirmation rules and log. Their secrets stay on the node, as model keys do; nothing of them goes into the sandbox. Each connector is set per person (for the Assistant) or per project (for its agents), never across.

## Quick chat moves to V1 (2026-12-20)

Quick chat moves to V1 (2026-12-20): the boards have it and the owner asked for the full V1 UI; agent-proposed action buttons and the hand-over to a team agent came with the agent tools ([as built](#as-built-2026-12-23)).

- A quick chat is a thread of the person's own space with a `quick` flag, the page in words and an expiry 24 h after its last message. No second message store. "Keep as thread" clears the flag and the expiry.
- It reads only: the Assistant gets read-only rules and the page in its prompt.
- Ctrl+K stays on the command palette; Quick chat is Ctrl+J (Cmd+J on a Mac), and the palette has "Ask the Assistant: <text>".

## Supervisor and app (2026-12-20)

In V1, after the project access checks and the personal space encryption (space keys), Ether runs as **two processes**: a very small **supervisor** (`ether-supervisor`) that the service manager runs, and the **app** (`ether`, today's node) with fewer rights. Today one process is both.

Why:

1. **Updates that change service settings need no admin step.** Today the Windows service account can replace its program but cannot change its own recovery settings (PR #63 needs "run install again as an admin" for that). The supervisor owns the service, so it repairs the settings itself.
2. **No downtime on one node.** The new version starts next to the old one and takes over the listeners and the leases. The "no downtime on one node" item (PR #63 put it after V1) moves into this V1 item.
3. **Rollback by the supervisor**, not by the new program counting its own failed starts.
4. **Least privilege.** The app can no longer write its program folder or change any service.

Each existing install needs one admin step to move (see Migration). There is one install now, so moving early is cheapest.

### Roles

- **Supervisor**: the only program that the service manager starts. It verifies and installs versions, starts and stops the app, switches versions, rolls back, restarts a crashed app, repairs the service settings and rotates logs. It holds the listening sockets and gives them to the app (see "Connections during a switch").
- **App**: everything else, as today: HTTP API and web app, gateway, mesh, leases, store, runs and sandboxes, update checks, policy, the update lease, downloads.

### Rights per OS and scope

| Install | Supervisor runs as | Supervisor may | App runs as | App may |
| --- | --- | --- | --- | --- |
| Windows, system | LocalSystem; service `ether` (automatic, delayed start) | write the program folder; configure, start and stop `ether`, `ether-app-a` and `ether-app-b`, its own recovery settings included | `NT SERVICE\ether-app-a` or `NT SERVICE\ether-app-b`: virtual accounts of two demand-start services (two slots, so two versions can run at once). Only the supervisor starts them | read and run the program folder; Modify on the data folder (and `msb_home` in it); open the supervisor pipe. No right on any service |
| Linux, system | root, with a narrow capability set: `CapabilityBoundingSet=CAP_SETUID CAP_SETGID CAP_KILL` (plus `CAP_NET_BIND_SERVICE` only for a port under 1024), `ProtectSystem=strict` with `ReadWritePaths=` the program folder, its own state folder, its unit file and the data folder (the app inherits the mount view) | write `/opt/ether` (owned by root again), its unit file, `systemctl daemon-reload`; start the app as `ether` | user `ether` (groups `ether` and `kvm`), as today | the data folder (mode 0700, owned by `ether`); read and run `/opt/ether` |
| macOS, system | root; LaunchDaemon | write `/usr/local/lib/ether` and its plist; start the app as `_ether` | a new hidden user `_ether` (the dedicated account that "Install scopes" left for later) | the data folder (owned by `_ether`); read and run the program folder |
| User scope, all OSes | the person (scheduled task, LaunchAgent, systemd user unit) | the person's program and data folders | the person, as a child process of the supervisor | the same |

- The Windows supervisor is LocalSystem on purpose. Any account that may change the configuration of a service (`SERVICE_CHANGE_CONFIG`) may change that service's program path and account, so it is as strong as an admin anyway. A virtual account with those rights would only look smaller. What keeps the supervisor safe is that it is small and does no network.
- User scope gains no least privilege: the person owns both folders. It still gets the switch with no downtime and the supervisor rollback.
- To confirm on the first real install of each OS: microsandbox under the app account (`NT SERVICE\ether-app-a`, `_ether`). This is the same open check as for `NT SERVICE\ether` today.

### Program folder

```
<program>/                   written by admins and the supervisor only; the app reads and runs
  ether-supervisor[.exe]     the service's program; a fixed path
  ether[.exe]                a copy of the current version, for people who run the CLI
  current.json               {"version": "0.3.0", "previous": "0.2.1"}; written by the supervisor only
  versions/
    0.2.1/ether[.exe], web/dist/
    0.3.0/ether[.exe], web/dist/
  incoming/                  the supervisor's own: archives as received, before checks
```

- Versions sit side by side. The supervisor keeps the current one, the previous one (for a rollback) and at most one more.
- `current.json` is the current pointer. It is a file, not a link, so it works the same on Windows. The supervisor writes a temporary file and renames it.
- The app runs from `versions/<version>/`. The supervisor refreshes the CLI copy `<program>/ether[.exe]` after each switch (rename, then move in, as the swap does today). On Linux and macOS `/usr/local/bin/ether` links to that copy.
- The supervisor keeps its own state (extra release keys, failed versions, attempts, its log) in a folder that only admins can read: `%ProgramData%\ether-supervisor`, `/var/lib/ether-supervisor`, `/Library/Application Support/ether-supervisor`. In user scope it is a folder next to the data folder.

### The local channel

- **Windows**: a named pipe `\\.\pipe\ether-supervisor`. Its access list allows only SYSTEM, the Administrators and the two app accounts (user scope: the person). The supervisor creates it at its start with `FILE_FLAG_FIRST_PIPE_INSTANCE`, so no other process can take the name first. The supervisor checks the client's process ID (`GetNamedPipeClientProcessId`) against the slot service that it started. The app checks the server's process ID against the `ether` service.
- **Unix**: a socket `/run/ether/supervisor.sock` in a folder owned by root with group `ether` (`_ether` on macOS), mode 0750, socket mode 0660. The supervisor checks the peer's user (`SO_PEERCRED`, `getpeereid`) and its process ID. User scope: the socket is in the data folder, mode 0600.
- **Messages**: JSON lines, each with a protocol version (`"v": 1`). Both sides list their operations in `hello`. Changes are additive only: new operations and new optional fields. An unknown operation gets a clear "unknown" answer; nothing breaks. A removal needs a new protocol version, which both sides announce.
- **Operations (v1)**: `hello`, `status`, `offer` (a release: manifest, signature, archive bytes), `switch {version}` (with progress: started, warm, handover, serving, done, or rolled back with a reason), `ready {warm|serving}` (app to supervisor), `handover` and `resume` (supervisor to the old app), `listen {addresses}`, `repair`, `rollback`.
- The app never sends a path, a command line or a setting to apply. It names versions; the supervisor runs only programs it unpacked itself after the checks. `repair` takes no input: the settings are built into the supervisor binary.

### What the supervisor does

- **Verify and install.** The app downloads, as today, and sends the manifest, its signature and the archive over the channel (`offer`). The supervisor writes them to `incoming/`, then checks its own copy: the signature with the trusted keys, the target, the size and the SHA-256. Then it unpacks only `ether` and `web/` into `versions/<version>/` (with the same path rules as `stage.rs`). The trusted keys are the release keys pinned in the supervisor binary (the existing release key, `UPSTREAM_KEYS`) plus extra keys in the supervisor's own state, which an admin adds with `ether install --update-key <public key>`. Extra keys in the deployment settings do not reach the supervisor, because the app can write those. A deployment extra key that the supervisor lacks shows on the Updates page with the install command.
- **Start, check, switch, drain, roll back** (see "A switch" below).
- **Restart a crashed app**, with a back-off of 1 s, 5 s, then 30 s. If the current version crashes 3 times within 10 minutes of a switch, the supervisor starts the previous version and marks the new one failed. This replaces the start counter in `pending-update.json`.
- **Repair the service settings** at each of its own starts and on `repair`: the recovery actions and the start type on Windows, the unit file on Linux, the plist on macOS, the two slot services and their access lists. The doctor and the Updates page show what it changed.
- **Rotate logs**: its own log, and the app's (on Unix it writes the app's output from a pipe; on Windows the app writes `logs/app.log` in the data folder). At 10 MB each, it keeps 5 files.

### What it does not do

- **No network.** No downloads, no HTTP client, no TLS, no DNS. The app downloads; the supervisor only verifies before it installs. A bug in the download path then stays in the app, with the app's rights.
- No store, no SQLite, no mesh, no iroh, no leases, no policy. The app keeps the policy, the update window, the update lease and the wait for runs, and tells the supervisor when to switch.
- It does not read the data folder on Linux and macOS (it has no right to). It does not parse HTTP.
- It runs no program that it did not verify and unpack.
- The target size is a few thousand lines, with no async runtime. The signature check and the unpacking move from the app into a small shared crate (`ether-release`) that both programs use.

### A switch

1. The app has the update lease and a verified version in `versions/` (`offer`), and asks for `switch`.
2. The supervisor starts the new app in the other slot with the listeners. The new app loads its config, checks its data folder and store files without opening them for writing, and reports `warm`. It takes no lease, no mesh and no lock yet. If it does not report `warm` within 30 s, or it exits, the supervisor stops it. Nothing has changed for the old app.
3. **Handover.** The supervisor sends `handover` to the old app. The old app stops accepting, hands its runs over as in a clean stop (they resume on the new app at the exact step), finishes the requests in flight (at most `stop_drain_ms`), sends a `restart` event on `/events` and closes its streams, ships, releases its leases, closes the mesh, the local socket and `node.lock`, and answers `released`. It keeps running.
4. The new app accepts as soon as the old one stops. It takes `node.lock`, the mesh and the leases. Requests that need a leader wait during this time. **Writes pause only for the handover**: the target is under 1 s on one node with a folder store. Then it reports `serving`.
5. The supervisor writes `current.json`, tells the old app to exit, and refreshes the CLI copy. The new app releases the update lease, as today.
6. **Rollback during a switch.** If the new app does not report `serving` within 30 s, or exits, the supervisor stops it and sends `resume` to the old app. The old app takes the lock, the mesh and the leases back, and accepts again. Writes pause longer, but the node does not restart. The version is marked failed (the app reports it as `failed_version`, as today).

Runs hand over instead of waiting. The old app no longer waits up to 1 hour for its runs to end: a run hands over at the switch and resumes at its last committed step, as after a clean stop. A release that changes the store breaks rollback only if it breaks the rule that changes are additive. That rule holds already for rolling upgrades between nodes.

### Connections during a switch

There are two ways to keep connections open while the version changes. Both must cover both listeners: the main one (`http`) and the gateway (`gateway_http` from PR #64: 127.0.0.1).

| | (a) The supervisor holds the listening sockets and gives them to each app | (b) The supervisor accepts and copies bytes to the current app over loopback (an L4 proxy) |
| --- | --- | --- |
| How | It binds each listener once. On Unix the app inherits them at start (fds 3 and up, `LISTEN_FDS`, as with systemd sockets). A listener added later goes over the socket with `SCM_RIGHTS`. On Windows it uses `WSADuplicateSocket` for the slot's process ID, and the app makes the socket from that data | It binds each listener, accepts every connection and opens a second one to the app's private port, then copies both ways until one side closes |
| Code in the privileged process | Small: bind, duplicate, pass. No byte of a request passes through it | An accept loop and a copy loop for every connection, with timeouts and limits. Untrusted network input reaches the privileged process |
| During the switch | Both apps hold the same socket; only the one that calls accept gets connections. Connections queued in the backlog stay there and the new app accepts them. Nothing is dropped | New connections go to the new app once the supervisor flips. Open ones stay on the old app until they end |
| If the supervisor dies | The apps keep their copies of the sockets and keep serving | All traffic stops until it is back |
| If the app dies | Connections queue in the backlog until the supervisor starts it again | The proxy refuses, or holds connections it cannot place |
| WebSocket and SSE | They end with the old app. The old app sends `restart` first, so the browser reconnects at once and lands on the new app | The same: a proxy cannot move a stream to another process mid-way, because the HTTP state lives in the app. So the browser reconnects either way |
| Client address | The app sees the real peer address | The app sees 127.0.0.1, unless a PROXY header is added (more code in the privileged process) |
| Cost | No extra hop | One extra copy and one extra socket per connection |
| Risk | `WSADuplicateSocket` into a process of another account, and the Windows socket polling in `tokio`/`mio` with such a socket: checked first in build slice 3 | Every byte of every connection depends on the privileged process |

**Recommendation: (a).** The privileged process stays small and never handles a byte of traffic. A crash of the supervisor does not stop serving. The kernel's backlog bridges the switch with no dropped connection. (b) puts all traffic and all untrusted input through the most privileged process for no gain on streams, which must reconnect either way. Fallback: if passing a socket fails on a computer, the app binds the listeners itself, as today, and a switch has a short gap (stop, then start, with no service manager delay). The doctor says so.

Later (not V1): on Linux and macOS, systemd socket units and launchd `Sockets` could hold the listeners, so that a restart of the supervisor itself keeps the backlog too.

### The smaller alternative: a right on the Windows service

An admin could run once `sc sdset ether <list>` to give `NT SERVICE\ether` the right to change its own service configuration. The node could then fix its recovery settings with no admin step. This solves reason 1 on Windows, and nothing else:

- no downtime on one node: no (the node still stops, then starts);
- rollback by a separate process: no (the new program still counts its own failed starts);
- least privilege: worse. Windows has one right for changing a service's configuration (`SERVICE_CHANGE_CONFIG`); it covers the recovery settings and also the program path and the account. So the node would become as strong as an admin, and it already may rewrite its own program folder.
- It needs the same one admin step as the move to the supervisor.

So it is not enough, and not worth it as a step in between.

### Supervisor self-update

- It is rare: the supervisor changes only when its own code changes. The release archive carries both programs. The supervisor compares the SHA-256 of the new `ether-supervisor` with its own and acts only when they differ.
- It is signed and checked the same way. The supervisor puts the new binary next to itself (`ether-supervisor.new`), renames itself to `.old`, moves the new one in, writes `supervisor-pending.json`, and exits with the restart code. The service manager starts it again: on Windows through the recovery actions (restart at once), which the supervisor set itself; on Linux through `Restart=always`; on macOS through `KeepAlive`.
- The start counter stays for the supervisor only: after 2 starts that do not reach "ready", the next start puts `.old` back. Release CI starts the supervisor of each target once as a smoke test.
- On Windows the app slots are separate services, so they keep running: the new supervisor finds the running slot and reconnects, with no downtime. On Linux and macOS a supervisor update restarts the app too (a gap of a few seconds, as today). Adopting a running app there comes later, with the socket units.

### Migration

- **One admin step**: run `ether install --scope system` again from the first supervisor release. User scope: `ether install --scope user` again, with no admin. Data, config, the node key, the certificate and the store stay, so the node keeps its ID and needs no join.
- What it does on Windows: stop the `ether` service (a clean stop as today), move the program into `versions/<version>/`, set the `ether` service to the supervisor (LocalSystem, the recovery settings of PR #63), create `ether-app-a` and `ether-app-b`, take Modify on the program folder away from `NT SERVICE\ether` and give the app accounts read and run, and on the data folder replace `NT SERVICE\ether` with the two app accounts. Then start `ether`. On Linux: `/opt/ether` goes back to root, the unit runs the supervisor, the data stays with `ether`. On macOS: create `_ether`, give it the data folder, the plist runs the supervisor.
- **An old single-process node must not half-upgrade.** It shows "run install once" and stays on its version:
  - Manifests of supervisor releases add `"requires": ["supervisor/1"]` (an additive field), and their archives are listed under new target names (for example `x86_64-pc-windows-msvc+sup`). A node of any older version finds no archive for its target, downloads nothing, swaps nothing, and shows the error on the Updates page.
  - The last single-process release (the bridge release) reads `requires` and shows instead: "Ether <version> needs a one-time install step: run `ether install --scope system` again as an admin (data and config stay)." The doctor says the same.
  - If someone copies a supervisor-era `ether` over an old install by hand, it refuses to run without a supervisor under a service manager: it puts `ether.old` back, writes `update-failed.json` with the reason, and exits. The old start check then starts the old version.
- Nodes of one deployment move one at a time. Old and new nodes work together in the mesh as in any rolling upgrade.
- Back out: run `install` from the bridge release archive. The data stays.

### Build plan

1. **Supervisor skeleton and the move.** `ether-release` (verify and unpack) shared by both programs. `ether-supervisor`: the channel with its access checks, `hello` and `status`, start and watch one app, restart with back-off, `repair`, log rotation. The install plans per OS and scope for the new layout, the migration from one process, and the bridge release (`requires`, the new target names). Proved by: plan tests per OS, as in `install/` today; channel tests (a wrong peer user or process is refused; an unknown operation gets "unknown"); an integration test with a fake app that crashes and is restarted. Real service: migrate the one Windows install, then check that the node ID is the same, that `sc qc` shows the accounts, and that the app account cannot write the program folder or change a service. Also a Linux VM and a macOS computer, system scope each.
2. **Versions and a cold switch.** `offer`, the supervisor's checks, `versions/`, `current.json`, and a switch with stop then start, plus rollback on a crash after the switch. Proved by: `tests/updates.rs` against the fake release server, now with the supervisor; a tampered archive is refused by the supervisor even when the app says it is fine; a missing extra key shows on Updates; 3 crashes after a switch bring back the previous version. Real service: update the Windows install across two preview tags; check that the service settings are repaired with no admin.
3. **Switch with no downtime.** Socket passing (inheritance and `SCM_RIGHTS` on Unix, `WSADuplicateSocket` on Windows) for both listeners, `warm` and `serving`, the lease handover, `resume` on a rollback, and the run handover at the switch. Proved by: a test that sends reads, writes and an SSE stream in a loop during a switch: no connection error, every write answered once, the write pause measured, the stream reconnects after `restart`. A rollback at `serving` leaves the old app leading. A run with Pi and the Echo model resumes on the new app at its step. Real service on each OS: a request loop through the tunnel during an update shows no failed request, and a run on the gateway listener continues.
4. **Supervisor self-update.** `.new`, `.old`, the start counter, the restart through the service manager, adoption of the running slot on Windows, and the supervisor's state on the doctor and the Updates page. Proved by: a fake supervisor that fails its start is put back after 2 starts; the release smoke test. Real service on each OS: a supervisor change applies; on Windows the app serves through it.

## Failover under 20 s (2026-12-21)

Asked by the owner: after a hard kill of the leader, writes through the other node must work again in under 20 s, each time (they took 24–30 s). Measured first on two Linux nodes with an Azure Blob store; the timelines are in PR #68.

Where the time went (a `kill -9` of the leader, writes every 0.5 s through the follower, three runs): the follower read the lease every 5 s and took it 18 s after it first saw the last renewal, so 19–22 s after the kill; opening a space took 0.15–0.36 s (1.1 s for a space with 44 segments, fetched one after the other); and a write that was waiting at the old leader stayed there until its 10 s limit even after the lease moved, so writes worked again 28.5–29.9 s after the kill.

What changed:

- **A 10 s lease** (`space_lease_ms`, 15 s before). The leader renews at a third (3.3 s). A follower takes the lease when the record has not changed for the lease plus a fifth (12 s) on its own clock. The fifth is the margin: the follower counts from when it read the record, so it needs no clock in step with the leader's; it covers a renewal that is slow to land, and clocks that run at slightly different rates (up to 20 % over the lease). A leader whose renewals fail steps down when its own lease runs out, 2 s before a follower can take it.
- **A follower reads the lease each second**, and its last read comes at the moment that the lease can run out, not at the next 5 s turn. So a takeover comes 12–13 s after the last renewal, 9–13 s after the kill (the kill comes 0–3.3 s after a renewal).
- **The lease record says its length** (`ttl_ms`), and a follower waits for the longer of its own and the holder's. A record of an older node has none and counts as 15 s. So nodes with different settings, and a rolling upgrade, never take a lease early.
- **A request that waits at the old leader moves when the lease moves.** A follower that forwards a whole request watches the role of the space: when the lease changes hands, a GET goes to the new leader (or this node serves it), and another method ends at once with 503 and `Retry-After` (it may have run at the old leader; the web app sends it again with the same request ID, so it is applied once). Before, it waited for its 10 s limit.
- **The segments of a space come in parallel** (16 at a time) when a new leader opens it, and a space with 120 segments after its snapshot gets a new snapshot at its next ship (before, only every 10 minutes).
- **A ship whose answer was lost** (the segment or the manifest landed, but the answer did not come back) no longer blocks every later ship of that leader: a segment key names its commands, and a fenced write that finds its own epoch writes over it. Seen on the test nodes after takeovers as repeated "ship failed: conflict"; the cause there was not proven.

Measured after the change, the same way: writes worked again 10.8, 14.4, 10.9, 11.9, 11.6 and 11.8 s after the kill (six runs, each node killed three times; the slowest: that space's last renewal came just before the kill, and it had 84 segments to fetch), and 2.6 s after a clean stop. A request that was waiting at the killed leader ended with 503 at its 10 s limit, or, when the leader had started to answer, with a broken answer when the lease moved (one run before that fix: 31 s).

Not done, because the numbers do not need it: a warm standby (a follower that keeps each space open and applies the segments as they come; the open takes 0.2–0.4 s), and opening the busiest space first (all spaces open at the same moment, each in its own task).

The cost: the leader writes the lease record of each space every 3.3 s (was 5 s), and each follower reads it each second (was every 5 s). On Azure Blob these are cheap operations (writes and reads of a small blob), about 26,000 writes and 86,000 reads a day for each space and each follower. A shorter lease also gives a slow referee less room: a leader that cannot renew for 10 s steps down. Set `space_lease_ms` higher on a slow or far store; lower than 10 s gives a faster takeover and less room. Not changed: at most one writer per space (the manifest fence with the epoch), no answered write lost (ship before answer), and a node that comes back starts as a follower.

## Gateway limits (2026-12-20)

Before this, the gateway sent a POST for any path after the run token to the provider, so a live run token could call any POST endpoint of the provider (file uploads, batches, fine-tunes) with the owner's key. It never returned a secret; it still does not.

- **A path allowlist per backend kind**: only the model endpoints that Pi calls. Anthropic and a Pi login for `anthropic`: `v1/messages` (with `?beta=true`, as the Anthropic SDK sends it). OpenAI, OpenAI-compatible, Echo and the other Pi logins: `chat/completions`. GitHub Copilot: `chat/completions`, `responses` and `v1/messages` (the shape follows the model). Azure OpenAI: `responses`. The gateway checks the raw path: any percent encoding, a backslash, an empty, `.` or `..` part, and any other query are refused. Everything else gets 403 with the reason, and nothing goes upstream. `ether/…` tool paths keep their own checks.
- **Limits per run** (`gateway_limits` in the node config): at most 2,000 calls (`max_calls`, over all resumes of the run; then 429) and 32 MiB per request (`max_request_bytes`; then 413, since the same body would fail again). Why 32 MiB and not 8: Pi sends the whole conversation at each call and keeps each image up to 4.5 MiB, so two images in a history pass 8 MiB; 32 MB is also the most that the Anthropic API takes.
- **An audit record per call** (kind `gwcall`, parent the run, in the run's space): the call's number in the run, the backend kind, the path, the request size, the status and the time to the answer's headers, and since 2026-12-23 the model, the tokens and the cost. Never a header or a body. `GET /s/{space}/runs/{id}/gateway` gives the count and the last 500; the web view is [the audit](#the-audit-2026-12-23).
- **A token bound to its sandbox, where the address tells.** (Removed 2026-12-26 with [the Docker kind](#no-docker-sandbox-kind-and-docker-for-the-work-of-an-agent-owner-2026-12-26). Runs through the runner have their token bound to the runner connection.) Docker Engine on Linux: the node listens on the bridge, the runner reads the container's address after the start and before the first prompt, and the gateway then takes the token only from that address (the peer address of the connection). Host processes and other containers are refused. Docker Desktop (Windows, macOS) sends the calls of every container from one address of its own, and rootless Docker from its network helper, so the gateway cannot tell containers apart: the token stays unbound there. Microsandbox: not bound (its calls come over the host's loopback); after V1, vsock. If the address is not found, the run goes on unbound and the node logs it.
- **After V1** (see [roadmap.md](roadmap.md#after-v1)): a channel per sandbox (vsock for microsandbox) with a sandbox network allowlist.

## Logo: Round 2 Thread ball as the e of ether; name stays Ether (2026-12-21)

- **The name stays Ether.** The "aether" spelling was explored in rounds 5 to 9 and dropped. Owner: "i think the e from that ae we liked and go with ether."
- **The mark is Round 2's Thread ball, without its node:** one line that loops once, like a hand-written e, and runs out along the baseline. Owner, on the round-10b page: "I think number 4 is what we should go with."
- **The wordmark is "ether" in lowercase, with the mark as the first e only.** The other letters, the second e included, are plain and match the mark's weight. Owner: "only the first letter in ether i want to be the "logo e"".
- No node or dot anywhere. The mark holds at 16 px as drawn, so there is no 16 px master.
- The kit is in `design/logo-2026-12-20/final/`: the mark (light, dark, one color), the favicon, the app icon (rounded and maskable), and the wordmark.

## Runner in the sandbox (2026-12-20)

Decided by the owner's delegates on 2026-12-20. Design, the call sites and the first milestone: [design/remote-runner.md](design/remote-runner.md). Why now: a node in Azure Container Apps must run each run in a Container Apps sandbox, which has no child process of the node, no stdin pipe, no bind mount and no route to the node's loopback.

1. **An in-sandbox runner owns each run.** `ether-runner`, part of the sandbox image, starts the harness inside the sandbox, owns the workspace and the session there, and dials out to the node over one connection. The node never connects in to a sandbox. The runner clones the workspace through the node's Git proxy (point 5), pushes a checkpoint (session and diff) at each step for the store, and on ship commits and pushes the run branch through the proxy. A run resumes on any node from the store. The node opens the PR, as an idempotent effect.
2. **The Pi adapter starts with `pi --mode rpc -na` inside the sandbox**, at the version pinned in the sandbox image: the runner's own child, its stdio local to the sandbox, never across the boundary. Safety wins: `-na` (`--no-approve`) keeps the repository's own extensions, skills and settings out of the run, and no SDK equivalent is proved yet. **The adapter switches to Pi's SDK** (Pi embedded in the runner) only when a gate test proves that an SDK session loads nothing from the repository (an Ether-owned resource loader or an SDK option), and only with tool parity with the CLI (`codemode`, `tool_search`) or a stated change. Ether's tools (`ask_person`, recall, later the registry) are the adapter's tools that call the node over the runner's connection (see "Agent tools"). The session file stays Pi's own JSONL format on both paths, so resume works as today.
3. **The node-to-runner protocol is Ether's own and harness-neutral**: turns, steer, events, tool calls, checkpoints, cancel. Each harness has an adapter in the runner (Pi first). The node stores a harness's session as opaque bytes.
4. **One execution model for every sandbox kind.** The Container Apps backend comes first; then Docker (gone since 2026-12-26) and microsandbox move onto the runner, and the node-side clone, the bind mounts and the stdin/stdout pipe are removed. The current local path stays until the moved kinds pass the same tests. This replaces "mounts ... and stdio" in the driver interface of "Sandboxes" above: a driver only creates, lists and deletes sandboxes.
5. **Git through the node's Git proxy; no workspace work on the node** (owner, 2026-12-20). Git follows the gateway pattern: a smart-HTTP route `/git/<run token>/<host>/<owner>/<repo>.git` on the sandbox listener, where the node adds the Git credential on the way out. No credential and no real remote URL are in the sandbox. The proxy allows only the run's repository: fetch of any ref, push of only the run branch (no other branch, no tag, no delete). It streams packs with size limits and audits each call (`gitcall`). The node keeps the control plane only: leases, the store, the checkpoints, the PR and comment effects (outbox, idempotent by marker) and checks of the branch head through the host API. The proxy also refuses pushes to the default and protected branches, and project settings can only narrow its policy. Anything more on the node is an optimization that may be off: a per-repository mirror cache behind the proxy (fetch-through), and locally a read-only mirror as a clone reference.

Model calls still go only to the run-scoped gateway, with its allowlist, limits and audit. They travel over the runner connection, and the run token is bound to that connection; a direct call to `/gw` on the node's private address is the documented fallback. Git calls go the same way (`/git` directly as the fallback). Package feeds can follow the same pattern later (a route per feed, the credential on the node); not built now.

6. **Local kinds first; the ACA driver later, by the work team** (owner scope note, 2026-12-20; changed 2026-12-21: the ACA driver is built in Ether itself, before the hand-off). The focus is the owner's personal deployment and local nodes: the runner, the Git proxy and egress deny (one allowed endpoint, the node's sandbox listener, instead of today's open network) come first for Docker, microsandbox and Host. **One sandbox-group shape** (owner, 2026-12-20): the node's sandbox backend is a sandbox group modelled on the ACA sandbox group's data plane (create from a spec with the image digest, labels, size and an egress policy; destroy; list by label; inspect; stop and resume; exec; keepalive). The egress policy is one object for every kind: default deny, allow rules, and header transforms (the runner token, later feed credentials). Each machine runs a local group (microsandbox, Docker or host processes) whose small egress proxy applies the same policy, so the runner token stays outside the sandbox locally too; `keepalive` is a no-op there. `create` is idempotent per run and epoch, a group holds no run state, and one conformance suite runs against the local group and later the ACA group. **Dispatch is the only difference:** in the cloud every sandbox goes to the one sandbox group; locally the run lease decides which node takes a run (free slot, kind, image, labels; a short hold for a preferred machine or a warm mirror cache), that node makes the sandbox in its own machine's group, and the runner dials that node, so no sandbox traffic crosses the mesh. A run no node can place stays queued with its reason in the UI.
7. **V1 scope, force push, local parking** (delegated by the owner, decided 2026-12-20).
   - **V1 scope.** The local part is V1: the runner, the Git route, local egress deny, local sandbox groups and dispatch. The ACA group is after V1 and is the work team's.
   - **Force push.** A force push on the run branch is allowed, with the ref check only. It is Ether's own branch, and agents rebase. The Push step records the old and the new head and shows "rewrote history" in the run. A force push is never allowed on any other branch.
   - **Local parking.** A local sandbox stays up for an idle window after a turn: 10 min by default, a setting. An answer or a new turn within the window reuses it, and the window's end or a node restart parks it (checkpoint, then delete). The cloud parks after each turn, with the optional suspend fast path. A sandbox serves one run attempt (run and epoch) and is disposable; between turns a run is parked (checkpoint, stop, destroy). ACA dynamic sessions (session pools) are not used.
8. **Sandbox groups, first build** (2026-12-21, [v1-progress.md](v1-progress.md), row 3g). Point 6 and the design (section 5) left these open; the choices and why:
   - **A sixth label, `ether.space`.** The design names `ether.deployment`, `ether.run`, `ether.epoch`, `ether.node` and `ether.kind`. A run lives in a space (the team space or a personal one), and a group holds no run state, so the sweep cannot read the run without its space. With the label, the sweep reads the run in its own space; without it, it would search every space for each sandbox.
   - **Who sweeps which group.** The design puts the sweep on the deployment-space leader, under its lease. That fits a group that every node reaches (the cloud group: `shared` in its capabilities). A local group is its machine's only: the leader cannot list or delete the sandboxes on another machine. So each node sweeps its own machine's group every 5 minutes, and a shared group is swept by the leader only, with the lease checked again before each delete. At node start a node deletes every sandbox it made itself (its `ether.node` label), before it runs anything.
   - **What is never deleted.** A sandbox whose state is `Unknown`, and one whose run cannot be read now (a space that does not answer, or one this node may not read), stays until a later pass. Only a run that is gone, not running (queued, paused, done, failed or stopped), or at a newer epoch than the sandbox gets its sandbox deleted.
   - **One egress proxy in the node for every local kind.** The policy and the header transforms live in the node, never in the sandbox or a container next to it: microsandbox and host processes get a listener of their own on loopback; Docker sandboxes (gone since 2026-12-26) reach one shared listener through a forwarder container on the internal network, which names the sandbox's address after a secret first line. So the token never leaves the node's process.
   - **Dispatch details** (with the claim rule of the design). The hold counts from the time the run became free (its start, or the end of its lost lease), so every node counts from the same moment. A node whose capacity is not known (no slots probed yet) takes any run, as before. What a run needs and its preferred machine come from its project (`needs`, `prefer_node`, set by the owner or the person who made the project). The queued reason is a field of the run (`waiting`), written by the space leader only when it changes, so the run's own `activity` stays the runner's. A node with slots writes its record every 10 s, as its time changes: one small write per node every 10 s.
   - **Parking without the runner.** Until runs move onto the runner, the idle window covers a run that waits on a question: Pi stays up for `sandbox_idle_ms` (10 min), then the session is saved and the run frees its lease and slot (`parked`). No node takes a parked run until its answer or a Stop is in, and a Stop stops it at once. A node that takes a waiting run with no answer (after a crash or a handover) parks it at once instead of holding a slot while it waits. A turn end still ends the run, so the window after a turn comes with the runner.
   - **The host kind is not isolated.** It runs a plain child process; it gets the proxy's address, but nothing stops it from calling out directly. It stays for tests, as before.

In the cloud, the node's key comes from a secret store (Key Vault, read with the node's managed identity) at start. SQLite stays on the container's local disk with the store in the bucket as today, never on a network share. The cloud sandbox's egress denies everything but the node's sandbox listener; the Git host is reached only by the node. A partial clone (`--filter=blob:none`) is measured after the first milestone.

## License: FSL-1.1-ALv2 (2026-12-21)

Owner: "we could change to apache with a custom license note or message", then "FSL makes sense i think."

- **License:** Functional Source License 1.1 with the Apache 2.0 future license (FSL-1.1-ALv2), from 2026-12-21. It replaces the PolyForm Noncommercial License 1.0.0.
- **Why:** companies, including a work team, may run Ether for internal use. Nobody may sell a competing product or service. Each version becomes Apache 2.0 two years after its release.
- **Earlier versions** (released before this change) stay under PolyForm Noncommercial 1.0.0.
- **Name and logo:** not licensed for forks (the FSL trademark clause, plus a line in NOTICE).
- **Contributions:** the contributor grant in CONTRIBUTING.md stays, so the owner can still offer commercial terms.
- **No custom restrictions** go on top of the license text, so license scanners and legal teams can read it as the standard FSL.

## Enterprise sign-in with Microsoft Entra ID (2026-12-21)

Decided by the owner, for a deployment run by a company (the Azure template).

- **An enterprise deployment signs people in with Microsoft Entra ID and has no claim code.** The deployment sets the provider (the tenant, the app registration, the credential) in its config; Settings shows it and cannot change it.
- **Owners are the members of an Entra admin group**, set at deploy time. **Members are the members of an Entra users group**: they join at their first sign-in, with no invite. Anyone in neither group is refused.
- **The groups are checked again at each sign-in and at each session renewal**, so a removal from a group takes effect (a renewal is at most a day apart).
- **Claim codes stay for personal installs only.** With Entra set, `ether node claim`, the claim page and invites refuse with the reason.
- **No secret by default.** The node proves itself as the app registration with the deployment's identity (on Azure the deployment's managed identity, a federated credential on the app registration); a client secret in Key Vault is the fallback.
- **The template makes no Entra objects.** A script with names as arguments makes the app registration, its redirect URI, the groups claim and the federated credential, and prints the IDs for the template.
- **Groups that do not fit in the token**: replaced on 2026-12-22, see the next section.

## Entra groups with no Microsoft Graph permission (2026-12-22)

Decided by the owner after the first hand-off. `GroupMember.Read.All` and `User.ReadBasic.All` open every group and user of a tenant, and a company does not approve that for one tool.

- **The sign-in needs no Graph permission and no consent of anyone.** The groups come from the ID token, which lists only the two groups assigned to the app (`ApplicationGroup`). The app has its own permission (`api://<client ID>/sign-in`), pre-authorized for itself, and the sign-in and the renewal ask for it. Tried with the real Entra on 2026-12-22, with an app that had no consent record: `openid profile email offline_access` alone, and also `<client ID>/.default`, gave `consent_required`; with the own permission the person got in, and the renewed token had the groups of that moment. 0.1.11 asked for the basic scopes only, so a tenant with no user consent refused everybody.
- **Ether reads the groups again with the person's kept refresh token**: at the daily session renewal and before each start of a schedule or a trigger of a personal project. The refresh gives a new ID token. People do not sign in for it.
- **A removal may take up to a day of use.** An owner can remove a person at once in Settings. Faster removal by itself is open: [#216](https://github.com/nquandt/ether/issues/216).
- **A project with an agent starts its schedules and triggers as the agent** (owner decision 2026-12-22). They do not depend on the person who added them: no check of that person, no sign-in, and they go on when the person leaves. The thread belongs to the project and names no person; its Inbox items go to every member, and the agent goes on with the fixes of its pull request. The price: a removed person's schedule goes on until a member or an owner deletes it. A personal project acts as its person, so its schedules still need that person's access.
- **An outage signs nobody out at once.** The last good answer counts for three days. After that, a session ends, and a schedule of a personal project shows a failed thread that says who must sign in.
- **No app roles.** Assigned groups in the token give the same result, and the groups stay the one place that says who is in.
- **Graph stays as an option**, off by default, for nested groups.
- **Agent ID stays a requirement** for the agents on Azure DevOps. Its permission is limited to the agent users of one blueprint, so a company can approve it.

## Agent ID for Azure DevOps (2026-12-21)

Decided by the owner. It replaces the node's managed identity as the Azure DevOps identity (PR #97).

- **Who acts is decided by the run.** A project run acts as its team agent's Microsoft Entra Agent ID agent user (preview): one blueprint per deployment, one agent identity per team agent, one agent user tied to each identity. The Azure DevOps seat, the PR author and the audit belong to the agent user. A personal run acts as the person, with a delegated Azure DevOps token from their own Microsoft account.
- **The credential root is the deployment, not a node.** The deployment's workload identity (on Azure the shared user-assigned managed identity that every node has; later Ether's own OIDC issuer) is the federated credential of the blueprint and of the sign-in app. It sits behind a "deployment assertion" seam. Any node that serves the run can mint the token. It is never an Azure DevOps identity.
- **The sandbox is the point of identity.** When a run creates its sandbox, the acting identity is bound to that sandbox in the deployment's records (and on a remote sandbox's labels), never in the sandbox env. `token_for_sandbox(sandbox)` finds the identity and its token, kept until 5 minutes before expiry.
- **Tokens never enter the sandbox.** The sandbox has only the run token. The Entra token is added on the Git route (and later on an egress layer), because an Azure DevOps token cannot be narrowed to one repository or branch and the route enforces that.
- **No fallback.** A missing Agent ID, consent or refresh token stops the run with a clear message: the owner is told to set up the agent; a person is told to connect their Microsoft account.
- **The person's refresh token** is sealed with the deployment's token key (Key Vault), bound to the person, and kept in the deployment space (every node holds it). Without the key no refresh tokens are kept, and personal runs on Azure DevOps ask the person to connect.
- **The egress layer uses the same lookup** ([Egress layer](#egress-layer-2026-12-21)): it strips `Authorization` on the ruled hosts (GitHub, dev.azure.com and the like) and adds the sandbox identity's fresh token through `token_for_sandbox`, with TLS ended only for those hosts.
- **Unchanged:** GitHub (tokens and the GitHub App), and tokens (PATs) for personal installs.

## Outbox, markers and version checks (2026-12-21)

Decided by the owner after the durability work (PR #54), on what keeps Ether right when a node crashes, a lease changes hands or two people edit the same thing.

- **The store needs no merge logic.** Each space has one leader, fenced by its epoch: a write is applied by one node in one order, so there is never a second copy to merge.
- **Outside effects go through one transactional outbox per space.** The command that changes the space also adds the effect (a row of the `outbox` table in the space file, so it is in the log, the snapshots and a restore). Only the leader of the space carries the effects out, in order per target, with backoff; a new leader goes on with the queue after a takeover. Each effect has a stable key: before it creates something, it looks for what an earlier try made (a PR by its head branch and marker, a comment by its marker) and records the result in the same row. An effect that keeps failing shows in the Inbox as a problem with Retry.
- **Comments carry a hidden marker.** Every PR or work-item comment that Ether posts carries `<!-- ether:<key> -->` (on Azure DevOps PR threads also a thread property), so a retry finds the earlier comment instead of posting a second one.
- **Long edit forms have a version check** (optimistic concurrency). A save sends the version that the form was opened at; if the object changed since, the answer is 409 `changed` with the current object, and the person chooses to review the changes or save theirs anyway. A second save never silently overwrites the first. A client that sends no version still works (last write wins), because deploys are independent.
- **Reconciliation with GitHub and Azure DevOps is a regular read of the truth**, not a one-time check: the PR loop reads each PR again on a schedule and after events (merged, closed, reopened, a force-pushed head, a deleted branch) and brings the space in line.

## The start of a cloud sandbox: the gateway stays private (owner, 2026-12-21)

The first message of a thread waits about 13 s for the private network, and that is accepted. The gateway gets no public address for it.

Measured on one group, in one region:

| Setting of a new sandbox | Create | A public site answers after | The gateway answers after |
| --- | --- | --- | --- |
| VNet connection, deny with full inspection (as runs use it) | 3.1 s | 0.1 s | 11.1 s |
| VNet connection, no egress rules | 2.9 s | 2.3 s | 13.3 s |
| No VNet connection | 0.8 s | 0.1 s | not reachable |

- The wait belongs to the VNet connection, not to the egress rules or the gateway (about 40 ms once the path is open). Why the platform needs it is not known.
- A stop takes 5 to 6 s and a resume 2 to 3 s; files, memory and processes stay, but the private path needs 11 to 14 s again. So suspend keeps state and saves no start time.
- A public gateway would save the wait, but its ingress could not be limited to our sandboxes: their outbound addresses are shared with other tenants.
- A relay (iroh) in the VNet waits for the same path; a sandbox takes no inbound connection, so a direct path is not possible. A public relay would need Git, model and package traffic to move to it too.

What shortens the wait instead: keep the sandbox running for a short time between messages. Decided by the owner and built (2026-12-21): 15 minutes warm after each turn, then 48 hours suspended, then deleted; each window is a setting, and 0 turns it off. A suspended sandbox takes no run slot and has a cap of its own, and the checkpoint stays the state ([design/remote-runner.md, section 15](design/remote-runner.md#15-keep-the-sandbox-between-turns)). This replaces "the cloud parks after each turn" and "a sandbox serves one run attempt" in [Runner in the sandbox](#runner-in-the-sandbox-2026-12-20). The sandbox also starts when a person begins to type ([below](#a-sandbox-that-starts-when-a-person-types-2026-12-26)). Later: ready-made empty sandboxes, which cost money while they wait. There is one base image for every project: tools come from mise or other install commands, run by the bootstrap or by the agent, so no saved image per project for now.

### A sandbox that starts when a person types (2026-12-26)

Issue #122. Design: [design/remote-runner.md](design/remote-runner.md#before-the-message-a-sandbox-for-a-person-who-types).

- **It is a kept sandbox with no thread,** not a new kind of thing: the claim, the checks and the cleanup were there. Nothing depends on it.
- **No rights before the message.** The run brings the token, the egress key's binding and the stage. We do not clone the repository early: that needs a Git right, and only a run has one.
- **On by default, also for paid cloud sandboxes.** One sandbox for each person, for two minutes at most, costs less than one cent (about $0.22 an hour), far below the 15 warm minutes after each turn. The cloud is also where a start takes longest. `ETHER_SANDBOX_TYPING_MS=0` turns it off.
- **It takes a free slot, or that of the person's own idle sandbox** (changed on 2026-12-26, issue #273). The first rule was: only a free slot. With 2 slots and 15 warm minutes, a person who had used two threads never had the early start. Now their own sandbox that is idle longest is suspended for it: that thread keeps everything and wakes in a moment. It never takes the slot of another person or of a run, and it deletes nothing for a message that perhaps never comes.

## Egress layer (2026-12-21)

Decided by the owner on 2026-12-21. Credentials never enter a sandbox, and the sandbox is the point of identity: a credential is chosen for the sandbox's run (its acting identity and repository), never per node. Built in the egress layer PR; how it works: [architecture.md, 3b](architecture.md#3b-the-egress-layer).

1. **All sandbox egress goes through a proxy.** Local groups: the node's egress proxy ([sandbox/egress.rs](../crates/ether-sandbox/src/sandbox/egress.rs)). microsandbox: deny by default with one allow rule to the proxy port and `HTTPS_PROXY` in the sandbox, not `msb --proxy`: deny-all fails closed (a tool that ignores the proxy variables gets nothing), and `--proxy` is local-only, brings its own CA (`/.msb/tls/ca.pem`) and has `$MSB_` placeholder secrets that need a restart to change. ACA: the platform's egress proxy (the group's egress policy).
2. **Ruled hosts go to the egress gateway; the rest is not decrypted.** Ruled: `github.com` (Git), `api.github.com`, `dev.azure.com` and `*.visualstudio.com` (Git and REST), and configured feeds. Local: the proxy ends TLS only for ruled hosts, with the deployment's CA, and checks that the SNI is the CONNECT host and each request's Host is the SNI. ACA: a `Rewrite` rule per ruled host to the node's listener in the VNet. Any other host: a `CONNECT` tunnel by the allow list, never decrypted, one audit record per connection.
3. **The egress gateway** finds the sandbox's run and acting identity from its key, strips the sandbox's `Authorization` (and any placeholder), applies the run's repository, branch and push rules with the Git route's code, adds the credential and audits. GitHub: an App installation token narrowed to the repository. Credentials come through a `CredentialSource` trait, built on `token_for_sandbox(sandbox)` (Agent ID, PR #100), so the identity is the sandbox's own.
4. **Filter hooks** on the gateway's streams: a trait with a no-op default that sees heads and body chunks as they stream. Redaction, HMAC tokenization and team hooks are V2 and V3.
5. **A CA per deployment.** ECDSA P-256, made once, kept as a deployment secret (Key Vault behind the same secret-store interface when the node has one); a leaf per host, cached. The sandbox gets only the certificate, with the environment variables that common tools read (`SSL_CERT_FILE`, `NODE_EXTRA_CA_CERTS`, `NODE_USE_SYSTEM_CA=1`, `REQUESTS_CA_BUNDLE`, `GIT_SSL_CAINFO`, `CURL_CA_BUNDLE`, `PIP_CERT`, `NPM_CONFIG_CAFILE`, `CARGO_HTTP_CAINFO`), and a bypass list takes hosts out of the rule. ACA uses the platform's CA, no Ether CA.
6. **Inference is unchanged**: model calls go to the run's gateway over the runner connection.

Choices made in the build:

- **The ACA rewrite goes to a configured gateway host name** (`aca.egress_gateway`, `ETHER_ACA_EGRESS_GATEWAY`: `https://<fqdn>`, `http://<fqdn>` or a bare FQDN), never an IP address and port, and nothing assumes one app (owner decision 2026-12-21: in Azure the node splits into a web app and a gateway app from the same image; the gateway app owns runs, `/runner`, `/gw` and `/git`, with an internal FQDN that a private DNS zone resolves in the sandbox subnet). A Rewrite action names a host and a scheme, not a port, so the gateway answers on 443 or 80 of that name. The rewrite is off until the setting is given. Today's single-app route is a TCP transport rule to port 4748, and a policy with transport rules drops the HTTP rules under Deny (seen live, [research/aca-sandboxes.md](research/aca-sandboxes.md#egress)); the split, where the runner also reaches the gateway app by name on 443/80, removes that rule ([deploy-azure.md](deploy-azure.md#the-egress-layer-on-aca)).
- **REST through the layer is read-only for now**: `GET` and `HEAD` on the run's repository, and on public ones (below). Ether's own writes (the PR, comments) stay on the node's outbox.
- **Public feeds** are forwarded with no credential.
- **Private feeds: Azure Artifacts first, as the run's own identity** (2026-12-21, issue #124; [ado.rs](../crates/ether-feeds/src/ado.rs)). The token is the one that the run has for Azure DevOps, so the feed's permissions in Azure decide, and no shared feed credential exists. It is not tied to the run's Git host: a GitHub repository with an Azure Artifacts feed is a normal case. The setting names feeds, because the token opens more than a feed; it is empty by default.
  - *IDs are looked up, not learned from traffic.* NuGet calls a feed by GUIDs after its service index. The gateway reads the index of each allowed feed itself and compares. To learn them from the indexes that pass would fail on another gateway node and for a client with a cached index.
  - *The gateway follows the redirect to the storage.* A package file is a signed URL on a host such as `<name>.vsblob.vsassets.io`, and the name can be any of many. To rule `*.vsblob.vsassets.io` or `*.blob.core.windows.net` for the sandbox would open storage that every customer of Azure shares, so a `GET` could carry data out to anyone. The storage also refuses a call that has an `Authorization`.
  - *No challenge.* A 401 of Azure becomes a 403 with the role that is missing: no client in a sandbox can answer a challenge.
- **Other private feeds: a stored credential, for chosen projects** (2026-12-24, issue #197; [private.rs](../crates/ether-feeds/src/private.rs)). The first plan was the identity of the run, as for Azure Artifacts. It does not work for GitHub Packages: GitHub documents only a classic personal access token for its npm and NuGet registries, not the token of a GitHub App. Other registries know nothing of the identities of Ether. So one stored credential reads for every run that may use the feed.
  - *The projects are the control.* The feed cannot see who reads, so an owner chooses the projects. "Every run" also opens the feed to personal chats. Everyone who can start a run in a chosen project can read what the credential can read: use one that only reads packages.
  - *A setting in the web app, not in the template.* A token ends and changes, and a new project needs a feed on some day. A redeploy for each is too slow, and the credential belongs with the other secrets of Ether.
  - *The host and the kind of sign-in do not change.* A changed host would send the stored credential to another server. An owner removes the feed and adds a new one.
  - *Redirects.* GitHub and others keep the files on a storage host with a signed address. The gateway goes there itself, for the same reason as for Azure Artifacts, and never with the credential. It refuses an IP address, a port, plain HTTP, and a name that resolves to an address in a private network; a storage host in the company's own network must be a feed of its own.
  - *A feed host may be in a private network.* An owner names it, so it is a decision and not a request of the sandbox.
- **Feeds are read only** (2026-12-21): `GET` and `HEAD`; any other method is a 405. No package manager needs more to install, and a write is a publish. The gateway follows no redirect for a feed: it would reach a host that nobody allowed.
- **Presets name the hosts, and the template turns them on, not the image** (2026-12-21). Default deny stays the rule of the product: with no `ETHER_EGRESS_FEEDS` no package host is open, so an image upgrade never opens a package host. The Azure template sets all presets in a parameter that its owner sees and can cut, because with none a company's first run cannot build anything. The cost is stated where the choice is made ([deploy-azure.md](deploy-azure.md#package-feeds)): a `GET` to a public host can carry data out in its URL.
- **A run may read every public GitHub repository, on by default** (owner decision, 2026-12-21, issue #163). With only its own repository open, a run could not build a project with a Cargo dependency from Git or a tool from a GitHub release. This one rule is on also after an image upgrade, unlike the presets; `ETHER_EGRESS_GITHUB` turns it off or limits it to owners and repositories. The rules ([github_public.rs](../crates/ether-egress/src/github_public.rs)):
  - *GitHub decides what is public; Ether controls the credential.* Asking the API first whether a repository is public costs a call of the limit and can be wrong a moment later. Instead, a public read never carries a credential that opens a private repository other than the run's own. Git, release files, raw files and archives have none.
  - *REST: a token only from a GitHub App.* Without a credential GitHub allows 60 calls an hour for each address, and mise uses the API for releases. An installation token made for the run's own repository with only `metadata: read` gives the app's limit (5,000 or more) and opens no other private repository. If GitHub refuses it or its limit is used up, the call goes out once more with none. A personal token, an OAuth login and the token of the run's repository are never used: they could open more. We did not choose a cache of API answers: it would be more code, and the App solves it for teams.
  - *One answer.* 401 and 404 of GitHub (for Git also 403) become one 404 of the gateway, so nothing tells a private repository from a missing one.
  - *Redirects.* The node follows only GitHub's own: to its two storage hosts for release files, with no credential, and inside `api.github.com` for a renamed repository. The storage hosts are not ruled hosts, because a signed URL there can be a private file. A redirect to a host that the sandbox may call goes back to the sandbox, and that call is checked. Any other target is a 502.
  - *The run's own repository is a list of one* (`own_repo` in [gateway.rs](../crates/ether-egress/src/gateway.rs)). A call on it keeps its present rules; every other call on GitHub is a public read. A run with several repositories (issue #164) gives a longer list.
- **One base image for all projects** (owner decision, 2026-12-21). No image per project, and no saved image after a project's setup, for now. Tools come from mise or other install commands, run by the runner's setup step or by the agent itself.
- **A project declares its toolchain in its own files; the runner installs it with mise at the start of each sandbox** (2026-12-21). No toolchain is in the image, which would be large and always the wrong version. A failed install does not end the run: many tasks need no build. The step trusts the repository's `mise.toml`, which can run commands; the agent runs the repository's code in the same sandbox anyway.
- **The clone URL in the sandbox is the real one** (`route.public`) when the run has the layer; without it, the runner keeps `/git/<run token>/...` over its connection.

Research (read 2026-12-21): Vercel Sandbox, E2B, Anthropic's sandbox-runtime (`srt`) and Cloudflare's sandbox all end TLS only for the hosts they rule, with a CA per sandbox or deployment, and pass the rest; the ACA egress policy ([sandboxes.azure.com/docs: Egress](https://sandboxes.azure.com/docs/sandboxes/sandbox/egress)) has `Transform` and `Rewrite` actions, a webhook action (`hookRef`), and in full inspection a platform CA at `/etc/ssl/certs/adc-egress-proxy-ca.crt`; open issues in [microsoft/azure-container-apps](https://github.com/microsoft/azure-container-apps/issues): a stale CA in long-lived sandboxes (#1749), `egressPolicyId` not applied (#1865), a private upstream CA not trusted on static rules (#1894, set a certificates `TrustBundle` at create). Node reads extra CAs only with `NODE_EXTRA_CA_CERTS` or `NODE_USE_SYSTEM_CA=1`; Python `requests` with `REQUESTS_CA_BUNDLE`; tools on rustls with webpki-roots ignore a custom CA.

## Remove a person (2026-12-23)

Issue [#153](https://github.com/nquandt/ether/issues/153). An owner removes a person in one step in Settings, People and sign-in.

- **Ends:** all sessions and sign-ins that wait (at once, also an open event stream; an open page then shows the sign-in); the runs that act as the person or that they started; their place in projects; their own models, Git accounts and Microsoft account, with the secrets. Ether cannot cancel a key at its provider, and the dialog says so.
- **Schedules and triggers follow who they act as.** Those of a project that acts as the person stop. Those of a project with an agent go on, also when the person made them.
- **Stays:** threads, work items and who did what, with the name. The personal space also stays, and nobody else can open it. Ether does not delete it: a deletion that nobody can undo needs its own decision.
- **A project keeps at least one member.** Where the person is the only one, the owner who removes them takes the place.
- **The last owner cannot be removed, and nobody removes themselves.**
- **With Entra sign-in,** the removal also blocks the next sign-in, whatever the groups say, until an owner lets the person back in. The person must also leave the group: other apps use it too.
- **It comes to its end.** The first write marks the person as removed, and from there each request of theirs gets 401. The rest is steps that can run again; the leader of the deployment space goes on with them every 10 seconds until nothing is left (`Person.cleared`). A person whom an older version removed is not changed by this: an owner chooses "Finish".
- **Let back in** gives the sign-in back, and no membership or account.

## The audit (2026-12-23)

Issue [#153](https://github.com/nquandt/ether/issues/153). One list of the records that a node already keeps: model calls (`gwcall`), Git calls (`gitcall`), network connections (`egresscall`) and calls to the Ether tools (`toolcall`).

- **Who reads it.** An owner reads the records of all projects. The person who made a project reads those of that project, on the project's Settings tab. Other members read none.
- **Personal chats are not in it,** also not for an owner. The page says so.
- **What an entry has:** time, person, agent, project, thread, target, result, size, tokens and cost. No prompt, answer, header or secret, no title of a thread, and no query of a URL.
- **Ether keeps all records, unless the deployment sets a limit.** A record that is deleted does not come back, so an update never starts to delete by itself. With `audit_days` in the node config (`ETHER_AUDIT_DAYS` in a container, `auditDays` in the Azure template) the leader of each space deletes older ones once an hour; give all nodes the same value. The records grow with each call, so a busy team sets one, for example 365. The records of a run that still works stay.
- **A new record kind** (tool calls) is one row in [audit.rs](../crates/ether-data/src/audit.rs) of `ether-data`.

## The gateway counts tokens (2026-12-23)

Issue [#191](https://github.com/nquandt/ether/issues/191). Before this, the budget used the numbers that the runner in the sandbox sent.

- **The gateway reads the usage in the provider's answer,** streamed or not: Anthropic messages, OpenAI chat completions and responses, also through Copilot and Azure. It asks OpenAI and Copilot for the usage of a streamed chat (`stream_options.include_usage`).
- **The cost is at list prices** from Pi's model list. For a model that is not in the list, Ether estimates the price from its name.
- **The runner's report is only a fallback,** for a provider that tells no usage.
- **Each call counts one time.** The usage is in the call's record, and the run keeps how much of it is booked. A node that takes over the run reads the records and books the difference. If a node of an earlier version booked in between, the open difference is dropped: a small part can be missing, and nothing counts twice.
- **A call that is cut** counts with the usage that came before the cut.

## Trusted authors (2026-12-21)

On a public repository a stranger can write issues, PRs, comments and reviews. An agent that can push must not take them as instructions ([issue #144](https://github.com/nquandt/ether/issues/144)).

- **Who is trusted.** People who can write to the repository, the people of the Ether project whose Git account is known, Ether's own account, and the names that the project adds. Bots only by name.
- **GitHub: the permission endpoint, not `author_association`.** The association does not say whether a person can write.
- **Azure DevOps: the teams of the project.** The simplest check that needs no admin scope. It is wider than "can contribute to this repository": a team member with read access counts. Projects there are normally private. Identity IDs decide; display names prove nothing.
- **Fail closed, lose nothing.** An unknown author is not trusted. A failed lookup is asked again, and neither the event nor the comment is marked as seen.
- **A person decides about the rest.** No run starts for a stranger's issue. It waits in the project, with one Inbox line per project, so strangers cannot flood the Inbox. Starting it by hand sends its text to the agent as marked data. The mark helps the model; it is not a wall, so read the text first.
- **Not covered.** An agent that reads issues, comments, other public repositories or web pages by itself during a run still reads text of strangers (a sandbox can read public GitHub by default). The limits of the run (its sandbox, egress rules and Git access) are the control there.

## The end of a message: open the PR or keep the changes (2026-12-21)

Ether pushed the branch and opened a PR at the end of each message with a diff, also when the person wrote "do not push" ([issue #174](https://github.com/nquandt/ether/issues/174)).

**What others do.** [OpenAI Codex cloud](https://developers.openai.com/codex/cloud) ends a task with a diff, and the person presses "Create PR". [Claude Code on the web](https://code.claude.com/docs/en/claude-code-on-the-web) pushes a branch and shows the diff; the person makes the PR from there. The [GitHub Copilot coding agent](https://docs.github.com/en/copilot/concepts/agents/coding-agent/about-coding-agent) works on a branch, and the PR comes when the person asks for it, in the prompt or after a review. An earlier internal project pushes, and opens the PR in a step of its own.

- **The PR stays the default.** Ether's loop is a work item that ends in a PR with CI and review. A project can choose the other default, "keep the changes until a person asks" (`Project.when_done`).
- **Two tools, `keep_changes(reason)` and `open_pr`.** The agent reads what the person wants; a rule on words would miss it. One tool with a mode was the other choice, but two plain names are harder to get wrong. A run with a repository always has both, also when one is the project's default: then the tool list is the same for each message of a thread, and the last call can take back an earlier one ("keep it" and then, in the same message, "no, open the PR").
- **A call counts for one message.** The next message follows the project's default again, and then ships the kept changes too. A choice that lasts would hide in the thread and surprise the next person. The instructions tell the agent to call the tool again while the person still wants no push.
- **A message that changes no file ships nothing that was kept** (added 2026-12-21). In a live test, a person asked a question about kept changes and wrote "do not push". The agent changed nothing, did not call `keep_changes`, and said that it did not push; Ether then pushed the kept changes. So Ether compares: when the work folder has exactly the kept changes, they stay kept, unless the agent calls `open_pr`. "Open PR" and "Update PRs" in the thread ship them too.
- **"Keep" means no push at all**, not a push without a PR. "Do not push" is what people write, and a pushed branch starts CI. The changes are safe without it: they are in the checkpoint. With an open PR, a kept message does not push to it either.
- **"Open PR" starts a run with no turn.** It takes the thread's sandbox, or a new one from the checkpoint, and ships. So there is one way to push (the run branch, its lease, the audit, the secret-file check), and no model call. The people who can write in the thread can press it.
- **When the branch moved on**, the kept changes go on it with a three-way merge. If they conflict, the next message's agent gets the conflict to solve; "Open PR" fails and says to send a message, because no agent is there to solve it.
- **Automatic fixes.** While a thread keeps changes, no fix run starts: it would push what nobody released. In a project that keeps changes, a fix run does push. "Fix failed checks by itself" on the PR card is a standing request for that.
- **The instructions depend on the project's setting only**, so the system prompt stays the same for each message of a thread.
- **The limit.** The agent makes the call. If it changes a file and does not call `keep_changes` when the person asks for no push, Ether ships. A person who must be sure uses the project's setting.

## Files that an agent shows (2026-12-23)

Issue #156. A run saves a file for the person: a page, a picture, data, a text, a PDF. The thread shows it. Code: [ether-files](../crates/ether-files/src/lib.rs), [saved.ts](../runner/src/saved.ts).

- **The model gives a path, never the bytes.** The tool is `ether_file_save`. The runner reads the file and puts its bytes in the call. It reads only the work folder and the folder for temporary files, after it follows links. It refuses a file that has the name of a secret file (such as `.env`) and holds secrets.
- **Versions by name.** The same name in the same thread is a new version. The same content as the newest version makes none, so a retry makes nothing twice. A call that comes again after a newer version does not make its old content the newest: each version keeps the ID of its call.
- **Limits:** 10 MB for a file, 100 MB and 100 names for a thread, 20 versions for a file. The oldest versions go first; a full thread refuses the next file. The answer to the model has the numbers.
- **The rights are those of the thread**, checked at each request. The record (`savedfile`) is in the space of the thread. The bytes are in the bucket next to the step files, sealed with the key of the space. Both go with the thread; today only a quick chat and demo data are deleted. The log of the tool calls has a digest, not the content.
- **An earlier version cannot serve them.** A leader without `files/1` does not get these requests: the person reads that the other node needs an update. An old image of the sandbox cannot read the file: the agent gets a refusal in words.

What an agent saves is untrusted: a web page or an issue that it read can decide what is in it. So:

- **The bytes say what a file is**, not its name and not the model. Only PNG, JPEG, GIF and WebP are inline pictures.
- **A page never has the origin of Ether.** The answer has `Content-Security-Policy` with `sandbox` and without `allow-same-origin`, and so has the frame in the web app. A direct open of the address is as safe as the frame. The policy starts at `default-src 'none'`: styles inside the page and `data:` pictures work, and nothing loads from the network. Also `nosniff`, `no-store`, `no-referrer` and `Cross-Origin-Resource-Policy: same-origin`.
- **The scripts of a page are off until the person selects "Run the scripts"**, each time. The first plan had them on. A test in Chromium showed the reason: a content policy does not stop WebRTC, so a script can send out what is in the page. With scripts it still has no cookie, no storage, no API and no way to the page around it. Scripts run only in the frame of the web app, never on a direct open. Over plain HTTP to another computer the browser does not say that it is a frame, so there they stay off.
- **An SVG is a page**, not a picture: the web app shows it only through `<img>`, where no script runs.
- **All else is a download** (`attachment`), a PDF too. The web app reads a text, a JSON or a Markdown file up to 1 MB and shows it as text or with its own Markdown view, which takes no HTML.
- **What stays possible:** a page can look like something it is not, and a person can follow a link on a page that they opened directly. The viewer always shows the name, the agent and the way back.
- **No editing** and no public link in V1.
- **`ether_output` is not in this change.** A summary and next steps need a place in the thread and rules for who writes them; the last message of the agent has them today.

## Local sessions (owner, 2026-12-25)

All steps are in: the terminal and its thread, the web app, and a resume on another computer. Design: [design/local-sessions.md](design/local-sessions.md). A person can run an agent in a terminal on their own computer, without a sandbox, for work that needs the tools of that computer.

- **The goal is history:** the sessions become context in the own space. Messages are saved as they come, recall finds them from later chats, and a local session can search earlier threads.
- **Always a thread in the own space.** The session uses the person's models through Ether, and the web app shows it from its first moment. It is never in a project.
- **The same session as in a sandbox, on another computer and folder.** The two share what they can. Each Ether tool of the Assistant is there in both, with the same rules.
- **Pi with its own TUI,** the same version as in the sandboxes. The sandbox path (Pi in RPC mode) stays as it is.
- **Node.js: the person's own, or from mise** (owner, 2026-12-28; [chat_node.rs](../crates/ether-client/src/chat_node.rs)). Pi needs Node.js 22.19 or later. Ether takes the `node` of the computer when it is new enough, else mise gets Node.js 24, else nothing is installed and nothing starts. Ether has no copy of its own: each security fix of Node.js would then need a release of Ether.
- **Started by hand, in a terminal.** No node takes it over. The web app controls it only while the session runs or sleeps ([changed on 2026-12-26](#a-session-comes-back-after-a-restart-owner-2026-12-26): before, only a person resumed it). What a person writes there acts at once or is refused, never later. A person can also start one [from the web app](#a-start-from-the-web-app-owner-2026-12-26), on a computer where they turned that on.
- **Another computer may resume it,** with a clear warning that files and tools may be missing. Ether does not block it.
- **No files are saved.** The start folder can be anything, with or without Git. Ether keeps the conversation, not the tree: no step files, no diff, no restore, no "Open PR".
- **It asks before commands and before changes outside the start folder;** `--auto` or `/auto` in the terminal turns that off.
- **Model calls go over the signed-in connection of the CLI.** The gateway's listener stays private.
- **Only its author** sees, controls and resumes it; the owner of the deployment has no exception.
- **On in a company deployment too.** Who runs the servers can read a session; the guide and the command say so.

### One background process for each session (2026-12-26)

Issue #265. A session goes on when its terminal closes. Design: [design/local-sessions.md](design/local-sessions.md#the-session-goes-on-without-its-terminal).

- **One process for each session, not one for all.** A crash or an update touches one session only. There is no service to install, to start or to keep alive, and nothing runs when no session does.
- **The process has the terminal of Pi and the connection to Ether.** `ether chat` is a window onto it. So there is one path for all windows, the first one too.
- **Pi's own screen, not a copy of it.** The extension stops and starts Pi's screen for each window. A terminal emulator in the process, as tmux has it, would be a second place that must understand each new mode of Pi.
- **One window at a time, and the new one wins.** Two sizes of one screen do not fit, and the person is where the new window is.
- **Only this user can open the socket.** Who opens it types into an agent that acts as the person.
- **It ends by itself after 24 hours** with no window, no work and no open question. A question can wait over a weekend; a session that nobody uses does not stay in memory for ever. It then sleeps.
- **`portable-pty` is a dependency of the program now** (MIT). It was there for the tests, and it covers ConPTY and Unix.

### A session comes back after a restart (owner, 2026-12-26)

Issue #265. This changes the rule "only a person resumes a local session". Design: [design/local-sessions.md](design/local-sessions.md#after-a-crash-or-a-restart).

- **A session that nobody ended goes on by itself, on the same computer.** At work: at once. Idle: with the next message, so that a restart does not start ten agents. A session on another computer stays a manual resume.
- **A small process of the person does it, not the node.** The node can be another account, and it must get no right to act as a person. The process starts at the person's sign-in, with no admin rights. The [start from the web app](#a-start-from-the-web-app-owner-2026-12-26) uses the same one.
- **On by default, and it says so** with the command that turns it off.
- **A restart is never a "yes".** An open question is asked again. A session in auto mode asks once more, and only the person's answer brings auto mode back.
- **The agent hears of the restart** before it goes on, because a command can be half done.
- **Three failed starts, then a person looks.** The notice is a question in the thread, so it uses the notices that are there. Not signed in, or Ether away, does not count.
- **No sign-in in the record** of the session. So variables of the terminal do not come back, except PATH.
- **The lock is a lock of the operating system on a file.** It ends with its process, so no crash leaves an old one.

### A start from the web app (owner, 2026-12-26)

Issue #264. Design: [design/local-sessions.md](design/local-sessions.md#a-start-from-the-web-app).

- **The starter does it, not the node.** The issue said "a computer that runs a node". The node can be another account, and it must get no right to act as a person. So the computer needs only a sign-in of the CLI, and does not have to be a node.
- **Off by default, and turned on only at the computer**, for that person only, with a list of folders. No route of the API turns it on or changes the list. So a stolen web session cannot open a computer that is closed.
- **The file on the computer decides.** The starter checks each start against its own list and does not trust the server. A folder of the list is permitted, and not one below it, unless the person said `--below` (next point).
- **One folder with many projects** (owner, 2026-12-28, issue #311): `--below ~/repos` permits each folder below it, also new ones. The computer decides by the real path. The home folder is possible with a warning, and a folder above it is refused, because the agent changes files in its start folder with no question.
- **Only the person sees their computers.** The deployment owner has no exception, as with the sessions.
- **Never auto mode.** The agent asks as in a terminal, and the person answers in the web app.
- **A start has 60 seconds to be taken.** Then it is void, so nothing starts on a computer at a much later time.
- **The ID of the start is the ID of the session.** The web app makes it. The computer can ask for the same start again when an answer is lost, but it never uses an ID a second time. So a lost answer, a second request and a new leader cannot make two sessions.
- **A crash after the computer took a start** starts nothing. The person sees that it did not start, and sends it again. A second session would be worse than none.
- **The first message is not an argument of the program.** It goes to Pi through the extension, so no text from the web is read as an option.

### A file next to the conversation, and the design canvas (owner, 2026-12-25)

- **On a computer a file opens next to the conversation**, which stays where the reader was. Its left edge changes the width; the width is per person, in the browser. The file takes the place of the panel and of the changes, and closing it brings them back. On a phone, and in a window under 1024 pixels, it has its own page.
- **The open file is in the address** (`?file=`), so a reload, a link and Back work. Each file that a person opens is one step in the history. Close goes back over these steps, so the next Back leaves the thread.
- **Back restores the place in a thread**, for each entry in the history, in the session storage of the tab. The place is an item of the feed and a part of it, not a number of pixels: the text wraps in another way when the width changes, and files and pictures load late. A thread that a person opens anew still starts at its end.
- **`canvas.json` shows as a canvas, to look at only.** It is recognized by its name and its shape; one with another shape is plain JSON. It is untrusted like each file, so it only gives positions and text, and has limits: 200 boards, 500 notes, 24 live boards at a time.
- **A board has the rules of a page with its scripts off**: a frame with an empty `sandbox`, the policy of the node, no way to turn the scripts on in the canvas. The frame gets no input, so it cannot take a drag.
- **A board shows the version of its file that the thread had when the canvas was saved**, not a later one.
- **No runtime for `<x-dc>` pages.** The design tool that makes `*.dc.html` fills its templates with its own script (`support.js`). Ether does not have it and does not copy it, so the templates show as they are. An agent that saves a design for Ether should save finished HTML.
- **A canvas stands for its boards** (owner, 2026-12-26). The feed and the outputs show one card with the title of the canvas, not `canvas.json` and each page. In the feed there is one card for each message of a person, at the last save. A page that is in no canvas keeps its own card, and a board opens from its canvas.
- **The title makes a canvas, not the file name** (owner, 2026-12-26). Each canvas is saved as `canvas.json`, so two titles are two files, each with its own versions and its own boards. The store does not know this: the web app reads the canvases of the thread and sorts them. A canvas with a new title is a new canvas.
- **The page of a board is as large as its board at most**, in the middle of the window. A page without a color of its own is white around its content, and that was a large white area in dark mode. Other pages fill the window.

## Reading a thread (owner, 2026-12-22)

- **Three detail levels:** Compact, Detailed and Verbose (the boards have the first two). A level changes what is open, not what is in the feed. The choice is per person, kept in the browser.
- **Steps are groups that fold** between the messages, in the order they happened, with one line that says what the group did and what failed.
- **The plan is in the side panel,** not in the feed (the boards have it in the feed). On a phone it is in the sheet, with the strip of the ThreadPhone board.
- **Outputs are in the side panel too.** A pull request is one kind of output; a file that the agent saved is another ([Files that an agent shows](#files-that-an-agent-shows-2026-12-23)), in the same list. The PR card at the end of the feed stays.

### The start of a sandbox and its settings (2026-12-23)

- **The start is one block in the feed**, live while the sandbox starts and one line after. It is not a level of detail: a person who waits wants to see for what.
- **The setup command is a setting of the project, not a file of the repository.** The admin of the project sets it, so a pull request cannot change what the next sandbox runs. It has the rights of the run and no more.
- **A setup command that fails does not end the run**, as with the tools: the agent often can go on or repair it. The thread shows the output.
- **The deployment has the limits, the project its values.** Only an owner sets the limits (4 CPUs, 8 GB of memory, 50 GB of disk, 30 minutes for the setup command to begin with). A lower limit also counts for a project that has a higher value.
- **A disk has 20 GB when nobody sets a size**, in each kind of sandbox (changed on 2026-12-26). Before, a size counted on Azure only, and we thought that microsandbox uses the free disk of the machine. It gives 4 GB, too little for a build of Ether. The file of a larger disk takes only the room that the sandbox used, and goes with the sandbox.
- **"Retry with N GB" is for the thread, not for the project.** One heavy task does not make each sandbox of the project larger. The size is double what the sandbox had, up to the limit.
- **An empty repository is an error in plain words.** To start from an empty tree, the run would push the first commit of the base branch, which the Git route does not permit. A person makes the first commit.

## UI v1 (locked 2026-12-19)

See [design/ui-v1-2026-12-19](../design/ui-v1-2026-12-19/README.md) and [design/first-run-failures-2026-12-19](../design/first-run-failures-2026-12-19/README.md).

- The first-run and failure screens (rows 9 and 10) are locked.
- The PR card with auto-fix is in V1. The install coach, changes ordered for reading, and the project overview with Ask the project come after V1.
- Quick chat is in V1 (see "Quick chat moves to V1"). Sidebar shortcuts are polish after V1.

### One place for each link (2026-12-23)

- **New chat and Threads were the same page.** Now New chat is the start page (`/`) and Threads is the list (`/threads`). The composer sits lower on a large screen.
- **The sidebar has Recent**: the eight threads that changed last, with their state. The start page no longer lists threads on a desktop; a phone has no sidebar, so there it does.
- **A project opens where the person left it**, with the thread that was open. The place is in the browser, per person.
- **A thread keeps its project, or the person's own space, selected** in the sidebar, not Threads.
- **One list of threads**: Threads, the Threads tab of a project and the own space show the same groups (Running, Recent). A page of one place has a composer that starts a thread there; Threads, the page of every place, has a filter and no composer.
- **Work is a page** with the work items of all projects. Before, it went to the board of one project, which repeated the link of that project. On a phone it also has the links to the projects, which had no link there.

### Work items, run numbers and the agent of a thread (2026-12-23)

- **A run number counts in one place**: a project, or the own space of a person. It is stored with the run. The first number is the count of the runs that were there before, plus one. Runs from before have no number, and so do runs that a node of version 0.1.20 or older starts.
- **A project thread may use any agent that has the project in its list.** A project that acts as its owner may use one too. The team agent stays the default. The agent is stored on the thread, so each later message goes to the same agent.
- **The assignee is a person or an agent.** An agent as assignee is the agent that Start uses. When an item with no assignee starts, it gets the agent that works. A new assignee does not change the agent of a thread that exists.
- **Ether never merges.** "Merge in GitHub" opens the pull request on its host.
- **No budget for a work item**, so its spend has no limit next to it.
- **The board and the list have the same "Needs you" group.** The column shows only when it has an item.
- **An agent page shows a run only to a person who may read its project.** The spend and the count of merged pull requests are for all its projects.

### Archive a thread (2026-12-23)

- **The archive is personal.** In a team, the sidebar lists the threads of every project that a person reads. If the archive were on the thread, one person would take it out of the lists of the others. So the mark (`archived_thread`) is in the person's own space. The archive of a project stays shared.
- **New activity brings the thread back.** The mark keeps the time of the last change of the thread; a later change ends it. No code that writes messages or runs knows about the archive.
- **A thread that works or waits is not archived.** It would come back when its run ends.
- **Archived threads are at the end of each thread list**, behind one line with their number. There is no separate page. An archive in the sidebar needs no confirmation, because nothing is deleted.

### A person signs in to GitHub with the app (2026-12-23)

- **The GitHub App that the agents use also signs people in.** An organization approves one app, one time. A second OAuth app would need its own approval.
- **The device flow, not the web flow.** It needs no client secret and no callback address, so it works the same on a laptop, behind a tunnel and on Azure. The app needs one setting: Enable Device Flow. The renewal of a token from the device flow needs no secret either.
- **Always personal.** The token reaches what both the person and the app reach. Only the person's own runs use it, never an agent, and it never goes into a sandbox.
- **Not the login of the GitHub CLI.** Its app has wide permissions on everything that the person reaches, and its tokens are not for another product.
- **A personal access token stays possible**, for a deployment with no app and for a repository where the app is not installed.
- **One renewal at a time, across the nodes.** GitHub takes a refresh token one time. Two nodes that renew at once would sign the person out.

### Create the GitHub App (2026-12-23)

GitHub's App manifest flow makes the app, so an owner copies no App ID and no key.

- **The permissions are those of the manual steps**: Contents and Pull requests read and write; Checks, Issues and Metadata read. The app is private, and it has no webhook and no events: Ether polls, and GitHub refuses a webhook address that it cannot reach. Only the browser follows the return addresses, so `http://localhost` works.
- **`state` is random, works one time and for one hour, and belongs to the session that started the step.** One hour is GitHub's own limit for the flow. A shorter limit could end after GitHub made the app and before Ether took its key. The store has only the SHA-256.
- **Ether checks before it takes the code.** The right session, an owner still, not used, not old; then it marks the step as used; then it calls GitHub. So a wrong visitor cannot use up the step of the owner.
- **A second click starts a second step.** The first one stays valid. Two apps can come from it, and an owner removes the one that they do not want. To end the first step could lose the key of an app that GitHub made already.
- **The app is saved before it is installed.** A closed window loses nothing: the connection covers no account, no run uses it, the setup list does not count it, and it has "Install on GitHub".
- **The ID of the installation is not trusted.** GitHub's documentation says that anybody can write one into the address. The node asks GitHub for it with the key of the app. Without a `state` (an installation from GitHub's own pages) nothing changes, and the page says to select Refresh.
- **The result is a code in the address (`github_app=...`), and the words are in the web client.** A link cannot make Ether show another text. GitHub's error goes to the log of the node, with no code and no key.
- **"Enable Device Flow" stays a step by hand.** A manifest has no field for it. The page says so after the installation.
- **The start must come from `base_url`.** At another address the session cookie would not come back, and the owner would have an app whose key is lost. Ether refuses and names the right address.

### The doctor and the public address (2026-12-23)

- **The node proves its deployment with a hash.** `GET /reach` needs no session, because the doctor has none. The doctor sends a random value; the answer is a hash of it with the deployment's ID. So the ID stays private, any node of the deployment can answer, and an answer from a cache is wrong.
- **The answer is itself an event stream that stays open for 10 s.** A proxy that buffers gives the first event only with the last one. So the check compares no times. At most 16 streams are open at once, because anybody can open one.
- **A sign-in page in front of Ether is no fault.** The doctor says that it cannot look behind it.

### Two copies of a node in an update (2026-12-23)

- **The new copy names its own ID as the reason, not the error text.** Only the wait for a leader that has this node's ID is quiet, and only the answer "Ether starts just now". Every other error stays in the log.
- **Quiet for 2 minutes at most.** A normal update takes about 30 s, and a killed copy loses its leases after about 12 s. An earlier copy that leads for longer is a real fault: two computers with one node key, or an old revision that did not stop.

### The runner on every local sandbox (2026-12-23)

Issue #123. Docker (gone since 2026-12-26) and microsandbox run `ether-runner` by default. Until now a local sandbox had open internet access.

- **`ETHER_SANDBOX_RUNNER=0` goes back** to the old path for one release. A release after 0.1.22 removes the old path and this setting (0.1.22 has only corrections).
- **The image tag follows the content.** The old tag had only the Pi version, so a computer kept an old image with no runner in it, or with an older runner. A tag of the content cannot be old. We did not take the Ether version as the tag: most releases do not change the image, and each new tag is a download.
- **The node gets the image, not the person.** After an update that changes the image, a node with 0 slots would wait for a person. Now it serves, gets the image, and then takes runs. The other nodes take the runs meanwhile.
- **A local sandbox can get packages by default** (`egress.packages`, `all`). Without this an update stops each `npm install` of a local agent, because until 0.1.20 the network was open. A container keeps the rule of the product: no package host without `ETHER_EGRESS_FEEDS`. The new setting has its own name, because the files of earlier versions have an empty `feeds` list that nobody chose.
- **A node does not remove old images.** Another node on the same computer can need them. The install guide says how to remove them.

### Problems in the Inbox (2026-12-23)

- **Only the person who can act sees a problem.** A personal connection: that person only, never an owner. A shared connection, an agent or a budget: each owner. A member with no right to correct it would only worry.
- **A problem is an item with a cause (`about`), not a new kind.** A node of an earlier version drops objects of a kind that it does not know. With a new field it still shows the item.
- **Only an answer 401 means "refused".** A 403 or a 5xx can be a missing right, a limit or a fault of the service; "Connect again" would not help.
- **To connect again keeps the connection.** A new token or key for the same account or model replaces the refused one and keeps its ID, so projects and agents need no change.
- **To raise the budget above the spend starts an agent that stopped at its budget.** An agent that an owner stopped stays stopped.
- **No time limit for a question.** The board says "waits up to 24 h, then pauses". Ether pauses the run after the idle time to free its sandbox, and an answer starts it again at any time. The text says that, and there is no new policy.
- **The banner of the store comes after 1 minute.** One late save is no problem, and a banner that comes and goes makes people ignore it.
- **A takeover is a wait, not a refusal (#213).** The new process waits for the lease of the old one. To take it at once would risk two writers.
- **A new copy asks for the leases; it does not take them (#161).** On Azure the platform keeps the old copy for about 40 s after the new one is ready, and requests on the new copy waited that long (44 s in the update to 0.1.21). Now the new copy writes a request and the old copy gives its leases back in a clean stop. The leases alone decide who leads, so a late or lost request costs only time. We did not let the new copy forward to the old one: both have one node ID, so the mesh cannot tell them apart.
- **Only a newer process gets the leases.** A request names the start time of its process. So two copies do not send the leases back and forth, and an old request does nothing at the next update.
- **The new copy does not lead before the old one has handed over (#239).** In one update the web app released its leases, the new gateway copy took them first, and the old gateway copy could then write nothing: its runs could not hand over. Now each copy is in a list in the referee, and the new copy leaves such a lease to the others while an older copy runs. A lease that ran out is not held back, so a restart after a crash is as fast as before. If a leader crashes in the overlap, the new copy can still win its lease.
- **The wake-up of a suspended sandbox on Azure stays at about 13 s (#189).** The resume call takes 2 to 3 s. The proxy of the platform holds the requests of the sandbox for the other 11 s or more ([azure-container-apps#1878](https://github.com/microsoft/azure-container-apps/issues/1878)). Ether dials each second and connects at the first dial that gets an answer. The log shows the resume time and the dials.

### Import from another tool (2026-12-23)

Issue #155, built as [import.md](import.md) says. What we decided on the way:

- **An imported thread is read-only for conversation and runs.** It has no run, no sandbox and no agent of Ether. People can edit its details, but to go on, a person starts a new thread; the button writes the title of the old one into the message, and the agent finds the old thread with its tools.
- **The thread of a subagent is in no list.** A long session has many of them. The tool line of the parent links to it, and search finds it.
- **Apply needs a review of the same content.** The scan knows only the shapes of known secrets. A person must look, so a bundle that changed after the review is refused.
- **Tool outputs and pictures of tools stay out by default.** They hold most of the bytes and most of the secrets. The line shows the size of what is not there.
- **Notes become messages of one thread.** Ether has no notes yet (V2), and a message is what search and the agents read.
- **An existing work item is not changed by a second import.** People change items in Ether; the source does not win.
- **A person who imports is the author of the words of the person.** The source does not say who typed them.

### Renewal of node certificates (2026-12-23)

Issue #140. The spec says that the app renews when an owner has it open. The web app has no owner key (passkeys are for after V1), so:

- **The owner signs with one command.** `ether owner renew` runs on the computer with the owner key and signs all the certificates that end within 30 days. An Inbox item tells the owners when, and with which command.
- **The new certificate goes through the referee, not through a secret store.** It holds no secret, and each node reads the referee already. So nobody changes the Key Vault, and no app restarts. A container can start with an old membership for ever: it finds the new certificate before it joins.
- **The command signs only what the owner signed before.** The list comes from a node, and a node must not be able to add a member. It also signs for no node that this owner folder removed.
- **A renewal changes no name and no spaces.** That is a new membership, and a node takes it only at its start.
- **A node with the owner key renews by itself, 45 days before the end.** `ether up` and a personal install keep the key in the data folder already. It renews only the nodes that answer, so the certificate of a computer that is gone ends.
- **An ended certificate is renewed only by name** (`--node`). Its computer can be gone or stolen.
- **The Inbox item has the kind `certificate` and no cause.** A leader of an earlier version refuses an item with a cause that it does not know, and could then close no problem.

### Directory of the projects (2026-12-24)

Issue #173, the first part ([directory.rs](../crates/ether-projects/src/directory.rs)). The connection to Azure DevOps work items is [the next decision](#work-items-from-azure-devops-2026-12-24). GitHub issues and docs of other tools are not built.

- **Each person sees that a project exists, not what is in it.** The directory shows the name, the key, the description, the number of members and who made it. Threads, work and repositories stay for the members.
- **A project is in the directory from the start.** A directory that each project must join would be empty. An admin of the project can hide it (Settings, Members); then the answer to a person who is not a member is the same as for a project that does not exist.
- **A project that acts as a person is never in it.** It works with the accounts of that person. An archived project is not in it either.
- **Any member can accept a request,** because any member can add people already. A second rule for the same act would only confuse.
- **A request is one Inbox item for the project.** It closes by itself when someone adds the person, when the person takes it back, and when the person is removed from Ether.
- **A person can ask again one day after a "Decline".** So nobody can fill the Inbox of a project.

### Work items from Azure DevOps (2026-12-24)

Issue #173, the second part ([work_source.rs](../crates/ether-automation/src/work_source.rs)). Three owner decisions:

- **The outside tool is correct.** The title, the text and the state of such an item are changed in Azure DevOps only. Ether shows the item, links to it, and adds comments. It never writes a field there.
- **The agent of the project reads,** not a person. Schedules continue when no person is signed in. So each member of the Ether project sees all that the agent can read there; the page of the setting says so. In a project that acts as a person, Ether reads as that person.
- **Azure DevOps first.** GitHub issues and docs (Confluence, a repository) come later.

What follows from them:

- **A copy, not a view.** The board, the search, the palette and the agents work with the items of the space. So Ether keeps a copy of each open item and reads every 2 minutes. "Read now" does not wait.
- **At most 200 open items,** the ones that changed last. An area path or a tag makes the list shorter, and the page says when there are more.
- **The column comes from the category of the state,** not from its name, because each team can name its states: Proposed is Todo, In Progress is In progress, Resolved is In review, Completed is Done.
- **Work in Ether moves an item forward on the board of Ether only.** An item in Todo with a thread shows in In progress, and one with an open pull request in In review. Azure DevOps does not change.
- **Work in Ether is not lost.** An item that goes away there (deleted, moved, or without the tag) goes from the board only when nobody used it in Ether. If it has a thread, a comment or an assignee, it stays as an item of Ether.
- **A read that fails changes nothing.** The board says that the last read did not work, and the setting says why.
- **Comments of Azure DevOps are read when a person opens the item.** Ether keeps no copy of them. A comment that a person or an agent writes in Ether goes there one time, with the name of the author, through the outbox.
- **The setting is saved only after a good read,** so a wrong name or a missing right shows at once.

Not checked: a real Azure DevOps organization. The tests use a fake one.

### Notifications on a phone or computer (2026-12-24)

Issue #162. Built ([ether-notifications](../crates/ether-notifications/src/lib.rs)). Ether has no app in a store: the installed web app gets the notifications, with Web Push.

- **Only what needs the person.** An open Inbox item, or a card of an agent that waits for approval. A comment or an answer sends nothing. The end of a turn is a choice of its own (next section). The people are exactly those whose Inbox shows the item.
- **Each person turns it on, for each device.** Settings, My devices. Nothing is on by default, and with nobody on, Ether calls no push service.
- **The address is a part of the session of the device.** So a sign-out, the end of a session and the removal of a person end the notifications too. A browser that a second person uses belongs to that person from then on.
- **An item waits 10 seconds** before it goes out, so one that closes at once disturbs nobody. A snoozed item goes out when it comes back. An item that could not go out in one hour goes out no more. No notification shows while Ether is in front (Safari does not permit that rule, so there it shows).
- **The push service cannot read it.** The text is encrypted for the browser (RFC 8291). The service of Apple, Google, Mozilla or Microsoft sees that a message came, when, and its size. Each message is signed with a key of the deployment (RFC 8292). The contact in the signature is the address of the Ether repository, not of the deployment.
- **Ether calls only the known push services**: `fcm.googleapis.com`, `*.push.apple.com`, `*.push.services.mozilla.com` and `*.notify.windows.com`. A person gives the address, so without the list they could make the node call any address in its network.
- **A failure is no Inbox item.** A push service that is off gets the message again each minute. An address that the service does not know any more is removed, and the device shows "off".
- Not in this version: a choice of more kinds or of quiet hours, and buttons in the notification.

### Notifications when an agent finishes, and from `ether chat` (owner, 2026-12-26)

Built ([news.rs](../crates/ether-notifications/src/news.rs)). Two more notifications, and no new Inbox items.

**"Tell me when an agent finishes"** is a switch for each device, in Settings, My devices. It is off by default, also on a device that already has notifications. A new address of the device keeps it.

- **Only for a turn that this person started with their own message,** in a thread of their own or of a project. A schedule, a trigger, a subagent, a fix run for a PR and a card that starts a thread send nothing. In a thread where two people write, the end of a turn goes to the one whose message started it.
- **One notification, not two.** Nothing goes out when the turn left a question, a card, a failed run or a review item, because that sends a notification itself. When Ether still opens the PR, the end waits for it: normally the review item takes its place. A turn that the person stopped sends nothing.
- **Only while it is news.** After 10 seconds it goes out, but not when the person wrote again or a new run started.
- **The text** is the title of the thread and the first line of the agent's last message, with no Markdown signs. It is not in the number on the app icon, because nothing waits for the person.

**A local session** (`ether chat`) sends the same at the end of a turn, with the same switch. **A question in the terminal** goes to each device with notifications on, without the switch, because the agent waits for the person.

- **No Inbox item for the question.** It lives only as long as the terminal has it open, and it is on the thread page already. An Inbox item would stay when the terminal goes, and nobody could answer it.
- **A session that takes nothing from the web app** (`--no-web-control`) sends its questions too. The person cannot answer on the phone, but they know that the agent waits.
- **A closed session sends nothing.** A terminal that is not connected (no sign of life for 3 minutes) cannot take an answer: its question waits, and goes out when the terminal is back and still asks, in the first hour.
- **A turn that ends because the model call failed** sends its end, with the error as the text. Nothing else tells the person.
- **The terminal says when a turn ended,** with an ID for each end. So a turn that is shorter than one request is not lost, and a request that comes again sends nothing new. An `ether chat` of an earlier version sends no ends, but its questions go out.

**How it goes out once.** What ends the turn or asks the question also writes a small object, the notice, in the same write. The leader of the space reads the notices after a change in the space, looks at each one when it is due, and deletes it. So a tick reads no runs and no messages of the whole space, and a new leader or a restart sends nothing again that went out.

### A command that never ends (2026-12-27)

Issue #267. An agent can start a command that does not end, for example a development server. Pi has no time limit for a command, so the agent waits for all time.

- **Silence is the sign.** After 10 minutes with no output, the thread shows the command, the time of its last output and a Stop button. The person gets one notification for each command.
- **Ether does not stop the command.** A long build or test can also be silent. Only the person knows which one it is.
- **The notification needs no switch.** The agent waits for the person, as with a question. It goes to the person whose message started the run, else to the person of the thread. A run that a project itself started tells nobody, but its thread shows the command.
- **For a subagent, its parent hears of it, not the person (issue #308).** The parent can act: it stops the subagent, or waits again. So `ether_subagent_wait` ends with the command. Each command ends one wait, else the next wait would end at once. The thread of the subagent shows the box. The person hears of it only when the main agent itself waits for a command.
- **Not found:** a command that never ends and prints all the time. A local session has no such notice, because the person sees the terminal.

### Subagents (owner, 2026-12-25; naming and default updated 2027-01-01)

Design: [design/helpers.md](design/helpers.md).

- **A subagent is one level deep, in a new sandbox,** not a process or worktree beside its parent. The node refuses a second level.
- **A person can find a subagent, but it is not one of their threads.** It is a line in the parent's thread and in search, not in the lists, Inbox or board.
- **Subagents are on by default** for new projects and a person's own space. A stored setting is preserved, including an explicit off. The deployment sets the maximum; 0 disables them everywhere.
- **A subagent asks its parent,** and only the parent pushes.
- First the subagents that read and report; then the ones that change code; then subagents from `ether chat`.

Decided in the build of step 1 (2026-12-25):

- **The thread of a parent that waits stays `running`.** Only the run is `needs_input`, with `waits_on`. So no list and no notification says that it needs a person.
- **A subagent that works takes no message.** The parent waits first. It keeps the order of the messages clear, and a new task for a subagent at work is a new subagent.
- **More work for a finished subagent goes on with its own files,** not with the newest files of the parent. For those, the parent starts a new subagent.
- **Only runs through the runner have subagents.** The tools must last over a stop of the node, and the older stdio path has no durable tool calls.
- **A local commit that has a secret file is not copied.** The other changes of that commit are there as changes that are not committed.
- **A run that already has subagents keeps the tools** when the setting goes off, so that it can still hear and stop them. It starts no new one.

Decided in the build of step 2 (2026-12-26), subagents that change code:

- **The parent takes a change with a tool; nothing comes by itself.** The answer of the wait names the changed files, and the agent decides.
- **A take is all or nothing.** If one file does not fit, no file of the parent changes. There are no conflict marks.
- **The change comes as uncommitted work,** without the commits of the subagent. The parent makes the commits of its PR.
- **The work of a subagent is also a local branch of its parent** (owner, 2026-12-26, issue #274). The merge stays with Ether, and a subagent still pushes nothing: a push would need a branch on the Git host for each subagent, with its rights, checks and cleanup. The local branch gives the agent the Git tools for a conflict. A semantic merge driver (`weave`) is a later option, only if conflicts between subagents are frequent.
- **When Ether cannot tell what the subagent itself changed, it refuses the take.** A wrong guess could remove work of the parent.
- **The change stays as long as the thread of the subagent,** in the step files, not on a branch.

Subagents from `ether chat` (owner, 2026-12-26):

- **A subagent of a local session is a separate worker in a sandbox.** It gets the task text and, if named, a clone of a repository that the person connected. It gets no files, no uncommitted changes, no tools, no sign-ins and no network of the computer.
- **It gives back a report and a change; nothing changes on the computer by itself.** The local agent applies the change with its normal tools, so the normal questions apply.
- **Not built:** subagents in the process of the terminal, a mode with a sandbox on the computer, and a fork of the conversation.

Decided in the build of step 3 (2026-12-26):

- **A wait ends after 2 minutes** with "still works", and the agent calls again. The run of a session is always `done`, so it cannot wait in `needs_input`, and a request that stays open for an hour breaks on the way.
- **The change comes as a patch file outside the project,** in the folder of this start of `ether chat`. It is the whole change since the start commit, also at a second take.
- **One repository for each subagent,** the default branch or a branch that is pushed.
- **Only the end of the session stops its subagents.** A terminal with no connection does not: then the work of a long subagent would be lost with each sleep of the computer.
- **A start asks no question in the terminal,** as each other Ether tool. The person permits subagents with the setting.
- **Tool names are `ether_subagent_*`;** the node also accepts the prior `ether_helper_*` names for in-flight calls and older runners, and it offers them by those names to an `ether chat` of an earlier version, which does not know the new ones. Stored and API fields retain their helper names so nodes of two versions can share a store.

### Voice to text (2026-12-26)

A person can speak into a message box, on a phone too ([architecture.md](architecture.md#voice-to-text), [guide](guide/voice.md), #272).

**The choice: NVIDIA Parakeet TDT 0.6B v2, 8-bit, in [sherpa-onnx](https://github.com/k2-fsa/sherpa-onnx) 2.0.4,** on the processor of one node. It is for English only. sherpa-onnx has release files for Windows, Linux and macOS, x64 and arm64.

Measured on a computer with 6 cores (Ryzen 5 3600), no GPU, 4 threads. Other builds used the same computer, so an idle one is faster. "Errors" is the word error rate for 116 sentences (16 minutes) of LibriSpeech test-clean.

| Model | Load | Memory after use | 5 s of speech | 20 s of speech | Errors |
| --- | --- | --- | --- | --- | --- |
| **Parakeet v2** | 1.9 s | 1.2 GB | about 0.5 s | 1.8 s | 1.72 % |
| Parakeet v3 (25 languages) | 2.2 s | 1.2 GB | 0.4 s | 1.3 s | 1.68 % |
| Parakeet Ultra (25 languages) | 1.8 s | 1.2 GB | about 0.5 s | 1.5 s | 1.37 % |
| Moonshine base (English) | 1.3 s | 0.3 GB | 0.2 s | 0.9 s | 2.81 % |
| Nemotron streaming (English) | 3.9 s | 0.8 GB | 2.0 s | 5.8 s | 2.35 % |

- **Why not v3 or Ultra:** they often give no text at all for audio that begins in the middle of a sentence. In a test with cuts every 8 seconds, v3 lost 683 words of 239 sentences in this way. Speech has pauses inside sentences, so this happens in normal use. v2 had no such loss.
- **Why not a streaming model:** it uses about six times more processor time, has more errors, and its text is not much earlier. Ether reads the open phrase again each time there is more of it, and shows that as a guess.
- **Why not Moonshine:** more errors, and it does not say when each word was, which the cut needs. Its models for other languages have a non-commercial license.
- **Licenses,** read at the source: sherpa-onnx Apache-2.0, ONNX Runtime MIT, Silero VAD MIT, Parakeet v2 CC BY 4.0 (named in [NOTICE](../NOTICE)). Ether downloads them and does not ship them.

Measured with the real engine process, sound at normal speed: the text of a phrase comes 1.1 to 1.8 seconds after the last word (0.5 s of that is the pause, up to 0.5 s the size of a part). The process is ready 3 seconds after its start, uses 0.6 GB then and 1.1 GB after use, and is gone after 5 minutes with no dictation. A dictation of 13.7 minutes (2,988 words of a computer voice, sent as fast as the node took it) had no error.

Decided in the build:

- **The cut of a phrase with no pause.** After 16 seconds, Ether cuts in the widest gap between two words in the later part. The next reading begins up to 2 seconds before the cut, and only its words after the cut count. Test: 239 sentences of LibriSpeech, a cut every 8 seconds at most, 924 cuts: 1.93 % errors, and 1.77 % for the same sentences with no cut. No cut doubled a word.
- **A process of its own.** A crash in a library in C++ must not stop the node. The process gets no secret in its environment, and it has no network code of ours.
- **Finished words go into the text; the guess does not.** The guess changes all the time, so it is below the field. The person can type while they speak.
- **Ether never sends by itself.** Send while the person speaks only stops the microphone, because the last words are not there yet.
- **No limit on the length.** The limits are on the audio that is not text yet, on the size of a part, and on the dictations at once.
- **One node for a deployment.** The other nodes pass the audio on. Without that node there is no microphone. A model on each node would cost 1.2 GB of memory each.
- **Not for a company's deployment yet,** and not for nodes in containers: the small web role has no memory for it, and the engine is not in the image. The setting refuses with a clear text.
- **No correction pass.** The models understand raw text. The place for one is the function that puts a finished phrase into the field ([dictate.tsx](../web/src/ui/dictate.tsx)), or a step before Send.

### `ether` for a computer, from its own Ether (owner, 2026-12-28)

A laptop that only runs `ether chat` got `ether` from GitHub by hand, and no updates. Now its own Ether gives it, in the version that this Ether has ([updates.md](updates.md#computers-that-are-not-nodes), #317).

- **The server is only a carrier.** `ether update` checks the signature with the keys in the program, so a changed server cannot give it another program. It never goes to an older version, which could have a known fault.
- **Computers do not give the program to each other.** One address is easier to control and to check.
- **GitHub stays** as the other way.
- **It says so, and does not update by itself.** A session can be open, and the person decides. `ether chat` shows one line when there is a newer version.
- **The script is small.** It checks the SHA-256 and starts the new program, which does the rest. So one tested code puts the program in place on each OS.

## The crates (owner, 2026-12-28)

The crate `ether` became several crates. Before this, 95 of its modules were in one dependency circle, so each change compiled and tested all of it. Now each feature has a crate, and `ether` has only what connects them: the start and the stop of a node, the router, the way of a request to another node, and the command line.

- **The order.** First the data and the small helpers (`ether-data`). Then each feature keeps its own routes, settings and state. Then the features get their own crates: the sandbox first, then the Git hosts, the terminal chat, and install and update.
- **A split changes nothing for a user.** Each step is a pull request of its own.
- **`ether-data` has no network, no node and no HTTP.** Code that needs one of them stays out of it.
- **`ether-sandbox` knows no node and no space.** It gets plain values; `node_group.rs` in `ether` reads the settings of the node for it.
- **`ether-git` knows no node and no space.** Who acts, and with which connection, is in `ether-identity`.
- **`ether-core` has the spaces and no feature.** It has no HTTP, no Git host and no sandbox. A feature crate reads and writes the data through it. It also keeps which credentials a service refused, because the models, the feeds, the Git connections and the Inbox all need it. Where a node gets its keys is in `ether-keys`.
- **`ether-keys` is where a node gets the keys of the deployment, and nothing else.** One key seals saved secret files, and one encrypts the stores in the bucket. It has the settings order, the record in the referee and the question to another node over the mesh. It has no route and no use of a key: what seals with it is in `ether-core` and in `ether-checkpoints`. The type of the setting is in `ether-core`, because `ether-config` needs it too.
- **`ether-checkpoints` is the saved files of a run between two steps.** It stores the pieces that a runner sends, seals the secret ones for their thread and owner, and deletes what no step names any more. It also copies a change from a run to its subagent and back. It gives a piece only for the scope that the node made for the run, never for one that a runner names. The run, its connection and the subagents all call it, so it is below them.
- **`ether-helpers` is the agents that an agent starts.** It has their tools and rules, how many can work at the same time, the wait of the parent, the take of a change, and the stop of a subagent with no parent at work. It is an adapter and no slice, because the run answers a call of these tools and a local session does too. A subagent is a normal run, so the crate starts it through `ether-runs` and never calls the job that does a run. It has no route and no loop: the node calls its `tick`.
- **`ether-runner-link` is the connection to the runner in a sandbox.** It has the token of a runner, the check of each connection, the order and the replay of the events, and the refusal of an old one. A run registers what it expects and gets a handle; the crate does not know what the run does with an event. A model call, a Git call and a saved file go to `ether-model-gateway`, `ether-egress` and `ether-checkpoints`, always with the run token and the scope of the run, never with what the runner names. `ether` has the route, because it binds the listener of the sandboxes.
- **`ether-run-sandboxes` has the sandboxes of the runs.** It has the slots of a node, the rule which node takes a run, a run through the runner (`Remote`), the sandboxes that stay between turns, the services VM, and the probe, the sweep and the image of the group. These call each other both ways, so they are one crate. The count of the slots is one type (`Slots`): the placement takes one, the end of a run gives it back, and the node record and the updater only read it. The crate does not know what a run does, and no run is started here: `ether` says if the node waits to update.
- **`ether-cluster` is how the nodes of a deployment work together.** It has the record of each node, the lease of each space, and the handover from an old copy of a container to the new one. All three are objects in the referee, and nodes of two versions read them during an update, so a test has their form. The crate knows no feature. `ether` says when a node joins or leaves a lease, and moves the store: the move also changes the settings.
- **`Core` is what each feature uses.** It has the spaces, the clock, the secrets and the messages. `App` holds a `Core` and the features, and gives the `Core` to a feature that needs no other one.
- **`ether-http` has what the routes of every feature share: who asks, the errors, which node runs a request, and how to ask another node.** It knows no feature and no provider of a sign-in. `ether` makes its one gate and gives it to each feature. Each feature says as data which node runs its requests. `ether` does what the data says, and its code for that names no feature. The checks of a request that comes from another node stay in `ether`, in one place. It also has the rules of who may read and change a project, a thread or a work item, because most features ask them; the rules that the run needs too are in `ether-core`.
- **`ether-api` has only what the server and a client share.** A type that only the web app uses stays with its route.
- **`ether-runner-protocol` has the messages between the node and the runner in a sandbox.** It has only their types and the schema that both sides check, no connection and no state. It is not in `ether-api`: most crates use that one, and a new message would compile all of them again.
- **`ether-client` knows no node.** It is the client of the HTTP API and `ether chat`. It also has the import from another tool, up to the requests that it sends; the routes are in `ether-import`. How the program installs and updates itself comes to it as functions (`Program`), because the installer also knows the node.
- **`ether-sign-in` asks the providers, and decides nothing.** It gets tokens from Entra, an OpenID Connect provider and Key Vault. People and sessions are in `ether-people`, and who acts on what is in `ether-identity`.
- **`ether-config` has the settings, not what they do.** A new setting of a feature goes there. The type of a setting that only one slice uses is in the slice, and `ether-config` takes it from there. A feature crate gets the values that it needs, not the whole config, so a new setting does not compile all features again.
- **`ether-install` has no HTTP server and no run.** It has the installer, the doctor and the update. It reads and writes the spaces through `Core`, and the node gives it the count of its runs. The calls to the OS stay in `ether-os`.
- **`ether-dictation` is voice to text in the message box.** It has the routes, the files and the process of the engine, and the limits. `ether-speech` is only the engine and what it says over its pipes.
- **`ether-runs` is how a run starts, gets an answer and stops, and it runs nothing.** A run is an object in a space: who starts one writes it as queued, and a node with a free slot takes it. So the threads, the schedules, the tools and the removal of a person can all use the same functions, with the same checks, and need no trait. Work with a sandbox, a model or a Git host is not in it: that is `ether-run`, the job that does the run.
- **`ether-run-tokens` says who calls the gateways.** It has one table with the live run tokens of the node: the route, the limits, the Git routes, the bound connection, the egress keys and the audit of each run. The model gateway, the Git route and the egress gateway all ask it, and none of them asks a different one. It calls no service and has no route.
- **`ether-model-hosts` is the model services that Ether calls with a credential of its own.** It has the tokens and the API of GitHub Copilot, the calls to Azure OpenAI with the node's identity, and what Pi knows of each model. The gateway of the runs and `ether-models` both need it, and `ether-config` takes the addresses of GitHub Copilot from it. It knows no stored model and no route.
- **`ether-models` has the models, and makes no model call of a run.** It has the routes of the models and the sign-in to GitHub Copilot. A run calls its model through `ether-model-gateway`.
- **`ether-model-gateway` is the one way of a run to its model.** It decides which calls pass, adds the credential, waits while a service limits its calls, and writes the audit record. It is an adapter and no slice, because the run and a local session both call it. It has no listener: `ether` binds the one of the sandboxes. The Ether tools of a run come to it as a trait (`RunTools`), with the run of the token, never one that the call names.
- **`ether-egress` is the way out of a sandbox.** It has the egress gateway, the Git route, the reads of public GitHub, and the CA whose certificates the egress proxy shows for a host with a rule. They are one crate, because the gateway passes a Git call on to the Git route with the credential of the same run. The settings are there too: the public package hosts, the public GitHub repositories, and what each host with a rule is. `ether-config` takes the types from there, so the settings file keeps its form. The private feeds are a trait there: `ether-feeds` implements it, and one check of its promises runs for it and for the fake. The listener stays in `ether`, and the connections of the runner are in `ether-runner-link`.
- **`ether-usage` counts the tokens and the cost in the answer of a model service.** It is an adapter and no slice, because each feature that makes model calls counts them: the gateway for a run, and a local session. It gets the prices as a function, so it does not know the list of models.
- **`ether-recall` is what a person or a run may read.** It has the search over the spaces, a thread as text, and who a run is when it calls a tool. The search page, the tools, the subagents and the gateway all ask it, so it is below the slices: one rule, and no way around it. It only reads.
- **`ether-work` is the writes in a project that a route and a tool share.** It makes a project, a work item, a schedule and a trigger, and it archives a project. The routes and the tools are in different features, and a tool must have no way around a check of the route: so both call one function, below them. It returns the answer of a route (`Fail`), so it cannot be in `ether-core`. A write that only one feature does stays in that feature.
- **`ether-notifications` is the notifications on a phone or computer.** It has the routes, what goes out, to whom and when, and the messages to the push services. The notice (the end of a turn, a question, a command with no output) is in `ether-data`: a run and a local session write it, and this crate reads it. So they share an object, and call no code of each other.
- **`ether-identity` finds the credential, and `ether-connections` is how a person connects one.** Many features need the credential of somebody for a Git host or a cloud: the runs, the Git route, the package feeds, the triggers. A slice cannot depend on a slice, so this part is an adapter: it reads and renews credentials, and has no route. The slice has the routes: a token, the sign-in to GitHub, the GitHub App and Azure DevOps. No feature needs the slice.
- **`ether-people` is who may sign in, with which devices, and what happens when a person leaves.** It has the claim, invites, pairing, the sign-in with a provider, the groups of a company, and the removal. `ether-http` decides who asks; this crate makes the sessions and ends them. The runs, the requests to join and the model sign-ins of a removed person belong to other features: the crate says what they must do (`Leaving`), and `ether` connects them. It deletes the models and Git accounts of the person itself, so that each one goes in one write with its secret.
- **`ether-feeds` is the private package feeds.** It has both kinds: Azure Artifacts with the identity of the run, and a feed that an owner connects with a credential. The egress gateway (`ether-egress`) asks this crate. What the gateway asks is a trait of `ether-egress` (`PrivatePackages`), and the identity of a sandbox comes with the call as a trait too. The type of the setting `egress.ado_feeds` is in `ether-git`, because `ether-config` needs it too. The public package hosts are a setting of `ether-egress`: they have no credential.
- **`ether-audit` is the audit view.** It has the routes, the file for a spreadsheet, and the hourly delete of the old records. The gateways of the run write the records, and what a record is and its index are in `ether-data`: so the two share objects, and call no code of each other.
- **`ether-files` is the files that a run saves for people.** It has the routes, the versions and the limits of a thread, and the headers that keep a page out of Ether. The tool of a run calls its `save` with the run and the input. The end of the files with their thread is in the base (`forget_saved` of `ether-core`), because the quick chats do it. The step files of a run are something else: they are in `ether-checkpoints`.
- **`ether-import` is the node's side of an import from another tool.** It has the three routes that write threads, files and work items with an ID that comes from the source. What a person runs (the converter, the review, `apply`) stays in `ether-client`; `ether-api` has what they say to each other. It asks no other feature: a saved file and its bytes are in the base.
- **`ether-automation` is what starts work by itself.** It has the schedules, the triggers on events of a Git host, the items from outside that wait for a person, and the work items that come from Azure DevOps: one read of a host feeds them, and the thread of a trigger is the thread of the copy. The node calls its two looks (`ticks.rs`). It asks one thing of the people of the deployment, as a trait: whether work may start for a person (`Starters`). How a run starts is below it (`ether-runs`), and a comment of a work item is an effect in the store.
- **`ether-tools` is how a run works with Ether.** It has the registry of the tools, the checks of each call, the cards that wait for a person, the comments of a work item and the log of the calls. The gateway asks it two things: which tools a caller has (`registry::core`), and to run one call (`serve`) for the run that a connection belongs to; `ether` connects them. It asks two things as traits: to save a file of a run (`SaveFile`), and which computers this Ether has (`Computers`). The tools that pause a run or end its message are of the run, so `ether` adds them to the list (`for_run`).
- **`ether-projects` is the projects and the agents.** It has their lists and settings, what an agent works on now, and the directory where a person asks to join. What a tool can do too (a new project, its archive) is in `ether-work`. The end of a request to join is there as well (`join`), because three features end one: a member answers it in the Inbox, adds the person in the settings, or the person is removed. They are plain writes in the store, so there is no trait.
- **`ether-outbox` is what Ether does outside for a space.** It has the loop that opens the pull requests and sends the comments, one time each, and what a failure leaves in the Inbox. Who asks for an effect only writes it in the store (`effects` of `ether-data`), so no feature needs the crate and it has no trait of another feature. A retry from the Inbox is a write and a wake-up.
- **`ether-threads` is what people do with the work.** It has the threads with their messages and runs, the quick chats, the work items, the Inbox and the search. They are one crate, because an answer in the Inbox and the start of a work item write in a thread. It never calls the projects or the runner: a run that starts is a queued run in the store. It asks one thing of another feature, in a trait: the terminal of a local session (`Terminals`). The terminal is found before the message is stored, so a message that nobody can take is refused and not kept; and it gets the message after that, so it shows nothing that the thread does not have.
- **`ether-local-sessions` is the node's side of `ether chat`.** It has the thread of a session, the orders from the web app, the token of its calls, and the computers where a session can start. The computer's side stays in `ether-client`; `ether-api` has what they say to each other. The model gateway and the subagents are below it (`ether-model-gateway`, `ether-helpers`), and each one comes to the crate as a trait that `ether` implements. The rule for the model of a personal chat is on `Backend` in `ether-data`, because a run needs it too.
- **`ether-problems` makes the Inbox items of what a person must correct.** It has no routes: the Inbox shows its items as any other. It reads the refused credentials from `ether-core` and the data of each feature from the spaces, so it asks no other feature. The certificates that end come to it as a function.
- **`ether-operations` is what an owner sees and does about the deployment.** It has the nodes, their certificates, the storage, the settings of the updates and the system view. They are one crate, because one screen shows them together and each one reads the others: the system view shows the store, the certificates and the versions, and a renewed certificate also brings the key of the issuer. What works on a computer stays outside: the installer and the update are in `ether-install`, and the move of the store is in `ether`, because it stops the leases of the node.
- **`ether-pr-watch` is the watch over the PRs after a run.** It reads the PRs of the finished runs again, shows how they are, and starts the run that fixes a failed check or answers a review. It is not in `ether-outbox`: the outbox writes to a Git host and tries again, this one only reads, and the two changed for different reasons. It has no route; the loop of the node gives it its turns.
- **`ether-run` is one run on its node.** It takes a run, starts or adopts its sandbox, drives the harness, saves each step, and ships the change. Its one route tells that a person begins to type, because that starts the sandbox of the first run. It is one crate, because the steps of a run share its state. It knows no other feature: the tools of a run and the hosts of the private feeds come in as values.
- **The loop of the node is a list.** `ticks.rs` of `ether` has one line for each feature that needs a turn each few seconds: its function, how often, and whether a turn that has begun comes to its end at a stop. Each one goes by itself, so a Git host that does not answer holds no run. A signal starts a turn at once: an event of a Git host for the PR loop, and each wake of the runs for the notifications. A feature gives only the function and starts no loop for it.
- **The tests of a feature start no node.** They use `ether-testkit`, a crate for tests only that never depends on `ether`. It makes a person and a session with the code of the product, which is in `ether-core` for this.
- **The tests of the whole node have their own crate, `ether-e2e`.** A pull request runs only the groups that [groups.txt](../crates/ether-e2e/groups.txt) gives the changed crates; `main` runs all of them. So a feature is proved by its own fast tests, and a pull request can miss a fault between two features until its merge.
- **No re-exports.** A crate names the crate that has the item. There is no second path under an old name. A crate can re-export its own modules at its root.

**The layers.** A crate depends only on crates of its own layer or of an earlier one. The slices are `ether-audit`, `ether-threads`, `ether-outbox`, `ether-projects`, `ether-tools`, `ether-automation`, `ether-files`, `ether-import`, `ether-connections`, `ether-dictation`, `ether-models`, `ether-notifications`, `ether-feeds`, `ether-local-sessions`, `ether-people`, `ether-problems`, `ether-operations`, `ether-pr-watch` and `ether-run`.

1. **Base:** `ether-data`, `ether-core`, `ether-api`, `ether-os`, `ether-lease`, `ether-store`, `ether-bucket`, `ether-trust`, `ether-mesh`, `ether-http`, `ether-runs`, `ether-runner-protocol`.
2. **Adapters:** `ether-git`, `ether-identity`, `ether-sandbox`, `ether-aca`, `ether-sign-in`, `ether-speech`, `ether-release`, `ether-supervisor`, `ether-usage`, `ether-keys`, `ether-recall`, `ether-work`, `ether-model-hosts`, `ether-run-tokens`, `ether-model-gateway`, `ether-egress`, `ether-checkpoints`, `ether-helpers`, `ether-runner-link`, `ether-run-sandboxes`, `ether-cluster`. Each one talks to one outside system; `ether-identity` finds the credential for one, with `ether-git` and `ether-sign-in`, `ether-recall` says what a person or a run may read, `ether-work` has the writes that a route and a tool share, and `ether-cluster` is how the nodes work together. They know no feature.
3. **Slices:** `ether-audit`, `ether-threads`, `ether-outbox`, `ether-projects`, `ether-tools`, `ether-automation`, `ether-files`, `ether-import`, `ether-connections`, `ether-dictation`, `ether-models`, `ether-notifications`, `ether-feeds`, `ether-local-sessions`, `ether-people`, `ether-problems`, `ether-operations`, `ether-pr-watch`, `ether-run`. One crate for each feature, with its routes, state, settings, types and tests. A slice never depends on a different slice, on `ether` or on `ether-config`. If it needs something from a different slice, it declares a small trait, and `ether` connects the two. One check of the promises of the trait runs for the fake and for the real implementation.
4. **Assembly:** `ether-config`, `ether-install`, `ether-client`, `ether`. `ether` makes each slice, gives it what it needs and merges its router.

`ether-testkit` is for tests only. It has its own layer between the adapters and the slices, and other crates use it only as a dev-dependency. `ether-nodekit` is for tests only too, but it uses `ether-config`, so it is in the assembly and no slice can use it. `ether-e2e` is above everything, and only it depends on `ether`.

[crate-boundary.sh](../.github/scripts/crate-boundary.sh) checks the layers, the re-exports and who may switch off the lint of the gate in CI. CI also compiles each changed crate by itself. Its list of exceptions can only become shorter.

## Open questions

Topology and reach (owner questions, 2026-12-20; for after V1):

- **Two machines, one person or a team.** A space moves between nodes through the bucket, so the bucket must be shared storage (Azure Blob, R2, S3) when more than one machine is a node. A local folder bucket works for one machine only.
- **Phone.** The phone is a browser client. Any node that is on can serve it and forwards to the leader, but a node can read a personal space only if that space allows the node. Reach from outside the home or office needs HTTPS to a node: an always-on node (mini PC or small VM) behind a tunnel (for example Cloudflare Tunnel), or a tunnel connector on each node computer (see "Reach, storage and events").
- **Many circles.** A deployment is the trust boundary; a person is a record in one deployment. Proposal: the web client keeps a sign-in for each deployment and merges Inbox and Threads into one feed. No data moves between deployments. Later, a person key could replace a code for each deployment.
- **Work and home personal spaces.** Proposal: the same merged view first. Later, a linked space: one deployment gets read access to a space of another (the bucket path and the space key, encrypted to its nodes). The per-space log and key allow this without a redesign; it is a policy question.

- Quick chat: small writes from a quick chat (V1 reads only); one Assistant per space or per user.
- Sidebar shortcuts (polish after V1): icons on hover, pinned views.
