# V1 progress

The build loop keeps this file current. Each line is one merged slice. The build order is in [v1-build-spec.md](v1-build-spec.md). Goals and what comes next are in [roadmap.md](roadmap.md).

## Goal

A working V1 that runs locally: one or more nodes on this computer, the web client served by a node, a team agent that opens a PR on GitHub, and the personal space with the Assistant.

## Slices

| # | Slice | State |
| --- | --- | --- |
| 1 | Skeleton: lease, fence, iroh mesh, node trust, local socket, service install | Done (PRs #1–#6) |
| 2a | Store: SQLite per space on the leader, command log and snapshots shipped to the bucket, restore, fence | Done (PR #7) |
| 2b | Forwarded writes over iroh to the leader, with the leader's space check | Done (PR #8) |
| 2c | Node HTTP API (axum) and OpenAPI (utoipa); the node serves the web files | Done (PR #8) |
| 2d | Bucket and referee adapters: Azure Blob and S3-compatible (S3, R2, B2, MinIO) next to the local folder; `--referee` and `--bucket` on `ether setup` and `ether up` | Done: contract suite on the folder, Azurite and MinIO (CI job `bucket`). Real Azure Blob checked on 2026-12-20 with an account key and with a container SAS (all pass). Real S3, R2 and B2 not checked yet |
| 8a | Web client skeleton: React, TanStack Query and Router, generated client; sign-in and the shell | Done (PR #11) |
| 8b | UI rows 1–7 on the real API | Done (PR #11), without the parts listed in "Not in V1 yet" |
| 3 | One run: Pi in a container sandbox, the inference gateway, step commits, a PR on GitHub | Done (PRs #8, #10). Checked with the Echo model in the Docker sandbox and in host mode. `tests/githost.rs` proves the push and the PR against a fake GitHub (CI job `resume`). A PR on github.com not yet |
| 4 | The loop: CI results and review comments back to the run; the PR card with auto-fix | Done (PRs #8, #10). `tests/githost.rs` proves it on GitHub and Azure DevOps with fake hosts: failed CI starts a fix run in the same thread that pushes a second commit; checks passed on the PR card; a review comment starts a run that pushes a third commit; the review decision on the PR card |
| 5 | Resume on another node at the last committed step | Done (PR #16): `tests/resume.rs`, a clean stop and a hard stop, with Pi and the Echo model; the CI job `resume` runs it |
| 6 | Personal space and the Assistant | Code in PR #8; checked locally with the Echo model |
| 8c | UI rows 9–10: first run and failures | Done (PR #11); the failure screens are not checked live yet |
| 7 | Azure DevOps adapter | Done: `tests/githost.rs` runs the whole loop against a fake Azure DevOps (PR, build statuses per iteration, build validation policies of the current source commit, PR threads, votes). A PR on dev.azure.com not yet |
| 9 | Entra Agent ID adapter | |
| 3b | GitHub App per deployment: an app connection (app ID, private key, installation), the app JWT (RS256), installation tokens narrowed to the run's repository and cached until 5 minutes before expiry; agent runs push and open PRs as the app's bot, a person's own token stays for their own runs. Settings, Git: "GitHub App" | `tests/githost.rs` (`the_pr_loop_works_with_a_github_app`): the fake GitHub checks the JWT with the app's public key and the PR loop runs on the installation token only; unit tests for the claims and the cache with a test clock. Not checked on github.com yet. No manifest flow: create the app by hand (below) |
| 9a | Local identity adapter, people: OIDC sign-in (authorization code + PKCE) against any standard provider set per deployment (Settings → How people sign in); an owner code, an invite or "Link my account" links a person to an issuer and subject; an unknown account without an invite is refused; claim codes still work | PR #23. `tests/oidc.rs` runs the whole flow against an in-process fake provider (discovery, JWKS, token endpoint with PKCE and a client secret): owner and invite linking, an unknown account, and a bad signature, audience, nonce or an expired token. Not checked against a real provider yet |
| 1b | Install scopes: `ether install --scope user\|system`, `ether uninstall`, `ether doctor`; user scope (scheduled task, LaunchAgent, systemd user unit) and system scope (Windows service, LaunchDaemon, systemd system unit with an `ether` user), machine folders with access for the service account and admins only; microsandbox in the machine data folder (`msb_home` in the config, pinned release 0.8.7 or `--msb`); `--from-user` moves a user-scope node; one node per data folder (`node.lock`) | Done (PR #28). Each OS's plan is a pure function, unit-tested on every OS (`install::*::tests`); `--print` shows a plan. Not run on a real computer yet: the first Windows system install confirms the virtual account with microsandbox (fallback `--account system`). See [install.md](install.md) |
| 10 | Schedules and event triggers on a project, with the missed-run and late-event policies and catch-up from GitHub and Azure DevOps from a watermark per project; the "While Ether was paused" Inbox item; a form in project Settings | PR #19. `tests/triggers.rs` drives the leader's tick with a test clock against a fake GitHub; the Azure DevOps catch-up is checked by unit tests of its parsers only |
| 6b | GitHub Copilot as a personal login: Settings, Models, "Sign in with GitHub Copilot" runs the GitHub device flow from the node (code, link, wait, then "Signed in as" and the default model). The GitHub token is the person's secret in the deployment store, so any node can serve them; the gateway exchanges it for a Copilot token, cached per person until 5 minutes before expiry, and adds the Copilot client headers. Only runs that act as that person use it; agents and other people are refused | `tests/copilot.rs` against a fake GitHub: sign-in with `authorization_pending` and `slow_down`, the stored secret, chat calls through the gateway with the Copilot token and headers, a new token after expiry (test clock), refusal for another person's run and for an agent, cancel and sign-out. Not checked against github.com yet |
| 8d | The web client as a PWA: a manifest and icons, a service worker that keeps the app shell, and the read-only copy when no node is on (a banner with the time of the copy; writes are off) | PR #24. `web/src/lib/reach.test.ts` (vitest) tests the online and offline state; `web.rs` tests the content types and cache rules. Checked in Chrome: stop the node, reload, the app opens with the banner; start the node, the banner goes |
| 8e | The offline message queue: with no node on, the composer of a thread stays on; a message waits in the browser ("Not sent yet · sends when online"), can be edited or removed, and is sent in order when a node answers. A message refused by the node (the thread is gone) shows "Not sent" with Copy and Discard. `client_id` on a posted message: a second post with the same ID in the same thread adds nothing | Done (PR #29). `web/src/lib/outbox.test.ts` (vitest): order, a reload, edit and remove, send when a node answers, no second post after a lost answer, the refused state. `tests/api.rs` (`a_repeated_client_id_adds_no_second_message`). Not checked in a browser yet |
| 8f | Settings page: "You" (name and email, a linked account, my model logins, my Git token), then this Ether (shared models, shared Git, People, How people sign in, name and who it is for), then This browser. A personal login is one row that opens to its default model, its models, "Sign in again" and "Sign out"; every backend has a default-model picker; destructive actions ask in the page first and name the effect (the agents that use a model). Server: `GET /backends` and `GET /git` list other people's personal logins and tokens to nobody, an owner included; only their person changes or removes them; a member cannot remove a shared Git connection. `POST /claim/check` says what a code does before it is used (new owner, owner sign-in, invite), so the claim form asks for a name only for a new person; `PATCH /me` changes the person's own name and email. Home checklist (row 9, owner decision 2026-12-20): the model step "Connect a model" offers "Sign in with GitHub Copilot" first; in team mode only a shared model completes it | Done (PR #31). `tests/settings.rs`: visibility and refusals for personal logins and tokens, the default model of a shared and a personal backend, the claim check (unused after a check, used, owner sign-in with no name, invite), `PATCH /me`, `has_model` in both modes. `web/src/lib/settings.test.ts` (vitest): row text, "Joined … ago", the effect of removing a model, claim code shape. Not checked in a browser yet |
| 8g | The phone layout on iPhone, in Safari and as a home-screen app: the phone shell fills the screen width (it used the class `ph`, which the design CSS uses for the desktop panel header, so the shell centered and squeezed its content); the content starts below the status bar and the notch or Dynamic Island, and the tab bar runs to the bottom edge with the home indicator in its padding (safe-area insets); the page never scrolls or bounces behind the bars; fields are 16 px on a phone, so iOS does not zoom | Done (PR #32). `web/src/layout.test.ts` (vitest): the viewport tag, the shell class, the safe-area rules. Checked with Playwright (Chromium and WebKit) at 402 x 874 with the iPhone 16 Pro insets set by hand: sign-in, Threads, a thread, Inbox, Work, a project, Settings, Agents, Nodes, with no element wider than the screen; desktop at 1440 x 900 unchanged. Not checked on a real iPhone yet |
| 8h | Sign in on a new device (owner decision 2026-12-20): "claim" is only the first setup; with an owner the page is "Sign in to Ether" with two ways, "Approve from a signed-in device" (the default: a QR code and a short code, as on the locked PairPhone board) and "Enter a code" (`ether claim` on the node, or an invite). Device pairing: `POST /pair`, `POST /pair/status` (long poll), `GET /pairings`, `POST /pairings/{id}`; every signed-in device gets an amber prompt and Settings → You → Your devices; approval signs the new device in as the approver only. Sessions renew on use (at most one write a day) and end after 30 idle days. Your devices: label from the user agent, an optional name, signed in, last used, "this device", "Sign out" per device and "Sign out of all other devices"; only your own | Done (PR #35). `tests/pairing.rs` (test clock): the happy path, deny, expiry, reuse, a wrong code, the approver is the person, a third browser cannot pick up the session or cancel the request, the limit of 20 waiting requests, a long poll that ends at the approval; renewal and idle expiry, an old session joining the list; device list privacy, sign out one and all others. `app.rs` unit tests: device labels, code shape. `web/src/lib/pairing.test.ts` (vitest): the QR link and code, the expiry line, the panel state, the row text |
| 1c | Releases: a tag `v<version>` builds `ether` for Windows x64, Linux x64 and arm64, and macOS arm64 with the web app, one archive per target, and the manifest `ether-release.json` signed with Ed25519 (`.sig`); all are assets of the GitHub release, a pre-release for a preview version. `ether release keygen`, `manifest`, `sign` and `verify`; trusted keys pinned in the binary plus extra keys | Done (PR #33). Unit tests in `release.rs` (sign and verify, a tampered manifest, the wrong key, the manifest of a folder). The workflow has not run yet: it needs the release key (see [updates.md](updates.md)) |
| 8i | New builds in the installed app, and a sign-in proxy whose session ran out: the build writes `/version.json` (the build id, also baked into the app); the app looks for a new build at start, when it comes back to the front, and every 30 minutes, and reloads into it once the new service worker controls the page, by itself when nothing would be lost (in the background, or before the person touches the app), else with "A new version of Ether is ready · Reload" (a draft, a typed form, a message that waits). At most one reload per old and new build in a session. An API call that a sign-in proxy (Cloudflare Access) redirects shows "Your sign-in to <host> expired · Sign in again", not the offline banner; Sign in again loads the same page on the same origin, so the proxy signs in and comes back | Done (PR #34). `web/src/pwa/updatePolicy.test.ts` (no information on a redirect, opaque or non-JSON answer; one reload per build pair; prompt or reload by activity), `web/src/pwa/access.test.ts` (proxy or offline, the probe, the sign-in target), `web/src/lib/reach.test.ts`; `web.rs` tests `version.json` as `no-store`. Checked in Chrome on desktop and at phone width with a local stand-in for Access: a new build reloads by itself when idle and asks over a draft; an expired session shows Sign in again, the sign-in comes back to the page; a stopped proxy still shows the offline banner. Not checked on an iPhone or behind real Access |
| 1d | Self-update: update settings of the deployment (source upstream or a mirror, policy notify, auto with a UTC window or pinned, channel, extra keys; owner only; `ether install --update-source/--update-policy` seed them). Each node checks every 6 h and on "Check now", verifies the signature, stages its archive after the SHA-256 and size check, waits for its runs to end (at most 1 h), takes the update lease (one node at a time), swaps the program and `web/`, and exits for its service manager; the new version clears the marker when it serves, and after 3 failed starts the old version is put back. `ether release mirror`; `GET/PATCH /deployment/updates`, `GET /updates`, `POST /updates/check`, `POST /updates/apply`; Settings, Updates | In review. `tests/updates.rs` against a fake release server on 127.0.0.1 (owner-only rules, check, a wrong key, a SHA-256 and a size mismatch, a tampered manifest, mirror with and without re-signing); unit tests of the policy with a test clock, the archive unpacking, the swap and the rollback with fake programs in a temp folder, the update lease; `web/src/lib/updates.test.ts`. Not run on a real install yet: the first one needs a release and a manual reinstall (see [updates.md](updates.md)) |
| 2e | Cloud storage: Settings → This Ether → Storage shows where the data lives; a short form (Azure Blob with a SAS or the account key, Cloudflare R2, S3-compatible) tests the connection, then moves the store after a confirm, with progress. The nudge "Your data is only on this computer. Add cloud storage." is a quiet line in Settings and an optional item of the Home setup list (it never counts toward "All done"), dismissable per person. `GET /deployment/storage`, `POST /deployment/storage/test`, `POST /deployment/storage/move` (owner only); `ether storage show\|test\|move`; `ether doctor` says "data only on this computer" for a folder | `tests/storage.rs`: folder to folder, Azurite (CI job `bucket`) and a real Azure container (by hand on 2026-12-20, a container SAS on a new prefix, deleted after): data written before the move reads after it, after a restart, and on a second node that starts on the new location; a failed move (a refused credential, a host that does not answer) leaves the old store in use; no answer holds a secret; a member gets 403. `ether-lease` `tests/proof.rs`: a retired lease is never taken again. `web/src/lib/storage.test.ts` (vitest): the form state. Checked with Playwright at 1440 x 900, 1230 x 770 and 402 x 874. Real R2 and S3 not checked |

## Store format (2a)

Decision 11 asks for the Litestream LTX format "where practical". For V1 the store ships a **command log** and **snapshots** instead of WAL frames:

- Every write is a typed command. The leader applies it in one SQLite transaction and gives it the next sequence number. A command must be deterministic: the leader puts IDs and times into the command before it applies it.
- About once a second the leader ships the new commands as one segment object, then writes the manifest through the fence. The manifest lists the last snapshot and the segments after it.
- A snapshot is `VACUUM INTO` a file, uploaded as one object. After a snapshot the manifest starts a new segment list.
- A new leader claims the manifest with its higher epoch, then restores: the snapshot, then each segment in order. Only segments that the manifest lists count, so a segment that a fenced leader wrote is ignored.

Why: it needs no WAL capture, it is the same on every OS, and replay is deterministic, so the tests need no timing. The patterns of sqliteless stay: the lease as the one-writer lock, restore before serving, shipping about once a second, and the fence. The cost: a backup is not readable with Litestream tools. LTX can come later as a second backup writer if needed.

## Bucket and referee

The referee (the lease of each space) and the bucket (segments, snapshots and the manifest of each store) are one interface: an object store with conditional writes and a list by prefix (`ObjectStore` in `ether-lease`). The adapters are in `crates/ether-bucket`:

| Location (in `config.json` `referee` and `bucket`, or `--referee` and `--bucket`) | Store |
| --- | --- |
| a folder path (the default) | Local disk or a NAS share. One machine only, unless the share supports file locks |
| `azure+https://<account>.blob.core.windows.net/<container>[/<prefix>]` | Azure Blob |
| `s3+https://<endpoint>/<bucket>[/<prefix>][?region=<region>]` | S3, R2 (`region=auto`), B2, MinIO (path-style requests) |

The bucket defaults to the referee. Both are a compare-and-swap on the object's ETag: `If-None-Match: *` to create, `If-Match: <ETag>` to change. Azure needs no blob lease for this, and S3 needs no lock table.

Credentials come from the node's environment, never from the repo:

- Azure: a SAS in the URL (a container SAS with read, create, write and list), or `ETHER_AZURE_SAS`, or the account key in `ETHER_AZURE_ACCOUNT_KEY`. Entra (managed identity) is not built yet.
- S3: `ETHER_S3_ACCESS_KEY_ID` and `ETHER_S3_SECRET_ACCESS_KEY` (or the `AWS_` names); the region from `?region=`, `ETHER_S3_REGION` or `AWS_REGION`, else `us-east-1`. The key needs list access to the bucket, so that a missing object is a 404.

Proof: `crates/ether-bucket/tests/contract.rs` runs one suite on every adapter: conditional writes, list with paging, two writers racing on one version (exactly one wins, five rounds), two nodes racing for the lease (exactly one leads, and again after a release), a fenced leader's manifest write refused, and a later leader restoring only the segments that the manifest lists. The folder always runs. Azurite and MinIO run when `ETHER_TEST_AZURITE`, `ETHER_TEST_AZURITE_SAS` and `ETHER_TEST_S3` point at them, as in the CI job `bucket`.

## Cloud storage

A new deployment keeps its store in a folder on the node's computer. That is enough for one computer, but the data is only there, and a second node needs a store that both reach. The owner moves the store to Azure Blob, Cloudflare R2 or any S3-compatible service from Settings → This Ether → Storage, or with `ether storage move <location>` (see [install.md](install.md)).

API (owner only; a member gets 403):

- `GET /deployment/storage`: the kind (`folder`, `azure`, `s3`), the location and the referee without a secret, `only_here` (a folder), the number of nodes, the last ship and its error, and the state of the move in progress or the last one (`move`: `idle`, `running`, `done` or `failed`, the step, objects copied of the total, the error, warnings). The web app reads it every second while a move runs.
- `POST /deployment/storage/test` with `{location, credential}`: a test that removes what it wrote. It checks the server clock, a conditional create (a second create must be refused), a read, a conditional replace (a stale one must be refused), a list, a missing object, a lease race between two electors, and a delete. The answer says what passed and, in words, what failed ("the SAS has no write permission", "the credential was refused …", "container not found: create the container first …").
- `POST /deployment/storage/move` with the same body: starts the move and answers with its state.

The credential is one of `{"kind": "azure_sas", "sas"}`, `{"kind": "azure_key", "account_key"}` or `{"kind": "s3", "access_key_id", "secret_access_key"}`. A SAS in the location URL is taken out of it and kept as the credential.

Where the secret lives: in `storage.key` in the node's data folder, written so that only the owner of the file reads it (mode 600 on Linux and macOS; on Windows the data folder's own access). `config.json` keeps the location without a secret. No answer of the API, no log line and no `Debug` output holds it (HTTP errors are logged without their URL, so a SAS in a URL does not leak). The secret is not sent to other nodes: a second computer gets the location and its own credential when it is set up, with `ether setup --referee <location>` (or `ether up --referee`) and the credential in `ETHER_AZURE_SAS`, `ETHER_AZURE_ACCOUNT_KEY` or `ETHER_S3_ACCESS_KEY_ID` and `ETHER_S3_SECRET_ACCESS_KEY`; setup keeps it in that node's `storage.key`.

The move, on the node that leads every space:

1. Test the new location as above. It must hold no Ether store yet (an empty container or a new prefix).
2. Refuse while another node is online, or while a lease of the old store is held by another node: stop the other nodes first, move, then set them up with the new location. There is no copy of the store from node to node without a shared store.
3. Pause writes (they wait; reads go on), save a snapshot of each space, and copy every object of the referee and the bucket. Each copy is a conditional create, read back and compared. If anything fails, the move deletes what it wrote, the old store stays in use, and the state is `failed` with the reason.
4. Save the credential in `storage.key` and the new location in `config.json`.
5. Retire each lease of the old store: the leader writes the record with `moved` set to the new location, through its own fence. An elector that reads a retired lease never takes it again, so a node that still has the old location (an old config, a stale node) cannot become a second leader on the old store; it logs that the store moved.
6. Take the leases on the new store and go on. Writes resume there.

The old store stays as it was, with retired leases; the owner can delete it later. Not built: moving while other nodes run (they would need the credential over the mesh), Entra (managed identity) for Azure.

The nudge: when the store is a folder, Settings shows "Your data is only on this computer. Add cloud storage." under Storage, and the Home setup list has an optional item for it that does not count toward "All done". "Not now" hides both for that person (`storage_nudge_dismissed` on the person, through `PATCH /me`). `ether doctor` reports a folder store as "data only on this computer".

## Run it locally

```
cargo build -p ether
target/debug/ether up                  # microsandbox if `msb` runs here, else Docker
target/debug/ether up --sandbox host   # tests only: Pi runs as a plain process, no sandbox
```

The node pulls the sandbox image (`ghcr.io/nquandt/ether-sandbox`, built by CI from `sandbox/Dockerfile`) into microsandbox one time. If the pull fails, it builds the image with Docker and loads it (`msb load`). With no sandbox driver, the node starts with 0 slots: it serves the web app and leads, and runs no agents. `--sandbox`, `--http`, `--referee`, `--bucket` and `--base-url` change the setting of an existing data folder: the node saves the new value in `config.json` and prints the change. A flag left out keeps the saved value.

`ether up` makes a one-node deployment in the data folder: the referee, the bucket and (for a try-out only) the owner key. It prints a claim link. Open it, then add a model in Settings. The **Echo** model needs no account: it writes one file and asks one question when the task says "ask me".

Runs use Pi (`@earendil-works/pi-coding-agent` 1.5.2) in RPC mode. Pi calls models only through the node's gateway at `/gw/<run token>/`, so no model key or Git token is in the sandbox. The node clones, commits and pushes outside the sandbox.

## Not in V1 yet

From the locked boards, the web client does not have these yet: the GitHub App user token for a person ("via Ether"; a person connects a token), creating the GitHub App from Ether (the manifest flow), the Terminal and Preview tabs, comments on a line, "Ask the project", the Overview tab, the bench score, node standby and node events, QR pairing of a node (`ether pair`; the QR sign-in of a new device is done), the store-degraded banner, voice input and Quick chat.

## The web client with no node on

- The node serves `index.html`, `sw.js`, the manifest and `version.json` with `Cache-Control: no-store` and with no `Last-Modified` or `ETag` (it also ignores `If-Modified-Since` for them): behind Cloudflare the `ETag` is dropped, and an update or a rollback can install a file whose time is not later than the browser's copy, so a 304 kept the old page after the first self-update. The hashed files under `/assets/` are kept for a year.
- The service worker (`web/sw.js`, filled in by the build) keeps the app shell: `index.html`, the assets, the manifest and the icons. A page load asks the node first. It never answers an API call.
- The read-only copy of the data is the query cache that the browser keeps (localStorage, one week). When calls get no answer, the app shows "Ether is paused. No node is on: you see the copy from 14:02. Changes are off; new messages wait here." Text fields and buttons that change data are off, and a write is refused without a call, except the composer of a thread (below). When a node answers again, the banner goes and the app fetches again.
- The offline message queue (`web/src/lib/outbox.ts`): every message from the composer of a thread goes into a queue in localStorage, one per person and deployment (`ether-outbox:<deployment>:<person>`). With a node on it is sent at once ("Sending…"); with none it waits, faded in the thread, with "Not sent yet · sends when online", Edit and Remove. When a node answers, the queue is sent in order, one message at a time; a message that is being edited holds the ones after it. Each message has a client ID, so a message whose answer was lost is sent again without a second copy. If the node refuses a message (the thread is gone, or the person no longer sees its space), it shows "Not sent" with the reason, Copy and Discard, and the next messages still go. Other tabs see the same queue. A new thread, answers to a question, Retry and every other write stay off with no node on.
- New builds: the build writes `version.json` with its build id (`ETHER_BUILD_ID` sets it; else a time and a random part), and the node serves it with `no-store`. The app (`web/src/pwa/updater.ts`) checks it at start, when the app comes back to the front (an iPhone home-screen app resumes from memory and never loads again by itself), and every 30 minutes. A new build reloads the page only after the new service worker controls it, by itself when nothing would be lost, else with "A new version of Ether is ready · Reload". A redirected, opaque or non-JSON answer is no information, and a reload happens at most once per old and new build in a session, so it never loops. The service worker never keeps or answers `version.json` or `/cdn-cgi/`.
- A sign-in proxy in front of the node (Cloudflare Access): its session runs out, and every request gets a redirect to its login page. The API calls follow no redirect, and the node's API never redirects a call, so a redirect means the proxy; a call with no answer while the device is online fetches `version.json` once, and a redirect there means the proxy too. The app then shows "Your sign-in to <host> expired · Sign in again" instead of the offline banner. Changes are off, and messages wait in the outbox as offline. Sign in again loads the same page on the same origin (with `?reauth=1`), which the proxy sends to its login and back; the new page fetches again and sends the outbox. It never starts by itself. Nothing names a proxy or a host, so with no proxy (localhost, a LAN, Tailscale) nothing changes. The manifest is fetched with credentials (`crossorigin="use-credentials"`) so the proxy lets it through. Whether the login stays in the window of an iPhone home-screen app is not checked on a device yet.
- A service worker and install need a secure origin: `localhost`, or HTTPS. On a plain `http://` LAN address the app works, but does not install or open with no node on.
- Not yet: push notifications, and a new thread written offline.

## Sign in on a new device

The first person claims Ether with the code that `ether setup` prints (the claim page, `/claim`). After that, the page is **Sign in to Ether**, with two ways:

- **Approve from a signed-in device** (the default). The new device asks the node for a pairing request (`POST /pair`) and shows a short code (`K7F-29Q`, 6 characters) and a QR code of the approval link (`/pair/<id>`), as on the locked PairPhone board. Every signed-in device of the deployment gets a prompt: an amber banner, and the request in Settings → You → Your devices: "A new device wants to sign in as you · Safari on iPhone · 2m ago · code K7F-29Q · Approve / Deny". Scanning the QR code with a signed-in phone opens the same question as a page. Approve only if both screens show the same code. The approval signs the new device in as the person who approves it; the approver chooses nothing else. The new device waits with a long poll (`POST /pair/status?wait=25`; the node answers when the request changes) and is signed in by that answer.
- **Enter a code.** `ether claim` on the node prints a sign-in code for the owner: the recovery path when no device is signed in. An invite (Settings → People) makes a member. The form asks for the code first; the node says what the code does (`POST /claim/check`, which answers only for a valid unused code and does not use it), and the form asks for a name and email only when the code makes a new person. An owner code signs the owner in ("Welcome back, <name>"). The links of owner codes and invites open `/sign-in?code=…` once the deployment has an owner.

A person changes their own name and email in Settings → You (`PATCH /me`).

### Sessions and your devices

A session is one device. It renews on use: at most once a day the node records the use and moves the expiry to 30 days later, so only a device that is not used for 30 days is signed out. The cookie itself lives up to 400 days; the node decides. Settings → You → Your devices lists your own sessions (`GET /me/devices`): the label from the user agent at sign-in ("Chrome on Windows"), an optional name, when it signed in and was last used, and "this device". Each has "Sign out" (`DELETE /me/devices/{id}`), and "Sign out of all other devices" (`POST /me/devices/sign-out-others`) keeps only this one. Nobody sees or ends another person's devices, an owner included.

### Pairing: the threat model

What the pairing protects against, and how:

- **Someone else's browser takes the session.** The request ID is public (it is in the QR link and the prompt). The new device also gets a 256-bit secret in an HttpOnly, SameSite=Strict cookie scoped to `/api/v1/pair`; the node keeps only its SHA-256. Only a status call with the secret picks up the approved session, and the pick-up is atomic and single-use. Page script cannot read the secret, and the approver never sees it.
- **An attacker starts a request and hopes someone approves it** (approval fatigue, or a QR code sent from afar). Approval signs the device in as the approver, so a careless approval gives the attacker that person's access. The defense is the code: the prompt says to approve only if the new device in front of you shows the same code, and the approval carries the code it showed, so the node refuses an approval of a request with another code. The code is not a secret: it only links the two screens. A prompt shows the device label and the time, never who started it.
- **Replay and late answers.** A request expires 10 minutes after it starts, is answered once (approve or deny), and is picked up once. A denied, expired or used request gives nothing.
- **Approving as someone else.** Only a signed-in person can answer, and the answer has no person field: the device always becomes the approver.
- **Prompt spam.** At most 20 requests wait at one time in a deployment (then `429`), and a new request from the same browser replaces its old one. Leaving the page for "Enter a code" removes the request. An attacker who fills the 20 places blocks pairing for up to 10 minutes; `ether claim` and invites still work.
- **Not covered.** A person who approves without comparing the code. A signed-in device that is stolen and unlocked can approve new devices, as it can use Ether; sign it out from another device in Your devices. The prompt shows to everyone signed in, so people see that a device waits, but not who.

### OIDC

With an OpenID Connect provider set in Settings → How people sign in, the sign-in page shows "Sign in with <provider>". The first sign-in of an account needs a code: an owner code links the owner, and an invite link makes a member and links the account. After that the account alone signs the person in. A person has one linked account; an owner code with another account moves the owner to it. Register the redirect URL that Settings shows (`<public origin>/api/v1/oidc/callback`) at the provider.

## Connect a GitHub App

Agents push and open PRs as the deployment's GitHub App. Make the app by hand on GitHub (Settings, Developer settings, GitHub Apps, New GitHub App; or the same under an organization):

1. A name and a homepage URL (any). Turn off the webhook (Ether polls).
2. Repository permissions: Contents read and write, Pull requests read and write, Checks read, Issues read, Metadata read.
3. Create it, note its App ID, and generate a private key (a `.pem` file).
4. Install the app on the account or organization, on the repositories that agents may use.
5. In Ether: Settings, Git for this Ether, Connect, GitHub, GitHub App. Enter the App ID, paste the key, and give either the installation ID (the number at the end of the installation's settings URL) or one repository where the app is installed.

Ether checks the key and gets one installation token before it saves the connection. The key is a secret of the deployment; tokens never go into a sandbox.

Azure DevOps build validation policies count as checks of a PR next to the statuses: Ether reads the PR's policy evaluations, so the token needs Code (read) for them.

## Sign in with GitHub Copilot

A person's Copilot plan can be the model of their own threads (the personal space, the Assistant, projects that act as them). Never an agent's, never another person's.

1. Settings, You, My model logins, **Sign in with GitHub Copilot** (or the model step of the setup list on Threads home). The node asks GitHub for a device code and shows it with the link (`https://github.com/login/device`).
2. Enter the code on GitHub and approve. The node polls GitHub at the interval that GitHub names (longer after `slow_down`); the page follows the node.
3. The login shows as one row: GitHub Copilot · <login> · Personal · you · the default model · N models. Open it to pick the default model, see all models, "Sign in again" or "Sign out" (removes the login and its token, after a confirm). Nobody else sees the row, an owner included.

The node keeps the device code in memory, so the page must stay on the same node until the sign-in ends. The GitHub token (scope `read:user`) is a secret of the deployment store. For a Copilot plan on GitHub Enterprise or for a test, set `copilot_hosts` in `config.json` (`github`, `github_api`, `api`) or `ETHER_COPILOT_GITHUB`, `ETHER_COPILOT_GITHUB_API`, `ETHER_COPILOT_API`. Claude models go through Copilot's messages API, the newer GPT, Grok and MAI models through its responses API, the rest through chat completions. Ether does not turn on models that the account's policy leaves unconfigured; turn them on in GitHub's Copilot settings.

## Needs from the owner

- Done 2026-12-20: the release signing key (the secret is set; the public key is pinned in `release.rs`).

- Done 2026-12-20: a GitHub App on a test repository with a CI check; a real run opened a PR through the app and its checks passed.
- An Azure DevOps project with a build validation policy on the target branch, for the check on dev.azure.com.
- A model credential for real runs: an API key (Anthropic, OpenAI or an OpenAI-compatible endpoint) added in Settings, "Sign in with GitHub Copilot" in Settings, You (a GitHub account with a Copilot plan), or `pi auth login <provider>` on the node for a personal Pi login.
- A real GitHub Copilot sign-in to check the device flow, the model list and a run on github.com (see "Sign in with GitHub Copilot"). The design asks to confirm with GitHub that a server holding the token for a harness is allowed before we depend on it.

Local first: the bucket and the referee are local folders by default. Azure Blob and S3-compatible stores are adapters (see "Bucket and referee"); a domain or Cloudflare come only when a slice needs them.
