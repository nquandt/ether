# Ether user guide

This guide explains how to use Ether. It is for people who run Ether and people who work in it. We write it when Ether is stable; until then most pages are only planned.

For how the code works, see [architecture.md](../architecture.md). For setup details today, see [install.md](../install.md).

## Pages

| Page | What it covers | Status |
| --- | --- | --- |
| [How Ether is put together](how-ether-is-put-together.md) | Nodes, spaces, the store, and who acts, in plain words | written |
| [Start in your team's Ether](start-in-a-team.md) | For a member of a company's Ether: sign in, the first task, the pull request, the Inbox, your own chats, common problems | written |
| [Remove a person and read the audit](people-and-audit.md) | For an owner: what a removal ends and keeps, who reads the audit, how long it stays | written |
| Who Ether is for | One person on one computer, a household, a small team, a company | to write |
| Install | Install Ether in the user scope or the system scope, on Windows, macOS or Linux | to write |
| Run Ether in the cloud | Azure Container Apps: a web app (control) and a gateway app that runs the agents, keys in Key Vault, updates by redeploy (today: [deploy-azure.md](../deploy-azure.md)) | to write |
| First run | Claim Ether (a personal install), or sign in with Microsoft Entra ID (a company's deployment: no claim, the Entra groups say who is an owner or a member; today: [deploy-azure.md](../deploy-azure.md#sign-in-with-microsoft-entra-id)); add a model, connect GitHub or Azure DevOps (**Create the GitHub App**, a token, or on Azure the server's managed identity), start the first thread | to write |
| Sign in on a new device | Approve from a signed-in device, enter a code, sign in with the deployment's provider (with Microsoft Entra ID, no code: your groups decide), your devices | to write |
| Projects | Make a project, add members, choose who it acts as, what happens when a message is done, archive it. Written: [ask to join a project](start-in-a-team.md#your-first-task), [answer a request](inbox.md#a-request-to-join-a-project) | started |
| [Threads](threads.md) | How much detail you see, the files that an agent makes for you, the panel with the plan and the outputs, your history from Claude Code. Still to write: start a thread, steer a run, stop and retry | started |
| [An agent in your terminal](local-sessions.md) | `ether chat`: work on your own computer with no sandbox, its questions, go on with a session, what is saved | written |
| [Work items](work-items.md) | The board and the list, the page of an item, who has it, items from Azure DevOps, what you decide. Still to write: keep the changes and open the PR later, auto-fix | started |
| [Inbox](inbox.md) | Questions, problems and updates; who sees a problem and when it goes away | written |
| [Agents](agents.md) | See what an agent does, ask it, its budget and its runs. Still to write: make an agent, its model, its projects | started |
| [The Assistant](assistant.md) | What the Assistant can see and do, the cards that wait for you. Still to write: your own space | started |
| Quick chat | Ask about the page you are on: the (+) button or Ctrl+J, keep a chat as a thread. What you can do with an answer: [The Assistant](assistant.md#quick-chat) | to write |
| [Voice to text](voice.md) | Turn it on, speak a message on the phone or the computer, what happens when it pauses | written |
| [Keyboard shortcuts and the command palette](keyboard-shortcuts.md) | Every shortcut, the palette, the shortcuts sheet | written |
| Schedules and triggers | Runs on a timer or on new issues and PRs; what happens when Ether was off | to write |
| Search and history | Search across your space and your projects; archived projects | to write |
| [Private packages](private-packages.md) | For an owner: connect GitHub Packages or a company's package feed, choose the projects, give a new credential | written |
| Models | Shared models, your own model login, which runs may use which | to write |
| Nodes | Add a second computer, sandbox slots, control and gateway roles, what happens when a node stops | to write |
| Storage | Where your data lives; move it to cloud storage; Entra with no secret | to write |
| Reach your Ether | Localhost, LAN, Tailscale, a tunnel with an access proxy | to write |
| Updates | Update policy, check now, roll back | to write |
| Security model | Who can read what, where secrets live, what a sandbox can reach | to write |
| The CLI | `ether login`, client commands, node commands | to write |
| Troubleshooting | `ether doctor`, paused, offline, a failed run | to write |

## How to write a page

- Plain words, short sentences, active voice. The reader is a user, not a developer.
- Describe what Ether does on a released version, not on main.
- One simple picture per page at most.
- When a pull request changes what a person sees or does, it updates the page in the same pull request.
