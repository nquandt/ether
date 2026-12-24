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
| Contributor on the subscription | To register the resource providers, once, and to make the resource group |
| Contributor, and User Access Administrator (or Owner), on the resource group | The template: it also makes role assignments |
| Key Vault Secrets Officer on the new vault | Parts 4 and 5. The template gives it to `vaultAdminPrincipalId`: a person, or a group with `vaultAdminPrincipalType` `Group` |
| May make app registrations and groups. **No admin consent, no Microsoft Graph permission, and nobody has to agree to an app** | Sign-in |
| Agent ID Administrator, and Privileged Role Administrator or Global Administrator for the consent ([what to ask for](#what-to-ask-your-tenant-admin-for)) | Agent identities, and people as themselves on Azure DevOps (Azure DevOps only) |
| Organization admin (Project Collection Administrator) | Access of the agent to Azure DevOps |
| Owner of the GitHub organization | The GitHub App |

The tenant needs Entra ID P1: the sign-in assigns two groups to an app.

### What to ask your tenant admin for

Only Azure DevOps needs an admin. You can send this text:

> We run an internal tool, Ether, in our Azure subscription. Its agents work on Azure DevOps with Microsoft Entra Agent ID. Please approve:
>
> 1. One **agent identity blueprint**, made by a person with the role Agent ID Administrator.
> 2. For this blueprint, the application permission `AgentIdUser.ReadWrite.IdentityParentedBy`. It can manage only the agent users that this blueprint made. It reads no other user and no group.
> 3. For each agent user, the delegated Azure DevOps permission `user_impersonation`, for that agent user only. What it can reach is set in Azure DevOps.
> 4. For the sign-in app, the delegated Azure DevOps permission `user_impersonation`, so that a person's own runs act as that person. It gives nobody more access than they have.
>
> The app does not ask for `GroupMember.Read.All`, `User.Read.All`, `User.ReadBasic.All` or `Directory.Read.All`.

Point 3 is needed again for each new agent. Without point 4 the agents still work; only personal chats on Azure DevOps do not.

### Decisions

Make them before the first deployment.

1. **Region.** Azure offers sandbox groups in many regions, and the preflight checks yours. Ether was tried in **Central US** only.
2. **How people reach the web app.** The deployment is private. Use a VPN or a peering into the VNet, or a proxy such as Azure Front Door with Private Link. For a test, a tunnel connector in the VNet is enough. Never make the gateway public. Choose the network ranges now too: they must be free in your network, and a subnet in use cannot change its range.
3. **The host name** for people, if you use a proxy ([Your own host name](deploy-azure.md#your-own-host-name)).
4. **Models.** Azure OpenAI with Ether's managed identity and no key, direct to Foundry or through an Azure AI Gateway ([Azure OpenAI](deploy-azure.md#azure-openai-with-the-managed-identity)); one API key of a provider; or an endpoint that has the OpenAI chat shape and takes a bearer token. Set a hard limit at the provider or the gateway: Ether's own cost is an estimate. The two Azure connections are tested against a fake Azure with the real Pi, not yet against the real services: do the [acceptance test](deploy-azure.md#test-it) first.
5. **Azure DevOps.** The organization must be connected to the Entra tenant of the deployment. Each agent needs one Basic seat.
6. **What sandboxes may read.** By default the public package feeds and every public GitHub repository. Both are settings ([feeds](deploy-azure.md#package-feeds), [public GitHub](deploy-azure.md#public-github)). Your private Azure Artifacts feeds are closed: name the feeds that builds need in `egressAdoFeeds` ([private feeds](deploy-azure.md#private-feeds)). Add other private feeds in Settings, Private packages ([how](deploy-azure.md#github-packages-and-other-feeds)). A read can also carry data out in its address.
7. **Who is an owner.** An owner sees every team project, and sets models, Git and agents. A member sees only the projects that they are a member of. Keep the owners group small.

**Tools** on an admin computer: the Azure CLI with Bicep 0.38 or later, a Bash shell, `curl`, Python 3, Docker with buildx (only to read the digests), a clone of this repository at the release tag, and the `ether` program of the same release.

Get `ether` from the [release page](https://github.com/nquandt/ether/releases): Windows, Linux, and macOS on Apple silicon. Unpack it and run it from there. Do not install a node on the admin computer.

In Git Bash on Windows, write file paths as `C:/...`. Put `MSYS_NO_PATHCONV=1` before a command only when one of its values starts with `/`, such as a resource ID.

**Images.** Each release pushes `ghcr.io/nquandt/ether-server:<version>` and `ghcr.io/nquandt/ether-sandbox:<version>`. Both are public. Use the digests, not the tags:

```sh
docker buildx imagetools inspect ghcr.io/nquandt/ether-server:<version>
docker buildx imagetools inspect ghcr.io/nquandt/ether-sandbox:<version>
```

A private registry needs a pull credential that the template does not have.

**The resource group and the providers.** The region of the group is the region of everything in it.

```sh
az group create -n <resource group> -l <region>
for p in Microsoft.App Microsoft.OperationalInsights Microsoft.Network Microsoft.ManagedIdentity Microsoft.Storage Microsoft.KeyVault; do
  az provider register -n $p --wait
done
```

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

**Write down the two node IDs** with the owner folder. You need them each year to renew the memberships, and the key folders are gone by then.

**Check:** you have two folders with a `node.key`, and two memberships.

## 3. First deployment

Copy [main.example.bicepparam](../deploy/azure/main.example.bicepparam). Its first line names the template: keep the copy in `deploy/azure`, or correct the path. Set:

| Parameter | Value |
| --- | --- |
| `namePrefix` | 3 to 11 lower-case letters and digits, a letter first |
| `vnetAddressPrefix`, `appsSubnetPrefix`, `sandboxSubnetPrefix` | Your free ranges. The example has `10.40.0.0/16`, `10.40.0.0/23` and `10.40.2.0/23` |
| `serverImage` | `ghcr.io/nquandt/ether-server@sha256:…` |
| `sandboxImage` | `ghcr.io/nquandt/ether-sandbox@sha256:…` |
| `internalEnvironment` | `true` |
| `deploySandboxGroup` | `true` |
| `sandboxSlots` | Runs at the same time. Each uses 2 cores and 4 GiB |
| `ingressAllowedCidrs` | The source addresses as the app sees them: the ranges of the people with a VPN or a peering, the subnet of the proxy or the tunnel with one of these. `[]` allows everything that can reach the VNet |
| `vaultAdminPrincipalId`, `vaultAdminPrincipalType` | The object ID of who does parts 4 and 5, and `User` or `Group` |
| `extraSubnets`, `dnsVnetIds` | For [Reach the web app](#reach-the-web-app) |
| `adoOrgUrl` | `https://dev.azure.com/<org>`, if you use Azure DevOps. Use this form also if your people open `https://<org>.visualstudio.com`: it is the same organization |
| `tags` | For cost and cleanup |

```sh
az deployment group create -g <resource group> -f deploy/azure/main.bicep -p <your file>.bicepparam
```

Keep the outputs. To read them again: `az deployment group show -g <resource group> -n main --query properties.outputs`.

The apps do not start yet: the log says `key vault: no secret ether-node-key`. That is correct. If the deployment itself fails only because an app does not become ready, do part 4, then deploy again.

**From now on, change the deployment only through this file.** A deployment replaces what somebody set by hand on the apps, and it sets the whole list of subnets of the VNet.

**Check:** the outputs have `gatewayUrl` and `runnerUrl`. If they are empty, `internalEnvironment`, `deploySandboxGroup` or `sandboxImage` is not set.

### Reach the web app

The web app has a private address, and only the VNet of the deployment knows its name. So a browser needs a way in and the name.

1. **The way in.** Choose one:
   - Peer your hub VNet (the one with your VPN) with the VNet in the output `vnetId`.
   - Put the proxy or the tunnel connector in a subnet of the deployment's VNet, and add this subnet to `extraSubnets`. Else the next deployment removes it.
2. **The name.** Every name under the output `environmentDomain` must lead to the output `environmentStaticIp`. Choose one:
   - Set `dnsVnetIds` to the resource ID of the VNet whose DNS your people use, and deploy again. This links the private DNS zone to it. VPN clients need a DNS resolver in that VNet.
   - Or add in your own DNS server the zone `environmentDomain` with the record `*` to `environmentStaticIp`.
   - A proxy or a tunnel in the VNet needs nothing.
3. **Your own host name**, if you want one: do [these steps](deploy-azure.md#your-own-host-name) now, before the sign-in. They set `customDomain` and `customDomainCertificateId`. If a proxy has the host name and sends the app's own name on, set only `baseUrl` to `https://<host>`.

**Check:** on the computer of a person, `nslookup` of the host in `appUrl` shows `environmentStaticIp`, or your proxy. The app itself answers after part 4.

We ran this with a tunnel connector in the VNet. The peering and the links to other VNets are not tried. After the first later deployment, check that a peering is still there.

## 4. Secrets

```sh
V=<keyVaultName>
az keyvault secret set --vault-name $V --name ether-node-key --encoding base64 --file <server key folder>/node.key
az keyvault secret set --vault-name $V --name ether-node-membership --value '<server membership>'
az keyvault secret set --vault-name $V --name ether-gateway-node-key --encoding base64 --file <gateway key folder>/node.key
az keyvault secret set --vault-name $V --name ether-gateway-membership --value '<gateway membership>'
```

Restart both apps, or wait for the platform to do it. For each of `<prefix>-server` and `<prefix>-gateway`:

```sh
R=$(az containerapp revision list -g <resource group> -n <app> --query "[?properties.active].name | [0]" -o tsv)
az containerapp revision restart -g <resource group> -n <app> --revision "$R"
```

**Save the key of the store now**, in a safe place outside Azure. Without it nobody can read the data, also not from a backup:

```sh
az keyvault secret download --vault-name $V --name ether-checkpoint-key --encoding utf-8 --file <safe place>/ether-checkpoint-key
```

**Check:** the log of both apps says `container: node key from Key Vault`, and `<appUrl>/api/v1/version` answers in the browser of a person. Then delete the two key folders.

```sh
az containerapp logs show -g <resource group> -n <prefix>-server --container ether --tail 50 --format text
```

## 5. Sign-in

Two Entra groups say who gets in. The first group has the owners, the second the members.

```sh
deploy/azure/entra-setup.sh --app-name "<name of the sign-in app>" --redirect-uri <entraRedirectUri> \
  --admin-group "<owners group>" --users-group "<members group>" \
  --identity-principal-id <nodeIdentityPrincipalId> \
  --token-key-vault <keyVaultName> --grant-ado --ado-admin-consent
```

Leave out `--grant-ado --ado-admin-consent` if you do not use Azure DevOps, or if point 4 of [the request](#what-to-ask-your-tenant-admin-for) is not approved. Always keep `--token-key-vault`: with it Ether reads the groups again with no sign-in. If a group or the app registration exists already and is yours, add `--use-existing`. Add it for each later run too.

The script prints the IDs before it writes to the vault. If only the vault fails, correct the role and run it again with `--use-existing`.

Set the parameters that the script prints (`entraClientId`, `entraTenantId`, `entraAdminGroupId`, `entraUsersGroupId`, `entraTokenKeySecretName`), and deploy again as in part 3. Add yourself to the owners group. Add people directly: Ether does not see a group inside a group. Save `ether-entra-token-key` as you saved the key of the store.

**Check:** open the web app, choose "Sign in with Microsoft Entra ID", and see that Settings has "This Ether". Nobody has to claim Ether and nobody needs an invite.

With Entra sign-in, people see no nodes and there is no join ticket. The owners see the web app, the gateway, the sandboxes and the store in Settings, **System**.

People stay signed in: Ether reads the groups again once a day, with no question to the person. A person who leaves both groups loses access at that check, at the latest after a day of use. The schedules and triggers of a project with an agent run as the agent and go on. To remove somebody at once, use Settings, **People**, **Remove**.

Nobody sees "Need admin approval", also in a tenant that lets no person agree to an app: the script gives the app its own permission, and the sign-in asks for that. If you see it, or `AADSTS65001`, run the script again with `--use-existing`, and check that both apps run 0.1.12 or later.

If the sign-in fails for another reason, read the code that starts with `AADSTS` on the page of Microsoft, and see [Sign-in with Microsoft Entra ID](deploy-azure.md#sign-in-with-microsoft-entra-id).

## 6. A model and Git

As an owner, in the web app:

1. **Settings, Shared models:** add the model. The key stays outside the sandboxes.
2. **Settings, Shared Git, GitHub:** select **Create the GitHub App**, or connect an app that exists, and install it on the organization. An owner of the organization on GitHub must do this. Start with selected repositories. One app for all agents is enough. In the settings of the app on GitHub, turn on **Enable Device Flow**: then each person can select **Sign in with GitHub** in Settings, You, and their own threads act as them, with no personal access token.
3. **Azure DevOps:** part 7.

**Check:** Settings shows the connections as good, and New project lists the repositories.

## 7. The agent and its identity

**Start with one agent for everybody** in the first weeks, for example "Ether". It is simple, and all threads show what one agent can do. Later give each team its own agent ([below](#later-one-agent-for-each-team)).

On GitHub, agents act as the GitHub App, and there is nothing more to do. On Azure DevOps each agent has its own identity (Microsoft Entra Agent ID, a preview): the pushes and the pull requests are the agent's.

In Ether: **Agents, New agent**. Give it a name, the model of part 6 and a budget per month. Leave the projects empty: you choose the agent when you make a project. Then, for Azure DevOps:

1. Make the identity of the agent:

   ```sh
   deploy/azure/agent-id-setup.sh --blueprint-name "<another name than the sign-in app>" \
     --identity-principal-id <nodeIdentityPrincipalId> --user-domain <verified domain> \
     --sponsor <object ID of a responsible person> "Ether"
   ```

   A 403 at the first step means that the Azure CLI may not make a blueprint in your tenant. Make [the management app](deploy-azure.md#the-management-app) once, and add `--management-app <client ID>`.

   Keep the printed values. Set `agentIdBlueprint`, and deploy again as in part 3.
2. Give it access, as the organization admin:

   ```sh
   deploy/azure/ado-grant.sh https://dev.azure.com/<org> "<project>" <agent user ID> <repository> [<repository> ...]
   ```

   This uses one Basic seat. Run it again for each more project. The agent user can then **read every repository** of the Azure DevOps project, and push only to the repositories that you name. A run reaches only the repositories of its Ether project.
3. In Ether: Settings, Shared Git, Azure DevOps, **Microsoft Entra**.
4. For a private Azure Artifacts feed, also for a repository on GitHub: in the settings of the feed, add the agent user as **Feed and Upstream Reader (Collaborator)**. If the feed belongs to a project, add the agent user to the **Readers** of that project too; without it the feed answers 404. Each person who builds in a personal project needs the same.
5. In Ether: Agents, the agent, **Agent ID**: enter the two printed values, and choose **Check**.
6. Only to show Azure DevOps work items in Ether: work items on the board ([decisions.md](decisions.md#work-items-from-azure-devops-2026-12-24)) use the same agent user. **Readers** can read them. To write comments, the agent user needs the area path permission **Edit work item comments in this node** (Project settings, Boards, Project configuration, Areas, Security). Without it the comment stays in Ether, and the Inbox says why. Not checked on a real organization.

**Check:** the check names the agent user and the number of repositories that it can read. Correct an error here, not in the first run.

## 8. The first project and the first run

Use a repository for tests that has at least one commit on its default branch.

1. New project: choose the repository and the agent. A project can have up to 20 repositories; each gets its own folder in the sandbox, and its own pull request if the agent changed it.
2. Start a thread: `Add a file ether-test.md with one line, and open a pull request.`
3. After about 15 seconds the agent starts. At the end, the thread shows the pull request.
4. Send a second message in the same thread. It starts at once.
5. Run the [isolation check](deploy-azure.md#check-the-isolation-of-a-sandbox) once. It must say `0 fail`.

**Check:** the pull request is by the GitHub App or by the agent user, not by a person.

### Check the renewal of the sign-in

Do this before you let other people in: use the first day with the owners only. Ether reads the groups once a day with a renewed sign-in token. This was tested with the real Microsoft Entra ID, but a rule of your tenant (Conditional Access) can stop it ([Known limits](#known-limits)).

1. As an owner, sign in with Microsoft.
2. More than 24 hours later, open Ether in the same browser. You must still be signed in, and still be an owner.
3. In Settings, My accounts, **My Microsoft account**, see that the account is still connected.
4. In the logs of both apps, search for `could not be read again` and `is in more groups`. There must be none.

If one of these is wrong, do not let people in yet, and [report it](#report-a-problem) with the log line. If Ether signed you out, sign in again: you get your access back. The schedules and triggers of a project with an agent do not use this renewal, so they go on.

**Check:** all the steps are right. Then your deployment is ready for people. Send them [Start in your team's Ether](guide/start-in-a-team.md).

## Known limits

**Seen live on Azure (2026-12-22):** a new deployment from an empty resource group with this guide and version 0.1.8 (isolation check: 0 fail), its update to 0.1.9, the two private apps, runs on GitHub and on Azure DevOps with their pull requests, two agents with their own identities on Azure DevOps, a personal run on Azure DevOps as the person, a project whose agent was changed, a project with two repositories, builds in Rust, .NET, Go and Node, NuGet and npm packages from a private Azure Artifacts feed as the agent user, a second message in a running and in a suspended sandbox, saved files after a sandbox was gone, a restart of both apps and the delete of a sandbox in the middle of a run, a gateway that stops with no warning, the encryption of a store that had data, and the isolation of a sandbox.

**Not seen live, only tested in CI:** an organization on `*.visualstudio.com`, a project with repositories of several GitHub organizations, and a restore of a backup on Azure.

**The sign-in with the app's own permission, new in 0.1.12:** seen live on Azure, after an update from 0.1.11 and with a new sign-in. The daily renewal was tested with the real Microsoft Entra ID, but not yet through a deployed Ether, so [check it](#check-the-renewal-of-the-sign-in). An app with no consent at all signed a person in with their groups, also with **Assignment required** on. The renewed token had the groups, and had none a few seconds after the person left the group.

**Good to know:**

- Ether, not the agent, writes the comments on work items, issues and pull requests. The author is the one that the thread acts as: the agent user or the GitHub App in a project, the person in a personal chat.
- The first message of a thread, and a message to a suspended sandbox, wait about 13 seconds for the private network.
- A new sandbox on Azure usually connects in 13 to 16 seconds, but sometimes it is slow. In 8 starts, one took 83 seconds and one did not connect in 90 seconds. Then Ether makes a new sandbox by itself, one time, and the thread shows `Failed, retrying once`. From 0.1.10 a sandbox tries to connect each second. In a series of 21 starts after that, 20 connected in 5 to 16 seconds, and the other one met a restart of the web app. If a sandbox does not connect, the log of the gateway app has a line `its runner never connected`, with the state of the sandbox and the last lines of its runner (from 0.1.22). Put these lines in an issue.
- After a new version starts, people wait up to about a minute.
- A new version starts all apps together. A node of an older version may not read the data of a newer one: there is no way back except a restore.
- Personal chats need the person's own model. They never use the shared models, so that they do not spend the team's budget.
- To make a project or to start a personal run on GitHub, a person connects their own GitHub account once.
- An agent reads every repository of its project. Do not put a repository in a project whose members may not see it.
- Issues and comments of people who cannot write to the repository start nothing by themselves. For a bot that should start work (Dependabot, Renovate), name it in the trigger. On Azure DevOps, everybody in the project's team counts as trusted, also people who can only read.
- `ether login` and the approval of a device are off with Entra sign-in.
- Ether asks GitHub and Azure DevOps for news about once a minute. It has no webhooks.
- Docker does not run inside a sandbox.
- Private packages work from Azure Artifacts, and from any other HTTPS feed that an owner adds in Settings, Private packages (GitHub Packages, a company's registry). The second kind was tested with a test server, not with real GitHub Packages. Private container registries do not work: Docker does not run in a sandbox.
- A removal from a group takes effect within a day of use, not at once ([#216](https://github.com/nquandt/ether/issues/216)). An owner can remove a person at once in Settings.
- A Conditional Access rule on the location or the device can stop the silent check of the groups. Then people sign in each day ([details](deploy-azure.md#sign-in-with-microsoft-entra-id)).
- The membership of a node ends after a year. Renew it by hand ([below](#regular-work)).
- The template has no private endpoints for Blob and Key Vault, no firewall and no NAT gateway.

## Regular work

**Update.** The apps never update themselves.

1. Read the release notes and [make a backup](deploy-azure.md#make-a-backup).
2. Check out the tag of the new release: the template belongs to the image. Compare `main.example.bicepparam` with your file, and add what is new.
3. Set the two new digests, and deploy as in part 3. A deployment removes each app secret and setting that you added by hand and that is not in the template. If you put your own sign-in (Easy Auth) in front of the web app, set its client secret again, and restart the app.
4. See both apps with the new version in Settings, **System**.

**From 0.1.11 or older, before you deploy:** run `entra-setup.sh` of part 5 again with `--use-existing` and `--token-key-vault`. It gives the sign-in app its own permission `sign-in`. Without it nobody can sign in to the new version. The older version goes on working after the script. People need no approval from an admin any more.

**From 0.1.10 or older, also:** Ether no longer asks Microsoft Graph. Set `entraTokenKeySecretName` if it is empty, and deploy. If you granted `GroupMember.Read.All` and `User.ReadBasic.All`, remove them from the app registration. Then [check the renewal of the sign-in](#check-the-renewal-of-the-sign-in).

Do not go back to an older image: it cannot always read what a newer one wrote. Go forward, or restore the backup.

**Costs.** Each app runs all the time with 1 core and 2 GiB. A sandbox costs compute while it runs: during a message and 15 minutes after it. That is about $0.22 for each hour, so about $0.05 for the 15 minutes. A suspended one costs only its storage ([prices](deploy-azure.md#what-a-kept-sandbox-costs)). Ether shows tokens and an estimated cost per run, and has a monthly budget per agent; the provider's bill is the truth.

**State.** Settings, **System** shows an owner both apps with their versions, the sandboxes, the store and the problems.

**Logs.** `az containerapp logs show`, or the Log Analytics workspace, table `ContainerAppConsoleLogs_CL`, for 30 days.

**The key of the store.** Ether encrypts what it keeps in the Blob container: chats, model keys, Git tokens and saved files. The template makes the key: the secret `ether-checkpoint-key`. You saved a copy in part 4 (and of `ether-entra-token-key` in part 5). Without it all data is lost. Never change or delete it: a change of the key is not built. Who can only read the container sees IDs, object names, sizes and times. Who can read the vault's secrets can read everything. Give write access to the container to the apps only.

**Backup.** Ether makes none by itself. **Stop both apps before each copy**: a copy under a running app can be of no use. Then copy the whole Blob container, and start the apps again. Keep the owner folder (or the recovery key). Keep the key of the store in another place than the copy. Steps and the restore: [Restore a deployment from a backup](deploy-azure.md#restore-a-deployment-from-a-backup). Stop the old deployment before you start a restored one.

**Deleted or damaged data in storage:** [Restore deleted data](deploy-azure.md#restore-deleted-data), for 7 days by default.

**Renew the certificates of the nodes.** A certificate ends after one year. From 30 days before, the owners get an Inbox item with the command. On the computer with the owner folder: sign in with `ether login <app URL>`, then run `ether owner --dir <owner folder> renew`. Each app takes its new certificate by itself, with no restart. The membership secrets stay as they are. If no app starts any more because all the certificates ended, run `ether owner sign` of part 2 with the node ID that you wrote down (not `ether node id`: it would make a new node), set the new membership secret as in part 4, and restart the app.

**A model key or the GitHub App key.** Make the new key at the provider, enter it in Settings, then remove the old one at the provider.

**A person leaves.** Remove them from the two groups. If it must take effect now, also remove them in Settings, **People and sign-in**. The schedules and triggers that they added in a project with an agent go on: delete those that nobody needs.

**Remove a deployment.** Delete the resource group, the app registration, the agent identities, the two groups, the GitHub App and the seat. The vault can be recovered for 90 days, so its name stays taken: a new deployment with the same prefix in a resource group of the same name fails until then. Choose another prefix.

### Later: one agent for each team

1. Run `agent-id-setup.sh` again with the names of the new agents. It keeps what exists.
2. Run `ado-grant.sh` for each new agent with only its projects and repositories.
3. In Ether, make the agents, enter each Agent ID, and choose **Check**.
4. Give each new agent user its role on the private feeds.
5. In the settings of each project, choose the new agent under **Acts as**. Its next message uses the new agent, also in old threads. An open pull request stays the first agent's, and the new agent pushes to it. An agent with no Agent ID stops at the first step and says so; enter it, then choose **Retry**.
6. When no project uses the first agent, remove its seat in Azure DevOps.

## Report a problem

Open an issue at <https://github.com/nquandt/ether/issues>. The repository is public: **remove** names, addresses, IDs, host names and code of your company. Give the version (`/api/v1/version`), what you did, what you expected, what happened, and the log lines of that minute. Do not open an issue for a security problem: tell the person who gave you Ether directly.
