# How Ether is put together

Ether is one program. You run it on one computer or on several. Each running copy is a **node**. You use Ether in a browser, on your phone or with the `ether` command.

```mermaid
flowchart LR
  You[You: browser, phone or CLI] --> N1[Node on your PC]
  You --> N2[Node on a mini PC]
  N1 <--> N2
  N1 --> S[(Storage:<br/>a folder or cloud storage)]
  N2 --> S
  N1 --> Box[Sandbox:<br/>an agent works here]
  Box -. asks for a model .-> N1
  N1 --> GH[GitHub or Azure DevOps]
```

## Nodes

- Every node can do everything: show the app, save data and run agents. In the cloud you can split the work: a **control** node shows the app, and a **gateway** node runs the agents. Both come from the same program.
- Nodes find each other by themselves once the owner has added them.
- In a company's Ether (sign-in with Microsoft Entra ID) you do not see nodes, and you cannot add your computer. Its owners see the web app, the gateway, the sandboxes and the store in Settings, under "System".
- If one node stops, another node takes over its work. A clean stop moves the work in a few seconds; a crash or a power cut takes about half a minute.
- If a gateway node restarts but the agent's sandbox still runs, the next gateway picks up the same sandbox. The agent goes on where it was, with nothing set up again. If the whole computer stops, the sandbox stops too, and Ether starts the task again from its last saved step.
- When no node is on, Ether is paused. The app still opens and shows the last copy of your data. New messages wait in the app and go out when a node is back.

## Storage

- Ether keeps its data in **storage**: a folder on your computer at first, or cloud storage (Azure Blob, Cloudflare R2 or S3) later.
- With more than one computer, you need cloud storage, so every node reaches the same data.
- Ether answers a change only after it is saved in storage.

## Spaces

Data lives in **spaces**:

- **Your own space.** Your private threads with the Assistant. Only you can open them.
- **The team space.** All projects, their agents, threads, work items and the Inbox.
- **The deployment space.** People, sign-ins, models and Git connections.

One node at a time is in charge of each space. Any node can take your request and pass it on to that node.

## Who does the work

- **The Assistant** works for you in your own space. It uses your model login and your Git access. It can look back over your past threads and your projects.
- **A project agent** works for a team in a project. It has its own model, a monthly budget and a stop switch. It opens pull requests with the deployment's shared Git connection: a GitHub App, or on Azure DevOps a token or, with Microsoft Entra, the agent's own Agent ID agent user: the pull request, the seat and the audit are the agent's, and no token is stored. A personal run on Azure DevOps acts as you, with your own Microsoft account. The token never goes into the sandbox; Ether adds it when the sandbox reaches the Git host. A deployment can connect GitHub and Azure DevOps at once.
- A project that only you use can act as you instead of an agent.

## How an agent works

1. You write a task in a thread, or start a work item.
2. A node with a free place starts a **sandbox**: a small, separate machine for this one task. The agent works there on a copy of each repository of the project, each in its own folder. If one of them cannot be copied, the thread says so and the task goes on with the others.
   - If the repository names its tools in a file, Ether installs them first. It reads `mise.toml`, `.tool-versions`, `rust-toolchain.toml`, `global.json`, `.nvmrc`, `.node-version`, `.go-version` and `go.mod` in the top folder. Give a full version, such as `1.24.5`. The thread shows what was installed and how long it took.
   - If an install fails, the task goes on, and the thread shows the error. "Blocked" and a host name means that your administrator must allow that host.
   - In a company deployment the sandbox can read only the package sites that the administrator allowed.
   - Ether saves the sandbox at each step: the changes, local commits, files that Git ignores and secret files such as `.env` (encrypted). So the task can go on in a new sandbox. Caches and build output, files over 20 MB and secret files on a node that does not have the key yet are not saved; the agent is told what is missing. An agent can put files that it wants to keep in `.ether/keep/`.
   - A new secret file never goes into the changes that you see or into the pull request. The thread shows the names of the files that were kept out.
3. The agent asks the node when it needs a model. The node adds the key, so no key is in the sandbox.
4. If the agent needs you, the question goes to your **Inbox**.
5. When the agent is done, Ether pushes a branch and opens a pull request. If the agent changed several repositories, each gets its own pull request, with a comment that names the others. Ether never merges: people review and merge on GitHub or Azure DevOps.
6. If a check fails or a reviewer comments, the agent fixes the same pull request.
7. The sandbox stays for your next message: 15 minutes ready to go on at once, then up to 48 hours asleep. In that time the tools that the agent installed and its build output are still there. After that, or when the sandbox is of no use any more, Ether starts a new one with your conversation, the changes and the other saved files; the agent knows that it must install its tools again.

## Updates

Ether updates itself from signed releases, one node at a time. The owner chooses: update by itself, ask first, or stay on one version. A node in a container (for example on Azure Container Apps) is the exception: it never updates itself, and you update it by deploying a newer image.
