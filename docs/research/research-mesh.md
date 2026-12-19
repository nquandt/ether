# Ether research: team mesh, membership, coordination, shared compute

Date: 2026-12-18. Research only, no code.

Legend: **[V]** = verified this session against the cited page or source. **[K]** = from prior knowledge, with a source URL that was not re-read this session. **[I]** = my inference or recommendation.

---

## 1. The GitHub Next project: Ace

### What it is

The project is almost certainly **Ace** from GitHub Next. It is not on the githubnext.com project list: /projects/ shows 39 projects and Ace is not one of them [V]. It does have its own site and repo:

- Site: https://ace.githubnext.com/ [V]
- Repo: https://github.com/githubnext/ace, MIT. Repo created 2026-10-02, last push 2026-11-23, not archived (GitHub API) [V]
- Talk: "Universe 2026: What's Next with GitHub Next", https://githubnext.com/talks/whats-next-with-github-next/ [V]
- Earlier talk (Maggie Appleton), "One developer, two dozen agents, zero alignment": https://githubnext.com/talks/one-developer-two-dozen-agents-zero-alignment/ and https://maggieappleton.com/zero-alignment (seen in search results only)

### How it differs from what the owner remembers

The memory is close but not exact. Ace does **not** schedule workloads onto "whoever has capacity". The architecture doc says it directly: "Channels never start on the other host" [V]. Ace is a multiplayer tool: each teammate runs a host, teammates join and drive each other's agents, and the directory lists every host's channels.

### History

- **Ace v1** was a cloud service that looked like Slack. Each channel was an agentic session backed by a cloud microVM with its own branch. The talk says the cloud sandboxes built for it "now power Copilot cloud sandboxes" [V].
- **Ace 2** dropped the cloud VM because "cloud sandboxes are not our machines": no local tools, no computer use, and no previews for native or embedded work. It is local-first, ships as a native macOS app plus a Bun host, and is open source. Ace will "not operate a hosted service" [V].

### Architecture (from docs/architecture.md in the repo) [V]

**Hosts and channels**
- Every machine runs the same `apps/host` (Bun) process: the CLI, channel workers, the channel catalog and the local transport.
- A **channel** is one pi-durable Session: one worker process over one SQLite file, with lanes as git worktrees. A crash resumes from pi checkpoints.
- A channel lives on exactly one host. When that host sleeps, the channel is listed but shown offline.

**Shared services ("cells")**
- These run as Cloudflare Durable Objects or as `celld` on a team machine.
- **Directory**: the hosts and where each channel lives. It stores no channel content. One host can serve it on the tailnet over `bun:sqlite`.
- **Lobby**: one per project. It handles presence and a lifecycle event buffer with a per-project `seq`.
- **Hosted channels**: one Durable Object per channel, with tools running on a "workspace" host that dials out to the object.
- **Cloud compute (beta)**: containers that serve the workspace.

**Moving a channel**
- This is manual (`ace move`), and only for idle channels.
- The protocol is a fence on the record (`moving`), then a snapshot export (an allowlist of pi tables, at most 32 MiB, with a SHA-256 digest), then import (stored inactive), then activate. The source is frozen or parked. Any step that fails before activation lifts the fence.
- There is no automatic failover.

**Network**
- Tailscale. "The tailnet is the team and the sole authority for team membership."
- A host names each caller with `tailscale whois` and refuses callers without access.

### Trust model [V]

