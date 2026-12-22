# Several repositories in a project

Status (2026-12-21), for [#164](https://github.com/nquandt/ether/issues/164): steps 1 and 2 of the [order](#order) are built and tested with a fake GitHub and a fake Azure DevOps. Step 3 is not built. Nothing of it is proven live yet.

## What the owner decided

- A project has one list of repositories. There is no main repository, and no switch per repository.
- A sandbox clones all of them at the start, each in its own folder.
- What an agent can push to follows from the rights of the project's Git connection on that repository.
- One deployment can use several accounts and organizations at once.

## The work folder

- The workspace is `/work`. Each repository is in `/work/<folder>`. The folder is the last part of the repository's name.
- **This is so for a list of one too.** Then a second repository does not move the first one, and the paths in the conversation stay right.
- At most 20 repositories. Two equal folder names (without regard to case) are refused when the project is saved, with both names in the message.
- The keep folder is `/work/.ether/keep`, outside of every repository.
- The harness starts in the workspace. It does not read the `AGENTS.md` or `CLAUDE.md` of a repository by itself there. So the instructions name the repositories, their folders and their base branches, and tell the agent to read these files before it works in a repository. The list is the same for each message, so the start of the conversation does not change.
- mise reads the version files of the folder where a command runs. The runner installs the tools of each repository, one repository after the other, inside the one time limit.

## Data

| Object | Before | Now |
|---|---|---|
| `Project` | `host`, `repo`, `default_branch` | `repos: [{host, name, default_branch}]` |
| `Thread` | `repo`, `pr` | `repos` (a personal thread), `prs` |
| `Run` | `repo`, `base`, `branch`, `pr`, `changes` | `repos: [{host, name, folder, base, branch, pr, changes}]` |
| `WorkItem` | `pr` | `prs` |
| `diff` | one text | one entry for each changed repository |
| `PrRef` | number, URL, state | also `host` and `repo` |

Stored objects of an older version load: the old fields become a list of one. The API answers with the new fields only; it still takes the old ones (`host`, `repo`, `default_branch`) when a project or a thread is made. A node of an older version cannot read the new objects. So all gateways of a deployment go to the new version together, as in the update steps of [deploy-azure.md](../deploy-azure.md).

A run copies the list from its project when it starts. A change of the list changes the fingerprint of a kept sandbox, so the next message gets a new sandbox, and the checkpoint brings the work back. A repository that left the list is not cloned; its saved work stays in the checkpoint, and the agent is told.

## Clone

- The stage has a list `repos`, one Git block for each repository with its folder and its saved change. The runner clones them at the same time, four at once, with the partial clone of today.
- **A clone that fails does not stop the others.** The thread shows which one failed and why, and the agent is told. If every clone fails, the run fails.
- A repository whose saved change cannot be put back, or whose connection gives no token, is such a failure too. Its last saved work stays.
- An empty repository is such a failure, with a clear text ([#177](https://github.com/nquandt/ether/issues/177)).

## Access

- The Git route and the egress gateway take the run's list. A fetch or a push to a repository of the list uses the credential for that repository. The push policy is the same for each: only the run branch.
- The run branch has the same name in each repository.
- A GitHub App token is made for each repository of the run, and is good for that one only.
- Public repositories outside the list can be read as today.
- An agent in a project can read all its repositories, so a public repository with authors from outside and a private one do not belong in one project, unless people trust that.

## Changes and PRs

- A checkpoint saves the change, the commits, the staged state and the other files of each repository. The step file manifest has this list already ([step-files.md](step-files.md)).
- At the end of a message each repository with a change is committed, pushed and gets a PR. A repository with no change gets nothing.
- **One push that fails does not take the others back.** The thread shows a step for each repository. A replay looks for the pushed commit and the open PR first, so it makes nothing twice.
- Each PR gets one comment that names the other PRs of the thread, so a reviewer sees that they belong together. It is a comment and not a part of the text, because the first PR opens before the others have a number. A comment that everybody can read (the PR's repository is public, or the host does not say) names only PRs of public repositories; a comment on a private repository names all. With nothing to name there is no comment.
- A message that keeps its changes ("When a message is done", or as the agent was asked) pushes to no repository, also where a PR is open. Each repository of the run has its own mark `kept`. The next message goes on with the changes of all. "Open PR" makes one PR for each repository that has kept changes; one that Ether could not clone or push to keeps its changes, and the person can press the button again.
- The PR loop watches each PR: its checks, its reviews and its merge. One fix run gets what is new on all PRs of the thread, with the name of the repository at each. A work item is done when all its PRs are merged or closed, and at least one is merged.

## Triggers

An event comes with its repository. A project gets the events of each repository in its list. Issue numbers are unique in a repository only, so an event ID and a source always have the repository's name. A repository that is added to the list starts nothing for events from before that time. An Azure DevOps work item belongs to a project and not to a repository: it goes to the first repository of the list in that Azure DevOps project, once.

## Run paths

The path without the runner (Docker or microsandbox over stdio) stays for one repository only, because it goes away. A run with more takes the path through the runner by itself. On a node that has no runner it fails and says so.

## Several connections

- A shared connection says which owner (a GitHub organization or account, or an Azure DevOps organization) it covers. A deployment can have many of them.
- The connection for a call is the one whose owner is the repository's owner. If none fits, the call stops and names the owner to connect.
- One GitHub App can have several installations: one connection with a list of installations. Another App is another connection.
- A new installation counts after an owner of the deployment selects **Refresh** on the connection. Ether does not add it by itself: that would give agents more access with no decision here.
- A personal connection comes first for its person. If it does not cover the owner, an owner of the deployment gets the shared one. A member does not.
- A token that does not list an owner (a public repository, or a token with few rights) is tried once on the repository itself.
- An Azure DevOps repository is `project/repo` or `organization/project/repo`. When a second organization comes, the short names stay in the first one.

Limits:

- Two repositories with the same last name cannot be in one project, also with two owners: each has one folder.
- If two connections cover one owner, the oldest one is used. Of two tokens, it is the oldest one that reaches the repository. An app on "selected repositories" counts as covering its whole owner.
- Anybody can install a public GitHub App on their own organization, and Refresh takes each installation. A strange one gives Ether access to that organization only, and not the other way round, but its repositories are in the list. Look at the owners after a Refresh.
- After an owner or an organization gets a new name on the host, select Refresh, and change the names in the projects.
- A node of an older version uses only the first installation of a connection. Update all nodes before you connect the second one.
- **Azure DevOps in another Entra tenant** works with a token (PAT) only: a PAT belongs to its organization, in any tenant. A Microsoft Entra connection works only in the tenant of the deployment. For another tenant these parts are missing: a tenant on the connection; an app registration that both tenants accept, with consent in the other one; a sign-in of each person in that tenant, because Ether redeems a person's token only at the deployment's tenant; and Agent ID objects made in that tenant, because an agent user works only in its own.

## Order

1. (Built.) The list, access, clones, checkpoints, changes and PRs together. A state where Ether clones a repository but loses its changes must not be in main.
2. (Built.) Several connections.
3. Later: clone when needed, or a file system that downloads a file when a program opens it. Measure the start first.

## Proof

- A run changes two repositories and opens two PRs; a rebuild of its sandbox keeps the work in both.
- One of three clones fails; the run goes on and says so.
- A script in one repository clones the others in a live sandbox.
- Two GitHub organizations at once, live.
- A project from an older version loads, and its open thread goes on with its branch and PR.
