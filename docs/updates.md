# Releases and updates

## Releases

A release is a run by hand of `.github/workflows/release.yml` on `main`, on GitHub-hosted runners: merge the new version (`[workspace.package] version` in `Cargo.toml`), then `gh workflow run release.yml -R nquandt/ether`. A failure in a step uses up no version: fix it and run it again. On another branch the run is a trial that publishes nothing.

1. The tag `v<version>` must not exist, or the release stops. Every test runs on Linux, Windows and macOS (`ci.yml`); if one fails, there is no release.
2. The web app is built once (`web/dist`).
3. `ether` is built in release mode for each target, and packed with the web app:

| Target | Runner | Archive |
| --- | --- | --- |
| `x86_64-pc-windows-msvc` | `windows-latest` | `ether-<version>-<target>.zip` |
| `x86_64-unknown-linux-gnu` | `ubuntu-22.04` | `ether-<version>-<target>.tar.gz` |
| `aarch64-unknown-linux-gnu` | `ubuntu-22.04-arm` | `ether-<version>-<target>.tar.gz` |
| `aarch64-apple-darwin` | `macos-latest` | `ether-<version>-<target>.tar.gz` |

   Each archive holds one folder, `ether-<version>-<target>/`, with `ether` (or `ether.exe`) and `web/dist`.

4. When all tests and builds passed, the server image and the sandbox image go to GitHub Container Registry. They come before the release, because a node that updates pulls the sandbox image at once.
5. The Linux x86_64 binary of the release writes the manifest and signs it (`ether release manifest`, `ether release sign`), then checks the signature with the key pinned in that same binary (`ether release verify`). A release whose key the binary does not pin stops here.
6. The last step makes the tag `v<version>` and the GitHub release. The archives, `ether-release.json` and `ether-release.json.sig` are its assets. A version with a pre-release part (`v0.2.0-rc.1`) is a preview release and is marked as a pre-release on GitHub.

### The manifest

`ether-release.json`:

```json
{
  "version": "0.2.0",
  "channel": "stable",
  "published": "2026-12-20T10:00:00Z",
  "notes_url": "https://github.com/nquandt/ether/releases/tag/v0.2.0",
  "artifacts": [
    {
      "target": "x86_64-pc-windows-msvc",
      "url": "ether-0.2.0-x86_64-pc-windows-msvc.zip",
      "sha256": "…64 hex digits…",
      "size": 12345678
    }
  ]
}
```

- `channel` is `preview` for a version with a pre-release part, else `stable`. A manifest whose channel does not match its version is refused.
- `url` is relative to the manifest (the file name next to it), so a copy of the release folder works anywhere and the signature stays valid. A full URL is allowed too.
- `ether-release.json.sig` is the Ed25519 signature over the exact bytes of `ether-release.json`, in base64 on one line.

### Keys

- The private key is the 32-byte Ed25519 seed, in base64 on one line. The same text is the GitHub secret `ETHER_RELEASE_SIGNING_KEY`.
- The public key is the 32-byte Ed25519 public key in base64.
- A node trusts a manifest that any trusted key signed: the upstream keys pinned in the binary (`UPSTREAM_KEYS` in `crates/ether-release/src/lib.rs`) and the extra keys of its deployment (a company that vets and re-signs releases). A build with no pinned key trusts only the deployment's keys.

Commands (the same in CI, on a release computer and for mirrors):

```
ether release keygen --out <dir>          # writes <dir>/ether-release.key (owner only) and .pub; prints the public key only
ether release manifest --dir <dir>        # lists the archives in <dir> into <dir>/ether-release.json
ether release sign --manifest <file> --key <keyfile>     # or --key-env <VAR>; writes <file>.sig
ether release verify --manifest <file> [--key <public key>]... [--no-upstream]
```

### Release key: one-time setup

On the owner's computer (not a shared one):

1. `ether release keygen --out <a private folder>`. It prints the public key. The private key file is readable by you only (mode 0600; on Windows, an access list with your account only).
2. Put the private key into the repository secret, from the file, so it never shows on screen: `gh secret set ETHER_RELEASE_SIGNING_KEY -R nquandt/ether < <a private folder>/ether-release.key`
3. Put the public key into `UPSTREAM_KEYS` in `crates/ether-release/src/lib.rs`, run `cargo test -p ether release` (the test checks every pinned key), and merge it. Releases built after that commit accept manifests signed with the key.
4. Keep the private key file offline (a password manager or an encrypted drive). With it lost, make a new pair, pin both public keys for one release, then remove the old one.

