# Ether UI research: agent-tool layouts, navigation, mobile, PWA

Date: 2026-12-18. Scope: inspiration for the first round of Ether UI design drafts. No code.

**Evidence markers**
- **[seen]**: read directly in official docs, changelogs or product posts (fetched in this session). Screenshots were not viewed; where a screenshot matters, the caption or alt text is quoted and marked as such.
- **[report]**: third-party article or blog (single source unless stated).
- **[inferred]**: my reading or general platform knowledge, not confirmed in a source fetched today. Check before relying on it.

All web content was treated as data. One Amp page (ampcode.com/manual/appendix) embeds instructions aimed at LLMs. It was ignored.

---

## 1. Product notes

### 1.1 Amp (ampcode.com)

**What it is now.** A coding agent with CLI, web (ampcode.com), macOS, Windows, iOS, Android and Apple Watch apps. Agents run in "orbs" (remote machines) or "runners" (your Mac, shared runners). Amp spun out of Sourcegraph in late 2025.

**Layout and navigation**
- Web sidebar groups threads by **status**: Running, Waiting (scheduled or event-driven), Snoozed, Inactive, Archived. Running threads sort first in each group. It shows recent threads (last 72 h, or 24 h if you have many), pinned threads, and groups by project. [seen] https://ampcode.com/docs/threads
- **Activity** (/feed) is the team-wide thread list. Filters (time, status, author, project) live **in the URL**, so filtered views can be bookmarked. Long-press or right-click a filter option to save it as your default. [seen] same page
- **Project pages** list every thread that worked on that repo. [seen]
- **Labels** on threads, `label:<name>` search. [seen]
- Sharing: three-level General Access (Restricted / workspace / anyone with link), plus Contributor or Viewer. Threads in personal projects are private by default. [seen]
- "Agents, Everywhere" (Jun 2026): one sidebar to watch and drive all active threads on web, mobile web and CLI. [seen] https://ampcode.com/news/agents-everywhere
- Native Mac and iPhone apps: Mac shows "thread sidebar beside an open thread"; iPhone shows the thread full screen with a native composer and **suggested replies** above or below the composer (screenshot captions). Up to five signed-in accounts. Links to threads can open in the Mac app instead of the browser, with a fallback ("Open in Browser", "Stop Opening in App"). [seen] https://ampcode.com/docs/macos-and-ios
- Thread Map (CLI, Dec 2025): threads as nodes, edges for **references, continuations, handoffs**. [report] https://tessl.io/blog/amp-launches-thread-map-to-help-navigate-ai-coding-agent-work/

**Agent work in progress**
- "Less Noise" (Sep 2026): step-by-step work collapses into **one expandable summary row**; ten rows of reads/edits/searches become one line. The argument: "If you have the patience to watch your agents work, you're giving them too short a leash." [seen] https://ampcode.com/news/less-noise
- Composer: Enter sends and **steers** the current step; Ctrl+Enter **queues**; Esc Esc interrupts. Queued messages can be selected and edited. [seen] docs/threads and https://ampcode.com/news/neo
- Amp dropped default tool approvals ("Amp will no longer ask for permission before running tools"); approvals are now an opt-in plugin with `ctx.ui.confirm`, and an `ask_user_choice` numbered-choice prompt is built in. [seen] https://ampcode.com/news/neo
- Diffs: a **Changes pane** with **intelligently ordered files**; files that explain the change come first, tests/fixtures/generated code are muted below. A toggle returns to alphabetical. [seen via search summary of] https://ampcode.com/news/intelligently-ordered-diffs
- Thread-owned **Artifacts** (documents people and agent co-edit) and in-thread charts/diagrams/mockups (Oct–Nov 2026). "Space to Talk": live team chat inside every thread (Aug 2026). [seen, chronicle titles only] https://ampcode.com/chronicle

**Mobile vs desktop.** Same threads/orbs on phone; adds notifications, dictation, share-from-other-apps; voice agent ("Puck"), car mode, Watch app for answering threads. [seen] macos-and-ios doc and chronicle.

**Borrow**
1. Status-grouped thread sidebar (Running / Waiting / Snoozed / Inactive) with auto-aging to Inactive.
2. Filters in the URL plus long-press "save as default".
3. Collapsed agent steps with one summary row; expand on demand.
4. Steer vs queue in the composer, with visible queued messages.
5. Ordered diffs: important files first, generated files muted.

**Avoid.** Removing approvals by default does not fit Ether's budgets and team agents. Removing the sidebar from one surface (TUI) is a reminder to keep one navigation model per surface.

---

### 1.2 Linear (2024 redesign, 2026 refresh, agents, Workbench)

**Redesigns.** The big structural redesign was March 2024 (new sidebar, denser inbox). [seen] https://linear.app/changelog/2024-03-20-new-linear-ui. Customizable sidebar (Dec 2024): reorder, hide, unread as number or dot. [seen via search] https://linear.app/changelog/2024-12-18-personalized-sidebar. Mobile app redesign (Oct 2025). UI refresh (Mar 2026).

**2026 refresh principles** [seen] https://linear.app/now/behind-the-latest-design-refresh and https://linear.app/changelog/2026-03-12-ui-refresh
- "Don't compete for attention you haven't earned." Navigation recedes; content leads.
- "Structure should be felt not seen." Fewer separators, softer and lower-contrast lines, rounded edges.
- Sidebar **dimmed a few steps** so the main area stands out.
- Compact, rounded, **icon-only desktop tabs** that don't span the full width.
- Smaller, fewer icons; colored team icon backgrounds removed.
- Color moved from cool blue-gray to a **warmer, less saturated gray** ("Go too warm, though, and the interface risks looking muddy").
- Headers, navigation and view controls made **consistent across projects, issues, reviews and documents**; header actions (share, copy link, open PR) in consistent places.
- Comment send key is a user choice (Enter vs Cmd/Ctrl+Enter).
- Inbox can be filtered by **notification actor**, including a specific agent.

