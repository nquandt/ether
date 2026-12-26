# Helpers: an agent gives a part of its work to a second agent

Status: step 1 is built ([architecture.md, Helpers](../architecture.md#helpers)); steps 2 and 3 are not. Decision: [decisions.md, Helpers](../decisions.md#helpers-owner-2026-12-25).

An agent in a sandbox can start a **helper**: a second agent, with one task, in its own new sandbox. It is not a process next to the first agent and not a worktree in the same sandbox. So a helper cannot break the files of its parent, it can run on another computer, and it goes on when a node stops, as each run does.

There is **one level**. A helper cannot start a helper. The node refuses it; it is not only a rule in the instructions.

## What a helper is

A thread with a parent. It has its own run, messages, steps and sandbox, so everything that Ether does for a run (resume, move to another node, limits, usage) works for it with no second path.

| | Helper |
| --- | --- |
| Acts as | the same person or agent as the parent run |
| Repositories, project, setup, private packages, egress | the same as the parent |
| Files at the start | a clone, with the change and the commits of the parent's last step in it. Ignored files and secret files of the parent do not go along, and no commit that has a secret file: its other changes are there with no commit |
| Context | only the task text. The parent writes everything that the helper must know |
| Tools of Ether | the reading ones. No work items, schedules, handover or helpers |
| Result | its last message, the report |
| Push, PR | never. The Git route refuses a push of a helper |

## Tools of the parent

| Tool | Does |
| --- | --- |
| `ether_helper_start` | starts one with a short title and the task; answers at once with its ID |
| `ether_helper_wait` | waits until one (or all) of the named helpers finished, or one asks something |
| `ether_helper_message` | answers the question of a helper, or gives a finished one more work: it goes on with what it knows and with its own files. One that works takes no message |
| `ether_helper_stop` | stops one |

Only a run through the runner has them (each sandbox kind that Ether starts today; not the older stdio path).

The agent decides when to use one. Its instructions say when that is good (large reading, a second opinion on a change, parts that do not depend on each other) and when not (a small task: a start costs a sandbox and a new context).

## Wait

A wait uses the same way as a question to a person. The run is in `needs_input`, with the list of the helpers in `waits_on` and no question. It makes no Inbox item and no notification. When the wait is long, or a queued run needs the slot, the parent **parks**: it gives back its sandbox and its slot. So a computer with one slot can run a parent and its helper, and there is no deadlock.

The end of a wait is a state that any node can find again from the store, not an event: a node looks if the helpers of a waiting run finished or ask. A stop of a node between the two loses nothing.

A message of a person in the parent's thread ends the wait. The agent reads the message, and can wait again.

## Questions

A helper that cannot decide asks its **parent**, not a person. The wait of the parent ends with the question. The parent answers, or asks the person with `ask_person` and then answers. So a person has one place where questions come.

## Ends

- **The parent ends or is stopped:** its helpers that still work are stopped. A failure with an automatic retry is not an end. The instructions tell the agent to wait before it ends its message.
- **A helper fails:** the wait says so, with the reason. The parent decides what to do. No Inbox item.
- **The parent moves to another node:** the helpers go on.

## Limits and settings

| Setting | Where | Default |
| --- | --- | --- |
| Helpers on or off | project settings | off, also for the projects that exist |
| Helpers at the same time, 1 to 3 | project settings | 3 |
| Helpers on or off | a person's own settings, for the personal space | off |
| The most helpers at the same time | deployment; 0 is off everywhere | 3 |

The owner and the person who made the project change the project settings. When helpers are off, the agent gets no helper tools and no text about them, and the node refuses the call. A change to off lets the helpers at work finish and starts no new one.

A helper takes a normal slot of a node. Its cost counts for the same agent budget as its parent.

## In the web app

- The parent's thread shows one line for each helper: title, state, time and cost. It opens the full session. Next to the cost of the run, the details of the thread say what its helpers cost.
- The page of a helper has a link to its parent and a Stop button. A person writes in the parent's thread, not there.
- A helper is not in Threads, Recent, Inbox, Work or the count of a project. Search finds it and says which thread it is from.
- Who can read the parent's thread can read its helpers, and nobody else.

## Steps

1. **Helpers that read and report,** with wait, questions, limits, settings and the web app.
2. **Helpers that change code.** The helper returns its change on a branch in the store; the parent takes it into its own files. Only the parent pushes.
3. **Helpers from `ether chat`.** The session is on a computer and the helper is in a sandbox.

## Considered

- **Processes or worktrees in the parent's sandbox.** Cheap, but they share memory, ports and packages, and one of them can stop the others. A harness can still do this by itself; Ether does not see it.
- **More levels.** Hard to follow and to pay for. One level covers what people do with them now.
- **Questions of a helper to the person.** The person sees a question with no context, from an agent that they did not start.
- **On by default.** Each helper costs a sandbox and a new context. A project turns it on when it wants that.
