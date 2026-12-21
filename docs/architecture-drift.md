# Architecture drift

This table compares the design with the code on main. One row per area. [architecture.md](architecture.md) shows how the code works today.

Status:

- `on track`: the code does what the design says (maybe not all of it yet, but nothing against it).
- `changed on purpose`: the code differs, and a decision says why (linked).
- `drift`: the code differs, and no decision covers it. It needs a decision or a fix.
- `not built yet`: the design has it; the code does not.

Checked against main on 2026-12-21 (after PR #58).

## Summary

| Status | Rows |
| --- | --- |
| on track | 19 |
| changed on purpose | 6 |
| drift | 7 |
| not built yet | 9 |

**Top 5 drifts to decide:**

1. **Project access is not checked.** Any signed-in person lists and reads every project's threads, starts runs as the project's agent, and changes project settings. The design says reading needs membership and running needs a place on the caller list.
2. **The gateway is on the public listener.** `/gw/<run token>/...` is served next to the API and the web app, so it is reachable from the node's public address. Known gap; the fix (a sandbox-only listener) is designed in PR #59.
3. **Personal space trust is weaker than the spec.** Every node leads every personal space unless the owner signs a space list, and the person has no opt-in. A leader trusts the person ID that a follower sends, not the person's own session token.
4. **No space keys.** The bucket holds each space's SQLite snapshots and log in plain form. Anyone with the bucket credential reads every space, personal ones too. The spec put space keys in build step 2.
5. **Failover on a crash takes 24 to 30 s.** The target is under 20 s. The lease is 15 s plus 3 s grace, plus the tick and the restore.

## Table

| Area | Design says | Code does today | Status |
| --- | --- | --- | --- |
| Spaces and the store format | One SQLite file per space on its leader; Litestream LTX "where practical" ([build spec, decision 11](v1-build-spec.md#decisions-owner-2026-12-19)) | One file per space; a typed command log and `VACUUM INTO` snapshots in the bucket, not LTX ([ether-store](../crates/ether-store/src/lib.rs)) | `changed on purpose` ([v1-progress.md, "Store format"](v1-progress.md#store-format-2a)) |
| A space file per project | Each project gets its own space file; an archived project needs no leader ([decisions.md, Recall](decisions.md#recall-across-projects-2026-12-20)) | All projects share the one team space file `default` ([config.rs](../crates/ether/src/config.rs), [types.rs](../crates/ether/src/types.rs) `Deployment.team_space`) | `not built yet` (After V1 in [roadmap.md](roadmap.md#after-v1)) |
| Leader per space by lease | One leader per space by a lease with an epoch on the referee; a fenced leader's writes are refused ([build spec](v1-build-spec.md#v1-scope)) | Elector and fence on conditional writes; every node takes part in the deployment space; the manifest is claimed with the epoch ([ether-lease](../crates/ether-lease/src/elector.rs), [node.rs](../crates/ether/src/node.rs)) | `on track` |
| Failover time | About 20 s after a kill, as celld ([topology.html](architecture/topology.html)); owner target under 20 s | Lease 15 s + grace 3 s by default; measured 24 to 30 s after a kill on Azure Blob, about 3 s on a clean stop ([config.rs](../crates/ether/src/config.rs), [install.md](install.md#two-nodes-on-a-shared-store)) | `drift` |
| Write safety | V1: answer at once, ship about once a second; a crash may lose the last second ([build spec](v1-build-spec.md#write-safety-owner-2026-12-19)) | Ship before answer, writes grouped within 200 ms, 503 after 10 s ([spaces.rs](../crates/ether/src/spaces.rs) `durable`) | `changed on purpose` ([decisions.md, Durability](decisions.md#durability-and-joining-2026-12-20)) |
| Request IDs and one-time outside effects | A write carries a request ID, kept for the last 10,000 writes; PRs and pushes look up the earlier result; other effects get IDs from what they answer ([decisions.md](decisions.md#durability-and-joining-2026-12-20)) | `write_once` and `_ether_req` ([ether-store](../crates/ether-store/src/lib.rs)); `key_id` for Inbox items, fix runs and trigger threads ([runner.rs](../crates/ether/src/runner.rs), [triggers.rs](../crates/ether/src/triggers.rs)) | `on track` |
| Offline outbox and version checks | Messages wait offline and send later without a second copy; old and new nodes work together in a rolling upgrade ([decisions.md](decisions.md#durability-and-joining-2026-12-20)) | Outbox with `client_id` ([outbox.ts](../web/src/lib/outbox.ts), [api.rs](../crates/ether/src/api.rs) `post_message`); `http/1` and `req/1` in the hello ([spaces.rs](../crates/ether/src/spaces.rs), [forward.rs](../crates/ether/src/forward.rs)) | `on track` |
| Joining | `ether join` with a ticket that holds an address ([build spec, Node trust](v1-build-spec.md#node-trust-owner-2026-12-19)) | Auto-join from `nodes/<id>.json` in the referee; `ether join` still works ([node.rs](../crates/ether/src/node.rs) `publish`, `find`) | `changed on purpose` ([decisions.md, Auto-join](decisions.md#durability-and-joining-2026-12-20)) |
| Forward | Any node forwards writes to the leader ([build spec](v1-build-spec.md#v1-scope)) | A follower sends the whole HTTP request in one mesh call and streams the answer ([forward.rs](../crates/ether/src/forward.rs)) | `changed on purpose` ([decisions.md](decisions.md#durability-and-joining-2026-12-20)) |
| Person check in a personal space | A forwarded request carries the person's own signed session token; the leader checks it, so a shared node cannot act as a person ([build spec, Node trust](v1-build-spec.md#node-trust-owner-2026-12-19)) | The follower checks the session and sends a person ID; the leader trusts it ([forward.rs](../crates/ether/src/forward.rs)). The 2026-12-20 decision set this for forwarding but did not say the personal-space token check is dropped | `drift` |
| Space keys in the bucket | Each space's log and objects are encrypted with a space key, encrypted to each node that may serve it; in build step 2 ([build spec](v1-build-spec.md#node-trust-owner-2026-12-19)) | No encryption; snapshots and log segments are plain ([ether-store](../crates/ether-store/src/lib.rs)) | `drift` |
| Node certificates and removals | Owner-signed certificates, no signing key on nodes, a removal list that spreads with each call ([build spec](v1-build-spec.md#node-trust-owner-2026-12-19)) | As designed ([ether-trust](../crates/ether-trust/src/lib.rs), [ether-mesh](../crates/ether-mesh/src/mesh.rs)) | `on track` |
| Owner key | A synced passkey, a recovery key, Key Vault as an option ([decisions.md](decisions.md#v1-build-2026-12-19)) | `ether owner` keeps `owner.key` in a file; recovery key works ([main.rs](../crates/ether/src/main.rs)) | `changed on purpose` (passkeys After V1 in [roadmap.md](roadmap.md#after-v1)) |
| Certificate renewal | The app renews certificates; the Inbox warns from 30 days before expiry ([build spec](v1-build-spec.md#node-trust-owner-2026-12-19)) | `InboxKind::Certificate` exists, but nothing makes such an item or renews ([types.rs](../crates/ether/src/types.rs)) | `not built yet` |
| Storage identity | Azure Blob with Entra and no secret: managed identity or federation with Ether as its own issuer; a key per node in the JWKS ([decisions.md](decisions.md#storage-identity-entra-with-no-secret-2026-12-21)) | Built in PR #58 ([issuer.rs](../crates/ether/src/issuer.rs), [ether-bucket entra.rs](../crates/ether-bucket/src/entra.rs)); tested against fakes, not on real Azure yet | `on track` |
| Gateway and run tokens | No credential in the sandbox; a run token is the sandbox's only key ([v1-progress.md](v1-progress.md#run-it-locally)) | True, but `/gw/{token}/...` is on the same listener as the API and the web app, so it is reachable from the public address ([api.rs](../crates/ether/src/api.rs) `service`, [gateway.rs](../crates/ether/src/gateway.rs)) | `drift` (known gap; fix designed in PR #59) |
| Egress layer | Credentials stay outside the sandbox, behind the egress layer ([build spec](v1-build-spec.md#v1-scope)) | No egress filter: microsandbox runs with `--net public,host`, Docker with the default network ([harness.rs](../crates/ether/src/harness.rs)) | `drift` (PR #59 proposes "egress later"; not decided) |
| Inference layer | Front shapes: OpenAI chat, Responses, Anthropic Messages, a model list with aliases; a step log per model request at the gateway (draft) ([decisions.md](decisions.md#inference)) | Pass-through of Anthropic messages and OpenAI chat; Copilot uses its own APIs; no model list with aliases, no step log at the gateway ([gateway.rs](../crates/ether/src/gateway.rs)) | `not built yet` |
| Harness | Pi first, through the harness adapter ([build spec](v1-build-spec.md#decisions-owner-2026-12-19)) | Pi 1.5.2 in RPC mode ([harness.rs](../crates/ether/src/harness.rs)) | `on track` |
| Sandbox drivers | microsandbox by default, a Docker-compatible engine as fallback, 0 slots with no driver, host for tests only ([decisions.md](decisions.md#sandboxes-2026-12-20)) | As designed; the drivers are an enum, not an open interface yet ([harness.rs](../crates/ether/src/harness.rs)) | `on track` |
| Docker for runs | Runs that need Docker get an engine inside the VM; a broker places containers on the run's node ([decisions.md](decisions.md#sandboxes-2026-12-20)) | Not in the code | `not built yet` |
| Tools registry | One tool registry, a Pi extension and an MCP endpoint per run token (PR #59, open) | Two fixed Pi extensions: `ask_person` for all runs, recall tools for the Assistant ([sandbox/](../sandbox/), [gateway.rs](../crates/ether/src/gateway.rs) `ether_tool`) | `not built yet` |
| Recall scope | Search fans out at read time over the spaces the person reads now; own space plus the projects they are a member of, archived too ([decisions.md](decisions.md#recall-across-projects-2026-12-20)) | As designed ([recall.rs](../crates/ether/src/recall.rs)) | `on track` |
| Personal space and opt-in nodes | A shared node that the person opts in to can lead their space; other nodes cannot read it ([decisions.md](decisions.md#nodes-and-topology), [build spec step 6](v1-build-spec.md#build-order-inside-v1)) | The owner sets the allowed spaces when signing a certificate; with no list, a node may lead every personal space. No opt-in by the person ([ether-trust](../crates/ether-trust/src/lib.rs) `allows`, [node.rs](../crates/ether/src/node.rs)) | `drift` |
| The Assistant | Acts on behalf of the person, with their model login and Git access ([build spec](v1-build-spec.md#who-acts-owner-2026-12-19)) | Runs in the person's space as the person; personal login first; the person's Git connection, else the shared one; recall tools ([runner.rs](../crates/ether/src/runner.rs) `actor`, `git_conn`) | `on track` |
| Project agents | Agents as data with a model, budget (80% warn, 100% stop) and kill switch; a shared Git identity or one per agent ([build spec](v1-build-spec.md#agent-git-identity-owner-2026-12-19)) | Agents with persona, backend, budget and kill switch; a shared GitHub App with tokens narrowed to the run's repository ([types.rs](../crates/ether/src/types.rs) `Agent`, [github_app.rs](../crates/ether/src/github_app.rs)) | `on track` |
| Agent identity | Each agent has its own Entra agent identity; one identity per agent as an option ([decisions.md](decisions.md#vocabulary-and-identity), build step 9) | Agents are records with no key or identity; one Git identity per agent is not offered | `not built yet` |
| Project access | Reading a project's threads needs membership; making an agent work needs a place on its caller list ([decisions.md, Access](decisions.md#access)) | Every signed-in person reads all team-space threads and can start runs in any project; `PATCH /projects/{id}` has no member check; an agent's `projects` list is not checked at run start ([api.rs](../crates/ether/src/api.rs) `threads`, `new_thread`, `patch_project`; [app.rs](../crates/ether/src/app.rs) `can_see`) | `drift` |
| Teams and personas | Teams own projects and agents; a persona per session may narrow access ([decisions.md](decisions.md#vocabulary-and-identity)) | One persona text per agent; no team objects | `not built yet` |
| Inbox | Questions, reviews, failures, budgets, "While Ether was paused" ([build spec](v1-build-spec.md#when-no-node-is-on-owner-2026-12-19)) | All five kinds are made; items for one person or every member ([runner.rs](../crates/ether/src/runner.rs), [triggers.rs](../crates/ether/src/triggers.rs), [api.rs](../crates/ether/src/api.rs) `inbox`) | `on track` |
| Triggers and schedules | Missed-run and late-event policies; only the new leader catches up from a watermark; 5 min pause limit ([build spec](v1-build-spec.md#when-no-node-is-on-owner-2026-12-19)) | As designed, on the leader of the team space; events: new issue and new PR ([triggers.rs](../crates/ether/src/triggers.rs)) | `on track` |
| Event intake | Webhooks go to an intake (Cloudflare Worker first), never to a node ([decisions.md](decisions.md#reach-storage-and-events-2026-12-20)) | Polling and catch-up only | `not built yet` (After V1) |
| PR loop | CI results and review comments go back to the same run; Ether never merges ([decisions.md, Scope](decisions.md#scope)) | Leader polls open PRs every 30 s; at most 3 fix runs ([runner.rs](../crates/ether/src/runner.rs) `pr_loop`) | `on track` |
| Durable steps and resume | Commit every loop step; resume on another node at the exact step; a returning node is fenced ([build spec](v1-build-spec.md#decisions-owner-2026-12-19)) | Commit after each model and tool call with the run epoch; resume from the Pi session and the saved diff ([runner.rs](../crates/ether/src/runner.rs)) | `on track` |
| Placement labels | Labels (`region`, `arch`, `os`) as data for the scheduler ([build spec](v1-build-spec.md#v1-scope)) | Placement by free slots only ([runner.rs](../crates/ether/src/runner.rs) `place`) | `not built yet` |
| Updates | Signed releases, upstream or mirror, `auto`, `notify` or `pinned` ([updates.md](updates.md)) | As designed; one node at a time by the update lease; rollback after 3 failed starts ([update/](../crates/ether/src/update/mod.rs)) | `on track` |
| Install scopes | User and system scope on all three OSes; the sandbox follows the scope ([decisions.md](decisions.md#install-scopes-2026-12-20)) | As designed ([install/](../crates/ether/src/install/mod.rs)) | `on track` |
| Processes and rights | Two processes: a small supervisor that the service manager runs (verifies and installs versions, holds the listeners, switches with no downtime, rolls back, repairs service settings) and the app with fewer rights, which cannot write its program folder or change a service ([decisions.md](decisions.md#supervisor-and-app-2026-12-20)) | One process: the node swaps its own program, exits for its service manager, and counts its own failed starts; the service account may write the program folder ([update/swap.rs](../crates/ether/src/update/swap.rs), [service.rs](../crates/ether/src/service.rs), [install/windows.rs](../crates/ether/src/install/windows.rs)) | `changed on purpose` (decided 2026-12-20; slice 1f, not built) |
| Web app areas vs boards | Threads, Inbox and Work; Agents and Nodes as quiet rows ([UI v1](../design/ui-v1-2026-12-19/README.md)) | Those areas plus Settings, Search and Archived ([router.tsx](../web/src/router.tsx)); plus the command palette (Ctrl/Cmd+K) and Quick chat (Ctrl/Cmd+J; moved from V2 to V1 on 2026-12-20, see [decisions.md](decisions.md)); Overview and "Ask the project" on the project page; not yet: Terminal and Preview tabs (see [v1-progress.md](v1-progress.md#not-in-v1-yet)). [board-audit.md](board-audit.md) lists every board element as present, partial or missing, with a V1 or after-V1 split | `on track` |
| Demo data | No design: a test or demo deployment needs data in every board state | `POST` and `DELETE /api/seed`, owner only, off unless the node starts with `--allow-seed` (not saved, not in the OpenAPI). Seeded objects have `seed-` IDs or a mark in the deployment space; the runner, the PR loop, schedules and triggers skip them, and removal deletes exactly them ([seed.rs](../crates/ether/src/seed.rs), [scripts/seed-demo.mjs](../scripts/seed-demo.mjs)) | `on track` |
| Status in the docs | README, roadmap and progress say what is built | Fixed: README, [v1-progress.md](v1-progress.md) and [roadmap.md](roadmap.md) now say Done for the merged slices | `on track` |

## In flight (not on main)

These open pull requests change the design or the code. They are not counted above as built.

- PR #59, "Docs: agent tools, project import, and what the import needs": the tool registry, `/gw` on a sandbox-only listener, egress later, the import design.
- PR #60, "Command palette and New project": web only.
- PR #57, "Docs: add the V1 design boards": board files for agents that cannot open the canvas.

## How to update this table

- A pull request that changes how a part works updates the row here and [architecture.md](architecture.md) in the same pull request.
- A pull request that moves away from a decision adds or changes the decision in [decisions.md](decisions.md) first. Then the row says `changed on purpose` with the link.
- When a `drift` row gets a fix or a decision, change its status and update the summary counts.
