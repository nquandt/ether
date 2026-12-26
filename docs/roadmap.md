# Goals and roadmap

This file keeps what we want Ether to do, in order. [v1-progress.md](v1-progress.md) tracks the slices that are built. [decisions.md](decisions.md) keeps the reasons.

## Goal now: a working V1 for one person

The owner runs Ether every day on their own computer, as a system service, reached from a laptop and a phone:

- a team agent opens a PR on GitHub as the deployment's GitHub App, and fixes it from CI results and review comments;
- the personal space with the Assistant;
- sign-in on a new device by approval from a signed-in device;
- the node updates itself from signed releases;
- the web app updates itself and recovers from an expired sign-in at the proxy in front of it.

The personal setup must work smoothly before a team or work setup.

## State (2026-12-20)

- Works: a system install on Windows behind a tunnel and an access proxy; a run on a real GitHub repository through the GitHub App, with its PR and passing checks; Settings; the phone layout; sign-in on a new device by approval.
- Done: the bounded node stop, the self-updater, web app updates and proxy re-sign-in, the PWA screen height and narrow-width fixes.
- Checked on real Azure Blob: the bucket and referee contract suite (account key and SAS).
- Checked on real Azure Blob: two nodes on one store, on two computers: failover on a clean stop (about 3 s) and on a kill (22 to 30 s), the stopped node back as a follower. See "Two nodes on a shared store" in [install.md](install.md).

## Next

