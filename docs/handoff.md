# Hand-off: deploy your own Ether on Azure

For a team that did not build Ether and wants to run it in its own Azure subscription, with Microsoft Entra ID, GitHub and Azure DevOps. Do the parts in order. At the end you have one deployment, one agent for everybody, and a checked first run. Each part ends with a check: do not go on when it fails.

The details are in [deploy-azure.md](deploy-azure.md). When a page and the code disagree, the code is right: please report the page ([Report a problem](#report-a-problem)).

## What you get

People open one web app. They work with agents in threads, on work items and on pull requests. Each run of an agent has its own sandbox, and Ether adds the credentials outside it.

| Part | On Azure |
| --- | --- |
| The web app and the API | A container app, `<prefix>-server` |
| The gateway: owns the runs, and is the only way out of a sandbox | A second container app, `<prefix>-gateway`, private |
| Sandboxes | A sandbox group. One per thread; kept 15 minutes after a message, then suspended up to 48 hours, then deleted |
| All data | One Blob container. The containers of the apps hold nothing that must stay |
| Keys | Key Vault. The apps read it with one managed identity |

There is no storage key, no Git token of a person and no client secret in the settings. How it works: [architecture.md](architecture.md).

**Before you agree to use it**, read [Known limits](#known-limits).

## 1. Before you start

**People.** You need these rights once. They can be different people.

| Right | For |
| --- | --- |
| Contributor, and User Access Administrator (or Owner), on the resource group | The template: it also makes role assignments |
| Key Vault Secrets Officer on the new vault | The node keys. The template gives it to `vaultAdminPrincipalId` |
| May make app registrations and groups, and consent for the tenant | Sign-in |
| Agent ID Administrator who may consent for the tenant | Agent identities (Azure DevOps only) |
| Organization admin (Project Collection Administrator) | Access of the agent to Azure DevOps |
| Owner of the GitHub organization | The GitHub App |

**Decisions.** Make them before the first deployment.

1. **Region.** Sandbox groups are seen to work in **Central US** only.
2. **How people reach the web app.** The deployment is private. Use a VPN or a peering into the VNet, or a proxy such as Azure Front Door with Private Link. For a test, a tunnel connector in the VNet is enough. Never make the gateway public.
3. **The host name** for people, if you use a proxy ([Your own host name](deploy-azure.md#your-own-host-name)).
4. **Models.** One API key of a provider, or an endpoint that has the OpenAI chat shape and takes a bearer token. Set a hard budget at the provider: Ether's own cost is an estimate. Azure AI Foundry and Azure AI Gateway are not tested.
5. **Seats.** On Azure DevOps each agent needs one Basic seat.
6. **What sandboxes may read.** By default the public package feeds and every public GitHub repository. Both are settings ([feeds](deploy-azure.md#package-feeds), [public GitHub](deploy-azure.md#public-github)). Your private Azure Artifacts feeds are closed: name the feeds that builds need in `egressAdoFeeds` ([private feeds](deploy-azure.md#private-feeds)). A read can also carry data out in its address.
7. **Who is an owner.** An owner sees every team project, and sets models, Git and agents. A member sees only the projects that they are a member of. Keep the owners group small.

**Tools** on an admin computer: the Azure CLI with Bicep 0.38 or later, a Bash shell, a clone of this repository at the release tag, and the `ether` program of the same release ([install.md](install.md)). In Git Bash on Windows, set `MSYS_NO_PATHCONV=1` for `az` commands.

**Images.** Each release pushes `ghcr.io/nquandt/ether-server:<version>` and `ghcr.io/nquandt/ether-sandbox:<version>`. Both are public. Use the digests, not the tags:

```sh
docker buildx imagetools inspect ghcr.io/nquandt/ether-server:<version>
docker buildx imagetools inspect ghcr.io/nquandt/ether-sandbox:<version>
```

A private registry needs a pull credential that the template does not have.

**Check:** the preflight has no `FAIL`. It only reads.

```sh
deploy/azure/preflight.sh <region> <resource group>
```

## 2. Keys

```sh
ether owner --dir <owner folder> init

ether --data <server key folder> node id
ether owner --dir <owner folder> sign --node <server node ID> --name server-1

ether --data <gateway key folder> node id
ether owner --dir <owner folder> sign --node <gateway node ID> --name gateway-1
```

`init` makes the owner key and a recovery key. Store both away from Azure, as you store a root password: who has one of them can add servers to your deployment. Each `sign` prints a membership (`ethermember1…`) for part 4.

**Check:** you have two folders with a `node.key`, and two memberships.

## 3. First deployment

Copy [main.example.bicepparam](../deploy/azure/main.example.bicepparam) and set:

| Parameter | Value |
| --- | --- |
| `namePrefix` | 3 to 11 letters and digits |
| `serverImage` | `ghcr.io/nquandt/ether-server@sha256:…` |
| `sandboxImage` | `ghcr.io/nquandt/ether-sandbox@sha256:…` |
| `internalEnvironment` | `true` |
| `deploySandboxGroup` | `true` |
| `sandboxSlots` | Runs at the same time. Each uses 2 cores and 4 GiB |
| `ingressAllowedCidrs` | The ranges that people come from |
| `vaultAdminPrincipalId` | Who sets the secrets in part 4 |
| `adoOrgUrl` | `https://dev.azure.com/<org>`, if you use Azure DevOps. Use this form also if your people open `https://<org>.visualstudio.com`: it is the same organization |
| `tags` | For cost and cleanup |

```sh
az deployment group create -g <resource group> -f deploy/azure/main.bicep -p <your file>.bicepparam
```

Keep the outputs. The apps do not start yet: the log says `key vault: no secret ether-node-key`. That is correct.

**From now on, change the deployment only through this file.** A deployment replaces what somebody set by hand on the apps.

## 4. Secrets

```sh
V=<keyVaultName>
az keyvault secret set --vault-name $V --name ether-node-key --encoding base64 --file <server key folder>/node.key
az keyvault secret set --vault-name $V --name ether-node-membership --value '<server membership>'
az keyvault secret set --vault-name $V --name ether-gateway-node-key --encoding base64 --file <gateway key folder>/node.key
az keyvault secret set --vault-name $V --name ether-gateway-membership --value '<gateway membership>'
```

Delete the two key folders. Restart both apps, or wait for the platform to do it.

**Check:** the log of both apps says `container: node key from Key Vault`, and `GET <appUrl>/api/v1/version` answers from inside the VNet.

```sh
az containerapp logs show -g <resource group> -n <prefix>-server --container ether --tail 50 --format text
```

## 5. Sign-in

Two Entra groups say who gets in. The first group has the owners, the second the members.

```sh
deploy/azure/entra-setup.sh --app-name "<name>" --redirect-uri <entraRedirectUri> \
  --admin-group "<owners group>" --users-group "<members group>" \
  --identity-principal-id <nodeIdentityPrincipalId> \
  --grant-graph --grant-ado --ado-admin-consent --token-key-vault <keyVaultName>
```

Leave out `--grant-ado --ado-admin-consent --token-key-vault` if you do not use Azure DevOps. If a group or the app registration exists already and is yours, add `--use-existing`. Add it for each later run too.

Set the parameters that the script prints (`entraClientId`, `entraTenantId`, `entraAdminGroupId`, `entraUsersGroupId`, `entraTokenKeySecretName`), and deploy again as in part 3. Add yourself to the owners group.

**Check:** open the web app, choose "Sign in with Microsoft Entra ID", and see that Settings has "This Ether". Nobody has to claim Ether and nobody needs an invite.

With Entra sign-in, people see no nodes and there is no join ticket. The owners see the web app, the gateway, the sandboxes and the store in Settings, **System**.

A person who leaves both groups loses access at the next check, at the latest after a day of use. Then all sessions of the person end and their schedules and triggers stop.

## 6. A model and Git

As an owner, in the web app:

1. **Settings, Models for this Ether:** add the model. The key stays outside the sandboxes.
2. **Settings, Git for this Ether, GitHub:** make or connect the GitHub App, and install it on the organization. Start with selected repositories. One app for all agents is enough.
3. **Azure DevOps:** part 7.

**Check:** Settings shows both connections as good, and New project lists the repositories.

## 7. The agent and its identity

**Start with one agent for everybody** in the first weeks, for example "Ether". It is simple, and all threads show what one agent can do. Later give each team its own agent ([below](#later-one-agent-for-each-team)).

On GitHub, agents act as the GitHub App, and there is nothing more to do. On Azure DevOps each agent has its own identity (Microsoft Entra Agent ID, a preview): the pushes and the pull requests are the agent's.

1. Make the identity of the agent:

   ```sh
   deploy/azure/agent-id-setup.sh --blueprint-name "<name>" \
     --identity-principal-id <nodeIdentityPrincipalId> --user-domain <verified domain> \
     --sponsor <object ID of a responsible person> "Ether"
   ```

   Keep the printed values. Set `agentIdBlueprint`, and deploy again as in part 3.
2. Give it access, as the organization admin:

   ```sh
   deploy/azure/ado-grant.sh https://dev.azure.com/<org> "<project>" <agent user ID> <repository> [<repository> ...]
   ```

   This uses one Basic seat. Run it again for each more project. The agent user can then **read every repository** of the Azure DevOps project, and push only to the repositories that you name. A run reaches only the repositories of its Ether project.
3. In Ether: Settings, Git, Azure DevOps, **Microsoft Entra**.
4. For a private Azure Artifacts feed, also for a repository on GitHub: in the settings of the feed, add the agent user as **Feed and Upstream Reader (Collaborator)**. If the feed belongs to a project, add the agent user to the **Readers** of that project too; without it the feed answers 404. Each person who builds in a personal project needs the same.
5. In Ether: Agents, the agent, **Agent ID**: enter the two printed values, and choose **Check**.

**Check:** the check names the agent user and the number of repositories that it can read. Correct an error here, not in the first run.

## 8. The first project and the first run

Use a repository for tests that has at least one commit on its default branch.

1. New project: choose the repository and the agent. A project can have up to 20 repositories; each gets its own folder in the sandbox, and its own pull request if the agent changed it.
2. Start a thread: `Add a file ether-test.md with one line, and open a pull request.`
3. After about 15 seconds the agent starts. At the end, the thread shows the pull request.
4. Send a second message in the same thread. It starts at once.
5. Run the [isolation check](deploy-azure.md#check-the-isolation-of-a-sandbox) once. It must say `0 fail`.

**Check:** the pull request is by the GitHub App or by the agent user, not by a person. Then your deployment is ready for people. Send them [Start in your team's Ether](guide/start-in-a-team.md).

## Known limits

**Seen live on Azure (2026-12-22):** the two private apps, runs on GitHub and on Azure DevOps with their pull requests, two agents with their own identities on Azure DevOps, a personal run on Azure DevOps as the person, a project whose agent was changed, a project with two repositories, builds in Rust, .NET, Go and Node, NuGet and npm packages from a private Azure Artifacts feed as the agent user, a second message in a running and in a suspended sandbox, saved files after a sandbox was gone, a restart of both apps and the delete of a sandbox in the middle of a run, a gateway that stops with no warning, the encryption of a store that had data, and the isolation of a sandbox.

**Not seen live, only tested in CI:** an organization on `*.visualstudio.com`, a project with repositories of several GitHub organizations, and a restore of a backup on Azure.

**Good to know:**

- Ether, not the agent, writes the comments on work items, issues and pull requests. The author is the one that the thread acts as: the agent user or the GitHub App in a project, the person in a personal chat.
- The first message of a thread, and a message to a suspended sandbox, wait about 13 seconds for the private network.
- After a new version starts, people wait up to about a minute.
- A new version starts all apps together. A node of an older version may not read the data of a newer one: there is no way back except a restore.
- Personal chats need the person's own model. They never use the shared models, so that they do not spend the team's budget.
- To make a project or to start a personal run on GitHub, a person connects their own GitHub account once.
- An agent reads every repository of its project. Do not put a repository in a project whose members may not see it.
- Issues and comments of people who cannot write to the repository start nothing by themselves. For a bot that should start work (Dependabot, Renovate), name it in the trigger. On Azure DevOps, everybody in the project's team counts as trusted, also people who can only read.
- `ether login` and the approval of a device are off with Entra sign-in.
- Ether asks GitHub and Azure DevOps for news about once a minute. It has no webhooks.
- Docker does not run inside a sandbox.
- Private packages work from Azure Artifacts (NuGet and npm). GitHub Packages and private container registries do not work yet.
- The membership of a node ends after a year. Renew it by hand ([below](#regular-work)).
- The template has no private endpoints for Blob and Key Vault, no firewall and no NAT gateway.

## Regular work

**Update.** Set the two new digests, read the release notes, make a backup, deploy. The apps never update themselves.

**Costs.** Each app runs all the time with 1 core and 2 GiB. A sandbox costs compute while it runs: during a message and 15 minutes after it. That is about $0.11 for each hour, so about $0.03 for the 15 minutes. A suspended one costs only its storage ([prices](deploy-azure.md#what-a-kept-sandbox-costs)). Ether shows tokens and an estimated cost per run, and has a monthly budget per agent; the provider's bill is the truth.

**State.** Settings, **System** shows an owner both apps with their versions, the sandboxes, the store and the problems.

**Logs.** `az containerapp logs show`, or the Log Analytics workspace, table `ContainerAppConsoleLogs_CL`, for 30 days.

**The key of the store.** Ether encrypts what it keeps in the Blob container: chats, model keys, Git tokens and saved files. The template makes the key: the secret `ether-checkpoint-key`. **Save a copy outside the vault now** (and of `ether-entra-token-key`, if you use it). Without it all data is lost. Never change or delete it: a change of the key is not built. Who can only read the container sees IDs, object names, sizes and times. Who can read the vault's secrets can read everything. Give write access to the container to the apps only.

**Backup.** Ether makes none by itself. Copy the whole Blob container on a schedule, and keep the owner folder (or the recovery key). Keep the key of the store in another place than the copy. Steps and the restore: [Restore a deployment from a backup](deploy-azure.md#restore-a-deployment-from-a-backup). Stop the old deployment before you start a restored one.

**Deleted or damaged data in storage:** [Restore deleted data](deploy-azure.md#restore-deleted-data), for 7 days by default.

**Renew a membership.** Sign the same node ID again as in part 2, set the new membership secret as in part 4, and restart the app.

**A model key or the GitHub App key.** Make the new key at the provider, enter it in Settings, then remove the old one at the provider.

**A person leaves.** Remove them from the two groups.

**Remove a deployment.** Delete the resource group, the app registration, the agent identities, the two groups, the GitHub App and the seat. The name of the vault stays taken for 90 days.

### Later: one agent for each team

1. Run `agent-id-setup.sh` again with the names of the new agents. It keeps what exists.
2. Run `ado-grant.sh` for each new agent with only its projects and repositories.
3. In Ether, make the agents, enter each Agent ID, and choose **Check**.
4. Give each new agent user its role on the private feeds.
5. In the settings of each project, choose the new agent under **Acts as**. Its next message uses the new agent, also in old threads. An open pull request stays the first agent's, and the new agent pushes to it. An agent with no Agent ID stops at the first step and says so; enter it, then choose **Retry**.
6. When no project uses the first agent, remove its seat in Azure DevOps.

## Report a problem

Open an issue at <https://github.com/nquandt/ether/issues>. The repository is public: **remove** names, addresses, IDs, host names and code of your company. Give the version (`/api/v1/version`), what you did, what you expected, what happened, and the log lines of that minute. Do not open an issue for a security problem: tell the person who gave you Ether directly.