Rotation: add the new public key next to the old one, release, switch the secret, release again, then remove the old key.

### Code signing

The archives are not code-signed yet (no Authenticode on Windows, no Developer ID or notarization on macOS). The Ed25519 manifest proves where a release comes from for the updater; a person who downloads an archive by hand sees the OS's warning for an unsigned program.

## Updates

Each node updates itself from signed releases. The deployment's update settings (in the replicated store, one object) say where releases come from and when they apply; only an owner changes them, in Settings, Updates, or with `PATCH /api/v1/deployment/updates`.

| Setting | Values | Default |
| --- | --- | --- |
| Source | `upstream` (the GitHub releases of `nquandt/ether`), or a mirror: a URL or a folder path | `upstream` |
| Policy | `notify`: show the new version, update on "Update now"; `auto`, with an optional UTC window `HH:MM-HH:MM`: update by itself (outside the window it downloads and waits); `pinned:<version>`: every node goes to exactly this version, up or down | `notify` |
| Channel | `stable`, or `preview` (pre-releases too) | `stable` |
| Extra keys | public keys (base64) trusted next to the keys pinned in the binary | none |

`ether install --update-source <upstream|mirror:URL> --update-policy <notify|auto|auto:02:00-04:00|pinned:0.2.0>` writes these into the node's `config.json` (`update_seed`). The node puts them into the deployment only if the deployment has no update settings yet: settings an owner made always win.

### What a node does

1. **Check**, 10 minutes after it starts, then every 6 hours, and at once on "Check now" (`POST /updates/check`; the other nodes check within a minute). It reads the manifest of the newest release of its channel (or of the pinned version), and checks its signature with the trusted keys. A manifest with a bad signature is not used; the node shows the error.
2. **Decide** with the policy. Only a newer version counts (semver), except a pinned one. A version that failed to start on any node is not applied again by the policy; "Update now" tries it again.
3. **Stage**: download the archive of its own target, check its size and SHA-256 against the manifest, and unpack only `ether` and `web/` into `<program>/staged/<version>/`. A mismatch deletes the download. Only one staged version is kept.
4. **Wait** until no run is running on the node, at most one hour; meanwhile the node takes no new run.
5. **Take the update lease** in the store: one node of a deployment updates at a time. The lease ends when the updated node serves again, or after 30 minutes.
6. **Swap** in the program folder: the running program is renamed to `ether.old` (`ether.old.exe`) and `web/` to `web.old/`, the staged ones move in, and `pending-update.json` says from which version to which. The node shows `applying`, and tells the open browsers with a `restart` event on `/events` (the new version). Then the node stops cleanly and the new program starts (see the table below).
7. **Confirm**: when the new version serves, it deletes the marker, `ether.old` and `web.old`, and releases the lease. If it is started 3 times without getting there, the next start puts the old program and web app back, writes `update-failed.json`, and exits so the service manager starts the old version. The nodes then show that version as failed.

**Under the supervisor** (a system-scope install of this version, see below) steps 3, 6 and 7 change: the node downloads the archive into `<data>/update/` and offers it to the supervisor, which checks its own copy and unpacks it into `versions/<version>/`; then the node asks for the switch. The supervisor stops the node, starts the new version, and makes it current when it is ready. If it is not ready within 2 minutes, exits first, or crashes 3 times within 10 minutes, the supervisor starts the previous version and the nodes show the new one as failed. The node no longer writes its program folder. The supervisor lets every account read the unpacked version, as the installer does, because the node runs as `ether` and the unit has `UMask=0077`.

A node that no service manager runs (`ether run` by hand, a development build) only checks and shows; it never replaces itself. `GET /updates` lists every node: version, target, available version, notes, state (`idle`, `downloading`, `staged`, `applying`, `failed`), what it waits for, and its error.

