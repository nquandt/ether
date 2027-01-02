# Threads

## Find your way

- **New chat** opens the start page: a composer, and what needs you.
- **Threads** lists every thread that you can see. The filter at the top right shows one project, or your own space.
- **Work** lists the work items of all your projects, what needs you first. The board of one project is on its **Work** tab.
- Your own space and the **Threads** tab of a project look the same: a composer that starts a thread there, then its threads.
- **Recent** in the sidebar has the eight threads that changed last. A dot shows that a thread works, asks you, or failed.
- A project opens where you left it: the tab, or the thread that was open. Select the project again to go from the thread up to its tab. Each browser keeps this for itself.

A row of a thread that works shows how far it is: **Run 43 · step 6 of ~9** (the plan has about nine steps), or **CI 3 of 5** (three of the five checks of the pull request are done). Each run has a number, and the numbers start again in each project.

When you start a thread in a project, the pill with the agent shows who works on it. Select it to use another agent of the project. The thread keeps its agent.

On a phone, **Threads** has the list and the composer on one page, **Work** has the links to your space and your projects at the top, and the arrow in a thread goes back to the page before it.

## Archive a thread

Archive a thread when you do not want to see it in your lists any more. Select the archive button:

- in **Recent** in the sidebar, when you point at the thread;
- in each list of threads, at the end of the row;
- in the header of the thread.

The thread leaves **Recent** and your lists. Nothing is deleted, and search still finds it. The archive is yours alone: other people keep the thread in their lists.

To see your archived threads, select **Archived** at the end of a list of threads. To put one back, select its button again. A thread also comes back by itself when something new happens in it, such as a message or a run.

You cannot archive a thread that works or waits for an answer. Stop it first.

## Bring your history from Claude Code

You can bring the sessions of a Claude Code project into a project of Ether. The Assistant and the agents of the project can then find what was said and decided.

1. Sign in on the computer that has the sessions: `ether login <address>`.
2. Make a bundle: `ether import claude-code ~/.claude/projects/<project> --out palette`. Nothing is sent. Secrets of known shapes are removed.
3. Look at the bundle: `ether import review palette`. Then open `palette/review.html` and read it. The scan does not know every secret. To remove a text, change the files of the bundle and do the review again.
4. See what an import does: `ether import apply palette --project "Palette" --dry-run`.
5. Import: the same command without `--dry-run`.

**Everybody in the project can read what you import.**

An imported thread says where it came from. You cannot add messages or runs to it, but you can still edit its title and details. Select **Go on in a new thread** to continue the work. You can import the same project again later: new messages are added while your title and details stay. [import.md](../import.md) has the details.

## What a thread is

A thread is one conversation about one task. You write what you want, an agent or the Assistant works on it, and the thread keeps the messages, the steps and the results together.

## Edit a thread's details

Open **About this thread** and go to **Title, note and tags** to change its title, note, tags and links. You can do this after a run ends, including on an imported thread or a subagent. In a project, everyone who can read the thread can edit its details. A project that is archived cannot be changed.

A note is plain text; line breaks stay. A link has an address and optional text. Ether opens a link in a new tab only when you select it. Tags are shared with the people who can read the thread. They show in its row: select one to filter the list. You can use more than one tag; the thread must have them all. Search can find the note and links, and can search by tags alone. Changing details does not move a thread in the list or take it out of your archive.

The panel also shows who changed a detail and when. It shows which field changed, and what tags or links were added or removed; note text is not kept in this history. A tag proposed by an agent is marked **Agent** in the list and the details. You can remove it with the × button beside it.

An agent can add tags to the thread that it works in, and to no other thread. It does not ask first. A subagent and a quick chat cannot add tags. The agent sees the 20 most used tags of the project, or of your own space, and uses one of them when it fits. An agent can add at most 3 tags to a thread; a thread has at most 20. If you remove a tag of an agent, no agent can add it to this thread again. If you add it yourself, it is your tag. The list of changes names the agent.

## Move a thread to another project

You can move a root thread, with all its subagent sessions, between projects in the same team space. You need to be able to change both projects, and neither can be archived. Before you confirm, Ether shows who can read the thread after the move, any repositories the destination project does not have, and how many subagent sessions move with it.

You cannot move a thread or any of its subagents while a run is queued, works, waits for an answer or is paused, or while a local session is still open. First finish changes that are not pushed: open a pull request, or let the agent remove them. Then merge or close each open pull request. A thread attached to a work item or started from an issue or pull request cannot move, because those stay with their project.

