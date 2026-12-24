# V1 build spec

This file records the decisions that the first code needs. The owner made them on 2026-12-19. "Draft" marks a proposal that the owner has not decided yet. [decisions.md](decisions.md) has the full list of decisions.

**Status:** the design is done (owner, 2026-12-19). UI v1 and the first-run and failure screens are locked. Code starts with build step 1. The store is Ether's own (decision 11).

## What V1 is

V1 is "a team agent ships PRs" on **one or more nodes**, plus **the personal space**. A work item goes to an agent. The agent opens a PR. CI results and review comments go back to the same run. People review and merge in the Git host. Ether never merges.

The personal space is in V1 (owner, 2026-12-19). It was V2 before. Each person has a private space for quick chats that go to history, with the Assistant, which always acts on behalf of the person.

Multi-node support is in V1 from the start (owner, 2026-12-19). It was V3 before. The consequence: the leader lease, the session lease with its epoch fence, and resume at the exact step are V1 work, and the first proof test is a node that stops in the middle of a run.

## Decisions (owner, 2026-12-19)

| # | Question | Decision |
| --- | --- | --- |
| 1 | Server language | Rust for the whole node: daemon, API, leader, scheduler, gateway and the web server. One binary. |
| 2 | Harness | Pi first, through the harness adapter. The quality bench runs later and can change the choice. |
| 3 | Identity | An identity adapter from the first commit. V1 starts with a local adapter. The Entra Agent ID adapter follows behind the same interface. |
| 4 | Git host | GitHub first. Azure DevOps through the same Git host adapter, also in V1, because the adapter makes it cheap. |
| 5 | Durability | Full: commit every loop step, and resume on another node at the exact step. A returning node is fenced and drops its extra step. |
| 6 | Nodes | Multi-node from the start. One node type; sandbox capacity is the only setting. |
| 7 | Rust parts | `tokio`, `axum` for HTTP, `rusqlite` for SQLite, `iroh` for links. |
| 8 | Personal space | In V1, with the Assistant. |
| 9 | Web client | Web tooling: TypeScript, React, TanStack Query and Router, as the Orchestra web. The Rust node serves the built files. A native desktop client (maybe GPUI on gpui-ce) comes later and is not decided. |
| 10 | Client contract | A generated contract keeps the server and every client in step (owner). Choice: OpenAPI made from the Rust types (`utoipa`), including the event stream (SSE). The build generates the TypeScript client and TanStack Query hooks from it. CI fails on a breaking change (`oasdiff`). The owner may still pick an RPC framework (ConnectRPC) instead. Node-to-node calls over iroh are internal Rust types and are not part of this contract. |
| 11 | Store | Ether's own store inside the node, not sqliteless (owner). The node that leads a space owns that space's SQLite file. One file per space, plus a small deployment file. Ether takes the patterns of sqliteless: the lease as the one-writer lock, restore before serving, parallel restore, shipping about once a second, a clean handover with a recorded point, and its tests as targets. Ether may build the Litestream function into the node itself (WAL capture and upload) if that is better or easier. The backup format stays Litestream LTX where practical, so Litestream tools can read a backup. |

## V1 scope

**In V1:**

