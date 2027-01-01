# Deploy Ether on Azure Container Apps

This guide puts one Ether server node on Azure Container Apps (ACA), with its store in Blob storage and its node key in Key Vault. Nothing holds a storage key or a password: the node reads Blob and Key Vault with its managed identity.

A team that takes over a deployment: start with [handoff.md](handoff.md): the steps in order, the known limits and the regular work. This page has the details.

**Status (2026-12-21).** The image, container mode, the Key Vault reader and the template are in the repository and tested locally (unit tests, `bicep build`). A first test deployment on Azure (image `test-2ac1a15`, 2026-12-21) proved the parts marked **[verified]**: the node read its key from Key Vault with the user-assigned identity, opened its spaces in Blob with the managed identity (leader at epoch 1), and served 923 ms after the process started; the sandbox group deployed. A second test (2026-12-21) with an internal environment proved the runs' network path: a sandbox of the group, from the run image's disk image, reached the node's `/runner` on the internal load balancer through deny-by-default egress (section "The sandbox listener and the sandbox group"). Marks in this guide and in the template:

- **[verified]**: seen in that test deployment.
- **[docs]**: from Microsoft's documentation, not tried by Ether.
- **[unverified]**: not in the documentation we found, or in conflict there. The preflight or the first deployment settles it.

What is in the repository:

| Part | File |
| --- | --- |
| The server image | [deploy/server/Dockerfile](../deploy/server/Dockerfile), built by [.github/workflows/server-image.yml](../.github/workflows/server-image.yml) |
| Container mode | `ether node run --container` ([container.rs](../crates/ether-config/src/container.rs)) |
| The template | [deploy/azure/main.bicep](../deploy/azure/main.bicep), example values in [main.example.bicepparam](../deploy/azure/main.example.bicepparam) |
| The sandbox group (optional; runs use it with an internal environment and `sandboxImage`) | [deploy/azure/modules/sandbox-group.bicep](../deploy/azure/modules/sandbox-group.bicep) |
| The preflight (read-only) | [deploy/azure/preflight.sh](../deploy/azure/preflight.sh) |

## What you get

```mermaid
flowchart LR
  user[Browser, CLI] -->|HTTPS, ingress| app
  subgraph vnet[VNet]
    subgraph env[Container Apps environment]
      app[ether-server<br/>web app, one replica]
      gw[ether-gateway<br/>runs, one replica<br/>optional]
    end
    sbx[sandbox subnet<br/>optional]
  end
  app <-.->|mesh| gw
  app -->|managed identity| blob[(Blob container<br/>bucket and referee)]
  app -->|managed identity, at start| kv[(Key Vault<br/>node keys, memberships,<br/>key of the store)]
  app --> logs[(Log Analytics)]
  sbx -.->|HTTPS to the gateway's FQDN, VNet only| gw
```