A node in a container (`ether node run --container`, [deploy-azure.md](deploy-azure.md#container-mode)) has the policy "managed by the image": it checks and shows, never downloads or replaces itself, and the Updates page says "updated by redeploy" with no "Update now" for it. A redeploy with a newer image tag updates it; the previous tag rolls it back.

### Restart per OS

| Install | Service manager | After the swap the node | The service manager |
| --- | --- | --- | --- |
| System scope, supervisor (this version on) | the service runs `ether-supervisor` | stops cleanly (code 0) when the supervisor asks | the supervisor starts the new version at once (Windows: the other slot service); the listeners stay open in the supervisor |
| Windows, system scope, before the move | Windows service (`run --service`) | stops with an error status | starts it again at once: recovery actions `sc failure ether reset= 600 actions= restart/0/restart/10000/restart/60000` and `sc failureflag ether 1` |
| Windows, user scope | scheduled task (`run --supervisor task`) | starts the new program detached, then exits | (none needed) |
| Linux, user scope (and system before the move) | systemd (`run --supervisor systemd`) | replaces itself with the new program (`exec`, same process ID) | sees no exit; `RestartSec=5` delays only a crash loop. If the `exec` fails, the node exits with code 75 and `Restart=always` (system) or `Restart=on-failure` (user) starts it after 5 s |
| macOS, user scope (and system before the move) | launchd (`run --supervisor launchd`) | replaces itself with the new program (`exec`, same process ID) | sees no exit; `ThrottleInterval` (5 s) delays only a crash loop. If the `exec` fails, the node exits with code 75 and `KeepAlive` starts it |

Windows has no "restart now" for a service, and a service cannot start itself again, so the first recovery action has no delay. A crash loop still backs off: 10 s, then each 60 s. The count of failures goes back to zero after 10 minutes without one, so the next update gets the first action again.

**Time away.** The node logs each phase of its stop and of its start (`stop: runs 0 ms, http 0 ms, ...`, `start: mesh ... ms, ...`), and the new version logs the whole time away: `update: the node was away N ms: stop A ms, service manager B ms, start to serving C ms`. On Windows the service writes these lines to `ether.log` in the data folder. Measured on one Windows computer with a folder store and no other node, in process: the stop took 15–65 ms and the start up to serving 95–670 ms (the first start of a computer is the slowest). With a relay (Public network) the mesh takes 1 s to close; with no other node to tell, a restart for an update gives it 100 ms.

**The web app** shows "Updating to <version>, back in a few seconds" instead of offline when it got the `restart` event, asks every 2 s whether the node is back, and then loads the new web app. If the node is not back within 2 minutes, it shows the normal offline state.

**Installs of 0.1.4 and older** keep their old settings: on Windows the service waits 5 s (or 10 s, or 60 s for a second update on the same day) before the new version starts. The service account may read its settings but not change them, and the node does not ask for admin rights. `ether doctor --scope system` and the Updates page say so; the fix is to run the installed program again as an admin: `& "$env:ProgramFiles\Ether\ether.exe" install --scope system` in an elevated terminal (the data folder and the deployment stay). Linux and macOS need nothing: the first update from an older version restarts the old way once (5 s), the next ones in place.

### Permissions

**Under the supervisor** the app cannot write its program folder: only the supervisor (LocalSystem, root) and admins can. The app accounts (`NT SERVICE\ether-app-a` and `-b`, `ether`, `_ether`) read and run it, and write the data folder. The supervisor's state folder (`%ProgramData%\ether-supervisor`, `/var/lib/ether-supervisor`, `/Library/Application Support/ether-supervisor`) holds the keys it trusts and the failed versions; the app cannot read it.

**Trusted keys under the supervisor.** The supervisor trusts the keys pinned in its binary and the keys an admin added on that computer, not the deployment's extra keys (the app can write those). A mirror signed with your own key therefore needs, once per computer, in an elevated terminal: `ether install --update-key <public key>`. Until then the node downloads the release, the supervisor refuses it, and the Updates page shows the command.

Before the move (and in the user scope) the service may replace its own program, so the program folder is writable by the service account:

- Windows, system scope: the virtual account `NT SERVICE\ether` gets Modify on `C:\Program Files\Ether` (data folder: Modify, as before). With `--account system`, LocalSystem can write there already.
- Linux, system scope: `/opt/ether` belongs to the `ether` user.
- macOS, system scope: the daemon runs as root.
- User scope: the program folder is the person's.

The trade-off: whoever controls the service account can change the program that admins run (`/usr/local/bin/ether` links to it on Linux). The signature check is what stops a changed release; a node takes no program from anywhere else.

### Mirrors

A company can vet releases and serve them itself:

```
ether release mirror --version 0.2.0 --to <dir> [--from <url or folder>] [--sign-key <your key file>] [--key <public key>]...
```

It downloads the release (from the GitHub releases, or `--from` another mirror), checks the signature and every archive, and writes `<dir>/v0.2.0/`. `stable.json` and `preview.json` in `<dir>` move to the version if it is newer (a stable version also counts for the preview channel). With `--sign-key`, the copy is signed again with your key (from `ether release keygen`), and the first signature stays next to it as `ether-release.json.sig.upstream`; add your public key to the deployment's extra keys. Then set the source to the mirror: `ether install --update-source mirror:https://…`, or in Settings.

Hosting the folder:

- **Azure Blob Storage**: a container with anonymous read for blobs, or a static website. Upload the folder as it is: `az storage blob upload-batch -d <container> -s <dir> --account-name <account> --auth-mode login --overwrite`. The source is `https://<account>.blob.core.windows.net/<container>`.
- **Your own GitHub releases**: make a release with tag `v<version>` in a repository of yours, with the files of `<dir>/v<version>/` as its assets, and set the source to `https://github.com/<owner>/<repo>/releases/download`. A release URL has no place for `stable.json`, so use the policy `pinned:<version>` with such a source, and change the pin to roll out a version.
- **A file share**: give the folder path as the source; every node must be able to read it.

### Computers that are not nodes

A computer that only runs `ether chat` gets `ether` from its own Ether, not from GitHub (code: [get.rs](../crates/ether/src/get.rs), [client_update.rs](../crates/ether-install/src/client_update.rs)).

| Address on each node | Gives |
| --- | --- |
| `/get/install.sh`, `/get/install.ps1` | the install script. Settings, My devices shows the command |
| `/get/v<version>/<file>` | the manifest, its signature and the archives of the node's own version, in the layout of a mirror |

- The node gets a file at the first request, from the update source of the deployment (upstream or a mirror), at its own version. It checks the signature, the size and the SHA-256 as for an update, and keeps it in `<data>/get/`. A node in a container does this too: it needs a way to the update source.
- No sign-in is needed: a release is public. No other version and no other file is served. After a failure, the node waits 30 seconds before it asks its source again, and the reason is only in its log.
- The script checks the SHA-256, and starts the new `ether`, which puts itself into `~/.local/bin` (Windows: `%LOCALAPPDATA%\Programs\Ether`; `ETHER_DIR` changes it). It has no key to check with, so the first install trusts the address of the Ether.
- `ether update` gets the version of the Ether where the computer is signed in. It checks the signature with the keys in the program. It never goes to an older version. It does nothing on a node.
- A mirror that you signed again keeps the first signature (`.upstream`). The node gives that one to the computers, because their programs know only the upstream keys.
- Behind Cloudflare Access the script gets the sign-in page: install from the GitHub release there. `ether update` sends the service token.

### First update: manual reinstall

### Linux system installs of 0.1.38-rc.1 and older: install once

The supervisor of these versions unpacks an update that only root can read. "Update now" then goes back to the old version, and the log of the supervisor says `could not start the app <version>: Permission denied`. An update does not replace the supervisor, so an admin does this once on each such computer: download the archive of a newer version, unpack it, and run its `ether install --scope system`. The data stays. After that "Update now" works. User-scope installs do not have this fault.

### Move to the supervisor: one admin step

A system-scope install made before this version keeps running one process (it still updates itself as above). To move it to the supervisor, run `ether install --scope system` once as an admin from the archive of this version (or newer), which carries `ether-supervisor` next to `ether`. The install stops the service, puts the program into `versions/<version>/` with `current.json`, makes the slots (Windows) or the account `_ether` (macOS), points the service at the supervisor, gives the data folder to the app accounts, and starts the service. The data folder and the deployment stay. See [install.md](install.md#move-to-the-supervisor).

Nodes installed before the updater know neither `--supervisor` nor the program folder access. Once, on each computer, install a release with the updater again: download the archive for the computer, unpack it, and run its `ether install --scope <user|system>` (the same scope as before; the data folder stays). After that the node updates itself.

### Not covered yet

- No code signing of the archives (see above); Windows SmartScreen and macOS Gatekeeper warn on a hand download.
- The update lease is a new store command (`Lease`): a node of an older version cannot read a command log that has one. In a cluster, update every node by hand to the first version with the updater (see above) before the nodes update themselves.
- A node checks the deployment's settings; a node that cannot reach the store leader does not update.
- The supervisor switches cold: the node is away for its stop and start (the listeners stay bound, so browsers wait rather than fail). The switch with no downtime is step 3 of slice 1f.
- The supervisor does not update itself yet (step 4): an update installs only the app. A new supervisor needs `ether install --scope system` again from the newer archive.
- The user scope still runs one process.
