# Local sessions: an agent in a terminal, without a sandbox

Status: built. Decision: [decisions.md, Local sessions](../decisions.md#local-sessions-owner-2026-12-25).

Some work needs the tools, files and sign-ins of one computer, and a sandbox does not have them. A **local session** is an agent in a terminal on that computer. It starts there, or [from the web app](#a-start-from-the-web-app). It uses the person's models through Ether, and it is a thread in the person's own space from its first message.

**The goal is history.** Work on the person's own computer must become context for later work, as work in a sandbox does. So:

- Each message is a normal message of the thread, saved when it is complete, not at the end of the session. A session that stops hard keeps what was said before.
- The full-text index of the space takes the messages and the title with no more work, so recall and `ether_thread_read` find a local session from any later chat of that person.
- A local session has the same recall tools, so it finds earlier threads too.
- Tool calls are lines under a message. They show in the thread; recall does not search them, as today.

## What a person does

| Command | Does |
| --- | --- |
| `ether chat` | starts a session in the current folder; Git is not needed |
| `ether chat --resume` | lists the sessions of this computer (Pi's own list) and continues one |
| `ether chat --continue` | continues the newest session of the folder |
| `ether chat --resume <thread>` | continues that one, also from another computer |
| `ether chat --auto` | does not ask before commands and changes |
| `ether chat --no-web-control` | makes the thread read-only in the web app |
| `/detach` in the session | closes the window; the session goes on ([below](#the-session-goes-on-without-its-terminal)) |
| `ether chat list` | shows the open sessions of this computer, also those that sleep |
| `ether chat attach [id]` | opens a window on one of them; with no ID, on the newest. A session that sleeps starts |
| `ether chat kill <id>` | ends one |
| `ether chat startup [on\|off]` | shows, or changes, whether sessions go on by themselves after a restart of the computer ([below](#after-a-crash-or-a-restart)) |
| `ether chat web [on <folder>... --below <folder>\|off]` | shows, or changes, whether the person can start a session on this computer [from the web app](#a-start-from-the-web-app), and in which folders |

The computer needs the `ether` CLI and a sign-in (`ether login`). It does not have to be a node. The terminal shows Pi's own TUI.

In the web app the thread has the mark "Local", with the name of the computer and the folder:

- **Open, Working, Asks you:** the person reads along, sends messages, answers questions and stops the agent.
- **Sleeping:** nothing runs on the computer, but it is there. A message starts the agent.
- **Not connected:** the terminal lost its connection (sleep, network). The thread goes on when it connects again.
- **Closed:** the thread can be read, renamed and archived. There is no message box; the page shows the resume command.

## The session goes on without its terminal

Built on 2026-12-26 (issue #265). Before, a closed terminal ended the session.

Each session has one background process, the **holder**. It has Pi, the terminal that Pi draws on, and the connection to Ether. What the person sees is a **window** onto it. So the session goes on when the person writes `/detach` or closes the terminal, also in the middle of a turn. The thread stays "Open" in the web app, and a question still goes to the web app and the phone.

```mermaid
flowchart LR
  W["Window<br/>ether chat"] -- "local socket, only for this user" --> H["Holder<br/>one for each session"]
  H -- "pseudo-terminal" --> P["Pi + extension"]
  P -- "loopback, one-time token" --> H
  H -- "HTTPS, the person's sign-in" --> E["Ether API"]
```

- **The start.** `ether chat` asks all its questions and installs Pi in the person's terminal, as before. Then it starts the holder: the same program, detached from the terminal. The holder gets the sign-in and the settings on its standard input, never on the command line. The first window has no path of its own; it attaches as each later one.
- **A new window** gets the whole screen. A new terminal knows nothing of Pi's modes (mouse, keys, paste), so the extension stops Pi's screen when a window goes and starts it for the next one. It first writes a mark, and the holder drops the output before it. What the person typed and did not send is still there.
- **One window at a time.** A new window takes over, and the old one ends and says so. A window that is gone without a word counts as detached.
- **`ether chat --resume <thread>` and `--continue`** open a window when that session runs here already. Two copies of Pi must not write one session file.
- **The end.** Ctrl+D and Pi's own quit end the session, as before, and the window shows how to go on with it. `ether chat kill` and a shutdown of the computer that asks first stop the turn, wait until the last messages are in the thread, and end Pi hard after 10 seconds. With no window, no work and no open question for 24 hours, the process ends by itself and the session sleeps.
- **With no terminal** at the input or the output, `ether chat` runs in one process, as before.

**Who can open a window.** Whoever opens it types into an agent that acts as the person. The socket is a Unix socket with mode 0600 in a folder with mode 0700, or a named pipe on Windows that only this user can open. The window also checks that the pipe belongs to this user. An administrator of the computer can still do all that the person can do.

**The records.** Each session has a small file in `chat/running` in Ether's folder: ID, address of the socket, process number. The socket decides whether the session runs. A file whose socket is gone is removed when somebody looks.

**Versions.** An update of `ether` does not end a session. The window says the version of its protocol, and a holder with another one refuses it and says how to end the session and go on. `list` and `kill` work between all versions.

The code: [chat_holder.rs](../../crates/ether-client/src/chat_holder.rs), [chat_window.rs](../../crates/ether-client/src/chat_window.rs), [chat_wire.rs](../../crates/ether-client/src/chat_wire.rs).

Limits:

- A restart of the computer ends the process, and so does a sign-out on Windows, and on Linux with `KillUserProcesses=yes`. The session [goes on later](#after-a-crash-or-a-restart).
- Pi keeps the colors and features of the terminal in which the session started.
- Pi's own list (`ether chat --resume` with no thread) does not know which sessions run. A choice there of one that runs is as with two terminals: `ether chat` asks before it takes it over.

## After a crash or a restart

Built on 2026-12-26 (issue #265). A session that lost its process comes back on the same computer.

**The starter** (`ether chat-starter`) is one small process for each person, as that person. It starts at the person's sign-in to the computer, and `ether chat` starts it when it is not there. A lock makes sure that there is one. It is not the node: that can be a limited account, and it gets no new right. An end of the starter ends no session. Once a second it looks for a session with a record and no process:

| The session was | What happens |
| --- | --- |
| at work | it starts, with no window. The agent first gets a note: the computer or the program restarted, look at what is done before you repeat a command. |
| waiting for an answer | the same. The agent asks for the step again, so the question comes again. A restart is never a "yes". |
| idle, also after the 24 hours | it **sleeps**. The starter tells Ether so, once a minute, and listens for messages. A message, `ether chat attach` or `--resume` starts it. |
| in auto mode | it goes on, but asks before its first command or change. A "Yes" to that question turns auto mode on again; the question says so. Only a person can answer. |
| continued on another computer | nothing. The number of its connection is old, and the record goes away. |

**A failed start** is one where Pi did not come up, or where Pi ended again before the agent finished a turn. So work that ends Pi each time does not start again for ever. After three of them in a row the starter stops. The session stays in `ether chat list` as "could not start", and the thread gets a question with the reason and the answer "Try again", so the phone gets the usual notice. Not signed in, or no answer from Ether, is not a failed start: the starter waits and tries again, each 30 seconds at most.

**The record** is a private file in `chat/kept` in Ether's folder: folder, thread, connection number, Pi's session file, model, web control, auto mode, at work or not, open question or not, failed starts, the PATH. It has no sign-in, no token and no other variable. The sign-in comes from the CLI's own file at each start. The record goes away when the person ends the session: Pi's quit, Ctrl+D or `ether chat kill`. It stays after a crash, a signal of the computer, and the 24 hours.

**One Pi for one session file.** The holder has a lock on a file next to the record while it runs. It ends with that process, also after a crash. The starter, a message from the web and `--resume` can come at the same moment: one gets the lock, and the others open its window or do nothing. Pi can live a moment longer than its holder. It has a socket of its own for as long as it lives, and a new holder waits for its end. Pi ends itself when its holder is gone.

**At the sign-in.** The first `ether chat` in a terminal registers the starter and says so in one line, with the command that turns it off. No admin rights are needed:

| System | Registered as |
| --- | --- |
| Windows | a scheduled task of the person, `\Ether\chat-<user>`, with no window |
| macOS | a LaunchAgent, `ether.chat` |
| Linux | a systemd user unit, `ether-chat.service` |

`ether chat startup off` removes it. Then the sessions wait for the next `ether chat`. `ether uninstall` removes it too, and stops the starter. After an update of `ether`, the starter starts itself again as the new version.

The code: [chat_starter.rs](../../crates/ether-client/src/chat_starter.rs), [chat_kept.rs](../../crates/ether-client/src/chat_kept.rs), [chat_startup.rs](../../crates/ether-client/src/chat_startup.rs), [install/startup.rs](../../crates/ether-install/src/install/startup.rs).

Limits:

- Of the variables of the terminal, only PATH comes back. A command that needs another one can fail after a restart. The same is true for a sign-in to Ether, or a proxy token, that is only in a variable: then the session waits.
- What was not at Ether yet when the process died is in Pi's session file, not in the thread.
- "Do not ask again in this session" does not survive a restart.
- With `--no-web-control` a session that sleeps starts only at the computer.
- `ether chat --resume` of a session that was at work gives the person the prompt and no note. `attach` and the starter let the agent go on.
- Without a terminal, `ether chat` keeps no record.
- On Linux without systemd nothing is registered, and `ether chat` says so.
- An uninstall for all users removes the registration of each person. Their own note that it is on stays, so after a new install of the same version they use `ether chat startup on` once.

## Who

Only the person who started a local session sees it, writes in it, answers its questions, stops it and resumes it. The owner of the deployment has no exception. "Another computer" is always one where the same person is signed in. A test covers each of these for a second person and for an owner.

This is a rule of the API. A person who runs a node that serves the space can read its data, as with every personal thread today.

## Compared with a run in a sandbox

| | Sandbox run | Local session |
| --- | --- | --- |
| Started by | a person, a schedule, a trigger, an agent | a person, in a terminal or in the web app |
| Space | own space or a project | own space only |
| Files | a clone, saved at each step | the computer's own; never saved |
| When the terminal closes | there is none | goes on, on the same computer |
| After a crash or a restart | another node goes on with it | goes on by itself, on the same computer only |
| Pull request | Ether pushes and opens it | the agent uses the `git` and the sign-ins of the computer |
| Isolation | the sandbox | none: the questions below, and the person |

## One session, two places

A local session is the same kind of session as one in a sandbox; the computer and the folder are different (owner, 2026-12-25).

```mermaid
flowchart TB
  subgraph T["Terminal on the person's computer"]
    PT["Pi with its own TUI<br/>+ ether-tools.ts"]
    X["local-session.ts<br/>messages, questions"]
    C["ether chat<br/>person's sign-in"]
    PT --- X --> C
    PT -->|"model and tool calls, loopback"| C
  end
  subgraph S["Sandbox"]
    PS["Pi in RPC mode<br/>+ ether-tools.ts"]
    R["ether-runner<br/>clone, checkpoints, messages<br/>run token"]
    PS -->|"model and tool calls, loopback"| R
  end
  subgraph N["Ether node (shared)"]
    G["Gateway<br/>route, limits, count, audit"]
    Q["Ether tools<br/>one registry, cards"]
    H["Threads and messages<br/>search"]
  end
  C --> G & Q & H
  R --> G & Q & H
  G --> M["The model service"]
  H --> W["Web app"]
```

Both use the same parts, and what Ether adds for one is there for the other:

| Part | Shared? |
| --- | --- |
| Ether tools | the same list, rules and checks: a local session is the Assistant ([registry.rs](../../crates/ether-tools/src/registry.rs)). A change of the setup waits for the same card in the thread and the Inbox. |
| The Pi extension for those tools | the same file ([ether-tools.ts](../../runner/assets/ether-tools.ts)) |
| `ether_file_save` | the same code reads the file, with the same limits and the same check for secrets ([saved.ts](../../runner/src/saved.ts)) |
| Pi, its version and its settings | the same |
| Model gateway: route, limits, count, audit | the same, also the model settings that Pi gets |
| Thread, messages, files, search | the same |
| `ask_person`, `keep_changes`, `open_pr` | sandbox only: in a terminal the agent asks the person there, and uses the computer's own `git` |
| `ether-runner` | sandbox only: it clones, saves checkpoints and shuts the sandbox down, and a local session has none of these. Pi runs with its TUI in place of RPC. |

A new tool of the Assistant must work in both. A test compares the two lists. The tools for [subagents](helpers.md) are in both too, with other texts and another start and take.

## Parts

```mermaid
flowchart LR
  subgraph PC["The person's computer"]
    CLI["ether chat, background process"]
    PI["Pi, own TUI"]
    X["Ether extension"]
    CLI -- starts --> PI
    PI --- X
    X -- "loopback, one-time token" --> CLI
  end
  CLI -- "HTTPS, the person's sign-in" --> API["Ether API"]
  API --> S["Own space: thread, session file"]
  API --> GW["Model gateway code"]
```

- **`ether chat`** starts the pinned Pi in a terminal of its [background process](#the-session-goes-on-without-its-terminal), with an agent folder of its own, so the person's own Pi settings stay apart. It listens on loopback, with a random token for this start. It cleans what it sends to the thread, and it keeps the contact with Ether.
- **Pi** is the same version as in the sandbox image. The CLI puts it in the user's folder at the first use. It needs Node 22.19 or later; the CLI says so when it is missing.
- **The extension** reports messages and tool calls, takes messages and a stop from the web, and asks the questions. The Ether tools come from the extension that sandboxes use too ([ether-tools.ts](../../runner/assets/ether-tools.ts)).
- **The connection** is ordinary requests to the API with the CLI's sign-in: events go up, a request that stays open brings messages, answers and stops down, and answers of the model stream. So the forward to the leader of the space, and a proxy in front of Ether, work as for the web app.
- **The model** can change in the session. The setup gives the terminal each model that the person can use, and Pi gets one provider for each connection. A call names its connection and model; when they are not those of the run, the API checks them again, books the calls until then, and gives the run a new route.
- **Model calls** go to the API too, not to the gateway's listener. That listener stays private ([decisions.md, Gateway limits](../decisions.md#gateway-limits-2026-12-20)), and a computer that is not a node cannot reach it. The API gives the calls to the gateway code as a run of this person: the same route, limits, count and audit. No model credential goes to the computer. The answer starts at once with empty lines, because a node waits only some seconds for the start of a forwarded answer and a model can take minutes.

- **Orders from the web** (a message, an answer, a stop) wait in the memory of the leader of the space, not in the store, and only while the terminal listens. The terminal says which one it has when it connects again. An order that it does not take in 60 seconds is void, and with no terminal the web app gets a refusal. For a session that sleeps the time is 15 minutes, because the message has to start it first. So nothing that a person wrote acts on the computer at a much later time. The web app does not queue such a message in the browser, for the same reason.

The sandbox path does not change: Pi in RPC mode with `ether-runner`.

## What is saved

- Messages and tool calls. The thread cuts long tool output.
- Pi's session file, after each turn and at the end, in the `runstate` of the run, as for a sandbox. A resume on another computer needs it. The limit is 32 MB of text, 6 MB packed. After a hard stop in the middle of a turn, only the file on the computer has that turn.
- The computer's name, the start folder and, in a Git repository, the branch and the commit ID.

**No files.** Ether makes no scan, no diff and no checkpoint of the folder. [Step files](step-files.md) are for sandboxes only: a start folder can be a whole home folder, and its files are not a copy that Ether made. So:

- The thread shows the changes of the `edit` and `write` tools, because their calls hold the text. It does not show what a command changed.
- Ether cannot put files back.
- The agent can save one file on purpose, with `ether_file_save`.

**Secrets.** The CLI takes secrets of known shapes out of the thread and of the saved session file, with the cleaner of the import ([clean.rs](../../crates/ether-client/src/import/clean.rs)). It cannot know every secret. A model call is not changed, as with every agent. What the agent reads becomes part of the conversation, so it goes to the store. The file on the computer stays as it is.

## Resume

A session that nobody ended goes on [by itself](#after-a-crash-or-a-restart), on its own computer. All else is a resume by hand: a session that the person ended, and one on another computer. Ether never starts a new local session without an order of the person.

- **On the same computer** Pi continues from the file on the disk.
- **On another computer** it continues from the saved file, in the current folder. The CLI first says that the session comes from another computer and folder, and that files and tools may be missing. The agent gets the same note, so that it looks again before it trusts a path. Ether does not block this.
- **While it is open somewhere else** the CLI asks whether to take it over. Each connection has a number that only goes up; a write with an older number is refused, and the older terminal says that it is no longer connected.
- **Two different files.** Pi only adds entries, and each has an ID. The file that has all entries of the other one is the newer one, and the CLI uses it. If both have entries of their own, the CLI shows both times and asks which one to use; it keeps the other file on the disk with the end `.old`. A session that goes on by Pi's own list, and lacks entries that Ether has, does not replace the saved file; the terminal says so ([chat_session.rs](../../crates/ether-client/src/chat_session.rs)).

Pi's own `/new`, `/fork` and `/resume` change the session. Each Pi session is one thread, so the CLI changes the thread with it.

## Questions before an action

- Reads, and changes in the start folder with `edit` and `write`: no question.
- Commands, and changes outside the start folder: a question, in the terminal and in the thread. The first answer counts, and the other place closes its question.
- `--auto`, or `/auto` in the session: no questions. Only the terminal sets it, never the web app: Pi does not read a message from there as a command. `/auto off` asks again about everything.

The questions are not a wall. A permitted command can do what the person can do.

**A sign-in to Ether now reaches further.** Someone who uses the person's web session can send a message to an open terminal. The questions do not stop that person, because they can answer them too. So the terminal shows each message and answer from the web as such, and `ether chat --no-web-control` makes the thread read-only in the web app.

## State in the space

- A local thread has a `local` record: computer, folder, connection number, last contact, open or closed. The thread starts with the first message: a terminal that nobody uses leaves nothing.
- The thread ID comes from Pi's session ID, so a session that goes on is the same thread.
- One run holds the model calls, their count and the Ether tools. Its state is always `done`, so **no node takes it**, whatever its version. The tool calls are lines of the messages, as in an imported thread.
- Only the leader of the space needs the new routes (`local/1`).
- A new question, and the end of a turn that the person did not stop, make a notice for the phone ([decisions.md](../decisions.md#notifications-when-an-agent-finishes-and-from-ether-chat-owner-2026-12-26)). The `local` record keeps the last question and the last end that had one, so a terminal that connects again sends nothing twice.
- `asleep` in the record says that nothing runs and that a message starts the session. An older web app shows such a session as "Open", and it can write there.
- A computer that is silent makes the state "Not connected", not a failed run.

## Subagents

The agent can give a part of its work to a subagent in a sandbox ([helpers.md](helpers.md#from-a-local-session)). Subagents are on by default when the setting is unset; the person can turn them off. The subagent gets the task text and, if the agent names one, a clone of a repository from its Git host. It gets nothing of the computer. Its change comes back as a patch file in Ether's own folder, and the agent applies it with its normal tools and questions.

The tool calls go the way of the other Ether tools, but the API answers them itself, not the gateway code. A wait ends after 2 minutes, and the agent calls again. The terminal sends a call that broke again, with the same ID.

## A company deployment

Local sessions are on there too (owner, 2026-12-25). There is no sandbox, no egress rule and no agent identity: the agent works as the person, on the person's computer. **The people who run the servers can read a session**, and so the text of each file that the agent read. The user guide says so, and `ether chat` says it in one line when it starts.

## A start from the web app

Built on 2026-12-26 (issue #264). In New chat, a person can choose one of their computers in place of a sandbox, and then a folder.

**Turned on at the computer only.** `ether chat web on <folder>...` adds folders to a list, and `ether chat web off` turns it off. It is off by default, and for this one person. No route of the API can turn it on or change the list. The list is a private file, `chat/web.json`, in Ether's folder. It belongs to one sign-in: after a sign-in as somebody else, or to another Ether, it does nothing until the person turns it off and on again.

**The starter does it.** It must run, so it must start at the sign-in; `ether chat web` says so when [`ether chat startup`](#after-a-crash-or-a-restart) is off.

```mermaid
sequenceDiagram
  participant W as Web app
  participant L as Leader of the own space
  participant S as Starter
  participant H as Background process
  S->>L: This computer, these folders (stays open)
  W->>L: Start, with an ID that the web app made
  L-->>S: The ID
  S->>L: I take it
  L-->>S: Folder, model, message
  S->>S: Is the folder in my own list?
  S->>H: Start
  H->>L: The first message makes the thread
  W->>L: What is with my start?
  L-->>W: Started, with the thread
```

- **The computers** are in the memory of the leader. The open request is the heartbeat. A computer that is silent for 15 seconds shows as "not connected", and no session can start there. `off` takes it out of the list at once.
- **A start** has the computer, a folder, a model and the first message. One that the computer does not take in 60 seconds is void.
- **One start is one session.** The ID of the start is the ID of the Pi session, and so of the thread. When an answer is lost, the computer asks for the content again, for up to 60 seconds. It starts nothing for an ID that has a record or a lock file already.
- **The folder** must be in the list as it is, or below a folder that the person permitted with `--below`. The starter looks again where the path goes now, so a link that changed later is refused.
- **Below a folder** (`ether chat web on --below <folder>`, issue #311): the real path must be below it. The folder itself, a hidden folder on the way (a dot, or the Windows attribute), and a link that leads out are refused. A path that does not look like one below it is not opened at all, because it can name a share of another computer. A path can start with `~/`; the computer knows what that is. The agent starts in the real path.
- **The list of folders below** is a help for the person, not the rule. The starter looks each 30 seconds, two levels deep and not into Git repositories, and sends at most 300 folders. The server keeps them in memory only. The person can type a path that is not in the list. With no named folder the web app picks none: the person has to choose.
- **After that it is an ordinary session** with no window: the same questions, `list`, `attach`, `kill`, sleep and return. It is never in auto mode, and web control is on.
- **The first message** goes to Pi through the extension, not on the command line.
- **When it does not start**, the web app shows the reason: not taken, folder not in the list, no Node.js and no mise, not signed in. If the computer says nothing after it took the start, the web app says so after 5 minutes.
- **Versions.** With an older server the starter looks again once a minute and says nothing. An older `ether` on the computer does not show up, so the web app looks as before.

The code: [computers.rs](../../crates/ether-local-sessions/src/computers.rs) on the server, [chat_web.rs](../../crates/ether-client/src/chat_web.rs) on the computer, [computers.ts](../../web/src/lib/computers.ts) in the web app.

Limits:

- The session has the PATH of the terminal in which the person used `web on`, and no other variable of it.
- A new leader does not know the starts of the old one. A start that waited is then gone, and the person sends it again.
- At most 50 permitted folders for a computer, and 20 computers for a person.
- Whoever has the person's web session can start an agent in the folders of the list, and can answer its questions.

## What was tested

2026-12-25, on Windows, with Pi 1.5.2, its real TUI in a pseudo-terminal, a fake model and a small extension:

| Check | Result |
| --- | --- |
| The TUI starts in a folder with no Git, and the extension reports it | works |
| A message from outside starts a turn | works |
| A question shows in the terminal; an answer from outside runs the command and closes the question | works |
| "No" in the terminal blocks the command | works |
| A message typed in the terminal is reported | works |
| A stop from outside during a model answer | works, 50 ms |
| A message from outside during a turn (steer) | works |
| Resume in another folder, with the folder in the session's header changed | works, with the earlier conversation |
| Resume with a folder that does not exist | Pi asks where to continue, before the extension starts; so the CLI changes the header first, as the runner does ([session.ts](../../runner/src/session.ts) `withCwd`) |

Not tested: macOS and Linux, a real model, a long session, Pi's `/new` and `/fork`, and a lost connection.

2026-12-26, the window that comes and goes, with the real Pi and a fake model in a pseudo-terminal (`a_session_goes_on_without_its_terminal`), on Windows and Linux: a terminal that closes in the middle of a turn, a question that waits for the next window, a draft that is still there, each key once, another size, the takeover, the list and the end. Not tested: macOS, and by hand in a real terminal program.

2026-12-26, the return after a crash ([tests/local_restart.rs](../../crates/ether-e2e/tests/local_restart.rs)), with the real starter and holder and, for the first four, the real Pi, on Windows. The test ends the processes hard:

| Check | Result |
| --- | --- |
| A session at work goes on by itself, and the agent gets the note first | works |
| An open question is asked again; the command runs once, after the answer | works |
| Auto mode asks once, and a "Yes" turns it on again | works |
| The starter, a message, `--resume` and `attach` at the same moment | one Pi, and the message comes once |
| A session that sleeps starts with a message; after three failed starts the thread asks the person | works |
| A session that went on somewhere else stays there | works |
| Not signed in, or Ether does not answer | no start counts, and it goes on later |
| One starter only; an update; on, off | works, with a stand-in for the registration |

Not tested: a real sign-out or restart of a computer, and the real registration at the sign-in, on any system.

2026-12-26, the start from the web app ([tests/local_web.rs](../../crates/ether-e2e/tests/local_web.rs)), on Windows:

| Check | Result |
| --- | --- |
| Another person and the deployment owner are refused on each route | works |
| A folder that is not in the list, a computer that is not connected, off | nothing starts |
| A server that asks for a folder that is not in the list of the computer | the computer refuses |
| The same start two times | one session |
| With the real Pi: a start, a question that the web answers, then `attach` in a terminal | works |

Not tested: macOS and Linux, a real model, and a real phone.

## Build order

1. **The connection and the thread** (built): `ether chat`, the pinned Pi, the extension, the questions in the terminal, model calls and Ether tools through the API, the thread with its tool lines, resume on the same computer. [tests/local_session.rs](../../crates/ether-e2e/tests/local_session.rs) tests it, also with the real Pi in a terminal.
2. **Control from the web** (built): messages, questions, stop, and the states of the terminal.
3. **Resume** (built): the saved session file, another computer, the takeover, two different files.
4. **The background process** (built): `/detach`, `list`, `attach`, `kill`.
5. **The return after a crash or a restart** (built): the starter, sessions that sleep, `ether chat startup`.
6. **The start from the web app** (built): `ether chat web`, the computers of a person, the choice in New chat.
