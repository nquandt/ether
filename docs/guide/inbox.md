# Inbox

The Inbox has what waits for you. The number in the menu is the number of items that need you.

- **Needs you**: all that waits for you: questions of agents, pull requests that are ready for review, and problems.
- **Problems**: only the things that stopped or that block work.
- **All**: the same items as **Needs you**, and the updates below them, such as "CI fixed on PR #12 · 2 tries".

## Answer a question

Choose one of the answers, or write your own. There is no time limit. After a few minutes the agent pauses to free its sandbox, and it keeps its work. Your answer starts it again.

## Problems

Each problem says what happened, what is safe, and what to do.

| Problem | What to do | Who sees it |
| --- | --- | --- |
| GitHub or Azure DevOps refused a connection | **Connect again** | You, for your own connection. The owners, for a shared one |
| A model refused its sign-in or key | **Sign in again** | You, for your own model. The owners, for a shared one |
| An agent is stopped | **Resume** | The owners |
| An agent used its budget | **Raise the budget** | The owners |
| The certificate of a node ends in less than 30 days | Run the command of the item on the computer that has the owner key | The owners |
| A run failed | **Retry**, or open the thread | The people of the project |

A problem closes by itself when its cause is gone. If you dismiss it, it stays away until the same problem ends and starts again.

A red dot means that something stopped. An amber dot means that something waits for you.

## A request to join a project

A person who found your project can ask to join it. Each member sees the request, with the reason if the person wrote one. Choose **Add to the project** or **Decline**. The first answer counts, and the person sees it in their Inbox. After **Decline** the person can ask again one day later.

## Later

**Snooze** hides an item for an hour or until tomorrow at 9:00.

## Notifications

Your phone or computer can tell you when something needs you, also when Ether is closed.

1. On an iPhone or iPad, put Ether on the Home Screen first: in Safari, use Share and then **Add to Home Screen**. Open Ether from there.
2. Open **Settings**, **My devices**.
3. Choose **Turn on for this device**, and allow the notifications. The first time can take half a minute.
4. Choose **Send a test**.

Do this on each device where you want them. You get one for each new item in **Needs you**: a question, an approval, a review, a problem or a request to join. A tap opens the thread or the Inbox. An item that is answered within 10 seconds sends nothing, and a snoozed item sends one when it comes back. A question of an agent in your terminal (`ether chat`) sends one too; a tap opens its thread.

**Tell me when an agent finishes** is a switch below that, for each device. It is off until you turn it on. Then you also get a notification when an agent ends a turn that you started with your own message, in a chat or in `ether chat`. It shows the first line of the answer. You get none when you stopped the agent, when you already wrote again, or when something else tells you: a question, an approval, a failed run or a pull request to review. Schedules, triggers and subagents send none.

**A command that gives no output for 10 minutes** also sends one notification. The command can be one that never ends, for example a development server. The thread shows the command and a **Stop** button. Ether does not stop it for you, because a long build can also be silent. When it is a command of a subagent, you get no notification: the agent that waits for the subagent hears of it, and decides.

The text is encrypted: the service of Apple, Google, Mozilla or Microsoft that brings it cannot read it. A sign-out turns the notifications off on that device.

## Banners

- **The store has not saved for some minutes**: work goes on, but the last minutes are lost if the server stops now. An owner can choose **Check the store**.
- **No connection** (on a phone): only your phone is offline. The agents keep working. The app tries again by itself; **Now** tries at once.
- **Ether starts just now**: Ether was updated or restarted. Try again in a moment.
