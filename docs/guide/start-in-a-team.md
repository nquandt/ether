# Start in your team's Ether

For a person who works in a company's Ether. You need the address of the web app and a place in one of its two Microsoft Entra groups; the people who run Ether give you both.

## Sign in

Open the address and choose **Sign in with Microsoft Entra ID**. There is no code and no invite. Do the same on your phone. You stay signed in while you use it.

## Your first task

1. Open a project in the side bar. You see a project when you are a member of it. To join another one, choose **Find a project** below the projects, then **Ask to join**: a member of that project answers. To make one, choose the (+) next to the projects, **New project** (on a phone: the search icon, then **New project**), and choose a repository and an agent. The first time, Ether asks you to connect your own GitHub account; it shows you only what you may read.
2. In the box, write what you want: what must change, where, and how you will know that it is right. "Fix the date on the invoice page. It shows the American order. Add a test." is better than "fix dates".
3. The first message of a thread starts after about 15 seconds. You can close the page: the work goes on.
4. While the agent works, write more at any time to steer it, or choose **Stop**. What it did so far is saved.
5. Read the answer, and look at the files in **Changes**.

## The pull request

What happens at the end is a setting of the project, **When a message is done**:

- **Push and open a PR:** each message that changes files ends in a pull request, or updates the one that is there.
- **Keep the changes until a person asks:** the changes stay in the thread. Choose **Open PR** when you are ready.

You can ask for the other one in a message, for example "do not open a PR yet".

A project agent can set a title and description for each repository's pull request. It follows the repository's rules, and uses the title for its commit message. If you edit the title or description on GitHub or Azure DevOps, Ether keeps that field while still updating the other one; it does not overwrite your edits.

Review the pull request as you review the work of a colleague. **Ether never merges.** To change something, write in the thread, or comment on the pull request. With **Fix failed checks and review comments by itself** on, the agent reads the checks and the comments of trusted people and corrects the same pull request, up to three times.

## When the agent needs you

Questions, failed runs and budgets go to the **Inbox**. Answer there or in the thread. You can snooze an item.

A run that failed shows the reason and **Retry from the last step**. Or write what to do differently; that often helps more.

## Come back later

A thread keeps its sandbox for 15 minutes after the last message, and asleep for up to 48 hours. In that time installed tools and build output are still there. Later the thread goes on in a new sandbox with your conversation and the changes, and the agent installs its tools again.

Use one thread for one task. For a new task start a new thread: the agent then reads less that does not matter.

## Ask, not change

**Ask the project** answers questions about the project: its threads, its work items and why something is as it is. The (+) button, or **Ctrl+J**, opens a quick chat about the page that you look at.

## Schedules and triggers

A project can start work by itself: on a schedule, or for a new issue or pull request. Add them in the project: **Settings**, **Schedules and triggers**.

In a project with an agent they belong to the project and run as the agent. They go on when the person who added them is away or leaves the team. Delete one that nobody needs any more: every member of the project can do that. Their questions and failed runs go to the Inbox of every member.

## Your own chats

**Threads** in your own space are private: nobody else can open them. They use a model of your own, not the agents' shared models. Add one in **Settings**, **My models**: your GitHub Copilot plan or an API key. Without one you can still do everything in projects. To work on GitHub repositories there, select **Sign in with GitHub** in **Settings**, **My accounts**: your threads then read and open pull requests as you.

## What the agent can see and do

- It reads every repository of its project, public code on GitHub and the package sites and private feeds that your administrator allows. It reaches nothing else.
- It has no password and no token. Do not write one in a message: a message is saved, and the other members of the project can read it.
- It pushes only to its own branch.
- Everybody in the project sees its threads.

## When something is wrong

| You see | Do this |
| --- | --- |
| "Waiting for a free sandbox" | All places are in use. The task starts by itself |
| "Blocked" and a host name | Ask the people who run Ether to allow that host |
| "set up the agent" | The agent has no identity for Azure DevOps yet. Tell the people who run Ether |
| "could not check the Microsoft account" in a thread of a schedule of your personal project | Sign in to Ether again. The next start works |
| Your groups are not known | Ask for a place in one of the two groups, then sign in again |
| Ether is paused, or does not answer | Wait a minute, for example during an update. Your message waits in the browser and goes out later |

More: [How Ether is put together](how-ether-is-put-together.md), [Keyboard shortcuts](keyboard-shortcuts.md).