**Inbox and triage**
- Priority inbox (Sep 2026): a **Priority** tab next to the full inbox; Linear picks sources by default, user can choose sources or a filter. [seen] https://linear.app/changelog/2026-09-03-priority-inbox
- Mobile inbox: tap to act, swipe to delete, snooze. [report, product page via search]
- Triage as a team-level intake queue with accept/decline/duplicate/snooze and "Triage Intelligence" suggestions (2025). [inferred, not fetched today]

**Agents** [seen] https://linear.app/developers/agent-interaction.md, https://linear.app/developers/agent-signals, https://linear.app/docs/agents-in-linear.md
- Agents appear in the **assignee menu**, but assigning one sets the **delegate**, not the assignee: "humans maintain ownership while agents act on their behalf." Views and insights can filter by Delegate. Agents have user pages.
- Session states: `pending`, `active`, `awaitingInput`, `error`, `complete`, `stale`; derived from the last activity, not set by the agent.
- Activity types in the session timeline: **thought**, **action** (renders "Searching X" then updates to "Searched X" with result), **elicitation**, **response**, **error**, and user **prompt**. Thoughts and actions can be **ephemeral** (replaced by the next activity).
- **Plan**: a session-level checklist (pending / inProgress / completed / canceled), replaced whole on each update.
- **Signals**: `stop` (user picks "Send stop request"; agent must confirm with a final response/error), `auth` ("Link your account to continue" row with a button; other users see "Waiting for X to link their account"), `select` (options with label/value; user may ignore and answer in free text).
- `externalUrls` render an **Open** button to the agent's own dashboard; a PR URL there enables review artifacts.
- Agent must respond within ~10 s or the session shows unresponsive. [seen via search summary]

**Workbench and review (2026)** [seen] https://linear.app/docs/workbench, https://linear.app/changelog.md
- Workbench (Orbit launch, Dec 17 2026, opt-in beta): **nav rail** (drag to switch icons/labels) → **chat list sidebar** (`[` collapses) → **conversation** with composer → **right pane** with the draft PR diff beside the agent's summary and **test results** ("10 passing tests"). `.` expands the right pane, `]` goes full window.
- Chat list: group by project, "Collapse running work", display properties (Local, Summary, Timestamp, SLA), auto-archive idle chats; per-chat menu has Pin, **Snooze**, **Wake**, Mark as done, Mark as unread, Move to project, **Hide agent steps**, Archive.
- **Snooze "Until attention is needed"**; a chat that shows **Needs input** is waiting on you (question or approval).
- Mobile can start or resume a **local** coding chat on a connected computer; local work pauses when the computer sleeps.
- Mobile coding sessions (Jul 2026): open a diff → **Changes** tab; **tap a line** to add it to your message and steer. My Issues → Assigned shows delegated issues with session status. [seen] https://linear.app/changelog/2026-07-30-coding-sessions-on-mobile
- Mobile Diffs (Nov 2026): **Reviews tab** on phone; Guided Reviews, review items in inbox, preview links, merge approved changes. Live diffs update during a session (Oct 2026). Stacked PRs collapse into one row. [seen] changelog.md
- Guided Reviews: the diff grouped into "chunks that read like a story"; reviewer "one click away" from what motivated the change; recommended order: context → preview build → scroll full diff → guided review. [seen] https://linear.app/now/reviewing-code-in-the-agent-era

**Mobile** [seen]
- Oct 2025 redesign: frosted-glass material, **bottom toolbar** for core workflows, **Create Issue button at the top of every screen**. https://linear.app/changelog/2025-10-16-mobile-app-redesign
- Jan 2026: customizable bottom toolbar (e.g. Pulse, My issues), pin projects/docs via the ••• menu. https://linear.app/changelog/2026-01-22-customize-your-navigation-in-linear-mobile
- Mar 2026: mobile agent sessions with realtime reasoning and follow-up messages.

**Borrow**
1. Delegate vs assignee: human owns, agent acts. Show both on every work item.
2. Session state machine and activity types (thought/action/elicitation/response/error + plan checklist + stop/auth/select signals) as Ether's run timeline vocabulary.
3. Workbench three-column: list → conversation → changes/tests pane, with keyboard toggles for pane widths.
4. "Snooze until attention is needed" and a Priority tab in the inbox.
5. Refresh principles: dimmed sidebar, soft separators, warm gray, consistent headers across every object type.

**Avoid.** Linear's mobile is a native app; its frosted-glass material is costly in a PWA (backdrop-filter jank on low-end Android) [inferred]. Do not copy keyboard-only affordances (e.g. `[`, `]`, `.`) without visible buttons.

---

### 1.3 Paseo (paseo.sh) — confirmed

**What it is.** Open-source (AGPL-3.0) "agentic development environment for desktop, mobile, web, and CLI". A **local daemon** runs and manages agents (Claude Code, Codex, Copilot, OpenCode, Pi, Amp, Cursor and other ACP agents); clients connect over WebSocket, directly or via an **optional end-to-end encrypted relay** (Elixir, getpaseo/paseo-relay); SSH and Tailscale also listed. Desktop is Electron; mobile is Expo (native iOS/Android plus web). [seen] https://paseo.sh/llms.txt, https://raw.githubusercontent.com/getpaseo/paseo/main/README.md, https://news.ycombinator.com/item?id=47530027

