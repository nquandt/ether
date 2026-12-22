# Hand-off: deploy Ether on Azure

This is the checklist for a team that did not build Ether and wants to run it in its own Azure subscription. The target is one Ether server node as an Azure Container App, an ACA sandbox group for runs, managed identity everywhere, and no secret in any config file or app setting.

Status as of 2026-12-21, checked against main after PR #88. Each claim below names its evidence. When this page and the code disagree, the code wins: please fix the page.

## 1. What Ether is

Ether is a distributed environment for agentic project work. People and team agents work together on threads, work items and pull requests. One daemon (a "node") serves the web app and the API, leads its spaces through a lease in a shared bucket, and runs agent runs in sandboxes. On Azure, the node runs in a container app. Its store is a Blob container. Its node key is in Key Vault. Each agent run gets its own sandbox in an ACA sandbox group. Inside the sandbox, `ether-runner` drives the harness (Pi) and dials back to the node. Model calls and Git go through the node, so the sandbox holds no model key and no Git credential.

Read next:

| Page | What it covers |
| --- | --- |
| [README.md](../README.md) | The repository and the list of docs |
| [architecture.md](architecture.md) | How the code works today, with diagrams and a code map |
| [architecture-drift.md](architecture-drift.md) | Design vs code, one row per area |
| [deploy-azure.md](deploy-azure.md) | The full Azure guide: image, container mode, template, sandbox listener, runs on the group |
| [design/remote-runner.md](design/remote-runner.md) | The design of the runner in the sandbox, the ACA preflight and the work team hand-off |
| [research/aca-sandboxes.md](research/aca-sandboxes.md) | Facts about the ACA sandbox API, each one marked documented, SDK or seen live |
| [guide/](guide/README.md) | The user guide (most pages are still planned) |
| [v1-progress.md](v1-progress.md) | The build slices and their tests |

## 2. Prerequisites

### Roles

For the person who deploys, on the resource group (or inherited from the subscription):

- **Contributor** (or Owner), to make the resources.
- **Owner**, **User Access Administrator** or **Role Based Access Control Administrator**, because the template makes role assignments.
- **Key Vault Secrets Officer** on the vault, to set the two node secrets. The template gives it to `vaultAdminPrincipalId` if you set that parameter.

For Azure DevOps (no token: team agents act as their Microsoft Entra Agent ID agent users, people as themselves): an Agent ID Administrator in the tenant who may also consent for it (Privileged Role Administrator or Global Administrator), and an Azure DevOps organization admin (Project Collection Administrator) in the organization's tenant. Basic access is a paid seat per agent user: agree it with whoever owns the organization's billing.

The template gives the node's user-assigned identity these roles, each on one resource only ([main.bicep](../deploy/azure/main.bicep), [modules/sandbox-group.bicep](../deploy/azure/modules/sandbox-group.bicep)):

| Role | Scope | Why |
| --- | --- | --- |
| Storage Blob Data Contributor | The blob container | The bucket and the referee |
| Key Vault Secrets User | The vault | The node key and the membership at start |
| Container Apps SandboxGroup Data Owner | The sandbox group | Create, list, stop and delete sandboxes; make the group's disk image |

The other built-in sandbox role is "Container Apps SandboxGroup Contributor" (control plane). The template does not assign it.

### Resource providers

Registered in the subscription: `Microsoft.App`, `Microsoft.OperationalInsights`, `Microsoft.Network`, `Microsoft.ManagedIdentity`, `Microsoft.Storage`, `Microsoft.KeyVault`. The preflight checks them. It does not register them.

### Region

The sandbox group type is `Microsoft.App/sandboxGroups@2026-07-01` (GA), with the child `vnetConnections`. The only region where Ether has seen a sandbox group work is **Central US** ([research/aca-sandboxes.md](research/aca-sandboxes.md)). Microsoft's docs list more regions. The preflight prints the regions that your subscription offers. Any other region is untested.

### Images

Both images are built in GitHub Actions and pushed to GitHub Container Registry as public packages. Pin both by digest.

| Image | Built by | Tags |
| --- | --- | --- |
| Server: `ghcr.io/<owner>/ether-server` | [server-image.yml](../.github/workflows/server-image.yml) | `<version>` on a `v*` release tag; `test-<short sha>` on a pull request from this repository or a manual run |
| Sandbox (Pi, Node, Git, `ether-runner`): `ghcr.io/<owner>/ether-sandbox` | [sandbox-image.yml](../.github/workflows/sandbox-image.yml) | `pi-<version>` and `pi-<version>-<commit sha>` on a `v*` release tag or a run by hand; also `<version>` on the tag; the job summary prints the digest |

