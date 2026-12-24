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

## Items from Azure DevOps

A project can show the open work items of an Azure DevOps project on its board. An admin of the project turns this on in **Settings** of the project, **Work items**. Choose the Azure DevOps project. An area path or a tag makes the list shorter.

- **Azure DevOps stays correct.** Change the title, the text and the state there: **Open in Azure DevOps** on the page of the item. Ether reads the changes every 2 minutes, and **Read now** in the settings reads at once.
- **Start** works as for each other item. The board of Ether then shows the item in **In progress**, and in **In review** when it has a pull request. The state in Azure DevOps does not change.
- **Comments** of both places show on the page of the item. A comment that you write in Ether also goes to Azure DevOps, with your name in the text.
- **What the agent can read, the project sees.** The agent of the project reads the items, so all members of the project see them.
- An item that goes away in Azure DevOps goes from the board too. If somebody worked with it in Ether, it stays as an item of Ether.
- Ether shows at most 200 open items, the ones that changed last.

If the board says that the last read did not work, open **Settings**, **Work items** to see why. The items stay as they were.

## What you decide

When the item waits for you, its page says what to do:

- **Ready to merge**: the pull request is approved, and no check failed or still runs. **Merge in GitHub** opens the pull request, and you merge it there. Ether never merges. In Azure DevOps the button has that name.
- **Ready for review**: nobody approved the pull request yet. **Review in GitHub** opens it.
- **Ask Rook for a change**: opens the thread, and you write what must change.
- **CI failed**: you see which checks failed. **Ask Rook to fix** opens the thread.
- **Rook asks you**: you see the question. **Answer** opens the thread.