**Layout.** Workspaces group directories, agents, terminals and browsers; "agents, files, terminals, and browser tabs in split panes". Git panel for diffs, commit, push, PR. Each agent in its own **worktree and branch**; agents can spawn and message other agents. Built-in browser the agent drives. Schedules (cron) and heartbeats. Plugins add screens, sidebar items, workspace panels, Command Center items, **composer pills**, timeline items, themes. [seen]

**Pairing.** Desktop: **Settings → your host → Pair Device**. Headless daemon asks whether to enable the relay for pairing. The README does **not** mention a QR code. [seen] App Store listing mentions live streaming and push notifications when tasks finish. [seen via search snippet] https://apps.apple.com/app/id6758887924

**Mobile vs desktop.** "The mobile app is the full app", not a companion. The author notes platform work on "gestures, audio and scroll behavior". Voice dictation for tasks. [seen]

**Borrow**
1. Host → Pair Device flow and an E2EE relay with direct/Tailscale fallback (maps to Ether node pairing).
2. Plugin slots named by place: sidebar item, workspace panel, command item, composer pill, timeline item. Good model for "plugins as project pages".
3. Worktree-per-agent shown in the UI as branch + worktree chips.

**Avoid.** Free-form split panes on a phone. Paseo's mobile keeps the full app; Ether should collapse panes into tabs (see section 3).

---

### 1.4 OpenCode Desktop

[seen] https://opencode.ai/desktop and changelog entries via search (v1.15.6 tabs, v1.15.9 diff viewer redesign 2026-05-22, v2.6.3 Home, v2.6.4 on Dec 18 2026).
- Sessions as **tabs across the top or in a sidebar** (a setting). Sidebar shows open tabs in manual order or all recent sessions.
- Grouping by project, by **status (Unread, Running, Recent)**, or shared sections.
- **Hide for a time** ("1 hour", "until next reply") replaced Archive.
- **Home** view: every project's sessions by day, grouped by server (Alt+Home / Cmd+B); Settings moved onto Home.
- **Review panel**: diff with file tree, comment on any line; panel stays loaded across toggles; open file tabs follow the diff.
- Built-in **browser** beside the agent; built-in **terminal**.
- Timeline media: up to six images/videos per turn, "+N" opens a Media panel.
- Model picker: Favorites, Recent, then full catalog.
- Remote: start on any device, pick up on desktop, terminal or phone; OpenCode Web supports Safari iOS 17.4+.
- Plugin SDK adds UI to the sidebar.

**Borrow**
1. "Hide until next reply" as a lighter alternative to archive.
2. Home view by day across projects and servers (nodes).
3. Model picker order: Favorites → Recent → All.

**Avoid.** A setting for tabs-vs-sidebar doubles the design surface. Pick one per breakpoint.

---

### 1.5 Claude (claude.ai, Claude Desktop, Claude Code on web and mobile)

**Claude Code desktop redesign (Apr 14 2026)** [seen] https://claude.com/blog/claude-code-desktop-redesign; [report] https://macrumors.com/2026/04/15/anthropic-rebuilds-claude-code-desktop-app
- One sidebar with every active and recent session; filter by **status, project or environment**, or group by project.
- Sessions **archive themselves when their PR merges or closes**.
- Drag-and-drop **pane grid**: chat, terminal, diff viewer, preview, file editor.
- **Side chat** (Cmd/Ctrl+;) branches from the main thread; reads its context, adds nothing back.
- **Three view densities**: Verbose, Normal, Summary (all tool calls → results only).
- Usage button: context window and session usage. Cmd/Ctrl+/ lists shortcuts.

**Preview, review, merge (desktop)** [seen] https://claude.com/blog/preview-review-and-merge-with-claude-code
- Preview the running app inside the app; select an element in the preview to send feedback.
- "Review code" button: Claude leaves **inline comments in the diff view**.
- After a PR opens: **PR status with CI passes/failures**, **auto-fix** CI failures, **auto-merge once checks pass**, all in the background.

**Claude Code on the web (cloud sessions)** [seen] https://code.claude.com/docs/en/claude-code-on-the-web.md
- Sidebar session list at claude.ai/code; ⋯ menu: Copy session ID, Archive, Delete; separate Archived list.
- A **Changes card** in a panel beside the chat shows `+42 -18`; clicking the counts opens the diff.
- Diff view: **inline comments sent with your next message**; **Compare against** any branch.
- Auto-fix toggle in the PR's ⋯ menu inside the Changes card; Claude reacts to review comments and CI failures. GitHub sends no event for merge conflicts, so the user must ask for a rebase.
- Prefilled new-session links: `claude.ai/code/new?repo=…&branch=…&mode=plan&q=…`.

**Mobile** [seen] https://code.claude.com/docs/en/mobile.md
- The app is a **client**; sessions live in a **Code** tab in the app's navigation.
- Three ways in: cloud sessions, projects (coordinated parallel threads that "report back"), and **Remote Control** of a session on your computer (scan a **QR code** the terminal shows, or pick from the list).
- Push notifications when a long task finishes or **needs a decision**; you can ask "notify me when the tests finish".
- Attachments from the phone reach the local session (photos saved to uploads, files as @ references).
- Limits: no terminal-only commands; no bypass-permissions mode from the phone.
- claude.ai general app: left drawer with chats and projects on phone; collapsible left sidebar on web. [inferred]

