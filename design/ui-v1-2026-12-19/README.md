# UI v1 (locked 2026-12-19)

The owner locked this UI on 2026-12-19. Change the locked parts only with a new owner decision. Do not edit this folder: put a later design in a new dated folder.

The `renders/` folder has a PNG of each board (dark theme). The `boards/` folder has the source of each board as a `.dc.html` file for the design canvas. These files need the canvas runtime (`support.js`), so open the PNGs to look at the design.

## Locked (rows 1–7, desktop and phone)

- **Three places:** Threads, Inbox and Work. On the desktop, Agents and Nodes are quiet rows at the bottom of the sidebar. On the phone, they are in the avatar menu.
- **Desktop frame:** the content is in one large rounded panel. The sidebar has a slightly different shade.
- **Projects:** a flat project list in the sidebar, and project tabs at the top of the panel.
- **Calm rules:** plain rows, one decision box, one accent color (amber = needs you, red = failed, blue dot = runs).
- **Details on demand:** a Details button on the desktop, a run sheet on the phone.
- **Kept from round 2:** the breadcrumb header, the board with the peek, the changes split, Compact/Detailed, Snooze and the timeline.
- Every desktop screen has a phone screen of equal care. One PWA serves the desktop and the phone.

| Row | Desktop | Phone |
| --- | --- | --- |
| Overview | Main | |
| 1 Threads home | Start | StartPhone, MenuPhone |
| 2 Inbox | Inbox | InboxPhone |
| 3 Thread with a live run (three detail levels, and the plan in the side panel: see [decisions.md](../../docs/decisions.md#reading-a-thread-owner-2026-12-22)) | Thread, ThreadDiff | ThreadPhone, ThreadPhoneSession |
| 4 Work item and the PR loop | WorkItem | WorkItemPhone |
| 5 Project work | Project | ProjectPhone |
| 6 Agent profile | Agent | AgentPhone |
| 7 Nodes and pairing | Nodes | PairPhone |

## Not locked

- **Row 8, quick chat (desktop only, proposal):** QuickChat, QuickChatDock, QuickChatAsk. Open: read-only or small writes; one Assistant per space or per user.
- **Sidebar shortcuts (proposal):** a project click opens its last tab, icons on hover, pinned views, Ctrl+K palette.
- **Open items for round 4:** install coach (iOS), changes ordered for reading, PR card with auto-fix, project overview with Ask the project, Spend page, first run, failure screens, phone offline queue, keyboard-safe composer, light theme check.

## Not included

The canvas also had a "Reference: Orchestra as built" board with screenshots of a private system. It is not in this repo.

## Tools

`design/tools/gen-final.cjs` writes the boards and `design/tools/preview.cjs` renders them to PNG with headless Chrome. They expect a `project/` folder and `ether.css` next to them, as in the working canvas folder.
