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
- In review: the bounded node stop, the self-updater, web app updates and proxy re-sign-in, the PWA screen height and narrow-width fixes.
- Checked on real Azure Blob: the bucket and referee contract suite (account key and SAS).
- Checked on real Azure Blob: two nodes on one store, on two computers: failover on a clean stop (about 3 s) and on a kill (22 to 30 s), the stopped node back as a follower. See "Two nodes on a shared store" in [install.md](install.md).

## Next

1. **Releases.** The owner makes the release signing key and sets it as a repository secret; the public key goes into the code; the first tagged release; one manual reinstall. After that, the owner's deployment uses the `auto` update policy.
2. **Cloud storage nudge.** A node with a local folder bucket shows a clear prompt: "Your data is only on this computer. Add cloud storage." A short form sets Azure Blob, R2 or S3, tests the connection, then moves the store. All three have a free or almost free tier at this size. In review: Settings → This Ether → Storage, `ether storage`, the move checked on Azurite and on a real Azure container; real R2 and S3 not checked yet.
3. **A second node.** Move the owner's store to Azure Blob, add a second computer as a node, run the tunnel connector on both (replicas), and check that the phone still works when the first computer shuts down.
4. **"Reach your Ether" guide** and an `ether doctor` check: localhost, LAN, Tailscale, a tunnel with an access proxy, dev tunnels. The check confirms that the base URL reaches this node and that something signs people in before it.
5. **Optional tunnel helper:** `ether install --tunnel-token …` installs the tunnel connector next to the node as its own service. The tunnel, DNS and access rules stay in the provider.
6. **Recall across projects** (decision 2026-12-20): a full-text index in each space file, `GET /search` and the search page, the Assistant's recall tools, and archive a project (read-only, never deleted). In review; see slice 11 in [v1-progress.md](v1-progress.md).

## After V1

- **Event intake** for webhooks (see decisions): a Cloudflare Worker with a queue first, then an Azure Function with Service Bus. Polling slows down while the intake is healthy; catch-up stays.
- A real OIDC provider check, and an Azure DevOps check on a real project.
- Passkeys.
- Code signing of release archives.
- **End-of-thread summary** (recall, part 4): when a thread ends, a short summary (decisions, costs, plan) is written into the thread and indexed, so recall finds the gist first.
- **A space file per project** (recall): today every project lives in the one team space file. When a project gets its own file, its index moves with it, and an archived project's file needs no leader: reads and search come from its last copy in the bucket.
- **Storage credentials after Entra V1** (decision 2026-12-21): a service principal with a certificate that Ether rotates; a SAS or the account key as a "simple mode", with a warning 30 days before a SAS expires and an encrypted hand-over of the credential to a joining node after its certificate check.
- S3 with AWS IAM federation (STS AssumeRoleWithWebIdentity) and AWS compute roles; R2 stays key-based.
- The items in "Not in V1 yet" in [v1-progress.md](v1-progress.md).

## Maybe never

- **Replication of the store across nodes with no shared store** (each node keeps a copy and they sync when online). It needs a quorum or merge rules, and runs, leases, PR ownership and one-time actions do not merge safely. A shared bucket stays the source of truth; an always-on "home node" covers the case of a team whose laptops all close at night. This is a separate project, if ever.
- A direct webhook path from a Git host to a node.