Note: on 2026-12-21 no release tag has pushed a server image yet. The latest release, v0.1.5, came before the server image workflow (PR #76). Only `test-<short sha>` server images exist. The next release (0.1.6 in [main.example.bicepparam](../deploy/azure/main.example.bicepparam)) is the first to push `ether-server:<version>` and `ether-sandbox:<version>`. Ask for a release, or build the image yourself (`docker build -f deploy/server/Dockerfile .` from the repository root) and push it to your own registry. If your registry is private, the template has no pull credential for it yet; that is a change for you to make.

### Files

| File | What it is |
| --- | --- |
| [deploy/azure/main.bicep](../deploy/azure/main.bicep) | The template: Log Analytics, VNet, Container Apps environment, the app, the identity, storage, Key Vault, role assignments |
| [deploy/azure/modules/sandbox-group.bicep](../deploy/azure/modules/sandbox-group.bicep) | The optional sandbox group, its VNet connection and the Data Owner role |
| [deploy/azure/main.example.bicepparam](../deploy/azure/main.example.bicepparam) | Example parameters, placeholders only |
| [deploy/azure/preflight.sh](../deploy/azure/preflight.sh) | Read-only `az` checks |
| [deploy/azure/ado-grant.sh](../deploy/azure/ado-grant.sh) | Gives the node's identity access to Azure DevOps (it changes the organization) |
| [deploy/server/Dockerfile](../deploy/server/Dockerfile) | The server image |

Tools: the Azure CLI with Bicep (`az bicep install`), and the `ether` CLI on an admin computer ([install.md](install.md)) for the owner key and the node key.

## 3. Deploy, step by step

### 3.1 Preflight

```
deploy/azure/preflight.sh <region> <resource-group>
```

It only reads. It prints PASS, WARN or FAIL for: providers, Container Apps in the region, the sandbox group type and its API versions, quota, your roles, the resource group, and policies that often block the template (public network access, shared keys, allowed locations). Keep the output. Fix every FAIL first. In Git Bash on Windows the script sets `MSYS_NO_PATHCONV=1` itself.

### 3.2 Keys, on an admin computer

```
ether owner --dir <owner folder> init
ether --data <key folder> node id
ether owner --dir <owner folder> sign --node <node ID> --name server-1
```

The first makes the owner key and the recovery key. Keep the owner folder safe and off Azure. The second makes the node key (`<key folder>/node.key`, 32 bytes) and prints the node ID. The third prints the membership (`ethermember1…`). See [deploy-azure.md, section 2](deploy-azure.md#2-the-owner-key-and-the-node-key).

### 3.3 Parameters

Copy `main.example.bicepparam` and set:

| Parameter | Value for this target |
| --- | --- |
| `serverImage` | The server image, pinned by digest |
| `namePrefix` | 3 to 11 letters and digits |
| `internalEnvironment` | `true` (needed for runs on the group) |
| `deploySandboxGroup` | `true` |
| `sandboxImage` | `ghcr.io/<owner>/ether-sandbox@sha256:<digest>` |
| `sandboxSlots` | Runs at once (default 4) |
| `egressFeeds` | The public package hosts that runs may read. All presets by default; cut it to what your projects use, `''` for none. Reads can carry data out in their URL ([deploy-azure.md, "Package feeds"](deploy-azure.md#package-feeds)) |
| `egressGithub` | The public GitHub repositories that runs may read, besides their own. `on` by default; `off`, or a list of owners and repositories. With a GitHub App connection the REST limit is the app's, else 60 calls an hour ([deploy-azure.md, "Public GitHub"](deploy-azure.md#public-github)) |
| `ingressAllowedCidrs` | Your VNet or VPN ranges, for the web app. The gateway app's ingress allows the sandbox subnet only |
| `vaultAdminPrincipalId` | The object ID of the person or group that sets the node secrets |
| `tags` | Tags for every resource, for cost and cleanup |
| `baseUrl` | The URL people use, if a proxy or a custom domain is in front |
| `entraClientId`, `entraTenantId`, `entraAdminGroupId`, `entraUsersGroupId`, `entraCredential` | Sign-in with Microsoft Entra ID (step 3.7). [entra-setup.sh](../deploy/azure/entra-setup.sh) prints them |
| `adoOrgUrl` | `https://dev.azure.com/<org>` if agents work on Azure DevOps repositories with the node's identity; else empty |

Runs on the group need all three: an internal environment, the group and the sandbox image. With the first two the template makes two apps: the web app (`ETHER_ROLES=control`) and the gateway app (`ETHER_ROLES=gateway`), which owns the runs ([deploy-azure.md, "Two apps"](deploy-azure.md#two-apps-the-web-app-and-the-gateway)). Without the image the gateway has `ETHER_SLOTS=0` and runs no agents.

The gateway app is a node of its own: make a second node key and membership for it (`ether owner sign --name gateway-1`), as in step 3.2.

### 3.4 Deploy

```
az deployment group create -g <resource-group> \
  -f deploy/azure/main.bicep -p <your .bicepparam>
```

Outputs: `appUrl`, `appName`, `nodeIdentityClientId`, `nodeIdentityPrincipalId`, `entraRedirectUri`, `tenantId`, `entraSignIn`, `keyVaultName`, `keyVaultUrl`, `storageAccountName`, `storeLocation`, `sandboxGroupEndpoint`, `gatewayName`, `gatewayUrl`, `runnerUrl`.

The first start fails with "key vault: no secret ether-node-key". That is expected. The platform restarts the container.

### 3.5 The node secrets in Key Vault

```
az keyvault secret set --vault-name <vault> --name ether-node-key \
  --encoding base64 --file <key folder>/node.key
az keyvault secret set --vault-name <vault> --name ether-node-membership \
  --value '<membership>'
```

For the gateway app, its own pair:

```
az keyvault secret set --vault-name <vault> --name ether-gateway-node-key \
  --encoding base64 --file <gateway key folder>/node.key
az keyvault secret set --vault-name <vault> --name ether-gateway-membership \
  --value '<gateway membership>'
```

Then delete the key folders: the vault is the only copy of the node keys. Restart the revision. The node log then says `container: node key from Key Vault`. No secret is in the app settings: the node reads the secrets at start with its managed identity.

The key for saved secret files (`ether-checkpoint-key`) needs no step: the template makes it ([deploy-azure.md](deploy-azure.md#4-set-the-nodes-secrets)).

### 3.6 Reach the web app

With `internalEnvironment=true` the environment has no public address. The web app and the gateway app are on the environment's internal load balancer, for the VNet only. The template makes a private DNS zone for the environment's domain (`*` and `@` to the static IP, linked to the VNet), so `appUrl` and the gateway's FQDN resolve inside the VNet. It makes no VPN, no tunnel and no proxy. Pick one:

- Azure Front Door with Private Link to the internal environment.
- A public environment in the same VNet for the web app (not in the template).
- A VPN or a VNet peering into the VNet.
- For tests: a tunnel connector (for example a Cloudflare tunnel) inside the VNet.

Never make the gateway app public. It serves `/runner`, `/gw` and `/git`; its IP rules allow the sandbox subnet only.

### 3.7 Sign-in with Microsoft Entra ID

An enterprise deployment has no claim. Two Entra groups, set at deploy time, say who gets in: members of the admin group are owners, members of the users group are members, made at their first sign-in. Nobody needs a code or an invite. Details: [deploy-azure.md, "Sign-in with Microsoft Entra ID"](deploy-azure.md#sign-in-with-microsoft-entra-id).

1. Take `entraRedirectUri` and `nodeIdentityPrincipalId` from the outputs of step 3.4.
2. Make the Entra objects (the template makes none), signed in to the tenant as someone who may make app registrations and groups:

   ```
   deploy/azure/entra-setup.sh --app-name <name> --redirect-uri <entraRedirectUri> \
     --admin-group <owners group name> --users-group <members group name> \
     --identity-principal-id <nodeIdentityPrincipalId> --grant-graph
   ```

   It makes the two security groups (or finds them), the app registration with its Web redirect URI and the groups claim, and a federated credential that trusts the deployment's identity (its managed identity), so no client secret exists. `--grant-graph` adds the Graph application permissions `GroupMember.Read.All` and `User.ReadBasic.All` with admin consent; without them, a person in more than 200 groups cannot sign in and each session ends after a day.
3. Set the five `entra*` parameters it prints (step 3.3) and deploy again (step 3.4).
4. Add the owners to the admin group and the members to the users group. Open the app URL from inside the VNet and choose "Sign in with Microsoft Entra ID".

Leaving a group takes effect at the next sign-in or session renewal (at the latest a day of use later). `ether node claim` and invites are refused while Entra is set.

This step is not verified on Azure: it is proven in CI against a fake Entra (`crates/ether/tests/oidc.rs`).

#### A personal deployment: claim

Without the `entra*` parameters the first person claims Ether. The node prints no claim link in a container. Get the owner code from the node:

```
az containerapp exec -g <resource-group> -n <prefix>-server --command "ether node claim"
```

It prints a one-time code and a link. Open `<app URL>/claim` from inside the VNet, enter the code and your name. You are now the owner.

This step is not verified on Azure. `ether node claim` talks to the node through its local socket in `/var/lib/ether`. That needs the exec shell to run as the image's user (uid 10001). If it runs as another user, tell us.

### 3.8 First project and first run

Use a throwaway test repository.

1. Settings, Models: add a shared model (an API key). The key is stored in the deployment's store in Blob (see "Decisions" below).
2. Settings, Git for this Ether: connect a GitHub App ([v1-progress.md, "Connect a GitHub App"](v1-progress.md#connect-a-github-app)). Agents push and open PRs as the app. For Azure DevOps: the steps below, then Settings, Git, Azure DevOps, **Microsoft Entra**, and on each team agent its **Agent ID**; a project run pushes and opens PRs as the agent's agent user, a personal run as the person, with no PAT stored. Both hosts can be connected at once.
3. New project: pick the test repository (GitHub or Azure DevOps). A project can have up to 20 repositories.
4. Start a thread in the project with a small task.

What should happen: the node creates a sandbox named `ether-<deployment>-<run>-e<epoch>` in the group, from the group's disk image. The runner dials `ws://<listener>/runner`. It clones and pushes through the node's Git route. The node opens the PR. The sandbox is deleted at the end.

Azure DevOps with Microsoft Entra Agent ID, once per deployment ([deploy-azure.md](deploy-azure.md#azure-devops-with-microsoft-entra-agent-id) has the detail):

1. `deploy/azure/entra-setup.sh ... --grant-ado --ado-admin-consent --token-key-vault <vault>`: the sign-in app asks for Azure DevOps and `offline_access`, and the token key for people's refresh tokens is made in the vault. Deploy with `entraTokenKeySecretName`.
2. `deploy/azure/agent-id-setup.sh --blueprint-name "<name>" --identity-principal-id <nodeIdentityPrincipalId> --user-domain <verified domain> <agent name> ...`: the blueprint (federated on the deployment's identity), and per agent its agent identity, agent user and Azure DevOps grant. It prints MADE or FOUND for each, and can run again. Deploy with `agentIdBlueprint`.
3. As an organization admin, signed in with `az login`:

   ```bash
   deploy/azure/ado-grant.sh https://dev.azure.com/<org> "<project>" <agent user IDs, comma separated> <repo> [<repo> ...]
   ```

   It adds each agent user with Basic access (Stakeholder has no Code) and to the project's Readers group (the project, its builds and branch policies, for checks), then gives it Contribute, Create branch and Contribute to pull requests on each repository given. Not Force push: the Git route refuses force pushes to protected branches anyway. The deployment's identity is never added to Azure DevOps.
4. In Ether: Settings, Git, Azure DevOps, **Microsoft Entra**; then Agents, each team agent, **Agent ID** (the values step 2 printed) and **Check**. People connect their Microsoft account by signing in (Settings, You, My Microsoft account).

This path is proven in CI with a host group, and on Azure up to the runner's connection. A full run on Azure has not been done (see the table). Please report what you see.

## 4. Capability checklist

Status:

- **verified live**: seen on a real Azure deployment or a real sandbox group.
- **verified in CI**: a test in CI proves it, with fakes or local groups.
- **built, not verified**: the code is on main, no proof yet.
- **not built**: not in the code.

| Capability | Status | Evidence |
| --- | --- | --- |
| Deploy the template (app, identity, storage, vault, VNet, logs) | verified live | PR #76 (first test deployment); PR #88 (second, internal environment) |
| Server image built in GitHub Actions | verified in CI | PR #76, `server-image.yml` (no release-tag image yet; see section 2) |
| Container mode: settings from `ETHER_*` variables, logs to stdout | verified in CI | PR #76, PR #87, `container.rs` unit tests (`a_bad_container_config_says_what_is_wrong`) |
| Node key and membership from Key Vault | verified live | PR #76; test `key_vault_is_read_with_the_managed_identity` |
| The key for saved secret files: made by the template, or made by a local node and given to the others over the mesh | built, not verified on Azure; the mesh part verified in CI | `crates/ether/tests/checkpoint_key.rs`; `az bicep build` |
| Soft delete of blobs and containers | built, not verified | `az bicep build` |
| Blob store with managed identity (no keys) | verified live | PR #76 (spaces opened, leader at epoch 1) |
| Revision change: the new copy takes the leases | verified live | PR #88 and [v1-progress.md](v1-progress.md) row 1g; tests `two_copies_of_one_node_never_take_the_lease_from_each_other`, `a_clean_stop_hands_over_to_the_new_copy_within_a_second` (PR #76) |
| Lease survives a slow open or a late renewal | verified in CI | PR #84 (`an_open_longer_than_the_lease_keeps_the_lease`), PR #87 (`a_late_renewal_keeps_the_lease_at_its_epoch`) |
| Sandbox group create, VNet connection, Data Owner role | verified live | PR #76; [deploy-azure.md](deploy-azure.md#two-apps-the-web-app-and-the-gateway) |
| ACA data-plane client | verified live | PR #80 (client), PR #83 (live test on a group with no VNet) |
| ACA driver on the sandbox-group interface | verified live | PR #85, `the_aca_group_conforms` (group with no VNet); `crates/ether/tests/aca_group.rs` in CI |
| Sandbox reaches the node's listener in the VNet | verified live | PR #88, `the_runner_in_an_aca_sandbox_reaches_the_node` |
| Egress deny except the node's listener (TCP rule) | verified live | PR #88 (a public host was refused); PR #85 (public-side egress check) |
| Egress layer, local: real Git URLs through the egress proxy, TLS ended with the deployment CA for ruled hosts only, the credential added at the node, push rules before the host, Host and SNI checks, other hosts undecrypted, one audit record per connection | verified in CI | `crates/ether/tests/egress.rs` |
| Egress layer, ACA: a Rewrite rule per ruled host to the gateway's host name (FQDN), full inspection; the node adds the credential to a rewritten call | verified in CI (fake data plane); policy and Rewrite verified live with a test sandbox | `set_egress_and_stage_file_send_what_the_service_reads` (`tests/aca_group.rs`), `a_call_that_the_aca_egress_proxy_rewrote_gets_the_credential_at_the_node`; off until `ETHER_ACA_EGRESS_GATEWAY` is set ([deploy-azure.md](deploy-azure.md#the-egress-layer-on-aca)) |
| Project toolchains: the runner installs the declared Rust, Go, .NET or Node and a project builds with public packages, through the egress gateway and the feed presets | verified in CI (a container of the sandbox image); not on Azure | `sandbox/proof/toolchains.sh` in [sandbox-image.yml](../.github/workflows/sandbox-image.yml); `runner/test/tools.test.ts` |
| Public GitHub: a run reads any public repository (clone, release files, raw files, REST `GET`) and writes only to its own; a private repository answers as a missing one | verified in CI (a fake GitHub, and the real one from a container of the sandbox image); not on Azure, not with a real GitHub App | `crates/ether/tests/egress.rs`, `crates/ether/tests/githost.rs`, `sandbox/proof/toolchains.sh` |
| Sandbox cannot reach Blob, the identity endpoint or other VNet addresses | built, not verified | [design/remote-runner.md](design/remote-runner.md#work-team-hand-off), "Isolation checks" |
| Run image as a group disk image, made by the node's identity | verified live | PR #88 (deployed node made it at start; sandbox from it ran in about 7 s) |
| Runner connects to `/runner` | verified live (unknown token only); verified in CI | PR #88 (401 for an unknown token through the VNet); PR #78, `tests/runner.rs` |
| Two apps: web app (control) and gateway app (gateway), the gateway's HTTPS ingress by FQDN, the private DNS zone | built, not verified | `bicep build`; [deploy-azure.md](deploy-azure.md#two-apps-the-web-app-and-the-gateway) |
| Gateway restart: the next gateway adopts the live sandbox at epoch+1, the runner reattaches with its signed token, no frame lost or twice; drain sends `moved`; a dead machine restages | verified in CI (one process, shared fake group); not verified on Azure | `crates/ether/tests/owner.rs`, `runner/test/conn.test.ts` |
| Full run: sandbox, runner, Git route, push, PR, sandbox deleted | verified in CI (host group); not verified on Azure | PR #86, `a_run_through_the_runner_pushes_through_the_git_route` |
| Assistant run (recall tools) through the runner, scoped to the run | verified in CI (host group); not verified on Azure | `the_assistant_recalls_through_the_runner_within_its_scope`, `runner/test/forward.test.ts` |
| Stop, and a lost runner fails the run | verified in CI | PR #86, `stop_while_the_runner_waits_on_a_question`, `a_lost_runner_fails_the_run_clearly` |
| Git route: push policy, caps, audit | verified in CI | PR #77, `crates/ether/tests/git_route.rs` |
| Azure DevOps as the run's identity (Agent ID agent user for a project run, the person for a personal run): the token chain from the deployment's identity, kept and renewed 5 min before expiry; REST and Git as a bearer token; bound to the sandbox; no PAT stored | verified in CI (fake Entra and Azure DevOps); a project run verified live on Azure (2026-12-21); a personal run not verified live | `crates/ether/tests/ado_enterprise.rs` (`an_agent_user_token_follows_the_chain_and_is_kept_until_five_minutes_before_it_expires`, `each_sandbox_acts_as_its_own_identity_on_azure_devops`) |
| Several repositories in a project: a clone for each, one PR in each that changed, links between them; a failed clone or a refused push does not stop the others; changes that a message kept, for each repository; objects of an older version go on | verified in CI (host group, a fake GitHub); not live, and not on Azure DevOps with more than one | `tests/runpath.rs` (`two_changed_repositories_get_two_pushes_and_two_linked_prs` and the ones after it), `tests/reconcile.rs`, `tests/git_route.rs` |
| Azure DevOps repositories on the Git route (`<org host>/<org>/<project>/<repo>`), branch policies as protected branches, full run through the runner with the PR | verified in CI; clone, push and PR verified live on `dev.azure.com` (2026-12-21); branch policies and a `*.visualstudio.com` host not verified live | `each_sandbox_acts_as_its_own_identity_on_azure_devops`; `a_run_on_azure_devops_pushes_and_opens_its_pr_as_the_agent_user` (`tests/runpath.rs`) |
| Azure DevOps and Agent ID scripts | the first two ran live (2026-12-21); a second run of them, and `--grant-ado`, not verified | `deploy/azure/ado-grant.sh`, `deploy/azure/agent-id-setup.sh`, `entra-setup.sh --grant-ado` |
| Dispatch: capacity, claim rule, queued reason, idle park | verified in CI | PR #82, `dispatch.rs` and `runner.rs` unit tests |
| Sandbox interface, orphan sweep | verified in CI | PR #79, `the_fake_group_conforms`, `the_host_group_conforms` |
| Claim with `az containerapp exec ... ether node claim` | built, not verified | [deploy-azure.md, section 5](deploy-azure.md#5-claim-ether) |
| Sign-in with Microsoft Entra ID: groups to owner and member, no claim, federated credential, Graph for overage and renewal | verified in CI (fake Entra); not verified on Azure | `crates/ether/tests/oidc.rs` (`entra_*`) |
| `entra-setup.sh` | built, not verified | checked with `bash -n` only |
| Preflight script | built, not verified | PR #76 (checked with `bash -n` only) |
| Failover after a node kill (store and leases) | verified live on Azure Blob with two Linux nodes, not on Container Apps | [install.md](install.md) (10.8 to 14.4 s), [architecture-drift.md](architecture-drift.md) "Failover time" |
| A run survives a node kill (resume on a new epoch, one PR) | built, not verified | PR #86 gaps; [v1-progress.md](v1-progress.md) row 3e |
| Keepalive while a turn runs | verified in CI (fake group, paused clock), not live | PR #92: `remote.rs` calls `keepalive` every third of the auto-suspend from the create until park or stop; each ACA create sets the auto-suspend (300 s unless `aca.auto_suspend_secs`) |
| The sandbox stays between turns: 15 min warm, 48 h suspended, then deleted | verified in CI (fake group), not live | `tests/kept.rs`; [design/remote-runner.md, section 15](design/remote-runner.md#15-keep-the-sandbox-between-turns) |
| Self-update policy "managed by the image" | verified in CI | PR #76, `a_node_in_a_container_never_updates_itself` |
| Backup: the store is the bucket; each start restores from it | verified live | PR #76 (spaces restored at start) |
| Restore of a backup into an empty deployment | verified in CI (folder store), not on Azure | `crates/ether/tests/restore.rs`; [deploy-azure.md](deploy-azure.md#restore-a-deployment-from-a-backup) |
| Node certificate renewal | not built | [architecture-drift.md](architecture-drift.md) "Certificate renewal" |
| Private endpoints, NAT gateway or firewall, DNS, access proxy | not built | [deploy-azure.md, "What is not built"](deploy-azure.md#what-is-not-built) |

Design: PR #70 ([design/remote-runner.md](design/remote-runner.md)).

## 5. Known gaps and decisions for the team

### Gaps

From [deploy-azure.md, "What is not built"](deploy-azure.md#what-is-not-built), the `not built yet` rows of [architecture-drift.md](architecture-drift.md), and [v1-progress.md](v1-progress.md):

- **No full run on Azure yet.** Everything up to the runner's connection is proven. The node-kill proof (milestone 2 in [design/remote-runner.md](design/remote-runner.md#11-proof-tests-milestones-and-the-preflight)) is not done.
- **A node of an older version cannot read projects, threads and runs that a new version wrote** (since the list of repositories). Take all nodes and gateways of a deployment to the new version together. There is no way back to the older version after that.
- **The keepalive is not proven live.** The ACA service suspends an idle sandbox. Outbound traffic does not reset the idle timer; an exec does ([research/aca-sandboxes.md](research/aca-sandboxes.md)). Since PR #92 each create sets the auto-suspend (300 s unless `aca.auto_suspend_secs`), and the run calls `keepalive` every third of it until park or stop. This is tested on the fake group only. If a long turn still fails with "the runner's sandbox stopped", report it.
- **Kept sandboxes are not proven live.** Check on Azure: a follow-up within 15 minutes starts at once, one after that resumes the sandbox, a new egress key applies within 4 s, a resumed sandbox still has its egress policy, and the auto-delete ends a suspended sandbox when no gateway runs. The log lines start with the sandbox's name ("the kept sandbox's runner connected in ... ms").
- **The two apps are not deployed yet.** Check live: the sandbox resolves the gateway's FQDN through the private DNS zone; the runner's `wss://<gateway FQDN>/runner` passes the gateway's IP rules and the platform's egress proxy; a new revision of the gateway app hands its runs to the new copy (`moved`, then a reattach at the next epoch).
- **The egress layer on ACA: what is left to check.** A test sandbox showed that the policy is accepted with `Full` inspection, that a ruled host reaches the gateway app through the Rewrite, that the platform's CA is trusted by `git`, `curl` and Node, and that other hosts are refused. Still to check: a pattern host such as `*.visualstudio.com`; a stale platform CA in a sandbox that lives long or resumes (issue #1749); the policy is sent inline (`egressPolicyId` issue #1865); a private feed's CA needs a `TrustBundle` at create (#1894). Details: [deploy-azure.md](deploy-azure.md#the-egress-layer-on-aca).
- **Toolchains and package feeds on Azure: check live.** Run a task on a repository with a `rust-toolchain.toml` or a `global.json` and look for "Installed ..." in the thread. Not known: how the platform's proxy streams archives of 200 MB, how long an install takes there, and whether the sandbox's disk has room. Each new sandbox installs again; there is no cache.
- **Public GitHub on Azure: check live.** In a run, clone a public repository that is not the run's own, and install a tool from a GitHub release (`mise use -g github:trunk-rs/trunk@0.21.14`). A push to that repository must fail ([deploy-azure.md](deploy-azure.md#public-github)).
- **Sandbox isolation checks** are not done: Blob, the identity endpoint and other VNet addresses from inside a sandbox.
- **Docker inside a run** is not built.
- **Certificate renewal** is not built. Renew by hand: `ether owner sign` again and a new `ether-node-membership` secret.
- **Space keys** (encryption of the store in the bucket) are not built. Anyone who can read the blob container can read the data.
- **Webhooks** are not built. Ether polls the Git host.
- **Teams** are not built. Entra agent identities are used on Azure DevOps only (not for GitHub, not for Graph).
- **Before real teams** ([roadmap.md](roadmap.md#after-v1)): offboarding in one step, an audit view of `gwcall` and `gitcall`, a restore drill on Azure ([steps](deploy-azure.md#restore-a-deployment-from-a-backup)).
- **Git route**: on Azure DevOps, protected branches are the branches with an enabled, blocking branch policy (exact or prefix); branch security (deny on a branch) is not read. The mirror cache has no size cap.
- **Azure DevOps with Agent ID is proven live for a project run only** (2026-12-21: clone, push and PR, all as the agent user). Agent ID is in preview. A personal run (as the person) is not proven live. The repository needs at least one commit on its default branch before the first run ([#177](https://github.com/nquandt/ether/issues/177)).
- **The delegated token cache is per node**: Disconnect clears it on the node that serves the request; another node may use a cached token until it expires (at most its lifetime, about an hour).

### Decisions you must make

1. **How people reach the web app.** VPN, peering, a tunnel connector or an access proxy in the VNet. Also the private DNS zone for the environment's domain, and `baseUrl`.
2. **Outbound control for the server.** The node calls the Git host and the model providers. The template adds no NAT gateway and no firewall. Check that nothing blocks these calls.
3. **Private endpoints** for Blob and Key Vault. `dataPublicNetworkAccess=Disabled` needs them, and the template does not make them.
4. **Where model and Git credentials live.** Model keys and the GitHub App key are secrets in the deployment's store, in Blob, not encrypted by Ether yet. Storage RBAC is the control today.
   **Models, one connection per agent.** In Settings, Models for this Ether, add one connection for each agent, with its own key, and select it on the agent. Then the provider also sees each agent's use apart. A Foundry deployment or an AI gateway goes in as an Endpoint: it must have the OpenAI chat shape and take the key as a bearer token. Ether does not send an Entra token or a per-agent header to it yet. Not tested against Foundry or Azure AI Gateway.
   **What Ether measures.** Tokens and an estimated cost per run, and a monthly budget per agent. The estimate uses a price from the model's name (`cost_of` in [harness.rs](../crates/ether/src/harness.rs)); an unknown name gets a default price. For a custom deployment name the budget is a rough limit: use the provider's bill for real cost.
5. **Region.** Only Central US is seen working for sandbox groups.
6. **Image source.** Use the public GHCR images, or mirror them into your own registry (then add a pull credential to the template).
7. **Sandbox size and slots.** Each run's sandbox asks for 2 cores and 4 GiB (`Size::default` in [sandbox/mod.rs](../crates/ether/src/sandbox/mod.rs)). Set `sandboxSlots` against your quota.
8. **One deployment per trust boundary.** Do not share one deployment across teams or companies that must not see each other's data.
9. **Backups.** The template keeps deleted and replaced blobs for 7 days (soft delete, no versioning). Decide your own retention (`blobRetentionDays`), and whether the storage account needs a delete lock ([deploy-azure.md](deploy-azure.md#restore-deleted-data)). Ether makes no backup by itself: decide how often you copy the container, and where the copy and the owner's recovery key are kept ([steps](deploy-azure.md#restore-a-deployment-from-a-backup)).

## 6. Operations

### Logs

The node logs to stdout and stderr. Container Apps sends them to the Log Analytics workspace of the template (30 days of retention). For a live view:

```
az containerapp logs show -g <resource-group> -n <prefix>-server --follow
```

Useful lines: `container: node key from Key Vault`, the space lines (`space <name>: leader, epoch <n>`), and at start the reason for 0 slots when a runs setting is missing.

### Health and version

- `GET /api/v1/version`: the version, the node ID and the node name. No sign-in needed. The startup, readiness and liveness probes use it.
- `GET /api/v1/setup`: whether Ether is claimed and has a model, a Git connection and a project. No sign-in needed.

Both are on port 4747, so they are reachable only from the VNet in an internal environment.

### Updates

The image tag is the version. The node never updates itself in a container. To update, deploy the template with the new image. To roll back, deploy the previous image. Keep one replica and single revision mode: two live copies would share one node key.

### Cost

- **The server does not scale to zero.** The template sets one replica (min 1, max 1), 1 CPU and 2 GiB on the Consumption profile.
- **Sandboxes** stay for the next message of their thread: 15 minutes running, then 48 hours suspended ([deploy-azure.md](deploy-azure.md#sandboxes-between-turns)). A run that fails, stops or parks deletes its sandbox. A stopped (suspended) sandbox keeps its disk and does not bill compute (documented). Sandbox pricing per hour is still an open question.
- **Quota:** 300 active cores per region per subscription for sandboxes, and 3,000 API calls per minute (documented). At 2 cores per run, that is at most 150 runs at once in a region.
- **Disk images** of the group are deleted by the service after 30 days by default. The node makes the image again when it needs it.
- **Storage** is ZRS by default (`storageSku`). Soft-deleted data counts as storage for `blobRetentionDays` ([deploy-azure.md](deploy-azure.md#restore-deleted-data)). **Log Analytics** is pay per GB.

### Cleanup

- **Sandboxes.** Each sandbox has the labels `ether.deployment`, `ether.space`, `ether.run`, `ether.epoch`, `ether.node`, `ether.kind` and `ether.name`. The node deletes its stale sandboxes at start and every 5 minutes (the orphan sweep; on a shared group only the leader sweeps). To check by hand, list the group's sandboxes by label on the data plane (see the `curl` pattern in [deploy-azure.md](deploy-azure.md#runs-on-the-sandbox-group); the list call is `GET <group path>/sandboxes?labels=ether.deployment=<id>`).
- **Azure resources.** Every resource of the template carries the `tags` parameter. List them with `az resource list --tag <name>=<value>`, or delete the resource group if it holds only Ether.
- **Key Vault** has purge protection. After a delete, the vault name stays taken for 90 days and cannot be purged. Use a new `namePrefix` or resource group for a new test.
- Before you delete the sandbox group, stop the node, or deploy with an empty `sandboxImage` (the template then sets `ETHER_SLOTS=0`), so no new sandbox starts.
