# An agent in your terminal

Some work needs the files, the tools or the sign-ins of your own computer. For that work, start an agent in a terminal there:

```
ether login
ether chat
```

If the computer has no `ether` yet, open **Settings**, **My devices** in the web app. The card **Ether in a terminal** shows one command that installs it from your own Ether, with no admin rights. The computer does not become a node.

You need `ether login` once on each computer. The first start gets the agent program (Pi) from npm.

Pi needs one of these on the computer. With neither, `ether chat` and `ether chat web on` stop and say so:

- **Node.js 22.19 or later**, or
- **[mise](https://mise.jdx.dev)**. Ether then gets Node.js 24 with it. mise keeps that copy, and your projects keep their own versions.

If Windows does not find `ether`, use the full path, `& "C:\Program Files\Ether\ether.exe" chat`, or add that folder to your PATH.

The agent works in the folder where you start it. The folder can be anything; it does not have to be a Git repository. It uses your models in Ether, and it has the same Ether tools as the Assistant in a normal chat: it can search your history, read your projects, add work items and show you files. A change of your setup, such as a new project, waits for you as a card in the thread and in the Inbox.

When your Ether has a newer version than the computer, `ether chat` says so. `ether update` gets that version from your Ether. Open sessions go on with the old version. A node updates itself.

## It is a thread in your own space

With your first message, the session becomes a thread in your own space. Each message is saved when it is complete. So a later chat, in a terminal or in the browser, can find what you did and why.

The thread shows the computer, the folder, and what the terminal does: **Working**, **Asks you**, **Open**, **Sleeping**, **Not connected** or **Closed**.

- **Saved:** what you and the agent say, the tools that the agent used, and the output of its commands (the end of a long one). For a resume on another computer, Ether also keeps the full session of the agent. That has the text of the files that the agent read.
- **Not saved:** the files of your computer. Ether cannot bring back a file that the agent changed.

Ether takes out secrets of known shapes before it saves the thread. It cannot know every secret, so do not show one to the agent.

Only you see your sessions in Ether. In a company, the people who run the servers can read what is stored there, and `ether chat` says so when it starts.

## Close the terminal, and come back

The session does not need its terminal. Write `/detach`, or close the terminal: the agent works on in the background, on your computer. Its questions come to the web app and to your phone.

| Command | Does |
| --- | --- |
| `ether chat list` | shows the open sessions of this computer, and which one waits for you |
| `ether chat attach` | opens the newest one again. Add the ID from the list for another one. |
| `ether chat kill <id>` | ends one. Its last messages are saved first. |

```
$ ether chat list
ID        STATE     WINDOW  STARTED         FOLDER           TITLE
3f9a01c7  asks you  none    12 minutes ago  /home/sam/shop   Update the build and run all tests
b2207de4  idle      open    2 hours ago     /home/sam/notes  Why is my disk full?
```

- What you typed and did not send is still there.
- A session has one window. When you open it in a second terminal, the first one closes its window.
- Ctrl+D, or `/quit`, ends the session.
- A session with no window that does nothing for 24 hours goes to sleep. A question that waits for you keeps it open.
- When the computer sleeps, the agent stops too, and goes on after that.

## After a restart of the computer

Your sessions come back by themselves when you sign in to the computer again. The same is true when the program stops hard.

- **The agent was at work:** it goes on, with no window. Ether tells it first to look at what is done, before it repeats a command.
- **It asked you something:** it asks again. A restart never counts as a yes.
- **It did nothing:** the session sleeps. Write a message in its thread, also from your phone, or use `ether chat attach`, and it wakes up.
- **It was in auto mode:** it asks before its first command. When you say **Yes**, it is in auto mode again.
- **It cannot start:** after three tries it stops, and you get a question in the thread with the reason. Select **Try again**, or use `ether chat attach` at the computer to see more.

A session that you ended yourself stays closed. A session never moves to another computer by itself.

The first `ether chat` turns this on, for you only, and says so. A small program then starts at your sign-in.

| Command | Does |
| --- | --- |
| `ether chat startup` | shows whether it is on |
| `ether chat startup off` | turns it off. Your sessions then wait for your next `ether chat`. |
| `ether chat startup on` | turns it on again |

After a restart the agent has the PATH of your terminal, but not its other variables. If its commands need one, end the session and use `ether chat --resume` in that terminal.

## From the browser or your phone

While the session runs, also without its terminal, you can use its thread in the web app too:

- **Write a message.** While the agent works, the message steers it. Else it starts the next turn.
- **Answer a question.** The first answer counts, in the terminal or in the web app.
- **Stop** the agent.

If you turn notifications on in **Settings**, **My devices**, your phone tells you when the agent asks something that you did not answer in 10 seconds. A tap opens the thread. With **Tell me when an agent finishes**, it also tells you when the agent ends its turn. See [Notifications](inbox.md#notifications).

The terminal shows what comes from the web app. A message to a session that is closed or not connected is refused, so an old message never acts on your computer later. A message to a session that sleeps wakes it up.

`ether chat --no-web-control` makes the thread read-only in the web app. Your phone still tells you about a question, but you answer it in the terminal. Use it when somebody else can be at a browser where you are signed in.

## Start one from the browser or your phone

You can start a session on your computer when you are not there. This is off until you turn it on at that computer, with the folders where an agent can start:

```
ether chat web on /home/sam/shop /home/sam/notes
```

Then, in **New chat** in your own space, select **Sandbox** and choose your computer, and a folder. On a phone, select **+** first. Write what the agent must do and send it. The thread opens when the agent is there.

| Command | Does |
| --- | --- |
| `ether chat web` | shows whether it is on, and the folders |
| `ether chat web on <folder>` | turns it on, or adds a folder |
| `ether chat web on --below ~/repos` | permits each folder below `~/repos`, also new ones |
| `ether chat web off` | turns it off, and forgets the folders |

- **Many projects in one folder:** with `--below`, the web app lists the folders that it finds there, two levels deep. To use another one, type its path in the filter field, for example `~/repos/team/site/api`. `~/repos` itself, hidden folders, and links that lead out of it are not permitted. A new folder is in the list after half a minute.
- Do not permit your whole home folder: it has your keys and settings in it. A folder with only your projects is safer.
- Only you can do this, only on your computers, and only in these folders. Nobody can turn it on from the web.
- The agent asks you before commands and before changes outside the folder, as always. You answer in the thread.
- The computer must be on, and you must be signed in to it. Otherwise it shows as **not connected**.
- If `ether chat startup` is off, it works only until the next restart of the computer.
- After that it is a session like the others: `ether chat list` shows it, and `ether chat attach` opens it.
- Whoever can use your Ether in a browser can start an agent in these folders. Turn it off when you do not need it.

## Its questions

There is no sandbox: the agent can do what you can do. So it asks you first:

- before each command;
- before it changes a file outside the folder where you started it.

It does not ask before it reads a file, or before it changes a file in that folder. **Yes, and do not ask again in this session** stops the questions of that kind. `ether chat --auto` starts with no questions at all. In a session, `/auto` turns all questions off, and `/auto off` turns them on again. Be careful: there is no sandbox, so nothing stops a command that deletes files.

## Subagents of a session

The agent in your terminal can give a part of its work to a [subagent](agents.md#subagents): a second agent in a sandbox, not on your computer. It is good for research, for reading a large repository, or for a separate change. Subagents are on by default when the setting is unset. You can turn them off in **Settings**, **My models**, then start `ether chat` again.

- **What the subagent gets:** the task that your agent writes and, if your agent names one, a new copy of a repository that you connected in Ether. It does not see your files, your changes that you did not push, your tools or your sign-ins.
- **What comes back:** a report. If the subagent changed files, your agent gets the change as a patch file. Nothing on your computer changes until your agent applies it, and it asks you as for each other command.
- **While your agent waits,** you can write a message or press Esc. The subagent works on.
- **When the session ends,** its subagents stop. When only the connection is away, they work on, and the report waits for your agent.

The page of the thread shows each subagent. Select one to read what it did, or to stop it.

## Go on with a session

| Command | Does |
| --- | --- |
| `ether chat --continue` | goes on with the newest session of this folder |
| `ether chat --resume` | shows the sessions of this computer, and goes on with the one that you choose |
| `ether chat --resume <thread>` | goes on with the session of this thread, also from another computer. Use the ID or the address of the thread. |
| `ether chat "Why is my disk full?"` | starts with this message |
| `ether chat --model <name>` | uses another model |
| `/model` in the session | shows all your models in Ether, and changes to one of them. Do not use `/login`: it goes around Ether |

The session goes on in the same thread. When you end it, the terminal shows the command for that session. If the session still runs on this computer, `--continue` and `--resume <thread>` open its window.

**On another computer,** the conversation comes back, but the files and the tools do not. `ether chat` tells you and the agent so. The session goes on in the current folder. If the session is still open in another terminal, `ether chat` asks before it ends it there. If the session went on in two places, you choose one of them. A session of more than 32 MB goes on only on its own computer.

When Ether does not answer for a moment, the line under the input says that the session is not saved now. The messages wait on your computer and go to Ether when it answers again.
