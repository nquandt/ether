# Decisions and open questions

This file lists the owner's decisions up to 2026-12-19. The architecture page gives the detail and the reasons. "Draft" means a proposal that the owner has not decided yet.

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

## UI v1 (locked 2026-12-19)

See [design/ui-v1-2026-12-19](../design/ui-v1-2026-12-19/README.md) and [design/first-run-failures-2026-12-19](../design/first-run-failures-2026-12-19/README.md).

- The first-run and failure screens (rows 9 and 10) are locked.
- The PR card with auto-fix is in V1. The install coach, changes ordered for reading, and the project overview with Ask the project come after V1.
- Quick chat is V2. Sidebar shortcuts are polish after V1.

## Open questions

Topology and reach (owner questions, 2026-12-20; for after V1):

- **Two machines, one person or a team.** A space moves between nodes through the bucket, so the bucket must be shared storage (Azure Blob, R2, S3) when more than one machine is a node. A local folder bucket works for one machine only.
- **Phone.** The phone is a browser client. Any node that is on can serve it and forwards to the leader, but a node can read a personal space only if that space allows the node. Reach from outside the home or office needs HTTPS to a node: an always-on node (mini PC or small VM) behind a tunnel (for example Cloudflare Tunnel).
- **Many circles.** A deployment is the trust boundary; a person is a record in one deployment. Proposal: the web client keeps a sign-in for each deployment and merges Inbox and Threads into one feed. No data moves between deployments. Later, a person key could replace a code for each deployment.
- **Work and home personal spaces.** Proposal: the same merged view first. Later, a linked space: one deployment gets read access to a space of another (the bucket path and the space key, encrypted to its nodes). The per-space log and key allow this without a redesign; it is a policy question.

- Quick chat: read-only or small writes; one Assistant per space or per user.
- Sidebar shortcuts (polish after V1): last tab on project click, icons on hover, pinned views.