- One node type, one binary, installed as a service. `ether setup` over the local socket.
- Two or more nodes linked by iroh. A node key is the address.
- One leader per space, chosen by a lease with an epoch on the referee. Any node accepts requests and forwards writes to the leader.
- The store: SQLite on the leader, with its log shipped to the bucket (a local folder, Azure Blob, S3, R2 or B2).
- Session leases with an epoch. A commit after every model call and every tool call. Resume on another node with a free slot.
- Planned handover (shutdown, update, laptop sleep): commit, release, move in a second or two. A crash waits for the lease to expire.
- Placement by free sandbox capacity. Labels (`region`, `arch`, `os`) as data, used by the scheduler if a project asks for them.
- Sandboxes: Linux containers on the node (Docker or another OCI runtime). Credentials stay outside the sandbox, behind the egress layer.
- The inference layer with the fixed front shapes. Backends: an API key, an endpoint, and personal logins (one person's own sessions only, never agents).
- Teams, projects, agents, personas and callers as data, with the access rules in [decisions.md](decisions.md).
- The Git host loop on GitHub and Azure DevOps: work items, branches, PRs, checks and review comments.
- The web client (PWA) with UI v1, rows 1–7, and the first-run and failure screens (rows 9 and 10), desktop and phone. The PR card with auto-fix for CI and review comments is in V1. The web client keeps a read-only copy of the app for when no node is on.
- Schedules and event triggers with the pause rules in "When no node is on": the missed-run and late-event policies, and catch-up from GitHub and Azure DevOps.
- Per-agent kill switch and budgets (warn at 80%, stop at 100%).
- The personal space: private threads, the Assistant (always on behalf of the person: their spend, their PRs), personal model logins.
- Shared nodes that you opt in to can lead and serve your personal space, so your personal work continues when your laptop closes.

**Not in V1:**

- Plugins (V2).
- A session network that spreads a Compose stack over nodes. In V1 the Docker broker places all containers of a session on the session's node.
- Teams, Slack and email channels. The web client is the only channel in V1.
- Cloud sandbox pools (ACA sessions). In V1 a cloud replica is a node with its own capacity.
- Event intake adapters (Cloudflare, Azure Service Bus, the bucket) and wake. V1 defines the intake interface only.
- Round 4 UI items other than the PR card: the install coach, changes ordered for reading, the project overview with Ask the project.

## Adapters in the first commit

Each outside thing sits behind a small Ether interface. V1 builds these adapters:

| Socket | V1 adapters | Later |
| --- | --- | --- |
| Identity | Local (people sign in with OIDC; agents are local principals with their own keys) | Entra Agent ID |
| Git host | GitHub (a GitHub App per deployment), Azure DevOps | Others on request |
| Harness | Pi (Pi RPC) | OMP, then the bench result |
| Sandbox driver | Local OCI runtime | Docker Sandboxes, ACA sessions |
| Store and referee | Local folder, Azure Blob, S3-compatible | |
| Inference backend | API key, endpoint (Foundry, AI gateways, LiteLLM, OpenRouter, Bedrock), pass-through, personal logins | |

## Build order inside V1

Each step ends with a test that proves it. The tests are deterministic: a controlled clock and fault injection, no timeouts and no retries.

1. **Skeleton.** One binary, `ether setup`, two nodes paired over iroh with owner-signed node certificates, one leader by lease. Proof: stop the leader; the other node takes the lease with a higher epoch; the old leader's next write is refused.
2. **Store.** SQLite on the leader, log shipped to the bucket, writes forwarded from any node. Proof: a new node restores from the bucket and reads the same data.
3. **One run.** One agent, one repo, one work item. Pi in a sandbox, inference through the gateway, a step commit after each call. Proof: the run opens a PR on GitHub.
4. **The loop.** CI results and review comments go back to the same run, and the agent pushes fixes. Proof: a failed check produces a new commit on the same PR.
5. **Resume.** Proof: stop the node in the middle of a run. The other node resumes at the last committed step and opens the same PR. The old node comes back, its commit is refused, and it stops its sandbox.
6. **Personal space.** A private thread with the Assistant on the person's own login and Git access. Proof: the Assistant opens a PR as the person; a shared node that the person opted in to resumes the thread when the person's node stops; a node that the person did not opt in to cannot read the space.
7. **Azure DevOps.** The same loop through the Azure DevOps adapter. Proof: steps 3–5 pass on Azure DevOps.
8. **Web client.** UI v1 rows 1–7, 9 and 10 on the real API.
9. **Identity on Entra.** The Entra Agent ID adapter behind the identity interface, on the owner's tenant.

## Write safety (owner, 2026-12-19)

- One writer per space: the leader. Other nodes forward writes to it, so two nodes never write the same space. This is also how celld and Durable Objects avoid write conflicts: one owner per cell, fenced by an epoch.
- V1 saves in the Litestream way. The leader confirms a write at once, and ships the log to the bucket in the background, about once a second.
- A crash of the leader can lose the last seconds of writes. The new leader starts from the bucket. The old leader is fenced, and its unshipped writes are dropped.
- Because of this, every outside action is idempotent. Before the agent pushes or opens a PR, Ether checks the Git host (branch, head commit, PR for the branch), so a replayed step does not make a second PR.
- Later, if needed: "extended write safety" (confirm only after the bucket upload, or a standby with a live copy over iroh).

## Who acts (owner, 2026-12-19)

- **Personal space:** always the person. The Assistant acts on behalf of the person, with the person's model login and the person's Git access.
- **Project:** the project's agent. An agent is defined per permission scope. An indie team may have one agent for all its projects. A company may have many agents, and each agent may serve one or many projects.
- **Projects on behalf of the owner:** a person who uses Ether only for themselves can set a project to act on behalf of its owner (OBO), with the owner's model login and Git access. No agent, no agent identity and no agent GitHub App are needed. Each project has an "acts as" setting: an agent, or the owner.
- When a person sets up a deployment for themselves only, "the owner" is the default for new projects, and the agent setup is optional.
- Rule (owner, 2026-12-19): a project can act as its owner only while the project has one member. A project with more than one member requires an agent. Ether refuses to add a second member until an agent is configured, because other members must never start runs on the owner's credentials and spend.

## Agent Git identity (owner, 2026-12-19)

The deployer chooses, per Git host:

- **One shared identity:** one GitHub App, or one Azure DevOps service principal, for all agents. All agents show as the same actor in GitHub or Azure DevOps. Commits and PRs name the agent in the text.
- **One identity per agent:** each agent has its own GitHub App or its own service principal. Each agent shows as its own actor in the audit log and in branch protection. With Entra, the agent identity takes this role.

With one shared GitHub App, Ether requests an installation token narrowed to the agent's repositories and permissions for each run, so GitHub also enforces the agent's scope. Azure DevOps tokens cannot be narrowed per repository in the same way, so with one shared service principal only Ether enforces the agent's scope.

## Personal Git identity (owner, 2026-12-19)

- **Preferred:** an app connection. On GitHub, a user token through the deployment's GitHub App, so GitHub shows the person "via Ether". On Azure DevOps, Entra delegated access. These tokens expire, and Ether refreshes them.
- **Allowed:** a personal access token (PAT), for people who want the easy way. The person chooses it. Ether shows that the app connection is the safer choice, stores the PAT as a secret, and never puts it in a sandbox.

## When no node is on (owner, 2026-12-19)

When every node is off, Ether is paused. Nothing runs and nothing new is saved. When any node starts, it takes the lease, restores from the bucket if needed, and runs continue from their last saved step. Events and schedules need more rules.

**Schedules need no cloud.** Ether knows each schedule and the time of its last run, so a starting node can compute the missed times. Each schedule has a "missed run" policy:

- **Run once** (the default): one run when Ether is back, for all missed times together.
- **Skip:** no run now; the next scheduled time runs as usual.
- **Run if late by less than N:** run once if the latest missed time is newer than N (for example 2 h), otherwise skip.
- **Run each missed time:** one run per missed time, with a cap. For jobs that work per period, for example a daily report.

The run gets the scheduled time and the actual time, so the agent knows that it is late.

**Events need a place to wait.** A webhook that arrives while no node is on fails, and GitHub does not send it again by itself. Ether has two ways to get these events:

1. **Catch-up from the source (no cloud, always on).** A starting node asks each Git host what changed since its last cursor: PRs, check runs, reviews, comments, pushes. This works for GitHub and Azure DevOps. Generic webhooks from other systems are lost without an intake.
2. **An event intake (optional adapter, after V1).** A small always-on service outside the nodes takes webhooks, checks the signature, and keeps them until a node reads them. Candidates:
   - A Cloudflare Worker with a Durable Object or a Queue. It fits a deployment that already uses R2.
   - Azure Service Bus Basic, about $0.05 for each million operations. Azure DevOps service hooks can post to Service Bus directly. GitHub needs a small receiver in front of it, for example an Azure Function.
   - The store bucket itself: a receiver writes each event as an object, and the node lists them.

Each event trigger has a "late event" policy: **deliver late** (the default), or **drop if older than N**. Ether removes duplicates by the event ID, because an event can come from catch-up and from the intake.

**Only the leader catches up.** A node that starts and joins as a follower does no catch-up. It forwards writes, and webhooks that it receives, to the leader. Catch-up starts when a node takes the lease with a new epoch:

- The store keeps a watermark for each source: the time up to which Ether has all its events. The leader moves the watermark forward while it receives webhooks or catches up.
- The new leader catches up from the watermark to now. The work depends on the length of the gap, not on the number of nodes.
- **Failover:** the old leader stopped and another node took the lease within seconds. The gap is short, and the catch-up is small. The Inbox shows nothing.
- **Resume after a pause:** no node held the lease for longer than the pause limit (5 min by default; the deployer can change it). The new leader also runs the missed schedules, and the Inbox shows "While Ether was paused".
- The new leader can lose the last second of writes, so its watermark can be a little old. Removal of duplicates by event ID makes this safe.

**Wake (optional, later).** An intake with an alarm (a Durable Object alarm or a timer function) can start a stopped cloud node at a schedule or on an event, for example an Azure container or VM node. A computer at home cannot be started in this way.

**UI.** After a pause, the Inbox shows "While Ether was paused": the schedules that ran late or were skipped, and the events that arrived late or were dropped.

## Node trust (owner, 2026-12-19)

iroh proves the node key: in the TLS 1.3 handshake each side shows its raw public key and signs with its private key, so `remote_id()` is a checked key. iroh does not say whether that key belongs to this deployment, or what it may do. Ether adds this.

- **Node certificates.** Each member node has a certificate signed by the owner key: deployment ID, node ID, name, the spaces it may serve or lead, issue date and expiry (about one year). A node shows its certificate in the first message of each connection, and the other node checks the signature without a network call.
- **No node holds a signing key.** The owner key signs, on the owner's device. Adding a node, removing a node and renewing certificates need the owner key. Everything else does not: nodes run, lead, fail over and call each other with their node keys and certificates. A lost laptop or a stolen node does not force new keys for the cluster.
- **Pairing goes through the owner.** "Pair another computer" runs on the owner's device, which signs the new node's certificate. A node cannot add members by itself.
- **Renewal.** When an owner has the app open, the app renews certificates that expire soon (built in another way: [decisions.md](decisions.md#renewal-of-node-certificates-2026-12-23)). From 30 days before an expiry, the Inbox warns. A node with an expired certificate cannot join the mesh; its data stays safe.
- **Removal.** The deployment store keeps a removal list that every node checks. An entry stays until the removed node's last certificate expires, plus one day for clock errors, and then Ether deletes it. Coming back needs a new pairing. The audit log keeps the history. Ether also makes new keys for the spaces that the removed node could serve, so new data uses keys that it does not have. Other nodes do not change.
- **Space checks.** Each forwarded request names its space. The leader checks that the calling node's certificate allows that space.
- **A key for each space.** Ether encrypts each space's log and objects in the bucket with a space key, and encrypts the space key to each node that may serve the space. A node that a space does not allow cannot read it, even with the bucket credentials. (Built in another form: [architecture-drift.md](architecture-drift.md), "Space keys in the bucket".)
- **People in a personal space.** A forwarded request carries the person's own signed session token. The leader checks it, so a shared node cannot act as a person without that person's session.
- **The node key file.** On Linux and macOS, Ether makes `node.key` and `owner.key` with mode 0600. On Windows the file takes the access list of its folder, so the data folder goes in the service user's profile; `ether setup` (step 1c, part 2) checks this. The OS key store (Keychain, DPAPI, TPM) comes later.
- **Join tickets hold no secret.** A join ticket is only the address of a member node. The certificate proves membership, so the one-time secret of step 1b is gone.
- **Until the web client (step 8),** `ether owner` stands in for the owner's device: `init` (owner key, recovery key, deployment ID), `recover`, `sign` and `remove`. The recovery key is a second owner key that carries the trust root. Run `ether owner` on the owner's computer, never on a shared node.
- **Removals spread.** Each call carries the removal entries that the caller knows, and each answer carries the callee's. Until the store exists (step 2), a removal reaches a node when that node is called or calls.

**The owner key and its recovery.**

| Setup | Owner key | Recovery if the owner's device breaks |
|---|---|---|
| Default, no cloud | A passkey, synced by Apple, Google or Microsoft | The passkey on another device; then the recovery key shown one time at setup; then `ether setup --reset-trust` on each node over its local socket |
| Optional: Azure Key Vault | An EC key in the vault that never leaves it; the vault signs | Sign in to Azure on any device |
| Optional: Cloudflare (backup only) | A synced passkey | The passkey; then the recovery key, kept encrypted in Cloudflare |
| Company | Key Vault or an HSM | No change: the key is not on a laptop |

- The vault is optional, like the intake adapters, and Ether works without it. The owner's device calls the vault with the owner's own Azure sign-in; nodes get no vault access. Use standard keys (no monthly fee, about $0.03 for each 10,000 operations), soft delete and purge protection. Protect the Azure account with MFA: whoever controls it can sign as the owner.
- Cloudflare is backup only. Checked 2026-12-19: Secrets Store gives a secret's value to Worker code, and Cloudflare has no service that signs with a key that never leaves it. Ether encrypts the backup before the upload, so the provider cannot read it.
- A co-owner has their own owner key, signed by an existing owner key.
- Recovery changes nothing for the nodes: node keys, certificates, spaces and data stay. Ether adds the new owner key and removes the old one.
- UI: setup gets one optional step, "Protect your owner key", with the costs and the trade-off. Rows 9 and 10 are locked, so this step goes into a new dated design round.

**Local socket (step 1c, part 2, done).** A running node listens on a Unix socket (`ether.sock`, mode 0600, in the data folder) or a Windows named pipe that refuses remote clients. Each request carries the token from `local.token` (new at each start, private file), so only a user who can read the data folder can use the socket. `ether setup` writes `config.json` (referee, spaces, network), makes the data folder private (0700 on Unix; on Windows a warning when the folder is outside the user's profile) and prints the node ID and the next steps. `ether run` runs the node; `ether status`, `ether ticket`, `ether join` and `ether remove` use the socket. `ether service install` (step 1c, part 3) installs the node as a service: a systemd user unit on Linux (with `loginctl enable-linger` for a node that runs all the time), a LaunchAgent on macOS, and a Windows service that runs as the virtual account `NT SERVICE\ether` (no password, fewer rights than LocalSystem; the installer gives it the data folder and the executable only). `--member` saves a membership first; `--print` shows the plan and changes nothing. The node stops cleanly on SIGTERM and on a Windows service stop, so it releases its leases. Still open in step 1: the terminal UI for `ether setup`.

**When.** Certificates, removal and the key file are in build step 1c, part 1 (done). The node checks its own certificate before it takes a space's lease; the leader's check of forwarded requests comes with forwarding in step 2. The space keys go with the store in step 2, because they set the bucket format. Person tokens go with the personal space in step 6. The vault adapter comes after the default path works.

## Still open

- Sidebar shortcuts (polish after V1). Quick chat moved into V1 (decisions, 2026-12-20).