The kept sandbox and its saved snapshots are removed. The conversation, files and history stay, and the next run starts in a new sandbox with the destination project's repositories and settings. Old links still open the same thread, but people need access to its new project. Old run numbers are cleared; costs already counted stay charged to the old project, and new costs count against the destination project. If the last run failed before the move, **Retry** does not start it again: send a message.

## Copy a session from your own space into a project

In your own space, open a root chat and choose **Copy to a project**. Pick a project you can change. Before copying, check the preview: it names the project and its readers, shows the title, note, tags, links, messages and the newest saved file of each name, and says what will not come along. The preview is private to you and is not saved in browser storage.

A copy includes messages and saved files, but not runs, tool output, subagents, local sessions, or kept sandboxes. Ether checks again when you confirm. If the source content or project readers changed, review the new preview before trying again. Your original stays in your space; project readers can see only the copy. A private marker points back to the original for you, not for other project readers. Search in the project finds the copied messages.

A session with no messages, an open local session, a queued or running run, messages that are too long together, or too many saved-file bytes cannot be copied. Finish the run or local session first. A copied session has no previous run to retry: send a message to start its first project run.

How to start, steer and stop a thread is still to write.

## How much detail you see

Between the messages, a thread shows what the agent did. Choose how much of it you see with the switch in the header. When the page is narrow, the switch is one button that goes to the next level. On a phone, the switch is in the sheet of the thread.

| Level | What it shows |
| --- | --- |
| Compact | The messages, and one line for each group of steps, such as "Changed 2 files · ran 3 commands · thought 48s" |
| Detailed | Each step as a row: the tool, the file or command, the result |
| Verbose | The same rows with every output open, and a row for each time the agent stopped to think |

At every level you can click a line to open or close it. A long output shows its first lines and a button for the rest.

A failed step is red. When its group is closed, the line says how many steps failed and names the last one. A failed step is not a failed run: agents often run a test that fails, then fix it.

While a run works, the last line of the thread says what it does now.

Ether remembers your level in this browser.

Open a step to see its output. A shell step also shows the full command.

