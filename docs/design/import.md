# Bring an existing project into Ether

Status: design (2026-12-20). Not built. The decisions it depends on are in [decisions.md](../decisions.md), "Agent tools" and "Durability and joining".

A person who starts with Ether often has a project already: a repo, a tracker, and many hours of agent sessions in another tool. That history holds the plan, the decisions, the dead ends and the pages that were made. Import brings it in, so the Assistant can recall it and the project agent can read it, as if the work had happened in Ether.

## The shape

Import has three steps, each a separate command:

1. **Convert.** A converter reads one source and writes a **bundle**. It knows the source; it knows nothing about Ether's store.
2. **Review.** The person reads a report of what the bundle holds and what the cleaner found. Nothing is sent anywhere.
3. **Apply.** Ether reads the bundle and writes it into a project, as the person, through the normal API.

So a new source needs only a new converter, and the apply step is tested once.

## The bundle

A bundle is a folder or a zip of that folder. The format is documented and versioned, so anyone can write a converter.

```
bundle/
  bundle.json          format version, source kind, converter name and version, made at, counts
  project.json         name, repo (remote URL), description
  work/                one JSON file per work item
  threads/             one JSONL file per thread: a header line, then one line per message
  files/               the bytes of files and artifacts, by content hash
  files.json           each file: source ID, name, media type, hash, versions, links to threads
  notes/               notes, decisions and memory files, as Markdown with a small front matter
  review.json          written by the cleaner: findings and what was removed
```

**Every object has a stable source ID**: the source kind plus the ID in the source (`claude-code:<session>/<record>`, `github:<owner>/<repo>#<number>`). Apply keys each write by it, the same way as the outbox and request ID rules: a second import of the same or a newer bundle updates what changed and makes nothing twice. A message that the source no longer has is kept, never deleted.

What a bundle holds:

| Part | Holds |
| --- | --- |
| Project | the repo, a name, a description |
| Work items | title, body, state, labels, comments, links to PRs |
| Threads | title, times, messages (person or agent, text, time), tool calls as short lines, questions with their answers, child threads |
| Tool calls | the tool, a one-line summary of the input, ok or error, the output size. The full output is optional and **off by default** |
| Files | HTML pages, diagrams, images, JSON and other files that the work made, with versions |
| Notes | notes, decisions and memory files |

A tool call is folded in the thread: "Ran a shell command · ok · 2 KB", which opens to the input summary. This keeps a thread readable and small. In the sessions we looked at, the conversation itself (prompts, answers, tool inputs) was a few percent of the transcript bytes; tool outputs, screenshots and harness bookkeeping were the rest.

## Converters

A converter is a step that writes a bundle. It runs on the person's computer.

### First: Claude Code sessions

Input: a Claude Code project folder: one JSONL file per session, a folder per session with subagent transcripts and large tool outputs, and a memory folder.

Shapes that the converter must handle (generic, from the format):

- **Many record kinds.** Only the user and assistant records, the title records and a few attachments make a thread. The rest (request logs, modes, file history, cost) is harness bookkeeping and is skipped.
- **One assistant message is split into several records**, one per content block, with a shared request ID and a block index. The converter joins them.
- **Records form a tree** by a parent ID, with compaction points in long sessions. The converter walks the tree in time order and marks each compaction in the thread.
- **A tool use and its result are two records**, linked by the tool use ID. The output may also be stored a second time on the result record, or in a file in the session folder.
- **Messages that the person typed while the agent worked** come as attachments, not as user records. They are person messages too.
- **Subagents** are separate transcripts with a small meta file that names the parent's tool use ID.
- **Published artifacts** are tool calls whose input names files on disk; the transcript does not hold their bytes.
- **Images** come in two kinds: images that the person pasted, and screenshots inside tool results (browser work).

The map:

| Claude Code | Bundle |
| --- | --- |
| The project folder | One project. The repo from the session's working folder and its git remote; the converter asks when it is not clear |
| A session file | One thread. Its title from the last generated title; its times from the first and last record |
| A person's prompt, a queued message | A person message |
| Assistant text blocks of one request | One agent message |
| Thinking | Dropped |
| A tool use and its result | A folded tool line; the output only with `--tool-output` |
| A structured question and its answer | A question with its answer (a decision in recall) |
| A subagent | A child thread linked from the folded line of its parent; its final report is the child's summary. `--fold-subagents` folds it into a group in the parent instead |
| A compaction point | A marker line |
| A pasted image | A file attached to the message |
| A screenshot in a tool result | Dropped; a file only with `--screenshots` |
| An artifact publish | A file, read from the path in the tool input if it still exists, else a link record. Each publish of the same artifact is a new version |
| A memory file | A note; the memory index becomes the note list |

### Later

- **GitHub issues and PRs → work items**, with comments and links. The PRs stay in GitHub; the bundle links them.
- **Azure DevOps work items**, the same way.
- Other agent tools (Copilot, Codex and others) as their formats allow.

## Cleaning: secrets and privacy

The cleaner runs inside the converter, **before anything is written to the bundle**.

- **A scan** of every text that goes into the bundle (not of the source's record IDs) for: keys and tokens of known shapes, connection strings and account keys, private keys, SAS and signed URLs, JWTs, passwords in URLs, email addresses, and GUIDs in text (tenant, subscription and object IDs look like this). Local paths and machine names from the source's working folder are cut to the repo-relative part.
- **What it does**: a secret of a known shape is replaced by `[removed: <kind>]`. Emails, GUIDs and unsure hits are kept but listed in the report, so the person decides. `--redact-all` replaces them too.
- **Tool outputs are dropped by default.** They hold most of the secrets and most of the bytes.
- **The review report** (`ether import review`) lists, per thread: messages, tool lines, files, and each finding with its kind, its place and a masked preview. The person reads it before apply. Apply refuses a bundle whose `review.json` is older than its content.

**Import runs as the person, into their own deployment.** The converter and the cleaner run on the person's computer; apply calls the person's own Ether with their session. Nothing is sent to any other service.

## Commands

```
ether import claude-code <folder> --out <bundle> [--tool-output] [--screenshots] [--fold-subagents] [--redact-all]
ether import review <bundle>
ether import apply <bundle> --project <name> [--dry-run]
```

- `apply` makes the project if it does not exist (the person becomes its maker), or adds to an existing one that the person may write. It writes threads, messages, work items, notes and files through the API, each keyed by its source ID. `--dry-run` says what it would add and change.
- Imported threads are marked "Imported from <source kind>, <date>" and are read-only history. A person can start a new thread from one.
- Apply writes into the space's recall index like any other write, so the Assistant finds imported work at once.

An API route for the web app comes later: `POST /projects/{id}/import` with an uploaded bundle, the review report shown in the page, then a confirm. The web app never runs a converter; it takes a bundle.

## Cost

- The bundle format, the cleaner and `apply` are the main work. The Claude Code converter is small once those exist.
- Files need a place in the space: today a space holds no files. Import needs at least plain file storage and a plain viewer (see "What the import showed" in [roadmap.md](../roadmap.md)).
- Size: without tool outputs and screenshots, a long session becomes a few MB at most.