1. **Releases.** The owner makes the release signing key and sets it as a repository secret; the public key goes into the code; the first tagged release; one manual reinstall. After that, the owner's deployment uses the `auto` update policy.
2. **Cloud storage nudge.** A node with a local folder bucket shows a clear prompt: "Your data is only on this computer. Add cloud storage." A short form sets Azure Blob, R2 or S3, tests the connection, then moves the store. All three have a free or almost free tier at this size. Done: Settings → Nodes and storage, `ether storage`, the move checked on Azurite and on a real Azure container; real R2 and S3 not checked yet.
3. **A second node.** Move the owner's store to Azure Blob, add a second computer as a node, run the tunnel connector on both (replicas), and check that the phone still works when the first computer shuts down.
4. **"Reach your Ether" guide**: localhost, LAN, Tailscale, a tunnel with an access proxy, dev tunnels. The `ether doctor` check of the public address is done (2026-12-23): DNS, TLS, this deployment, the event stream ([install.md](install.md#check-the-public-address)).
5. **Optional tunnel helper:** `ether install --tunnel-token …` installs the tunnel connector next to the node as its own service. The tunnel, DNS and access rules stay in the provider.
6. **Recall across projects** (decision 2026-12-20): a full-text index in each space file, `GET /search` and the search page, the Assistant's recall tools, and archive a project (read-only, never deleted). Done (PR #48); see slice 11 in [v1-progress.md](v1-progress.md).
7. **Supervisor and app** (decision 2026-12-20), after the project access checks and the personal space encryption: a small `ether-supervisor` that the service manager runs, and the app with fewer rights. **Updates with no downtime on one node** are part of this item: the supervisor holds the listeners, starts the new version next to the old one, hands the listeners and the store leases over (writes pause only for the handover), and rolls back. Service settings are repaired with no admin step. One admin step per install to move (`ether install --scope system` again). See "Supervisor and app" in [decisions.md](decisions.md) and slice 1f in [v1-progress.md](v1-progress.md).
8. **The runner in the sandbox, local kinds first; Ether in the cloud later** (decision "Runner in the sandbox", 2026-12-20). The local part is V1. The ACA group was planned for after V1; it is built too (2026-12-21). First, for Docker, microsandbox and Host: `ether-runner` in the sandbox image (Pi as `pi --mode rpc -na` inside the sandbox, the SDK after a gate test; Ether's harness-neutral protocol; the workspace cloned and pushed in the sandbox; a local sandbox kept for an idle window after a turn, then parked), a Git proxy on the node (the credential added on the way out, only the run branch pushed, an optional mirror cache), egress deny with one endpoint, and a local sandbox group per machine (the same interface as the ACA sandbox group, an egress proxy that adds the runner token, one conformance suite), with dispatch across local nodes by the run lease and advertised capacity. Milestone 1: one real local run that survives a node kill with one PR and no sandbox left. Later, by the work team: the Azure Container Apps sandbox driver and milestone 2, the same run in the cloud. The Ether server image (one replica, the node key from Key Vault, SQLite on local disk, updates by image tag, no supervisor), container mode, the Bicep template (with an optional module for the group, `Microsoft.App/sandboxGroups@2026-07-01`) and a read-only preflight are in review (slice 1g in [v1-progress.md](v1-progress.md), [deploy-azure.md](deploy-azure.md)); a test deployment on Azure proved the Key Vault and Blob paths and the sandbox group; the sandbox listener in an internal environment is still to prove. See [design/remote-runner.md](design/remote-runner.md).

## What the import showed (2026-12-20)

We read the shapes of real agent sessions of one project in another tool, to design the import ([import.md](import.md)). They show what a project produces besides PRs, and what Ether lacks to hold it. Today a space has threads, messages, work items, runs, questions and answers, and the recall index; it has no files, notes or memory, and agents have three hand-written tools.

| Feature | When | Why, and the cost |
| --- | --- | --- |
| **Import** (bundle, cleaner, Claude Code converter, `ether import`). Done 2026-12-23 ([import.md](import.md)) | V1 | Small: a converter, a cleaner and an apply step over the existing API. It is the fastest way to give the Assistant real history. |
| **First agent tools** (the registry, the tools of the runner's Pi adapter (a generic extension while it runs RPC mode; decision "Runner in the sandbox"), the core set; `/gw` off the public origin) | V1 | The registry replaces hand-written tools before there are many. The core set wraps routes that exist. The listener move closes a real gap. See "Agent tools" in [decisions.md](decisions.md). |
| **Plain artifacts in threads**: files (HTML pages, images, JSON) stored in the space, versions, a plain viewer (HTML in a sandboxed frame, images inline). Done 2026-12-23 ([decisions.md](decisions.md#files-that-an-agent-shows-2026-12-23)); the import fills it | V1 | The sessions made many HTML pages and images; without a place for them, import loses the main output. Cost: object storage in the bucket per space, a files table, one viewer page. No editing. |
| **The MCP endpoint per run token** | V2 | Only Pi runs in V1; the endpoint matters when a second harness comes. The registry makes it cheap then. |
| **Notes and memory**: project notes, decisions as their own objects, memory files that agents read at start and write with a tool | V2 | Agents need a durable place for what they learned, beyond threads. Cost: two object kinds, the tools, rules for who writes what, and the UI. Import keeps notes as read-only files until then. |
| **Richer artifacts**: diagrams rendered, a board tool to change design canvases (looking at a `canvas.json` is done, 2026-12-25), comments on an artifact, a diff between versions | V2 | Useful for design work, but each kind is its own viewer. The plain viewer covers the first need. |
| **Indexable types and search** over files and notes (and their text in recall), with filters by type | V2 | Recall indexes threads and items today. Files and notes join the same FTS5 index once they exist. Cost: text extraction for HTML and Markdown; no new index. |
| **Outside MCP connectors** for a person or a project, through the gateway | V2 | Wanted for real work (trackers, docs, design tools), but each one brings secrets, scope and audit to get right. The gateway and the registry are the base; build them first. |
| **Code search** in the indexed types (files of the project's repos) | V3 | A good code index is large work (many repos, branches, updates). Agents can search the clone in their sandbox meanwhile. |
| **A code graph**: symbols and references, for agents and the Assistant | V3 | High value for large repos, high cost: parsers per language, updates on every push, storage. Not V1. Pick an existing indexer (an LSP index format or a tree-sitter graph) behind an adapter when the time comes. |

## After V1

- **A local session that starts from the web** (decision 2026-12-25), for a computer whose person turned it on there. `ether chat` is built ([design/local-sessions.md](design/local-sessions.md)).
- **Event intake** for webhooks (see decisions): a Cloudflare Worker with a queue first, then an Azure Function with Service Bus. Polling slows down while the intake is healthy; catch-up stays.
- A real OIDC provider check, and an Azure DevOps check on a real project.
- Passkeys.
- Code signing of release archives.
- **End-of-thread summary** (recall, part 4): when a thread ends, a short summary (decisions, costs, plan) is written into the thread and indexed, so recall finds the gist first.
- **A space file per project** (recall): today every project lives in the one team space file. When a project gets its own file, its index moves with it, and an archived project's file needs no leader: reads and search come from its last copy in the bucket.
- **Storage credentials after Entra V1** (decision 2026-12-21): a service principal with a certificate that Ether rotates; a SAS or the account key as a "simple mode", with a warning 30 days before a SAS expires and an encrypted hand-over of the credential to a joining node after its certificate check.
- S3 with AWS IAM federation (STS AssumeRoleWithWebIdentity) and AWS compute roles; R2 stays key-based.
- **A channel per sandbox to the gateway** (decision "Gateway limits", 2026-12-20): vsock for microsandbox, a Unix socket for Docker on Linux, with a sandbox network allowlist; the port stays as the fallback for Docker Desktop, where the gateway cannot tell containers apart.
- **The Git route, what is left** (row 3h in [v1-progress.md](v1-progress.md)): the runner in the sandbox clones and pushes through the route, and the node-side clone goes (the runner slice); the run token bound to the runner's connection, not only to its source; protected branches on Azure DevOps (today only its default branch is guarded); the "rewrote history" check of the Push step; a size cap and eviction for the mirror cache, a fetch into it after a push, and a read-only reference to it for local sandboxes; an API and a Settings form for a project's Git policy (`Project.git`); a test of the open-call limit through real Git; a check against github.com and dev.azure.com.
- **Egress filters, V2 and V3** (row 3j in [v1-progress.md](v1-progress.md); [decisions.md, Egress layer](decisions.md#egress-layer-2026-12-21)): on the egress gateway's `EgressFilter` hook, secret redaction, HMAC tokenization of values that must not leave, and filters a team adds. With them: REST writes under rules per route, the ACA rewrite with the listener on port 80, and the `egresscall` records in the audit view.
- **Toolchains and feeds, what is left** (the first part is in [decisions.md, Egress layer](decisions.md#egress-layer-2026-12-21)):
  - **A private container registry** (ACR with an Entra token): only when a sandbox can build or pull images (Docker in a sandbox). Private package feeds work: Azure Artifacts, and any other feed with a stored credential ([decisions.md](decisions.md#egress-layer-2026-12-21)).
  - **A cache of the installed tools** (and of packages), so that a new sandbox does not download them again.
  - **A setup command per project** (for example `dotnet restore`), after the install of the tools, on the same time limit, output and failure handling ([runner/src/setup.ts](../runner/src/setup.ts)).
  - Note: `Project.needs.image` only selects the nodes that have that image. It does not choose the image of the sandbox: every project runs in the one base image ([decisions.md](decisions.md#egress-layer-2026-12-21)).
- **Inference identity, V2 or V3** ([decisions.md](decisions.md#whose-quota-a-model-call-uses-owner-2026-12-21)). Not started; it waits for a team that needs it:
  - **An adapter per company gateway.** Foundry and Azure AI Gateway work with the one identity of the node ([decisions.md](decisions.md#azure-openai-with-the-nodes-identity-2026-12-23)); this is the step after it. Ether knows which run, and so which agent or person, a sandbox serves. The adapter gives the call that identity, so the gateway can apply the right quota.
  - **A rule for who pays, set by the owner:** the person, the agent, or a choice per project or per kind of request.
  - **Agent connections without a stored key:** an Entra token of the agent's identity, or another OAuth exchange.
  - **More personal logins in the web client** for deployments on servers (today: GitHub Copilot; a Pi login needs `pi auth login` on the node). Check each provider's terms first.
  - **An own OpenRouter key for a person.** The node calls the endpoint from inside the deployment's network, so this needs a list of permitted hosts, not a free URL.
  - **Agent metrics:** use per agent, model and day, an export, and real prices per connection.
- The items in "Not in V1 yet" in [v1-progress.md](v1-progress.md).
- **Before real teams** (from the work team's ACA hand-off, 2026-12-20; project authorization is PR #72):
  - **Offboarding:** done ([decisions.md](decisions.md#remove-a-person-2026-12-23)). Open: what happens to a removed person's personal space in the end (export, delete).
  - **An audit view:** done ([decisions.md](decisions.md#the-audit-2026-12-23)). Open: tool calls, and the steps of a person in Settings (who removed whom, who changed a key).
  - **A restore drill on Azure:** the restore into an empty deployment is tested in CI with a folder store ([deploy-azure.md](deploy-azure.md#restore-a-deployment-from-a-backup)); the Azure steps are not run yet.
  - **Separate deployments for separate trust boundaries:** one deployment per team or company, not shared spaces across them.
- **The ACA sandbox group** is built and seen live (2026-12-21): see [deploy-azure.md](deploy-azure.md#runs-on-the-sandbox-group).

## Maybe never

- **Replication of the store across nodes with no shared store** (each node keeps a copy and they sync when online). It needs a quorum or merge rules, and runs, leases, PR ownership and one-time actions do not merge safely. A shared bucket stays the source of truth; an always-on "home node" covers the case of a team whose laptops all close at night. This is a separate project, if ever.
- A direct webhook path from a Git host to a node.