- Agents run as the host user. "Channels and lanes are not security sandboxes."
- Collaborator agent invocation is off by default. Turning it on "states that teammates can run commands as the owner on this host."
- Model keys stay in the owner's keychain. Calls go straight to the provider.
- Project access is decided by GitHub repo read access (checked with the deciding host's `gh`, cached for 5 minutes) plus explicit shares.
- The team services trust **hosts**, not people. Hosts present HMAC-SHA256(`ACE_SECRET`, tailnet).
- Known limits, quoted from the doc: "project access is cooperative ... not against a teammate who tampers with theirs". Anyone holding `ACE_SECRET` can read every listing and post to any hosted channel. "The tailnet scope is not a security boundary." Per-person credentials are an open issue (#511).

### Lessons for Ether [I]

- Ace validates the "every machine runs the same host daemon" idea, and the move-with-fence-and-digest protocol.
- Ace deliberately avoided automatic placement and failover. It solved "work while my laptop is asleep" with an always-on cell (a Durable Object or celld) plus cloud compute, not with peer takeover.
- Its weakest point is one shared team secret. Ether should use a per-node key (the iroh node ID) and per-member authorization instead.

### Closest other projects if Ace is not the one

- GitHub Next **Realtime GitHub** and **Collaborative Workspaces**: multiplayer prototypes, archived [V, from the projects list].
- **Chopin**: real-time multiplayer agentic planning [V].
- None of them does peer-to-peer compute placement.

---

## 2. Cryptographic group membership and secret sharing without a central server

### Ink & Switch Keyhive and Beelay

Sources: https://www.inkandswitch.com/keyhive/notebook/, the BeeKEM paper https://eprint.iacr.org/2026/1434

**Join** [V]
- Principals are Individuals (one Ed25519 key) or Groups (which can nest). A person can be a group of their devices, and a document is a group too.
- Access is granted by signed delegation certificates with a level: Admin, Edit, Read or Relay. A delegation cannot exceed the delegator's own level.
- A device is added as a membership change.

**Revoke** [V]
- A revocation is a signed operation with its own authority and provenance. It cuts off access that flows through the revoker.
- The membership graph is a CRDT, and revocation needs no coordination.
- Open problem stated in the notes: "what should happen if the admins concurrently revoke each other".

**Secrets** [V]
- BeeKEM is a concurrency-tolerant continuous group key agreement (CGKA) modeled on MLS TreeKEM. The root secret derives the keys that encrypt document chunks.
- Removing a member blanks their path in the tree.
- Post-compromise security comes from rotating leaf keys.

**Sync** [V]
- Beelay is a signed RPC sync protocol that works over any confidential transport. It syncs the membership graph first, then the document collection, then individual documents.
- The relay holds only ciphertext.

**Limits** [V]
- Pre-alpha, not audited (notebook entry 04, March 2025). The later entries are design and proofs, not a release.
- "if someone has the data and the symmetric key, then they have the ability to read that data", so revocation does not cover past data.
- "Keyhive as a whole does not" provide forward secrecy.

### Tailscale Tailnet Lock

Source: https://tailscale.com/kb/1226/tailnet-lock [V]

- **Join:** a new node key must be signed by a trusted Tailnet Lock key held on a "trusted signing node". You need at least 2 and can have up to 20. Signing is done with `tailscale lock sign`, a signing link, or a pre-signed auth key. Until then the node shows as "Locked out".
- **Trust store:** the Tailnet Key Authority (TKA) is a cryptographic chain of key-set changes that every node verifies. A compromised coordination server cannot add nodes.
- **Revoke:**
  - `tailscale lock remove` is for keys that are not compromised. The remaining signer re-signs the affected nodes by default.
  - `tailscale lock revoke-keys` is for compromised keys. Several signers co-sign it, and nodes signed by the revoked key lose authorization.
- **Recovery:** 10 disablement secrets, each shown only once.
- **Secrets:** none. It controls membership only; WireGuard gives pairwise encryption.
- **Limits:** keys live on devices; Android cannot be a signer; it cannot be combined with device approval.
- **Pattern for Ether [I]:** an append-only signed log of trusted admin keys, plus a per-node signature that every peer verifies locally. This is the closest fit to Ether's "node ID = public key".

### Syncthing

Sources: https://docs.syncthing.net/dev/device-ids.html and https://docs.syncthing.net/users/untrusted.html [V]

- **Join:**
  - Device ID = SHA-256 of the device's TLS certificate (DER).
  - After the TLS handshake, a peer computes the remote ID and drops the connection if that ID "is not in its configuration". In practice both sides add each other.
  - The "introducer" flag lets one device propagate device IDs to others [K] (https://docs.syncthing.net/users/introducer.html).
- **Revoke:** remove the device from the config. There is no key rotation for data the device already has.
- **Secrets:** "untrusted" devices get folders encrypted with a per-folder password (scrypt over password and folder ID, then XChaCha20-Poly1305 and AES-SIV). Sizes and the folder ID still leak. The feature is beta.
- **Limits:**
  - Authorization is pairwise, with no group or log.
  - The per-folder password is shared by every trusted device, and changing it means re-syncing.
  - Directly relevant to Ether: a host that stores data for others without being able to read it.

### MLS (RFC 9420)

Source: https://www.rfc-editor.org/rfc/rfc9420.html

- **Join:** a member sends Add proposal + Commit, and the newcomer receives a Welcome built from their pre-published KeyPackage [V, sections 3 and 3.2]. An Authentication Service validates credentials. A Delivery Service routes messages and is mostly untrusted [V].
- **Revoke:** Remove proposal + Commit starts a new epoch. Fresh entropy goes only to the remaining members [V].
- **Secrets:** a per-epoch group secret via TreeKEM. There is forward secrecy and post-compromise security through periodic updates [V].
- **Limits:**
  - "A group has a single linear sequence of epochs" [V].
  - Concurrent commits must be ordered by a server or a consensus step (section 14, "Sequencing of State Changes") [K].
  - So MLS needs a sequencer, which is the same problem as Ether's leader.
  - Implementations: OpenMLS (Rust) [K].

### Willow and Meadowcap

Source: https://willowprotocol.org/specs/meadowcap/ [V]

- **Join:**
  - Capabilities are delegation chains. Example from the spec: "Alfie can mint a new capability for Betty by signing his own capability together with her public key."
  - Each capability can be restricted by subspace, path prefix and time range.
  - Namespaces are either "owned" (everything traces to the namespace key) or "communal" (each subspace belongs to its author key).
- **Revoke:** there is no explicit revocation. The spec's pattern is short-lived capabilities ("valid for one week") that the owner declines to renew, plus overwriting entries with future timestamps.
- **Secrets:** none built in. Read access is enforced by the replication layer: peers send data only to holders of a valid read capability.
- **Limits:** no revocation before expiry. Pattern for Ether [I]: short-lived, renewable member capabilities signed by a team admin key.

### iroh-docs, iroh-gossip, iroh-blobs

**iroh-docs 0.101** (https://docs.rs/iroh-docs/latest/iroh_docs/) [V]
- A namespace is a keypair. `NamespaceSecret` is "a token of write capability". `NamespaceId` is the public ID.
- Entries are signed by an author key.
- A `DocTicket` holds the namespace key (secret or public) plus peer addresses.
- Sync uses range-based set reconciliation.
- Revocation is not described. [I] A leaked NamespaceSecret cannot be revoked; the only remedy is a new namespace.

**iroh-gossip 0.103** (https://docs.rs/iroh-gossip/latest/iroh_gossip/) [V]
- Topics are 32-byte IDs, joined via bootstrap `EndpointId`s. It uses HyParView and PlumTree.
- The docs describe no member authentication or authorization. [I] You need app-level filtering: endpoint hooks plus signed messages.

**iroh-blobs** [K] (https://docs.rs/iroh-blobs)
- A ticket = BLAKE3 hash + provider address.
- Anyone who can reach the provider and knows the hash can fetch, unless the provider filters peers.
- Content is verified by hash. There is no read secrecy beyond reachability.

### magic-wormhole and PAKE pairing codes

Source: https://magic-wormhole.readthedocs.io/ [K]

- **Join:** a short human code (for example `7-guitarist-revenge`) feeds SPAKE2 through a rendezvous ("mailbox") server. Both sides end up with a strong shared key, or detect the attacker after one online guess. A transit relay carries the bulk data.
- **Revoke:** not applicable; it is one-shot.
- **Use for Ether [I]:** device or member enrollment. The code bootstraps an exchange of iroh node IDs, and an admin then signs the new node.
- **Limits:** needs a rendezvous point (or iroh direct plus a relay). Online-guess security depends on code entropy and one try per code.

### Signal and Matrix device verification

Sources: Signal https://signal.org/docs/ (Sesame and linked devices); Matrix spec https://spec.matrix.org/latest/client-server-api/#device-verification [K]

- **Join:**
  - Signal: a new linked device scans a QR code shown on the primary device, which carries a provisioning key.
  - Matrix: cross-signing (a master key signs a self-signing key, which signs devices). A new device is verified by QR scan or by SAS, where both screens show the same 7 emoji or decimals derived from an ECDH exchange.
- **Revoke:**
  - Signal: unlink the device.
  - Matrix: delete the device or reset cross-signing. Megolm room keys rotate when membership changes.
- **Secrets:**
  - Matrix Megolm: each sender's session key is shared to each recipient device over pairwise Olm (a per-group key wrapped to each member's public key).
  - Signal groups: pairwise sessions, with sender keys for large groups.
- **Limits:** these are user-facing verification steps with a homeserver or Signal server for delivery.
- **Pattern for Ether [I]:** QR or SAS confirmation when a member adds a node, and Megolm-style per-group keys wrapped to each member's node key.

### Synthesis for Ether [I]

- **Membership:** a per-project signed, append-only membership log (TKA-like or Keyhive-like) of node IDs. Admin keys sign adds and removes, and it is replicated to every member node.
- **Enrollment:** pair by PAKE code or QR/SAS.
- **Connection gate:** enforce the log in iroh `after_handshake`.
- **Secrets:** a project key per epoch, wrapped (HPKE) to each member node's key. Re-key on every removal. Revocation never reaches past data, so secrets must be rotated at the source (rotate the PAT or Key Vault secret), not just re-wrapped.

---

## 3. iroh specifics (current: v1.7.0, released 2026-12-10)

Version from the GitHub releases API and crates.io [V].

### Is the remote node ID authenticated by TLS?

Yes [V].

- iroh's TLS module offers one mechanism: Raw Public Keys per RFC 7250 (https://docs.rs/crate/iroh/1.0.0/source/src/tls.rs). This replaced the self-signed-certificate scheme in v0.34 (https://iroh.computer/blog/iroh-0-34-0-raw-public-keys).
- The crate docs say each endpoint has "a unique SecretKey used to authenticate and encrypt the connection". When dialing, the `PublicKey` is used "to ensure the connection is only established with the intended peer" (https://docs.rs/iroh/latest/iroh/).
- The EndpointId *is* the Ed25519 public key [V for "PublicKey, also known as the EndpointId"; Ed25519 is K].
- On accept, the peer's ID is authenticated, but *authorization* is left to the application [V].

### How to reject unknown peers before protocol handlers run [V]

**`EndpointHooks`** (https://docs.rs/iroh/latest/iroh/endpoint/trait.EndpointHooks.html), installed with `Builder::hooks`:
- `before_connect(&EndpointAddr, alpn) -> BeforeConnectOutcome`: outgoing only. A Reject aborts "before any packets are sent".
- `after_handshake(&Connection) -> AfterHandshakeOutcome`: incoming and outgoing. It runs once TLS completes, when the remote endpoint ID and ALPN are known. A Reject closes the connection with an error code and reason.
- Hooks run in order, and the first Reject stops the chain.
- Caveat from the docs: "NAT traversal starts before this hook runs", so a rejected peer may already know your direct addresses.
- **This is the right place for the membership-log check.**

**`iroh::protocol`** (https://docs.rs/iroh/latest/iroh/protocol/index.html):
- `Router` and `RouterBuilder` dispatch connections by ALPN to `ProtocolHandler`s.
- `ProtocolHandler::on_accepting(Accepting)` is "an early interception point to accept or reject a connection". `accept(Connection)` runs per connection on a spawned task.
- `IncomingFilter` / `IncomingFilterOutcome`: "early filtering of incoming connections before the handshake completes". [I] Before the handshake the peer ID is not yet proven, so use this for rate or IP limits and use `after_handshake` for identity.
- No `AccessLimit` type appears on the current docs page [V]. There may have been one in earlier versions [unverified].

**ALPN:** use separate ALPNs per Ether protocol (for example control, workload stream, blobs) so that one hook can apply rules per protocol.

### Relay trust [V]

Sources: https://docs.iroh.computer/concepts/security-privacy, https://docs.iroh.computer/concepts/relays

- Relays forward end-to-end encrypted QUIC and cannot read payloads.
- They do see metadata: endpoint IDs, IP addresses, which endpoints are paired, timing and relayed volume.
- Self-hosting gives control of the path and metadata, but not of contents.
- iroh-relay 1.0 can call an external HTTP service with each connecting endpoint's ID to authorize it (relay access control).
- n0 runs public relays by default.
- [I] For Ether: self-host a relay per enterprise deployment, or use the n0 relays for small teams. Either way, a relay is never a trust anchor.

---

## 4. Coordination when most nodes are off

### Can a single-writer leader be safe without a referee or quorum?

**No** [K and I]. With no shared linearizable referee (a bucket lease, a lock service, a cell) and no majority quorum, two partitioned nodes cannot tell "the peer is dead" from "the peer is unreachable". Both will act as leader, so split brain is unavoidable (FLP/CAP reasoning).

Fencing tokens help only when the *resource* checks them. See Kleppmann, https://martin.kleppmann.com/2016/02/08/how-to-do-distributed-locking.html [K]: the lock service hands out monotonically increasing tokens, and the storage rejects stale tokens. In Ether's draft, the bucket is both the lock and the storage that checks the epoch, so the draft is sound **when the bucket is reachable**. Things to check:

- Azure Blob lease durations are 15–60 s or infinite [K].
- Writes must carry the lease ID or an ETag condition, so the blob itself fences.
- Per the owner's memory, Azurite is not proof; test on real Azure Blob.
- LiteFS took the same approach with a Consul lease, and it is in the same family [K].

Majority quorum (Raft) with 2–6 mostly sleeping laptops is usually *unavailable*: 4 laptops plus a Mac mini need 3 of 5 up. A Raft witness or arbiter only helps if it is always on, and then it *is* a referee.

### What leaderless and local-first systems do instead [K]

**CRDT state (Automerge https://automerge.org, Loro https://loro.dev, cr-sqlite, iroh-docs)**
- Every node accepts writes, and merges are deterministic.
- Good for catalogs, chat, settings, membership logs and presence.
- Bad for "exactly one runner of workload X" or "spend this budget once": CRDTs cannot enforce uniqueness or invariants.

**Per-object owner (home node)**
- Each object (a workload or session) has exactly one owner, the node that created it or the one currently running it. Only the owner writes its state, and others merge read-only copies.
- This is Ace's model: one channel, one host, one SQLite file [V].
- Ownership transfer is an explicit handoff with fence, snapshot and activate (Ace `ace move` [V]), which needs both parties, or a referee if the owner is gone.

**Durable-Object-like cells**
- One single-threaded instance per ID, placed by an always-on platform. Cloudflare Durable Objects guarantee one live instance per ID [K].
- This is a referee in disguise, and it is what Ace uses for shared state [V].

**Escrow and reservations**
- Pre-split scarce quotas (CPU slots, budget) across nodes so each can spend its share offline (escrow transactions) [K].

### Recommendation for 2–6 laptops plus an optional always-on box [I]

1. **Drop the single team-wide writer for most state.** Use a replicated CRDT/log document per project, signed and synced over iroh:
   - membership log
   - node registry and capacity adverts
   - workload catalog and specs
   - presence
   - Any node can write, and every node holds a full copy. Work goes on with one node up.
2. **One owner per workload.** A workload record carries `owner_node` and `epoch`. Only the owner runs the sandbox and writes its run state. The runtime state of a running workload lives on its owner (Ace-style SQLite per workload) and is checkpointed to the bucket so another node can resume.
3. **Takeover needs a referee.** Use a conditional write (ETag/lease) on the project's bucket object `workloads/<id>/owner`, with `epoch+1`. The bucket is the cheapest always-on referee and needs no box. If the team has an always-on Mac mini and no bucket, the mini can be the referee. That is a single point, but it is honest: when it is down, nobody takes over.
4. **Self-fencing.** An owner that cannot renew its lease within T stops the workload (kills the sandbox, keeps the checkpoint). The new owner waits at least T plus clock-skew margin before starting. This is standard lease semantics, and laptop sleep means the clock jumps, so check against a monotonic clock on wake.
5. **During a network split:**
   - **Side that can reach the referee:** may take over expired workloads, start new ones, and write.
   - **Side that cannot:**
     - Keeps running the workloads it already owns until its lease lapses, then pauses them.
     - Starts new workloads only if they are "local-only" (personal workspace on the owner's own node, no takeover). [I] Optionally it may start new team workloads in a provisional state that it owns. They cannot conflict, because they have new IDs.
     - Never takes over another node's workload.
   - **Catalog (CRDT) edits:** continue on both sides and merge on heal.
   - **Side effects** (git push, PRs) are naturally idempotent or keyed by workload ID and epoch. An external effect from a stale epoch should be rejected where possible, for example by including the epoch in the branch or ref name, or by checking with the referee before push.
6. **No referee at all** (pure LAN, no bucket, mini off): the system degrades to "each workload stays where it is; no failover". This is still safe.
7. **Enterprise:** the same model, with ACA replicas as nodes. The referee is Blob, or Azure SQL / Cosmos conditional writes. All nodes are always on, so the lease churn is low.

---

## 5. Compute sharing among coworkers' machines

### Precedents

**BOINC** (https://boinc.berkeley.edu/wiki/Preferences) [K]
- Consent: opt-in volunteer install, with the owner choosing projects.
- Capacity: preferences for CPU %, cores, memory, disk, and "only when idle N minutes" or "suspend when computer in use", plus time-of-day windows.
- Preemption: the client suspends tasks immediately on user activity and checkpoints.
- Isolation: an unprivileged account or sandbox user, and optional VirtualBox apps. Results are **not trusted**: projects use redundant computing (replication and quorum validation) because hosts can cheat.

**HashiCorp Nomad and Consul** (https://developer.hashicorp.com/nomad/docs/concepts/scheduling/preemption, https://developer.hashicorp.com/nomad/docs/concepts/workload-identity) [K]
- Clients advertise resources. The scheduler bin-packs; `reserved` resources hold back host capacity.
- Priority-based preemption exists (for system jobs; batch and service preemption is configurable). Node drain moves work off a machine gracefully.
- Secrets: workload identity JWTs are exchanged for Vault or Consul tokens and rendered into the task's `secrets/` directory. The host's root (the Nomad client) can read them. Nomad's model **assumes clients are trusted infrastructure.**

**distcc** (https://www.distcc.org/security.html) [V]
- Mutual full trust. A client "could execute arbitrary commands on the server", and a server could inject code into outputs.
- TCP mode is unauthenticated and unencrypted (`--allow` is an IP ACL, required since 3.0). SSH mode gives per-user auth.
- distccd drops root.

**icecream** (https://github.com/icecc/icecream) [K]
- A central scheduler picks the least-loaded node.
- Compilation runs in a chroot with a shipped toolchain tarball, under nice, with max-jobs per node.
- Same trust caveats as distcc.

**Bazel remote execution / Buildbarn** (https://github.com/buildbarn/bb-remote-execution) [K]
- Workers are infrastructure. Actions are hermetic and content-addressed.
- The main risk is cache poisoning by an untrusted worker or client, so writes to the action cache are restricted to trusted CI.
- Secrets should not enter actions.

**Tailscale homelabs** [K]
- Consent and capacity are ad hoc: ACLs/grants decide who reaches which port.
- No scheduler; the host owner sees everything.

**Exo** (https://github.com/exo-explore/exo) [V]
- Devices auto-discover on the LAN with a shared cluster name.
- A topology-aware placement splits models by device memory and link bandwidth.
- The README describes no device authentication: "cluster name separation is for isolation, not security" (the fetch summarized it this way).

**Petals** (https://github.com/bigscience-workshop/petals) [V]
- "Your data will be processed with the help of other people in the public swarm", and "For sensitive data, you can set up a private swarm among people you trust."
- This states the core point plainly: hosts see the data.

**GitHub Next Ace** [V]
- Collaborator invocation is opt-in per channel and off by default. "Teammates can run commands as the owner on this host."

### The host-root problem

On commodity hardware, nothing hides a workload's secret from the root user of the machine it runs on [K]. A host can read the VM or container memory, the environment, files and network keys.

- **Confidential computing** (AMD SEV-SNP, Intel TDX, with remote attestation) is the only real technical answer. It exists in clouds, for example Azure confidential containers on ACI and confidential VMs [K, ACA support unverified]. It does **not** exist for macOS Virtualization.framework VMs on a teammate's MacBook [K/I].
- Every system above deals with this through policy instead: trusted infrastructure (Nomad, Buildbarn), redundancy (BOINC), "trust whom you invite" (Ace, distcc, Petals), or never sending secrets (Bazel).

### Recommendations for Ether [I]

1. **Placement follows the trust domain.** A project workload may run on any member node, because team members are already trusted with the project's secrets. Personal workloads run only on the owner's nodes, or on community nodes the owner opted into, and then **with no long-lived secrets**. Make this explicit in the UI: "Tim's machine can read anything this run can read."
2. **Brokered credentials instead of handing secrets out.**
   - The sandbox gets a short-lived, narrowly scoped token minted per run, valid for minutes and bound to the workload ID and epoch.
   - Better: no token at all. The sandbox reaches the model or git through a gateway on the *requester's* or the team's trusted node, and that gateway injects credentials. This matches the owner's "inference gateway" direction.
   - The host then sees requests but not reusable keys.
3. **Per-member capability, not a team secret.** This avoids Ace's `ACE_SECRET` weakness. Each node has its own key, authorization comes from the signed membership log, and removal re-keys the group.
4. **Host-owner controls** (BOINC-style):
   - capacity caps: cores, RAM, disk, concurrent sandboxes
   - "only when on AC power or idle", quiet hours
   - "I need my machine back" = checkpoint and then evict, with a grace period; the workload migrates via the referee
   - per-project opt-in to host
   - a visible list of what runs on my machine
5. **Isolation the other way** (protect the host from the workload):
   - a Linux VM per sandbox (Apple Virtualization.framework on macOS, ACA sandboxes in enterprise)
   - no host mounts
   - egress policy
6. **Audit and integrity.** Record which node ran which epoch. Outputs land as signed commits or PRs that the requester reviews, so a malicious host cannot change results unseen, though it could still exfiltrate. Do not try BOINC-style redundancy (too costly). Rely on review instead.
7. **Enterprise:** nodes are ACA replicas run by the org, and laptops are clients only. This removes the host-root problem, because the org is the host. Add confidential containers if a customer needs protection from the operator [unverified for ACA].