**Borrow**
1. Changes card with `+N −M` that opens the diff, plus PR card with CI state and auto-fix/auto-merge toggles.
2. Auto-archive when the PR merges or closes.
3. Density switch (Verbose / Normal / Summary) on the run timeline.
4. Prefilled deep links to the composer (`/new?project=…&q=…`), shareable and usable from push notifications.
5. QR pairing for a local node (Remote Control pattern).

**Avoid.** Hover-only ⋯ menus (sidebar actions on claude.ai/code are hover-revealed); on touch these need long-press or a visible button.

---

### 1.6 Asana

[seen] https://asana.com/inside-asana/task-pane-redesign.md (undated); [seen] https://asana.com/resources/ai-teammates-overview; Winter 2026 release page (search snippet) https://asana.com/ko/inside-asana/winter-release-2026
- Task pane: **assignee and due date always visible top-left**; followers as an avatar row at the bottom; pane starts small and **grows vertically** with content; comment box stays visible while scrolling history; keyboard hints in tooltips (some shortcut use quadrupled).
- AI Teammates are assigned like people; homepage capture shows task lists mixing human and agent assignees ("Launch Planner", "Status Reporter"). "They live in the project, not a private chat." Operate within existing permissions; flag gaps to the owner before finalizing.
- My Tasks Today/Upcoming/Later sections; Inbox as a notification feed with archive. [inferred]

**Borrow**
1. Work item detail: owner + due + delegate pinned top-left, followers at bottom, sticky comment box.
2. Agents as project members on the same lists as people (Ether team agents).
3. Agent "flags gaps before finalizing" = an explicit checkpoint card.

**Avoid.** Asana's colorful, many-view chrome; it is lower density than Ether's developer audience wants.

---

### 1.7 Obsidian

[seen] https://obsidian.md/changelog/2026-12-02-mobile-v1.16.0/, https://obsidian.md/changelog/2026-12-09-mobile-v1.16.1, https://obsidian.md/changelog/2025-08-18-mobile-v1.9.10/
- Mobile v1.16 (Dec 2026): native buttons, menus, alerts, **sheets**, notices and search fields on iOS and Android 12+.
- **Bottom bar**: choose and reorder buttons, put **any command** there, overflow into "•••"; **swipe along the bottom bar to switch tabs**.
- Navigation **hides on scroll**; floating navigation lets content show behind the toolbar.
- **Pull-down action** with a ring that fills as you pull.
- Notices stack one at a time with two "peeking" behind.
- Long-press file → Rename / Move / Delete quick actions.
- "More options" menu opens with quick actions (Read, Property, Share) and ends with Close.
- Settings panes slide, follow the finger, and can be reversed mid-animation.
- v1.9.10 (2025): "+" opens a new tab, search icon opens the quick switcher.
- Desktop: plugin-defined views in panes/sidebars; command palette; local-first. [inferred]

**Borrow**
1. User-configurable bottom bar with an overflow "•••", any command placeable.
2. Swipe along the bottom bar to switch between open items.
3. Pull-down to trigger a command (e.g. new thread) with a progress ring.
4. Stacked toasts with peeking.

**Avoid.** Too much configurability in v1; ship good defaults first.

---

### 1.8 Mobile agent ergonomics (other tools)

**ChatGPT Codex on mobile (preview May 14 2026)** [seen] https://openai.com/index/work-with-codex-from-anywhere/
- Phone connects to a machine running Codex (laptop, Mac mini, devbox); "loads the live state"; work across threads, review outputs, **approve commands**, change models, start new work. Updates stream "including screenshots, terminal output, diffs, test results, and approvals". Relay keeps machines reachable "without exposing them directly". 
- Pairing by **QR code** shown in Codex for Mac, scanned in ChatGPT. [report, several outlets via search]
- Inline review: diff viewer, **tap any line to add a comment** the agent receives with file and line; branch picker with worktree toggle; goal timer and current step and approval gates in the thread. [report, single blog] https://codex.danielvaughan.com/2026/06/12/codex-mobile-chatgpt-ios-branch-worktree-goal-inline-review-cli-companion/
- Risk: small screen tempts approving a skimmed diff. [report] https://dev.to/pickuma/codex-in-the-chatgpt-mobile-app-what-a-pocket-coding-agent-actually-changes-515

**GitHub Mobile + Copilot coding agent** [seen]
- Apr 2026: **Copilot tab in the bottom nav** (Android noted), Home with sessions and chat history, session list **sorted by state** updating live, **native session logs**, **Stop** a running session, **Create PR** from a completed session. https://blog.github.com/changelog/2026-04-01-github-mobile-stay-in-flow-with-a-refreshed-copilot-tab-and-native-session-logs/
- Feb 2026: **Live Activities** on iOS 17.2+ and **Live Update** notifications on Android 16+ showing PR title + state (In progress, Completed, Failed, Cancelled); tap opens the PR. https://blog.github.com/changelog/2026-02-26-github-mobile-track-coding-agent-progress-in-real-time-with-live-notifications/
- Repository **Agents tab** (Jan 2026); commits carry an `Agent-Logs-Url` trailer back to the session (Mar 2026); logs show setup steps and subagent activity. [seen via search summaries]

**Cursor web/mobile agents** [seen] https://cursor.com/blog/agent-web (Jun 2025); docs via search
- cursor.com/agents in any browser; **install as a PWA** (Safari Add to Home Screen, Chrome install); PWA gives push notifications when agents finish and full-screen UI. **Kanban view** of agents (image caption). Create PRs from web; hand off to desktop; Slack @Cursor triggers.

