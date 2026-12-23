# Board audit (2026-12-20)

This audit compares every design board with the web app as it is on `main`. The boards are in [design/ui-v1-2026-12-19](../design/ui-v1-2026-12-19/README.md) (locked rows 1–7, the quick-chat proposal of row 8) and [design/first-run-failures-2026-12-19](../design/first-run-failures-2026-12-19/README.md) (rows 9–10). The design canvas also has a Reference board with notes from other products; it is not in the repo and is covered briefly at the end.

## How it was checked

- A scratch node (`ether up --allow-seed` in a new data folder) was filled with `scripts/seed-demo.mjs` (see [v1-progress.md](v1-progress.md), "Demo data"). That gives every board state data: work items in each column, a question waiting, a plan, a diff, a failed run, PR cards in each state, Inbox items of each kind, a schedule and a trigger, two agents, two members and personal threads.
- Each board's page was captured with Playwright at 1440 x 900 (desktop) and 402 x 874 (phone), in the light and the dark theme. The pages without a node (Paused, Offline) were captured with the node stopped, from the app's cached copy. The first-run pages were captured before the deployment was claimed and before the checklist was hidden. The screenshots are not in the repo.
- The screenshots predate the command palette and New project dialog (PR #60) and Quick chat (PR #66); those rows were checked against the code after them, not in a browser.
- Before an element is called missing, the web code (`web/src`) and the server were searched for it. "present (not in screenshot)" means the code has it, but the seeded state did not show it.

Columns: **Status** is present, partial or missing. **Size** is the web and server work together: S (hours), M (a day or two), L (more). **Server** says whether the node needs new data or an endpoint. **Split** is the proposal: V1 or after V1. Items that `v1-progress.md` lists under "Not in V1 yet" are marked so.

## Summary

| Board | Present | Partial | Missing |
|---|---|---|---|
| Main | 7 | 2 | 0 |
| Start | 10 | 4 | 2 |
| StartPhone | 6 | 1 | 2 |
| MenuPhone | 2 | 3 | 2 |
| Inbox | 13 | 1 | 0 |
| InboxPhone | 5 | 1 | 1 |
| QuickChat | 8 | 0 | 1 |
| QuickChatAsk | 3 | 1 | 0 |
| QuickChatDock | 4 | 2 | 0 |
| Thread | 10 | 4 | 3 |
| ThreadDiff | 4 | 4 | 3 |
| ThreadPhone | 3 | 4 | 1 |
| ThreadPhoneSession | 1 | 8 | 1 |
| WorkItem | 8 | 5 | 8 |
| WorkItemPhone | 3 | 1 | 3 |
| Project | 5 | 7 | 1 |
| ProjectPhone | 5 | 3 | 0 |
| ThreadFailed | 7 | 5 | 2 |
| ThreadFailedPhone | 1 | 5 | 1 |
| Agent | 4 | 6 | 8 |
| AgentPhone | 1 | 5 | 2 |
| Nodes | 7 | 2 | 3 |
| PairPhone | 1 | 2 | 4 |
| SetupTerminal | 8 | 2 | 3 |
| FirstRunWho | 6 | 1 | 0 |
| FirstRunWhoPhone | 6 | 0 | 0 |
| FirstRunSetup | 10 | 0 | 1 |
| FirstRunSetupPhone | 5 | 1 | 1 |
| FirstRunTokenPhone | 7 | 0 | 0 |
| Degraded | 4 | 1 | 1 |
| Paused | 6 | 1 | 0 |
| Problems | 9 | 1 | 3 |
| OfflinePhone | 6 | 0 | 0 |

## Ranked missing items

Ranked by value to a person who uses Ether every day. V1 unless noted.

1. **Work item decision box**: "Ready to merge · Merge in GitHub · Ask the agent for a change" in the peek, and the sticky bottom bar on the phone (WorkItem, WorkItemPhone). The PR state is there; the passed-check count needs a field. M.
2. **Progress on running rows**: "step 6 of ~9", "CI 3 of 5" on Threads home, the Degraded board and the phone (Start, StartPhone, Degraded). Needs the run step and plan size, and the check counts, on the thread list. M.
3. **Agent choice for a new thread**: the agent pill in the composer and "Ask Rook" on the agent page (Start, Agent, AgentPhone). Needs an agent field when a thread starts. M.
4. **Fix the merged PR text**: a merged item reads "Approved · PR #n" on cards and rows (bug, `workLine` in `web/src/lib/work.ts` ignores `pr.state`). S.
5. **Store-degraded banner** with "Check the store" (Degraded; in "Not in V1 yet"). Needs a store health field that members can read. S. Done 2026-12-23.
6. **Inbox problem kinds**: "GitHub connection expired · Connect again" and "Model sign-in expired · Sign in again", and actions on the budget item ("Raise the budget", open the agent) (Problems). M. Done 2026-12-23.
7. **Inbox detail**: the footer with the wait limit and the run line, CI state and budget amounts on rows, the header with the agent and key, a "CI fixed · N tries" update (Inbox, InboxPhone). Wait limit and the CI-fixed event need server work. M. Done 2026-12-23.
8. **Phone run sheet**: "acts as", spend of budget and a red "Stop run" in the sheet (ThreadPhoneSession). The plan strip, the plan, the linked work item and the changes are built. Run number needs server work. M.
9. **Failure box details**: the commit count on the branch, the node of the retry, the node handoff line, and "Retry with more memory" (ThreadFailed, ThreadFailedPhone, Problems). Server work for each. M.
10. **Assignee, owner and spend on work items** (WorkItem, Project, ProjectPhone). Needs fields on work items. M.
11. **Diff split polish**: "N files +a −d" title, the file path label, "not pushed yet", a header that fits at 1440 px (ThreadDiff). S.
12. **Phone first-run polish**: stacked Who cards, a docked Continue, the owner footer, the token page with a back link, one title and no tab bar during setup (FirstRunWhoPhone, FirstRunSetupPhone, FirstRunTokenPhone). S. Done 2026-12-23.
13. **Agent list and profile**: amber row at 80% of budget, run number and cost on recent runs, "PRs merged" (Agent, AgentPhone). S.
14. **Phone space switcher** on Threads and Work (StartPhone, ProjectPhone). M. Done in 0.1.21.
15. **Offline strip**: a countdown, "Now", the "agent keeps working" note, one line tall (OfflinePhone). S. Done 2026-12-23.
16. **Nodes**: mesh name, "This browser" box, "Pair a node" as the main button, readable Leads (Nodes). S. Done 2026-12-23.
17. **Composer details**: model and effort chip, "Enter steers now", a red Stop (Thread). S.
18. **Quick chat hand-off**: the "Start a thread with <agent>" box and the actions an answer proposes (QuickChat, QuickChatDock; in "Not in V1 yet"). M.
19. **Work item full page** and a phone page with "< Work" (WorkItem, WorkItemPhone). M.

After V1: one-click GitHub App with a user token (FirstRunSetup; in "Not in V1 yet", L), the activity timeline on work items (L), issue sync "Synced with GitHub" (L), Terminal and Preview tabs (L), comment on a line (L), read-only sandbox runs in a quick chat (L), voice input (M), node pairing by `ether pair` with QR and short code (L), standby and node events (L), the bench score (L), the agent Access block and Pause (M), blue Inbox info kinds (M), the guided `ether setup` terminal (L), phone swipe and select in the Inbox (M), the Spend page and the account switcher (M, L).

## Bugs seen

- A merged PR reads "Approved · PR #n" on the board card, the list row and the phone row (`workLine` has no `pr.state`).
- Work items whose thread needs you sit in the "In progress" column on the board, while the List view puts them in a "Needs you" group; a CI-failed item has no red dot on its card and no action button in the list.
- At 1440 px with the Changes split or the Details pane open, the thread header loses the breadcrumb, shows a stray "|" before the title, and shortens the status, the Compact/Detailed switch and the Changes label.
- The diff file list prints "−0" for a file with no deletions.
- A failed thread repeats the error in a system line right above the failure box. On the phone the failed thread header has no red dot.
- In the Work list, the Needs-you lead dots sit a few pixels below the row text.
- The phone work item opens as a peek under the project tabs with an X, not as a page.
- Agents list: an agent over 80% of its budget shows a blue "Running" dot. The profile says "On · agent" and the spend text shows a raw month "(2026-12)". The empty budget bar track is invisible in the light theme; on the phone the third tile sits alone.
- Nodes: the Leads column shows raw space ids for some spaces and lists the internal team and deployment spaces. Fixed 2026-12-23.
- Paused page: the "While paused" and "This browser" values are cut off; in the phone light theme the icon tile has no background. Fixed 2026-12-23.
- Setup on the phone: the model tabs "Pi login" and "Try-out" wrap, a "Threads" title shows above "Finish setting up", and the tab bar shows. Fixed 2026-12-23.
- Who page on the phone: the two cards sit side by side and wrap; the Store line shows the full local folder path, broken mid-word. Fixed 2026-12-23.
- Claim page: it says the code came from `ether setup`; the first run prints it from `ether up`. An error starts lowercase ("this code is not valid"). Fixed 2026-12-23.
- The budget Inbox item has a thread, so "Open the agent" is hidden, though its text says to raise the budget on the agent page. Fixed 2026-12-23.
- Several waiting device sign-in requests stack as full-width amber cards above every page; four of them push a page almost off screen. They need a count or a collapse. Fixed 2026-12-23.
- The phone offline banner is three lines tall and pushes the thread header down. Fixed 2026-12-23.
- A thread that another person started reads "Someone and ..." on Threads home, without the name.
- With no node on and no copy in the browser, the page stayed blank and "Ether is paused" did not show: the tab title and icon watched the same query without its function, so the second try failed with an error that counted as an answer. Fixed 2026-12-23.
- `docs/v1-progress.md` "Not in V1 yet" listed "Ask the project" and the Overview tab; both exist (`web/src/pages/Project.tsx`). This change fixes the line.

## Boards

| Board | Element | Status | What differs | Size | Server | Split |
|---|---|---|---|---|---|---|
| Main | Rule "Three places" (Threads, Inbox, Work) | present | Matches on the desktop sidebar and the phone tab bar. | S | no | V1 |
| Main | Rule "The frame" (sidebar shade, one rounded panel) | present | Matches in dark and light. | S | no | V1 |
| Main | Rule "Plain rows" (title and one quiet line) | present | Thread, Inbox and update rows follow it. | S | no | V1 |
| Main | Rule "One accent" (amber, red, blue live dot) | partial | Colors are right. The Running list also shows amber "asks you" rows. Amber in the light theme looks brown and weak. | S | no | V1 |
| Main | Create: New thread with the N key (desktop) | present | The button and the N key both focus the composer. | S | no | V1 |
| Main | Create: composer on Threads (phone) | present | A one-line composer is docked above the tab bar. | S | no | V1 |
| Main | Agents and Nodes: bottom of the sidebar / avatar menu | present | Matches. | S | no | V1 |
| Main | Answer: reading pane (desktop) / buttons on the row (phone) | present | Matches. | S | no | V1 |
| Main | Detail: phone push screen with swipe back | partial | Screens push; no swipe-back gesture, the browser's back only. | M | no | after V1 |
| Start | Sidebar header: brand, search icon | present | The deployment name shows in place of "Ether". | S | no | V1 |
| Start | New thread button with the N key hint | present | Matches. | S | no | V1 |
| Start | Nav rows Threads / Inbox (count) / Work | present | Matches. | S | no | V1 |
| Start | Projects list (personal space first, then projects) | present | Matches; adds an "Archived" row when projects are archived. | S | no | V1 |
| Start | Agents "N running" and Nodes "N online" at the bottom | present | Matches. | S | no | V1 |
| Start | Account row (avatar, name, gear) | present | The gear opens a menu (Settings, Sign out). | S | no | V1 |
| Start | Title "What should we work on?" | present | Slightly smaller (26 vs 28 px); the column is narrower than 720 px. | S | no | V1 |
| Start | Composer placeholder | partial | "Describe the task, or ask a question" vs "Describe a task or ask a question"; no divider above the pill bar. | S | no | V1 |
| Start | Composer "where" pill (project or space) | present | Matches. | S | no | V1 |
| Start | Composer agent pill ("Rook") | missing | No agent picker; a project thread runs as the project's agent. | M | yes: choose the agent when a thread starts | V1 |
| Start | Composer model label | partial | A picker pill, for personal threads only; the board shows quiet text. | S | no | V1 |
| Start | Composer mic (voice input) | missing | No voice input (in "Not in V1 yet"). | M | no (browser speech) | after V1 |
| Start | "N need you" banner | partial | Count and first item match; the "Inbox" label before the chevron is missing. | S | no | V1 |
| Start | Running rows with progress ("step 6 of ~9", "CI 3 of 5") | partial | The row shows worker and place only, no step or CI progress. | M | yes: run step and plan size on the thread list | V1 |
| Start | Recent rows ("You and Assistant", "opened PR #41") | present | Matches. A thread that another person started reads "Someone and ..." without the name. | S | no | V1 |
| Start | "All threads" link | present (not in screenshot) | Shown only with more than 12 done threads. | S | no | V1 |
| StartPhone | Status bar, avatar, search icon | present | Matches. | S | no | V1 |
| StartPhone | Large title "Threads" | present | Matches. | S | no | V1 |
| StartPhone | Space switcher under the title | present | The line under the title opens the list of places (0.1.21). | M | no | V1 |
| StartPhone | "N need you" banner | present | Matches. | S | no | V1 |
| StartPhone | Running rows with progress | partial | As on desktop: no step or CI count. | M | yes: as above | V1 |
| StartPhone | Recent rows | present | Matches. | S | no | V1 |
| StartPhone | Docked composer: + button and "Start a task or ask" | present | + opens the where, repo and model pills. | S | no | V1 |
| StartPhone | Composer mic | missing | A send button in its place; no voice input. | M | no | after V1 |
| StartPhone | Tab bar with the Inbox pip | present | Matches. | S | no | V1 |
| MenuPhone | Scrim, sheet with grab handle | present | The sheet is content height. | S | no | V1 |
| MenuPhone | Profile row: avatar, name, "space · deployment" | present | Matches. | S | no | V1 |
| MenuPhone | "Switch" button (account or deployment) | missing | Not in code. | L | yes: more than one deployment or account in one client | after V1 |
| MenuPhone | Agents row "2 running" with chevron | partial | Count is top-aligned, no chevron, smaller icon. | S | no | V1 |
| MenuPhone | Nodes row "N online" with chevron | partial | Same alignment and chevron issue. | S | no | V1 |
| MenuPhone | Spend row ("$4.12 today") | missing | No Spend row and no Spend page. | M | yes: spend totals per day | after V1 |
| MenuPhone | Settings row with chevron | partial | Present, no chevron. | S | no | V1 |
| Inbox | List title "Inbox" and "N need you" | present | Matches. | S | no | V1 |
| Inbox | Need rows: dot, bold title, "who · where", time | present | Matches; problem items read "Kind · where" ("Budget · space"). | S | no | V1 |
| Inbox | Review row detail ("· CI passed") | present | The CI state of the PR is on the line. | S | no | V1 |
| Inbox | Budget row detail ("$32 of $40") | present | "$4.10 of $5". | S | no | V1 |
| Inbox | Updates section with "N more updates" | present | Matches. | S | no | V1 |
| Inbox | Update kinds "CI fixed on PR #96 · 2 tries", "finished run · $1.97" | present | "CI fixed on PR #n · N tries", counted for each PR since its checks last passed. Still no cost on "finished". | M | yes: a CI-fixed event per PR, with tries | V1 |
| Inbox | Pane header: agent avatar, "Rook asks · project · key" | present | Avatar, "Rook asks", project and work item key. | S | no | V1 |
| Inbox | Snooze button | present | Opens "In an hour" and "Tomorrow" inline. | S | no | V1 |
| Inbox | "Open the thread" button | present | Matches ("Open the agent" for agent items). | S | no | V1 |
| Inbox | More (⋯) menu | partial | A Dismiss X in its place; no overflow menu. | S | no | V1 |
| Inbox | Meta line "4 min ago · thread title" | present | The time and the thread title. | S | no | V1 |
| Inbox | Question title, body, choices (first primary) | present | Matches. | S | no | V1 |
| Inbox | "Or write an answer" box | present | Matches. | S | no | V1 |
| Inbox | Footer "waits up to 24 h, then pauses" and "Run · step 6 of ~9 · $1.84 so far" | present | The text says what is true: the question has no time limit; the run pauses to free its sandbox and an answer starts it again. The board's "24 h" is no policy of Ether. The run line has the step and the cost. | M | yes: a wait limit and pause policy for questions | V1 |
| InboxPhone | Top bar: avatar and "Select" | partial | Search in place of Select; no multi-select. | M | no | after V1 |
| InboxPhone | Title and "N need you" | present | Matches. | S | no | V1 |
| InboxPhone | Question row: snippet, choices and Reply inline | present | "Reply" wraps to its own line when the choices are long. | S | no | V1 |
| InboxPhone | Swipe a row to Snooze | missing | No swipe; Snooze only inside the opened item. | M | no | after V1 |
| InboxPhone | Review "· CI passed" and budget "$32 of $40" | present | As on desktop. | S | no | V1 |
| InboxPhone | One Updates summary row | present | Matches. | S | no | V1 |
| InboxPhone | Tab bar with Inbox active and pip | present | Matches. | S | no | V1 |
| QuickChat | Backdrop: project tabs, "Ask the project", "New item" | present | They exist on the project page. | S | no | V1 |
| QuickChat | Floating quick-chat panel | present (not in screenshot) | Built in PR #66 after the screenshots (`web/src/shell/Quick.tsx`): it floats at the bottom right, fills the screen on a phone. Not checked live. | S | no | V1 |
| QuickChat | Chat heads (Assistant, a chat, "Rook asks", +) | present (not in screenshot) | Heads for the open quick chats and the threads whose agent asks. | S | no | V1 |
| QuickChat | Header controls: Dock, Minimize, Close | present (not in screenshot) | Dock or Float, Minimize, Close. | S | no | V1 |
| QuickChat | Page context chip ("On this page: ...") | present (not in screenshot) | From the route. | S | no | V1 |
| QuickChat | Tool line ("Read the board and 2 runs · 0.9 s") | present (not in screenshot) | Tool lines of the run. | S | no | V1 |
| QuickChat | Item reference cards | present (not in screenshot) | Cards for the work items an answer names. | S | no | V1 |
| QuickChat | Suggested actions ("Ask Rook to fix ...", "Answer Rook") | missing | In "Not in V1 yet". | M | yes: action hints in the answer | V1 |
| QuickChat | Field "Ask about this page", add selection, "Fast" model | present (not in screenshot) | The model label is the Assistant's model, not a "Fast" choice. | S | no | V1 |
| QuickChat | Note "Quick chats close after 24 h", "Keep as thread" | present (not in screenshot) | Both. | S | no | V1 |
| QuickChatAsk | Waiting question as a chat head ("Rook asks") | present (not in screenshot) | A head per thread whose agent asks. | S | no | V1 |
| QuickChatAsk | Header with open-in-full, run status line | partial | Open-in-full is there; no run status line found in the code. | S | no | V1 |
| QuickChatAsk | Question, choices, "Or write an answer" in the panel | present (not in screenshot) | Options as buttons. | S | no | V1 |
| QuickChatAsk | Note "This is the thread itself. Your answer goes to Rook." | present (not in screenshot) | Exact text. | S | no | V1 |
| QuickChatDock | Docked right pane that stays across pages | present (not in screenshot) | Docks at the right and pushes the main column. | S | no | V1 |
| QuickChatDock | Context chip (page and selection) | present (not in screenshot) | The page chip and "Add the selection". | S | no | V1 |
| QuickChatDock | Tool lines ("Opened a read-only sandbox", "ran the test 20 times") | partial | Tool lines show, but a quick chat runs the Assistant with read-only rules; no read-only sandbox that runs tests. | L | yes: read-only sandbox runs for quick chats | after V1 |
| QuickChatDock | Code block in the answer | present | Markdown code blocks. | S | no | V1 |
| QuickChatDock | Decision box "Start a thread with Rook", "Keep as thread" | partial | "Keep as thread" is built; "Start a thread with <agent>" is in "Not in V1 yet". | M | yes: hand a chat to an agent | V1 |
| QuickChatDock | Field "Ask a follow-up", model, note "Docked chats stay open" | present (not in screenshot) | Exact text; the model is the Assistant's. | S | no | V1 |
| Thread | Breadcrumb header (project / Threads / title) | present | Matches at full width. With the panel open the breadcrumb goes and a long title is cut. | S | no | V1 |
| Thread | Status in header (blue dot, "Rook is working · 13m") | present | Matches. | S | no | V1 |
| Thread | Compact / Detailed switch | present | Has a third level, Verbose (decision of 2026-12-22); on a narrow header it becomes one button. | S | no | V1 |
| Thread | Changes button with file count | present | Shown when the run changed files. | S | no | V1 |
| Thread | Stop button | partial | Neutral button; the board has a red Stop. | S | no | V1 |
| Thread | Details button (panel icon) | present | Opens the panel: plan, outputs, related, details. It opens by itself on a wide window when it has something to show. | S | no | V1 |
| Thread | Setup fold "Set up on node · N steps" | present | Check icon and chevron; opens in place. It sits after the first message, not above it. | S | no | V1 |
| Thread | Person message bubble | present | Matches. | S | no | V1 |
| Thread | Agent intro paragraph before the plan | partial | Agent messages have a "Rook · time" label, once in a row. A checklist in a message is one line, "Plan · 3 of 5 done". | S | no | V1 |
| Thread | Plan list (done / doing / todo marks) | present | In the panel, not in the feed (decision of 2026-12-22). | S | no | V1 |
| Thread | Changes fold "Edited 6 files · 212 tests passed >" | partial | "3 files changed +91 −7", no test count, no chevron. Opens the diff. | M | yes: a test result count on the run | V1 |
| Thread | Answered question line ("You answered from the phone: ...") | present (not in screenshot) | In code. | S | no | V1 |
| Thread | Live activity line | present | Matches. | S | no | V1 |
| Thread | Composer placeholder "Steer Rook" | present | Matches. | S | no | V1 |
| Thread | Composer model chip "model · effort" | missing | No model or effort label; the run has a model but no effort. | S | label no; effort yes | V1 |
| Thread | Composer hint "Enter steers now" | missing | No hint. | S | no | V1 |
| Thread | Composer mic | missing | No voice input. | M | no | after V1 |
| ThreadDiff | Header while the split is open | partial | At 1440 px the header is cramped: no breadcrumb, a stray "\|" before the title, status only a dot, one "Compact" button, Changes label "3". | S | no | V1 |
| ThreadDiff | Changes button pressed | present | Matches. | S | no | V1 |
| ThreadDiff | Pane title "6 files +184 −39" | partial | Says "Changes" only; the totals are in the run. | S | no | V1 |
| ThreadDiff | Diff / Terminal / Preview switch | missing | Diff only (in "Not in V1 yet"). | L | yes: terminal stream and preview proxy from the sandbox | after V1 |
| ThreadDiff | Close button | present | Matches. | S | no | V1 |
| ThreadDiff | File list with per-file +/− and selected row | partial | Present; zero deletions print "−0". | S | no | V1 |
| ThreadDiff | File path label above the code | missing | The selected file's name is not over the diff. | S | no | V1 |
| ThreadDiff | Code diff (line numbers, green and red rows) | present | Matches, adds hunk headers. | S | no | V1 |
| ThreadDiff | Footer "Branch x · not pushed yet" | partial | Branch shows in the pane header when set; no "not pushed yet". | S | yes: pushed or not on the run | V1 |
| ThreadDiff | "Comment on a line" | missing | In "Not in V1 yet". | L | yes: line comments sent to the run | after V1 |
| ThreadDiff | Conversation column next to the split | present | Matches. | S | no | V1 |
| ThreadPhone | Back chevron | present | Matches. | S | no | V1 |
| ThreadPhone | Title and status "Rook is working ⌄" | partial | Present; no chevron, a tap on the status does not open the run sheet. | S | no | V1 |
| ThreadPhone | Right header icon (changes) | partial | A Details icon that opens the sheet. | S | no | V1 |
| ThreadPhone | Plan strip "Plan 3 of 4 · ..." under the header | present | Also names the outputs ("2 PRs · 4 files"); a tap opens the sheet. | S | no | V1 |
| ThreadPhone | Changes line "Edited 6 files · 212 tests passed" | partial | A boxed "3 files changed" with no test count; setup fold inline (the board leaves it out on the phone). | S | yes: test count | V1 |
| ThreadPhone | "You answered: ..." line | present (not in screenshot) | Same code as the desktop. | S | no | V1 |
| ThreadPhone | Live line | present | Matches. | S | no | V1 |
| ThreadPhone | Composer with mic and round stop while running | partial | Send arrow only; Stop is in the sheet; no mic. | S | no | V1 (mic after V1) |
| ThreadPhoneSession | Bottom sheet with grab handle over a dimmed thread | present | Matches. | S | no | V1 |
| ThreadPhoneSession | Sheet title "Run 41" + "Working · 13 min" | partial | Title "Details", no run number, no state chip. | S | yes: a run number | V1 |
| ThreadPhoneSession | Plan section | missing | No plan in the sheet. | S | no | V1 |
| ThreadPhoneSession | Agent row "Rook · acts as ..." with link | partial | "Worker: Rook" only, no acts-as, no link. | S | no | V1 |
| ThreadPhoneSession | Work item row with link | partial | Text, not a link. | S | no | V1 |
| ThreadPhoneSession | Spend "$1.97 of $10 · model" | partial | Spent and model are separate rows; no budget. | S | no | V1 |
| ThreadPhoneSession | Node "name · kind" | partial | Name only. | S | no | V1 |
| ThreadPhoneSession | Branch "x · not pushed" | partial | Branch only. | S | yes: pushed state | V1 |
| ThreadPhoneSession | Extra rows (Repo, Tokens, Step, Started) | partial | Not on the board; the sheet gets long. | S | no | V1 |
| ThreadPhoneSession | Footer buttons "6 changes" and red "Stop run" | partial | Small neutral Stop; Changes is a text line. | S | no | V1 |
| WorkItem | Project header: chip and tabs Overview / Threads / Work / Agents / Settings | present | Matches. | S | no | V1 |
| WorkItem | "Ask the project" and "New item" | present | Both exist ("Ask the project" opens the Threads tab composer). | S | no | V1 |
| WorkItem | Board / List switch and Filter | present | Filter opens a text field. | S | no | V1 |
| WorkItem | Sync line "Synced with GitHub 1 min ago · 29 items" | partial | Repo and item count; no issue sync. | L | yes: issue sync with the Git host | after V1 |
| WorkItem | Board columns with counts | partial | Todo, In progress, In review, Done; the board has three columns. | S | no | V1 |
| WorkItem | Card: key, title, status line | partial | Dot next to the key, not before the status line; a CI-failed card has no red dot; a merged item reads "Approved · PR #n". | S | no | V1 |
| WorkItem | Card assignee avatar | missing | No avatar on cards. | M | yes: an assignee on work items | V1 |
| WorkItem | Card "Queued for Rook" / "Run 43" | partial | "Rook is working", no queued text, no run number. | S | yes: run number | V1 |
| WorkItem | Selected card outline | present | Matches. | S | no | V1 |
| WorkItem | Peek head "KEY · GitHub #212" | partial | Key only, no issue link. | M | yes: issue sync | after V1 |
| WorkItem | "Open full page" | missing | No work item route. | M | no | V1 |
| WorkItem | Peek close | present | Esc also closes. | S | no | V1 |
| WorkItem | Title | present | Matches. | S | no | V1 |
| WorkItem | Status line "In review · Rook · PR #218" | missing | A State picker row instead. | S | no | V1 |
| WorkItem | Decision box "Ready to merge · Merge in GitHub / Ask Rook for a change" | missing | The PR is one row "#n · checks failed" with a link. | M | yes for the passed-check count (only failed checks are kept) | V1 |
| WorkItem | Description | present (not in screenshot) | Shown when the item has a body. | S | no | V1 |
| WorkItem | Assignee row | missing | No assignee. | M | yes: assignee | V1 |
| WorkItem | Owner row | missing | No owner on work items. | S | yes: creator or owner | V1 |
| WorkItem | Thread row (link) | present | "Wren · done"; the board shows the thread title. | S | no | V1 |
| WorkItem | Spend "$3.10 of $10 · 2 runs" | missing | No spend on items. | M | yes: sum of the item's runs | V1 |
| WorkItem | Activity timeline + "Show all 9" | missing | No activity on items. | L | yes: an event log per item or PR | after V1 |
| WorkItemPhone | Full page with "< Work" back and "..." menu | partial | A peek under the project tabs with a close X; no back link, no menu. | M | no | V1 |
| WorkItemPhone | Title | present | Matches. | S | no | V1 |
| WorkItemPhone | Status line | missing | A State picker instead. | S | no | V1 |
| WorkItemPhone | Description | present (not in screenshot) | Shown when the item has a body. | S | no | V1 |
| WorkItemPhone | Activity list + "Show all 9" | missing | As on the desktop. | L | yes: activity log | after V1 |
| WorkItemPhone | Thread, Pull request and Updated rows | present | Not on the board, useful. | S | no | V1 |
| WorkItemPhone | Bottom bar "Approved · 5 checks passed" + "Merge in GitHub" | missing | No sticky decision bar. | M | yes: checks count | V1 |
| Project | Header, tabs, Ask the project, New item | present | Matches. | S | no | V1 |
| Project | Board / List switch with List on, Filter | present | Matches. | S | no | V1 |
| Project | Sync and count line | partial | Repo and count; no "Synced with GitHub". | L | yes: issue sync | after V1 |
| Project | Group headers (Needs you, In review, In progress, Todo, Done) | present | Order and counts match. | S | no | V1 |
| Project | Lead dot (amber / red) on Needs-you rows | partial | The dots sit a few pixels below the text line. | S | no | V1 |
| Project | Row status text | partial | "Rook asks you" instead of the question; "CI failed · PR #n" without the failed check names (they are in the data). | S | yes for the question text on the list | V1 |
| Project | Row action "Answer" / "Ask Rook to fix" | partial | Shown for a question and a failed thread; missing on a CI-failed PR row. | S | no | V1 |
| Project | Row avatar (agent letter, person initials, empty circle) | partial | The worker's letter or an empty circle; no person assignees. | M | yes: assignee | V1 |
| Project | Row time | present | Relative times. | S | no | V1 |
| Project | Blue dot + "Run 43" on in-progress rows | partial | "Rook is working", no run number. | S | yes: run number | V1 |
| Project | Todo cap "1 more" | missing | All Todo rows are listed. | S | no | V1 |
| Project | Done folded "Show done items" | present | In code. | S | no | V1 |
| Project | Merged item text in Done | partial | A merged PR reads "Approved · PR #n". | S | no | V1 |
| ProjectPhone | Top bar: avatar, search, plus | present | Plus is New item on the Work tab. | S | no | V1 |
| ProjectPhone | Large title "Work" + project switcher | present | The title is the project name and opens the list of places (0.1.21). | M | no | V1 |
| ProjectPhone | Group headers | present | Matches. | S | no | V1 |
| ProjectPhone | Needs-you rows: dot, bold title, "KEY · Rook asks ..." | present | Shorter text ("asks you"). | S | no | V1 |
| ProjectPhone | Review rows "KEY · Rook · approved" | partial | "KEY · Approved · PR #n", no worker name. | S | no | V1 |
| ProjectPhone | In-progress rows "Rook · run 43", person names | partial | "Wren is working"; no run number; no person for human items. | S | yes: run number, assignee | V1 |
| ProjectPhone | Folded "Todo · 4" link | present | In code. | S | no | V1 |
| ProjectPhone | Tab bar | present | Matches. | S | no | V1 |
| ThreadFailed | Header: breadcrumb, red dot, "Failed at step N · time" | present | Matches. | S | no | V1 |
| ThreadFailed | Changes button | present (not in screenshot) | Shown when the run has files. | S | no | V1 |
| ThreadFailed | Compact / Detailed and Details | present | Matches. | S | no | V1 |
| ThreadFailed | Plan with the failed step marked "!" | present (not in screenshot) | The plan list has a red "!" mark. | S | no | V1 |
| ThreadFailed | Node handoff line ("node A went offline at step 5; node B continued") | missing | Not in the web code or the server. | M | yes: a handoff step on resume | V1 |
| ThreadFailed | Box title "The run stopped at step N" | present | Matches, light theme reads well. | S | no | V1 |
| ThreadFailed | What happened + "Ether tried once more on node, same failure" | partial | Error text and "tried once more" are in code; no node of the retry. | S | yes: node of the retry | V1 |
| ThreadFailed | Safe line "Steps 1 to 7 are saved. Branch has 2 commits on GitHub. No PR yet." | partial | "Safe: steps 1 to 4 are saved. No PR yet."; no commit count. | S | yes: commit count on the branch | V1 |
| ThreadFailed | Main action "Retry step 8 with 8 GB" | missing | Only "Retry from the last step". | M | yes: retry with a bigger sandbox limit | V1 |
| ThreadFailed | "Retry as it was" | partial | "Retry from the last step" has this role. | S | no | V1 |
| ThreadFailed | Details button | present | Switches to Detailed. | S | no | V1 |
| ThreadFailed | "Or tell Rook what to change" | present | Matches. | S | no | V1 |
| ThreadFailed | Composer + model chip | partial | Placeholder matches; no model chip. | S | no | V1 |
| ThreadFailed | Extra system line "The run failed: ..." above the box | partial | Repeats the error above the box. | S | no | V1 |
| ThreadFailedPhone | Header: back, title, red dot + "Failed at step 8" | partial | No red dot on the phone header. | S | no | V1 |
| ThreadFailedPhone | Header right icon (changes) | partial | Details icon instead. | S | no | V1 |
| ThreadFailedPhone | Summary line | partial | The agent's last message with a label, plus the setup fold. | S | no | V1 |
| ThreadFailedPhone | Box: title, "A second try failed too.", safe line | partial | Desktop text reused; no commit count. | S | yes: commit count | V1 |
| ThreadFailedPhone | Full-width primary "Retry with 8 GB" | missing | The desktop button row is reused. | M | yes: resource retry | V1 |
| ThreadFailedPhone | Links "Retry as it was" / "Details" | partial | Buttons, not links. | S | no | V1 |
| ThreadFailedPhone | Composer "Tell Rook what to change" | present | Matches. | S | no | V1 |
| Agent | Sidebar Agents row with "N running" | present | Matches. | S | no | V1 |
| Agent | List header "Agents" + "New agent" | present | Owner only. | S | no | V1 |
| Agent | List subline "4 · 2 running" | missing | No count line. | S | no | V1 |
| Agent | List row: avatar, name, live dot + "project · run N", time | partial | "Running · $x of $y"; no project, run number or time. | S | no | V1 |
| Agent | List row amber dot + "80% of budget" | missing | An agent at 82% shows a blue "Running" dot; amber is only on the profile bar. | S | no | V1 |
| Agent | Personal Assistant row ("personal") | missing | The Assistant is not listed. | S | no | after V1 |
| Agent | Header breadcrumb "Agents / Rook" | missing | No header bar on the detail column. | S | no | V1 |
| Agent | "Ask Rook" button | missing | A new thread has no agent field. | M | yes: an agent on a new thread | V1 |
| Agent | "Edit" button | present | Under the facts, not in the header. | S | no | V1 |
| Agent | "Pause" (apart from the kill switch) | missing | One button only, "Stop all its runs" / "Resume". | M | yes: a pause that holds runs at their step | after V1 |
| Agent | "Kill switch" (danger) | present | Reads "Stop all its runs". | S | no | V1 |
| Agent | Identity "Running · team agent of X · sponsor Y" | partial | "On · agent"; no live state, project role or sponsor. | S | sponsor: yes | V1 (sponsor after V1) |
| Agent | Spend tile with bar and reset date | partial | Monthly with a raw "(2026-12)"; no reset date; the empty bar track is invisible in light. | S | no | V1 |
| Agent | Tile "14 of 16 PRs merged this month" | partial | "N recent runs" and "N pull requests"; no merged count. | S | no | V1 |
| Agent | Tile "bench score" | missing | No bench. | L | yes: the bench | after V1 |
| Agent | Access block (acts as, reads, writes, merges, runs on) | missing | Only model, projects and instructions. | M | yes: repo scopes and identity per agent | after V1 ("Merges: never" text V1) |
| Agent | Brain fold "harness · model · N skills" | partial | "Model: model · backend"; no harness or skills. | S | yes: skills | after V1 |
| Agent | Recent runs: run N · title, state, cost | partial | "Recent threads"; no run number or cost (the run has a cost). | S | no | V1 |
| AgentPhone | Back "< Agents" | present | Matches. | S | no | V1 |
| AgentPhone | More (...) button | missing | Not in the nav. | S | no | V1 |
| AgentPhone | Avatar, name, live dot + "Running · project" | partial | "On · agent", no live dot. | S | no | V1 |
| AgentPhone | "Ask Rook" + "Pause" | missing | "Stop all its runs" only. | M | yes: as on desktop | V1 / after V1 |
| AgentPhone | Two tiles | partial | Three tiles in two columns; the third sits alone. | S | no | V1 |
| AgentPhone | Recent runs rows | partial | Thread rows; no run number or cost. | S | no | V1 |
| AgentPhone | Setup rows Access and Brain with chevrons | partial | A fact list and Edit. | S | yes: access data | after V1 |
| AgentPhone | No tab bar on the sub-page | partial | The tab bar stays. | S | no | V1 |
| Nodes | Header "Nodes · mesh name · N online" | present | "Ether · 1 online" on the table card in Settings, Nodes and storage. | S | no | V1 |
| Nodes | "Mesh settings" button | present | Not needed: the nodes are a page of Settings, next to Storage and Updates. | S | no | V1 |
| Nodes | "Pair a node" primary in the header | present | In the header of the table. | S | no | V1 |
| Nodes | Table Node / Leads / Sandboxes / State | present | The dot is in the State column. | S | no | V1 |
| Nodes | Node subline: device · OS · "always on" or owner | partial | "this node · certificate N days". | S | yes: node OS, kind and owner | after V1 |
| Nodes | Leads as names | present | Names of projects and personal spaces; no internal spaces. | S | no | V1 |
| Nodes | Sandboxes "2 of 4 in use" | present | "0 of 2 in use". | S | no | V1 |
| Nodes | Asleep node row | partial | Offline shows a faint dot; no "Asleep" state. | S | yes: an asleep state | after V1 |
| Nodes | "Spaces: who leads, who stands by" with lag | missing | No standby (in "Not in V1 yet"). | L | yes: standby and lag | after V1 |
| Nodes | Note "Writes that matter keep 2 copies" | missing | Not shown. | S | yes: standby | after V1 |
| Nodes | Recent events | missing | No node events (in "Not in V1 yet"). | M | yes: node events | after V1 |
| Nodes | "This browser" box (node, address, access, sign-in) | present | Node, address and who is signed in. | S | no | V1 |
| PairPhone | Own screen with "< Nodes" | partial | Pairing opens inline on Nodes. | S | no | after V1 |
| PairPhone | "Type code" button | missing | Not shown. | S | yes: short-code join | after V1 |
| PairPhone | "Run `ether pair` and scan" | partial | Says to run a long `ether join <ticket>`; there is no `ether pair`. | M | yes: `ether pair` | after V1 |
| PairPhone | QR code | missing | Not built (in "Not in V1 yet"). | L | yes: a pair session + QR | after V1 |
| PairPhone | Short code, large mono | missing | A long ticket in a copy line. | M | yes | after V1 |
| PairPhone | "The code expires in 9 min" | missing | The ticket shows no expiry. | S | yes | after V1 |
| PairPhone | Footnote "joins the mesh, leads nothing until ..." | present | The text under "Pair a node" says what is true: the node takes work as soon as it is on. | S | no | V1 |
| SetupTerminal | `ether setup` with a guided check list | partial | `ether setup` writes the config and prints manual steps; the first run is `ether up`. | L | yes: guided setup | after V1 |
| SetupTerminal | Header "set up this node" | present | "Ether <version> · set up this node", from `ether up` at its first start and from `ether setup`. | S | yes: CLI text | V1 |
| SetupTerminal | Check: node name | present | Matches. | S | yes: CLI | V1 |
| SetupTerminal | Check: sandboxes (Docker found, RAM, cores) | present | Kind, how many at the same time, memory and cores; a warning when there is no sandbox. | S | yes: CLI | V1 |
| SetupTerminal | Check: store, referee | present | Both lines. No keys or tokens in the text. | S | yes: CLI | V1 |
| SetupTerminal | Check: address (tunnel) | partial | The local URL and a local-link note. | S | yes | after V1 (tunnel) |
| SetupTerminal | Check: sign-in (OIDC) | missing | Not printed; OIDC is in Settings. | S | yes: CLI | after V1 |
| SetupTerminal | Check: service (starts with the computer) | present | A hint at the end: `ether node install`. | S | yes: CLI | V1 |
| SetupTerminal | "The first person who claims it is the owner" | present | `ether claim` and `ether up` say it. | S | no | V1 |
| SetupTerminal | Link + code with "expires in 10 min" | present | The code is on its own line; the link holds it. | S | no | V1 |
| SetupTerminal | Keys q = QR, r = new code, Esc | missing | No keys; `ether claim` makes a new code. | M | yes: CLI | after V1 |
| SetupTerminal | Recovery key and owner key notes | present | Not on the board; printed (good). | S | no | V1 |
| SetupTerminal | Footnote "No setup page on localhost" | missing | Not printed. | S | yes: CLI | V1 |
| FirstRunWho | Setup sidebar (Who, Model, GitHub, First project) | present | Matches. | S | no | V1 |
| FirstRunWho | "Step 1 of 2 · signed in as X with GitHub · owner" | partial | No sign-in provider. | S | no | V1 |
| FirstRunWho | Title and intro | present | Exact text. | S | no | V1 |
| FirstRunWho | Cards Just me / My team | present | Exact text. | S | no | V1 |
| FirstRunWho | Continue + "Next: connect a model and GitHub" | present | Matches. | S | no | V1 |
| FirstRunWho | Facts This node / Store / Address | present | The path breaks only after a folder. | S | no | V1 |
| FirstRunWho | Claim page before it | present | It says that Ether printed the code when it started, and how to get a new one. | S | no | V1 |
| FirstRunWhoPhone | "Step 1 of 2" top right | present | Above the title. | S | no | V1 |
| FirstRunWhoPhone | Short intro | present | Matches. | S | no | V1 |
| FirstRunWhoPhone | Stacked cards, radio right | present | Matches. | S | no | V1 |
| FirstRunWhoPhone | Footer "Signed in as X ... so you are the owner" | present | "Signed in as X, the owner of this Ether." | S | no | V1 |
| FirstRunWhoPhone | Docked full-width Continue | present | Matches. | S | no | V1 |
| FirstRunWhoPhone | No node / store / address block | present | Matches. | S | no | V1 |
| FirstRunSetup | Title "Finish setting up" + "Three steps ..." | present | "3 steps" or "4 steps" (team mode adds "Add an agent"). | S | no | V1 |
| FirstRunSetup | Step marks: done, now, todo | present | Matches. | S | no | V1 |
| FirstRunSetup | Done model row + Change | present (not in screenshot) | "Change" goes to Settings. | S | no | V1 |
| FirstRunSetup | Model step: GitHub Copilot sign-in first | present (not in screenshot) | Just-me mode; team mode shows the backend tabs, as decided. | S | no | V1 |
| FirstRunSetup | GitHub step text "Ether uses GitHub as you ... via Ether" | present | "So Ether can read your repos and open PRs as you", or "So agents can ..." for a team. | S | no | V1 |
| FirstRunSetup | One-click "Connect with the GitHub App" | missing | A manual form: host, App/Token tabs, App ID, installation, repo, private key (in "Not in V1 yet"). | L | yes: App manifest and user-token flow | after V1 |
| FirstRunSetup | Small link "Use a personal access token instead" | present | A link to the token page; the app form comes first. | S | no | V1 |
| FirstRunSetup | Note "Recommended. The app asks only for the repos you pick" | present | Matches. | S | no | V1 |
| FirstRunSetup | First project, Start off until GitHub is done | present | Start is off, with "Connect a Git host first." | S | no | V1 |
| FirstRunSetup | Later: "Pair another computer", "Add an agent" | present | Matches. | S | no | V1 |
| FirstRunSetup | Cloud storage nudge, "Hide the list" | present | Not on the board; fine. | S | no | V1 |
| FirstRunSetupPhone | "Finish setting up" as the page title | present | One title. | S | no | V1 |
| FirstRunSetupPhone | Short sub | present | "3 steps to your first thread." | S | no | V1 |
| FirstRunSetupPhone | Avatar top right | partial | Avatar top left plus search (common phone top). | S | no | V1 |
| FirstRunSetupPhone | Step rows with marks | present | Matches. | S | no | V1 |
| FirstRunSetupPhone | Full-width "Connect with the GitHub App" + "Use a token instead" | missing | The manual form. | L | yes: as on desktop | after V1 |
| FirstRunSetupPhone | Model tabs | present | One line that scrolls. | S | no | V1 |
| FirstRunSetupPhone | No tab bar during setup | present | No tab bar and no Quick chat. | S | no | V1 |
| FirstRunTokenPhone | Own page with "< Setup" | present | `/setup/token`. | S | no | V1 |
| FirstRunTokenPhone | Title "Use a token" + intro | present | Matches. | S | no | V1 |
| FirstRunTokenPhone | Token field | present | Matches. | S | no | V1 |
| FirstRunTokenPhone | Box "What the token needs" | present | Exact text. | S | no | V1 |
| FirstRunTokenPhone | "The app is the safer choice: its tokens expire and refresh" | present | Matches. | S | no | V1 |
| FirstRunTokenPhone | Link "Connect with the GitHub App instead" | present | Goes back to the app form in the setup. | S | no | V1 |
| FirstRunTokenPhone | Docked "Check and save" | present | Matches. | S | no | V1 |
| Degraded | Banner "The store has not saved for N min" | present | From 1 minute without a save. A member sees how long, and no reason or path (`store_unsaved_ms` on `/me`). | S | yes: a store health field members can read | V1 |
| Degraded | Banner button "Check the store" | present | For an owner; it opens Settings, Nodes and storage. | S | no | V1 |
| Degraded | Work goes on under the banner | present | The offline banner follows this rule. | S | no | V1 |
| Degraded | Composer pills project + agent | partial | Space + model. | S | no | V1 |
| Degraded | Running rows "step 6 of ~9", "CI 3 of 5" | missing | Worker and place only (as on Start). | M | yes: as on Start | V1 |
| Degraded | Recent rows | present | Matches. | S | no | V1 |
| Paused | App frame with sidebar | partial | Cold start: a bare page; it was blank until this slice (see "Bugs seen"). With a cached copy: the app with a banner. | S | no | V1 |
| Paused | Icon, "Ether is paused", text | present | Exact text. | S | no | V1 |
| Paused | "Last node seen: node · N min ago" | present (not in screenshot) | Only with a cached copy. | S | no | V1 |
| Paused | "Runs: 2 paused at their last saved step" | present (not in screenshot) | "N wait at their last saved step"; only with a cache. | S | no | V1 |
| Paused | Rows "While paused" / "This browser" | present | The values wrap. | S | no | V1 |
| Paused | "Try again" + "checks again every 30 s" | present | Refetches every 30 s. | S | no | V1 |
| Paused | Banner on pages from the cached copy | present | Not on the board; good. | S | no | V1 |
| Problems | Header "Inbox · N need you" | present | Matches. | S | no | V1 |
| Problems | Segments Needs you / Problems / All | present | Matches. | S | no | V1 |
| Problems | Card grid, one card per problem, tinted by tone | partial | List and detail pane (the locked Inbox shape). | M | no | after V1 |
| Problems | Card: what happened / what is safe / one main action | present | Each problem says what happened and what is safe, and has one main action. | S | no | V1 |
| Problems | Run failed + "Retry" ("Retry with 8 GB") | present | No memory knob for "with 8 GB". | S | yes for 8 GB: memory per run | V1 (8 GB after V1) |
| Problems | Budget used up + "Raise the budget" / "Wait for 1 Jan" | present | "Raise the budget" opens the agent. No "Wait": the item says that the agent starts again when the budget is raised. | S | no | V1 |
| Problems | GitHub connection expired + "Connect again" | present | "Connect again". Only the person of a personal connection, or the owners for a shared one. | M | yes: detect a failed token refresh | V1 |
| Problems | Model sign-in expired + "Sign in again" | present | "Sign in again", for the person or the owners as above. A refusal is known when a run uses the model. A Pi login that is missing on a node and an Entra connection are not reported. | M | yes: detect an expired login | V1 |
| Problems | Agent suspended + "Resume" | present | "Resume", for the owners. | S | yes: an item on stop | V1 |
| Problems | Blue: waiting for a sandbox (+ "Pair a node") | missing | Not shown. | M | yes: queue position | after V1 |
| Problems | Blue: moved to another node | missing | Resume exists; no item. | M | yes: a handover event | after V1 |
| Problems | Blue: fallback model used + "Open spend" | missing | No fallback backend, no Spend page. | L | yes: fallback routing | after V1 |
| Problems | Tone rules (red stopped, amber blocked, blue info) | present | Red: stopped. Amber: blocked. Blue is for the updates; the three blue kinds of the board are after V1. | S | no | V1 |
| OfflinePhone | Thread nav: back, title, worker | present | State from the copy. | S | no | V1 |
| OfflinePhone | Strip "No connection. Trying again in 8 s." + "Now" | present | One line with a countdown and "Now", and a note below it. | S | no | V1 |
| OfflinePhone | Last agent message from the copy | present | Matches. | S | no | V1 |
| OfflinePhone | Note "Rook keeps working on its node; this phone only lost the connection" | present | In a thread whose agent runs, when the phone itself has no connection. | S | no | V1 |
| OfflinePhone | Queued bubble "Not sent yet · sends when online" | present (not in screenshot) | The outbox, with edit and remove. | S | no | V1 |
| OfflinePhone | Composer stays on | present | Matches. | S | no | V1 |

## Reference board (canvas only)

The Reference board collects patterns from other products (screens of their apps). It is not a target, so only the patterns the locked boards took over are checked.

| Pattern | Status | Note | Size | Server | Split |
|---|---|---|---|---|---|
| N starts a new thread | present | `Root.tsx` | S | no | V1 |
| "/" focuses search | partial | No "/" key; Ctrl+K or Cmd+K opens the command palette (search, pages, New project), as do the search icons | S | no | V1 |
| Inbox keys (E done, H snooze, J/K move) | missing | No Inbox keys | S | no | after V1 |
| Snooze with presets | present | In an hour, Tomorrow | S | no | V1 |
| Updates kept apart from what needs you | present | The Inbox Updates section | S | no | V1 |
| Detail levels | present | Compact, Detailed and Verbose | M | no | V1 |
| Fixed reading widths (760 / 1120 / 1600 px) | partial | The panel uses its own widths; the thread column is narrower than 720 px | S | no | V1 |
| A sponsor person for each agent | missing | No sponsor field | S | yes: sponsor on the agent | after V1 |