An agent can start [subagents](agents.md#subagents) for a part of its work. The conversation keeps its box of subagents, and the thread panel has a **Subagents** section with each one's title, state, time and cost. Select one to open it. **Waits for 2 subagents** means that you need to do nothing. If you turn on **Show subagent sessions in my lists** in Settings, each subagent also appears below its parent in thread lists.

## The start of the sandbox

A run works in a sandbox: a small, separate computer. Before the agent begins, Ether makes the sandbox, connects to it, clones the repositories, installs the tools that they declare, and runs the setup command of the project. The thread shows each of these steps with its time. When the sandbox is ready, they fold into one line, such as "Set up on mini-1 · 4 steps · 32s". Click the line to see them again.

When a step fails, the line says so in red and the output is in the step. The agent still begins, except when there is no sandbox or no repository.

An owner, or the person who made the project, sets the setup command and the size of the sandbox in the project: **Settings**, **Sandbox**. The setup command is for what each run needs, such as `npm ci`. Everyone in the project can read it, so do not put a secret in it. An owner sets the limits for all projects in **Settings**, **Sandboxes**.

## Docker in a thread

The agent can use Docker: start a database, build an image, or start the services of a Compose file. You do nothing for it. The containers run in a second small computer next to the sandbox, which starts when the agent uses Docker for the first time. It stops and goes with the sandbox.

- **Ports and names.** The agent reaches a container at `localhost:<port>`, and a web service also at `https://<service>.<project>.ether.test`. These addresses work only in the sandbox, not in your browser.
- **Files.** The folder of the project cannot be a mount (`volumes: .:/app`). The agent builds an image with the code, or runs your program in the sandbox and only its services in containers. A small configuration file works: the container gets a copy. An empty data folder becomes a volume.
- **Limits.** Containers have no special rights, no devices and no network of the host. They download from the same package hosts as the sandbox.
- **Size.** 2 CPUs and 4 GB of memory for all containers. An owner, or the person who made the project, changes this or turns Docker off in the project: **Settings**, **Sandbox**, **Docker**.

Docker is not available in sandboxes on Azure yet.

## When a run fails

A red box at the end of the thread says what happened, what is saved, and what is on GitHub or Azure DevOps. Ether tries one more time by itself before it shows the box.

- **Retry** goes on from the last saved step.
- **Retry with 8 GB** (or another size) shows when the sandbox had not enough memory or disk, and the limit permits more. The larger size stays for this thread only. **Retry as it was** uses the same size again.
- Or write what the agent must change, and send it.

If the repository is empty, the run cannot start. Make a first commit in it, for example a README, then select **Retry**.

When a computer goes offline, another one continues the run. A line in the thread says so.

## When the model has a rate limit

A model service can refuse a call because of its rate limit. Ether then waits and sends the call again. The run does not fail, and you do nothing. The thread shows "Waiting for the model's rate limit" while it waits.

By default a call waits up to 30 minutes. If you see this often, ask the owner to raise the quota of the model.

## Files that the agent makes for you

An agent or the Assistant can save a file for you: a report, a web page, a picture, a table. Ask for it, for example "Make a page with a chart of the build times".

The file shows in the thread where the agent made it. A picture shows at once. Select **Open** to see a file, or the arrow to download it. The panel lists the newest version of each file under **Outputs**.

- **Versions.** When the agent saves the same file again, it is a new version. Open the file and choose a version at the top. Ether keeps the last 20.
- **Changes.** You cannot edit a file here. Write in the thread what the agent must change.
- **Scripts.** A web page opens with its scripts off, so a chart or a button on it may not work. Select **Run the scripts** if you trust the page. A script cannot use your account or read the thread, but it can send what is in the page to another computer.
- **Other files.** A PDF or an Office file does not show here. Download it. A downloaded file does not have the protection that the page in Ether has: open it only if you trust it.
- **Who sees it.** Everyone who can read the thread, and nobody else.

One file can have 10 MB, and all files of a thread 100 MB.

### A file next to the thread

On a computer, a file opens in a panel next to the thread. The thread stays where you were in it.

- Drag the left edge of the panel to change its width. With the keyboard, go to the edge with Tab and use the arrow keys. Ether remembers the width in this browser.
- At the top of the panel you can choose another version, download the file, or open it as a full page.
- Close it with the cross or with **Esc**. If you selected something inside the file, click in the thread first: the file has the keyboard then.
- The address has the open file, so you can reload the page or send the link to a person who can see the thread.

On a phone, and in a window that is too narrow for both, a file has its own page. **Back** brings you to the same place in the thread.

### A design canvas

An agent can save a design as many pages, with a `canvas.json` that says where each page is. The thread shows one card for it, with the title of the canvas, in place of a card for each page. When you open it, you see the pages together as boards, with their titles and notes. Two canvases with different titles are two cards.

- Drag to move, or turn the mouse wheel. On a phone, use one finger.
- Hold **Ctrl** (**Cmd** on a Mac) and turn the wheel to zoom, or pinch. The buttons at the bottom right zoom too, and **Fit** shows everything.
- The list of boards at the top takes you to a board. Select a board to open its file, and go back to return to the canvas.
- **JSON** shows the file itself.

You can only look at a canvas, not change it. A board shows the version that the thread had when the canvas was saved. If the thread does not have the file of a board, the board says so.

The scripts of the boards are off. Some design tools make pages that need a script of that tool to fill in their text. Ether does not have it, so such a board shows its template, with parts like `{{ name }}`, and its styles.

## The panel

The panel button at the top right opens a panel next to the thread. It shows:

- **Plan**: the agent's own to-do list, and how much of it is done. In the messages, a plan is only one line; click it to see the plan as it was then.
- **Outputs**: what the thread made. Each pull request is here with its repository, its state and its checks; click it to open it on GitHub or Azure DevOps. The files that the agent saved for you are here too. "Files changed" opens the changes.
- **Related**: the project, the work item, the issue or pull request that started the thread, and the branch. A thread made from an Assistant chat links back to that chat unless it was private; for a private chat, it says only **Started from a private chat**. Chats that started threads show **Started <title>** rows, newest first, with each destination thread's state. These links and rows are in the same Related section on a computer and a phone.
- **Details**: the repositories, the model, the cost and the other facts of the run.

On a wide window the panel opens by itself when it has a plan, an output or a link to show. If you close it, it stays closed in every thread until you open it again.

On a phone, a strip under the title shows the plan and the outputs in short. Tap it, or the state under the title, to open the sheet of the run. The sheet has the plan, the agent, the cost and the branch, and the button **Stop run**.