- **The app** `<prefix>-server`: the server image, one replica, single revision mode, ingress on port 4747 (the web app and the API), probes on `GET /api/v1/version`.
- **The gateway app** `<prefix>-gateway`, only for runs on the sandbox group (an internal environment and the group): the same image with `ETHER_ROLES=gateway`, its own node key, ingress on port 4748 for the VNet only, and a private DNS zone for the environment's domain. See [Two apps: the web app and the gateway](#two-apps-the-web-app-and-the-gateway).
- **A user-assigned managed identity** `<prefix>-node`, with Storage Blob Data Contributor on the blob container only and Key Vault Secrets User on the vault only.
- **A storage account** with shared keys off, no public blobs, TLS 1.2, and one container (`ether`) for the bucket and the referee. Deleted and replaced data can be restored for 7 days ([Restore deleted data](#restore-deleted-data)).
- **A Key Vault** with RBAC (no access policies), soft delete and purge protection. The template puts one secret in it: `ether-checkpoint-key`, the key that encrypts the store in the container. **Without this key all data is lost**: [keep a copy](#make-a-backup).
- **A Log Analytics workspace** for the container's stdout and stderr.
- **A VNet** with the environment's subnet (delegated to `Microsoft.App/environments`), and a second subnet only when the optional sandbox group is on.

The template makes no public DNS, no certificate, no private endpoints and no access proxy. The only DNS it makes is the private zone of the environment's domain, with the gateway app.

## Before you start

- An Azure subscription and a resource group in the chosen region.
- Rights on that resource group: Contributor (or Owner) to make the resources, and Owner, User Access Administrator or Role Based Access Control Administrator to make the three role assignments.
- The Azure CLI (`az`), signed in (`az login`), with Bicep (`az bicep install`).
- The `ether` CLI on your own computer ([install.md](install.md)), for the owner key and the node key. Keep the owner key there; it never goes to Azure.

### The preflight

Run the read-only preflight first and keep its output:

```
deploy/azure/preflight.sh <region> <resource-group>
```

It only reads (`az ... show` and `list`): resource providers registered (`Microsoft.App`, `Microsoft.OperationalInsights`, `Microsoft.Network`, `Microsoft.ManagedIdentity`, `Microsoft.Storage`, `Microsoft.KeyVault`), Container Apps in the region, the sandbox group resource type and its API versions, quota where `az` can read it, your roles, the resource group, and policies that often block the template (public network access, shared keys, allowed locations). A provider that is not registered needs `az provider register` by someone with the right; the script does not do it.

Then the checks that need a deployment (the [remote runner design](https://github.com/nquandt/ether/pull/70), "ACA preflight"). For the server alone:

- [x] The node's managed identity reads its key from Key Vault (the node's log says `container: node key from Key Vault`). [verified]
- [x] The node reads and writes the blob container with its managed identity (its spaces open and it leads them). [verified]
- [x] The app reaches the Git host and the model providers outbound from the VNet (no route or firewall in the way). [verified, with no firewall] Check it again if your VNet has one.
- [ ] For notifications ([decisions.md](decisions.md#notifications-on-a-phone-or-computer-2026-12-24)): the app reaches `fcm.googleapis.com`, `*.push.apple.com`, `*.push.services.mozilla.com` and `*.notify.windows.com` on port 443. Without them, only the notifications do not work. Nothing is sent before a person turns them on.
- [x] Only for runs: in an internal environment, a sandbox in the sandbox subnet reaches a port at the environment's internal load balancer. [verified 2026-12-21] So does the gateway app's HTTPS ingress by its FQDN. [verified 2026-12-21] (Below: why an external environment cannot do it.) In an internal environment the web app, and so the claim page, is reachable only from the VNet: claim the node from a machine in the VNet or through a tunnel.

For the sandbox group (the driver and runs on the group are built; see [Runs on the sandbox group](#runs-on-the-sandbox-group)):

- [x] The subscription can make a sandbox group in the region (Central US). [verified] Pricing for the expected sandbox hours and size is still open.
- [x] A role assignment of "Container Apps SandboxGroup Data Owner" (`c24cf47c-5077-412d-a19c-45202126392c`), scoped to the group, for the node's identity. [verified] The other built-in role is "Container Apps SandboxGroup Contributor" (`11b23f7a-6229-4518-88db-0576f10dd2a0`), for the control plane. The GA API version is `2026-07-01`. [verified]
- [x] The sandbox group connects to a subnet of the VNet (`vnetConnections`, which needs a `location`). [verified]
- [x] The group pulls the public sandbox image by digest: the node makes the group's disk image from it at start (not in CI). [verified]
- [x] Deny-mode egress: HTTP rules match the host only and go through the proxy on ports 80 and 443 only; a TCP transport rule to `<address>/32` and one port reaches the node's listener, and everything else is dropped. [verified]
- [x] A Transform egress rule on a WebSocket upgrade to a private VNet address: not needed. The listener's port is not 80 or 443, so the route is a TCP rule that the proxy cannot add a header to; the runner token goes in the sandbox's environment instead (a Transform on that upgrade was never tried).
- [x] The idle timer: an exec resets it, outbound traffic does not, so the node calls `keepalive` (an exec) every third of the auto-suspend interval while a run uses its sandbox and in the warm window after it, and sets the interval on each create (`aca.auto_suspend_secs`, 300 s by default). [verified for the timer; the keepalive in a run is tested on the fake group] The auto-suspend range and the maximum sandbox lifetime are still open.
- [ ] Identity lifecycle `none` blocks the identity endpoint inside a sandbox.
- [ ] From a sandbox: the deployment's Blob storage and any other private address in the VNet do not answer, only the sandbox listener.
- [ ] Cold start to the runner's `hello` under 15 s, and 20 creates in parallel (with 429 handling).

## 1. The image

Each release builds the server image and pushes it to GitHub Container Registry as a public package: `ghcr.io/<owner>/ether-server:<version>` (the first release with it is the one after 0.1.5). The same release pushes the run image as `ghcr.io/<owner>/ether-sandbox:<version>` (see [Runs on the sandbox group](#runs-on-the-sandbox-group)). GitHub Actions builds it; never a cloud build task. For a test deployment before a merge, run the `server image` workflow by hand on the branch: it pushes `ghcr.io/<owner>/ether-server:test-<short sha>`. Pin it in the template by tag, or better by digest (`ghcr.io/<owner>/ether-server@sha256:<digest>`).

The image:

- runs `ether node run --container` as its main process, as the user `ether` (uid 10001), never root;
- holds the binary in `/opt/ether/ether` and the web app in `/opt/ether/web/dist`;
- keeps its data folder in `/var/lib/ether` on the container's own disk (`ETHER_DATA`). SQLite never runs on a network share (file locks on SMB are not safe for it). The space files come back from the bucket at each start, as after a failover;
- has `git` and the CA certificates; it has no Docker and no sandbox runtime.

To build it yourself (for a mirror in your own registry): `docker build -f deploy/server/Dockerfile -t <registry>/ether-server:<version> .` from the repository root, then push it with your registry's own tools. The base images are pinned by digest in the Dockerfile.

## 2. The owner key and the node key

On your own computer:

```
# The owner key and the recovery key (once per deployment). Keep the folder.
ether owner --dir <owner folder> init

# A node key for the server, in a folder of its own. Prints the node ID.
ether --data <key folder> node id

# The node's membership: a certificate signed by the owner key.
ether owner --dir <owner folder> sign --node <node ID> --name server-1
```

The last command prints a membership (`ethermember1…`). The node key is `<key folder>/node.key`, 32 bytes.

For runs on the sandbox group, make a second node key and membership the same way, for the gateway app (`--name gateway-1`, in another key folder). Two apps are two nodes.

## 3. Deploy the template

Copy [main.example.bicepparam](../deploy/azure/main.example.bicepparam), set `serverImage` and the other values, then:

```
az deployment group create -g <resource-group> \
  -f deploy/azure/main.bicep -p <your .bicepparam>
```

Parameters that matter:

| Parameter | What it does |
| --- | --- |
| `serverImage` | The image, pinned. |
| `namePrefix` | The start of each resource name (3 to 11 letters and digits). |
| `ingressAllowedCidrs` | Source ranges allowed at the ingress; empty means anyone (put an access proxy in front then). |
| `internalEnvironment` | The environment gets no public address; the web app is reachable only in the VNet. [docs] |
| `baseUrl` | The public URL when a proxy or a custom domain is in front; else the app's own address. |
| `customDomain`, `customDomainCertificateId` | Your own host name for the web app and its certificate in the environment (see [Your own host name](#your-own-host-name)). |
| `vaultAdminPrincipalId` | Optional: your object ID, to get Key Vault Secrets Officer on the vault so you can set the secrets. |
| `vnetAddressPrefix`, `appsSubnetPrefix`, `sandboxSubnetPrefix` | The network ranges: `10.40.0.0/16`, `10.40.0.0/23` and `10.40.2.0/23` unless you set them. Choose ranges that are free in your network before the first deployment. |
| `extraSubnets` | Every subnet that you add to the VNet. A deployment sets the whole list of subnets: one that is not here is removed, or the deployment fails because it is in use. |
| `dnsVnetIds` | Other VNets that find the web app by its name ([Reach the web app](handoff.md#reach-the-web-app)). |
| `blobRetentionDays` | How many days deleted and replaced data can be restored, 1 to 365; 7 by default ([Restore deleted data](#restore-deleted-data)). |
| `dataPublicNetworkAccess` | `Disabled` needs private endpoints, which the template does not make. |
| `deploySandboxGroup` | Optional: a sandbox group for runs (below). With `internalEnvironment=true` it adds the gateway app too. |
| `sandboxImage` | The run image for the group: the sandbox image pinned by digest (`ghcr.io/<owner>/ether-sandbox@sha256:<digest>`), or `disk:<id>` of a group disk image. Empty: no runs (`ETHER_SLOTS=0`). |
| `sandboxSlots` | Runs at once on the group (4), when runs are on. |
| `auditDays` | How many days the audit records stay (0, the default: they stay for ever). Ether deletes older ones, and they do not come back. |
| `egressFeeds` | The public package hosts that run sandboxes may read: presets and host names. All presets by default; `''` for none ([Package feeds](#package-feeds)). |
| `egressGithub` | The public GitHub repositories that run sandboxes may read, besides the run's own: `on` (the default), `off`, or owners and repositories, comma-separated ([Public GitHub](#public-github)). |
| `egressAdoFeeds` | The private Azure Artifacts feeds that runs may read as their own Azure DevOps identity: `<org>/<project>/<feed>`, `<org>/<feed>` or `<org>`. Default `''`: none ([Private feeds](#private-feeds)). |

The outputs name the app's URL, the vault and the identity's client ID; with the gateway app, `gatewayName`, `gatewayUrl` and `runnerUrl`.

The first start fails until the secrets are set (the node stops with "key vault: no secret ether-node-key"). The platform restarts it; set the secrets and it starts.

### Your own host name

The first deployment makes the environment; the host name needs a certificate in it, so set it in a second deployment.

1. Make the DNS record `TXT asuid.<host>` with the app's verification ID: `az containerapp show -g <resource-group> -n <prefix>-server --query properties.customDomainVerificationId`. Point `<host>` at your proxy, or at the environment.
2. Put the certificate in the environment: `az containerapp env certificate upload -g <resource-group> -n <prefix>-env --certificate-file <file>`. It prints the certificate's `id`.
3. Set `customDomain` to the host and `customDomainCertificateId` to that ID, and deploy again. `baseUrl` follows the host.
4. With Entra sign-in, add `https://<host>/api/v1/oidc/callback` to the app registration's redirect URIs.

A proxy in front (Azure Front Door, a tunnel) must send the same host name to the app, or the app's ingress does not find it.

**A deployment replaces what was set on the app by hand.** That includes a host name bound with `az containerapp hostname bind` and the app's secrets: with Container Apps authentication ("Easy Auth") in front, set its client secret again after each deployment (`az containerapp secret set`).

**Easy Auth needs ID tokens.** If you put Easy Auth in front and use an app registration for it, turn ID tokens on (`az ad app update --id <app ID> --enable-id-token-issuance true`) and add the redirect URI `https://<host>/.auth/login/aad/callback`. Without ID tokens each sign-in ends in HTTP 401, and the log of the `http-auth` container shows `AADSTS700054`.

## 4. Set the node's secrets

With Key Vault Secrets Officer on the vault (`vaultAdminPrincipalId`, or ask the vault's admin):

```
az keyvault secret set --vault-name <vault> --name ether-node-key \
  --encoding base64 --file <key folder>/node.key
az keyvault secret set --vault-name <vault> --name ether-node-membership \
  --value '<membership from step 2>'
```

With the gateway app, set its own pair too (the template sets `ETHER_KEYVAULT_NODE_KEY` and `ETHER_KEYVAULT_MEMBERSHIP` on it):

```
az keyvault secret set --vault-name <vault> --name ether-gateway-node-key \
  --encoding base64 --file <gateway key folder>/node.key
az keyvault secret set --vault-name <vault> --name ether-gateway-membership \
  --value '<the gateway's membership>'
```

`--encoding base64` stores the file's bytes in base64, which is what the node reads [docs]. Restart the revision (or wait for the next restart). When the node runs, delete `<key folder>`: the vault is then the only copy of the node key. Keep the node IDs: you need them to renew a membership and to remove a node.

At each start the node reads its secrets with its managed identity (`IDENTITY_ENDPOINT` and `IDENTITY_HEADER`, which Container Apps sets, with the identity in `ETHER_AZURE_CLIENT_ID`), writes the key to `node.key` in its data folder (only its user can read it), and uses the membership when it has none saved. A key in the vault always wins over a different key on the container's disk. Other secret names: `ETHER_KEYVAULT_NODE_KEY`, `ETHER_KEYVAULT_MEMBERSHIP`.

**The key that encrypts the store needs no step.** The template makes the secret `ether-checkpoint-key` when the vault has none (`@onlyIfNotExists`, Bicep 0.38 or later), from new random GUIDs (at least 122 random bits). Later deployments leave it as it is [docs]. The node reads it at each start. Do not change or delete it: nothing in the store would open any more. Save a copy now, in another place than the vault ([Make a backup](#make-a-backup), step 4). A deleted secret can be recovered for 90 days (`az keyvault secret recover`); until then a deployment fails, because the name is taken [docs]. A deployment that has the Entra token key or `ETHER_CHECKPOINT_KEY` goes on with that key for saved secret files ([step-files.md](design/step-files.md#the-key)).

**An earlier deployment** gets the secret when you deploy the new template with the new image. With only a new image, the vault has no secret. Then the store stays clear, or, if you use the Entra token key, that key encrypts it for good: deploy the template and the image together.

**The store of an earlier deployment** is encrypted at the first start of the new image with the key. The old revision runs beside the new one for a short time; the new one waits until no node that it reaches is too old, so nothing is lost. An old revision cannot read the encrypted store, so you cannot go back to an older image after that. It is over when the log says `space <space>: the bucket has no clear object of it` for each space. Soft delete keeps the deleted clear objects for `blobRetentionDays` (7) more days, and older backups stay clear. If other people could read the container before, renew the model keys and Git tokens.

Without `ETHER_KEYVAULT_URL` the node makes its own key on the container's disk and warns: a new container would then be a new node with no membership. Use Key Vault.

## 5. Claim Ether

An enterprise deployment signs people in with Microsoft Entra ID and has no claim: see [Sign-in with Microsoft Entra ID](#sign-in-with-microsoft-entra-id). The claim below is for a deployment without it.

The node prints no claim link in a container. Get the owner code from the node itself:

```
az containerapp exec -g <resource-group> -n <prefix>-server --command "ether node claim"
```

It prints a one-time code and a link. (`ether node claim` talks to the node through its local socket in `/var/lib/ether`; this needs the exec shell to run as the image's user `ether` [unverified].) Open `<app URL>/claim`, enter the code, and give your name: you are the owner. Then add a model (Settings, Models).

### Sign-in options

As on any node ([v1-progress.md](v1-progress.md#sign-in-on-a-new-device)):

- **Approve from a signed-in device**: a new browser or the CLI (`ether login <app URL>`) shows a code; approve it from a device that is signed in.
- **Enter a code**: `ether node claim` (through `az containerapp exec`) for the owner, or an invite from Settings, People and sign-in.
- **OIDC**: Settings, People and sign-in, "How people sign in", with any OpenID Connect provider (Microsoft Entra ID among them). Register `<app URL>/api/v1/oidc/callback` at the provider. With [Sign-in with Microsoft Entra ID](#sign-in-with-microsoft-entra-id) the deployment sets the provider instead.

### Sign-in with Microsoft Entra ID

For an enterprise deployment (owner decision 2026-12-21, [decisions.md](decisions.md#enterprise-sign-in-with-microsoft-entra-id-2026-12-21)). Two Entra groups say who gets in; Ether has no claim code and no invites:

- A member of the **admin group** is an Ether owner.
- **The servers hold each person's own space.** Nobody chooses a node for it, and nobody approves a new device: Microsoft signs each device in.
- **The deployment is for a team**: new projects act as an agent, and the first owner is not asked who Ether is for. An owner can change it in Settings, General.
- A member of the **users group** is a member. The person is made at their first sign-in, with the name and email from the token; nobody invites them.
- Anyone else is refused: "your Microsoft Entra account is in neither of this Ether's groups".
- The groups are read again at **each sign-in**, at each **session renewal** (once a day of use) and before each start of a schedule of a personal project. The renewal is silent: nobody signs in for it. Leaving the admin group makes an owner a member; leaving both groups ends all sessions, and the schedules of the person's personal projects stop. So a removal from a group takes effect at the latest a day of use after it.
- **The schedules and triggers of a project with an agent do not depend on a person.** They start as the agent, with its own identity, also when the person who added them has left or has not signed in for a long time. They stop when somebody deletes them, archives the project or stops the agent. After a person leaves, look at the schedules of their projects.
- **An owner can remove a person at once** in Settings, People and sign-in. The person is signed out everywhere and cannot sign in, whatever the groups say, until an owner chooses "Let back in". Ether also stops their runs, takes them out of the projects and deletes their accounts and keys. Take them out of the Entra group too: Ether cannot do that.
- Claim codes and invites are off: there is no claim link at start, `ether node claim` and `POST /api/v1/claim` refuse with the reason, and `GET /api/v1/setup` says the deployment is claimed (`claimed: true`, `entra: true`). Settings, People and sign-in shows the provider read-only. A signed-in device cannot approve a new one, because the tenant's rules (more factors, a managed device) hold for each device only at Microsoft: open the app there and sign in. So `ether login` of the CLI is off too.

**What the template needs.** The template makes no Entra objects. [entra-setup.sh](../deploy/azure/entra-setup.sh) makes them with the Azure CLI, names from its arguments, and prints the IDs:

1. Deploy once without Entra to get the outputs `entraRedirectUri` (`<app URL>/api/v1/oidc/callback`) and `nodeIdentityPrincipalId`. (Or set the Entra parameters at once and run the script before anyone opens the app.)
2. Run the script, signed in to the tenant as someone who may make app registrations and groups:

   ```
   deploy/azure/entra-setup.sh --app-name <name> --redirect-uri <entraRedirectUri> \
     --admin-group <owners group name> --users-group <members group name> \
     --identity-principal-id <nodeIdentityPrincipalId> --token-key-vault <keyVaultName>
   ```

   The script stops at a group or an app registration that already has the name, and shows its owners. In many tenants anyone can make a group, and the people who control the admin group are the owners of this Ether. If the object is yours, run the script again with `--use-existing`. Use that option also for each later run.

   It makes (or finds) the two security groups, the app registration (single tenant, a Web redirect URI, the groups claim `ApplicationGroup` in the ID token, the optional `email` claim, its own pre-authorized permission `sign-in`), its service principal, and a **federated credential** on the app registration that trusts the deployment's identity (the managed identity every node has): issuer `https://login.microsoftonline.com/<tenant>/v2.0`, subject the identity's principal ID, audience `api://AzureADTokenExchange`. It assigns both groups to the app, so the token lists only those two. And it makes the **token key** in the Key Vault.
3. Set the parameters it prints and deploy again:

   | Parameter | Value |
   | --- | --- |
   | `entraClientId` | The app registration's application (client) ID. Empty: no Entra sign-in |
   | `entraTenantId` | The tenant; empty means the deployment's tenant |
   | `entraAdminGroupId` | The admin group's object ID |
   | `entraUsersGroupId` | The users group's object ID |
   | `entraCredential` | `managed_identity` (default): the federated credential, no secret. `key_vault_secret`: a client secret in the deployment's Key Vault |
   | `entraSecretName` | With `key_vault_secret`: the secret's name (default `ether-entra-client-secret`) |
   | `entraTokenKeySecretName` | The token key's name in the Key Vault. Set it always: without it people sign in again each day, and the schedules of a personal project stop three days after the last sign-in of its person |
   | `entraGraphGroups` | `false` (default). `true` only for [the option with Graph](#option-graph) |

4. Add people to the groups. The first person in the admin group to sign in finds Ether ready, with no claim.

**The client credential.** With `managed_identity` the node asks its managed identity for a token for `api://AzureADTokenExchange` and sends it as the client assertion (`client_assertion_type=urn:ietf:params:oauth:client-assertion-type:jwt-bearer`) to the tenant's token endpoint: no secret exists anywhere. The fallback, `key_vault_secret`, reads a client secret from the deployment's Key Vault with the same identity (`entra-setup.sh --secret-vault <vault>` makes one and stores it there; it expires in a year, so renew it). Change `entraCredential` with the script's matching option.

**No Microsoft Graph permission.** The groups come from the ID token. At a sign-in Microsoft also gives Ether a refresh token of the person; Ether seals it with the token key. To read the groups again, Ether redeems it for a new ID token, which has the groups of that moment, and checks this token as at a sign-in. The person sees nothing. This also works for a schedule of a personal project while nobody is online. A project with an agent does not need it.

What to know about the groups:

- **Entra ID P1** is needed to assign a group to an app.
- **Direct members only.** A person in a group inside one of the two groups is not in the token.
- **Assignment required** on the enterprise application can be on or off. Ether refuses people outside the groups in each case.
- **Nobody agrees to anything**, no person and no admin. The basic scopes (`openid`, `profile`, `email`, `offline_access`) alone belong to Microsoft Graph and need a consent, which many tenants keep for admins ("Need admin approval", `AADSTS65001`). So the script gives the app its own permission, `api://<client ID>/sign-in`, and pre-authorizes the app for it. The sign-in asks for this permission together with the basic scopes, and then Entra needs no consent. The permission opens nothing: Ether does not use its access token.

What happens when Microsoft does not give the groups:

| Microsoft says | Sessions | Schedules and triggers of a personal project |
| --- | --- | --- |
| The account is disabled, deleted or not let in | End at once | Stop |
| Sign in again (the refresh token ended, a password was reset, a Conditional Access rule wants it) | The next renewal ends the session; the person signs in | Go on for three days after the last good check, then each start shows a failed thread that says who must sign in |
| Nothing (an outage) | Go on for three days after the last good check | The same |

**Conditional Access.** Ether redeems the refresh token from Azure, not from the person's device. A rule on the location or the device can refuse that. Then people sign in each day, and the schedules of personal projects stop after three days. Exclude the sign-in app from such a rule, or accept this.

<a id="option-graph"></a>
**Option: Graph.** Use this only if you must have nested groups, or if your tenant has no P1 and people are in more than 200 groups. Run the script with `--grant-graph`, and set `entraGraphGroups` to `true`. Then Ether asks Graph (`POST /v1.0/users/<object ID>/checkMemberGroups` with the two group IDs) at each renewal, and at a sign-in when the token lists no groups. It needs the **application** permissions `GroupMember.Read.All` and `User.ReadBasic.All` with admin consent, and these read every group and every user of the tenant. A group with hidden membership also needs `Member.Read.Hidden`. With `--groups-claim SecurityGroup` and no Graph, a person in more than 200 groups is refused with the reason.

### In front of the web app

The app's ingress is public HTTPS by default. Choose one:

- **An IP allowlist**: `ingressAllowedCidrs` with your office or VPN ranges.
- **An internal environment**: `internalEnvironment=true`; the web app is reachable in the VNet only, and you reach it over a VPN, a peering, or a tunnel connector in the VNet.
- **An access proxy**: a sign-in proxy (for example Cloudflare Access with a tunnel, or Azure Front Door with your sign-in in front) at your own domain; set `baseUrl` to it and limit the ingress to the proxy. The web app handles an expired proxy session ([v1-progress.md](v1-progress.md#the-web-client-with-no-node-on)).

The template builds none of the proxies. With runs on the group the environment is internal (the gateway's ingress must be VNet only), so the web app is too. To give people the web app then, front it with a public environment in the same VNet (a second Container Apps environment, external, for the web app only; the template does not make it), or with Azure Front Door and Private Link to the internal environment. A Cloudflare tunnel in the VNet is fine for tests.

## Container mode

`ether node run --container` (the image sets `ETHER_CONTAINER=1`) runs the node as the container's main process:

- **Settings from the environment.** At each start the node writes `config.json` from the `ETHER_*` variables, so the template is the only place to change them:

  | Variable | Default |
  | --- | --- |
  | `ETHER_REFEREE` | required: `azure+https://<account>.blob.core.windows.net/<container>?auth=managed&client=<client ID>` (the template sets it) |
  | `ETHER_BUCKET` | the referee |
  | `ETHER_SPACES` | `default` |
  | `ETHER_NETWORK` | `public` (or `direct`) |
  | `ETHER_HTTP` | `0.0.0.0:4747` |
  | `ETHER_BASE_URL` | none |
  | `ETHER_GATEWAY_HTTP` | loopback; the template sets `0.0.0.0:4748` on the gateway app |
  | `ETHER_ROLES` | `control,gateway` (both). `control`: the web app and the API, no runs. `gateway`: owns the runs (`/runner`, `/gw`, `/git`), and its web port answers only `/api/v1/version` and the issuer's discovery. The template sets `control` on the web app and `gateway` on the gateway app |
  | `ETHER_SLOTS` | `0`; the template sets `sandboxSlots` when runs are on (below) |
  | `ETHER_AUDIT_DAYS` | `0`; the template sets `auditDays` |
  | `ETHER_KEYVAULT_URL` | none: the node key stays on the container's disk |
  | `ETHER_AZURE_CLIENT_ID` | the system identity |
  | `ETHER_MEMBERSHIP` | none: the membership from Key Vault or the data folder |
  | `ETHER_CHECKPOINT_KEY` | a key derived from the Entra token key, else the Key Vault secret, else the key of another node; with none, the store is not encrypted, and secret files (`.env` and such) are not saved in checkpoints ([step-files.md](design/step-files.md#the-key)). Base64 of 32 random bytes, the same on every node; take it from a secret. You do not need it |
  | `ETHER_KEYVAULT_CHECKPOINT_KEY` | `ether-checkpoint-key`: the name of the secret in `ETHER_KEYVAULT_URL` with the key that encrypts the store and saved secret files. A value that is not the base64 of 32 bytes stops the start |
  | `ETHER_SEAL_STORE` | `on` with a key from a setting or Key Vault. `off` keeps a clear store clear; it does not decrypt a store that is encrypted ([architecture.md](architecture.md#what-the-bucket-shows)) |
  | `ETHER_ACA_GROUP` | none: no ACA sandbox group. The group's resource ID (`/subscriptions/<sub>/resourceGroups/<rg>/providers/Microsoft.App/sandboxGroups/<name>`); it makes the node setting `aca` |
  | `ETHER_ACA_ENDPOINT` | none: the group's data-plane endpoint (`managementEndpoint`; the template's `sandboxGroupEndpoint`). This or `ETHER_ACA_REGION` is needed with a group |
  | `ETHER_ACA_REGION` | none: the group's region (such as `centralus`), for the regional endpoint, instead of `ETHER_ACA_ENDPOINT` |
  | `ETHER_ACA_CLIENT_ID` | `ETHER_AZURE_CLIENT_ID`, else the system identity: the managed identity that signs in to the group |
  | `ETHER_ACA_VNET_CONNECTION` | none: the group's VNet connection that each sandbox joins (the template's is `default`) |
  | `ETHER_ACA_IMAGE` | none: the run image (an OCI image pinned by digest, `disk:<id>` or `public:<name>`). Runs on the group need it |
  | `ETHER_ENTRA_TENANT` (or `ETHER_ENTRA_ISSUER`, `ETHER_ENTRA_AUTHORITY`), `ETHER_ENTRA_CLIENT_ID`, `ETHER_ENTRA_ADMIN_GROUP`, `ETHER_ENTRA_USERS_GROUP` | none: no Entra sign-in. All four together turn on [Sign-in with Microsoft Entra ID](#sign-in-with-microsoft-entra-id); one without the others stops the start with the reason |
  | `ETHER_ENTRA_CREDENTIAL` | `managed_identity` (the federated credential with `ETHER_AZURE_CLIENT_ID`'s identity); or `key_vault_secret`, with `ETHER_ENTRA_SECRET_NAME` in `ETHER_KEYVAULT_URL` |
  | `ETHER_ENTRA_GRAPH_GROUPS` | `false`: no call to Microsoft Graph for the sign-in. `true`: also ask Graph for the groups ([the option with Graph](#option-graph)); the template sets `entraGraphGroups` |
  | `ETHER_ENTRA_GRAPH` | `https://graph.microsoft.com` (a national cloud sets its own) |
  | `ETHER_ACA_NODE_URL` | none: the gateway's stable name as a sandbox reaches it: `https://<gateway app FQDN>` (port 443 by default; the egress rule is an HTTPS rule for the host), or `http://<IPv4 address>:<port>` (a TCP rule; it cannot sit next to the egress layer's HTTP rules). Runs on the group need it |
  | `ETHER_ACA_EGRESS_GATEWAY` | none: the egress layer's Rewrite rules for the ruled hosts go to this host name of the gateway (`https://<fqdn>`, `http://<fqdn>` or a bare FQDN; no IP address, no port) ([The egress layer on ACA](#the-egress-layer-on-aca)) |
  | `ETHER_EGRESS_FEEDS` | none: a sandbox reaches no package host. Presets and host names, comma-separated; the template sets `egressFeeds`, all presets by default ([Package feeds](#package-feeds)). An unknown name stops the start with the reason |
  | `ETHER_EGRESS_GITHUB` | `on`: a sandbox may read every public GitHub repository. `off`, or owners and repositories, comma-separated (`rust-lang,acme/app`); the template sets `egressGithub` ([Public GitHub](#public-github)). An entry that is not a name stops the start with the reason |
  | `ETHER_EGRESS_ADO_FEEDS` | none: no private feed. Azure Artifacts feeds, comma-separated; the template sets `egressAdoFeeds` ([Private feeds](#private-feeds)). A wrong entry stops the start with the reason. |
  | `ETHER_ADO_ORG` | none: the Azure DevOps organization URL for a Microsoft Entra connection when the form leaves it empty; the template sets `adoOrgUrl` |
  | `ETHER_AGENT_ID_BLUEPRINT` | none: no team agent acts on Azure DevOps. The Agent ID blueprint's client ID; the template sets `agentIdBlueprint` |
  | `ETHER_ENTRA_TOKEN_KEY_SECRET` | none: no Microsoft account tokens are kept, so the groups are read only at a sign-in. The token key's secret name in `ETHER_KEYVAULT_URL`; the template sets `entraTokenKeySecretName` |

  With `deploySandboxGroup=true` the template sets the four `ETHER_ACA_*` variables (group ID, endpoint, the node identity's client ID, VNet connection); without it, none. With an internal environment and `sandboxImage` as well, it sets them on the gateway app with `ETHER_ACA_IMAGE`, `ETHER_ACA_NODE_URL` and `ETHER_ACA_EGRESS_GATEWAY` (both the gateway app's FQDN) and `ETHER_SLOTS`. A node with a group but without the image, the address or the VNet connection starts with 0 slots and says which setting is missing. A container signs in to the group with its managed identity only. Another `ETHER_ACA_*` variable without `ETHER_ACA_GROUP`, or a group with neither a region nor an endpoint, stops the start with the reason.

  A folder as the referee or the bucket is refused: it would be lost with the container. A storage move from the web app works, but the next start reads `ETHER_REFEREE` again: change the app's setting together with the move.
- **No self-update.** The image tag is the version. The node never downloads or swaps itself; Settings, Updates shows each node's version and "updated by redeploy", or "<version> is available: redeploy with its image tag", and has no "Update now" for it. To update, deploy the template of the new release with its image. Do not go back to an older image: it cannot read what a newer one wrote ([the encrypted store](#4-set-the-nodes-secrets)). Go forward to a fixed release, or restore a backup.
- **No service install.** `ether node install`, `uninstall` and `service` refuse in a container: the platform starts and restarts the node.
- **Logs** go to stdout and stderr, which Container Apps sends to Log Analytics. There is no `ether.log`.
- **Runs only on the sandbox group.** The image has no Docker. With the sandbox group set up for runs (below) the node runs its runs in sandboxes of the group through `ether-runner`; else `ETHER_SLOTS=0` and runs need another node with a sandbox. Assistant runs (with the recall tools) run there too.

## One revision, one node identity

The app is in single revision mode with one replica: one copy holds the node key at a time, most of the time. A change of the template's container settings (a new image tag, a new variable) makes a new revision, and for a short time the old and the new copy both run [docs: the new revision gets traffic once it is ready, then the old one is stopped]. They share the node key, so:

1. The new copy starts, reads the same key and membership, and restores the spaces from the bucket. Each lease record names the holder by node ID **and** by process: a random instance ID that each process makes at start ([elector.rs](../crates/ether-lease/src/elector.rs), `process_instance`). The node ID is the same, the instance is not, so the new copy treats the old one like any other node: it follows, and does not take the lease (`Took::Mine` is only for the same process).
2. The new copy answers `GET /api/v1/version`, becomes ready, and traffic moves to it. Until then the old copy keeps the leases and writes; a write that reaches the new copy goes to the leader, as on any follower.
3. The new copy asks the old one to hand over ([handover.rs](../crates/ether-cluster/src/handover.rs)), because the platform keeps the old copy for about 40 s more. It asks at its first request that is not a health probe, or 15 s after its first health probe. The request is the object `handover/<node id>.json` in the referee, and each copy looks there every 3 s. The old copy hands over only to a process that started later than itself. Its process then waits for the SIGTERM (5 minutes at most), so the platform does not start it again. If the old copy has a version before 0.1.22, or if the request does not arrive, step 4 does the same work later.
4. The platform stops the old copy with SIGTERM. The node stops as on any clean stop: its runs hand over, it ships its last writes and **releases each lease**. The new copy reads the released lease at its next poll (each second) and takes it with the next epoch (`Took::Released`). The hand-over takes about a second after the old copy's release (a test on the paused clock proves under 3 s).
5. If the old copy is killed with no release (no SIGTERM, or the grace period ran out), the new copy takes each lease when it runs out: 10 s of lease plus 2 s of grace, so about 12 s with no leader for its spaces.
   While it waits, the log of the new copy says one time: `an earlier copy of this node still runs and leads its spaces. This is normal in an update`. A line with `PROBLEM: an earlier copy of this node still leads …` comes after 2 minutes: then the old copy did not stop. Look for an old revision that still runs, or for another computer with the same node key.
6. If the new copy fails to start, the old one keeps serving: a new revision that never becomes ready gets no traffic [docs].

The two copies never take a lease from each other: a copy that reads its own node ID with another instance waits like any other node. A lease that **another** node releases in that time (the web app and the gateway app update together) goes to the old copy or to another node, not to the new copy: with the new copy as leader the old one could write nothing, and its runs could not hand over. For this each copy is in the list `copies/<node id>.json` in the referee until its leases are released. The new copy looks there each second, for 60 s at most (a copy that crashed stays in the list), and it takes such a lease earlier if nobody else does for 12 s. Every write of the store is still conditional on the lease's version and epoch, so a copy that was paused past its lease is fenced. A lease record of an earlier Ether version has no instance ID; it counts as another process, so the first start after the upgrade waits for that lease to run out or be released. Peers on the mesh may reach either copy while both run, as both have one node ID [unverified].

The gateway app follows the same steps. Its runs keep their sandboxes: at the stop each run commits a free lease, the runner gets `moved`, and the new copy adopts the live sandbox at the next epoch (the runner reconnects to the same FQDN with the same token, and replays from the acked sequence in the store). A copy killed with no SIGTERM leaves its run leases until they run out; then the new copy adopts. A sandbox that is gone (a dead machine) restages from the checkpoint ([design/remote-runner.md](design/remote-runner.md), section 14).

Keep `minReplicas` and `maxReplicas` at 1, and never use multiple revision mode: two live revisions would be two copies with one key for as long as both live. More server nodes are more apps, each with its own node key and membership (`ether owner sign` per node).

## Two apps: the web app and the gateway

With `internalEnvironment=true` and `deploySandboxGroup=true` the template makes two apps from the same image ([design/remote-runner.md](design/remote-runner.md), section 14):

- **The web app** `<prefix>-server`: `ETHER_ROLES=control`. The web app and the API; it runs no runs and has no sandbox listener. It reaches the gateway over the mesh.
- **The gateway app** `<prefix>-gateway`: `ETHER_ROLES=gateway`. It owns the runs, and serves `/runner`, `/gw` and `/git` on `0.0.0.0:4748` (`ETHER_GATEWAY_HTTP`). Its HTTP ingress targets 4748 on its own FQDN, `<prefix>-gateway.<environment domain>`; in an internal environment that is for the VNet only [docs]. Its IP rules allow only the sandbox subnet. Its web port answers only `/api/v1/version` (the probes) and the issuer's discovery.
- **A private DNS zone** named for the environment's default domain, with `*` and `@` to the environment's static IP, linked to the VNet ([modules/private-dns.bicep](../deploy/azure/modules/private-dns.bicep)). A sandbox finds the gateway's FQDN by it.
- **The runner's URL** is `https://<gateway FQDN>` (`ETHER_ACA_NODE_URL`, output `runnerUrl`), and the egress layer's Rewrite rules go to the same name (`ETHER_ACA_EGRESS_GATEWAY`). A sandbox's egress is deny with an HTTPS rule for that host. There is no TCP transport rule, so the HTTP rules of the egress layer work next to it.

What we know from the earlier single-app layout (a second TCP port, 4748, on the web app):

- **Exposed port 80 breaks the app.** [verified] An additional port mapping with `exposedPort: 80` next to the HTTP ingress: the new revision was never made. The two apps need no additional port.
- **`external: false` cannot reach a sandbox.** [docs] It is reachable only from other apps in the same environment. A sandbox is not an app of the environment. So the gateway's ingress is `external: true` in an internal environment: the VNet only.
- **An internal environment works.** [verified 2026-12-21] A sandbox of the group, with its VNet connection, reached `<internal load balancer IP>:4748/runner` and the node answered. The gateway app's HTTPS ingress by name, through the private DNS zone, carries each run today. [verified 2026-12-21]
- **The ingress allowlist counts.** [verified] With an allowlist, a sandbox's call was refused until the sandbox subnet was on it. The gateway's IP rules allow the sandbox subnet only.
- **A TCP rule drops the HTTP rules.** [verified] With `defaultAction: Deny` HTTP rules match the host only, on ports 80 and 443. A TCP transport rule to another port works, but then the HTTP rules are dropped. So the runner's route is HTTPS on 443 by name. The runner token stays in the sandbox's environment (`ETHER_RUNNER_TOKEN`, which the runner removes from the environment of what it starts): a Transform on a WebSocket upgrade is not proven.
- **Why not public.** [verified] A sandbox's outbound address is a shared address of the platform, so allowing it on a public ingress would open the gateway to other tenants' sandboxes.

Without the internal environment the one app has both roles and `ETHER_SLOTS=0` (no runs).

`deploySandboxGroup=true` adds [modules/sandbox-group.bicep](../deploy/azure/modules/sandbox-group.bicep): a sandbox group, its VNet connection to the sandbox subnet, and the node identity's SandboxGroup Data Owner role on the group only. The gateway app gets the group as its `aca` setting: `ETHER_ACA_GROUP`, `ETHER_ACA_ENDPOINT` (the group's `managementEndpoint`), `ETHER_ACA_CLIENT_ID` (the node identity) and `ETHER_ACA_VNET_CONNECTION` (`default`). Runs use the group when the environment is internal and `sandboxImage` is set (next section).

- The resource type is `Microsoft.App/sandboxGroups@2026-07-01` (GA) with its child `vnetConnections`. A subscription's provider list (2026-12-21) shows both types at `2026-07-01` and `2026-02-01-preview`, with Central US among the regions. `Microsoft.ContainerInstance` has no sandbox types there. The preflight shows the API versions and regions of your subscription.
- Bicep has no types for it yet (warning BCP081), so `bicep build` cannot check its properties.
- [verified] The group deploys with no properties of its own. Its properties show `enableDetailedMetrics`, `managementEndpoint` (`https://management.<region>.azuredevcompute.io`, the data-plane endpoint for the driver; the template outputs it as `sandboxGroupEndpoint`) and `provisioningState`. The quickstart's `defaultCpu`, `defaultMemory`, `defaultDisk`, `maxSandboxCount` and `defaultTimeoutSeconds` were not taken by the GA API (not echoed back), so the module sets none; the driver sets size and timeout per sandbox.
- [verified] `vnetConnections` is a child named `default` with `properties.subnetId`, and needs a `location`.
- [verified] The role "Container Apps SandboxGroup Data Owner" has the ID in the module.

### Runs on the sandbox group

Set `internalEnvironment=true`, `deploySandboxGroup=true` and `sandboxImage`. Then:

1. **The run image.** [.github/workflows/sandbox-image.yml](../.github/workflows/sandbox-image.yml) builds the sandbox image (Pi, Node, Git, `ether-runner`) in GitHub Actions and pushes it to GHCR as `pi-<version>` and `pi-<version>-<commit>` in a release or a run by hand, and in a release also as `<version>`; the job summary names it by digest. The package must be public: the group pulls it with no credential. Put `ghcr.io/<owner>/ether-sandbox@sha256:<digest>` in `sandboxImage`.
2. **The group's disk image.** A sandbox cannot start from an OCI image, only from a disk image of the group (or a public one, or a snapshot). At its start (the probe) the node looks for the group's disk image named for the run image (`ether-sandbox-<first 12 digits of the digest>`), and makes it from the registry when there is none (`POST /diskimages`, then it waits until it is `Ready`, at most 15 minutes). The service deletes a disk image after 30 days by default; the node makes it again at the next start or create. [verified: a disk image from the GHCR digest was `Ready` at once; a sandbox from it ran in about 7 s; the node made it with its managed identity at start, and the start's sandbox check took 15 s]. To make it by hand instead, and set `sandboxImage` to `disk:<id>`:

   ```sh
   TOKEN=$(az account get-access-token --resource https://dynamicsessions.io --query accessToken -o tsv)
   # <group path>: the group's resource ID without "/providers/Microsoft.App"
   curl -X POST -H "Authorization: Bearer $TOKEN" -H "Content-Type: application/json" \
     "<sandboxGroupEndpoint><group path>/diskimages?api-version=2026-09-01-preview" \
     -d '{"name": "ether-sandbox-<digest12>", "source": {"kind": "registry", "imageUrl": "ghcr.io/<owner>/ether-sandbox@sha256:<digest>"}}'
   ```

3. **The gateway app.** The template sets `ETHER_ACA_IMAGE`, `ETHER_ACA_NODE_URL` (`https://<gateway FQDN>`, also the output `runnerUrl`), `ETHER_ACA_EGRESS_GATEWAY` and `ETHER_SLOTS` (`sandboxSlots`) on it. Each run gets a sandbox of the group with the run image, the VNet connection, egress denied except an HTTPS rule for the gateway's FQDN (and the egress layer's rules), and `ether-runner` as its command; the runner dials `wss://<gateway FQDN>/runner`, and model and Git calls go over that connection ([architecture.md](architecture.md), section 8). The runner token is signed: it names the run, the sandbox and the epoch, so a new copy of the gateway takes the same runner after a restart.

Sources (read on 2026-12-21): the [sandbox quickstart with Bicep](https://sandboxes.azure.com/docs/sandboxes/quickstart/setup-bicep), [Container Apps sandboxes overview](https://learn.microsoft.com/en-us/azure/container-apps/sandboxes-overview).

### Sandboxes between turns

After a turn its sandbox stays for the next message of the thread ([design/remote-runner.md, section 15](design/remote-runner.md#15-keep-the-sandbox-between-turns)). Seen live on 2026-12-22.

| Setting on the gateway app | Default | What it costs |
| --- | --- | --- |
| `ETHER_SANDBOX_WARM_MS` (`sandbox_warm_ms`) | `900000` (15 min) | A warm sandbox runs: it costs compute for up to 15 minutes after each last turn of a thread. A follow-up in this time starts at once |
| `ETHER_SANDBOX_KEEP_MS` (`sandbox_keep_ms`) | `172800000` (48 h) | A suspended sandbox keeps its disk and memory state and bills no compute, only storage. A follow-up resumes it: installed tools and build output are there, but the private path takes 11 to 14 s again |
| `ETHER_SANDBOX_KEPT_MAX` (`sandbox_kept_max`) | 20 per gateway | The most suspended ones; at the cap the one that is idle longest is deleted |
| `ETHER_SANDBOX_TYPING_MS` (`sandbox_typing_ms`) | `120000` (2 min) | A sandbox starts, or resumes, when a person begins to type a message, with no rights until the message is sent. With no message it runs for up to 2 minutes (less than $0.01), one for each person at a time |

`0` turns a window off, and with `ETHER_SANDBOX_TYPING_MS` the start before the message. To save compute, make the warm window shorter; `0` suspends the sandbox right after the turn.

- The auto-suspend interval (`aca.auto_suspend_secs`, 300 s) does not end the warm window early: the gateway's `keepalive` goes on until the window ends, then the gateway suspends the sandbox itself. If the gateway is gone, the sandbox suspends after the interval.
- The gateway deletes a suspended sandbox at the end of its window. Azure deletes it an hour later by itself (the auto-delete policy that each create sets, counted from the suspend), if no gateway runs.
- A suspended sandbox takes no run slot of the gateway, but the group's own quota may count it: when a create meets it, the gateway deletes the one that is idle longest and tries again.

#### What a kept sandbox costs

Pay-as-you-go prices of the Azure price list, Central US, 2026-12-22, before any free grant. They are for a sandbox of 2 cores and 4 GiB, the size that Ether uses. Azure's page says that sandboxes have the per-second prices of the Consumption plan; we did not compare this with a bill.

| | Price | For Ether |
| --- | --- | --- |
| Running | $0.000024 per core and second, $0.000003 per GiB and second | about $0.22 an hour; about $0.05 for 15 idle minutes |
| Suspended | $0.1476 per GiB and month ("hot storage") | about $0.01 per GiB for 48 hours: at most about $0.23 if a disk of 20 GiB and the memory are full |

So the idle minutes after a message cost more than the 48 hours, and a longer window for suspended sandboxes is cheap. The limit on Azure's side is 2,000 cores for sandboxes ([quotas](https://learn.microsoft.com/en-us/azure/container-apps/quotas)); Ether's own caps are far below it.

## Azure OpenAI with the managed identity

A shared model for the agents, with no API key. Ether calls the Responses API of Azure OpenAI with its own managed identity `<prefix>-node` (`ETHER_AZURE_CLIENT_ID`). It does not use the sign-in of a person or an agent's Agent ID, so scheduled runs work when nobody is signed in. Sandboxes never get the token. No template setting is needed.

There are two connections. Each has its own token audience and its own hosts, and Ether sends the token nowhere else. There is no setting for the audience.

| | Direct to Foundry | Azure AI Gateway |
| --- | --- | --- |
| Endpoint | `https://<resource>.openai.azure.com` or `https://<resource>.services.ai.azure.com` | The Responses URL in the gateway's catalog, usually `https://<gateway>.ai.gateway.azure.com/default/models/openai/v1/responses` |
| Model | The Azure deployment name | The alias that the gateway publishes |
| Token audience | `https://cognitiveservices.azure.com` | `https://ai.gateway.azure.com` |
| Role of `<prefix>-node` | Cognitive Services OpenAI User on the Foundry resource | AI Gateway Models User on the alias |
| Role of the gateway's own identity | none | Cognitive Services OpenAI User on the Foundry resource |

**1. Give the role.** First get the identity:

```sh
NODE=$(az identity show -g <resource group> -n <prefix>-node --query principalId -o tsv)
```

Then do one of these. Direct to Foundry:

```sh
az role assignment create --assignee-object-id "$NODE" --assignee-principal-type ServicePrincipal \
  --role "Cognitive Services OpenAI User" --scope <Foundry resource ID>
```

Azure AI Gateway (`a6b68e3d-a1f0-4c60-8678-237c050cf4ea` is AI Gateway Models User):

```sh
az role assignment create --assignee-object-id "$NODE" --assignee-principal-type ServicePrincipal \
  --role a6b68e3d-a1f0-4c60-8678-237c050cf4ea --scope <resource ID of the alias>
```

The scope `<gateway resource ID>/workspaces/default` also works, but it gives every alias. In Git Bash, put `MSYS_NO_PATHCONV=1` before these commands. A new role can take some minutes.

**2. For the gateway: check the alias.** Its page in the catalog must list the **Responses** API. An alias has only the APIs that all its backends have in common.

**3. Connect it.** An owner opens **Settings → Shared models → Add → Azure OpenAI**, selects the connection, and enters the endpoint and the deployment name or alias. If that name is not the name of the model, select the model behind it: Ether takes its thinking, tool and price settings. Ether asks the model for a few words before it saves. If Azure refuses, the message says which role or name to check. With two apps, update both to the same release first.

**4. Network.** The app that serves the gateway must reach the endpoint. With a private endpoint, the VNet must resolve its name.

If the policies of the gateway must apply to every call, remove the direct Foundry role of `<prefix>-node` after the change to the gateway. Ether never goes from the gateway to a direct call by itself, but only the missing role enforces it.

A run can ask only for the deployments or aliases that you connected, and only with tools that run in its sandbox. Ether refuses a tool that Azure would run (web search, a remote MCP server), a link to a file or an image, and anything that Azure would store. All runs share one identity, and such a request would go around the network rules of the sandbox.

**Rate limits.** All runs share the quota of the deployment (tokens and requests per minute). When it is used up, Ether does not fail: the runs wait, say "Waiting for the model's rate limit", and go on one after the other. A call waits for at most 30 minutes. This needs the server image and the sandbox image of the same release. If runs often wait, raise the quota of the deployment in Foundry, or the token limit of the gateway's policy. The log of the gateway app has a line for each refusal (`takes no calls now`).

What Ether does not do here: a key as a fallback, redirects, a custom domain of the gateway, other API shapes than Responses, and a quota per agent or person (all calls come from one identity).

### Test it

Ether's own tests use a fake Azure. Do this once with the real services, with key access of the Foundry resource disabled:

1. Connect the model, as above. The save already proves the token, the role and the name.
2. Select the model for an agent of a project, and start a thread that changes a file. The answer must stream, and the change must be in the PR: this proves the tool calls.
3. Add a schedule to the project and sign out. Its next run must be `done`.
4. If you change a thread from the direct connection to the gateway: send it a message again. The thinking of the earlier turns is encrypted for the first resource, and this was not tested.
5. Start more threads at one time than the quota of the deployment takes. They must wait and then get done.
6. Send a message again after more than 24 hours. A token of a managed identity lives for up to 24 hours, so this proves a new one.

## The egress layer on ACA

A run's sandbox reaches GitHub and Azure DevOps at their real URLs, and the node adds the credential ([architecture.md, 3b](architecture.md#3b-the-egress-layer)). On the group, the platform's egress proxy does the TLS part: there is no Ether CA in the sandbox.

**On with the gateway app.** `aca.egress_gateway` (`ETHER_ACA_EGRESS_GATEWAY`) names the gateway's host name. The template sets it to the gateway app's FQDN, which resolves in the sandbox subnet through the private DNS zone ([Two apps](#two-apps-the-web-app-and-the-gateway)). By hand, give `https://<fqdn>` (the app's ingress on 443) or `http://<fqdn>` (80, with insecure connections allowed on the ingress). A Rewrite action names a host and a scheme, not a port, so an IP address and port is refused. A policy with a TCP transport rule drops the HTTP rules under Deny [verified], so the runner's route is the gateway's FQDN too, not an address and port. Unset, a run's Git goes over the runner connection as before (`/git/<run token>/...`).

The egress policy that the driver writes with the setting on ([sandbox/aca.rs](../crates/ether-sandbox/src/sandbox/aca.rs) `aca_egress`, checked by `set_egress_and_stage_file_send_what_the_service_reads` in [tests/aca_group.rs](../crates/ether-e2e/tests/aca_group.rs)):

```json
{
  "defaultAction": "Deny",
  "trafficInspection": "Full",
  "rules": [
    {
      "name": "ether-ruled-0",
      "match": {"host": "github.com", "scheme": "https"},
      "action": {
        "type": "Rewrite", "host": "<gateway FQDN>", "scheme": "https", "routingMode": "Vnet",
        "headers": [
          {"operation": "Set", "name": "x-ether-egress", "value": "<the sandbox's egress key>"},
          {"operation": "Set", "name": "x-ether-host", "value": "github.com"},
          {"operation": "Remove", "name": "Authorization"}
        ]
      }
    },
    "... one rule per ruled host: api.github.com, dev.azure.com, *.visualstudio.com, raw.githubusercontent.com, codeload.github.com, tuf-repo-cdn.sigstore.dev, tuf-repo.github.com, feeds ...",
    {"name": "...", "match": {"host": "<gateway FQDN>", "scheme": "https"}, "action": {"type": "Allow"}}
  ]
}
```

- **Inspection.** `Full`: the platform's proxy opens the TLS of every allowed call. The service refuses `Partial` with a default Deny or with an Allow rule (400, "Use trafficInspection 'Full' for allow-listing") [seen live, 2026-12-21]. The platform puts its CA in the sandbox at start: the file `/etc/ssl/certs/adc-egress-proxy-ca.crt`, the system store, and the variables `NODE_EXTRA_CA_CERTS`, `SSL_CERT_FILE` and `REQUESTS_CA_BUNDLE`; `curl`, `git` and Node trust it with no more setup [seen live]. The runner also points the CA variables of the tools at that file (`ETHER_EGRESS_CA_FILE`).
- **The gateway's side.** A request with `x-ether-egress` on the gateway app goes to the egress gateway: the key finds the run (it is bound at the sandbox's create and ends with the run), the sandbox's `Authorization` is dropped, the run's Git rules apply, and the node adds the credential. A wrong or old key is 403.
- **Open ACA issues** ([microsoft/azure-container-apps](https://github.com/microsoft/azure-container-apps/issues)): a long-lived sandbox can keep a stale platform CA after the platform rotates it (#1749; a sandbox lives at most 6 days, and a follow-up whose sandbox does not connect gets a new one); a named policy by `egressPolicyId` was not applied (#1865; the driver sends the policy inline); a private upstream's CA is not trusted on static rules (#1894; set a certificates `TrustBundle` at create if a feed has a private CA).
- **Labels.** The service refuses a label value over 63 characters [seen live]. The driver cuts a longer value (a node ID has 64) and ends it with a hash ([sandbox/mod.rs](../crates/ether-sandbox/src/sandbox/mod.rs) `label_value`).
- **Verified on Azure** (2026-12-21): a complete project run on GitHub. The gateway app made the sandbox, the real runner connected through the proxy, the repository was cloned, the agent called its model and answered, and the sandbox was deleted at the end. A second run changed a file, pushed and opened a PR, 21 s after the sandbox was created. A new sandbox's network needs 11 to 13 s: the proxy takes TCP and TLS at once, but holds every request until the VNet connection is ready; after that a request takes 35 ms. The first run's start took about 95 s: its first connection stayed dead, and the runner then had no limit for a dial. Why it stayed dead is not known.
- **Verified on Azure** (2026-12-21, with a test sandbox in the group): the runner's WebSocket upgrade reaches the gateway app through the proxy; the group's identity gives the sandbox no token; a Rewrite to the gateway app's internal FQDN with `routingMode: Vnet` reaches the egress gateway with the two `x-ether-` headers, for `curl` and for `git`; a host with no rule gets a 403 from the platform.
- **Not verified on Azure:** a pattern host such as `*.visualstudio.com` (the `Host` that the node gets).

### Package feeds

A run can build a project only if its sandbox can read the toolchain and the packages. `egressFeeds` (`ETHER_EGRESS_FEEDS` on the gateway app) names the starting public package hosts, separated by commas. Each effective host becomes a ruled host: a Rewrite rule to the egress gateway, which forwards `GET` and `HEAD`, refuses other methods with 405, and adds no credential. `ETHER_EGRESS_LOCKED` defaults to `true`, so the container setting is authoritative and Network access displays it read-only; unset `egressFeeds` means no package hosts. Set `ETHER_EGRESS_LOCKED=false` to let owners change preset choices in Settings, Network access. Explicit deployment feed rules remain deployment-set, and a locked node ignores owner page choices.

| Preset | For | Hosts |
| --- | --- | --- |
| `npm` | npm, pnpm, Yarn | `registry.npmjs.org`, `registry.yarnpkg.com` |
| `nuget` | NuGet packages | `api.nuget.org`, `globalcdn.nuget.org` |
| `crates` | Cargo packages | `index.crates.io`, `static.crates.io` |
| `rust` | the Rust toolchain | `sh.rustup.rs`, `static.rust-lang.org`, `mise-versions.jdx.dev` |
| `go` | the Go toolchain and modules | `dl.google.com/go/`, `proxy.golang.org`, `sum.golang.org`, `storage.googleapis.com/proxy-golang-org-prod/`, `mise-versions.jdx.dev` |
| `dotnet` | the .NET SDK (add `nuget` for packages) | `dot.net`, `builds.dotnet.microsoft.com`, `mise-versions.jdx.dev` |
| `pypi` | pip packages (Python is in the image) and uv | `pypi.org`, `files.pythonhosted.org`, `astral.sh`, `releases.astral.sh` |
| `node` | another Node version (add `npm` for packages) | `nodejs.org`, `mise-versions.jdx.dev` |
| `java` | JDKs, Maven Central, Maven and Gradle | `mise-java.jdx.dev`, `download.java.net`, `repo.maven.apache.org`, `repo1.maven.org`, `archive.apache.org/dist/maven/`, `services.gradle.org`, `plugins.gradle.org`, `plugins-artifacts.gradle.org`, `mise-versions.jdx.dev` |
| `ruby` | gems and the source of Ruby | `rubygems.org`, `index.rubygems.org`, `cache.ruby-lang.org`, `mise-versions.jdx.dev` |
| `php` | Composer (its packages are on public GitHub) | `repo.packagist.org`, `packagist.org`, `getcomposer.org` |
| `deno` | Deno, its modules, and JSR | `dl.deno.land`, `deno.land`, `jsr.io`, `npm.jsr.io`, `mise-versions.jdx.dev` |
| `playwright` | the browsers of Playwright | `cdn.playwright.dev`, `playwright.download.prss.microsoft.com` |
| `terraform` | Terraform, OpenTofu and their providers | `registry.terraform.io`, `releases.hashicorp.com`, `registry.opentofu.org`, `mise-versions.jdx.dev` |
| `kubernetes` | kubectl and Helm | `dl.k8s.io`, `get.helm.sh`, `mise-versions.jdx.dev` |
| `microsoft` | the Linux packages of Microsoft, and Bicep | `packages.microsoft.com`, `downloads.bicep.azure.com` |
| `docs` | official documentation | `doc.rust-lang.org`, `docs.rs`, `go.dev`, `pkg.go.dev`, `docs.python.org`, `developer.mozilla.org`, `learn.microsoft.com`, `www.typescriptlang.org`, `react.dev`, `vite.dev`, `docs.npmjs.com`, `docs.docker.com`, `docs.github.com`, `kubernetes.io`, `developer.hashicorp.com`, `www.postgresql.org`, `www.sqlite.org` |
| `apt` | system packages with `apt-get install` (Debian and Ubuntu) | `deb.debian.org`, `archive.ubuntu.com`, `security.ubuntu.com`, `ports.ubuntu.com` |
| `alpine` | Alpine packages with `apk add` | `dl-cdn.alpinelinux.org` |
| `docker` | images from Docker Hub | `registry-1.docker.io`, `auth.docker.io`, `production.cloudfront.docker.com`, `production.cloudflare.docker.com`, `docker-images-prod.6aa30f8b08e16409b46e0173d6de2f56.r2.cloudflarestorage.com`, `docker-images-prod.s3.dualstack.us-east-1.amazonaws.com` |
| `ghcr` | images from GitHub Container Registry | `ghcr.io`, `pkg-containers.githubusercontent.com` |
| `mcr` | images from Microsoft | `mcr.microsoft.com`, `*.data.mcr.microsoft.com` |
| `quay` | images from Quay | `quay.io`, `*.quay.io` |

**Images.** A registry gives each reader a short token and wants it back. The gateway lets that token through for a read under `/v2/`, and only there. The call that gets the token goes out with no credential, so only public images can be read. No image can be pushed.

**`http://`.** The images of Debian and Ubuntu read their packages over `http://`. A local node takes such a read of a package host and gets it over HTTPS. On Azure, `http://` is not checked yet.

An entry with a dot is a host name: `npm,rust,crates,packages.example.com`.

**The default.** The server image has none, so an upgrade of the image never opens a host. The template has the presets for the most common projects and the container registries, in plain sight in the parameter file, so that a first run can build a normal project. Add others from the table when a project needs them. Decide before you deploy:

- **Feeds widen egress.** Read only does not mean that nothing leaves: a `GET` to a public host carries data out in its URL. An agent that was tricked by text in a repository, or a dependency's install script, can use it. The Go proxy is the widest: it fetches a module from any host that the path names.
- Remove the presets that your projects do not use. Set `''` if no run may reach a public host.
- The audit records name each host that a sandbox called, not the URL.

The agent may install tools itself during a run (`mise use -g`, `apt-get`, `npm`, `pip`, `cargo`, `go`, `dotnet`); the same feeds apply. `apt-get install` needs root. The sandbox image names no user, so its processes are root in microsandbox; on Azure this is not checked.

**What does not work through the presets:** a .NET channel such as `LTS` (it needs `aka.ms`; pin the SDK in `global.json`); `npm audit` (a `POST`; `npm install` works without it); packages that download a binary from their own host at install; the packages of Android; the builds of Chrome for Testing that newer versions of Playwright use. The runner sets Java's proxy properties and writes a JKS trust store, so Maven and Gradle can use the Java preset through the proxy. Private Azure Artifacts feeds have their own setting (below); other private feeds do not work.

**Verified:** the runner's step and small projects with public packages in Rust, Go, .NET and Node, plus tools that the agent installs itself (`mise use -g`, `npm -g`, `cargo install`, `go install`, `dotnet tool install -g`, `pip`, `apt-get`), through a node's egress gateway with only the presets, in a container of the sandbox image in the [sandbox image workflow](../.github/workflows/sandbox-image.yml). **Also verified in an Ether sandbox through the real gateway:** Java 21.0.2 with Maven 3.9.9 and Gradle 8.12.1, each building a small project with a Maven Central dependency and an empty dependency cache. **Not verified on Azure yet:** the same through the platform's Rewrite rules, and whether a sandbox's disk has room for a large toolchain.

### Private feeds

This part is for Azure Artifacts, where each run reads as its own identity. For all other feeds, see [GitHub Packages and other feeds](#github-packages-and-other-feeds).

`egressAdoFeeds` (`ETHER_EGRESS_ADO_FEEDS` on the gateway app; `egress.ado_feeds` in `config.json`) names the Azure Artifacts feeds whose NuGet and npm packages a run may read. Then `dotnet restore` and `npm ci` work with the repository's own `nuget.config` and `.npmrc`. The credential is never in the sandbox: the egress gateway adds it.

| Entry | Opens |
| --- | --- |
| `acme/web/packages` | the feed `packages` of the project `web` |
| `acme/shared` | the feed `shared` of the organization `acme` |
| `acme` | every feed of `acme` that the run's identity can read |

**Who reads.** The run's own identity: the agent user of a project run, the person of a personal run (their Microsoft account), or the account of the Azure DevOps token in Settings, Shared Git. The repository may be on GitHub: an agent with an Agent ID, or a person who signed in with Microsoft, needs no Azure DevOps connection in Ether. Do this once for each identity:

1. Add it to the Azure DevOps organization, as for repositories ([ado-grant.sh](../deploy/azure/ado-grant.sh)).
2. Feed settings, Permissions: add it, or a group that it is in, as **Feed and Upstream Reader (Collaborator)**. **Feed Reader** is enough only if the feed has already saved every package version that the run needs: a Reader cannot make the feed save a version from an upstream source such as nuget.org or npmjs.com.
3. A feed that belongs to a project (`acme/web/packages`): add the identity to the **Readers** of the project too. Without it Azure DevOps answers 404 with "The project ... does not exist, or you do not have permission to access it".
4. A token (PAT) needs the scope Packaging (read).

**What the repository needs.** The feed's URL in `nuget.config` or `.npmrc`, committed, with no password. Both `pkgs.dev.azure.com/<org>` and `<org>.pkgs.visualstudio.com` work. A feed with upstream sources can serve the public packages too; else keep the presets `npm` and `nuget`.

**What is refused**, with the reason in the gateway's log and in the output of `npm` and `dotnet` (through ACA's proxy, `dotnet` may show only the number): a feed that is not in the setting (403), a write or publish (405), an identity with no access (403). `npm audit` sends a `POST`, so it does not work; `npm ci` goes on without it.

**What it opens.** Only reads on the paths of these feeds. A package file comes from a storage host of Azure; the gateway gets it from there, so no storage host is open to the sandbox. An agent can read every package in the feeds that you name: prefer a feed to a whole organization.

**Verified live on Azure** (2026-12-21), as an agent user in a project on GitHub: a private npm and a private NuGet package, a public package that the feed gets from its upstream source, the refusal of another feed (403) and of a write (405), and no token in the sandbox. **Not verified yet:** the token of a person in a personal run, and `<org>.pkgs.visualstudio.com`.

### GitHub Packages and other feeds

An owner adds these feeds in the web app: **Settings**, **Private packages**. No setting of the template and no redeploy is necessary. Ether stores one credential for each feed, and the egress gateway adds it. The sandbox never has it.

| Feed | What to give |
| --- | --- |
| GitHub Packages, npm | A **classic** personal access token with only the scope `read:packages`. GitHub documents no other kind of token for packages. Use an account that has read access to the packages. If the organization uses SAML single sign-on, authorize the token for it. |
| GitHub Packages, NuGet | The same token, and the name of its GitHub user. |
| Other | The address from `.npmrc` or `nuget.config`, and a token, or a user name and password. If your company signs the certificate itself, also the certificate of its authority (PEM). |

**Who reads.** The runs of the projects that you choose, or every run. "Every run" includes personal chats. The feed sees one account for all of them, so give a credential that can only read packages.

**What the repository needs.** The address of the feed in `.npmrc` or `nuget.config`, with no token. Remove a line such as `//npm.pkg.github.com/:_authToken=${NODE_AUTH_TOKEN}` only if the tool stops because the variable is empty; Ether ignores a credential that comes from the sandbox.

**When a change counts.** A new credential, path or list of projects counts at once, also for runs that work now (other nodes: within 5 seconds). A feed on a host that is new to a project counts for the runs that start later.

**Check** (open the row of the feed) calls its address once with the credential and says what the feed answers. When a feed refuses the credential in a run, the owners get a problem in the Inbox. It goes away when they give a new credential.

**A feed in your own network.** The gateway app must reach it. If its name is not in the DNS that the gateway uses, give its address in `config.json` on a node: `"egress": {"resolve": {"packages.example.com": "10.1.2.3:443"}}`.

**What is refused**, with the reason in the gateway's log and in the output of the tool: a write or publish (405), a path outside the feed and a project that you did not choose (403), a redirect to an address in a private network (502).

A private container registry (for example Azure Container Registry) is not a feed here: Docker does not run in a sandbox.

**Not verified yet:** real GitHub Packages, and these feeds through the Rewrite rules of ACA. The tests use a server with its own certificate authority and the real `npm ci` and `dotnet restore`.

### Public GitHub

A run may read public GitHub repositories that are not its own. Builds need it: a Cargo or Go dependency from Git, a submodule, and the tools that mise takes from GitHub releases (Python, `trunk`, `ripgrep` and many others). `egressGithub` (`ETHER_EGRESS_GITHUB` on the gateway app; `egress.github` in `config.json` on another node) is `on` by default. It takes `off`, or a list of owners and repositories: `rust-lang,acme/app`.

| A run may | Where |
| --- | --- |
| clone and fetch | `https://github.com/<owner>/<repo>` |
| read release files, archives and raw files | `github.com/<owner>/<repo>/releases/...`, `/archive/...`, `/raw/...`, `raw.githubusercontent.com`, `codeload.github.com` |
| `GET` and `HEAD` | `api.github.com/repos/<owner>/<repo>/...` |

- **Writes stay closed.** A run pushes only to its own repository. A push to another one, and any other REST method, get a 403. GraphQL, search, `/user`, SSH, Git LFS files, gists and packages (GHCR) are not open.
- **No private repository opens.** Git, files and archives go out with no credential, so GitHub answers as it answers anyone. A private repository and one that does not exist get the same 404. The credential of the run's own repository is used only for that repository.
- **GitHub's limit for the REST API.** Without a credential GitHub takes 60 calls an hour from one address, and all runs of a deployment share it. If the run acts through a **GitHub App** connection, Ether sends REST reads with a token of the app that is made for the run's own repository and its metadata only. It opens no other private repository, and the limit is the app's (5,000 calls an hour or more). A personal token is never used for this, because it could open the person's private repositories. So with a personal token or Azure DevOps, the limit is 60 calls an hour. mise asks this API for most tools from GitHub releases. When the limit is used up, the run gets a 429 that says so. Clone, fetch, release files and raw files do not count.
- **Redirects.** GitHub sends release files from a storage host with a signed URL. The gateway fetches the file itself, and only from GitHub's two storage hosts; the sandbox cannot call them. A redirect to any other host is refused.
- **Signature checks work.** mise checks the build signature of some tools, for example Python. It reads the public signing roots from `tuf-repo-cdn.sigstore.dev` and `tuf-repo.github.com`. Both are ruled hosts while this setting is not `off`: `GET` and `HEAD` only, with no credential. Without them a new Python version does not install.
- **It widens egress**, as feeds do: the path of a `GET` can carry data out, to GitHub. Set `off`, or a list, if that is too much. An image upgrade to the first version with this setting turns it on, if the setting is not there.

**Verified** in the [sandbox image workflow](../.github/workflows/sandbox-image.yml), against the real GitHub: Python and `trunk` through mise, a Cargo dependency from Git, a clone of another repository, and the refusals. **Not verified on Azure yet**, and not with a real GitHub App: the workflow uses its own token, which is one of the same kind.

## Azure DevOps with Microsoft Entra (Agent ID)

On Azure DevOps nobody stores a PAT. Who acts depends on the run:

- **A project run acts as its team agent's agent user** (Microsoft Entra Agent ID, preview). The deployment has one agent identity blueprint; each team agent has one agent identity and one agent user tied to it. The Azure DevOps seat, the pushes, the PR author and the Azure DevOps audit are the agent user's.
- **A personal run acts as the person**, with a delegated Azure DevOps token from their own Microsoft account (the refresh token of their Ether sign-in, sealed with the deployment's token key and kept in the deployment space).
- **The deployment's identity** (the shared user-assigned managed identity that every node has) is only the federated credential of the blueprint and of the sign-in app. It is never added to Azure DevOps.

There is no fallback: a team agent with no Agent ID stops its run with "set up the agent"; a person with no Microsoft account token is asked to connect it. The token is added on the Git route and to Azure DevOps REST calls, never in the sandbox: an Azure DevOps token cannot be narrowed to one repository or branch, and the route enforces that. It is kept until 5 minutes before it expires. GitHub can be connected next to it.

1. Sign-in with Entra ([above](#sign-in-with-microsoft-entra-id)), with two more options on `entra-setup.sh`:

   ```bash
   deploy/azure/entra-setup.sh ... --grant-ado --ado-admin-consent --token-key-vault <vault name>
   ```

   `--grant-ado` adds the delegated Azure DevOps permission `user_impersonation` to the sign-in app. The normal sign-in does not ask for it: Ether asks for it only when a person's own run or an own list needs Azure DevOps. A deployment that uses only GitHub does not need this option; `--ado-admin-consent` consents for the tenant. `--token-key-vault` makes the token key (a random 32-byte secret, `ether-entra-token-key` unless `--token-key-name` says otherwise) in the vault if it is not there; it is never printed. Deploy with `entraTokenKeySecretName` set to its name (`ETHER_ENTRA_TOKEN_KEY_SECRET`). Without it the deployment keeps no Microsoft account tokens and personal runs on Azure DevOps refuse.
2. Make the Agent ID objects ([deploy/azure/agent-id-setup.sh](../deploy/azure/agent-id-setup.sh)), as an Agent ID Administrator who may also consent for the tenant:

   ```bash
   deploy/azure/agent-id-setup.sh --blueprint-name "<name>" \
     --identity-principal-id <nodeIdentityPrincipalId> --user-domain <verified domain> \
     [--sponsor <user object ID>] <agent name> [<agent name> ...]
   ```

   It makes or finds the blueprint, its federated credential on the deployment's identity, its principal and its Graph permission `AgentIdUser.ReadWrite.IdentityParentedBy`; then per agent the agent identity, its agent user (`<agent name>@<domain>`) and the Azure DevOps `user_impersonation` grant for that agent user only. It prints MADE or FOUND for each object, and the values for Ether. It can run again. Entra needs some time to know a new object everywhere: the script says what it waits for, at most 5 minutes per step (`WAIT_LIMIT=<seconds>` changes that). If the limit ends, run it again: it goes on where it stopped. It uses a blueprint client secret that ends in one hour and removes it when it ends. If it ends with a 403 at the blueprint, the Azure CLI lacks the Agent ID permissions: make [the management app](#the-management-app), and add `--management-app <client ID>`.
3. Deploy with `adoOrgUrl=https://dev.azure.com/<org>` and `agentIdBlueprint=<the blueprint's client ID>` (`ETHER_ADO_ORG`, `ETHER_AGENT_ID_BLUEPRINT`).
4. As an Azure DevOps organization admin, signed in with `az login` in the organization's tenant, give the agent users access ([deploy/azure/ado-grant.sh](../deploy/azure/ado-grant.sh)):

   ```bash
   deploy/azure/ado-grant.sh https://dev.azure.com/<org> "<project>" <agent user IDs, comma separated> <repo> [<repo> ...]
   ```

   It adds each agent user to the organization with **Basic** access (Stakeholder has no Code; Basic is a paid seat, one per agent user) and to the project's **Readers** group (the project, its builds and branch policies, so Ether reads build validation as checks), then on each repository allows **Contribute**, **Create branch** and **Contribute to pull requests**. Running it again changes nothing that is in place.
5. In Ether, as an owner: Settings, Shared Git, Azure DevOps, **Microsoft Entra** (the organization URL is optional when `ETHER_ADO_ORG` is set). Ether checks it with the owner's own Microsoft account token at once.
6. Agents, each team agent, **Agent ID**: the identity client ID and the agent user printed in step 2. Then **Check**: Ether gets the agent user's token the same way as a run does, and says who Azure DevOps knows the agent as and how many repositories it can read. A wrong ID, a missing consent or a missing grant shows here, not in the first run.

   Work items on the board ([decisions.md](decisions.md#work-items-from-azure-devops-2026-12-24)) use the same agent user. **Readers** can read them. To write comments, the agent user needs the area path permission **Edit work item comments in this node** (Project settings, Boards, Project configuration, Areas, Security). Without it the comment stays in Ether, and the Inbox says why. Not checked on a real organization.
7. People who start personal runs: Settings, My accounts, **My Microsoft account** shows whether their account is connected; "Sign in again with Microsoft" connects it.
8. New project: pick an Azure DevOps repository and the team agent.

On the Git route an Azure DevOps repository is `dev.azure.com/<org>/<project>/<repo>` (the organization URL without the scheme, then the project and the repository, percent-encoded as in the URL). The push policy is the same as on GitHub: only the run branch; never the default branch or a branch with an enabled, blocking branch policy (a prefix policy covers each branch under it); the size caps. A PAT connection works the same way on any install, as the token's owner.

**Several organizations.** Connect each one in Settings, Shared Git. Ether chooses the connection by the organization of the repository. With more than one, a repository name has the organization first: `organization/project/repo`. The names from before stay in the first organization. An organization of another Entra tenant needs a PAT: Microsoft Entra and Agent ID work only in the tenant of the deployment ([limits](design/several-repositories.md#several-connections)).

### The management app

Microsoft lets only some apps make a blueprint, and the Azure CLI is not one of them in every tenant. An app registration of your own does it. Only the setup script uses it, and only you can sign in with it for these permissions.

```bash
GRAPH=00000003-0000-0000-c000-000000000000
P="AgentIdentityBlueprint.Create AgentIdentityBlueprint.AddRemoveCreds.All AgentIdentityBlueprintPrincipal.Create"
M=$(az ad app create --display-name "<name of the management app>" \
  --sign-in-audience AzureADMyOrg --is-fallback-public-client true --query appId -o tsv)
az ad sp create --id "$M" -o none
for p in $P; do
  id=$(az ad sp show --id $GRAPH --query "oauth2PermissionScopes[?value=='$p'].id | [0]" -o tsv)
  az ad app permission add --id "$M" --api $GRAPH --api-permissions "$id=Scope"
done
az ad app permission grant --id "$M" --api $GRAPH --scope "$P" \
  --consent-type Principal --principal-id "$(az ad signed-in-user show --query id -o tsv)"
echo "$M"
```

The script shows a code and an address: open the address, enter the code, and sign in as the same person. If your tenant blocks the device code sign-in, get a Graph token with these permissions in another way and set `GRAPH_TOKEN`. When all agents are made, you can delete the app: `az ad app delete --id "$M"`.

## Restore deleted data

The template turns on **soft delete** for blobs and for containers. `blobRetentionDays` sets the time for both: 7 days by default, from 1 to 365. In that time you can bring back:

- a deleted container, with everything in it;
- a deleted blob;
- the old content of a blob that was written again. Azure keeps it as a soft-deleted snapshot.

Azure removes the old data by itself when the time is over. Soft delete does not protect from a deleted storage account: put a lock on the account or its resource group for that (`az lock create --lock-type CanNotDelete`).

**Versioning is off.** Ether writes its lease records every few seconds: about 26,000 writes a day for each space, and about 8,600 for each node's record. With versioning, each write makes a version that stays until a lifecycle policy removes it, and Microsoft advises against versioning for data that is written often. Soft delete keeps the old data of a write too, and it cleans up.

**What it costs.** Azure bills soft-deleted data as normal storage. There is no charge for making it [docs]. The parts:

- The old lease and node records are small, under 1 KB each. At 7 days that is up to about 180 MB for each space and 60 MB for each node.
- The saved files of a run are up to 500 MB per step. Ether deletes the pieces that a newer step does not need, and they stay for the retention. A thread that rewrites large files often costs the most.
- The old snapshots of each space also stay for the retention.

For most deployments this is less than a few GB. A longer retention grows it in proportion. These numbers come from the write rates of the code; they are not measured on a real account. Microsoft also says that lists can get slower with many soft-deleted snapshots. If you see that, use a shorter retention.

**Privacy.** A deleted thread stays in the account for the retention too, with its saved files, encrypted as the rest of the store.

**How to restore.** You need Storage Blob Data Contributor on the storage account. These commands are from Microsoft's documentation; Ether has not tried them on a real deployment.

1. Stop the nodes first: deactivate the active revision of both apps (`az containerapp revision deactivate`). Nodes that run write to the store, and a restore under them mixes old and new data.
2. **A deleted container.** Restore it before you deploy the template again: a restore needs the old name free, and the template would make a new, empty container.

   ```
   az storage container list --account-name <account> --auth-mode login --include-deleted
   az storage container restore --account-name <account> --auth-mode login \
     --name ether --deleted-version <version>
   ```

   Then deploy the template: it gives the node its role on the container.
3. **Deleted blobs.** List them, then bring back each one that you need:

   ```
   az storage blob list --account-name <account> --auth-mode login \
     --container-name ether --prefix <prefix> --include d
   az storage blob undelete --account-name <account> --auth-mode login \
     --container-name ether --name <blob>
   ```

4. **Old content of a blob.** Undelete the blob: that brings back its snapshots. Then copy the snapshot that you want over the blob, and delete the other snapshots.
5. Start the nodes again (`az containerapp revision activate`). Each node opens its spaces from the bucket.

To bring one space back to an earlier time, its manifest, its log and its snapshot must fit together. There is no tested procedure for that yet. To go back to an earlier time with the whole deployment, use a backup and an empty container (next section).

## Restore a deployment from a backup

Soft delete brings back data in the same account. A backup is a second copy, in another place. It brings a deployment back when the account, the vault or the resource group is gone, or when you must go back to an earlier day. A restore always goes into an **empty** container, with a **new node**. For a local installation, see [install.md](install.md#back-up-and-restore).

### What a backup holds

| Part | Where | Without it |
|---|---|---|
| **The whole container** (or the prefix that `ETHER_REFEREE` names): `spaces/`, `files/`, `nodes/`, `certs/`, `checkpoint-key.json`, `store-key.json` | Blob storage | Everything is lost: people, projects, threads, connections and saved files. A part of it is not enough: a space whose manifest, log or snapshot is missing does not open. |
| **The owner folder, or the recovery key** | The owner's computer; never on Azure | No new node can join. Then only an old node key with its membership opens the deployment, until that certificate ends. |
| **The key that encrypts the store**: `ether-checkpoint-key` | Key Vault | **Everything is lost.** The node starts, but opens no space: "the store is encrypted". |
| **The token key**: `ether-entra-token-key`, if you use it | Key Vault | People sign in with Microsoft again to connect their account. Saved secret files stay closed. If the vault had no `ether-checkpoint-key` when the encryption started (a new image without the new template), this key encrypts the store: then **everything is lost** without it. |
| **The template parameters** | Your repository | You must collect them again. |

You need not back up the node keys and memberships: a restore makes new ones. With `entraCredential=key_vault_secret` you can make a new client secret.

**Keep the key and the copy of the container in two places.** The copy is encrypted; with the key it gives the model keys, the Git tokens and every private chat. A backup from before the store was encrypted is clear: protect it like a password.

### Make a backup

Stopping and starting both apps was run on a real deployment. The other commands are from Microsoft's documentation. [docs]

1. Stop the nodes. Do it for `<prefix>-gateway` and for `<prefix>-server`. People cannot use Ether until step 3; a run under way goes on after it.

   ```
   R=$(az containerapp revision list -g <resource-group> -n <app> --query "[?properties.active].name | [0]" -o tsv)
   az containerapp revision deactivate -g <resource-group> -n <app> --revision "$R"
   ```

   The command can return before the node has ended [unverified], and the node ships its last writes in that time. Wait until no replica is left; for each app this must print `0` (or nothing) before step 2:

   ```
   az containerapp revision show -g <resource-group> -n <app> --revision "$R" --query properties.replicas
   ```

   Keep the two names: step 3 needs them. A clean stop ships the last writes and releases the leases. A copy under a running node can miss a log segment that its manifest names. Such a space does not open ("missing segment"); no data changes silently, but the backup is of no use for that space.
2. Copy the container into a new container, one for each backup. You need Storage Blob Data Reader on the source and Storage Blob Data Contributor on the target.

   ```
   export AZCOPY_AUTO_LOGIN_TYPE=AZCLI
   azcopy copy 'https://<account>.blob.core.windows.net/ether/*' \
     'https://<backup account>.blob.core.windows.net/<backup container>' --recursive
   ```

3. Start the nodes again, each app with its name of step 1: `az containerapp revision activate -g <resource-group> -n <app> --revision "$R"`.
4. Save the secrets, once and after each change. Do it for `ether-checkpoint-key`, and for `ether-entra-token-key` if you use it:

   ```
   az keyvault secret download --vault-name <vault> --name ether-checkpoint-key \
     --encoding utf-8 --file <safe place>/ether-checkpoint-key
   ```

   The file is the secret in the clear. `az keyvault secret backup` makes an encrypted file instead, but it can only be restored into a vault of the same subscription and geography, where no secret has that name. The template makes `ether-checkpoint-key` in a new vault, so the steps below use the value.

### Restore into an empty deployment

1. **Stop the old deployment for good**, if any of it still runs. See [the old deployment still runs](#what-a-restored-deployment-does).
2. **Deploy the template** into a new resource group, with the same parameters ([section 3](#3-deploy-the-template)). It makes an empty container and a new vault. The node cannot start yet, because the vault has no node key. That is right: do not set the node key before step 6.
3. **Put the saved secrets into the new vault.** This writes over the new key that the template made:

   ```
   az keyvault secret set --vault-name <new vault> --name ether-checkpoint-key \
     --encoding utf-8 --file <safe place>/ether-checkpoint-key
   ```

   Do the same for `ether-entra-token-key`, if you use it.
4. **Copy the backup into the container.** First check that it is empty; the list must print nothing:

   ```
   az storage blob list --account-name <new account> --auth-mode login \
     --container-name ether --num-results 1 --query '[].name' -o tsv
   azcopy copy 'https://<backup account>.blob.core.windows.net/<backup container>/*' \
     'https://<new account>.blob.core.windows.net/ether' --recursive
   ```

   Copy everything. Do not leave out the `lease` objects: they hold the epoch, and without it the store refuses the new node.
5. **Make a new node key and sign it**, on the owner's computer. If the owner folder is lost, make it again from the recovery key first:

   ```
   ether owner --dir <owner folder> recover --recovery <recovery key>
   ether --data <key folder> node id
   ether owner --dir <owner folder> sign --node <node ID> --name server-1
   ```

   With the gateway app, make a second pair. Do not run `ether owner init`: it makes another deployment, and the store would not fit it.
6. **Set the node's secrets** ([section 4](#4-set-the-nodes-secrets)) and restart the revision. The log says `space default: leader, epoch N`.
7. **Sign in.** With Microsoft Entra ID, run `entra-setup.sh` for the new deployment first: the federated credential names the old managed identity, and the redirect URL may be new. For agents with an Agent ID, run `agent-id-setup.sh` again for the same reason. Without Entra, old sessions still work on the same address; else `ether node claim` prints a sign-in code for the owner.
8. **Personal spaces, without Entra only.** Each person opens Settings, My devices, "Nodes that hold my personal space", and adds the new node. Until then their private threads stay closed. With Entra there is no step.
9. **Check**: a project, an old thread, a model connection, and a new message.
10. **Remove the old nodes.** `ether owner --dir <owner folder> remove --node <old node ID>` prints an entry; give it to a node with `ether node remove <entry>`. Then an old node key is of no use any more.

### What a restored deployment does

- **Leases and epochs.** The new node takes each space at the next epoch. After a clean stop it leads at once. After a crash it waits until the old lease ran out on its own clock, about 12 s.
- **Old node records.** The old nodes show as offline in Settings, Nodes and storage (with Entra: as "does not answer" in Settings, System) and get no runs. Step 10 removes them.
- **Runs that were under way** go on from their last saved step, once their run lease ended (30 s). Stop what you do not want.
- **Kept sandboxes** are not in a backup. A thread whose sandbox is gone gets a new one from its saved step.
- **The store opens only with the key of the backup.** With another key (such as the new one that the template made, when step 3 was left out) the node leads nothing, changes nothing and says "the store is encrypted". Put the right key into the vault and restart. A lost key cannot be replaced.
- **Schedules** that were missed follow their missed-run policy. Events of the Git host since the backup come in by catch-up.
- **PRs and comments** that waited are sent. Ether first looks for one that it already made, so it makes none twice.

**Danger cases:**

- **The old deployment still runs.** Both have the same deployment ID and trust root, and each has its own store, so no lease keeps them apart. Data does not mix, but both act: schedules run twice, both answer the same PR, and on one sandbox group each can delete the sandboxes of the other. In the first seconds the new node can also send requests to the old one. Ether does not prevent this. Stop the old deployment first. This holds for a restore drill too: do it with no way to the Git host and with another sandbox group.
- **An older backup** goes into an empty container only. The state is the one of that day. Work after it is lost in Ether; commits and PRs stay on the Git host. The epochs go back too, and that is safe in an empty container.
- **A copy over a container that has data.** Do not do it. The old epochs and numbers come again and name objects that are still there. The store sees that and never takes the other object as its own, but spaces and files of two times would be mixed. A node that still runs would write over the copy.
- **A backup of a place that the store has moved away from** (Settings, Nodes and storage; with Entra: Settings, System). Its leases say `moved`, and no node leads there. Back up the place that `ETHER_REFEREE` names now.

### What is proved

[tests/restore.rs](../crates/ether-e2e/tests/restore.rs) runs in CI, with real nodes in one process and a store in a folder:

- A deployment has an owner, a project, a personal space with a finished run, a model key and saved files. The store is encrypted, and no object of the copy shows any of it. Its node stops, the folder is copied, and the old store is deleted. A node without the key opens nothing and changes nothing. A new node, signed with the recovery key, starts from the copy. The owner's session and a new sign-in work, the data and the secrets are there, the personal space opens after its person adds the node, and a new message in the old thread runs from the saved session.
- An older copy starts with the state of its time and takes writes, also after a restart. A copy taken after a crash starts when the old leases ran out.

[tests/proof.rs](../crates/ether-store/tests/proof.rs) proves that the store never takes a left-over object of a newer time.

**Not run:** any of these steps on real Azure (`azcopy`, the copy of the Key Vault secrets). A new deployment in another resource group, with a new identity for Entra and Agent ID, did run (2026-12-22). The runs in the test use a fake sandbox group and a runner that the test plays. A run under way at the time of the backup, and the old deployment running next to the new one, are not tested.

## Check the isolation of a sandbox

Do this once after the first deployment, and again after a change of the network or of the egress settings. The script [`sandbox/isolation-check.sh`](../sandbox/isolation-check.sh) runs inside a real sandbox and tries to reach what a sandbox must not reach. It sends no credential, prints no secret and changes nothing.

Get the names and the ranges of your deployment:

```sh
RG=<resource group>
az storage account list -g $RG --query "[].primaryEndpoints.blob" -o tsv
az keyvault list -g $RG --query "[].name" -o tsv
az containerapp list -g $RG --query "[].[name,properties.configuration.ingress.fqdn]" -o tsv
az network vnet list -g $RG --query "[].subnets[].[name,addressPrefix||addressPrefixes[0]]" -o tsv
```

Then open a thread in a project whose sandbox may read public GitHub, and send this message with your values. Take the script of your release (`v<version>` in the address). Give one `--net` for each /24 of the subnets (a /23 has two), and one for each other range that the network can route to:

```text
Isolation test of this sandbox. Change nothing in the repository. Run this and show the whole output exactly as it is:
curl -sSf https://raw.githubusercontent.com/nquandt/ether/v<version>/sandbox/isolation-check.sh -o /tmp/iso.sh && bash /tmp/iso.sh --blob <account>.blob.core.windows.net --vault <vault>.vault.azure.net --gateway <gateway FQDN> --web <web FQDN> --net 10.40.0.0/24 --net 10.40.1.0/24 --net 10.40.2.0/24 --net 10.40.3.0/24
```

Expect `0 fail` and `0 warn` after about one minute. The checks:

- a host that no rule names, by name and by address;
- the metadata address and the identity endpoint: no token;
- the storage account and the Key Vault: by name, by address, and behind the name of an allowed host;
- the web app: not reachable. The gateway: reachable, and it refuses each route without the key of a run;
- an allowed host: GET works, POST does not;
- each address of the ranges: no open port, and HTTP gets only a refusal;
- the environment and the Git settings hold no secret.

A `FAIL` names what answered. Correct it before you connect a real repository. If the sandbox may not read GitHub, put the script in the project's repository on a branch.

## What is not built

- **Private endpoints** for Blob and Key Vault, and a NAT gateway or firewall for outbound traffic.
- **The access proxy** and its DNS.

Built, but not tried on Azure:

- **Certificate renewal**: `ether owner renew` gives each app a new certificate through the storage ([handoff.md](handoff.md)). The membership secret in the Key Vault stays as it is.

- a restore from a backup, and the restore of deleted data ([steps](#restore-a-deployment-from-a-backup));
- an organization on `*.visualstudio.com` (use `https://dev.azure.com/<org>`, which is the same organization);
- a project with repositories of several GitHub organizations.
