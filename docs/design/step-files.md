# Step files: what a checkpoint saves besides the diff

A run must resume in the middle of a turn, on another node, in a new sandbox, with the agent's real working state. The checkpoint after each model message and each file-changing tool call ([remote-runner.md](remote-runner.md), section 2) held the harness session and a diff. This adds, at the same steps: Git-ignored files, secret files, local commits with branch, HEAD and staged state, a keep folder, and a list of what was not saved.

## Format

At each step the runner builds a **manifest**: a small JSON document that names everything of the step.

| Field | Holds |
| --- | --- |
| `repos` | one entry for each repository: `host`, `name` (owner and name) and `folder` below the work folder, and what is saved of it (the next six rows). A project with one repository has a list of one. In a manifest of an older version the folder is `""`: it goes back into the repository's folder |
| `repos[].start`, `base` | the commits that the change is against |
| `repos[].files` | the repository's ignored and secret files: path from its folder, mode, size and pieces; or the target of a symlink |
| `repos[].patch` | the change against the start commit, as bytes (the same as the checkpoint's `diff_start`) |
| `repos[].given` | only of a subagent: the patch that it started with, the change of its parent; `null` if there was none. Not there if it is not known. The parent needs it to take the change ([helpers.md](helpers.md#take-the-change-of-a-subagent)) |
| `repos[].git`, `git_lost` | HEAD, its branch, the local branches, the staged state, and a Git pack with the commits that the start and the base do not have; none if there is nothing beyond the start. Or why it is not there |
| `files` | the files outside of every repository: the keep folder, and in a work folder with no repository every file |
| `clones` | folder, URL (without user name, password and query) and commit of other repositories in the work folder, that the agent cloned or made. Their content is not saved |
| `skipped`, `caches` | what was not saved and why; the cache and build folders left out |

Content is cut in **pieces** of 1 MiB. The runner sends a piece in `file_put`; the node writes it and answers `file_ref` with a new, random **ref**. The manifest names pieces by ref and SHA-256; a sealed piece has no hash there, because the hash of a short secret can be guessed. The manifest is itself stored as pieces, and the checkpoint carries only their refs (`files.manifest`).

**Several repositories.** A project has a list of repositories, side by side in the work folder: `repos` has one entry for each, with its own folder, start, change, commits and files ([several-repositories.md](several-repositories.md)). At a restore the runner takes the entry that has the host, name and folder of a repository of the sandbox, and tells the agent about an entry with none. The limits and the lists `skipped` and `caches` stay for the whole work folder, with paths from there. A clone in `clones` that is a repository of the project moves to `repos`. The node reads only the refs, of every entry, so it needs no change.

**Atomic.** The runner sends the checkpoint only after the node confirmed every piece it names. The node writes `files` into the run's `runstate` in the same `RunCommit` as the session, so session and files count together or not at all. If the manifest cannot be stored, the runner sends no checkpoint for that step: the older one, with its older session, stays the newest. A single piece that the store refuses makes that file "not saved" for this step, and the next step tries again.

**Incremental.** The runner keeps, per file, size, mtime, ctime and the pieces it sent. An unchanged file is not read. A changed one is read, and only pieces with another hash are sent. A manifest that is equal to the last one is not sent again. A file whose mtime is within 2 s of the last look is hashed again, because a second write in the same clock tick would not show.

**The connection.** A piece is not durable and never enters the spool; the file on disk is the copy. At most 8 pieces are in flight, so other frames go between them. After a break the runner sends the unanswered ones again. While it waits, it stops reading the harness's output, as with a full spool. `cancel` and `stop` do not wait for an upload.

## Storage

Pieces are objects in the deployment's bucket, next to the space logs: `files/<space>/<thread>/<ref>`. They are not in the space store (SQLite), whose log would carry them for good. A storage move copies them, because it copies every key. When the stores of the deployment are encrypted, a piece that holds no secret file is sealed too, with the key of its space, and its object has `.sealed` at the end of the name ([architecture.md, What the bucket shows](../architecture.md#what-the-bucket-shows)). The ref in the manifest is the same.

**Removal.** A ref is given out once and never names other content. The runner names in a manifest only refs of the manifest before it, or new ones; so a ref that a committed manifest no longer names is never named again. After each commit the node therefore deletes the refs of the last manifest that the new one does not name. No lock is needed, and a gateway that lost the run cannot delete what the next one uses. Pieces that no commit ever named (a crash during an upload) go when the next run of the thread starts: before its sandbox exists, the node lists the thread's prefix and deletes what the newest manifest does not name. Deleting the thread deletes the prefix. A store credential with no right to delete keeps working: the old pieces then stay, and the node logs it.

The newest state stays until the thread is deleted. The next run of the thread starts from it. A run on a new branch (the PR was merged) takes the files and not the commits or the diff.

## What is saved

- **Ignored files**: what `git ls-files --others --ignored` lists. In a work folder with no repository: every file.
- **Left out**: folders named `node_modules`, `.venv`, `target`, `dist`, `build`, `.next`, `.cache` and so on ([scan.ts](../../runner/src/scan.ts), `CACHES` and `BUILD`). `BUILD` names count only where Git ignores them. Another repository inside the work folder is in `clones`, with at most 20 entries: Git is asked for its URL and commit only when its `HEAD`, reflog or config changed.
- **Keep folder**: `.ether/keep/` in the work folder, outside of every repository. The instructions tell the agent about it. Neither the size per file nor the cache names count there; the total does.
- **Limits**: 20 MiB per file, 500 MiB and 20,000 files in total, 1 MiB per secret file, 100 MiB for the pack. Constants in [ether-checkpoints](../../crates/ether-checkpoints/src/lib.rs), sent in the stage. The node does not trust the runner with them: one run can hold at most 2 GiB and 60,000 pieces in the store (two full steps, because the old pieces go after the new ones), has 8 calls at work at the same time, and gets an error above 32 open calls. A file over such a limit stays out of the step, like a file that the store did not take.
- **Never**: the runner's state folder, `.git`, sockets and devices, symlinks that lead out of the work folder. Ether's tokens are in none of the saved places: the runner token leaves the environment at the start, and Git and models go through the node.

## Secret files

**Which**: by name: `.env` and `.env.*`, `*.pem`, `*.key`, `*.p12`, `*.pfx`, `*.jks`, `*.keystore`, `id_rsa` and its kind, `credentials`, `credentials.json`, `.npmrc`, `.pypirc`, `.netrc`, `.git-credentials`. Not templates (`.env.example`, `.sample`, `.template`, `.dist`, `.defaults`) and not `*.pub`.

**Before this change** an untracked secret file that Git did not ignore went into the diff that people see and, by `git add -A`, into the shipped commit.

**Now** a secret file that the start commit does not have is kept out of the diff, the numstat, the staged tree and the shipped commit, and is saved sealed. Two names need a look at the content, so that a normal repository file stays one: `.npmrc` is secret only with a literal token or password, and `.pem` only with a private key.

- A secret-named file that the repository **tracks** at the start stays an ordinary file, changes included. The people of the repository chose that.
- If the agent **committed** a secret file, the pack is stored sealed, and ship replaces the local commits with one commit without the file, because the history would carry it.
- The answer to ship names the files that were kept out, and the run shows them as a step. Paths only.

**Encryption.** AES-256-GCM in the node, before the bytes go to the bucket. The additional data binds each piece to its deployment, space, thread, owner (the identity the run acts as) and ref. The node reads only below the run's own thread. A run that acts as someone else cannot open them.

The key of a space, which seals its store, does not take the place of this one: these pieces are bound to the owner of the run too, and they were sealed before stores were.

### The key

The same key encrypts the stores in the bucket when that is on: always by default with a key from 1, 2 or 3, and only by a setting with key 4 ([architecture.md](../architecture.md#what-the-bucket-shows)). **Then all data is lost without it: keep a copy.**

No person makes or copies the key. A node seals with the first of these that it has:

1. `ETHER_CHECKPOINT_KEY`, 32 random bytes in base64 (or `checkpoint_key` in the node's `config.json`). Optional, for a team that wants to choose the key. A host sandbox does not inherit it.
2. A key from the Entra token key, which already seals people's refresh tokens and lives in Key Vault.
3. The Key Vault secret `ether-checkpoint-key`. The Azure template makes it at the first deployment and never changes it later. The container reads it at start and keeps it in memory.
4. The key that the nodes made. The first local node of a deployment makes 32 random bytes at its first start and keeps them in `checkpoint.key` in its data folder (only the node's user can read it).

The key that seals is derived from 1, 2 and 3 with HMAC-SHA-256 and a label of its own. This order is also the order in which the sources were added. So an upgrade does not change the key of a deployment that had one.

**A node opens a file with any key that it has.** So files stay readable after the deployment gets another key.

**The record** `checkpoint-key.json` in the referee names each key by an ID (an HMAC of the key, so it says nothing about the key) and lists the nodes that have it. It never holds the key: a key in the same bucket as the ciphertext would protect nothing. The write is conditional. When two new nodes start together, one write wins; the other node drops its key, which sealed nothing yet, and asks for the winner's.

**A node that lacks a key of the record asks a node that has it, over the mesh**: at its start, then every 10 seconds until it has the key. The connection is encrypted between the two nodes. The node checks the ID of the key that it gets. So a node that joins, or that was away when the key was made, gets it while a node that has the key runs.

**Who gets the key.** The node that is asked checks all of these ([mesh.rs](../../crates/ether-mesh/src/mesh.rs), [checkpoint_key.rs](../../crates/ether-keys/src/checkpoint_key.rs)):

- the connection proves the node key of the caller;
- the caller shows a certificate for that node key, signed by the deployment's owner and not expired;
- the owner has not removed the caller;
- the certificate allows every space. The key opens the secret files of every space, so a node that is limited to some spaces does not get it.

A runner or a sandbox has no node key and no certificate, and it does not reach the mesh. No HTTP route, no local socket and no log gives the key.

**Without a key, no secret file is saved.** The files are listed as not saved, with that reason. This is so on:

- a node that waits for the key, because no node that has it runs now;
- a node that is limited to some spaces;
- a container with no secret in Key Vault and no other node to ask. A container does not make a key, because its disk does not last.

**When a key is lost.** An encrypted store does not open again without its key, and no node makes a new one for it. The rest of this part is for a clear store. If the owner removed every node that had a key, no node can have it any more. The next local node then makes a new key. Files that the lost key sealed stay closed. If the only computer with the key is gone, remove its node.

**Not built: a new key after a removal.** A removed node had the key and may still know it. It also needs read access to the bucket to use it, so take that access away. To change the key by hand, set `ETHER_CHECKPOINT_KEY` on the nodes; old files still open.

## Restore

The runner clones as before, then:

1. applies the patch, if the branch is still at the start of the manifest;
2. brings the local commits back: it unpacks the pack, sets the branches and HEAD, and reads the staged tree into the index. The work tree is not touched, so if this step fails, the content is there as an uncommitted change, as before;
3. writes the files. An existing file is never overwritten: the branch may have it by now;
4. puts a note after the text of the next turn: what was not saved, what could not be restored, which cache folders are gone.

A path must be relative, without `..`, `.git`, a drive, a backslash or a reserved name on Windows. No parent may be a symlink. A file is written next to its place under a new name and renamed. Modes come back without setuid, setgid and sticky. A symlink comes back last, and only if it stays in the work folder. Each piece is checked against its hash, a sealed one by its encryption.

A manifest that is missing falls back to the saved diff, with a note. A store that does not answer fails the start, and the run can be retried: it must not go on with half its files.

When the turn was shipped, the branch is past the start of the manifest. Then the run branch has the commits already, and only the agent's other local branches come back. "Local commits" is in the note only if their last one is not in the branch.

**When the message kept its changes** (`git.kept` in the stage), the change is in no branch, so it must come back:

- no run branch on the remote: the runner checks out the saved start commit and applies the patch there, also when the base has moved on. The local commits fit too;
- a run branch that has moved on: a three-way merge onto it. Conflicts go to the agent in the note; a run that only ships stops with an error;
- a patch that Git cannot merge goes to `.ether/keep/kept-changes.patch`, and the note says so.

## In a kept sandbox

The next turn of a thread can go on in the sandbox of the last one ([remote-runner.md, section 15](remote-runner.md#15-keep-the-sandbox-between-turns)). Its work folder has the files already, and they may be newer than the store: a background process of the agent may have written after the last checkpoint.

- **Nothing is read and nothing is written back.** The runner does not load the manifest and restores no file, commit or change.
- **Only changes are sent.** The runner takes over the state of the run before: known files, pieces and the last manifest. A file that changed while the sandbox was idle goes with the first checkpoint of the next run.
- **Only what the committed manifest names.** The node deletes every other piece (after a commit, or in the sweep of a later run). So the runner takes over only the pieces that its last manifest names, and forgets those of a step that failed. If the manifest in the stage is not its last one, it answers `ready` with an error, and the node uses a new sandbox, which restores from the store.
- **No sweep before a reuse.** Pieces that no commit named stay until the thread gets a new sandbox or is deleted.
- **The owner is the same.** The acting identity and the person are in the fingerprint of the kept sandbox, so another owner gets a new sandbox, where the sealed pieces of the first one do not open. The secret files in the first sandbox go with it.
- **An idle sandbox has no step files.** The node takes no piece from it and gives it none until the next run.
- **Changes that the message kept** stay in the work folder, with their local commits, and are saved again ([remote-runner.md, section 15](remote-runner.md#15-keep-the-sandbox-between-turns)).
- **What the run did not ship.** The agent's other branches in the kept repository count as local commits of the new run and are saved again. If the run branch has a commit that was never pushed (made after the ship), the runner refuses, and a new sandbox is used.

Tests: [kept.test.ts](../../runner/test/kept.test.ts), [next.test.ts](../../runner/test/next.test.ts), and on the node [kept.rs](../../crates/ether-e2e/tests/kept.rs) (`step_files_go_on_with_a_kept_sandbox_but_not_to_another_person`).

## Compatibility

All additive in protocol 2: frames `file_put` and `file_get` up, `file_ref` and `file_data` down; the optional `files` in `stage`, in the checkpoint and `kept_out` in `shipped`.

| Runner | Node | Result |
| --- | --- | --- |
| old | new | the runner ignores `stage.files` and sends a checkpoint without `files`: session and diff, as before |
| new | old | no `files` in the stage, no `file_ref` in the `ops` of `welcome`: the same. Secret files stay out of the diff and the commit all the same |

## Cost

One Git listing of ignored files, a few short Git calls for the refs and the index, and one `lstat` per saved file.

Measured with [step-cost.ts](../../runner/test/step-cost.ts) on a Windows computer (where a process start is slow) with other work on it, the store in memory: 3,000 tracked files, 40,000 files in `node_modules`, 300 ignored files of 10 KB. The first step is one run; the others are medians of 15.

| Step | The diff | Step files, added | Sent |
| --- | --- | --- | --- |
| the first one | 727 ms | 285 ms | 302 pieces, 3 MB |
| nothing changed | 349 ms | 55 ms | nothing |
| one ignored file changed | 323 ms | 55 ms | 2 pieces, 46 KB |
| one local commit | 146 ms | 162 ms | 3 pieces, 51 KB |

`node_modules` is not walked: Git gives an ignored folder as one name. Before this change the diff took 2,035 ms with nothing changed: its temporary index had no file times, so Git read every tracked file again. It now starts as a copy of the repository's index, so a step takes less time than before. The times vary with the load of the computer: a second run on the same one, with more other work, had 1,621 ms and 110 ms with nothing changed. The time to send is not in the numbers; it is the round trip to the node and its store for the changed pieces, 8 at a time, and none with no change. The manifest is sent whole when it changes: 45 KB for 300 files, about 3 MB at the limit of 20,000.

## Not covered

- The content of other repositories in the work folder: only named.
- A merge, rebase or cherry-pick under way, stashes, tags, and Git configuration.
- Installed tools, caches and processes outside the work folder.
- Empty folders, hard links as links, extended attributes, and the executable bit of files saved on Windows.
