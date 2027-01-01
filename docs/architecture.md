# Architecture as built

This page shows how Ether works **on main today**. Each section has one diagram, a few sentences and links to the code. A fact marked "today" was checked in the code. A part marked **Planned** is not in the code yet; the link goes to the decision or the design.

The design is in [decisions.md](decisions.md), [v1-build-spec.md](v1-build-spec.md) and [architecture/exploration.html](architecture/exploration.html). Where the code and the design differ, see [architecture-drift.md](architecture-drift.md).

Checked against main on 2026-12-21 (after PR #58; section 3a with the sandbox-group PR; the container deployment section with the ACA packaging PR; the ACA run path with the ACA runs PR; section 3b with the egress layer PR).

## Contents

1. [Deployment, nodes and storage](#1-deployment-nodes-and-storage)
2. [Spaces, projects, people and agents](#2-spaces-projects-people-and-agents)
3. [An agent run](#3-an-agent-run), [sandbox groups](#3a-sandbox-groups) and [the egress layer](#3b-the-egress-layer)
4. [The Assistant and a project agent](#4-the-assistant-and-a-project-agent)
5. [A write](#5-a-write)
6. [Failover](#6-failover)
7. [Self-update](#7-self-update)
8. [The runner protocol](#8-the-runner-protocol)
9. [The code map](#9-the-code-map)

## 1. Deployment, nodes and storage

```mermaid
flowchart LR
  subgraph People
    B[Browser or phone<br/>PWA]
    C[ether CLI client]
  end
  subgraph Nodes["Nodes (one program: ether)"]
    N1["Node A<br/>leads: deployment, default"]
    N2["Node B<br/>leads: me-1234"]
    N3["Node C<br/>0 slots"]
  end
  subgraph Store["Bucket and referee (one object store)"]
    L["spaces/&lt;space&gt;/lease<br/>leader + epoch"]
    S["spaces/&lt;space&gt;/store/<br/>manifest, log segments, snapshots"]
    R["nodes/&lt;node&gt;.json<br/>certificate + address"]
  end
  B -- HTTPS --> N1
  B -- HTTPS --> N2
  C -- HTTPS --> N3
  N1 <-- iroh --> N2
  N2 <-- iroh --> N3
  N1 <-- iroh --> N3
  N1 -- conditional writes --> L
  N1 -- ship --> S
  N2 -- ship --> S
  N1 & N2 & N3 -- publish --> R
```

- **One node type.** Every node runs the same program. It serves the web app and the API, takes part in leases, and runs sandboxes if it has slots (`slots`, 2 by default; 0 when no sandbox driver works). See [node.rs](../crates/ether/src/node.rs), [config.rs](../crates/ether-config/src/config.rs).
- **The mesh.** Nodes call each other over iroh. A node key is the address. Each call shows a node certificate that the owner key signed; the other node checks it and the removal list. See [ether-mesh](../crates/ether-mesh/src/mesh.rs), [ether-trust](../crates/ether-trust/src/lib.rs).
- **Auto-join.** Each node writes its certificate and address to `nodes/<node ID>.json` in the referee every 30 s. A node with a valid certificate becomes a peer with no `ether join`. See `publish` and `learn_all` in [node_record.rs](../crates/ether-cluster/src/node_record.rs).
- **Renewal.** A certificate lasts one year. `ether owner renew` signs it again on the computer with the owner key and sends it to `POST /certificates`; the node finds it at `certs/<node ID>.json` in the referee, checks the signature and uses it with no restart. A node that was off past the end looks there before it joins. A node with the owner key in its own data folder (`ether up`, a personal install) renews by itself. See [certs.rs](../crates/ether-operations/src/certs.rs).
- **The bucket and the referee** are one interface: an object store with conditional writes and a list by prefix ([ether-lease store.rs](../crates/ether-lease/src/store.rs)). The adapters are a local folder (the default), Azure Blob and S3-compatible stores ([ether-bucket](../crates/ether-bucket/src/lib.rs)). The referee holds the leases; the bucket holds the space stores. By default both are the same place.
- **A leader per space.** Each space has a lease record with an epoch (`spaces/<space>/lease`). The leader is the only writer of that space's SQLite file. See [ether-lease elector.rs](../crates/ether-lease/src/elector.rs).
- **The store of a space** is a SQLite file on its leader. Every write is a typed command. The leader ships new commands as a log segment, then writes the manifest through the fence. About every 600 ships it makes a snapshot (`VACUUM INTO`) and uploads it in the background: writes, reads and ships go on, one upload at a time for each space, and the manifest then names the snapshot and the segments that shipped after it (`draft`, `upload` and `adopt` in [ether-store](../crates/ether-store/src/lib.rs)). A request to the bucket may take 10 s plus the time for its data at 100 KB/s, so a slow connection can store and restore a large snapshot, and a lease renewal still ends after 10 s (`limit` in [ether-bucket](../crates/ether-bucket/src/lib.rs)). A new leader claims the manifest with its higher epoch and restores the snapshot, then the listed segments. The SQLite file is a working copy: every open replaces it with a restore from the bucket, so SQLite does not sync it (`synchronous` OFF); only the bucket and the referee sync. OFF can corrupt the file on an OS crash or a power loss, which is safe only because nothing reads the file without that restore; a change that reuses the file across opens (a fast start without the restore) must switch to `synchronous` NORMAL or FULL in the same change. Each open restores into a new file (`{space}.{n}.db`, `n` counts the opens in the process), so a node that loses a lease and takes it back opens the space while the old store is still open (Windows cannot delete an open file); a store deletes its file when it is dropped, and a node deletes the files of an earlier process when it starts. See [ether-store](../crates/ether-store/src/lib.rs) and "Store format" in [v1-progress.md](v1-progress.md#store-format-2a).
- **Storage credentials.** A folder needs none. Azure Blob uses a SAS, the account key, or Microsoft Entra with no secret (managed identity, or workload identity federation with the deployment as its own OpenID Connect issuer). S3 uses an access key. A secret stays in `storage.key` in the node's data folder and never goes to another node. See [storage.rs](../crates/ether-operations/src/storage.rs), [issuer.rs](../crates/ether-operations/src/issuer.rs), [ether-bucket entra.rs](../crates/ether-bucket/src/entra.rs).

The three kinds of space:

| Space | ID today | Holds | Who leads it |
| --- | --- | --- | --- |
| Deployment space | `deployment` | People, sessions, pairings, model backends, Git connections, secrets, update settings, issuer keys | Every member node takes part in its lease |
| Team space | `default` (the deployment's `team_space`) | **All** projects, agents, project threads, runs, steps, work items, Inbox items, schedules, triggers | Nodes with the space in `config.json` `spaces` |
| Personal space | `me-<id>`, one per person | The person's own threads, runs, steps and Inbox items | Any node whose certificate allows the space |

**Planned:** a space file per project ([roadmap.md](roadmap.md), "After V1").

### What the bucket shows

Ether encrypts the content of every space (deployment, projects, personal) before it goes to the bucket. A person who can only read the bucket sees no chat, model key, Git token or saved file. Code: [store_key.rs](../crates/ether-keys/src/store_key.rs) (the key), [seal.rs](../crates/ether-store/src/seal.rs) (what the store seals; it knows no key).

| Object | In the bucket |
| --- | --- |
| `spaces/<space>/store/`: snapshots and log segments (`....sealed`) | sealed |
| `spaces/<space>/store/manifest` | the epoch in the clear, the rest sealed |
| `spaces/<space>/lease` | clear: node ID, epoch, times |
| `nodes/<node>.json` | clear: certificate and address. A node reads it before it has the key |
| `certs/<node>.json` | clear: a renewed certificate that waits for its node. It holds no secret |
| `checkpoint-key.json`, `store-key.json` | clear: IDs of keys and of the nodes that have them, never a key |
| `files/<space>/<thread>/p....sealed`: pieces of saved files | sealed with the space's key |
| `files/<space>/<thread>/s...`: pieces of secret files | sealed, bound also to the owner of the run ([step-files.md](design/step-files.md#secret-files)) |
| `files/<space>/<thread>/out/...`: pieces of the files that an agent shows | sealed with the space's key |
| `ether-check-...`: the storage check of Settings | clear test bytes, deleted at once |

A storage move copies the objects as they are.

- **The key.** One key per space, derived (HMAC-SHA-256) from the key of the deployment ([step-files.md, The key](design/step-files.md#the-key)). AES-256-GCM; the additional data binds an object to the deployment, the space, its name and the format, so an object that was moved, swapped or changed does not open. Each object names its key by an ID, so a later version can change the key. Changing it is not built: keep the key.
- **When it is on.** By default when the key comes from a setting or Key Vault: so on every Azure deployment of the template. A key that a local node made is only on the computers of its nodes, and a lost disk would lose everything; there the store stays clear unless you set `seal_store: true` in `config.json` (or `ETHER_SEAL_STORE=on`). `false` (`off`) keeps a clear store clear. It never opens up a sealed one.
- **A node without the right key** starts, leads no space and holds no lease, and says why in the log and in its answers ("the store is encrypted: ..."). It writes nothing over sealed objects and starts no empty store. It looks for the key again every 10 seconds. A company's owners see in Settings, System, whether the store is encrypted. No source of the key needs a read of a space: settings, Key Vault, or another node over the mesh.
- **A node limited to some spaces** (`ether owner sign --space`) does not get the key, which opens every space. With a sealed store it leads nothing and only forwards.
- **The first start after an upgrade.** The first node that has the key writes `store-key.json`, but only when each other node that it reaches can read a sealed store (`seal/1` in the hello); else it waits and says so in the log. Then each leader makes a new, sealed snapshot at once, checks that everything that the manifest names opens, and deletes the clear objects. The log says `space <space>: the bucket has no clear object of it`. A later pass (every 10 minutes until it finds nothing) takes what an old node still wrote.
- **An older version** cannot read a sealed store. It stops at the manifest with a message that names the reason and changes no data. So there is no way back to an older version after this.
- **What it does not do.** Space, thread and node IDs, object names, sizes and times stay readable. A person who can **write** to the bucket can delete it, put an older state back, or put a clear store in its place: write access is still for the nodes only. Who can read everything: anyone who can read the key in Key Vault (or `checkpoint.key`), and the servers that run. The working copies on a node's disk are not encrypted by Ether.

### A node in a container (Azure Container Apps)

```mermaid
flowchart LR
  P[Browser, CLI] -->|ingress :4747| A["web app: ether-server<br/>ETHER_ROLES=control<br/>one replica, single revision"]
  A -->|managed identity, at start| KV[(Key Vault:<br/>node keys, memberships,<br/>key for secret files)]
  A -->|managed identity| BL[(Blob: bucket and referee)]
  A -->|stdout, stderr| LA[(Log Analytics)]
  A <-->|mesh| GW["gateway app: ether-server<br/>ETHER_ROLES=gateway<br/>one replica, single revision"]
  GW -->|managed identity| BL
  GW -->|create, inspect| SB["Sandbox group"]
  SB -.->|"https://gateway FQDN (private DNS, VNet only)"| GW
```

- **The image** ([deploy/server/Dockerfile](../deploy/server/Dockerfile)) holds the binary and the web app, runs as a non-root user, and keeps the data folder on the container's own disk (`ETHER_DATA=/var/lib/ether`); SQLite is never on a network share. CI builds it on a release tag and pushes it to GHCR ([server-image.yml](../.github/workflows/server-image.yml)).
- **Container mode** (`--container` or `ETHER_CONTAINER=1`, [container.rs](../crates/ether-config/src/container.rs)): `config.json` is written from `ETHER_*` variables at each start; the supervisor is `image`, so the node never updates itself and the Updates page says "updated by redeploy"; `install`, `uninstall` and `service` refuse; logs go to stdout and stderr.
- **The node key from Key Vault.** With `ETHER_KEYVAULT_URL` the node reads its key, its membership and the key that encrypts the store with its managed identity before it starts (a `SecretStore` trait; the managed-identity token flow of [ether-bucket entra.rs](../crates/ether-bucket/src/entra.rs) with the Key Vault resource) and writes `node.key` (0600).
- **A new revision** has the same node ID but another process instance, which the lease record names too, so it follows like any other node and never takes a lease from the old copy. Once the traffic is at the new copy, it asks the old one to hand over ([handover.rs](../crates/ether-cluster/src/handover.rs)): an object in the referee, which each copy reads every 3 s. The old copy stops as on SIGTERM, but its process stays until the SIGTERM comes. It releases its leases and the new one takes them at its next poll (about a second); with no release, when they run out (about 12 s). While an older copy of its node runs, the new copy does not take a lease that another node released: the old copy could then write nothing, and its runs could not hand over. The running copies are in `copies/<node id>.json` in the referee. See "One revision, one node identity" in [deploy-azure.md](deploy-azure.md). Until then the new copy cannot ask a leader (a node does not call its own ID): it says so one time in the log, its jobs wait, and after 2 minutes it says a problem ([spaces.rs](../crates/ether-core/src/spaces.rs), `Handover`).
- **The template** ([deploy/azure/main.bicep](../deploy/azure/main.bicep)): the environment in a VNet, the web app, a user-assigned identity, Blob with no shared keys, Key Vault with RBAC, Log Analytics, and the roles on the container and the vault only. The optional sandbox-group module (`Microsoft.App/sandboxGroups@2026-07-01`) and the gateway app (off by default; it needs an internal environment). With both, an internal environment and `sandboxImage`, the web app has the control role, and a second app from the same image has the gateway role: it owns the runs, serves `/runner`, `/gw` and `/git` on its own FQDN (VNet only, ingress IP rules for the sandbox subnet), and runs the runs on the group. A private DNS zone for the environment's domain lets the sandboxes resolve that FQDN. Else the one app has both roles and `ETHER_SLOTS=0`. See [deploy-azure.md](deploy-azure.md) and section 8, "Run owners".

## 2. Spaces, projects, people and agents

```mermaid
flowchart TB
  subgraph DEP["Deployment space (every node)"]
    P1[Person: Ana<br/>owner]
    P2[Person: Ben]
    BK[Model backends<br/>shared or personal]
    GC[Git connections<br/>GitHub App, a person's<br/>GitHub sign-in, PAT,<br/>Azure DevOps PAT or Microsoft Entra]
    SEC[Secrets]
  end
  subgraph TEAM["Team space 'default' (one file for all projects)"]
    PR1["Project A<br/>acts as: agent Ada<br/>members: Ana, Ben"]
    PR2["Project B<br/>acts as: owner Ana<br/>members: Ana"]
    AG["Agent Ada<br/>persona, model, budget, kill switch"]
    T1[Threads, runs, work items,<br/>Inbox, schedules, triggers]
  end
  subgraph MEA["Personal space me-ana"]
    TA[Ana's threads with the Assistant]
  end
  subgraph MEB["Personal space me-ben"]
    TB[Ben's threads with the Assistant]
  end
  P1 -. own space .-> MEA
  P2 -. own space .-> MEB
  PR1 --> AG
  PR1 & PR2 --> T1
```

What lives where is in the table of section 1. Who can read what, **today**:

- **Personal space.** Only its person. The API refuses another person's space (`can_see` in [facts.rs](../crates/ether-core/src/facts.rs)); a run in a personal space must be started by that person (`actor` in [runner.rs](../crates/ether-run/src/runner.rs)).
- **Which nodes can lead a personal space.** Only the nodes that the person opted in to (`Person.space_nodes`, set in Settings with `PUT` and `DELETE /me/space-nodes/{node}`; the last node cannot be removed) and that the certificate allows: the owner's space list on the certificate stays the upper limit ([types.rs](../crates/ether-data/src/types.rs) `opted_in`, [people.rs](../crates/ether-cluster/src/people.rs) `sync_people`, [ether-trust](../crates/ether-trust/src/lib.rs) `allows`). Other nodes neither lead nor follow the space: they read its leader from the lease record and forward ([spaces.rs](../crates/ether-core/src/spaces.rs) `may_hold`, `leader_or_observed`). The first owner's node is opted in at the claim; an invited person starts with none, and a new personal thread then gives 409 `no_space_node`. With Entra sign-in nobody opts in: each node that has the Entra setting is a server of the company and may hold everyone's space, so a member's first thread starts at once. Upgrade: a person with no list yet keeps their space on the node that leads it, which records itself once ([decisions.md, Access in V1](decisions.md#access-in-v1-2026-12-20)).
- **The team space.** A person reads or changes a project, its threads, runs, work items, Inbox items, schedules and triggers only as a member, or as the owner. Lists (projects, threads, work, Inbox, agent runs, search and recall) leave out the projects the person may not read; a direct read gives 403 ([projects.rs](../crates/ether-http/src/projects.rs) `readable_project`, `may_read`; [threads.rs](../crates/ether-http/src/threads.rs) `readable_thread`; [types.rs](../crates/ether-data/src/types.rs) `Project::readable_by`; [search.rs](../crates/ether-recall/src/search.rs)). Members are added and removed in the project's Settings tab, "Members".
- **Agent assignment.** A run starts only for a project in the agent's `projects` list, and only for a person who may read the project; otherwise it is refused with a message that says so ([start.rs](../crates/ether-runs/src/start.rs) `actor`). When the owner sets a project's agent, the project goes on the agent's list. Upgrade: once per deployment, the leader of the deployment space puts each project that has an agent on that agent's list (`Deployment.agents_assigned`, [upgrade.rs](../crates/ether-projects/src/upgrade.rs) `assign_agents`).
- **Scope checked by the node.** A forwarded call names its space; the mesh checks that the calling node's certificate allows that space before the leader answers ([ether-mesh mesh.rs](../crates/ether-mesh/src/mesh.rs)). A whole forwarded HTTP request carries the person's own session credential (`proof`); the leader checks it as a session and answers 401 if it is not valid. It never trusts a person ID from a follower. The leader runs a request only if its path is of the space that the message names. Nodes forward whole requests only to leaders that say `proof/1` in the hello ([forward.rs](../crates/ether/src/forward.rs)). Calls forwarded one by one (`req/1`) carry no person proof yet; any node with the key can read a personal space ([decisions.md, Access in V1](decisions.md#access-in-v1-2026-12-20)).
- **Who acts.** A project has an `acts_as` setting: an agent, or its owner. A project with more than one member must act as an agent ([projects.rs](../crates/ether-projects/src/projects.rs) `patch_project`). The personal space always acts as its person.
- **Who gets in.** A personal install: the first person claims Ether with an owner code, and others join with an invite, by approval from a signed-in device, or with an account of the deployment's OpenID Connect provider once it is linked ([oidc.rs](../crates/ether-sign-in/src/oidc.rs), [setup.rs](../crates/ether-people/src/setup.rs) `claim`, [oidc.rs](../crates/ether-people/src/oidc.rs) `finish_login`, [pairing.rs](../crates/ether-people/src/pairing.rs)). An enterprise deployment sets **Microsoft Entra ID** in its config instead (`ETHER_ENTRA_*`, `NodeConfig.entra`; [entra_sign_in.rs](../crates/ether-sign-in/src/entra_sign_in.rs)): the provider is fixed, claim codes and invites are refused (`CLAIM_OFF`), and `/setup` says `claimed` and `entra`. At each sign-in the node reads the groups of the ID token; the admin group makes an owner, the users group a member (made at the first sign-in with the token's name and email), and anyone else is refused ([entra.rs](../crates/ether-people/src/entra.rs) `entra_login`). The daily session renewal and each start of a schedule or a trigger read the groups again (`entra_recheck`, `may_start`): the node redeems the person's kept refresh token for a new ID token and checks it ([microsoft.rs](../crates/ether-identity/src/microsoft.rs) `renewed_claims`). A person who left both groups, or whom Entra no longer lets in, loses all sessions and starts nothing. With no answer, the last good one counts for three days (`OidcLink.checked`, `GRACE_MS`). Graph is an option, off by default (`graph_groups`). An owner removes a person at once with `DELETE /people/{id}/access` (`Person.removed`), which the groups cannot undo; the leader of the deployment space then ends their runs, memberships and accounts, and goes on after a restart ([removal.rs](../crates/ether-people/src/removal.rs), [decisions.md](decisions.md#remove-a-person-2026-12-23)). The node proves itself as the app registration with the deployment identity's token as a client assertion (a federated credential), or with a client secret from Key Vault. With a token key, the sign-in also asks for `offline_access` and keeps the person's Microsoft refresh token, sealed, for these checks and for their personal runs on Azure DevOps (see [3. An agent run](#3-an-agent-run), Azure DevOps sign-in).
- **A company sees no nodes.** The Entra setting is also the switch between the two kinds of deployment (`Core::company` in [facts.rs](../crates/ether-core/src/facts.rs); `entra` of `/setup` in the web app). With it, `GET /nodes` is refused for everyone, a join ticket is neither given nor accepted (on the local socket, and `Mesh::close_joins` in [ether-mesh mesh.rs](../crates/ether-mesh/src/mesh.rs)), and run texts name a sandbox, not a node. An owner gets `GET /system` ([system.rs](../crates/ether-operations/src/system.rs)) and Settings, "System": the services (web app, gateway) with version and state, the sandboxes, the store and the problems. Members are refused there and on the update state. The services still join by their records in the referee (Auto-join above): what admits a node is the certificate that the owner key signed, not the ticket. A container deployment with no Entra setting counts as personal and keeps the list of nodes (Settings, "Nodes and storage").
- **Personal logins** (GitHub Copilot, a Pi login) serve only their own person's runs, never an agent ([lib.rs](../crates/ether-model-gateway/src/lib.rs) `route_for`, [start.rs](../crates/ether-runs/src/start.rs) `actor`).

**Planned:** teams as Entra groups, personas per session, Entra Agent ID for agents beyond Azure DevOps (Microsoft Graph and other Entra resources; on Azure DevOps it is in place, see [3. An agent run](#3-an-agent-run)) ([decisions.md](decisions.md#vocabulary-and-identity), build step 9 in [v1-build-spec.md](v1-build-spec.md#build-order-inside-v1)).

## 3. An agent run

```mermaid
sequenceDiagram
  autonumber
  actor P as Person
  participant API as Any node (API)
  participant L as Space leader (store)
  participant R as Runner on a node with a free slot
  participant SB as Sandbox (microsandbox)
  participant GW as Gateway /gw/run-token on the same node
  participant M as Model backend
  participant G as Git host
  P->>API: new thread or message
  API->>L: thread, message, run (queued)
  R->>L: RunTake: session lease + epoch
  R->>G: full clone with the token (outside the sandbox)
  R->>SB: start Pi in RPC mode, /work mounted
  loop each model call and tool call
    SB->>GW: model request with the run token
    GW->>M: same request + real credential
    M-->>SB: answer (streamed)
    R->>L: commit step (with epoch)
  end
  opt ask_person
    SB-->>R: UI request
    R->>L: run needs_input + Inbox item (Question)
    P->>API: answer in Inbox or thread
    R-->>SB: answer
  end
  Note over R,G: kept changes: no push and no PR, the run is done
  R->>G: check branch, push
  R->>L: run done + outbox row "open PR" (one write)
  L->>G: outbox: find the PR by branch and marker, else open it
  L->>L: record PR, step, Inbox item (Review)
  loop PR loop on the leader, every 30 s and after a PR event
    L->>G: read state, head, checks and review comments
    L->>L: failed check or comment: fix run in the same thread
  end
```

- **Start.** `POST /threads` or a message adds a queued run ([threads.rs](../crates/ether-threads/src/threads.rs) `new_thread`, `post_message`; [start.rs](../crates/ether-runs/src/start.rs) `start_run`). Any node with a free slot takes it with `RunTake`, a session lease with an epoch. Each later commit carries the epoch, so a node that lost the run is refused.
- **Two paths, one lifecycle.** A node whose sandbox group's kind runs `ether-runner` runs the run through the runner in a sandbox of the group (section 8, "A run through the runner"). Other runs start Pi over stdio as in the diagram above. Both are a `Harness` with Pi's commands and events, so the steps, questions, stops and the PR are the same code ([runner.rs](../crates/ether-run/src/runner.rs) `Harness`, `run_inner`). The Assistant's runs take the same path as other runs: through the runner its recall tools are routed tools (below).
- **Workspace.** On the stdio path the node makes a full clone outside the sandbox, with the token in a `-c` header only for that command. The sandbox gets `/work` and Pi's folder; no Git token and no model key. Through the runner, the runner clones and pushes through the Git route and the node keeps no clone. The first fetch leaves out file versions over 256 kB (`--filter=blob:limit=256k`): the files of the checkout and the readable history are there, and Git gets a large old version through the same route when a command needs it. A server that refuses the filter gives everything. A sandbox group that is busy (429) gets the same create again, up to 4 times, after the wait that it asks for (30 s at most).
- **Sandbox.** microsandbox by default (`msb run`, one microVM per run, network `public,host`), host mode for tests only; a node where it does not run has 0 slots ([harness.rs](../crates/ether-sandbox/src/harness.rs)). The image is Pi 1.5.2 on Node 22, with mise, a C toolchain and the libraries that common toolchains need ([sandbox/Dockerfile](../sandbox/Dockerfile)); the toolchains themselves are installed per run (section 8).
- **Gateway.** Pi's only provider is `ether`, at `<node>/gw/<run token>`. The node looks up the run token in memory, adds the real credential (API key, Copilot token, Pi login, or for Azure OpenAI a token of the node's managed identity, [azure.rs](../crates/ether-model-hosts/src/azure.rs)) and forwards the call ([lib.rs](../crates/ether-model-gateway/src/lib.rs)). Front shapes today: Anthropic messages and OpenAI chat; Copilot also uses its messages and responses APIs, and Azure OpenAI only responses. The gateway has its own loopback listener (`gateway_http`). A token reaches only its backend's model endpoints (an allowlist per kind), within the run's limits (`gateway_limits`: calls, request size), and each call leaves a `gwcall` audit record in the run's space with no header or body. The gateway reads the tokens in the provider's answer and prices them ([ether-usage](../crates/ether-usage/src/lib.rs)); the run's budget uses that count, and the runner's report only where the provider tells none. The records of all kinds are one list for owners, `GET /audit`, and go after `audit_days` if it is set ([ether-audit](../crates/ether-audit/src/lib.rs)). While a model service is over its rate limit, the call waits on the node and goes again, and the runs of one backend and model share that pause ([throttle.rs](../crates/ether-model-gateway/src/throttle.rs), [decisions.md](decisions.md#a-rate-limit-makes-a-run-wait-2026-12-23)).
- **Git route.** The same listener serves `/git/<run token>/<host>/<owner>/<repo>.git/...`, a Git smart-HTTP reverse proxy for the run's repositories ([git_route.rs](../crates/ether-egress/src/git_route.rs)). Only `info/refs`, `git-upload-pack` and `git-receive-pack` pass; any other path or repository is a 404, also an unknown token (no credential prompt in the sandbox). A token bound to a runner connection takes no plain `/git` call (403), as for `/gw`; Through the runner, Git goes over the runner connection (`git_call`). The node drops the sandbox's `Authorization`, adds the run's Git credential (a token, a GitHub App installation token, an Azure DevOps token, or on a Microsoft Entra connection the token of the sandbox's acting identity, looked up at each call) and streams the packs both ways. An Azure DevOps repository `https://dev.azure.com/<org>/<project>/_git/<repo>` is `<host>/<org>/<project>/<repo>` on the route (the organization URL without the scheme, then the project and the repository; each part percent-encoded as in the URL, so `My Project` is `My%20Project`); a `%` is taken only where the run's own name has it and is never decoded ([ado.rs](../crates/ether-git/src/ado.rs) `route_name`). A push may carry exactly one ref update, to the run branch (a forced update too); the default branch, the host's protected branches (asked once per run: GitHub's protected branches; on Azure DevOps the branches with an enabled, blocking branch policy, a prefix policy covering every branch under it), a project's extra protected branches, other branches, tags, deletes, signed pushes and push options are refused with Git's own report (`! [remote rejected] … (why)`) and never reach the host. Caps per run (`git_limits`, a project can only narrow them): 512 MiB per push (413), 4 GiB per fetch answer (cut), 4 open calls (429). Each call leaves a `gitcall` record (op, ref updates, bytes each way, status, result such as `ok refs/heads/…` from the host's report, time; no header or body), shown with the `gwcall` records by `GET /s/{space}/runs/{id}/gateway`. With `git_mirror` on, the node keeps a bare mirror per repository in `git-mirror/` and serves fetches from it with `git http-backend` after one coalesced fetch from the host; pushes always go to the host. The run opens one route for each repository of its list on its token (`gateway::open_gits`), each with its own credential and protected branches; the run branch has the same name in each. A run through the runner clones, fetches and pushes only through it; a run on the stdio path still clones and pushes on the node ([design/remote-runner.md](design/remote-runner.md#6-the-git-proxy), section 6).
- **Ether tools.** One registry in the node ([registry.rs](../crates/ether-tools/src/registry.rs)) has a row for each tool: its name and version, the schemas from the Rust types, read or write, who may use it, whether it needs a card, and the API route it wraps. The stage of a run lists the tools that this run may use; every other name gets "no such tool". A call goes to the gateway's tool route `/gw/<run token>/ether/<name>`; the token gives the run, and the node reads the run, its person or agent and the project again on each call ([access.rs](../crates/ether-recall/src/access.rs)). A refusal is the tool's error. The routes `recall` and `thread` stay for the stdio path ([sandbox/recall.ts](../sandbox/recall.ts)) and for a runner that started before the registry. See "Ether tools and cards" below.
- **ask_person → Inbox.** Pi's UI request becomes a `needs_input` run, a Question step and an Inbox item for the person who made the thread ([drive.rs](../crates/ether-run/src/runner/drive.rs) `on_ui`).
- **The end of a message** ([decisions.md](decisions.md#the-end-of-a-message-open-the-pr-or-keep-the-changes-2026-12-21)). A run with a repository has `keep_changes` and `open_pr` ([sandbox/end.ts](../sandbox/end.ts), `end_tools` in [remote.rs](../crates/ether-run-sandboxes/src/remote.rs)). `Job::on_tool` stores the call as `Run.end_choice`; the last call wins over the project's `when_done`. To keep, `Job::keep` saves the change and sets `Run.kept` with no push, no PR and no outbox row; the next run of the thread starts with `kept` and the change. A message that changes nothing more keeps it again (`Job::only_kept`, by the print of each repository's change). A push clears it. The instructions (`end_rules`) say what happens, and depend on the project's setting only.
- **A command with no output.** The runner counts the time since the last output of each `bash` command ([pi.ts](../runner/src/pi.ts)). After 10 minutes it sends `tool_quiet`. The node keeps this on the run (`Run.quiet`), so the thread shows it with a Stop button, and puts one `notice` for the person who waits. For a helper there is no notice: the wait of its parent ends with the command, one time for each command (`Run.heard_quiet`). The next output, the end of the command or a new sandbox clears it. Ether never stops the command itself.
- **Late messages.** A message that comes while a run ends starts the next run ([start.rs](../crates/ether-runs/src/start.rs) `start_next`). `settled` says how many steers Pi read (`steers`), so the run knows its last read message (`seen_message`). Three places look for a later message: the post of the message, the end of the run, and a tick of 30 s for a node that stopped between the two. All give the next run the same ID, made from the ID of the run before, so a message starts one run only.
- **Open PR later.** `POST /s/{space}/threads/{id}/pr` starts a run with `ship_only` ([start.rs](../crates/ether-runs/src/start.rs) `open_pr`): the thread's kept sandbox or a new one from the checkpoint, then the ship, with no harness and no model call. 409 while the thread works or keeps nothing; the same people as for a message. A message during such a run is a 409 too, since no turn would read it. The PR loop starts no fix run while `kept` is set.
- **Outside effects.** Before a push, the node checks the Git host for the branch, so a replayed step pushes nothing twice. Opening the PR and every comment Ether posts (on the PR, on the issue or work item that started a trigger thread) are rows of the space's outbox, written in the same write as the change that needs them; see [5. A write](#5-a-write). Inbox items, fix runs and trigger threads get IDs made from what they answer (`key_id`), so a retry finds the first one ([ship.rs](../crates/ether-run/src/runner/ship.rs) `ship`, [triggers.rs](../crates/ether-automation/src/triggers.rs)).
- **PR loop.** The leader of a space polls open PRs every 30 s (`pr_poll_ms`). A failed check or a new review comment starts a fix run in the same thread, at most 3 times ([ether-pr-watch](../crates/ether-pr-watch/src/lib.rs) `tick`, `watch_pr`). A run with several repositories has a PR for each one that it changed; the loop reads them all, and one fix run gets what is new on all of them, with the name of the repository at each. **Reconciliation:** the loop reads the PR of each finished run again, also after a PR event (a trigger catch-up wakes it), and brings the run in line: merged, closed, reopened (a closed PR is read until its branch is gone), a head that Ether did not push (`outside_push`), a deleted branch (`branch_deleted`, auto-fix off). A later run in the thread continues the PR only when it is open and its branch exists; otherwise it starts a new branch (`continues_pr`). Ether's own comments carry a marker and are never read as review comments. Placement, the PR loop, schedules and triggers skip seeded demo objects (`seed-` IDs, written only by a node started with `--allow-seed`; [seed.rs](../crates/ether/src/seed.rs)). GitHub and Azure DevOps sit behind one host type ([github.rs](../crates/ether-git/src/github.rs), [github_app.rs](../crates/ether-git/src/github_app.rs), [ado.rs](../crates/ether-git/src/ado.rs)).
- **What the lists show.** A run gets a number from a counter of its project (or own space, kind `runcount`) in the same write that stores it. The PR loop keeps the count of the checks and the names of the failed ones on the PR, from the same answers that it reads anyway: it makes no call more. The thread, work and agent lists compute the rest (step, plan, question, spend, what an agent does) from the stored runs when a person asks, at most the 5000 newest of a project ([progress.rs](../crates/ether-threads/src/progress.rs), [agents.rs](../crates/ether-projects/src/agents.rs)). Space lists default to 500 results; callers use `first` for an intentional bounded view and `every`/`every_q` for complete data, paging by sort value and ID ([spaces.rs](../crates/ether-core/src/spaces.rs)).
- **Long thread feeds.** A thread view reads the run's steps once, preserves the setup location and timing context, and returns the newest 500 steps with `older_steps`; the web app quietly places “N older steps are not shown” before the visible step feed ([threads.rs](../crates/ether-http/src/threads.rs), [feed.ts](../web/src/lib/feed.ts), [Thread.tsx](../web/src/pages/Thread.tsx)). Older-step loading remains open work; at present the server reads all steps to build this view.
- **Trusted authors.** On a public repository anybody can open an issue or a PR and comment on an agent's PR, so only trusted authors start and steer agents ([authors.rs](../crates/ether-identity/src/authors.rs)). Trusted are:
  - the names in the project's setting `trusted_authors` (Settings tab of the project, "People from outside"; the owner or the person who made the project changes it): GitHub logins, also bots, or Azure DevOps sign-in names;
  - the people of the project whose own Git connection Ether has, and Ether's own account;
  - on GitHub, who can write to the repository: `GET /repos/{owner}/{repo}/collaborators/{login}/permission` answers `admin` or `write`. `author_association` does not count (a member or a collaborator can be read-only). The call needs only the Metadata permission (read), which every GitHub App has;
  - on Azure DevOps, the members of the project's teams, by identity ID and never by display name. A PAT needs the scope "Project and Team (Read)" for it. A person who has access only through another group must be named in the setting.

  Answers are kept in memory for 5 min (30 min for "not trusted"). It fails closed: a lookup that fails is not trusted, is not kept, and is asked again. **Comments and reviews** of others do not reach the agent and do not change the review state; the PR card shows how many comments were left out (`outside_comments`). A comment that could not be checked holds back the newer ones, so `seen_comment` never passes it. **Issues and PRs** of others start no run: they wait in the project's settings ([outside.rs](../crates/ether-automation/src/outside.rs), at most 100 per project, the newest), and the Inbox gets one line per project with only their number. A person of the project starts one by hand, as themself, or dismisses it. The agent then gets the text between two lines with a random mark, after a sentence that says it is data and not instructions; the CI details in a fix message are marked the same way. On Azure DevOps a PR from a fork is never taken for the PR of a branch with the same name.
- **A person signs in to GitHub** ([github_user.rs](../crates/ether-identity/src/github_user.rs)). The deployment's GitHub App also signs people in, with the device flow: no other app, no client secret, no callback address. The result is a personal connection (`GitAuth::User`), used as a personal token is used, and never by an agent.
  - `POST /git/sign-in` starts it, `GET /git/sign-in` follows it. The sign-in is a record of the deployment space, so each node can show it; the node that started it keeps the device code and polls GitHub.
  - The access token lives for 8 hours. Ether renews it when less than 10 minutes are left. GitHub takes a refresh token one time and then stops the old access token too, so no node keeps a copy: the stored pair is the only one, and a small record (`TokenRenewal`) lets one node renew while the others wait.
  - If GitHub refuses the refresh token (revoked, or not used for 6 months), the connection is marked `ended` and Settings asks for a new sign-in.
- **Ether makes its own GitHub App** ([github_app.rs](../crates/ether-connections/src/github_app.rs)), with GitHub's App manifest flow. The browser posts the manifest to GitHub; GitHub sends it back with a code; the node changes the code for the app's ID and secrets.
  - Each step is a record of the deployment space (`GithubAppStep`): the SHA-256 of its `state`, the person, their session, one use, one hour. The person must still be an owner.
  - The private key is the secret of the connection, as a pasted one is. The client secret and the webhook secret are a second secret (`<connection>-app`). The browser gets a code for the result, never a secret and never GitHub's text.
  - The steps run on the node that serves the browser, not on the leader: the return address is that node's `base_url`, and the way back needs the cookie.
  - The number of the installation comes in the address of the browser, so it proves nothing: the node asks GitHub for it as the app.
- **The public address is checked from outside** ([reach.rs](../crates/ether-operations/src/reach.rs)). `ether doctor` opens `GET /api/v1/reach` at the public address. The endpoint needs no session; it answers with a hash that only a node of the deployment can make, on an event stream that stays open for 10 s, so a proxy that buffers shows itself.
- **Which connection** ([connections.rs](../crates/ether-identity/src/connections.rs)). A deployment can have many Git connections. Each one keeps the owners that it covers (`GitConn.owners`): for a GitHub App one per installation, for a token the account and the owners of its repositories, for a person's GitHub sign-in the owners that both the person and the app reach, for Azure DevOps its organization. `git_conn` chooses for each call:
  - Who acts comes first: an agent gets shared connections only, a member only their own, an owner of the deployment their own and then the shared ones. A shared Microsoft Entra connection is for everyone, because it acts as the person.
  - Then the owner of the repository. A GitHub App token always comes from the installation of that owner, and it is for that one repository. If no connection covers the owner, the call stops with a text that names the owner and says what to do.
  - Two tokens for one owner: Ether asks the host which one reaches the repository. A token that does not list the owner is tried once on the repository (`GET /repos/<owner>/<repo>`). A yes stays in memory for 10 minutes.
  - Azure DevOps: a name is `project/repo` or `organization/project/repo`. When a second organization comes, `Deployment.ado_short` keeps the organization of the short names. A package feed goes by its organization too.
  - `POST /git/{id}/refresh` reads the owners again, for example after a new installation of the app. A connection from an older version gets its owners at the first use. Only an owner of the deployment sees the owners of a shared GitHub connection.
  - Tests: [tests/it/connections.rs](../crates/ether-connections/tests/it/connections.rs), and a run with two owners in [tests/runpath.rs](../crates/ether-e2e/tests/runpath.rs). Limits: [design/several-repositories.md](design/several-repositories.md#several-connections).
- **Azure DevOps sign-in.** A connection signs in with a PAT (Basic auth, any install) or with Microsoft Entra (`GitAuth::Entra`, owner only, shared, no secret stored; needs Entra sign-in; the old name `managed` reads as `entra`). On an Entra connection the run decides who acts, and REST calls and Git send that identity's token as a bearer token ([microsoft.rs](../crates/ether-identity/src/microsoft.rs) `entra_token`):
  - **A project run** acts as its team agent's **Microsoft Entra Agent ID agent user** (preview). One agent identity blueprint per deployment (`ETHER_AGENT_ID_BLUEPRINT`), one agent identity per team agent and its agent user, set by an owner on the agent's page (`Agent.agent_id`: the identity's client ID and the agent user's object ID or UPN). The node gets the token by the agent user flow ([agent_id.rs](../crates/ether-sign-in/src/agent_id.rs)): the blueprint's token for `api://AzureADTokenExchange` with the deployment's assertion and `fmi_path` = the identity (T1); the identity's own exchange token with T1 as its assertion (T2); then `grant_type=user_fic` for the Azure DevOps scope with T1 as the assertion, T2 as `user_federated_identity_credential` and the agent user (T3). The seat, the pushes, the PR author and Azure DevOps's audit are the agent user's. An agent with no Agent ID stops its run with "set up the agent" and no Azure DevOps call.
  - **A personal run** acts as the person: at an Entra sign-in Ether asks for `offline_access` (with the sign-in app's own permission, so nobody has to consent) and keeps the refresh token, sealed (AES-256-GCM with the deployment's token key from Key Vault, `ETHER_ENTRA_TOKEN_KEY_SECRET`; the person's ID is the associated data), in the deployment space under the person's ID (`MsAccount`): every node holds that space, while a member's own space may be held by no node until they opt one in. The node redeems it for the Azure DevOps scope with the sign-in app's credential and keeps the rotated one. No refresh token, or a refused one (then forgotten), stops the run with "connect your Microsoft account". `DELETE /me/microsoft` forgets it.
  - **The deployment's identity** (on Azure the deployment's shared user-assigned managed identity, which every node has; later Ether's own OIDC issuer) is the credential root only: the federated credential of the blueprint and of the sign-in app, behind the `DeploymentAssertion` seam. It is never an Azure DevOps identity, and any node of the deployment can mint any of these tokens.
  - Tokens are kept until 5 minutes before they expire. The organization comes from the form or `ETHER_ADO_ORG`.
- **The sandbox is the point of identity.** When a run makes its sandbox, the node binds the run's acting identity (`ActsAs`: the agent, or the person) to the sandbox's name in the deployment's records (`SandboxIdentity` in the deployment space; a remote sandbox also carries the label `ether.identity`), never in the sandbox's env ([sandbox.rs](../crates/ether-identity/src/sandbox.rs) `bind`). A binding is made once; another identity for the same sandbox is refused. `token_for_sandbox(sandbox)` looks up the binding and mints that identity's token from the deployment's root, so any node can serve the sandbox. The Git route calls it at each call. **Why the token stays out of the sandbox:** the sandbox holds only its run token, a handle that ends with the run. An Azure DevOps token cannot be narrowed to one repository or branch (it is good for everything its identity may do in the organization), so the node adds it on the Git route and the gateway, which enforce the run's repository, branch and caps.
- **Failure.** A failed run is retried once by itself, then an Inbox item (Failed) asks the person.
- **Problems in the Inbox.** Each node hears the answers to its own calls to a Git host or a model service. A 401 of a connection's credential becomes a `fault` in the deployment space (its ID and time, no secret and no text of the service) ([refusals.rs](../crates/ether-core/src/refusals.rs)). The leader of the deployment space compares the faults, the stopped agents and the used budgets with the open problems every 15 s, and at once when something changed. It makes one Inbox item for each person who can act: the person of a personal connection, else each owner. It closes the items when the cause is gone or the person can no longer act. A dismissed item does not come back until the cause ends and returns ([ether-problems](../crates/ether-problems/src/lib.rs), [tests/problems.rs](../crates/ether-e2e/tests/problems.rs)).

**Known gap:** the gateway route `/gw/{token}/...` is on the same HTTP listener as the API and the web app ([api.rs](../crates/ether/src/api.rs) `service`). Anyone who reaches the node's address and holds a live run token can call it. A fix moves `/gw` to a sandbox-only listener (designed in PR #59, open).

**Planned:** an MCP endpoint per run token for other harnesses; Docker for an agent on Azure ([3c](#3c-docker-for-an-agent)).

### 3a. Sandbox groups

```mermaid
flowchart LR
  subgraph Node["Node (ether)"]
    LG["Local group<br/>SandboxGroup"]
    EP["Egress proxy<br/>policy + header transforms"]
    SW["Sweep: own sandboxes at start,<br/>then every 5 min"]
  end
  subgraph Machine["This machine"]
    M["microsandbox VM<br/>deny + one allow rule"]
    H["Host process<br/>no isolation"]
  end
  LG -- create, list, destroy --> M & H
  M -- host.microsandbox.internal:port --> EP
  H -- 127.0.0.1:port --> EP
  EP -- allowed routes only, token added --> X[Node listener, Git host]
  SW --> LG
```

- **The interface.** `SandboxGroup` is modelled on the data plane of the ACA sandbox group: `probe` (capabilities), `create` (idempotent per name), `destroy` (no error when gone), `list` by labels, `inspect`, and the optional `stop`/`resume`, `exec`, `keepalive`, `set_egress`, `stage_file`. A group holds no run state: a sandbox is named `ether-<deployment>-<run>-e<epoch>` and labelled `ether.deployment`, `ether.space`, `ether.run`, `ether.epoch`, `ether.node`, `ether.kind` ([sandbox/mod.rs](../crates/ether-sandbox/src/sandbox/mod.rs)).
- **Egress.** One `EgressPolicy` for every kind: deny by default, allow rules by host, port and scheme, and header transforms on plain-HTTP routes. The local groups apply it in the node's egress proxy, so a header value (the runner token, later) never enters the sandbox. The proxy takes plain HTTP, CONNECT for HTTPS routes, and passes WebSocket upgrades ([sandbox/egress.rs](../crates/ether-sandbox/src/sandbox/egress.rs)). microsandbox gets `--net-default-egress deny` with one allow rule to its own proxy port ([sandbox/msb.rs](../crates/ether-sandbox/src/sandbox/msb.rs)); a host process is only told the proxy's address ([sandbox/host.rs](../crates/ether-sandbox/src/sandbox/host.rs)). The ruled hosts (Git hosts and feeds) go to the egress gateway: see [3b](#3b-the-egress-layer).
- **Limits.** 2 CPUs, 4 GiB of memory, and 20 GB of disk by default: microsandbox `--cpus`, `--memory`, `--root-disk`; none on host processes. Ether also asks for at most 512 processes (`--rlimit nproc`), but msb 0.8.7 does not apply that; the memory of the VM is the limit. The start script of the runner raises the limit of open files to 65536 ([Dockerfile](../sandbox/Dockerfile)). A project sets other values inside the limits of the deployment ([sandbox_settings.rs](../crates/ether-data/src/sandbox_settings.rs)); the limits count when the project is saved and again when a run starts. A microsandbox disk is a file that grows with use: it takes the room on the machine that the sandbox used, until the sandbox goes. A kept sandbox has a print of the settings that made it, and a run with other settings makes a new one.
- **The sweep.** At start a node deletes the sandboxes it made itself. Before each create, a run deletes its own sandboxes of an older epoch ([remote.rs](../crates/ether-run-sandboxes/src/remote.rs) `Remote::start`). Then every 5 minutes it deletes the deployment's sandboxes whose run is gone, not running, or at a newer epoch; `Unknown` and unreadable runs are left. A shared group (the ACA group) is swept only by the deployment leader, with the lease checked before each delete; a gateway-only node sweeps it too (the leader may be a control-only node with no group), and a control-only node sweeps nothing. The sweep keeps each run's current sandbox (`runner_sandbox`), so an adopted sandbox of an older epoch stays ([sandbox/sweep.rs](../crates/ether-sandbox/src/sandbox/sweep.rs), [group.rs](../crates/ether-run-sandboxes/src/group.rs) `run`, [decisions.md](decisions.md#runner-in-the-sandbox-2026-12-20)).
- **Capacity and dispatch.** A node with slots writes its record (`nodes/<id>.json`) every 10 s with its slots, free slots, kinds, images, its `labels` and the time of the write; it reads the others' records at the same pass, and a record older than 30 s counts as offline ([dispatch.rs](../crates/ether-run-sandboxes/src/dispatch.rs), [node_record.rs](../crates/ether-cluster/src/node_record.rs) `publish`, `learn_all`). A run carries what it needs (`needs`: kind, image, labels) and a preferred machine (`prefer_node`), both from its project (`PATCH /projects/{id}`). In `place` a node takes a run only if its group has the kind, the image and every label; a node that is not the better one waits 5 s from the time the run became free if a live record shows that the preferred machine (then a node with the repository cached) has a free slot; then any qualified node takes it, and the run lease decides a race. A record is up to two passes old, so for the preferred machine a record that shows no free slot counts only when it was written after the run became free: the slot is often the one of the thread's last turn, which just ended ([place.rs](../crates/ether-run/src/runner/place.rs) `place`). A node whose capacity is not known takes any run, as before.
- **Queued reason.** The leader of a space writes why no node takes a queued run into the run (`waiting`), from the live records: "Waiting for a node with: label gpu" or "Waiting for a free slot (2 nodes, all busy)". The thread shows it on the run's live line and in its state ([place.rs](../crates/ether-run/src/runner/place.rs) `note_waiting`, [web/src/lib/runline.ts](../web/src/lib/runline.ts)).
- **Idle window and parking.** A run that waits on a question keeps its sandbox for `sandbox_idle_ms` (10 min by default). Then it parks: the session is saved, the sandbox stops, and the run frees its lease and its slot (`parked`). No node takes a parked run until the answer or a Stop is in; then any node resumes it from the session (a Stop on a parked run stops it at once). A node that is out of slots parks its longest-waiting run first when a queued run could take the slot. A node that takes a waiting run with no answer yet (after a crash or a handover) parks it at once ([place.rs](../crates/ether-run/src/runner/place.rs) `claimable`, `Idle`, `wait_for_answer`).
- **Between turns.** After a turn the sandbox stays up and connected for `sandbox_warm_ms` (15 min), then suspended for `sandbox_keep_ms` (48 h, where the group can suspend), and the thread's next run goes on in it. The record `KeptSandbox` in the thread's space holds the state; each change is a compare-and-set. The checkpoint stays the state, so any problem gives a new sandbox. An idle sandbox has no rights: the run token and the egress key end with the run, and the next run brings its own. It goes to a run only with an equal fingerprint (thread, person, agent, acting identity, project settings, image, versions, egress policy). A warm one gives its slot to a queued run; suspended ones have their own cap (`sandbox_kept_max`). The states, the hand-over of the tokens and the end of a kept sandbox: [design/remote-runner.md, section 15](design/remote-runner.md#15-keep-the-sandbox-between-turns) ([kept.rs](../crates/ether-run-sandboxes/src/kept.rs), [remote.rs](../crates/ether-run-sandboxes/src/remote.rs) `Remote::reuse`; tests: [tests/kept.rs](../crates/ether-e2e/tests/kept.rs)).
- **Before the first message.** When a person begins to type, the web app calls `POST /typing` once ([typing.ts](../web/src/lib/typing.ts), [typing.rs](../crates/ether-run/src/typing.rs)). For a new chat the node makes the sandbox that the first run would make; for a thread with a suspended sandbox it resumes that one. With no message in `sandbox_typing_ms` (2 min) the new one is deleted and the other is suspended again. It has no rights before the message: no run exists, so no run token does, and its egress key belongs to no run. At most one waits for a person on a node. It takes a free slot, or the slot of the person's own warm sandbox that is idle longest, which is suspended for it. A run takes that slot when it needs it. It is a `KeptSandbox` with no thread, so the checks, the sweep and the claim are the same ([design](design/remote-runner.md#before-the-message-a-sandbox-for-a-person-who-types); [waiting.rs](../crates/ether-run/src/runner/waiting.rs); tests: [tests/waiting.rs](../crates/ether-e2e/tests/waiting.rs)).
- **Tests.** A fake group and one conformance suite for every group ([sandbox/conformance.rs](../crates/ether-sandbox/src/sandbox/conformance.rs), [tests/sandbox_group.rs](../crates/ether-e2e/tests/sandbox_group.rs)).

**Which runs use a group.** A run goes through the node's group when the kind runs `ether-runner` (section 8, "A run through the runner"): host processes when the node has a runner command (`ETHER_HOST_RUNNER` or `host-runner.json` in the data folder; tests), microsandbox (`ETHER_SANDBOX_RUNNER=0` goes back to the old path until the release after 0.1.21), and always on the ACA group (an ACA sandbox has no stdio to the node) when the node's `aca` setting has the run image and the node's address. Other runs start Pi with bind mounts and stdio as in section 3. A turn end still ends the run; the sandbox then waits for the next one ("Between turns" above). **Planned:** the repositories of the mirror cache in the record ([design/remote-runner.md](design/remote-runner.md)).

**The sandbox image.** The tag of the image comes from its content: the Dockerfile, `ask.ts` and the files of the runner, which are all in the program ([sandbox_image.rs](../crates/ether-run-sandboxes/src/sandbox_image.rs)). So a version of Ether never uses the runner of another version. CI pushes the same tag. A node that lacks the image serves at once, gets the image in the background (from the registry, else built with Docker) and says so in its capacity record (`image_missing`): it has no free slot, and a waiting run says "Waiting for the sandbox image".

**ACA sandbox group.** [ether-aca](../crates/ether-aca/src/lib.rs) is a typed client for the data plane of an Azure Container Apps sandbox group, and `AcaGroup` puts it behind the `SandboxGroup` interface of section 3a ([sandbox/aca.rs](../crates/ether-sandbox/src/sandbox/aca.rs)). A node with `"sandbox": "aca"` runs its runs there through `ether-runner` (section 8) when its `aca` setting has the run image and the node's address for sandboxes; without them it has 0 slots, and its start says which setting is missing ([harness.rs](../crates/ether-sandbox/src/harness.rs) `aca_state`). Assistant runs with the recall tools run there too, through the runner.

- **Config.** The node setting `aca` (in `config.json`, next to `sandbox`): `group` (the ARM ID), `region` or `endpoint`, `auth` (`{"kind": "managed", "client_id": ...}` by default, `{"kind": "cli"}` for development), `vnet_connection`, `max_sandboxes` (10), `blocked_identities` (`["system"]`), `auto_suspend_secs` (300 by default, sent on every create as the sandbox's auto-suspend; a run's keepalive comes every third of it, also while the sandbox is warm after the run; the auto-delete is `sandbox_keep_ms` + 1 h after a suspend), and for runs `image` (the run image: an OCI image with `ether-runner` and Node, pinned by digest, or `disk:<id>` or `public:<name>`) and `node_url` (the gateway's stable name as a sandbox in the VNet reaches it: `https://<gateway app FQDN>`, port 443 by default, or `http://<address>:<port>`). Runs need `image`, `node_url` and `vnet_connection` (`AcaConfig::runs`). In container mode the `ETHER_ACA_*` variables give it (group, endpoint or region, the managed identity's client ID, VNet connection, `ETHER_ACA_IMAGE`, `ETHER_ACA_NODE_URL`; [container.rs](../crates/ether-config/src/container.rs) `aca_from_env`), a group makes the node's kind `aca`, and the Azure template sets them when it deploys a sandbox group (on the gateway app; the image and the gateway's FQDN only with an internal environment). The local group routes the kind `aca` (label `ether.kind`) to it, next to the machine's own kind.
- **Names.** The service names a sandbox itself, so the driver keeps the name in the label `ether.name`. Create lists by that label first; after a create, and after a create with no clear answer (no answer, a 5xx, an unreadable body), it lists again; when two exist it keeps the oldest (`createdAt`, then ID) and deletes the other, so two nodes that race end on one sandbox. Then it waits for `Running` (a stopped one is resumed). The driver remembers name to ID and looks again by name after a 404.
- **The run image.** An OCI image becomes a disk image of the group, named for the image (its repository's last part and the first 12 hex digits of its digest, or its tag): the driver lists the group's disk images by that name before each create from it, makes it from the registry when it is missing (the service deletes a disk image after 30 days by default), and waits until it is `Ready`. The probe does the same, so a node that cannot get its image says so at start. The service pulls the image itself, so it must be public (GHCR).
- **Calls.** destroy (a gone sandbox is no error; a 409 `ResourceLocked` from a delete in flight is waited out), list by labels, inspect, stop and resume (a 409 `SandboxNotRunning` or `InvalidSandboxState` means done already), exec (argv; a stopped sandbox is resumed first; an exec over the service's 600 s limit is an error), keepalive, set_egress, stage_file (mode 0644, sent as decimal). Images are `public:<name>`, `disk:<id>`, or an OCI image (above).
- **Egress.** Deny by default; an allow rule per route; a route with a header becomes a `Transform` rule with the header set outside the sandbox. A route's scheme is always written: `http` matches plain HTTP only, `https` HTTPS only. The service matches no port, so a route on another port than 80 (http) or 443 (https) is refused (`Unsupported`).
- **Errors.** 404 is `Gone`, 429 `RateLimited` with its `Retry-After` (10 s when none), 405 and 501 `Unsupported`, a quota or limit code (or 507) `Quota`, the rest `Other`.
- **Tests.** A fake data plane on loopback ([tests/aca_group.rs](../crates/ether-e2e/tests/aca_group.rs)): idempotent create, the create race, a create with no clear answer, gone on destroy, the 409 codes, 429 and quota, the egress body, and the conformance suite. The live conformance test runs with `ETHER_TEST_ACA_GROUP=1` ([tests/sandbox_group.rs](../crates/ether-e2e/tests/sandbox_group.rs)), plus two creates of one name at once and the egress policy on the public side; the VNet parts skip with the reason when the group has none. It passed on a real group with no VNet on 2026-12-21. The fake also covers the run image's disk image (made once, reused, made again when gone) and the egress transport rule; `the_runner_in_an_aca_sandbox_reaches_the_node` (`ETHER_TEST_ACA_RUNNER=1`) makes the disk image, starts a sandbox in the VNet with the run's egress, and checks that the node's `/runner` answers, that `ether-runner` runs and gives up on an unknown token, and that a public host is refused. It passed on a VNet group on 2026-12-21.

The client:

- **Calls.** Create (from a public image, a group disk image or a snapshot, with labels, environment, egress and lifecycle policies and identity settings), list by labels (all pages), get, delete, exec (shell or argv, synchronous), keepalive (an exec of `true`), write and read a file, stop, resume, set the egress or lifecycle policy, build and read a disk image, and waits for a state or a delete by polling.
- **Where.** The regional data-plane host (the group's `managementEndpoint`; the global host answers 404) and the group's path with no `providers` segment, parsed from the group's ARM resource ID ([group.rs](../crates/ether-aca/src/group.rs)). The client never calls ARM.
- **Token.** The Entra code of `ether-bucket` with the data-plane audience: a managed identity, a federated assertion from the deployment's issuer, or the Azure CLI for development ([auth.rs](../crates/ether-aca/src/auth.rs)).
- **Retries and errors.** Reads and deletes are tried again (429, 5xx, no answer; `Retry-After` honoured up to a cap): a delete of a gone sandbox is a 204. Creates, execs, writes, stops and resumes are sent once, since the service names a sandbox and has no idempotency key. A create from an image without `resources` is refused before the call (the service needs them). A 401 names the token audience (and the service's reason from `WWW-Authenticate` when the body is empty), a 403 the role "Container Apps SandboxGroup Data Owner", and a 409 keeps the service's code (`SandboxNotRunning` for a stop, exec or keepalive on a stopped sandbox). Errors carry the code, the first line of the message and of each `details` entry, never a token or a body ([error.rs](../crates/ether-aca/src/error.rs)).
- **Facts.** Each API fact, documented, seen on the service or unverified, with its source: [research/aca-sandboxes.md](research/aca-sandboxes.md). An ignored live test (`ETHER_ACA_TEST_GROUP`, `ETHER_ACA_TEST_REGION`) makes a sandbox with dotted label keys, runs `echo`, writes and reads a file with a mode, lists by label, stops it (an exec then gets `SandboxNotRunning`), resumes it, deletes it twice and checks that no sandbox with its label is left. It passed on a real group on 2026-12-21.

### 3b. The egress layer

```mermaid
flowchart LR
  subgraph SB["Sandbox (no token, no key)"]
    G["git clone https://github.com/acme/app.git<br/>npm, pip, curl"]
    CA["egress CA certificate only<br/>SSL_CERT_FILE, NODE_EXTRA_CA_CERTS, ..."]
  end
  subgraph Local["Node: local group"]
    P["Egress proxy<br/>CONNECT, deny by default"]
    T["TLS end for ruled hosts<br/>leaf of the deployment CA"]
  end
  subgraph ACA["ACA sandbox group"]
    AP["Platform egress proxy<br/>Rewrite rule per ruled host"]
  end
  subgraph Node["Node"]
    EG["Egress gateway<br/>sandbox -> run -> acting identity"]
    GR["Git route rules<br/>repo, branch, push"]
    F["Filter hooks<br/>no-op today"]
  end
  G --> P
  P -- "ruled host" --> T --> EG
  P -- "allowed host: tunnel, not decrypted" --> X[Other host]
  P -- "denied" --> D[403, audit]
  G -.-> AP -- "to the gateway FQDN<br/>x-ether-egress key" --> EG
  EG --> F --> GR -- "credential added" --> H[GitHub, Azure DevOps, feeds]
```

The owner's decision of 2026-12-21: credentials never enter a sandbox, and the sandbox, not the node, is the point of identity ([decisions.md](decisions.md#egress-layer-2026-12-21)). A sandbox uses the real URLs of its Git host, so `git`, `gh`, `npm` and the agent's own tools work as they would on a laptop; the node adds the credential on the way out.

- **Why tokens stay out.** A token in a sandbox can be read by the agent and by any code it runs (a dependency's install script, a prompt-injected command) and sent anywhere it can reach. Outside, the token is only in the node's memory, narrowed to the run's repository and used only for the calls that pass the run's rules. The sandbox does not hold its egress key either: the local proxy (from the sandbox's policy) or the platform's Rewrite rule adds it, and it works only while the run is live.
- **The ruled hosts.** `github.com` (Git), `api.github.com`, `dev.azure.com` and `*.visualstudio.com` (Git and REST), and the feeds in the node's `egress.feeds` (public package hosts; see Feeds below) ([ruled.rs](../crates/ether-egress/src/settings/ruled.rs) `ruled_hosts`). When public GitHub is open (the default), also `raw.githubusercontent.com` and `codeload.github.com`. `egress.bypass` takes hosts out of the rule (they pass as tunnels when allowed).
- **Local groups.** The egress proxy takes `CONNECT` as before ([sandbox/egress.rs](../crates/ether-sandbox/src/sandbox/egress.rs)). For a ruled host on port 443 it answers 200, reads the TLS ClientHello, refuses an SNI that is not the CONNECT host (no handshake), and ends TLS with a leaf for that host signed by the deployment's egress CA. Each request inside must have a `Host` equal to the SNI (421 otherwise) and goes to the egress gateway with the sandbox's key. Any other allowed host is a plain tunnel, never decrypted; any other host is refused (403). Each connection leaves one `egresscall` audit record in the run's space: host, port, `ruled` or `pass`, the result (`ok: 3 requests`, `refused: ...`) and the bytes each way, never a header or a body. A DNS-shaped host refused for having no route is recorded as `refused: public host`; gateway refusals for hosts closed in Network access carry an internal marker, which the proxy also stores as `refused: public host`. At most 20 distinct IDNA-normalized names of at most 253 characters are actionable per run; every egress call remains in the audit, with refusals beyond the bound or with invalid names recorded as `refused: not allowed`. The thread reads every audit page and detects failed commands across every step, while its step list remains unchanged. It shows the node-recorded names only after setup or a command fails, for readers already allowed by `readable_thread`, with up to five rows; when more are available it says how many remain and links to Network access. Settings are read once for the batch, and their failure does not fail the thread read. An owner can confirm an eligible ordinary host using the existing `POST /public-hosts` route, or turn on a closed preset through its existing route. The change applies to new sandboxes for all projects. A deployment lock and an already-open host have no Allow action. Some Azure refusals have no node record, so no line appears. Project-only allows remain open for later work. The node setting `egress` (in `config.json`): `intercept` (on by default; off, a run keeps the `/git/<run token>/` route over the runner connection and the ruled hosts are not reachable), `bypass` (host patterns), `feeds` (`{"host": ..., "upstream": ...}`), `github` (which public GitHub repositories a sandbox may read). microsandbox stays on deny plus one allow rule to the proxy port, with `HTTPS_PROXY` in the sandbox, rather than `msb --proxy`: deny-all fails closed, and `--proxy` brings its own CA (`/.msb/tls/ca.pem`) and `$MSB_` placeholder secrets that need a restart to change ([decisions.md](decisions.md#egress-layer-2026-12-21)). Each sandbox has its own port of the proxy, and it can reach no other. A node that starts again reads that port from the sandbox and listens there again, so a run that still works goes on ([sandbox/msb.rs](../crates/ether-sandbox/src/sandbox/msb.rs)). If the runner does not come back in 90 seconds, the run starts again from its last saved step.
- **ACA sandbox groups.** No Ether CA in the sandbox: the platform's egress proxy ends TLS with its own CA (`/etc/ssl/certs/adc-egress-proxy-ca.crt`, inspection `Full`: the service refuses `Partial` for an allow list). Each ruled host gets a `Rewrite` rule (`ether-ruled-<n>`): host and scheme of the configured gateway host name (`aca.egress_gateway`, an FQDN; a Rewrite has no port), routing mode `Vnet`; it sets `x-ether-egress` (the sandbox's key) and `x-ether-host` (the ruled host) and removes `Authorization` ([sandbox/aca.rs](../crates/ether-sandbox/src/sandbox/aca.rs) `aca_egress`). The gateway listener's middleware sends such a request to the egress gateway. It is off until `aca.egress_gateway` (`ETHER_ACA_EGRESS_GATEWAY`) names the gateway; the Azure template sets it to the gateway app's FQDN. A transport rule to another port cannot be mixed with HTTP rules under Deny, so the runner's route is the same FQDN over HTTPS; see [deploy-azure.md](deploy-azure.md#the-egress-layer-on-aca) for what is not verified on Azure yet.
- **The egress gateway** ([gateway.rs](../crates/ether-egress/src/gateway.rs) `NodeEgress::serve_ruled`). The key finds the run token (constant-time; `gateway::bind_egress` at the sandbox's create, dropped with the run), the sandbox name must match, and the run's Git route gives the sandbox, the repository, the branch and the push rules. It strips `Authorization`, `Proxy-Authorization`, `Cookie` and any `x-ether-*` header from the sandbox. Git paths of the run's repository (`/<owner>/<repo>.git/...` on GitHub, `/<org>/<project>/_git/<repo>/...` on Azure DevOps) go to the Git route (`GitGateway::serve`), so the push rules, caps, mirror and `gitcall` records are the same code as `/git/<run token>`; another repository on Azure DevOps is a 403, and one on GitHub is a public read (below). REST: reads (`GET`, `HEAD`) of the run's repository only (`/repos/<owner>/<repo>` on `api.github.com`, `<project>/_apis/git/repositories/<repo>` on Azure DevOps), with the credential from the `CredentialSource`. Feeds are read only and get no credential (next point).
- **Public GitHub** ([github_public.rs](../crates/ether-egress/src/github_public.rs), issue #163). A call on GitHub that is not on one of the run's own repositories (`own_repo`) is a read of a public one: clone and fetch, `releases`, `archive` and `raw` on `github.com`, the two file hosts, and `GET` and `HEAD` on `api.github.com/repos/<owner>/<repo>`. Anything else is a 403, before a call goes out. `ETHER_EGRESS_GITHUB` (`egress.github`) is `on`, `off` or a list of owners and repositories. A run with no repository, or with one on Azure DevOps, has the same reads.
  - *Credentials.* Only an allow-list of headers goes out, so nothing that the sandbox sends can be a credential. Git and files go out with none (`GitCred::Anonymous`). REST gets a GitHub App's installation token for the run's repository with only `metadata: read` (`github_app::public_token`), and none for any other connection. So no private repository but the run's own ones can be read; it gets the same 404 as one that does not exist.
  - *Redirects.* The node follows a redirect only to GitHub's storage hosts (release files) and, on the API, to a renamed repository; the sandbox gets one to a host that it may call; any other is a 502.
  - *Limits.* The Git reads use the run's caps, open-call limit and `gitcall` records. GitHub's own limit for REST is the app's, or 60 calls an hour for each address; when it is used up the sandbox gets a 429 with the reason.
- **Feeds.** Public package hosts that a sandbox may read. In container mode `ETHER_EGRESS_FEEDS` names them: presets (`npm`, `nuget`, `crates`, `rust`, `go`, `dotnet`, `pypi`, `node`, `apt`, `alpine`, and the registries `docker`, `ghcr`, `mcr`, `quay`) and host names; a preset lists every host that the package manager and mise need ([feeds.rs](../crates/ether-egress/src/settings/feeds.rs)). On another node, `egress.packages` in `config.json` has the same names (`all`, the local default, or `none`), and `egress.feeds` lists more hosts (`host`, and optional `upstream` and `path`). `egress.packages` is the starting value, not a lock: unless `egress.locked` is true (default false), an owner can turn any preset on or off in Settings, Network access, and those saved choices are read live by the gateway and by new runs. `egress.locked` makes the node's package setting authoritative, regardless of the page. A container starts with no package hosts (`ETHER_EGRESS_FEEDS` unset) and `ETHER_EGRESS_LOCKED=true`; set the latter to false to let owners change preset choices. Explicit `egress.feeds` rules remain deployment-set, including their paths and upstreams, and the page shows them as such. The page labels each preset choice as coming from the default, the page or the deployment. Open or close one extra full DNS name there too, unless locked. Owner preset and host choices and their append-only audit events live in shared deployment-space data; the Network access page shows the current choices and history, and every node reads the current state so changes need no restart. Configured feeds cannot be closed from the page. `GET` and `HEAD` only (405 for others); a `path` limits a shared host such as `storage.googleapis.com` to one folder (403 outside it). An owner-added host gets no credential, including a registry challenge token, and the node's separate DNS resolver refuses private, local, link-local, metadata and reserved addresses even when the name resolves there. A read of a configured registry (`/v2/`) keeps the short token that the registry gave; every other credential of the sandbox is dropped. The local proxy also takes `http://` for a configured feed, and the node reads it over HTTPS. The gateway follows no redirect: the sandbox does, and the next host must be a feed too. **A feed widens egress:** a `GET` carries data out in its URL, to a host whose owner, and on some hosts any publisher, can see it, and the Go proxy fetches a module from any host that the path names.
- **Private feeds (Azure Artifacts).** `egress.ado_feeds` (`ETHER_EGRESS_ADO_FEEDS`) names feeds or whole organizations; none by default. A NuGet or npm read of such a feed gets the Azure DevOps token of the run's acting identity, whatever Git host the run is on ([ado.rs](../crates/ether-feeds/src/ado.rs); `ado_authorization` in [sandbox.rs](../crates/ether-identity/src/sandbox.rs)). A path that names the feed by IDs, as NuGet does after the service index, is compared with the IDs in the allowed feeds' own service indexes, read as the run's identity and kept for an hour. The gateway follows Azure's redirect of a package file to its storage itself, with no credential; no storage host is a ruled host.
- **Private feeds with a stored credential.** An owner connects any other HTTPS feed in Settings, Private packages: a host, an optional path, a bearer token or a user name and password, an optional certificate authority, and the projects that may read it, or every run ([private.rs](../crates/ether-feeds/src/private.rs)). The feed is a record of the deployment space (`privatefeed`), its credential is a deployment secret, and no answer of the API has the credential. When a run starts, the hosts of its feeds become ruled hosts of its sandbox. The gateway picks the feed at each call: the longest path that holds the request, then a feed for chosen projects before one for every run. So a change of the path, the credential or the projects counts for the runs that work now (within 5 s on another node), and a new host counts for runs that start later. `GET` and `HEAD` only. The gateway follows a redirect to another host itself, three at most, with no credential, over HTTPS to public addresses only; a redirect to a place that the run may read goes back to the sandbox. A 401 from the feed makes an Inbox problem for the owners (`package_feed`) until a call works again or an owner gives a new credential. `egress.resolve` in `config.json` gives the address of a feed host in place of DNS.
- **`CredentialSource`.** One trait: the sandbox (its name, the run's Git host and repository), the host and the purpose (Git or REST) give the `Authorization` value and the API base. `GitConnections` is built on `token_for_sandbox(sandbox)` ([sandbox.rs](../crates/ether-identity/src/sandbox.rs)): the identity bound to the sandbox at its create and the owner of the repository pick the connection and mint its token (a GitHub App installation token narrowed to the repository, a PAT, Azure DevOps by PAT, the node's managed identity, or Entra: the agent user's or the person's token). The Git route uses the same function, so a sandbox's Git and its REST calls act as one identity. A REST call whose route belongs to another sandbox is refused.
- **The deployment CA** ([ca.rs](../crates/ether-egress/src/ca.rs)). ECDSA P-256, ten years, made once per deployment at first use and kept as the deployment secret `egress-ca` (Key Vault secret `ether-egress-ca` first when `ETHER_KEYVAULT_URL` is set, through the same `SecretStore` interface as the node key). A leaf per host (24 h, cached until an hour before it ends). The private key never leaves the node; the sandbox gets the certificate (`ETHER_EGRESS_CA`, base64), and `ether-runner` writes it and a bundle with the system roots and sets `SSL_CERT_FILE`, `NODE_EXTRA_CA_CERTS`, `NODE_USE_SYSTEM_CA=1`, `REQUESTS_CA_BUNDLE`, `GIT_SSL_CAINFO`, `CURL_CA_BUNDLE`, `PIP_CERT`, `NPM_CONFIG_CAFILE` and `CARGO_HTTP_CAINFO` for itself and its children; on ACA it uses the platform's file instead ([runner/src/egress.ts](../runner/src/egress.ts)). Tools built on rustls with webpki-roots ignore a custom CA; they fail on ruled hosts, never pass undecrypted.
- **Clone URLs.** A run with the egress layer clones `route.public` (`https://github.com/<owner>/<repo>.git`, `https://dev.azure.com/<org>/<project>/_git/<repo>`) instead of `/git/<run token>/...`, so the remote in the sandbox is the real one ([start.rs](../crates/ether-run/src/runner/start.rs) `sandbox_egress`).
- **Inference** is unchanged: model calls go over the runner connection to the gateway.
- **Tests.** [tests/egress.rs](../crates/ether-e2e/tests/egress.rs): the real `git` with only the proxy and the CA clones `https://github.com/acme/app.git` from a fake host that takes only the node's credential, pushes the run branch, is refused a protected branch before the host, and leaves no token in the sandbox's files; another repository is 403 when public GitHub is off, a Host that is not the SNI 421, an SNI that is not the CONNECT host gets no handshake; an allowed host passes byte for byte, a denied host is refused; the audit records; the CA made once and kept, one leaf per host. Public GitHub, with a fake GitHub: the real `git` clones another public repository and cannot push to it; files, REST and redirects; no credential goes out that opens a private repository; a private and a missing repository get the same answer; a list and `off`. A rewritten ACA call with the key gets the credential at the node; a forged key is refused. Unit tests: host rules, Git path mapping, REST rules, credential stripping, the no-op and streaming filters, the leaf chain, the Rewrite body ([sandbox/aca.rs](../crates/ether-sandbox/src/sandbox/aca.rs)).

**Planned (V2 and V3):** filters on the egress gateway's streams ([gateway.rs](../crates/ether-egress/src/gateway.rs) `EgressFilter`: request and response heads and chunks, a no-op today): secret redaction, HMAC tokenization of values that must not leave, and filters a team adds ([v1-progress.md](v1-progress.md)). Credentials for feeds (ADO Artifacts, GHCR, ACR) through the same `CredentialSource`. Writes over REST (a PR comment from the sandbox) under rules per route. The `egresscall` records in the run's audit view.

### 3c. Docker for an agent

An agent can use `docker`, `docker compose` and `docker build`. The engine is not in its sandbox: it is in a second microVM, the services VM of the thread ([services.rs](../crates/ether-run-sandboxes/src/services.rs), [services/](../services/Dockerfile)). Why: [decisions.md](decisions.md#no-docker-sandbox-kind-and-docker-for-the-work-of-an-agent-owner-2026-12-26).

```mermaid
flowchart LR
  subgraph SB["Sandbox of the agent"]
    C["docker, compose, tests"] --> G["Runner: Docker socket<br/>mounts, ports, names"]
    L["localhost:port<br/>https://web.shop.ether.test"] --> G
  end
  subgraph N["Node"]
    J["/docker and /services<br/>joins two WebSockets"]
    P["Egress proxy<br/>package hosts only"]
  end
  subgraph VM["Services VM: no credential"]
    B["Broker<br/>checks each request"] --> E["Docker engine"]
    E --> S1["container"] & S2["container"]
  end
  G -- dials --> J
  VM -- dials --> J
  E -- images, builds --> P
```

- **Life.** The name of the services VM is the name of the sandbox plus `-svc`, with the label `ether.serves`. The first Docker connection makes it, so a run without Docker costs nothing. It stops, starts and goes with its sandbox; after a stop the containers that ran start again. If its engine ended or it takes no new egress rules, the node makes it again. A project sets its size, or turns Docker off (**Settings**, **Sandbox**; 2 CPUs and 4 GB by default, inside the limits of the deployment).
- **Connection.** Nothing connects into a sandbox. The services VM dials `GET /services` and keeps that line. The runner dials `GET /docker` for each Docker connection; the node writes an ID on the line, the VM dials `/services/stream/<id>`, and the node joins the two. Only the services VM of that sandbox can take the ID, once.
- **What the VM has.** The package rules of the thread at its own port of the egress proxy. No token, no Git and no model: its proxy adds the token to the calls to the node. Builds get the proxy and its CA from the engine and do not keep them in the image.
- **The broker** ([broker.ts](../services/src/broker.ts)) stands between the runner and the engine. It permits a list of paths and container options and refuses all others: privileged containers, added capabilities, devices, the namespaces and the paths of the host. A container that mounts the Docker socket gets the broker, not the engine. Each container has a memory limit and a process limit.
- **Mounts** ([docker.ts](../runner/src/docker.ts)). The files are on the other machine. An empty or new folder becomes a volume. A mount of at most 10 MB and 1000 files is a copy, made again at each start of the container. The folder of the project is refused with a text that says what to do.
- **Ports and names.** A published TCP port opens at `localhost:<port>` in the sandbox before the client gets its answer. A web port also gets `https://<container>.ether.test`, and with Compose `https://<service>.<project>.ether.test`, at 127.0.0.2 ([router.ts](../runner/src/router.ts)). The certificates come from an authority of this sandbox, which can sign only names in `ether.test`.
- **The image** has a tag of its content, as the sandbox image has. Each program of Ether names the one it needs, and microsandbox gets it at the first use.
- **Not possible yet:** Docker on the ACA group; a container that connects to a program of the sandbox; a UDP port in the sandbox.
- **Proof.** [engine.sh](../services/proof/engine.sh) runs in a real sandbox in the workflow [sandbox-image.yml](../.github/workflows/sandbox-image.yml).

## 4. The Assistant and a project agent

```mermaid
flowchart LR
  subgraph A["The Assistant"]
    A1[Runs in the person's own space]
    A2[Acts as the person]
    A3[Model: the person's own,<br/>in a team never a shared one]
    A4[Git: the person's own connection<br/>that covers the repository's owner,<br/>else the shared one]
    A5[Tools: ask_person,<br/>keep_changes and open_pr with a repo,<br/>Ether tools; writes wait on a card]
  end
  subgraph G["A project agent"]
    G1[Runs in the team space]
    G2[Acts as the agent]
    G3[Model: the agent's shared backend,<br/>never a personal login]
    G4[Git: the shared connection that<br/>covers the repository's owner,<br/>e.g. the GitHub App]
    G5[Tools: ask_person,<br/>keep_changes, open_pr,<br/>Ether tools in its project]
    G6[Budget and kill switch]
  end
```

| | The Assistant | A project agent |
| --- | --- | --- |
| Where it runs | A thread in the person's space, no project ([start.rs](../crates/ether-runs/src/start.rs) `actor`) | A thread of a project that acts as an agent |
| Who it acts as | The person (`ActsAs::Owner`) | The agent (`ActsAs::Agent`) |
| Model | A model of the person's own first (a login or their own API key). A shared backend only when the deployment is one person's (`just_me`); in a team it is refused, at the create and at each start of the run (`serves_person` in [types.rs](../crates/ether-data/src/types.rs)), so a personal chat never uses the agents' spend. The try-out model is free and stays open | The agent's backend; a personal model is refused |
| Git (the connection that covers the repository's owner) | The person's own connection (their GitHub sign-in, or a token). Only an owner of the deployment falls back to the shared connection; a shared Azure DevOps Entra connection is for everyone, because it acts as the person (`git_conn` in [connections.rs](../crates/ether-identity/src/connections.rs)); a personal thread may name a repository | A shared connection with no person; a GitHub App token for each repository of the run, narrowed to that one ([github_app.rs](../crates/ether-git/src/github_app.rs)), or on an Azure DevOps Entra connection the agent's Agent ID agent user ([microsoft.rs](../crates/ether-identity/src/microsoft.rs)); a personal run there acts as the person with their own Microsoft account |
| What it can read | With the Ether tools: the person's space and the team-space projects the person is a member of, archived ones too, checked on each call ([access.rs](../crates/ether-recall/src/access.rs), [search.rs](../crates/ether-recall/src/search.rs)) | Its workspace, and with the Ether tools its own project: work items, threads, runs, recall. Never another project or a personal space |
| What it can write in Ether | With a card: projects, schedules, triggers, hand-overs, and text for a project that others read | Work items and comments of its project, with no card |
| Limits | None of its own | Monthly budget (warn at 80%, stop at 100%), kill switch checked at each step |

A project that acts as its owner (single-member projects) runs like the Assistant but in the team space, with the Ether tools of a project agent. Its worker name is also "Assistant".

### Ether tools and cards

```mermaid
sequenceDiagram
  participant M as Run in the sandbox
  participant G as Gateway route
  participant T as Tools (node)
  participant S as The person's space
  participant P as The person (web app)
  M->>G: ether_handover, run token
  G->>T: run, input
  T->>T: Read the run, person and project now
  T->>S: Card with the exact text, and the log
  T-->>M: "This waits for the person"
  P->>S: Open the card in the thread or the Inbox
  P->>T: POST /cards/{id} approve, session cookie
  T->>T: Check the person's rights again, do it once
  T->>S: Result on the card, a line in the thread
```

- **The way to approve is not in the run's reach.** Only `POST /cards/{id}` decides a card. It needs the session cookie of the card's person. The gateway listener does not have it, and a run token is no session.
- **A write is done once.** Its key is the run, the tool and the SHA-256 of the input. The objects it makes get IDs from that key, so a repeat after a crash finds them.
- **The log.** Each call to a registry tool makes a `toolcall` record in the space of the run: who, for whom, the tool and version, the SHA-256 of the input, the result, the time (`GET /s/{space}/runs/{id}/tool-calls`).
- **What untrusted text can do.** An issue can tell a model to call any tool. The scope, the card and the unknown-tool answer do not depend on the model ([its tests](../crates/ether-tools/tests/it/tools.rs) play such a model). A card strips control and invisible characters, so it shows what is sent. In the web app a line of Ether links only to pages of the app.

### Helpers

An agent gives a part of its work to a second agent in its own sandbox ([design/helpers.md](design/helpers.md), [ether-helpers](../crates/ether-helpers/src/lib.rs)). Off until a project or a person turns it on.

```mermaid
sequenceDiagram
  participant P as Parent run
  participant S as Store of the space
  participant H as Helper run
  P->>S: ether_helper_start: thread, message, run and a copy of the changed files
  Note over H: any node with a free slot takes it
  P->>S: ether_helper_wait: needs_input, waits_on
  Note over P: parks when it is idle or a queued run needs the slot
  H->>S: last message (the report), or a question
  S-->>P: a node that looks finds the end of the wait
  P->>P: The wait answers with the report and the changed files
  P->>S: ether_helper_take: a copy of the helper's change
  P->>P: The runner merges it into the files of the parent
```

- **What it is.** A thread with `helper` (its parent thread and run) and a normal run with `helper`. `Thread::unlisted` keeps it out of the lists. It acts as the parent run does, so its cost, the budget and the kill switch are the same.
- **The tools** (`ether_helper_start`, `_wait`, `_message`, `_take`, `_stop`) have no route: they are durable tool calls, as `ask_person`, and the job of the run answers them (`on_helper_tool` in [runner.rs](../crates/ether-run/src/runner.rs)). The objects have IDs from the run and the call, so a call that comes again makes nothing twice. The answer goes out before the next commit, because that commit acknowledges the call. Only a run through the runner has them.
- **The wait.** The run is `needs_input` with `waits_on`; its thread stays `running`, and there is no Inbox item. `wait_end` reads the store only, so each node finds the same end: a helper finished, one asks, or the person wrote. The job looks at each check; `place` looks for a parked run. The answer becomes the result of the open tool call in Pi's session (`with_answer`), as the answer to a question does.
- **The files.** `for_helper` in [ether-checkpoints](../crates/ether-checkpoints/src/lib.rs) copies the change and the local commits of the parent's last step into pieces of the helper's thread. A later step of the parent deletes its own pieces, so they are never shared. Ignored files, secret files and a commit that has a secret file do not go along.
- **The change of a helper.** It stays in the step files of the helper's thread, so each node can read it. The manifest also keeps `given`, the patch that the helper started with, so that its own change is known: `own` in the checkpoint, `RunRepo.own`, `HelperInfo.changes` and the answer of the wait. For `ether_helper_take`, `from_helper` copies both patches into pieces of the parent's thread, and the `tool_result` names them (`take`). The runner of the parent ([take.ts](../runner/src/take.ts)) merges them with `git merge-tree` in temporary trees and changes the work folder only if every repository fits. The work of the helper is then also on a local branch there (`TakeRepo.branch`), which is never pushed; a file that cannot be written puts all of them back. It needs the runner ability `take`. The rules for a conflict, a second take and older versions are in [design/helpers.md](design/helpers.md#take-the-change-of-a-helper).
- **The limits.** `place` in [ether-helpers](../crates/ether-helpers/src/lib.rs) counts the helpers at work and writes the new one in one batch with a counter of the thread (`helpercount`); of two starts at the same moment the second counts again. The maximum is the smaller value of the project and the deployment.
- **No push.** The Git route refuses each push of a helper's run ([git_route.rs](../crates/ether-egress/src/git_route.rs) `READ_ONLY`), and nothing ships at its end.
- **The end of the parent.** Done, failed (after the retry) or stopped: its helpers stop (`parent_ended` in [stop.rs](../crates/ether-runs/src/stop.rs)). The leader of the space looks again every 30 s for a helper whose parent run does not work any more (`tick`), so a crash between the two leaves none.
- **From a local session.** The same tools with a repository in place of files, and a patch in place of a merge ([design/helpers.md](design/helpers.md#from-a-local-session)). `helper_call` in [calls.rs](../crates/ether-local-sessions/src/calls.rs) answers them, not the gateway code. `wait_here` holds one request for 2 minutes at most and reads only the store. `take_here` reads the step files of the helper (`own_patch`) and the CLI writes the patch into the folder of its start. A call has an ID in `x-ether-call`, so the CLI can send it again. The parent works as long as the `local` record is open (`parent_works`), because its run is always `done`.

### Local sessions

`ether chat` runs an agent in a terminal on a person's own computer, with no sandbox and no node ([design/local-sessions.md](design/local-sessions.md)). It is the Assistant with the same tools as in a sandbox.

- **On the computer** ([chat.rs](../crates/ether-client/src/chat.rs)): the CLI asks `GET /s/{space}/local` for the model, the tools and the rules, and starts the pinned Pi with its own TUI. Pi talks to its background process on loopback, with a random token for that start. [local-session.ts](../runner/local/local-session.ts) reports what is said and done, and asks before commands and before changes outside the start folder. [ether-tools.ts](../runner/assets/ether-tools.ts) is the file that sandboxes use.
- **The Node.js for Pi** ([chat_node.rs](../crates/ether-client/src/chat_node.rs)): the one of the computer, else one from mise, by its full path. A project can put an older one first on the PATH.
- **The background process** ([chat_holder.rs](../crates/ether-client/src/chat_holder.rs)): one for each session, the same program with the hidden command `chat-holder`. It has Pi, the pseudo-terminal and the connection to Ether, so the session goes on when the terminal closes. The person's terminal is a window onto it ([chat_window.rs](../crates/ether-client/src/chat_window.rs)) through a local socket that only this user can open, with small frames ([chat_wire.rs](../crates/ether-client/src/chat_wire.rs)). The code for each system (console, socket, detached process) is in [ether-os](../crates/ether-os/src).
- **After a crash or a restart** ([chat_starter.rs](../crates/ether-client/src/chat_starter.rs)): the starter, `ether chat-starter`, is one process for each person and runs as that person, not as the node. Each open session has a private record with no sign-in in it, and a file lock that ends with its process ([chat_kept.rs](../crates/ether-client/src/chat_kept.rs)). The starter starts a session that was at work. For an idle one it keeps the `local` record `asleep` and takes the messages, and the first one starts the session. The sign-in to the computer starts the starter ([install/startup.rs](../crates/ether-install/src/install/startup.rs)); `ether chat startup off` turns that off.
- **The program of the computer** ([get.rs](../crates/ether/src/get.rs), [client_update.rs](../crates/ether-install/src/client_update.rs)): each node gives the release of its own version at `/get`, with an install script. `ether update` checks the signature itself, puts the program in place, and starts the starter again. `GET /s/{space}/local` tells the version of the node, for the line in `ether chat` ([updates.md](updates.md#computers-that-are-not-nodes)).
- **On the leader of the space** ([ether-local-sessions](../crates/ether-local-sessions/src/lib.rs)): `POST /s/{space}/local` makes the thread and its run, `.../events` saves messages by an ID that the terminal makes (so a repeat changes nothing), and `.../call/{conn}/...` gives a model or tool call to the gateway code. The gateway's token never leaves the process. The crate asks the runs for this through its traits `Gateway` and `Helpers`; [local_sessions.rs](../crates/ether/src/local_sessions.rs) is the real one. A call of a [helper](#helpers) tool is answered there too.
- **From the web app:** a message, an answer and a stop go to the terminal on `GET .../orders/{conn}`, which it keeps open. They wait in the memory of the leader only, for 60 seconds at most (15 minutes for a session that sleeps); with no terminal the web app gets a 409.
- **A start from the web app** ([computers.rs](../crates/ether-local-sessions/src/computers.rs), [chat_web.rs](../crates/ether-client/src/chat_web.rs)): off until the person uses `ether chat web on <folder>` (or `--below <folder>` for each folder below one) at the computer. Then the starter keeps `POST /s/{space}/computers/{id}/orders` open: it names the computer and its folders, and brings the IDs of starts. The leader of the own space has the computers and the starts in memory only (`computers/1`). The starter takes a start, checks the folder against its own file, and starts a normal background process. The thread that comes from it is the proof that it started.
- **Another computer:** the terminal saves Pi's session file after each turn (`POST .../session/{conn}`, in the `runstate` of the run, without secrets of known shapes). [chat_session.rs](../crates/ether-client/src/chat_session.rs) compares it with the file on the disk by the IDs of the entries, and puts the right one in the right folder.
- **The run** is always `done`: it holds the model calls and their count, and no node takes it. Only the person who started the session passes the checks, in their own space.

### Voice to text

A person speaks into a message box, and a model on one node turns the speech (English) into text. It is off until an owner picks a node ([decisions.md](decisions.md#voice-to-text-2026-12-26)).

- **The setting** is `speech_node` in the deployment. The chosen node downloads the engine and the model, each with a pinned version, size and SHA-256 ([files.rs](../crates/ether-dictation/src/files.rs)), into `speech` in its data folder. Off stops the engine and deletes the files.
- **The engine is a process of its own,** `ether speech-engine`, a child of the node that talks over its pipes only ([ether-speech](../crates/ether-speech/src/lib.rs)). It starts with the first dictation and stops after 5 minutes with none. When it crashes, the node goes on.
- **The browser** ([dictation.ts](../web/src/lib/dictation.ts), [mic.ts](../web/src/lib/mic.ts)) makes 16 kHz mono sound, and sends it in numbered parts of half a second: `POST /speech/dictations`, `.../{id}/audio?seq=&have=`, `.../{id}/end`. A part that comes twice counts once. Each answer has the new text. The browser keeps the audio that is not text yet (2 minutes at most), so a lost answer or a new start of the engine loses no word.
- **The engine** finds the pauses with a small second model. A phrase between two pauses becomes text. A phrase of 16 seconds with no pause is cut in a gap between two words; the next reading begins a little before the cut and counts only the words after it, so no word is lost or doubled ([segment.rs](../crates/ether-speech/src/segment.rs)). While a person speaks, a guess of the open phrase goes out too.
- **Limits:** 2 dictations at once for a person and 8 for a node, 64 KB for a part, 2 minutes of audio that is not text yet. The length of a dictation has no limit.
- **Several nodes:** the node that takes the request passes it to `speech_node`, with the person's own credential ([lib.rs](../crates/ether-dictation/src/lib.rs) `FORWARD`). For the setting, [ether-dictation](../crates/ether-dictation/src/api.rs) asks that node (`Nodes` of `ether-http`). A node that can run the engine says `speech/1` in its capabilities; a node in a container does not. When the node does not answer, the web app shows no microphone. A company's deployment has no voice to text.
- **Nothing is kept.** Audio and text are in the memory of the node and the engine only, not in the store, a log or the audit.

### Files that an agent shows

`ether_file_save` is a tool of the registry with one difference: the runner reads the file at the path and adds its bytes and the ID of the call ([saved.ts](../runner/src/saved.ts)). The node then

1. looks at the bytes to find what the file is, and cleans the name;
2. compares with the versions of that name in the thread: the same call or the same content makes nothing;
3. stores the bytes in pieces under `files/<space>/<thread>/out/`, then one `savedfile` object for the version, and removes the versions over the limit.

`GET /s/{space}/threads/{id}/files` lists them and `GET .../files/{file}/content` serves the bytes, both with the check of the thread. A node that is not the leader forwards both, only to a leader with `files/1`. `content` sets the policy that keeps a page out of Ether; `?scripts=1` permits its scripts only in a frame of the web app ([api.rs](../crates/ether-files/src/api.rs) `policy`, [decisions.md](decisions.md#files-that-an-agent-shows-2026-12-23)). The service worker does not touch `/api/`, and the browser keeps no file.

In the web app a file has one viewer with two places: the panel next to the conversation (`/threads/{space}/{id}?file=`, [FilePane.tsx](../web/src/pages/FilePane.tsx)) and its own page ([File.tsx](../web/src/pages/File.tsx)). `FileLink` in [files.tsx](../web/src/ui/files.tsx) picks the place by the width of the window. A `canvas.json` shows as a canvas of the other files of the thread, in frames with no scripts ([Canvas.tsx](../web/src/ui/Canvas.tsx), [canvas.ts](../web/src/lib/canvas.ts)).

**Planned:** one "Ether assistant" identity for all users and Entra Agent ID for agents beyond Azure DevOps ([decisions.md](decisions.md#vocabulary-and-identity)); quick chat is in V1 (see the code map).

## 5. A write

```mermaid
sequenceDiagram
  autonumber
  participant C as Client (web, CLI)
  participant F as Any node (follower)
  participant L as Leader of the space
  participant B as Bucket
  C->>F: POST /api/v1/s/{space}/... with session cookie
  F->>F: check the session, find the space of the path
  alt this node leads the space
    F->>F: serve here
  else another node leads
    F->>L: whole request over iroh (http/1), person ID in the message
  end
  L->>L: apply command in one transaction (request ID kept)
  L->>B: ship segment + manifest through the fence (grouped within 200 ms)
  B-->>L: stored
  L-->>F: answer (streamed)
  F-->>C: answer
```

- **Which node.** Each feature says where its requests run, as data beside its routes: a list `FORWARD` of rules, each with paths and one of four answers ([rules.rs](../crates/ether-http/src/rules.rs)). `Leader`: the leader of the space, and what a leader must say that it can do. `Chosen`: the node that the settings of the deployment choose, such as the one with the speech engine. `Asked`: the node that gets the request, also from another node that asks it. `Here`: the node that gets it from the client, for an exception from a later rule. A path with no rule runs on the node that gets it. [api.rs](../crates/ether/src/api.rs) collects the lists (`FORWARD`), the first rule that has the path counts, and [forward.rs](../crates/ether/src/forward.rs) does what it says. A test in forward.rs has the node of each kind of request.
- **How a feature asks one node.** It uses `Nodes` ([nodes.rs](../crates/ether-http/src/nodes.rs)): `can`, `ask` for an answer and `tell` for a hint. The request (`NodeRequest`) takes the person's own credential from the headers of the request that the feature answers, so the feature never has it. It goes in the same message as a forwarded one (`Envelope`), and the other node checks it in the same place (`Leader::run` in [forward.rs](../crates/ether/src/forward.rs)). The message keeps its form, because nodes of two versions talk to each other during an update; a test has its text.
- **Which leader.** `forward::target` maps a path to a space: `/s/{space}/...` goes to that space's leader; `/me`, `/people`, `/projects`, `/threads`, `/inbox` and the other shared lists go to the deployment space leader, which reads the other spaces through their leaders. Node-local paths (version, updates, storage, Nodes, the event stream, sign-in steps) stay on the node that got the request ([forward.rs](../crates/ether/src/forward.rs)).
- **Ship before answer.** The leader answers a write only once it is in the bucket. Writes within `ship_group_ms` (200 ms) share one ship. A write not shipped within 10 s, or whose leader lost the lease first, ends with 503 and `Retry-After` ([spaces.rs](../crates/ether-core/src/spaces.rs) `local`, `durable`).
- **Request IDs.** Each write gets a request ID where it starts. The space file keeps the last 10,000 (`_ether_req`), so a write sent again, also to a new leader, applies once ([ether-store](../crates/ether-store/src/lib.rs) `write_once`).
- **A forwarded request follows the lease.** While a whole request waits at a leader, the follower watches the space's role (`Spaces::role_moved`). If the lease moves, a GET goes to the new leader (at most 3 tries), and any other method ends at once with 503 and `Retry-After`, because it may have run at the old leader; its request ID makes a resend apply once. An answer that has started and then stops coming (a killed leader) ends with an error when the lease moves (`until_moved`), not at the mesh idle timeout of about 30 s ([forward.rs](../crates/ether/src/forward.rs) `layer`, `until_moved`).
- **A request waits for a leader.** With no leader to ask (none is known, this node still opens the space, or the lease names a node that this node cannot call), a request waits up to 10 s (`FORWARD_LIMIT`) and goes on as soon as the lease changes. After that it gets 503 "Ether starts just now. Try again in a moment."; the requests right after it do not wait again. This is the case after an update of a container: the new process has the node ID of the old one, so the lease still names this node, with another process instance, and a node is never its own peer. The new process cannot take that lease before it runs out (about 12 to 18 s), because the old process may still write. The certificate checks did not change ([spaces.rs](../crates/ether-core/src/spaces.rs) `route`, `Forwarding::wait`; [tests/takeover.rs](../crates/ether-e2e/tests/takeover.rs)).
- **Store health for everyone.** `GET /me` has `store_unsaved_ms`: for how long nothing was saved, or nothing. It has no reason and no path; an owner sees those in Settings. The app shows a banner from 1 minute.
- **Version checks.** A node says what it can do in its hello (`http/1`, `req/1`). A follower sends a leader of an older version one call per read and write, as before.
- **Two versions on one store.** During an update the nodes of v0.1.7 and of this version share the store, and each node applies the commands of the log with its own code. v0.1.7 knows one repository and one PR (`repo`, `branch`, `pr`, …); this version has lists. So each write carries both forms (the old one is the first entry of the list), and a field that a v0.1.7 node changed goes into the first entry ([types.rs](../crates/ether-data/src/types.rs) `both`, `upgrade`; [model.rs](../crates/ether-data/src/model.rs) `merge_obj`). A v0.1.7 node sees only the first repository of a list: add a second repository to a project only when every node has the new version. It also does not save ignored files, secret files and local commits of a turn.
- **The space outbox.** A change that needs the Git host adds an `outbox` row (key, kind, target, payload, state, attempts, next try) in the same command, so it is in the log, the snapshots and a restore. Only the leader of the space carries rows out, oldest first per target, with backoff from 5 s to 10 min; after a takeover the new leader goes on with the queue. Before it creates something, an effect looks for what an earlier try made: a PR by its branch and the `<!-- ether:<key> -->` marker in its body, a comment by its marker, an Azure DevOps PR thread by its `ether.key` property. The result is recorded in the same write as what follows from it (the run step, the PR on the run and thread, the Review item). After 6 failed tries the row is `failed` and an Inbox item (Problem) offers Retry ([ether-outbox](../crates/ether-outbox/src/lib.rs), [model.rs](../crates/ether-data/src/model.rs) `Batch`, `Query::Outbox`). A marker is public text that anybody can copy into a comment, so a found comment counts only when Ether's own account wrote it.
- **Edit version checks.** Objects that a form edits (person, deployment, backend, project, agent, work item, OIDC settings, update settings) carry a `version`. A `PATCH` (or `PUT /oidc`) that sends a stale version gets 409 `changed` with the current object, and nothing is saved; with no version, the last write wins, so older clients still work. The web form keeps the input and shows "This changed since you opened it", with "Review changes" and "Save mine anyway" ([ether-http](../crates/ether-http/src/edit.rs) `save_edit`, [web/src/ui/changed.tsx](../web/src/ui/changed.tsx)).
- **Offline outbox.** With no node on, the web app keeps new thread messages in a local queue and sends them later with a `client_id`; a repeat adds nothing ([web/src/lib/outbox.ts](../web/src/lib/outbox.ts)).

### Who may ask

The gate of the node (`Gate`, [ether-http](../crates/ether-http/src/gate.rs)) checks who asks. An operation gets the person from it in one of three ways:

- **`Me`, a parameter of the handler.** Most operations that need a person take it. With nobody signed in the answer is 401, and the handler does not run.
- **`me_and_session`.** Three of the four operations on the devices of a person and the five on their notifications need the session too, so they call it. It answers 401 as `Me` does.
- **`session_of`.** The two pages that GitHub sends the browser back to, and the start of a sign-in that links an account, answer a person who is not signed in with a page or words, not with a 401. So they handle "nobody" themselves.

The last two read the cookie only, so these routes run on the node that the browser asks. The rules for all of them:

- **The gate** looks up the session of the request, renews it when it is due, and only then reads the person. In a company, a session renews only while the person is in one of the groups. If the gate cannot look the session up, the answer is 503, never 401: a 401 signs a person out in the app.
- **One gate for a node.** Only [start.rs](../crates/ether/src/node/start.rs) makes one, with `Gate::new`; a test takes `gate` or `gate_of` of `ether-testkit`. `Gate::new` fails if a company has no check of its groups, or if a different deployment has one, and then the node does not start. The gate has the same `Core`, with the same clock, and the same Entra client as the features.
- **A forwarded request** has the person's own session credential as its proof (`ForwardedFor`). Then only the proof counts, never the cookie. Only [forward.rs](../crates/ether/src/forward.rs) sets it.
- **One place for all routes.** `router_and_doc` merges the router of each feature, also of a feature crate. So each route has the check for requests of other sites and goes to the leader, and it is in the API document, whose test asks each operation with no session ([tests/gate.rs](../crates/ether/tests/gate.rs)). A route that is added in another place has none of this.

**What stops a mistake**

- **The types.** Only `ether-http` can make a `Me`: also a test signs a person in. A handler with `Option<Me>` or `Result<Me, Fail>` does not compile. The credential of a session is a `SessionToken`, which no log line and no answer can show.
- **The lint.** [clippy.toml](../clippy.toml) refuses a call of `Gate::new`, `ForwardedFor::mark`, `SessionToken::expose` and `session_of`, also under another name. Each permitted place has an `#[expect(clippy::disallowed_methods, reason = "…")]`. It fails too when the lint finds nothing there.
- **The script.** [crate-boundary.sh](../.github/scripts/crate-boundary.sh) has the list of these places, and fails when the lint is off in a different one. It also fails on `Result<Me, E>` where the compiler finds the type `E`, because that compiles.

The script reads the text of the code, and code can still read the cookie or a person from the store by itself. So all of this stops mistakes. Somebody who wants to get around it can, and the review must see that.

## 6. Failover

```mermaid
stateDiagram-v2
  [*] --> Follower
  Follower --> Leader: lease free, or unchanged for ttl + grace (10 s + 2 s)
  Leader --> Leader: renew ttl/3 after the last renewal started (3.3 s); a late renewal keeps the epoch if nobody took the lease
  Leader --> Released: clean stop, runs hand over, last ship, release
  Released --> [*]
  Leader --> Fenced: a newer epoch on the fence
  Fenced --> Follower: drop unshipped writes and stop its sandboxes
```

- **Clean stop.** The runner stops first: each run saves its Pi session and frees its run lease. From the start of the stop, the node as a leader takes no run for another node: the next holder takes the run through the next leader. Else the new holder's first writes go to a leader that is gone ([spaces.rs](../crates/ether-core/src/spaces.rs) `close_takes`). Then the node ships and releases its leases. Another node takes over in about 3 s (measured 2.6 s) ([stop.rs](../crates/ether/src/node/stop.rs) `stop`).
- **Crash.** A follower takes the lease when the record has not changed for `ttl + grace` on its own clock: 10 s + 2 s by default (`space_lease_ms`; grace is ttl/5). It reads the record every second and once more at the moment the lease can run out (`Elector::next_tick`). A leader that cannot renew steps down at the end of its own lease, before any follower may take over. Measured on two computers with Azure Blob: writes work again 10.8 to 14.4 s after a kill ([install.md](install.md#two-nodes-on-a-shared-store), [decisions.md](decisions.md#failover-under-20-s-2026-12-21)).
- **Lease length in the record.** The lease record carries `ttl_ms`. A follower waits for the longer of its own lease and the holder's, and a record without `ttl_ms` (an older node) counts as 15 s, so nodes with different settings and a rolling upgrade never take a lease early ([ether-lease elector.rs](../crates/ether-lease/src/elector.rs)).
- **A late renewal keeps the lease.** A leader renews a third of the lease after the *start* of its last renewal, so a slow write to the referee does not push the next renewal back. A renewal that comes after the lease ran out (a stalled process, a slow disk) is still a conditional write on the version that the leader wrote last: it goes through only if no node took the lease in between, and then the lease stays with this process at the same epoch and the space stays open. If it is refused, or the referee cannot be reached, the leader steps down. A late turn used to step down at once and take the lease back at the next epoch (`Took::Mine`), which closed and opened the space: requests in between got 503 "no node leads space …" ([ether-lease elector.rs](../crates/ether-lease/src/elector.rs) `tick`, [proof.rs](../crates/ether-lease/tests/proof.rs)).
- **A folder referee off the runtime.** A folder store (referee or bucket) locks, writes and syncs files; `Bucket` runs these calls on the blocking pool, so a slow disk does not block a runtime worker and the lease tasks on it ([ether-bucket](../crates/ether-bucket/src/lib.rs) `off_worker`).
- **A slow open keeps the lease.** A new leader opens the space (the restore below) on a thread of the blocking pool, while its lease task goes on renewing; the first turn of a join ends when the open is done. An open that takes longer than the lease (seconds on a slow disk) costs neither its own lease nor the other leases of the node. Roles go in one at a time; a role that comes during an open waits, and only the latest goes in next ([leases.rs](../crates/ether-cluster/src/leases.rs) `run_lease`, [crates/ether-e2e/tests/slow_open.rs](../crates/ether-e2e/tests/slow_open.rs)).
- **Restore.** A new leader fetches log segments 16 at a time and applies them in order; a space with 120 segments since its snapshot gets a new snapshot after its next ship ([ether-store](../crates/ether-store/src/lib.rs), [spaces.rs](../crates/ether-core/src/spaces.rs) `SNAPSHOT_SEGMENTS`). A backup is a copy of the whole bucket and referee; a new node with a new key starts from it in an empty place ([deploy-azure.md](deploy-azure.md#restore-a-deployment-from-a-backup), [tests/restore.rs](../crates/ether-e2e/tests/restore.rs)).
- **Outbox.** The new leader carries out the outbox rows that the old one left; each effect looks up what an earlier try made, so a crash between the call to the Git host and its record makes nothing twice ([outbox.rs](../crates/ether-outbox/tests/it/outbox.rs)).
- **Runs.** A run whose run lease ran out (30 s, `run_lease_ms`) is free; a node with a slot takes it at the next run epoch and resumes from the last committed step and the saved session and diff. The old node's next commit is refused. The run leases (take, renew, and the parked check of a Stop) are on the app clock (`App::now`, the wall clock; tests set it). Through the runner, the new node removes the dead node's sandbox of the older epoch before it creates its own, and the runner there gets the saved session and, with nothing new from the person, the turn "Ether moved this run to another node..." ([tests/nodeloss.rs](../crates/ether-e2e/tests/nodeloss.rs)).
- **Who a schedule or a trigger starts as.** In a project that acts as an agent, the project itself starts the run as the agent (`person_of`, `fire` in [triggers.rs](../crates/ether-automation/src/triggers.rs)): the thread has no person (`created_by` is empty), and nobody's access is checked. In a personal project the run starts as its person, whose access is checked first (`may_start` in [entra.rs](../crates/ether-people/src/entra.rs)).
- **Catch-up.** Only the leader of the team space fires schedules and triggers. It catches up Git host events from a watermark for each repository of a project's list (a repository that is added later starts at that time; an older version had one watermark per project, which is read as the first value); a gap longer than 5 min is a pause and adds a "While Ether was paused" Inbox item ([triggers.rs](../crates/ether-automation/src/triggers.rs)). Only events of trusted authors fire; an author that could not be checked is asked again at each tick, so the event is not lost.
- **Work items of an outside tool** ([decisions.md](decisions.md#work-items-from-azure-devops-2026-12-24)). The leader of the team space reads the open Azure DevOps items of each project with a source every 2 minutes, with the access of the project's agent, and keeps a copy of each (`WorkItem.source`). The read has its own tasks, so a slow Azure DevOps does not hold runs or triggers. A copy has the ID of its outside number, so two reads never make two. A comment on a copy is an outbox row ([work_source.rs](../crates/ether-automation/src/work_source.rs)).
- **Notifications** ([decisions.md](decisions.md#notifications-on-a-phone-or-computer-2026-12-24)). The leader of each space looks at its open Inbox items and waiting cards, and sends each one to the push services of the devices of its people. The address of a device is in its session (`Session.push`); the item keeps that it went out (`InboxItem.pushed`, `ToolCard.pushed`). It reads a space again only after a write in it. At a stop, a node ends the turn that has begun, so what went out is marked. A new leader can send an item a second time if the old one crashed in the middle: the device then replaces the first one, because both have the same name ([sender.rs](../crates/ether-notifications/src/sender.rs)). The end of a turn and a question of a local session have no item. The write that ends the turn or saves the question also puts a `notice` in the space: `Job::at_the_end` for a run with a `Run.starter` (the person whose message started it), and the `events` route for a local session. The leader looks at a notice 10 seconds later, sends it if it is still news, and deletes it ([news.rs](../crates/ether-notifications/src/news.rs)). The end of a turn goes only to a device with `PushTo.finished`.

## 7. Self-update

```mermaid
flowchart LR
  S[Release source<br/>upstream GitHub or a mirror] --> V[Each node: check every 6 h<br/>verify signature, SHA-256, size]
  V --> ST[Stage the archive]
  ST --> W{Policy:<br/>auto, notify, pinned}
  W -- go --> D[Drain: no new runs,<br/>wait for runs, max 1 h]
  D --> UL[Take the update lease:<br/>one node at a time]
  UL --> SW[Swap program and web/,<br/>tell browsers, stop]
  SW --> SM["exec in place (systemd, launchd),<br/>or the service manager restarts it"]
  SM -- healthy --> OK[Clear the marker]
  SM -- 3 failed starts --> RB[Put the old version back]
```

- Settings are in the deployment space (source, policy, channel, extra keys; owner only). Releases are signed with Ed25519 and the trusted key is pinned in the binary. See [update/mod.rs](../crates/ether-install/src/update/mod.rs), [ether-release](../crates/ether-release/src/lib.rs), [updates.md](updates.md).
- Before the stop, the event stream sends `restart` with the new version; the web app shows "Updating to <version>" instead of offline, asks every 2 s, and after 2 minutes shows the normal offline state ([web/src/lib/reach.ts](../web/src/lib/reach.ts)). On systemd and launchd the node then runs the new program in place (`exec`), so no restart delay applies; the Windows service restarts at once (`restart/0`). Each phase of the stop and the start is logged with its time ([stop.rs](../crates/ether/src/node/stop.rs) `Phases`).
- The web app checks `/version.json` and reloads into a new build when nothing would be lost ([web/src/pwa/updater.ts](../web/src/pwa/updater.ts)).
- **In a container** (`Supervisor::Image`) the node checks for releases but never stages or swaps one: `NodeUpdate.image` is true and the Updates page offers no "Update now" for it. A new image tag is the update.
- The flow above is the single-process mode: the user scope, and a system-scope install that has not moved to the supervisor yet.

### 7a. Supervisor and app (system scope)

A system-scope install of this version runs two processes ([decisions.md](decisions.md#supervisor-and-app-2026-12-20)):

```mermaid
flowchart LR
  SM[Service manager] --> SUP["ether-supervisor<br/>(LocalSystem, root)"]
  SUP -- "starts, with fewer rights" --> APP["ether run --supervisor ether<br/>(NT SERVICE\\ether-app-a/-b, ether, _ether)"]
  APP -- "pipe or socket:<br/>hello, status, listen, offer, switch, ready" --> SUP
  SUP -- "listeners (main, gateway)" --> APP
  SUP --> PF["program/versions/&lt;v&gt;/, current.json"]
```

- **The supervisor** ([crates/ether-supervisor](../crates/ether-supervisor/src/lib.rs)) is the service's program: the service `ether` on Windows (LocalSystem), the unit `ether.service` on Linux (root with `CapabilityBoundingSet=CAP_SETUID CAP_SETGID CAP_KILL CAP_CHOWN`, `ProtectSystem=strict`), the LaunchDaemon on macOS (root). It has no network code and no async runtime. It reads `current.json`, starts `versions/<v>/ether run --supervisor ether --channel <name>`, restarts a crashed app (1 s, 5 s, then 30 s), rotates its log and the app's (10 MB, 5 kept), and on Windows sets its own recovery actions again at its start.
- **The app** runs as `NT SERVICE\ether-app-a` or `-b` (two demand-start services, the slots; a start takes the other slot than the last), `ether` (Linux) or `_ether` (macOS). It may read and run the program folder and write the data folder; it cannot write the program folder or change a service. The supervisor's state folder (`keys`, `failed.json`, `logs/`) is not readable by it.
- **The channel**: a named pipe `\\.\pipe\ether-supervisor` (access list: SYSTEM, Administrators, the two slot accounts; first instance only; the supervisor checks the client's process ID against the app it started) or a Unix socket `/run/ether/supervisor.sock` (`/var/run/ether` on macOS; folder group `ether`/`_ether`, mode 0750; peer user and process ID checked). JSON lines with `"v": 1` ([proto.rs](../crates/ether-supervisor/src/proto.rs)). The app's HTTP listener and gateway listener come from the supervisor (`listen`: on Unix passed with `SCM_RIGHTS`, on Windows with `WSADuplicateSocket`), so they stay bound while the app changes.
- **An update** ([update/mod.rs](../crates/ether-install/src/update/mod.rs) `turn_supervised`): the app checks, decides, waits for runs and downloads as before; then it sends the manifest, its signature and the archive (`offer`). The supervisor checks its own copy (the keys pinned in its binary plus the keys an admin added with `ether install --update-key`; never the deployment's extra keys), the target, size and SHA-256, and unpacks `ether` and `web/` into `versions/<v>/`, readable for every account ([offer.rs](../crates/ether-supervisor/src/offer.rs), [ether-release](../crates/ether-release/src/lib.rs)). The app takes the update lease and asks `switch`; the supervisor stops it (cold switch), starts the new version, and writes `current.json` (`{version, previous}`) only when the new app says `ready`. No `ready` within 2 minutes, an exit before it, or 3 crashes within 10 minutes of the switch start the previous version again and mark the new one failed (`status` reports it, so the Updates page shows it).
- **Not yet** (steps 3 and 4 of [v1-progress.md](v1-progress.md) row 1f): the switch with no downtime (both slots at once, `handover` and `resume`), and the supervisor updating itself (a release's `ether-supervisor` is not used by an update yet). The unit file and the plist are not repaired by the supervisor yet.

## 8. The runner protocol

Build steps 1 and 2 of the remote runner design ([design/remote-runner.md](design/remote-runner.md)): the protocol, and the run path through a sandbox group for the kinds that run the runner (section 3a). Other runs still start Pi over stdio (section 3).

```mermaid
sequenceDiagram
  autonumber
  participant N as Node (run)
  participant S as /runner on the sandbox listener
  participant RN as ether-runner (in the sandbox)
  participant PI as pi --mode rpc -na
  N->>S: expect(run, epoch, runner token, gateway token)
  RN->>S: WebSocket upgrade, Bearer runner token
  RN->>S: hello (versions, run, epoch, ack, state)
  S-->>RN: welcome (version, ack)
  N->>RN: stage (work folder, session, instructions, model, tools)
  RN->>PI: start (models.json at the runner's loopback port)
  N->>RN: turn
  loop the turn
    PI->>RN: model call on 127.0.0.1
    RN->>S: model_call
    S->>S: gateway code: allowlist, limits, gwcall audit
    S-->>RN: model_head, model_body, model_end
    PI->>RN: events
    RN->>N: ckpt (before a message and a file-changing tool end), text, message, tool_start, tool_call, tool_end, settled (each with a sequence)
    N-->>RN: ack (the runner drops it from its spool)
  end
  N->>RN: park
  RN->>N: ckpt (park), parked
```

- **Frames.** One JSON object per WebSocket text frame. The schema is written once, [runner/protocol/v1.schema.json](../runner/protocol/v1.schema.json) (protocol version 2 now: `moved` and the epoch in `welcome`; both sides speak 1 and 2 and use the highest they share; additive changes only). The Rust types ([ether-runner-protocol](../crates/ether-runner-protocol/src/lib.rs)) and the TypeScript types ([runner/src/protocol.ts](../runner/src/protocol.ts)) are checked against it in tests on both sides. A type a side does not know gets `unknown`.
- **The endpoint.** `GET /runner` (WebSocket) on the gateway listener only; the main listener answers 404 ([conn.rs](../crates/ether-runner-link/src/conn.rs), [api.rs](../crates/ether/src/api.rs)). Before a sandbox starts, the run registers what it expects (`ether_runner_link::expect`): the run, the lease epoch, the sandbox and its epoch, the runner token, and the run's gateway token. A node with no gateway role answers 404.
- **Checks.** The runner token is signed with the deployment's runner key and names the run, the space, the sandbox and its epoch, with an end time ([token.rs](../crates/ether-runner-link/src/token.rs)). A token that is forged or expired is 401 at the upgrade. While the node cannot read the key (no leader of the deployment space yet, as in a hand-over) the upgrade is 503 and the runner dials again; a node reads the key once and keeps it. A good token with no slot here is looked up in the store: another sandbox of the run, or a run that is not running, is refused (`fenced`); see "Run owners" below for the rest. The hello must come within 15 s and name the token's run, with an epoch from the sandbox's to the lease's and a common version; a newer sandbox of the run fences the older one's connection. A second connection of the same sandbox supersedes the first (`superseded`, then close), so a sandbox has one connection.
- **Model calls.** Pi's `models.json` points at the runner's loopback port, with no token. The runner sends each call as `model_call`; the node runs it through the same gateway code as `/gw` (`gateway::serve`) with the gateway token bound to the connection: path allowlist, limits and the `gwcall` record. The entry of the model (thinking, limits, prices, request settings) comes from the node: [pi_models.rs](../crates/ether-model-hosts/src/pi_models.rs) has a table of Pi's own catalog, written by [sandbox/pi-models.mjs](../sandbox/pi-models.mjs) and compared with the image's Pi by the sandbox image workflow. A bound token is refused over plain HTTP (403), so it works only on its connection.
- **Durable frames.** Events, Ether tool calls, parked, shipped and checkpoints carry the runner's sequence. The runner keeps each in a spool file until the node acks it, and replays the rest after a reconnect; the node hands each sequence to the run once, and acks a sequence only once a run commit holds it (`runner_ack` in the run). At 64 MiB of unacked frames the runner stops reading Pi's output until acks free room. The runner reconnects with backoff (1 s doubling to 15 s) for as long as its sandbox lives; `moved` makes it reconnect at once. A model or routed tool call with no answer head yet is sent again after a reconnect; one that was answering, and a Git call, fail.
- **Several repositories** ([design/several-repositories.md](design/several-repositories.md)). A project, a personal thread and a run have a list of repositories (`repos`), and a thread and a work item a list of PRs (`prs`). A run copies the list at its start ([start.rs](../crates/ether-runs/src/start.rs) `repos_of`): a repository goes on with its branch and open PR from the last run. `stage` has a `repos` list; the runner clones each into `/work/<last part of its name>`, four at once, also when there is only one. A clone that fails is told in the thread and to the agent, and the others go on; the run fails when no clone works. `ship` commits, pushes and opens a PR for each repository that changed; when one push fails the others stay, and the run fails with the name of the one. When the last PR of a message is open, each PR gets one comment that names the others. A comment that everybody can read never names a private repository, nor one whose visibility is not known (`outbox.rs` `link_body`; the host says it with the PR, `PrRef.private`). Objects of an older version (`repo`, `branch`, `pr`) are read as a list of one ([types.rs](../crates/ether-data/src/types.rs) `upgrade`). A runner without the `repos` ability gets no such run. The local (stdio) path takes one repository; a run with more goes through the runner, and fails with a clear text on a node that has none. When a message keeps its changes, it pushes to no repository, also where a PR is open. Each repository of the run says if it has kept changes (`RunRepo.kept`): the next message puts them back in each, and "Open PR" ships each one with its own PR. A repository that this does not reach (its clone or its push failed) keeps its changes for the next try.
- **Checkpoints.** Before each model message and before the end of `write`, `edit` and `bash`, and at park: Pi's session file and, for each repository, the change against its base and start commits, made with a temporary `GIT_INDEX_FILE`, so the repository's index and refs stay as they are. Sent in 256 KiB parts with SHA-256 hashes; the node takes a checkpoint only when every part arrived and the hashes match.
- **Step files** ([design/step-files.md](design/step-files.md)). The same checkpoint names, for each repository of the work folder, Git-ignored files, secret files, the local commits with branch, HEAD and staged state, and besides them the keep folder `/work/.ether/keep/`, what was not saved and the agent's own clones ([files.ts](../runner/src/files.ts), [scan.ts](../runner/src/scan.ts), [gitstate.ts](../runner/src/gitstate.ts), [secrets.ts](../runner/src/secrets.ts)). Their content goes up before the checkpoint in pieces of 1 MiB (`file_put`, `file_get`; not durable, never in the spool), only what is new or changed. The node ([ether-checkpoints](../crates/ether-checkpoints/src/lib.rs)) stores a piece at `files/<space>/<thread>/<ref>` in the bucket, next to the space logs, and `runstate.files` names the manifest in the same `RunCommit` as the session. Secret files are sealed by the node (AES-256-GCM; bound to deployment, space, thread, owner and ref). The key comes from `ETHER_CHECKPOINT_KEY`, else the Entra token key, else the Key Vault secret that the template makes, else a key that the first local node makes and gives to the other full members over the mesh ([checkpoint_key.rs](../crates/ether-keys/src/checkpoint_key.rs), [design/step-files.md, The key](design/step-files.md#the-key)); the referee's `checkpoint-key.json` has only key IDs and the nodes that have each key. With no key secret files are not saved. A new secret file is never in the diff or in the shipped commit. After a commit the node deletes the pieces that the manifest no longer names; before a new sandbox it sweeps what no commit named; deleting the thread deletes all. In a kept sandbox the next run goes on from the runner's own state: nothing is read or restored, only changes are sent, and a manifest that is not the runner's last one gives a new sandbox. An idle sandbox can store and read no piece.
- **Ether tools.** A generic Pi extension ([runner/assets/ether-tools.ts](../runner/assets/ether-tools.ts)) registers the tools that stage lists. A call goes up as `tool_call`; the node answers `tool_result`. `ask_person`, `keep_changes` and `open_pr` are such tools: no UI dialog.
- **Git calls.** The runner's Git remote is `<its loopback forward>/git/run/<host>/<owner>/<repo>.git` (on Azure DevOps `<host>/<org>/<project>/<repo>`), with no token. Each Git request goes up as `git_call` (method, path, query, Git's headers) with the request body in `git_body` parts and `git_end`; the node runs it through the Git route code (`GitGateway::serve`) on the run token bound to the connection, so the push policy, the caps and the `gitcall` audit apply, and answers with `model_head`, `model_body`, `model_end` ([runner/src/forward.ts](../runner/src/forward.ts), [conn.rs](../crates/ether-runner-link/src/conn.rs)).
- **The runner.** TypeScript with no runtime dependencies; Node 22.18 or newer runs it as is ([runner/](../runner/)). The sandbox image has it at `/opt/ether-runner` with an `ether-runner` command. Where the sandbox has an egress proxy (`ETHER_EGRESS_PROXY`), the runner connects through a loopback relay that sets the `Host` line to the node's listener, since Node's WebSocket cannot ([runner/src/relay.ts](../runner/src/relay.ts)); the proxy adds the runner token. Where the group cannot add a header to a WebSocket upgrade (ACA: `transform_on_upgrade` is false), the token is in the runner's environment as `ETHER_RUNNER_TOKEN`; the runner reads it and removes it from the environment of the processes it starts. Exit codes: 0 stopped, 2 refused, 3 superseded, 4 no connection for too long (only with `ETHER_RUNNER_BREAK_MS` set; by default it never gives up). A dial that does not open in 5 s, or gets no `welcome` in 15 s, is cut and the runner dials again after 1 s, with no longer backoff: while the network of a new ACA sandbox starts, its proxy takes a connection and answers nothing [measured: 11 to 13 s]. The node gives a new sandbox 90 s for its first connection, and logs how long it took.
- **The project's tools.** After the clone (`prepare`) and before Pi starts, the runner installs what the repository declares ([tools.ts](../runner/src/tools.ts), on the limits and output of [setup.ts](../runner/src/setup.ts)) with [mise](https://mise.jdx.dev), a pinned binary in the image at `/opt/ether-runner/bin/mise`. mise reads `mise.toml` (and its variants) and `.tool-versions` by default; the runner turns on the version files of the languages with `MISE_IDIOMATIC_VERSION_FILE_ENABLE_TOOLS`: `rust-toolchain.toml` and `rust-toolchain` (Rust), `global.json` (.NET), `.nvmrc` and `.node-version` (Node), `.go-version`, `go.mod` and `go.work` (Go). Only files in a repository's root count. The repositories are set up one after the other. With none of these files no process starts. Otherwise `mise ls --current --missing` says what to install and `mise install` does it, with a limit of 10 minutes for the whole setup (`ETHER_RUNNER_SETUP_MS`). The tools go to `/opt/mise`, whose shims are first on `PATH` for Pi and its shell commands. The runner and Pi start the image's own Node by its path, so a project's Node does not run them.
- **What the thread shows.** A `setup` frame (`running`, `done`, `failed`): the live line says "Installing rust 1.90.0", then a step says "Installed rust 1.90.0 (11 s)". After a connection fault (a time-out, a reset, no name; not a refusal) the install runs once more, and the step says so. A failure does not end the run: the thread shows it, with node-recorded public-host refusals when setup or a command failed and the useful lines of the error, and the next turn starts with a note that says the same. Only an owner gets Allow, after confirming that all projects may reach an eligible host; the existing network settings route applies it to new sandboxes. Such notes (setup, restored files) are never in the system prompt: they change from message to message, and newer Claude models refuse their earlier thinking when the start of the conversation changed. A node that does not know the frame ignores it. The step runs in each new sandbox; nothing is cached between sandboxes.
- **The setup command.** After the tools, a new sandbox runs the project's setup command one time ([command.ts](../runner/src/command.ts)): `sh`, in the folder of the repository (with several, in `/work`), with the environment that Pi's shell commands have and no more. It has a time limit (10 minutes, or the project's), and its whole process group ends with it. Its last output is in the step. A failure does not end the run: the agent hears of it and begins. A runner that does not know the command says so in the thread.
- **The start in the thread.** The node keeps the steps of the newest sandbox in `Run.start` ([start_steps.rs](../crates/ether-data/src/start_steps.rs)): create or wake, connect, clone, tools, command. The runner sends the clone and "ready" frames only to a node that asks for them (`start` in `stage`), so an older node and an older image still work together with new ones.
- **An empty repository.** The runner tells a clone with no commit from a clone that failed. The run then fails with plain words and no retry: a run branch needs a base commit, and the Git route permits a push of the run branch only.
- **Why a run failed.** [failure.rs](../crates/ether-data/src/failure.rs) puts the kind (memory, disk, an empty repository), the command that ran, the size that the sandbox had and the size that a retry may have in `Run.failure`, and each try with its node in `Run.tries`. The memory comes from the sandbox driver (`out_of_memory`) or from the runner, which reads the kernel's count of killed processes ([oom.ts](../runner/src/oom.ts)). "Retry with N GB" is an answer of the Inbox item; the thread keeps the larger size for its later runs.
- **What the agent installs itself.** Its instructions say how, in a few lines: `mise use -g <tool>@<version>` for a tool or a language (`-g` writes to the sandbox's home folder, so the repository does not change), `apt-get` for system packages, and `npm`, `pip`, `cargo`, `go` and `dotnet` as usual. The runner puts mise's shims and the folders of `cargo install`, `go install`, `dotnet tool install -g` and `pip --user` on `PATH`, so the next command finds the program. When there is an egress layer, the instructions also say what of GitHub the run may read and that it writes only to its own repository (`githubNote` in [egress.ts](../runner/src/egress.ts), from `ETHER_EGRESS_GITHUB` in the sandbox). `apt-get install` needs root: the image names no other user, so the sandbox user is root in the image (microsandbox; not checked on Azure).
- **What declares nothing.** A `Cargo.toml` with no `rust-toolchain.toml`, a .NET project with no `global.json`, a `go.mod` whose `go` line has no patch version (`go 1.24`): mise reads no version there, so nothing is installed. Add one of the files above.
- **Tests.** `runner/test/*.test.ts` (schema, spool, session edits, the temporary index) and [tests/runner.rs](../crates/ether-e2e/tests/runner.rs): a node, the runner as a plain process and a fake Pi ([runner/test/fake-pi.ts](../runner/test/fake-pi.ts)) with the Echo model: hello, stage, a turn with a question and a file write, checkpoints, a dropped connection in the middle of the turn and the replay, park, supersede, the epoch fence, 401 and 404 (CI job `runner`). With `ETHER_TEST_RUNNER_PI` the same test runs against the real Pi.

### A run through the runner

```mermaid
sequenceDiagram
  autonumber
  participant R as Run (node)
  participant G as Sandbox group
  participant X as Egress proxy (node)
  participant RN as ether-runner (in the sandbox)
  participant GR as Git route (node)
  participant H as Git host
  R->>R: expect(run, epoch, runner token, run token)
  R->>G: create ether-<dep>-<run>-e<epoch>: labels, egress only to the listener + runner token header, ether-runner
  RN->>X: WebSocket to /runner (no token)
  X->>R: + Authorization: Bearer runner token
  R->>RN: stage (instructions, model, tools, session, Git block, saved change)
  RN->>GR: git_call: fetch base, run branch
  GR->>H: + the run's Git credential
  R->>RN: turn
  RN->>R: file_put (new pieces of step files)
  RN->>R: events, checkpoints (session, change, manifest)
  Note over R,RN: kept changes: the run ends here, with no ship
  R->>RN: ship (commit message)
  RN->>GR: git_call: push the run branch (with a lease)
  GR->>H: push (policy: only the run branch)
  RN->>R: shipped (head, pushed)
  R->>R: push step, PR through the outbox
  R->>RN: stop
  R->>G: destroy
```

- **Start.** The run makes a runner token for this one sandbox and registers it with its run token (`ether_runner_link::expect`), queues the `stage`, removes the run's sandboxes of an older epoch (a node that lost the run, for example one that died mid-turn, left them; `sweep::clear_older`), then creates the sandbox in its group by name (idempotent per run and epoch) with the `ether.*` labels, the egress policy (only the node's sandbox listener, with the runner token added as a header by the egress proxy), the runner's settings in its environment and the runner as its command ([remote.rs](../crates/ether-run-sandboxes/src/remote.rs)). On the ACA group the image is the group's disk image of the run image (made once from the registry, found by name), the listener is the gateway's stable name (`node_url`: `https://<gateway app FQDN>`), the egress is deny with an HTTP rule for that host, and the runner token is in the environment instead of a header. The run token is bound to the runner's connection, so it works for model and Git calls only over it.
- **Events.** `Remote` turns the runner's frames into Pi's events (`message_end`, `tool_execution_*`, `ask_person` as a UI request, `agent_settled`), and Pi's commands into frames (`turn`, `steer`, `cancel`, `tool_result`). An event is acked when the run asks for the next one, after it committed it. The newest checkpoint gives each step's session and change.
- **Ether tools.** The stage lists the run's Ether tools. `ask_person`, `keep_changes` and `open_pr` have no route: they go up as a durable `tool_call`. The tools of the registry have a route, which is their name: the runner's forward sends each call as a `model_call` on `ether/<name>`, which the node serves through the gateway with the run token bound to the connection, so the call acts as the run; a refusal is the tool's error, and each call leaves a `gwcall` record and a `toolcall` record. Such a call is live, as a model call is: a broken connection fails it, and a write that comes again gives the first answer ([forward.ts](../runner/src/forward.ts), [call.rs](../crates/ether-tools/src/call.rs)). The runner knows no tool by name, so an older image runs new tools.
- **End.** Done: `ship`, then the push step and the PR as on the stdio path. Parked: `park` (the session in a last checkpoint). Stopped: `cancel` at the Stop. Every end closes the run token, and that ends a model call in flight (503, with its audit record): a Stop or a node that stops does not wait for the model. Every end sends `stop` and destroys the sandbox, except "done", after which it stays for the next turn (section 3, "Between turns"), and a hand-over on a shared group (below).
- **Keepalive.** On a group that suspends an idle sandbox (`SandboxGroup::keepalive_every`: the ACA group, every third of its auto-suspend interval), the run calls `keepalive` from the create until `park` or `stop`, and the node goes on with it to the end of the warm window, since the runner's outbound traffic does not reset the idle timer and only an exec does ([remote.rs](../crates/ether-run-sandboxes/src/remote.rs) `Keepalive`). The local groups do not suspend, so they get none.
- **First turn.** The run's first turn (on both paths) is the person's new messages (with a saved session) or the whole thread (without). With nothing new it is never empty: a run that moved to another node gets "Ether moved this run to another node...", and a retry or a later run that goes on from its saved session gets "Ether started this run again from where it stopped..." ([texts.rs](../crates/ether-run/src/runner/texts.rs) `prompt_text`).
- **A lost connection.** The runner reconnects by itself and replays what the node did not ack (the welcome brings its ack up to the node's). While the connection is down the run looks at the sandbox each second: a stopped sandbox fails the run (then the usual retry once). No reconnect within 90 s while the sandbox still runs: the run hands over (it frees the lease and keeps the sandbox), so another gateway can adopt it.

### Run owners: roles, reattach and drain

Design: [design/remote-runner.md](design/remote-runner.md), section 14.

```mermaid
sequenceDiagram
  autonumber
  participant RN as ether-runner (sandbox lives)
  participant A as Gateway A (old owner)
  participant St as Space store
  participant B as Gateway B
  A->>St: RunCommit (epoch 1, step, runner_ack n)
  A-->>RN: ack n
  Note over A: SIGTERM: drain
  A-->>RN: moved (after_ms 0)
  A->>St: free the lease (sandbox kept)
  RN->>B: WebSocket to the stable name, signed runner token
  B->>St: read the run: runner_sandbox, lease
  B->>St: RunTake (epoch 2)
  B-->>RN: welcome (epoch 2, ack n)
  RN->>B: replay n+1 ...
```

- **Roles** (`roles` in the config, `ETHER_ROLES`; default both): `control` serves the web app and the API; `gateway` places runs (`RunTake`), serves `/runner`, `/gw` and `/git`, and runs the runs. A control-only node answers 404 on the sandbox routes and has no runs; a gateway-only node answers 404 on the web app and the API, except `/api/v1/version` (the health probe) and the issuer documents ([config.rs](../crates/ether-config/src/config.rs) `Roles`, [node.rs](../crates/ether/src/node.rs)).
- **Run commands** (Stop, an answer, a message) go into the run record from any control node; the owner reads them at its check each second.
- **The store** keeps `runner_sandbox` (the run's current sandbox) and `runner_ack` (the highest runner sequence a commit holds) in the run, written in the fenced commits.
- **A connection with no slot here** ([conn.rs](../crates/ether-runner-link/src/conn.rs) `upgrade`): the lease is free or expired, so the node wakes its placement and waits for the slot (up to 15 s), else `moved`; another live node holds the lease: `moved` with `after_ms` until that lease ends (at most 5 s).
- **Placement** ([runner.rs](../crates/ether-run/src/runner/place.rs) `place`): a run whose lease ended and whose `runner_sandbox` still runs in this node's group is adopted (a new epoch, no create; the stage and the first turn are sent again, and the runner ignores what it has). Else it is staged from the checkpoint, as before.
- **Drain.** At a stop, a run on a shared group (ACA) sends `moved`, keeps its sandbox and frees its lease; on a machine's own group the sandbox stops with the node.
- **The sweep** keeps the run's current sandbox though its epoch is older than the lease's; at start a node keeps its own sandboxes that are a live run's current sandbox.
- **Tests.** [tests/owner.rs](../crates/ether-e2e/tests/owner.rs) (always on, the test plays the runner, two nodes in one process on one shared fake group): a gateway crash and the reattach at epoch 2 with no frame twice or lost; a drain with `moved` and the move before the lease would expire; a control-only node's Stop; forged, expired and other-run tokens; a gone sandbox restaged from the checkpoint; the files of a step with its session, sealed secrets, and the removal of old pieces. [tests/runpath.rs](../crates/ether-e2e/tests/runpath.rs) (with Node): a node that dies in a turn, and the run on another node with its ignored file, `.env` and local commit. `runner/test/conn.test.ts`: the reconnect while the sandbox lives, `moved`, and the new epoch.
- **The runner's children.** Git and Pi are the runner's child processes. A child that exits before it reads its input (a `git` call, a Pi that died) makes the write fail with EPIPE; the runner ignores that error and goes by the exit code, so it does not end ([workspace.ts](../runner/src/workspace.ts), [pi.ts](../runner/src/pi.ts)). A `git` call with no input gets no stdin.
- **Tests.** [tests/runpath.rs](../crates/ether-e2e/tests/runpath.rs) (CI job `runner`): a node with a host group, the runner ([runner/test/host-runner.ts](../runner/test/host-runner.ts)) and the fake Pi with the Echo model: a run clones and pushes through the Git route to a bare repository and opens its PR; runs with several repositories (two pushes and two linked PRs, a clone that fails, all clones that fail, a push that is refused and goes through in the next run with no second PR, a lost node that brings back both); the same run on a fake Azure DevOps in a project that acts as a team agent with Agent ID (a fake Entra, [fake_entra.rs](../crates/ether-testkit/src/fake_entra.rs); the sandbox is bound to the agent; REST and Git take only Entra tokens; the PR opens as the agent user; no file of the sandbox holds the token at the push); Stop while it waits on a question; a runner that dies mid-turn; an Assistant run (no project) whose recall search finds the person's history and not another person's, and whose read of another person's thread is refused. The first two also check that the run got there in one go (no failed step, so no retry hides a runner that died), and a wait ends at once when the run fails. `remote.rs` unit tests, on the fake group with an idle suspend and a paused clock: a turn of five idle windows keeps its sandbox (a sandbox with no keepalive suspends), no keepalive after `stop` or after the stop at `park`, none on a group that does not suspend. `runner.rs` `prompt_text` tests: a retry or a move with nothing new sends the continue text. [tests/nodeloss.rs](../crates/ether-e2e/tests/nodeloss.rs) (always on, no Pi or runner process: the test plays the runner): two nodes on one fake group; node A dies halfway through a turn, node B leads at the next space epoch, takes the run at epoch 2, removes A's sandbox before its own create, goes on from the session saved after the write with the moved turn, and the run ends done once, with no sandbox left. Kept changes: no push and no PR, the next message in the same and in a new sandbox, "Open PR" with no model call, the project default, an open PR, two repositories, a push that is refused, and the permission check; the stdio path with the real Pi in [tests/githost.rs](../crates/ether-e2e/tests/githost.rs).

**Planned:** the stdio path goes (design build steps 3 to 6). A run on the ACA group is built but has not run end to end on Azure (it needs a claimed node with a space).

## 9. The code map

| Part | Code |
| --- | --- |
| Node start and stop, the local socket, the move of the store | [crates/ether/src/node.rs](../crates/ether/src/node.rs), [node/](../crates/ether/src/node/start.rs) |
| How the nodes work together: the record of each node (auto-join), the lease of each space, the handover of an update | [crates/ether-cluster/](../crates/ether-cluster/src/lib.rs) |
| What an owner sees and does about the deployment: the nodes, their certificates, the storage and its move, the settings of the updates, the system view of a company, the keys of the issuer | [crates/ether-operations/](../crates/ether-operations/src/lib.rs); with nodes [certs.rs](../crates/ether-e2e/tests/certs.rs), [storage.rs](../crates/ether-e2e/tests/storage.rs), [updates.rs](../crates/ether-e2e/tests/updates.rs), [system.rs](../crates/ether-e2e/tests/system.rs) |
| Spaces: local store, routing to the leader, ship before answer | [crates/ether-core/src/spaces.rs](../crates/ether-core/src/spaces.rs) |
| Whole-request forwarding | [crates/ether/src/forward.rs](../crates/ether/src/forward.rs) |
| HTTP listener, router and API document | [crates/ether/src/api.rs](../crates/ether/src/api.rs) |
| Version and event stream | [crates/ether/src/events.rs](../crates/ether/src/events.rs) |
| The HTTP crate: who may ask (`Gate`, `Me`), the errors and results of the handlers, the rules for the node of a request (`Rule`), how a feature asks another node (`Nodes`), and who may read and change a project or a thread. It knows no feature | [crates/ether-http/](../crates/ether-http/src/lib.rs), tests of the last in [tests/work.rs](../crates/ether-http/tests/work.rs) |
| The data crate: stored types, commands, queries, the index of recall and of the audit, small helpers. It has no network, no node and no HTTP | [crates/ether-data/](../crates/ether-data/src/lib.rs) |
| The sandbox crate: the groups (microsandbox, Azure Container Apps, host for tests), the egress proxy, the images. It knows no node and no space; the node picks its groups from its settings in `node_group.rs` | [crates/ether-sandbox/](../crates/ether-sandbox/src/lib.rs), [crates/ether/src/node_group.rs](../crates/ether/src/node_group.rs) |
| The core crate: the spaces (lease, store, the way to the leader), how a store is sealed, the bytes of the files of a thread, and `Core`: what each feature needs of the node. It has no HTTP, no Git host and no sandbox | [crates/ether-core/](../crates/ether-core/src/lib.rs) |
| For the tests of a feature: a `Core` with no node, a person, an HTTP client, a fake of the other nodes, a fake Azure and a fake Microsoft Entra | [crates/ether-testkit/](../crates/ether-testkit/src/lib.rs) |
| For the tests that start a node: its settings | [crates/ether-nodekit/](../crates/ether-nodekit/src/lib.rs) |
| The end-to-end tests, and when each group of them runs | [crates/ether-e2e/](../crates/ether-e2e/tests/e2e.rs), [groups.txt](../crates/ether-e2e/groups.txt) |
| The API crate: the types that the server and its clients share | [crates/ether-api/](../crates/ether-api/src/lib.rs) |
| The client crate: the client of the HTTP API with its sign-in, `ether chat`, and the import from another tool | [crates/ether-client/](../crates/ether-client/src/lib.rs) |
| The config crate: `config.json`, the environment of a container, and the values in them. It has no node, no store and no HTTP server | [crates/ether-config/](../crates/ether-config/src/lib.rs) |
| The install crate: the installer, the doctor and the update of a node and of a computer that only runs `ether chat`. It has no HTTP server and no run | [crates/ether-install/](../crates/ether-install/src/lib.rs) |
| The sign-in crate: OpenID Connect, Microsoft Entra ID, Agent ID and the Key Vault client. It has no store and no session: these are in `ether-people` | [crates/ether-sign-in/](../crates/ether-sign-in/src/lib.rs) |
| The Git host crate: the clients of GitHub and Azure DevOps, work items, the device sign-in. A client gets a token and an address, and knows no node and no space | [crates/ether-git/](../crates/ether-git/src/lib.rs) |
| Data objects and commands | [crates/ether-data/src/types.rs](../crates/ether-data/src/types.rs), [crates/ether-data/src/model.rs](../crates/ether-data/src/model.rs) |
| How a run starts, gets an answer and stops, in the store: who it acts as, its model, its branches, its number, and what it takes over from the last run. Every feature that starts a run uses it. It has no route and no loop | [crates/ether-runs/](../crates/ether-runs/src/lib.rs) |
| Runs, placement | [crates/ether-run/src/runner.rs](../crates/ether-run/src/runner.rs) |
| The PR loop: the PRs after a run, and the run that fixes one | [crates/ether-pr-watch/](../crates/ether-pr-watch/src/lib.rs) |
| What a node does each few seconds for its features | [crates/ether/src/ticks.rs](../crates/ether/src/ticks.rs) |
| The slots of a node: how many runs it does now, and what it and the other nodes offer | [crates/ether-run-sandboxes/src/slots.rs](../crates/ether-run-sandboxes/src/slots.rs), [dispatch.rs](../crates/ether-run-sandboxes/src/dispatch.rs) |
| Helpers: agents that an agent starts | [crates/ether-helpers/](../crates/ether-helpers/src/lib.rs), tests in [tests/helpers.rs](../crates/ether-e2e/tests/helpers.rs) |
| The audit view and its file, and how long the records stay | [crates/ether-audit/](../crates/ether-audit/src/lib.rs); the records and their index: [audit.rs](../crates/ether-data/src/audit.rs) of `ether-data` |
| Run numbers, progress and spend on the lists; what an agent works on now | [crates/ether-threads/src/progress.rs](../crates/ether-threads/src/progress.rs), [crates/ether-projects/src/agents.rs](../crates/ether-projects/src/agents.rs) |
| Threads, quick chats, work items, the Inbox and the search | [crates/ether-threads/src](../crates/ether-threads/src/lib.rs) |
| Space outbox (outside effects) | [crates/ether-outbox/src/lib.rs](../crates/ether-outbox/src/lib.rs) |
| Sandboxes and Pi | [crates/ether-sandbox/src/harness.rs](../crates/ether-sandbox/src/harness.rs), [sandbox/](../sandbox/) |
| Sandbox groups, egress proxy, sweep | [crates/ether-sandbox/src/sandbox/](../crates/ether-sandbox/src/sandbox/mod.rs) |
| Inference gateway; the wait for a service that limits its calls; the Echo model | [crates/ether-model-gateway/](../crates/ether-model-gateway/src/lib.rs) |
| The sandbox listener: which routes it has; the Ether tools as the gateway calls them | [crates/ether/src/gateway.rs](../crates/ether/src/gateway.rs), [tools.rs](../crates/ether/src/tools.rs) `Calls` |
| Models: who may add and change one, the sign-in to GitHub Copilot; the model calls of a run | [crates/ether-models/](../crates/ether-models/src/lib.rs); [tests/models.rs](../crates/ether-e2e/tests/models.rs) |
| The model services: GitHub Copilot, Azure OpenAI with the node's identity, what Pi knows of each model | [crates/ether-model-hosts/](../crates/ether-model-hosts/src/lib.rs) |
| Tokens and cost of a model call, from the answer of its service | [crates/ether-usage/](../crates/ether-usage/src/lib.rs) |
| Problems in the Inbox: what a person must correct, and who sees it | [crates/ether-problems/](../crates/ether-problems/src/lib.rs), with the features [tests/problems.rs](../crates/ether-e2e/tests/problems.rs) |
| Runner protocol and the `/runner` endpoint | [runner/protocol/](../runner/protocol/), [crates/ether-runner-protocol/](../crates/ether-runner-protocol/src/lib.rs), [crates/ether-runner-link/src/conn.rs](../crates/ether-runner-link/src/conn.rs) |
| The run path through a sandbox group (`Remote`, `Harness`) | [crates/ether-run-sandboxes/src/remote.rs](../crates/ether-run-sandboxes/src/remote.rs), [crates/ether-run/src/runner.rs](../crates/ether-run/src/runner.rs) |
| ether-runner (in the sandbox) | [runner/](../runner/) |
| Egress layer: TLS end for ruled hosts, egress gateway, credential source, filters, deployment CA | [crates/ether-sandbox/src/sandbox/egress.rs](../crates/ether-sandbox/src/sandbox/egress.rs), [crates/ether-egress/src/gateway.rs](../crates/ether-egress/src/gateway.rs), [crates/ether-egress/src/ca.rs](../crates/ether-egress/src/ca.rs), [runner/src/egress.ts](../runner/src/egress.ts) |
| Public GitHub: which reads pass, redirects, the one 404 | [crates/ether-egress/src/github_public.rs](../crates/ether-egress/src/github_public.rs) |
| Package feeds: presets and hosts | [crates/ether-egress/src/settings/feeds.rs](../crates/ether-egress/src/settings/feeds.rs), [sandbox/proof/](../sandbox/proof/) |
| Private package feeds: Azure Artifacts | [crates/ether-feeds/src/ado.rs](../crates/ether-feeds/src/ado.rs); the setting: [crates/ether-git/src/ado_feeds.rs](../crates/ether-git/src/ado_feeds.rs) |
| Private package feeds: a stored credential | [crates/ether-feeds/src/private.rs](../crates/ether-feeds/src/private.rs), [api.rs](../crates/ether-feeds/src/api.rs) |
| The tokens of the runs: what each one may call, for the gateway, the Git route and the egress gateway | [crates/ether-run-tokens/](../crates/ether-run-tokens/src/lib.rs); [tests/run_tokens.rs](../crates/ether-e2e/tests/run_tokens.rs) |
| Git route (smart-HTTP proxy, push policy, mirror cache) | [crates/ether-egress/src/git_route.rs](../crates/ether-egress/src/git_route.rs) |
| Azure DevOps (REST, Git auth, branch policies) | [crates/ether-git/src/ado.rs](../crates/ether-git/src/ado.rs) |
| Who acts, and with which credential: the Git connection of a repository and its token, the sandbox binding, `token_for_sandbox`, the person's delegated token | [crates/ether-identity/](../crates/ether-identity/src/lib.rs) |
| Local sessions: the node's side, and the computers where one can start | [crates/ether-local-sessions/](../crates/ether-local-sessions/src/lib.rs); what it asks of the runs: [crates/ether/src/local_sessions.rs](../crates/ether/src/local_sessions.rs) |
| Connect a Git host: a token, the sign-in to GitHub, the GitHub App, Azure DevOps | [crates/ether-connections/](../crates/ether-connections/src/lib.rs) |
| The people: the first claim, invites, sign-in, devices, pairing, the groups of a company, the removal of a person; what a removal asks of other features | [crates/ether-people/](../crates/ether-people/src/lib.rs), with runs and two nodes [tests/people.rs](../crates/ether-e2e/tests/people.rs); [crates/ether/src/people.rs](../crates/ether/src/people.rs) |
| Agent ID: the agent user token (T1, T2, `user_fic`), the deployment assertion | [crates/ether-sign-in/src/agent_id.rs](../crates/ether-sign-in/src/agent_id.rs) |
| Recall and search; its index in a space file | [crates/ether-recall/src/](../crates/ether-recall/src/lib.rs); [crates/ether-data/src/recall.rs](../crates/ether-data/src/recall.rs) |
| The writes in a project that a route and a tool share: a project, a work item, a schedule, a trigger | [crates/ether-work/src/](../crates/ether-work/src/lib.rs) |
| Ether tools: registry, reads, writes, cards, their routes; the tools of the run itself, and what they ask of the files and the computers | [crates/ether-tools/](../crates/ether-tools/src/lib.rs), with a run token [tests/tools.rs](../crates/ether-e2e/tests/tools.rs); [crates/ether/src/tools.rs](../crates/ether/src/tools.rs) |
| Files that an agent shows: store, versions, the safe answer; the tool in the runner; the cards and the page | [crates/ether-files/src/](../crates/ether-files/src/lib.rs), the record and its limits: [saved_files.rs](../crates/ether-data/src/saved_files.rs), the bytes: [pieces.rs](../crates/ether-core/src/pieces.rs), [runner/src/saved.ts](../runner/src/saved.ts), [web/src/ui/files.tsx](../web/src/ui/files.tsx), [web/src/pages/File.tsx](../web/src/pages/File.tsx) |
| A file next to the conversation; the design canvas; the place of the reader in a thread | [web/src/pages/FilePane.tsx](../web/src/pages/FilePane.tsx), [web/src/lib/pane.ts](../web/src/lib/pane.ts); [web/src/ui/Canvas.tsx](../web/src/ui/Canvas.tsx), [web/src/lib/canvas.ts](../web/src/lib/canvas.ts); [web/src/lib/place.ts](../web/src/lib/place.ts) (`ThreadScroll` in [Thread.tsx](../web/src/pages/Thread.tsx)) |
| The directory of the projects and the requests to join (`directory/1`) | [crates/ether-projects/src/directory.rs](../crates/ether-projects/src/directory.rs) |
| Work items from Azure DevOps (`work-source/1`) | [crates/ether-automation/src/work_source.rs](../crates/ether-automation/src/work_source.rs), [html_text.rs](../crates/ether-git/src/html_text.rs) (their HTML to Markdown) |
| Notifications (Web Push) | [crates/ether-notifications/](../crates/ether-notifications/src/lib.rs), the notice in [crates/ether-data/src/notice.rs](../crates/ether-data/src/notice.rs), [web/sw.js](../web/sw.js), [web/src/pwa/push.ts](../web/src/pwa/push.ts) |
| Voice to text: the engine process; its files, limits and routes (`speech/1`); the microphone, the parts, the message box | [crates/ether-speech/](../crates/ether-speech/src/lib.rs); [crates/ether-dictation/](../crates/ether-dictation/src/lib.rs), and with two nodes [tests/dictation.rs](../crates/ether-e2e/tests/dictation.rs); [web/src/lib/dictation.ts](../web/src/lib/dictation.ts), [web/src/lib/mic.ts](../web/src/lib/mic.ts), [web/src/ui/dictate.tsx](../web/src/ui/dictate.tsx) |
| Import from another tool: the bundle, the cleaner, the Claude Code converter, the review, apply; the routes (`import/1`); the thread page | [crates/ether-client/src/import/](../crates/ether-client/src/import/); [crates/ether-import/src/](../crates/ether-import/src/lib.rs); [web/src/lib/feed.ts](../web/src/lib/feed.ts) (`importedFeed`), [import.md](import.md) |
| Cards in the web app | [web/src/ui/ToolCards.tsx](../web/src/ui/ToolCards.tsx), [web/src/lib/cards.ts](../web/src/lib/cards.ts) |
| Schedules and triggers | [crates/ether-automation/src/triggers.rs](../crates/ether-automation/src/triggers.rs) |
| Trusted authors, items from outside | [crates/ether-identity/src/authors.rs](../crates/ether-identity/src/authors.rs), [crates/ether-automation/src/outside.rs](../crates/ether-automation/src/outside.rs) |
| Storage location and moves | [crates/ether-operations/src/storage.rs](../crates/ether-operations/src/storage.rs); the move itself, `move_store` in [store_move.rs](../crates/ether/src/node/store_move.rs) |
| Self-update | [crates/ether-install/src/update/](../crates/ether-install/src/update/) |
| Supervisor: app start, channel, listeners, verify, switch, rollback | [crates/ether-supervisor/](../crates/ether-supervisor/src/lib.rs), [crates/ether-install/src/supervised.rs](../crates/ether-install/src/supervised.rs) |
| What differs between Windows, macOS and Linux: private files, the user's folders, local sockets, process start and signals, the Windows service | [crates/ether-os/](../crates/ether-os/src/lib.rs) |
| Release manifest, keys, archives | [crates/ether-release/](../crates/ether-release/src/lib.rs) |
| The encryption of the stores in the bucket: when, the key of each space, the clean-up of clear objects | [crates/ether-keys/src/store_key.rs](../crates/ether-keys/src/store_key.rs), [crates/ether-core/src/seal.rs](../crates/ether-core/src/seal.rs), [crates/ether-store/src/seal.rs](../crates/ether-store/src/seal.rs) |
| The key of the deployment (stores, saved secret files): sources, record, mesh questions | [crates/ether-keys/src/checkpoint_key.rs](../crates/ether-keys/src/checkpoint_key.rs) |
| The saved files of a run: their pieces, the seal of the secret ones, what a helper gets | [crates/ether-checkpoints/](../crates/ether-checkpoints/src/lib.rs), with a node [tests/checkpoint_key.rs](../crates/ether-e2e/tests/checkpoint_key.rs) |
| Container mode, node key from Key Vault | [crates/ether-config/src/container.rs](../crates/ether-config/src/container.rs), [crates/ether-sign-in/src/key_vault.rs](../crates/ether-sign-in/src/key_vault.rs) |
| Server image and Azure template | [deploy/server/](../deploy/server/Dockerfile), [deploy/azure/](../deploy/azure/main.bicep) |
| Store, leases, bucket, trust, mesh | [ether-store](../crates/ether-store/src/lib.rs), [ether-lease](../crates/ether-lease/src/lib.rs), [ether-bucket](../crates/ether-bucket/src/lib.rs), [ether-trust](../crates/ether-trust/src/lib.rs), [ether-mesh](../crates/ether-mesh/src/lib.rs) |
| ACA sandbox group client and driver, the run image as a disk image | [ether-aca](../crates/ether-aca/src/lib.rs), [crates/ether-sandbox/src/sandbox/aca.rs](../crates/ether-sandbox/src/sandbox/aca.rs) |
| Web app routes | [web/src/router.tsx](../web/src/router.tsx) |
| Web app shell: sidebar (New chat first), Quick chat and its floating (+) button | [web/src/shell/Shell.tsx](../web/src/shell/Shell.tsx), [web/src/shell/Quick.tsx](../web/src/shell/Quick.tsx), [web/src/lib/quick.ts](../web/src/lib/quick.ts) `fabPlace` |
| Keyboard shortcuts, command palette, shortcuts sheet: one list for the keys, the palette rows and the tooltips | [web/src/lib/shortcuts.ts](../web/src/lib/shortcuts.ts), [web/src/shell/commands.ts](../web/src/shell/commands.ts), [web/src/lib/palette.ts](../web/src/lib/palette.ts), [web/src/shell/Palette.tsx](../web/src/shell/Palette.tsx) |
| Demo data (`--allow-seed` only) | [crates/ether/src/seed.rs](../crates/ether/src/seed.rs), [scripts/seed-demo.mjs](../scripts/seed-demo.mjs) |

### The layers of the crates

A crate depends only on crates of its own layer or of an earlier one. So a change compiles and tests only what is above it.

| Layer | Crates | What they are |
| --- | --- | --- |
| 1. Base | `ether-data`, `ether-core`, `ether-api`, `ether-os`, `ether-lease`, `ether-store`, `ether-bucket`, `ether-trust`, `ether-mesh`, `ether-http`, `ether-runs`, `ether-runner-protocol` | The data, the spaces and what all the others share |
| 2. Adapters | `ether-git`, `ether-identity`, `ether-sandbox`, `ether-aca`, `ether-sign-in`, `ether-speech`, `ether-release`, `ether-supervisor`, `ether-usage`, `ether-keys`, `ether-recall`, `ether-work`, `ether-model-hosts`, `ether-run-tokens`, `ether-model-gateway`, `ether-egress`, `ether-checkpoints`, `ether-helpers`, `ether-runner-link`, `ether-run-sandboxes`, `ether-cluster` | One outside system each; `ether-identity`, which finds the credential for a Git host or a cloud; `ether-recall`, what a person or a run may read; `ether-work`, the writes in a project that a route and a tool share; and `ether-cluster`, how the nodes work together; they know no feature |
| For tests only | `ether-testkit` | Between the adapters and the slices: other crates have it only as a dev-dependency |
| 3. Slices | `ether-audit`, `ether-threads`, `ether-outbox`, `ether-projects`, `ether-tools`, `ether-automation`, `ether-files`, `ether-import`, `ether-connections`, `ether-dictation`, `ether-models`, `ether-notifications`, `ether-feeds`, `ether-local-sessions`, `ether-people`, `ether-problems`, `ether-operations`, `ether-pr-watch`, `ether-run` | One crate for each feature ([how to add one](#how-to-add-or-change-a-slice)); a slice never depends on a different slice, on `ether` or on `ether-config` ([decisions.md](decisions.md#the-crates-owner-2026-12-28)) |
| 4. Assembly | `ether-config`, `ether-nodekit`, `ether-install`, `ether-client`, `ether` | The settings, the installer, the client and the node; `ether-nodekit` is for tests only |
| 5. End to end | `ether-e2e` | The tests of the whole node. Nothing depends on it |

- **No re-exports.** A crate names the crate that has the item. A crate can re-export its own modules at its root. Today `ether`, `ether-config`, `ether-install` and `ether-client` have no item of a different crate under their own name. A few lower crates still have one.
- **The check.** The CI job `lint` runs [crate-boundary.sh](../.github/scripts/crate-boundary.sh). It checks the layers of all crates and the re-exports of the four crates above, of `ether-http` and of each slice, and who may switch off the lint of the gate ([Who may ask](#who-may-ask)). A new crate needs a place in its list of layers. Its list of exceptions has one entry today, for the tests of `ether-http`, and can only become shorter.
- **Each crate compiles alone.** Cargo turns on the features of a dependency that any crate of a build asks for. So a crate can use a feature that is not in its own `Cargo.toml`, and nobody sees it until it is built by itself. The job `lint` also runs `crate-boundary.sh each-crate-alone` for the changed crates and the crates that depend on them, on Linux.

### How to add or change a slice

A slice is one feature in one crate: its routes, its state, its background work, its types and its tests. The example is [ether-dictation](../crates/ether-dictation/src/lib.rs) (voice to text). A pull request that changes only a slice tests the slice, and how `ether` connects it ([what runs](#what-a-pull-request-tests)).

**What the crate has**

1. **`Cargo.toml`.** It uses only base crates and adapters, and never `ether`, `ether-config` or a different slice. `ether-testkit` is only a dev-dependency.
2. **The state.** One struct, here `Dictations`. `new` takes the `Arc<Core>`, the `Arc<Gate>` of the node, and only the values that the feature needs, not the config. The crate never sees `App`. The struct implements `HasGate`, so a handler can take `Me`.
3. **The routes.** `routes()` gives an `OpenApiRouter<Arc<Dictations>>`, with its limit of a body. It takes no state, because the API document is made with no node. Its type says which state it needs. If the feature has loops, one more function starts them. Voice to text has none: its engine starts with the first dictation. The notifications have none either: the list of the turns of the node (`ticks.rs`) calls `tick`. It has no setting in the config of a node either. If a feature has one, the slice has its type with the keys and the defaults, and `ether-config` uses it (`UpdateSeed` of [ether-operations](../crates/ether-operations/src/updates.rs)). `new` gets the value from `node/start.rs`. If more crates than the slice read the type, it goes into an adapter or a base crate, as `AdoFeed` of `ether-feeds` is in [ether-git](../crates/ether-git/src/ado_feeds.rs) and `CopilotHosts` of `ether-models` in [ether-model-hosts](../crates/ether-model-hosts/src/copilot.rs).
4. **Which node runs a request.** If it is not simply the node that gets it, the crate has a list `FORWARD` of rules (see [A write](#5-a-write), "Which node"). A new path that a leader serves always names a capability, because a leader of an earlier version does not know the path.
5. **What it needs from other parts.** First look if the base has it already: the data comes from `Core`, and a feature asks another node with `Nodes` of [ether-http](../crates/ether-http/src/nodes.rs), which the state gets as an `Arc<dyn Nodes>`. If not, the crate declares a small trait, and its comment says what each implementation promises. A plain function on the data that several features need goes to `ether-data`, with no trait. Who may read, write or administer a project, a thread or a work item is in the base too: [projects.rs](../crates/ether-http/src/projects.rs) and [threads.rs](../crates/ether-http/src/threads.rs) for a handler, [work.rs](../crates/ether-core/src/work.rs) for code with no HTTP answer. A small state that several features need is in `Core`, as the credentials that a service refused (`core.refusals`).
   A removal of a person asks something of several features: `Leaving` of [ether-people](../crates/ether-people/src/lib.rs) has one method for each. A slice that keeps something of a person in memory gets one there.
   If a different feature only gives this one something to do, they need no trait: it writes an object in the space, and this crate reads it. The type of the object is then in `ether-data`, as the `Notice` of the notifications.
6. **The proof of the trait.** One function checks each promise, and it runs for the fake in the tests of the slice, and for the real implementation where that has what it needs. For `Nodes` it is there: `nodes_contract` in [ether-testkit](../crates/ether-testkit/src/nodes.rs), beside the fake (`FakeNodes`); it runs with real nodes in `ether-e2e`. Voice to text adds what the node with the engine answers (`answers_contract` in [testing.rs](../crates/ether-dictation/src/testing.rs)). That is behind the feature `testing`, because the tests of two crates call it and a folder `tests` cannot be shared. If the real implementation needs no node, its check is in `crates/ether/tests` and uses a `Core` of `ether-testkit`, as `inbox_contract` of [ether-notifications](../crates/ether-notifications/src/testing.rs) in [tests/api.rs](../crates/ether/tests/api.rs).
7. **The tests.** They are one program, `tests/it/main.rs`. It makes a `Core`, a gate, people and a `Client::direct` with `ether-testkit`. `forwarded` sends a request as another node does. Only a test that needs real nodes goes to `ether-e2e`.

**What `ether` gets**

1. **`Cargo.toml`:** the crate, and in the dev-dependencies the one with the feature `testing` if a test of `ether` needs it.
2. **[app.rs](../crates/ether/src/app.rs):** one field with the state.
3. **[start.rs](../crates/ether/src/node/start.rs):** it makes the state, after the gate. If other nodes must know that this node has the feature, it adds the capability of the slice to `caps`.
4. **[api.rs](../crates/ether/src/api.rs), `router_and_doc`:** one `.merge(slice(...))` with the routes and the state. This is the only right place ([Who may ask](#who-may-ask)). A crate with rules also has one line in `FORWARD`, just above.
5. **A trait of the crate:** its implementation is next to the code that does the work, or in a small file with the name of the feature if it needs several features ([notifications.rs](../crates/ether/src/notifications.rs)). If it needs the whole `App`, it holds a `Weak<App>`: `node/start.rs` makes the app with `Arc::new_cyclic` ([people.rs](../crates/ether/src/people.rs)). The one of `Nodes` is in the base (`MeshNodes`), so `node/start.rs` only makes it. If the implementation needs the whole `App`, it holds a `Weak<App>`, because the `App` holds the slice: [local_sessions.rs](../crates/ether/src/local_sessions.rs). The check of such a trait needs a node, so it is in `ether-e2e`.

**What the lists get**

1. **[crate-boundary.sh](../.github/scripts/crate-boundary.sh):** the name in the line `slice`. If a line of `may_allow` moves with the code, change its path.
2. **[groups.txt](../crates/ether-e2e/groups.txt):** the end-to-end tests that a change of the slice needs.
3. **[tests/gate.rs](../crates/ether/tests/gate.rs):** one route in `a_gateway_that_leads_has_the_routes_of_each_feature`, and one in `each_router_keeps_its_limit_of_a_body`. The test of each operation with no session needs no change. If it fails, the router is in the wrong place.
4. This page (the layers and the code map) and [decisions.md](decisions.md#the-crates-owner-2026-12-28).

**When you change a slice,** run `cargo test -p ether-dictation`: it compiles neither `ether` nor a different slice. Then run `cargo test -p ether`: these tests prove how `ether` connects the slices. If you change a promise of a trait, change its comment, its check and both implementations. When you move a type into a slice, keep its name: the name is in the API document, and `web/openapi.json` must stay the same.

### Code for one OS

Code for one OS (`cfg(windows)`, `cfg(unix)`, `target_os`, `std::os::`) is only in `ether-os`, `ether-supervisor` and `ether-release`; the other crates call plain functions of `ether-os`. `ether-os` does not depend on the node. The CI job `lint` checks it, tests included ([os-boundary.sh](../.github/scripts/os-boundary.sh)). So a pull request runs on Linux, and also tests those three crates on Windows and macOS (job `os`) when it changes one of them ([changes.sh](../.github/scripts/changes.sh)). A release tag and a run by hand test every crate on every OS. The installer's plans for each OS ([crates/ether-install/src/install/](../crates/ether-install/src/install/mod.rs)) are data, not code for one OS: their tests check every OS's plan on Linux.

### The tests of a feature

A test of one feature starts no node. It uses [ether-testkit](../crates/ether-testkit/src/lib.rs):

- **`core`** gives a `Core` that leads the deployment space, the team space and each other space that the test asks for. The bucket is in memory, and a start takes about 20 ms. `core_on` takes another bucket, and `core_with` a different address or a company.
- **`person`** stores a person with a session, with the same code as the node (`ether-core/src/people.rs`).
- **`Client`** calls the router of the feature, with no socket or through one that `serve` opens. **`until`** waits for a state.
- **`FakeNodes`** is in place of the other nodes: the test says what each one can do and what it answers.
- **`fake_azure`** is the managed identity endpoint and the Azure OpenAI services, on loopback.
- **`fake_entra`** is a Microsoft Entra on loopback, with a browser that signs in. `gate_of` makes the gate of a company.

What it does not have: a lease, a second node, the gateway, the loops of the node. A test of these starts a node (below). Only tests use `ether-testkit`, and it never depends on `ether`.

### The tests of the whole node

A test that starts a node is slow: it opens stores, holds leases and listens on ports. These tests are in two places:

- **[crates/ether/tests](../crates/ether/tests/it.rs), the program `it`:** that the node is put together right (each route, the sign-in in front of it, the command line), and what needs all of it, such as the upgrade of an old deployment.
- **[crates/ether-e2e](../crates/ether-e2e/tests/e2e.rs), the program `e2e`:** what needs a whole node and several features at once: the run path, the owner of a run, failover, restore, the egress layer, the Git route and the model gateway, the end of a session on two nodes, the move of a store, `ether chat`, how a computer gets `ether`. Nothing depends on this crate. Some of these tests start the real program. Cargo gives a program only to the tests of its own package, so `ether-e2e` has one too: both are only a call of [`ether::cli::main`](../crates/ether/src/cli.rs).

Both take the settings of a test node from [ether-nodekit](../crates/ether-nodekit/src/lib.rs). It does not depend on `ether`: with that, `ether` and its tests would need each other.

Three tests set a value of the whole process, so each is a program of its own in `crates/ether/tests`: `seed`, `container_copy` and `supervised_update`.

### What a pull request tests

The CI job `changes` looks at the changed files ([changes.sh](../.github/scripts/changes.sh)). The jobs `lint` and `rust` then run only for the changed crates and for each crate that depends on them. Cargo gives these dependencies, so a new crate needs no change in CI.

| Changed | Crates that CI checks |
| --- | --- |
| A file in the folder of a crate | This crate and all crates that depend on it. A crate that needs it only for its tests is one of them, but not what is above that crate |
| A file in `tests/` of a crate | Only this crate |
| A test file of `ether-e2e` | Only its group of end-to-end tests, and the groups that use this file |
| A file outside the crates that a crate embeds, such as `runner/local/local-session.ts` | What a change of the Rust file with the `include_str!` selects |
| `runner/` | What embeds the file, the tests of the runner itself, and the end-to-end groups that start it (`runner` and `runpath`) |
| `web/openapi.json` | `ether`: one of its tests compares the file with the code. Its new routes are in the changed crates |
| Only docs, the web app, deploy files, the workflows other than `ci.yml`, files for the sandbox that no Rust code reads, or the version of a release (the same one in `Cargo.toml`, `Cargo.lock` and `web/openapi.json`) | None |
| `Cargo.lock` | The crates that use a changed package, and all crates that depend on them |
| The root `Cargo.toml`, the Rust version, `ci.yml` and its scripts, `scripts/clean-env.sh`, or a file that is not known | All |

- **Files outside the crates.** changes.sh finds each `include_str!`, `include_bytes!`, `include!` and `#[path]` that leads out of its folder. A change of that file counts as a change of the Rust file with this line. If the line is in a unit test, only the tests of that crate run. changes.sh cannot find what a test reads while it runs, such as `deploy/server/Dockerfile`: the list `reads` there has these files. Its test ([changes.test.sh](../.github/scripts/changes.test.sh)) fails when the path of an `include` is not plain text, and when a Rust file that it does not know reads files from outside its crate.
- **`ether`.** It depends on every feature crate and connects them, so a change of any of them runs all its tests. They take less than a minute.
- **`Cargo.lock`.** [lock-changes.sh](../.github/scripts/lock-changes.sh) compares it with the one before. A changed package can turn on features in all packages below it, and the file does not say which: so these count as changed too. For that reason a new version of a package with few dependencies selects some crates, and one of `reqwest` nearly all. A crate that starts to use a package that was there before is only a change of this crate, if a different crate asked for the same features. A new version of a crate of the workspace (but for a release) and a new form of the file select all crates.
- **End to end.** `ether-e2e` depends on every crate, so by its dependencies it would run each time. In place of that, [groups.txt](../crates/ether-e2e/groups.txt) gives each group of its tests the crates that it needs a run for. A change of one of those crates runs the group; a change of `ether` or of a base crate runs all groups; so does a file that selects all crates. A change of a test file runs the groups that are made of it or use it: `slots.rs` is a part of `owner`, and `files`, `tools` and `work` use `import.rs`. changes.sh reads that from the `#[path]` and `crate::` lines. The root of the program (`e2e.rs`), the `Cargo.toml` and a file that no group uses run all groups. On a pull request the job `end-to-end` runs them, and the job `rust` leaves them out. Each crate of the workspace is in the list: a crate that no group proves is in the line `none`, with the reason. changes.test.sh fails for a crate or a test file that is missing there, and for a name that does not exist. It also reads the files of each group: a group needs each crate that they name, and each one that owns a route whose path they have. Of 43 groups, 31 need `ether-people` (nearly every test claims a node), and `ether-threads` and `ether-models` 21 each.
- **What a pull request can miss.** A change of a crate that is not in the line of a group can still break that group, if the group uses it only through the background work of a node. No script can prove that there is none. The run on `main` finds it, so look at that run after a merge.
- **After the merge.** On `main`, for a release and for a run by hand, all crates are tested on every OS, with every end-to-end group. Each night the groups that depend on time run many times ([repeat.sh](../.github/scripts/repeat.sh)).

## Keep this page current

A pull request that changes how a part works updates this page and [architecture-drift.md](architecture-drift.md) in the same pull request. See [CONTRIBUTING.md](../CONTRIBUTING.md#architecture-changes).
