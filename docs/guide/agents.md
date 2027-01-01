# Agents

An agent works on tasks in the projects that an owner gives it.

## See what the agents do

**Agents** in the sidebar lists them. A blue dot shows that an agent works, with the project and the number of the run. An amber dot shows that it used 80% or more of its budget for the month.

You see the work of an agent only in projects that you can read.

## Ask an agent

Open the agent and select **Ask**. The start page opens with that agent and its project. Write the task and send it. There is no button when the agent is stopped, or when you cannot read any of its projects.

## Subagents

An agent can give a part of its work to a **subagent**: a second agent with one task, in its own sandbox. It is good for a large reading task, for a second opinion on a change, or for a separate part of a change. The agent decides when it needs one. You can also ask for it in your message.

A subagent reads and reports, or it changes files. It sees the changes that its agent made until then, but no ignored files and no secret files. It works on its own copy and never pushes. When it finished, its agent can take the change into its own files. If the two changed the same lines, Ether changes nothing and tells the agent which files do not fit. The agent then brings the two together with Git: the work of the subagent is on a local branch in its sandbox, which never goes to your Git host. What the agent took is in its pull request, as its own work.

Subagents are on by default when the setting is unset. You can turn them off in project settings or your personal settings. Each one costs a sandbox and its own model calls. Its cost counts for the budget of the agent. A deployment limit of 0 disables them everywhere.

| To change the setting | Open |
| --- | --- |
| For a project | **Settings** of the project, **How work is done**. Choose also how many can work at the same time. An owner and the person who made the project can change it |
| For your own chats | **Settings**, **My models** |
| The most for everyone in this Ether, or off for all | **Settings**, **Sandboxes**. Only an owner sees it |

The conversation keeps its box of subagents. The thread panel also has a **Subagents** section with each one's title, state, time and cost. Select one to read all that it did. The panel stays useful after the parent finishes, and also on an imported thread with subagents. While the agent waits, the thread says **Waits for 2 subagents**. You need to do nothing. If you write a message, the agent reads it at once and can wait again.

You cannot write to a subagent: write in the thread of its agent. You can stop one on its own page. When the agent finishes or you stop it, its subagents stop too.

An agent in your terminal can have subagents too: see [Subagents of a session](local-sessions.md#subagents-of-a-session).

In **Settings**, **My models**, turn on **Show subagent sessions in my lists** to see subagents beneath their parent in thread lists. The setting is off by default. A subagent has a **Subagent** tag and no Archive button. If you archive its parent, both leave the active list. Subagents do not change **Recent**, the **Inbox**, **Work** or project counts. **Search** finds a subagent and says which thread it is from.

## The page of an agent

- **Budget**: what the agent used this month, and the day when the budget starts again.
- **Pull requests merged** this month. A person merges them; an agent never does.
- **Recent runs**: each run with its number, its result and its cost. Select one to open its thread.

**Stop all its runs** stops the agent at once. It starts no new run until an owner selects **Resume**.
