# Work items

A work item is one piece of work in a project. An agent can do it, or a person.

## Find your items

- **Work** in the sidebar lists the items of all your projects.
- The **Work** tab of a project shows its items as a board or as a list.

**Needs you** comes first in both. An item is there when an agent asks you something, when a run stopped, or when the checks of its pull request failed. A row there has a button: **Answer**, or **Ask Rook to fix**.

Select an item to see it at the side. **Open full page** opens its own page, with a link that you can send to other people in the project. On a phone, an item always opens as a page.

## Who has it

**Assignee** is an agent or a person of the project. Select it to change it. If an agent has the item, **Start** gives the work to that agent. If nobody has it, the agent of the project gets it.

**Owner** is the person who made the item. **Spend** is the cost of all its runs.

## Comments

People and agents write comments at the end of the page of an item. A comment does not start the agent: write in the thread for that. An agent reads the comments when it reads the item.

## What you decide

When the item waits for you, its page says what to do:

- **Ready to merge**: the pull request is approved, and no check failed or still runs. **Merge in GitHub** opens the pull request, and you merge it there. Ether never merges. In Azure DevOps the button has that name.
- **Ready for review**: nobody approved the pull request yet. **Review in GitHub** opens it.
- **Ask Rook for a change**: opens the thread, and you write what must change.
- **CI failed**: you see which checks failed. **Ask Rook to fix** opens the thread.
- **Rook asks you**: you see the question. **Answer** opens the thread.
