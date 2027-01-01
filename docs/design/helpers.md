# Subagents: an agent gives a part of its work to a second agent

Status: built ([architecture.md, Subagents](../architecture.md#subagents)). Decision: [decisions.md, Subagents](../decisions.md).

An agent can start a **subagent**: a second agent, with one task, in its own new sandbox. It is not a process next to the first agent and not a worktree in the same sandbox. So a subagent cannot break the files of its parent, it can run on another computer, and it goes on when a node stops, as each run does.

There is **one level**. A subagent cannot start another subagent. The node refuses it; it is not only a rule in the instructions.

## What a subagent is

A thread with a parent. It has its own run, messages, steps and sandbox, so everything that Ether does for a run (resume, move to another node, limits, usage) works for it with no second path.

| | Subagent |
| --- | --- |
| Acts as | the same person or agent as the parent run |
| Repositories, project, setup, private packages, egress | the same as the parent |
| Files at the start | a clone, with the change and the commits of the parent's last step in it. Ignored files and secret files of the parent do not go along, and no commit that has a secret file: its other changes are there with no commit |
| Context | only the task text. The parent writes everything that the subagent must know |
| Tools of Ether | the reading ones. No work items, schedules, handover or subagents |
| Result | its last message, the report; and its change, if it made one |
| Push, PR | never. The Git route refuses a push of a subagent |

## Tools of the parent

| Tool | Does |
| --- | --- |
| `ether_subagent_start` | starts one with a short title and the task; answers at once with its ID |
| `ether_subagent_wait` | waits until one (or all) of the named subagents finished, or one asks something or has a command with no output for 10 minutes. With no names it is for each one that works, and each one that finished and the parent did not hear of it |
| `ether_subagent_message` | answers the question of a subagent, or gives a finished one more work: it goes on with what it knows and with its own files. One that works takes no message |
| `ether_subagent_take` | [takes the change](#take-the-change-of-a-subagent) of one that does not work any more into the parent's own files |
| `ether_subagent_stop` | stops one |

The node still accepts the old `ether_helper_start`, `ether_helper_wait`, `ether_helper_message`, `ether_helper_take` and `ether_helper_stop` names for in-flight calls and older runners. Stored and API fields retain their helper names so nodes of two versions can share a store.

Only a run through the runner has them (each sandbox kind that Ether starts today; not the older stdio path), and a [local session](#from-a-local-session).

The agent decides when to use one. Its instructions say when that is good (large reading, a second opinion on a change, parts that do not depend on each other) and when not (a small task: a start costs a sandbox and a new context).

## Wait

A wait uses the same way as a question to a person. The run is in `needs_input`, with the list of the subagents in `waits_on` and no question. It makes no Inbox item and no notification. When the wait is long, or a queued run needs the slot, the parent **parks**: it gives back its sandbox and its slot. So a computer with one slot can run a parent and its subagent, and there is no deadlock.

The end of a wait is a state that any node can find again from the store, not an event: a node looks if the subagents of a waiting run finished or ask. A stop of a node between the two loses nothing.

The run of a finished subagent keeps the ID of the call that first told the parent (`heard`). So a wait with no names does not miss a subagent that finished before the call, and tells each end once. The same call again, after a lost connection, gets the same answer.

A message of a person in the parent's thread ends the wait. The agent reads the message, and can wait again.

A command of a subagent that gives no output for 10 minutes ends the wait too. The parent hears the command, and stops the subagent or waits again. The run of the subagent keeps which command the parent heard of (`heard_quiet`), so each command ends one wait only.

## Questions

A subagent that cannot decide asks its **parent**, not a person. The wait of the parent ends with the question. The parent answers, or asks the person with `ask_person` and then answers. So a person has one place where questions come.

<a id="take-the-change-of-a-helper"></a>
## Take the change of a subagent

A subagent may change files when its task asks for that. Its change is everything in its repositories that is different from what it started with, in a commit or not. The rules are those of a checkpoint: no ignored files and no secret files. Files outside of the repositories are not in it.

**Where the change is.** There is no second store. The step files of a subagent ([step-files.md](step-files.md)) already have its change, on each node and after its sandbox is gone. But that patch starts at the commit, so it has the change of the parent in it too. For this reason the manifest of a subagent also keeps `given`: the patch that the subagent started with. Its own change is the difference between the two.

**What the parent hears.** The answer of a wait names the files that the subagent changed itself, with the lines (at most 50 files). A subagent that changed nothing has no such text.

**The take.** The node copies the two patches into pieces of the parent's thread, the reverse of the start of a subagent. It sends their names to the runner of the parent in the answer to the tool call (`take` in `tool_result`). The runner makes a merge with three sides in temporary Git trees: what the subagent started with, what it has now, and the files of the parent now. Then:

| | What happens |
| --- | --- |
| It fits | The change goes into the work folder. The index, the commits and the branches of the parent stay. The answer names the files |
| The same lines changed on both sides | Nothing changes in any file. The answer names the files. The whole change of the subagent is a patch in `.ether/keep/`, to read |
| A file of the parent is in the way, also one that Git ignores | The same: nothing changes, and the answer names it |
| More than one repository | All or none. A conflict in one repository stops the take in each one |
| The parent takes twice | Nothing changes: "You have the whole change already". No record is necessary, because the same merge gives the same files. If the parent edited those lines after the first take, it is a conflict. If the parent put the old lines back, the take brings the change again |
| The subagent got more work after a take | The next take brings only the new part |
| The subagent changed nothing | The answer says so |
| The subagent still works | The node refuses. The parent waits for it, or stops it, first |
| The subagent failed or was stopped | The parent can take what its last step saved |

**The local branch** (issue #274). Each take also puts the work of the subagent on a local branch in the clone of the parent, one for each repository that it changed: `ether/helper-<title>-<end of its ID>`. The last commit has the work of the subagent; the one below it, if any, the changes that the subagent started with. So after a conflict the agent has its normal Git tools: `git diff`, `git cherry-pick`, `git checkout <branch> -- <file>`. The commits that the subagent made itself are not there: they come as one commit.

- The branch never goes to the Git host. The runner pushes only `HEAD` to the run branch, and the Git route refuses each other ref.
- The same work gives the same commit. More work of the subagent moves the branch. A branch with a commit of the agent at its end, or one that is checked out, stays, and the next free name (`-2`) is used.
- It is saved with the parent's other local branches, so a new sandbox has it too.
- If the branch is not possible, the take goes on without it. An older runner makes none.

**A take that stops halfway.**

| What stops | What happens |
| --- | --- |
| The sandbox, during the write of the files | The checkpoint is from before the call. The next sandbox starts from it, with no part of the change. The call has no answer, so the agent makes it again |
| One file cannot be written (for example a full disk), in any of the repositories | The runner puts the files of every repository back, and the answer says that nothing was taken |
| A file cannot be put back either | The answer names it, with the command that shows how it was before. All others are back |

After a take, the change is the parent's own work. The parent reads it, tests it and pushes it. The Git route refuses a push of a subagent, as before.

**Older versions.** A runner says in its `hello` that it can `take`. The node refuses the take for one that cannot. An older runner in the sandbox of a subagent does not keep `given`. Then nobody can tell the change of the subagent from the change of the parent, and a wrong guess could remove work of the parent. So the node refuses the take, and the parent works from the report. The same is true when a saved patch did not come back, or when the start commit of the subagent changed.

**Limits.** A file that Git ignores, but that the subagent put into a commit, goes into the parent's work folder. There Git ignores it again, so it is not in the PR until the parent adds it. The page of a subagent shows its files against the base, so the change of its parent is in that list too.

## From a local session

The agent of `ether chat` works on a person's computer. Its subagent works in a sandbox, as each other subagent, with the same egress, limits and one level. The tools have the same names. This is different:

| | Subagent of a local session |
| --- | --- |
| Gets | the task text and, if the agent names one, a clone of one repository. **Nothing of the computer:** no files, no changes that are not committed or not pushed, no tools, no sign-ins, no network |
| Repository | `ether_subagent_start` also takes `repository`, `host` and `branch`. The person must have a connection that can use it, as for a chat of their own. The base is the default branch, or a branch that is pushed |
| Gives back | its report and, if it changed files, a patch. **Nothing changes on the computer by itself** |
| Setting | the one of the person's own space |

**Wait.** The run of a session is always `done`, so it cannot be in `needs_input`. The call itself waits: it ends when a subagent finishes or asks, or after 2 minutes with "still works", and then the agent calls again. It reads only the store. So when the connection breaks or another node becomes the leader, the terminal sends the same call again, and nothing is lost. Each call has an ID that the terminal makes, so a start that comes twice starts one subagent. A stop of the agent (Esc) or a message of the person ends the wait at once; the subagents go on.

**Take.** `ether_subagent_take` writes the change as a patch into a folder of Ether for this start of `ether chat`, never into the project. The answer has the path, the start commit, and each file with its lines. The agent reads the patch and applies it with its normal tools, for example `git apply --3way`, so the normal questions of the terminal apply. The folder goes when `ether chat` ends; the change stays in the thread of the subagent, so a later session can take it again. After more work of the subagent, the next patch has its whole change. The limit is 20 MB.

**The end.** Subagents stop when the person closes the session. A terminal that is silent, or has no connection, stops nothing: they finish, and the report waits. If the terminal never comes back, the normal limits of a run end a subagent. One that asked a question stays parked: it has no sandbox and costs nothing.

**Versions.** The terminal says that it can serve the tools when it asks for them (`helpers=true`, a stored/API field name). An older `ether chat` or an older node gives a session with no subagents.

**The page.** The thread of the session shows its subagents, as each thread does. A subagent sends no notification.

## Ends

- **The parent ends or is stopped:** its subagents that still work are stopped. A failure with an automatic retry is not an end. The instructions tell the agent to wait before it ends its message.
- **A subagent fails:** the wait says so, with the reason. The parent decides what to do. No Inbox item.
- **The parent moves to another node:** the subagents go on.
- **A local session:** [they stop when the person closes it](#from-a-local-session).

## Limits and settings

| Setting | Where | Default |
| --- | --- | --- |
| Subagents on or off | project settings | on when unset; stored choices stay as they are |
| Subagents at the same time, 1 to 3 | project settings | 3 |
| Subagents on or off | a person's own settings, for the personal space | on when unset; stored choices stay as they are |
| Show subagent sessions in my lists | a person's own settings | off |
| The most subagents at the same time | deployment; 0 is off everywhere | 3 |

The owner and the person who made the project change the project settings. When subagents are off, the agent gets no subagent tools and no text about them, and the node refuses the call. A change to off lets subagents at work finish and starts no new one.

A subagent takes a normal slot of a node. Its cost counts for the same agent budget as its parent.

## In the web app

- The parent's thread shows one line for each subagent: title, state, time, cost and, if it changed files, how many files and lines. It opens the full session. Next to the cost of the run, the details of the thread say what its subagents cost.
- The page of a subagent has a link to its parent and a Stop button. A person writes in the parent's thread, not there.
- A subagent is not in a person's lists by default. The personal setting **Show subagent sessions in my lists** adds it beneath its parent in thread lists, with a **Subagent** tag. A subagent never uses a root thread's place in the list limit, and it appears only when its parent is in the list.
- Subagents do not change Recent in the sidebar, the Inbox, Work or project counts. They have no Archive button; archiving the parent hides both from the active list.
- Search finds a subagent and says which thread it is from. A subagent belongs to its parent's project for lists, project costs and search.
- Who can read the parent's thread can read its subagents, and nobody else.

## Steps

1. **Subagents that read and report,** with wait, questions, limits, settings and the web app.
2. **Subagents that change code.** The change of the subagent stays in the store; the parent takes it into its own files. Only the parent pushes.
3. **Subagents from `ether chat`.** The session is on a computer and the subagent is in a sandbox.

## Considered

- **A branch in the store for the change of a subagent.** It is a second path next to the step files, with its own rules for secret files and for the end of its life.
- **Conflict marks in the files of the parent.** The agent would have to repair files that worked before, and a build in between fails. A patch to read is enough.
- **A record of what was taken.** The merge finds it from the files.
- **Processes or worktrees in the parent's sandbox.** Cheap, but they share memory, ports and packages, and one of them can stop the others. A harness can still do this by itself; Ether does not see it.
- **For a local session: subagents in the process of the terminal, or files of the computer in the sandbox.** The first has no walls. The second sends files away that Ether promised to leave on the computer.
- **For a local session: Ether applies the change.** It would change files of a person with no question.
- **More levels.** Hard to follow and to pay for. One level covers what people do with them now.
- **Questions of a subagent to the person.** The person sees a question with no context, from an agent that they did not start.
- **On by default when unset.** Each subagent costs a sandbox and a new context. A project or person can turn it off.
