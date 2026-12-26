# An agent in your terminal

Some work needs the files, the tools or the sign-ins of your own computer. For that work, start an agent in a terminal there:

```
ether login
ether chat
```

You need `ether login` once on each computer. The computer does not have to be a node. It needs Node.js 22.19 or later. The first start gets the agent program (Pi) from npm.

The agent works in the folder where you start it. The folder can be anything; it does not have to be a Git repository. It uses your models in Ether, and it has the same Ether tools as the Assistant in a normal chat: it can search your history, read your projects, add work items and show you files. A change of your setup, such as a new project, waits for you as a card in the thread and in the Inbox.

## It is a thread in your own space

With your first message, the session becomes a thread in your own space. Each message is saved when it is complete. So a later chat, in a terminal or in the browser, can find what you did and why.

The thread shows the computer, the folder, and if the terminal is open. You can read along in the browser. You write in the terminal.

- **Saved:** what you and the agent say, the tools that the agent used, and the output of its commands (the end of a long one).
- **Not saved:** the files of your computer. Ether cannot bring back a file that the agent changed.

Ether takes out secrets of known shapes before it saves the thread. It cannot know every secret, so do not show one to the agent.

Only you see your sessions in Ether. In a company, the people who run the servers can read what is stored there, and `ether chat` says so when it starts.

## Its questions

There is no sandbox: the agent can do what you can do. So it asks you first:

- before each command;
- before it changes a file outside the folder where you started it.

It does not ask before it reads a file, or before it changes a file in that folder. **Yes, and do not ask again in this session** stops the questions of that kind. `ether chat --auto` starts with no questions at all.

## Go on with a session

| Command | Does |
| --- | --- |
| `ether chat --continue` | goes on with the newest session of this folder |
| `ether chat --resume` | shows the sessions of this computer, and goes on with the one that you choose |
| `ether chat "Why is my disk full?"` | starts with this message |
| `ether chat --model <name>` | uses another model |

The session goes on in the same thread. When Ether does not answer for a moment, the line under the input says that the session is not saved now. The messages wait on your computer and go to Ether when it answers again.