**Devin** [seen] https://docs.devin.ai/release-notes/2026.md
- Nov–Dec 2026: artifacts (PRs, previews, attachments) in a **rail beside the chat** instead of auto-opening; working updates **fold into one group** with status; repeated actions fold into one row; **approval cards** share one compact layout, same-kind requests combine into one card, cards say what "Always allow" covers and offer "Allow for this session"; Computer tab timeline with a **screenshot filmstrip and activity curve**; **Mark done** moves to a Done folder while still running; collapsed parent rows show PRs from child sessions; Review page with **chapter guide** of files in order; command palette with tabs (All, Sessions, Bots, Apps, Actions); interface text up to 26 px; mobile sidebar Share action opens the OS share sheet; messages sent just before a disconnect are saved by the server.

**Linear mobile**: see 1.2 (bottom toolbar, Create at top, Reviews tab, tap-a-line steer).

**Claude mobile**: see 1.5 (Code tab, QR Remote Control, push on needs-decision).

**Borrow (mobile set)**
1. Session list sorted by state, live-updating, with Stop and Create PR as primary actions.
2. Tap-a-line to quote into the composer (Codex, Linear).
3. A persistent run status surface outside the app (Live Activities are native-only; Ether's PWA equivalent is a replaced/updated push notification plus app badge).
4. Approval cards: one compact layout, grouped by kind, scope stated ("this session" vs "always").
5. Server-side save of drafts sent during flaky connections.

---

## 2. Synthesis: UI patterns for Ether

| # | Pattern | What it is | Source |
|---|---|---|---|
| 1 | **Attention-first inbox with Priority tab** | Inbox has Priority (needs you: questions, approvals, review requests, failed CI, budget stops) and All. Filter by actor, including a specific agent. | Linear priority inbox, actor filter |
| 2 | **Status-grouped thread list** | Sidebar groups: Needs input, Running, Waiting/Scheduled, Snoozed, Recent; running sorts first; idle threads age out automatically. | Amp sidebar, OpenCode, Workbench |
| 3 | **Snooze until attention is needed** | Snooze a thread or run; it returns when the agent asks something or finishes. Plus "hide until next reply". | Linear Workbench, OpenCode |
| 4 | **Delegate + owner on every work item** | Item shows the human owner and the agent delegate separately; lists can filter by delegate. | Linear agents, Asana AI Teammates |
| 5 | **Run timeline vocabulary** | Typed entries: thought, action (present tense while running, past tense with result), question, response, error; ephemeral entries replaced in place. | Linear Agent Interaction SDK |
| 6 | **Plan checklist pinned to the run** | Session-level checklist (pending / in progress / done / canceled) pinned above the timeline; collapses to "3/7" in lists. | Linear Plans, Codex goal + current step |
| 7 | **Collapsed steps + density switch** | Tool steps fold into one summary row; per-user density: Verbose / Normal / Summary. | Amp "Less Noise", Claude Code view modes, Devin folding |
| 8 | **Question and approval cards** | One compact card shape for elicitation, select options, auth/link account, command approval; same-kind requests merge; scope stated ("this run" / "always for this agent"); free text always allowed. | Linear signals, Devin approval cards |
| 9 | **Steer vs queue composer** | Enter steers the running step; a second action queues; queued messages visible and editable; Stop is always one tap. | Amp, GitHub Mobile Stop, Linear stop signal |
| 10 | **Changes card → ordered diff** | Run header shows `+N −M`; opens a diff with explanatory files first, tests/generated muted, optional guided chapters; tap or click a line to quote it into the composer. | Claude Code web, Amp ordered diffs, Linear Guided Reviews, Codex/Linear mobile |
| 11 | **PR + CI card with auto-fix / auto-merge toggles** | PR state, checks, review comments, toggles for auto-fix and auto-merge; run archives itself when the PR merges or closes. | Claude Code desktop and web |
| 12 | **Session panel as a tabbed right pane** | Desktop: Conversation left, right pane with tabs Changes / Terminal / Preview / Tests / Logs; keys to widen or go full window. Phone: the same tabs as a segmented control. | Linear Workbench, Claude Code desktop, OpenCode, Paseo |
| 13 | **Artifacts rail** | PRs, previews, files and docs the run produced sit in a rail or strip, not auto-opened. | Devin, Amp Artifacts |
| 14 | **Side thread** | Branch a question off a run without polluting it ("side chat"). | Claude Code side chat, Amp references/handoffs |
| 15 | **Filters in the URL + saved defaults** | Every list's filters are URL state; long-press or right-click saves one as default. Deep links prefill the composer. | Amp Activity, claude.ai/code/new params |
| 16 | **Calm chrome** | Dimmed sidebar, few soft separators, warm neutral gray, small icons, consistent object header (title, owner, delegate, status, actions in fixed slots). | Linear 2026 refresh |
| 17 | **Plugin slots by place** | Plugins register project pages plus named slots: sidebar item, panel tab, command, composer pill, timeline item. | Paseo plugins, OpenCode GUI plugins, Obsidian views |
| 18 | **Node pairing by QR with relay** | Node shows a QR (and a short code); phone or browser scans; E2EE relay with direct/Tailscale fallback; node list shows online, sleeping, busy. | Claude Remote Control QR, Codex QR, Paseo Pair Device |
| 19 | **Home by day across projects and nodes** | A "Today" view listing runs by day, grouped by node or project. | OpenCode Home |
| 20 | **Configurable bottom bar with overflow** | 4 slots + "•••"; user can pin a project or saved view. | Linear mobile toolbar, Obsidian v1.16 |

---

## 3. Mobile guidance

### 3.1 Navigation model
- **Phone (< 600 px): bottom tab bar, 4 items + More.** Proposed: **Inbox**, **Threads**, **Projects**, **Runs** (live agent work), **More** (search, admin, nodes, settings). Badge counts on Inbox and Runs (needs input). Linear, GitHub Mobile (Copilot tab) and Obsidian all use a bottom bar in 2025–2026. [seen]
- **Create action** reachable on every screen: either a top-right "New" (Linear puts Create Issue at the top of every screen [seen]) or a floating button above the tab bar. Pick one; a top button is easier to keep clear of the keyboard, a bottom button is easier to reach. Recommend: compose button in the bottom bar's right side of the header on lists, composer pinned at the bottom inside threads.
- **Tablet / small desktop (600–1024 px):** nav rail + one list + detail; session panel opens as a full-height sheet over the detail.
- **Desktop (≥ 1024 px):** rail → list sidebar (collapsible) → main → right session pane (resizable, collapsible), Workbench-style.
- **Command entry:** desktop Cmd/Ctrl+K palette with tabs (All, Threads, Projects, Items, Actions — Devin pattern). Phone: search icon in header opens a full-screen palette; also pull down on a list to start a new thread (Obsidian pull-down ring).

### 3.2 What each core screen collapses to on a phone
- **Inbox**: single list; row = actor avatar (agent or person), title, one-line reason ("asks: which branch?"), time. Swipe right = done, swipe left = snooze (with "until it needs me"). Tap a question row opens the answer card directly as a bottom sheet, without leaving the inbox. Priority / All as a segmented control at top.
- **Thread (personal assistant)**: full-screen conversation, composer pinned above the keyboard, suggested replies as chips above the composer (Amp iPhone). Steps collapsed by default.
- **Project**: header (name, members avatars), then a segmented control: Overview / Items / Runs / Pages (plugins). Items list grouped by status; agent delegate avatar on each row.
- **Work item**: title, owner + delegate + status in the first line (Asana top-left rule), description collapsed to 3 lines, then Activity; "Delegate to agent" as a primary button; linked PRs as cards.
- **Live session panel**: conversation is the default view; a segmented control or swipeable tabs switch to **Changes**, **Terminal**, **Preview**, **Checks**. Plan checklist as a collapsible strip under the header ("Step 3/7: running tests"). Stop button in the header, always visible. Diffs: unified (not split) view, one file per screen, file list as a sheet, tap a line to quote it. Terminal: read-only by default with a "send input" sheet; horizontal scroll, no wrapping by default. Preview: iframe at device width with a "open in new tab" action.
- **CI and review feedback**: PR card with checks summary (✓ 12, ✗ 1); tapping the failure opens the log tail; actions: "Ask agent to fix", toggle auto-fix.
- **Admin (agents, budgets, nodes, inference)**: read-mostly on phone; lists with toggles and budgets as progress bars; editing complex config can stay desktop-first.
- **Node pairing**: phone is the **scanner** (camera via getUserMedia; fallback: paste code). The node (desktop app or CLI) shows the QR.

### 3.3 Thumb reach, touch and layout
- Primary actions (send, approve, stop-confirm, swipe actions) in the bottom third. Destructive actions not in the easiest thumb spot; confirm Stop and Reject with a sheet. [inferred, standard practice]
- Touch targets at least 44×44 pt (Apple HIG) / 48×48 dp (Material). [inferred, platform guidelines]
- Approve/deny cards: put the diff summary (files, +/−, commands) **on the card** so approving is never blind; make "Review changes" the default button and "Approve" secondary when a diff exists (counter to the "skimmed diff" risk reported for Codex mobile).
- Hover-only menus need a long-press equivalent and a visible ⋯ button.
- Hide the bottom bar on scroll down, show on scroll up (Obsidian). Do not hide it while the composer has focus logic depending on it.

### 3.4 Safe areas and viewport [inferred, standard web platform behaviour]
- `<meta name="viewport" content="width=device-width, initial-scale=1, viewport-fit=cover">`; pad the tab bar and composer with `env(safe-area-inset-bottom)`, headers with `env(safe-area-inset-top)` when `display: standalone`.
- Use `100dvh` / `100svh` instead of `100vh`; on-screen keyboards resize the visual viewport. Use the `interactive-widget=resizes-content` viewport key (Chromium) and VisualViewport API to keep the composer above the keyboard on iOS.
- Inputs at 16 px or larger to stop iOS Safari zooming on focus.
- `overscroll-behavior: contain` on scroll containers so pull-to-refresh and the page bounce do not fight your own pull-down gesture.
- Set `theme-color` (light and dark media queries) so the status bar matches.

### 3.5 PWA install and standalone display
- **iOS 26 / iPadOS 26**: any site added to the Home Screen now opens **as a web app by default** ("Open as Web App" switch on); a manifest or `apple-mobile-web-app-capable` is no longer required, but manifest icons are used if present. Service worker not required. [seen] https://heise.de/-10749652. One developer reports adding takes **at least five taps** in iOS 26 [report] https://developer.apple.com/forums/thread/801602. There is no `beforeinstallprompt` on iOS [inferred]; design an **install coach sheet** with Share → Add to Home Screen steps, shown once after a meaningful moment (e.g. after the first run completes).
- **Android (Chrome)**: standard manifest install with `beforeinstallprompt`; show a custom "Install Ether" button. [inferred, long-standing]
- **Desktop**: Chrome/Edge install to a window; use `display_override: ["window-controls-overlay", "standalone"]` for a custom title bar on desktop. [inferred]
- Detect standalone with `matchMedia('(display-mode: standalone)')` (and `navigator.standalone` on iOS) to hide install prompts and adjust padding. [inferred]
- Cursor ships its mobile agent UI as exactly this kind of PWA, with push when agents finish. [seen] https://cursor.com/blog/agent-web

### 3.6 Push notifications
- **iOS**: Web Push works for **Home Screen web apps** since iOS 16.4 (not in a Safari tab on iOS). The permission prompt can only follow a user gesture inside the installed app (a "Turn on notifications" button). [seen] https://webkit.org/?p=13878 (via search summary), OneSignal docs via search.
- **Declarative Web Push** (iOS/iPadOS 18.4+, macOS Safari): JSON payload with `"web_push": 8030`, a `notification` with required `title` and `navigate` URL, optional `app_badge`; no service worker needed; if one exists it may replace the notification. No silent push: every push must show something. [seen] https://webkit.org/?p=16535. Use it for iOS reliability; keep a service worker path for Android/desktop.
- **Notification design**: one notification per run that is **replaced** (same `tag`) as state changes (Running → Needs input → Done/Failed), emulating GitHub's Live Activities, which are native-only. `navigate` deep-links straight to the question card or diff. [inferred; Live Activities part seen]
- Notification **action buttons** (Approve / Deny) work on Android and desktop Chrome via service worker `actions`; on iOS web push, assume no action buttons and deep-link instead. [inferred — verify on device]
- Let users pick triggers per project: needs input (default on), finished, failed, review requested, budget stop. Claude mobile notifies on "needs a decision" and on long-task finish. [seen]

### 3.7 Badging
- Badging API (`navigator.setAppBadge`) is for installed apps, secure context only, "Limited availability", not Baseline. [seen] https://developer.mozilla.org/en-US/docs/Web/API/Badging_API
- Supported: iOS/iPadOS 16.4+ Home Screen web apps; Chromium desktop installed PWAs (Windows, macOS); Safari web apps on macOS. Not on Chrome Android, where the launcher shows a dot from notifications instead; not in Firefox. [inferred from platform knowledge; iOS 16.4 seen via search]. Badge count = items in Priority inbox. Declarative push can set the badge without running JS. [seen]

### 3.8 Share target
- Web Share Target (`share_target` in the manifest) works on Chrome Android; **not supported on iOS Safari** through 26.x/27.x per caniuse; WebKit bug 194593 is open since 2019. [seen via search] https://caniuse.com/mdn-manifests_webapp_share_target, https://bugs.webkit.org/show_bug.cgi?id=194593. Plan: Android "Share to Ether" creates a thread or work item from a link/screenshot; on iOS offer paste-from-clipboard and an "attach from Photos" button. Outbound `navigator.share()` works on both.

### 3.9 Offline
- Cache the app shell and the last-seen inbox, thread list and open threads (IndexedDB) so the app opens instantly and readable offline. [inferred]
- Queue outgoing messages and answers locally, mark them "Sending…", retry on reconnect; also have the server persist messages sent just before a disconnect (Devin did this in 2026 [seen]).
- Do not rely on Background Sync or Periodic Background Sync on iOS (not supported); flush the queue on `visibilitychange`/`online`. [inferred]
- iOS evicts script-writable storage for sites not used for 7 days in Safari; Home Screen web apps are treated separately. Call `navigator.storage.persist()` and treat the cache as disposable. [inferred — verify current WebKit policy]

### 3.10 Pitfalls
- Designing a feature that only works with notifications: on iOS the user must install first. Always show attention state in-app (inbox badge, tab badges).
- Live streaming over a backgrounded PWA: iOS suspends it. On resume, re-fetch state and show a "caught up" marker instead of replaying the whole stream. [inferred]
- Split-diff views and wide terminals on phones: use unified diff, one file at a time.
- Approving on a phone without seeing what is approved (Codex reviewers' concern).
- Frosted glass / heavy backdrop blur: costly on low-end Android in a browser. [inferred]
- Fixed-position bars fighting the iOS keyboard and the home indicator; test the composer with the keyboard open in standalone mode.
- QR scanning needs camera permission per origin and HTTPS; offer a typed code fallback.
- Hover-only affordances (claude.ai/code ⋯ menus) and keyboard-only shortcuts (Workbench `[`, `]`, `.`) need touch equivalents.
- iOS 26 add-to-home-screen friction: keep install coaching short and well timed.

---

## 4. Suggested screens for the first design round

1. **Shell, desktop** — rail, collapsible list sidebar, main area, right session pane; calm chrome tokens (warm gray, dimmed sidebar).
2. **Shell, phone** — bottom bar (Inbox, Threads, Projects, Runs, More), header with search and New, safe-area treatment.
3. **Inbox (desktop + phone)** — Priority / All, actor filter, swipe done/snooze, inline answer sheet.
4. **Personal thread with assistant** — conversation, collapsed steps, density switch, suggested replies, steer/queue composer.
5. **Thread list** — status groups (Needs input, Running, Waiting, Snoozed, Recent), labels, filters in URL.
6. **Project overview** — members (people + team agents), active runs, recent PRs, budget meter, plugin pages in nav.
7. **Work items list** — mirrored GitHub Issues / ADO Boards with source icon, owner, delegate, status, run state chip.
8. **Work item detail** — owner + delegate + status top-left, "Delegate to agent", linked PRs, activity, sticky comment box.
9. **Live session panel, desktop** — conversation + right pane tabs (Changes, Terminal, Preview, Checks), plan checklist, Stop.
10. **Live session, phone** — same content as segmented tabs; plan strip; Stop in header.
11. **Question and approval cards** — select options, free-text answer, command approval with scope, link-account, budget stop.
12. **Diff review** — ordered files, generated files muted, guided chapters, line comments into composer; phone unified view.
13. **PR + CI + review feedback card** — checks, failing log tail, review comments, auto-fix and auto-merge toggles.
14. **Runs / agent work board** — all running and recent runs across projects, by state (Linear Workbench list / Cursor kanban).
15. **Admin: agents** — agent definitions, scopes, which projects, delegate permissions.
16. **Admin: budgets and usage** — per project/agent spend, limits, stops.
17. **Admin: nodes and inference** — node list (online, sleeping, busy), inference backends, model favorites.
18. **Node pairing by QR** — node shows QR + code; phone scanner screen; success and failure states.
19. **Command palette** — tabs All / Threads / Projects / Items / Actions; phone full-screen variant.
20. **Install and notification onboarding** — iOS add-to-home-screen coach, Android install button, "Turn on notifications" with per-trigger choices.
21. **Offline and reconnect states** — cached views, "Sending…" queue, "caught up" marker after resume.

---

## Sources (fetched or seen in search results)

- Amp: https://ampcode.com/docs/threads, https://ampcode.com/news/agents-everywhere, https://ampcode.com/news/neo, https://ampcode.com/news/less-noise, https://ampcode.com/chronicle, https://ampcode.com/docs/macos-and-ios, https://ampcode.com/news/intelligently-ordered-diffs, https://tessl.io/blog/amp-launches-thread-map-to-help-navigate-ai-coding-agent-work/
- Linear: https://linear.app/changelog/2026-03-12-ui-refresh, https://linear.app/now/behind-the-latest-design-refresh, https://linear.app/changelog/2024-03-20-new-linear-ui, https://linear.app/changelog/2024-12-18-personalized-sidebar, https://linear.app/changelog/2025-10-16-mobile-app-redesign, https://linear.app/changelog/2026-01-22-customize-your-navigation-in-linear-mobile, https://linear.app/changelog/2026-07-30-coding-sessions-on-mobile, https://linear.app/changelog/2026-09-03-priority-inbox, https://linear.app/changelog.md, https://linear.app/docs/workbench, https://linear.app/docs/agents-in-linear.md, https://linear.app/developers/agent-interaction.md, https://linear.app/developers/agent-signals, https://linear.app/now/reviewing-code-in-the-agent-era
- Paseo: https://paseo.sh/llms.txt, https://raw.githubusercontent.com/getpaseo/paseo/main/README.md, https://news.ycombinator.com/item?id=47530027, https://apps.apple.com/app/id6758887924
- OpenCode: https://opencode.ai/desktop, https://opencode.ai/changelog/v1.15.9.md, https://opencode.ai/changelog/v1.15.6.md
- Claude: https://claude.com/blog/claude-code-desktop-redesign, https://claude.com/blog/preview-review-and-merge-with-claude-code, https://code.claude.com/docs/en/claude-code-on-the-web.md, https://code.claude.com/docs/en/mobile.md, https://macrumors.com/2026/04/15/anthropic-rebuilds-claude-code-desktop-app
- Asana: https://asana.com/inside-asana/task-pane-redesign.md, https://asana.com/resources/ai-teammates-overview, https://asana.com/ko/inside-asana/winter-release-2026
- Obsidian: https://obsidian.md/changelog/2026-12-02-mobile-v1.16.0/, https://obsidian.md/changelog/2026-12-09-mobile-v1.16.1, https://obsidian.md/changelog/2025-08-18-mobile-v1.9.10/
- Codex: https://openai.com/index/work-with-codex-from-anywhere/, https://codex.danielvaughan.com/2026/06/12/codex-mobile-chatgpt-ios-branch-worktree-goal-inline-review-cli-companion/, https://dev.to/pickuma/codex-in-the-chatgpt-mobile-app-what-a-pocket-coding-agent-actually-changes-515, https://www.macobserver.com/news/openai-brings-codex-mobile-access-to-chatgpt-for-ios/
- GitHub: https://blog.github.com/changelog/2026-04-01-github-mobile-stay-in-flow-with-a-refreshed-copilot-tab-and-native-session-logs/, https://blog.github.com/changelog/2026-02-26-github-mobile-track-coding-agent-progress-in-real-time-with-live-notifications/, https://github.blog/changelog/2026-01-26-introducing-the-agents-tab-in-your-repository, https://github.blog/changelog/2026-03-20-trace-any-copilot-coding-agent-commit-to-its-session-logs
- Cursor: https://cursor.com/blog/agent-web, https://docs.cursor.com/get-started/web-and-mobile-agent
- Devin: https://docs.devin.ai/release-notes/2026.md
- PWA platform: https://webkit.org/?p=16535 (Declarative Web Push), https://webkit.org/?p=13878 (Web Push for iOS web apps), https://heise.de/-10749652 (iOS 26 web apps), https://developer.apple.com/forums/thread/801602, https://developer.mozilla.org/en-US/docs/Web/API/Badging_API, https://caniuse.com/mdn-manifests_webapp_share_target, https://bugs.webkit.org/show_bug.cgi?id=194593

**Gaps.** Screenshots were not inspected directly. Not verified today: Linear Triage Intelligence details, Asana Inbox/My Tasks current layout, per-browser Badging API table, iOS web push action buttons, current WebKit storage eviction rules, Paseo mobile screen layouts and whether its pairing uses QR.
