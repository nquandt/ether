# Install Ether

`ether up` runs a node in a terminal for a try-out. To have the node start by itself, install it in one of two scopes:

| | User scope | System scope |
| --- | --- | --- |
| Rights | none | admin, once, at install |
| Runs as | you | a service account |
| Starts | at your sign-in | at boot, with no one signed in; back after a crash or a restart |
| Windows | a scheduled task (`Ether\node`), hidden | the service `ether` (automatic, delayed start; restart on failure) runs `ether-supervisor.exe` as LocalSystem; the app runs as `NT SERVICE\ether-app-a` or `-b` (two demand-start services) |
| macOS | a LaunchAgent (`~/Library/LaunchAgents/ether.node.plist`) | a LaunchDaemon (`/Library/LaunchDaemons/ether.node.plist`) runs `ether-supervisor` as root; the app runs as `_ether` |
| Linux | a systemd user unit (`~/.config/systemd/user/ether.service`) | a systemd system unit (`/etc/systemd/system/ether.service`), `Restart=always`, runs `ether-supervisor` as root with few capabilities; the app runs as `ether` |
| Program | where you put `ether` | Windows `%ProgramFiles%\Ether`, macOS `/usr/local/lib/ether`, Linux `/opt/ether`: `ether-supervisor`, `current.json`, a CLI copy of `ether`, and `versions/<version>/` with `ether` and `web/dist` |
| Data | Windows `%LOCALAPPDATA%\ether`, macOS `~/Library/Application Support/ether`, Linux `~/.local/share/ether` | Windows `%ProgramData%\ether`, macOS `/Library/Application Support/ether`, Linux `/var/lib/ether`; only the service account and the admins can read it |
| microsandbox | yours (`MSB_HOME`, default `~/.microsandbox`) | in the data folder: `<data>/microsandbox`, used with `MSB_HOME` set to it |

The decision is in [decisions.md](decisions.md), "Install scopes".

## The CLI: client and node

`ether` is one program with two roles (see [decisions.md](decisions.md), "CLI client and daemon").

| Role | Commands | Talks to | Rights |
| --- | --- | --- | --- |
| Client | `ether login [<url>]`, `ether logout`, `ether whoami`, `ether status`, `ether update`, `ether storage show\|test\|move`, `ether ticket` | the HTTP API of a node | the signed-in person's, as in the web (storage is owner-only) |
| Node (daemon) | `ether node setup\|run\|install\|uninstall\|doctor\|claim\|join\|remove\|id\|up\|sandbox-image\|status` | the data folder and local socket of the node on this computer | whoever can read the data folder (admins on a system install) |
| Tools | `ether owner`, `ether release`, `ether openapi` | files | |

The node commands also work without `node`: `ether run`, `ether install`, `ether claim`, … are the same commands. The installed services call `ether --data <data> run …`, and keep doing so.

### Sign the CLI in

```
ether login                       # the node on this computer
ether login https://ether.example.com
ether whoami
ether logout
```

1. `ether login` asks the node for a sign-in request (`POST /api/v1/pair`, the same device pairing as a new browser) and prints a code (`K7F-29Q`) and a link (`<base>/pair/<id>`). The link uses the deployment's public base URL (`--base-url`), where your browser is signed in, also when the CLI reaches the node at its local address; with no base URL set, it uses the address the CLI reached the node at.
2. In a browser where you are signed in to Ether, open the link, or answer the prompt "A new device wants to sign in as you · CLI on <host>". Approve only if the browser shows the same code.
3. The CLI waits (`POST /api/v1/pair/status`, a long poll) and picks up the session. It is now a device of yours: "CLI on <host>" in Settings → My devices. Sign it out there, or with `ether logout`.

Without a URL, `ether login` uses `--url`, then `ETHER_URL`, then the address in the config of the node on this computer (its `--base-url`, else its `--http` address) when you can read it, else `http://127.0.0.1:4747`.

The session token is in `client.json`, per OS user: Windows `%APPDATA%\ether\client.json`, Linux and macOS `$XDG_CONFIG_HOME/ether/client.json` or `~/.config/ether/client.json` (mode 0600 in a 0700 folder). It is never in the node's data folder. It holds one login per URL; the last `ether login` is the one in use, and `--url` (or `ETHER_URL`) picks another. The CLI sends the token as the session cookie. A session ends like a browser's: signed out, or 30 days unused; then a client command says to run `ether login` again.

Which way a client command goes:

1. `--url` or `ETHER_URL`: the login for that URL (else "not signed in").
2. `--data <dir>`: the local socket of that data folder.
3. The current login.
4. With no login: the local socket of the node in your data folder, when you can read its `local.token` (a user-scope install, or an admin). That is how the CLI worked before.

Behind Cloudflare Access, set `CF_ACCESS_CLIENT_ID` and `CF_ACCESS_CLIENT_SECRET` (an Access service token with a Service Auth policy on the application); the CLI sends them as `CF-Access-Client-Id` and `CF-Access-Client-Secret` with every request. A redirect to a login page is reported, never followed.

## Commands

```
ether install --scope user|system [--base-url URL] [--http ADDR] [--account virtual|system]
              [--msb DIR] [--from-user [DIR]] [--member MEMBERSHIP] [--print]
ether uninstall --scope user|system [--purge] [--print]
ether doctor [--scope user|system]
ether storage show
ether storage test <location>
ether storage move <location> [--no-wait]
```

(`ether install`, `ether uninstall` and `ether doctor` are `ether node install`, … ; the storage commands are client commands.)

- `--print` shows every change (files with their text, commands, access lists) and changes nothing. Use it first.
- `--base-url` is the public address of the web app when a tunnel or a proxy is in front of the node (as in `ether up --base-url`). `--http` is the address the node listens on. Both are written into `config.json`.
- `--data DIR` (before the command: `ether --data DIR install ...`) installs another data folder than the scope's default.
- A data folder with no node gets a one-node deployment, as `ether up` makes it: the config, an owner key in `owner/` and a membership. The install shows the recovery key one time: on a terminal it prints it; else (a script, a service, a job whose output a log keeps) it writes it to `recovery-key-<deployment>.txt` in the data folder, readable only by the user that runs the install, and prints only that path. Move that file somewhere safe and delete it. Then `ether --data <data> claim` prints a claim link.
- `--member` saves a membership from `ether owner sign` (a node of an existing deployment).
- `ether uninstall` removes the start of the node (and in the system scope the program folder). The data folder stays unless `--purge`.
- `ether doctor` shows which scopes are installed, the data folder, whether a node runs, the `msb` in use, whether `msb doctor` passes, whether the sandbox image is there, and on Linux KVM access. It also checks the public address (see "Check the public address"). It ends with what is missing and the command that fixes it.
- `ether storage show` says where the data of the deployment lives (as the signed-in owner over the API, or over the local socket of the node; see "Which way a client command goes"). With a folder it says that the data is only on this computer.
- `ether storage test <location>` tests a cloud location and `ether storage move <location>` moves the store there (see "Cloud storage" in [v1-progress.md](v1-progress.md)). Only an owner may. The credential comes from the environment, never from the command line, and goes to the node in the request body; the CLI never prints or logs it: `ETHER_AZURE_SAS` or `ETHER_AZURE_ACCOUNT_KEY` for Azure Blob (or no secret with Entra: `ETHER_AZURE_AUTH`, see "Azure Blob with Microsoft Entra" below), `ETHER_S3_ACCESS_KEY_ID` and `ETHER_S3_SECRET_ACCESS_KEY` for R2 and S3. The node keeps it in `storage.key` in its data folder. Locations: `azure+https://<account>.blob.core.windows.net/<container>[/<prefix>]`, `s3+https://<account id>.r2.cloudflarestorage.com/<bucket>?region=auto`, `s3+https://<endpoint>/<bucket>?region=<region>`. Stop the other nodes first; afterwards set them up with `ether setup --referee <location>` and the same environment.
- `ether service install` and `ether service uninstall` still work: the system scope on Windows, the user scope on Linux and macOS.

### Check the public address

When the node has a public address (`--base-url`, or `ETHER_BASE_URL` in a container), `ether doctor` opens it from this computer, as a browser does:

| Check | What it says when it fails |
| --- | --- |
| DNS | The name is not in DNS. |
| TLS | The certificate is not good, and why. With `http://` on a network: use an https address. |
| The answer | Nothing answers, something else answers, or an Ether of another deployment answers. Any node of this deployment is good. |
| The event stream | A proxy keeps the events back, so pages show changes late. Turn off response buffering in the proxy (nginx: `proxy_buffering off`). |

If a sign-in page is in front of Ether (for example Cloudflare Access), the doctor says so and stops there: it has no session. The check is from this computer only, so a phone on another network can still see something else. It needs no running node here, but the membership in the data folder. It finds a wrong setting; it is no proof against an attacker.

Only one node runs on a data folder: the node holds a lock on `node.lock` in it.

## Sandboxes

Runs use microsandbox (`msb` 0.8.7), so a computer that runs agents needs virtualization (the table below). A computer without it serves the web app and leads, with 0 slots. See [decisions.md](decisions.md), "Sandboxes". A sandbox has no way to the internet or to your network but the node's egress proxy, which says which hosts are open ([decisions.md](decisions.md#egress-layer-2026-12-21)).

The open hosts are the Git hosts and the public package hosts: npm, NuGet, crates.io, Rust, Go, .NET, PyPI, Node.js, Java, Ruby, PHP, Deno, Playwright, Terraform, Kubernetes, Microsoft, the system packages of Debian, Ubuntu and Alpine, the public container registries, and the official documentation of common tools. `egress.packages` in `config.json` is the starting value (`all` by default on a local node, or `none` or a list of names and hosts such as `npm,node,packages.example.com`). Unless `egress.locked` is true (default false), an owner can change each preset in Settings, Network access. From a thread, an owner can also open a closed preset for the project of that thread only. The page choices apply live, without a restart. A config update by itself does not lock or open a host. Set `egress.locked: true` when only the node's package settings should apply, regardless of the page. Explicit `egress.feeds` rules, including their paths and upstreams, stay deployment-set and appear read-only on the page. In a container, `ETHER_EGRESS_FEEDS` starts with no hosts when unset and `ETHER_EGRESS_LOCKED` defaults to `true`; set it to `false` to let the owner change preset choices. See [Private packages](guide/private-packages.md#open-a-public-package-host).

**The sandbox image.** Each version of Ether has its own image (`ghcr.io/nquandt/ether-sandbox:<tag>`; `ether node sandbox-image --name` prints the name). The node gets it by itself, also after an update that changes the image. The node serves at once, and runs wait until the image is here ("Waiting for the sandbox image"). If the registry does not answer, the node builds the image when Docker runs on the computer, else it tries again after 30 s, then more slowly, up to every 10 minutes. For a computer that cannot reach the registry, run `ether node sandbox-image`: it builds the image with Docker. Docker for an agent has a second image (`ghcr.io/nquandt/ether-services:<tag>`), which the node gets when an agent uses Docker for the first time; `ether node sandbox-image --services` builds it. Ether does not remove the images of older versions: remove them with `msb image rm`, and with `docker image rm` where Docker built them.

- **User scope**: install microsandbox for yourself with its own installer, pinned to 0.8.7:
  - Windows (PowerShell): `$env:MSB_INSTALL_VERSION='0.8.7'; irm https://github.com/superradcompany/microsandbox/releases/download/v0.8.7/install.ps1 | iex`
  - macOS and Linux: `curl -fsSL https://github.com/superradcompany/microsandbox/releases/download/v0.8.7/install.sh | MSB_INSTALL_VERSION=0.8.7 sh`
- **System scope**: the installer puts `msb` and `libkrunfw` into `<data>/microsandbox`. By default it downloads the microsandbox 0.8.7 bundle for this computer from GitHub and checks it against the SHA-256 pinned in the code (`crates/ether-install/src/install/msb.rs`, taken from the release's `checksums.sha256`), then unpacks it with `tar`. With `--msb DIR` it copies `bin/` and `lib/` of a microsandbox home on this computer instead (for example your own `~/.microsandbox`); images and VMs are not copied. Then it pulls the sandbox image into the new home. The node sets `msb_home` in `config.json`, and runs every `msb` command with `MSB_HOME` set to it.

What each OS needs:

| | Needs | Fix (admin, once) |
| --- | --- | --- |
| Windows | Windows Hypervisor Platform | `dism /online /enable-feature /featurename:HypervisorPlatform /all /norestart`, then restart Windows |
| Linux, user scope | you can open `/dev/kvm` | `sudo usermod -aG kvm <you>`, then sign in again |
| Linux, system scope | the `ether` user is in the group `kvm` | the installer does it; else `sudo usermod -aG kvm ether` |
| macOS | Apple silicon | nothing more |

### From the Docker sandbox of an older version

Older versions could run agents in Docker containers. That kind is gone. A node with `"sandbox": "docker"` in its `config.json` uses microsandbox now, and says so in its log at each start until you change the value to `microsandbox`. If microsandbox does not run on the computer, the node has 0 slots; `ether doctor` says what is missing. Docker is needed only to build the sandbox image from source.

Ether does not remove what the old sandboxes left in Docker. To remove it, first update every node on the computer: a node of the old version still uses its containers. A kept sandbox of a thread is removed too; the thread goes on in a new one, from its last checkpoint. The labels below are only on what Ether made. In a shell (on Windows, Git Bash):

```
docker ps -aq --filter label=ether.run | xargs -r docker rm -f
docker ps -aq --filter label=ether.egress | xargs -r docker rm -f
docker network ls -q --filter label=ether.egress | xargs -r docker network rm
docker image ls ghcr.io/nquandt/ether-sandbox    # then docker image rm <name>, if you do not need them
```

In the Linux system scope, if you put the `ether` user in the group `docker` for this, take it out: `sudo gpasswd -d ether docker`. That group is as strong as root.

### The model gateway port

Sandboxes call models through the node's gateway (`/gw/<run token>/...`). It has a listener of its own, apart from `--http`, so a tunnel or a proxy in front of the web app never serves it:

| Sandbox | The node listens on (default) | The sandbox calls |
| --- | --- | --- |
| microsandbox | `127.0.0.1:4748` | `host.microsandbox.internal:4748` (microsandbox sends it to the host's loopback) |
| host (tests only) | `127.0.0.1:4748` | `127.0.0.1:4748` |

To change it, set `gateway_http` in `config.json` to a list of addresses on one port, for example `["127.0.0.1:4758"]`. Keep these addresses off any tunnel, proxy, port forward or public interface: a run token works on the gateway while its run lives. No firewall rule is needed for it. If the port is in use, the node does not start and says so.

## Windows

User scope (a normal terminal):

```
ether install --scope user --print
ether install --scope user
```

The task runs `ether --data <data> run` at your sign-in in a hidden console (`conhost.exe --headless`), with the output in `<data>\ether.log`.

System scope (an elevated terminal: "Run as administrator"), from the unpacked release archive (`ether.exe`, `ether-supervisor.exe` and `web\dist`):

```
ether install --scope system --print
ether install --scope system
ether doctor --scope system
```

The steps: stop the service and the slots if they run; copy `ether.exe` and `web\dist` to `%ProgramFiles%\Ether\versions\<version>`, `ether-supervisor.exe` and a CLI copy of `ether.exe` to `%ProgramFiles%\Ether`, and write `current.json`; make `%ProgramData%\ether-supervisor` (Administrators and SYSTEM only); set the service `ether` with `sc.exe` to run the supervisor as LocalSystem (delayed automatic start; restart at once, then after 10 s, then each 60 s, also on an error exit; the count resets after 10 minutes); make the demand-start slot services `ether-app-a` and `ether-app-b` (virtual accounts, unrestricted service SID); set the access list of `%ProgramData%\ether` (no inherited entries; Administrators and SYSTEM full control; both slot accounts change; the old `NT SERVICE\ether` entry goes) and let the slot accounts read and run the program folder; make or move the node, install microsandbox, pull the image, reset the access lists of the files inside to inherit from the folder, start the service.

The account: `--account virtual` (default) runs the app as `NT SERVICE\ether-app-a` or `-b`; they need no password and cannot write the program folder or change a service. **Not confirmed yet:** whether microsandbox and Windows Hypervisor Platform work under these virtual accounts. The first real install confirms it. If runs fail to start, reinstall with `--account system` (the app runs as LocalSystem). The app writes start errors to `%ProgramData%\ether\ether.log`; the supervisor logs to `%ProgramData%\ether-supervisor\logs\supervisor.log`.

Check it: `sc.exe qc ether` shows `ether-supervisor.exe --service --scope system ...`, `sc.exe qc ether-app-a` shows `NT SERVICE\ether-app-a` and `versions\<version>\ether.exe ... run --service ...`, and `ether doctor --scope system` is clean.

## macOS

User scope:

```
ether install --scope user
```

System scope:

```
sudo ether install --scope system --print
sudo ether install --scope system
```

The installer makes the hidden user and group `_ether` (a free ID in 400–499) if they are missing. The LaunchDaemon runs `/usr/local/lib/ether/ether-supervisor --scope system ...` as root, at boot, kept alive; it starts the app from `versions/<version>/` as `_ether`. The supervisor's output goes to `/Library/Application Support/ether-supervisor/logs/`. The data folder belongs to `_ether`, mode 0700; the program folder to `root:wheel`. `/usr/local/bin/ether` links to the CLI copy. The socket is `/var/run/ether/supervisor.sock`.

## Linux

User scope:

```
ether install --scope user
sudo loginctl enable-linger "$USER"   # optional: run without a session
```

System scope:

```
sudo ether install --scope system --print
sudo ether install --scope system
```

The installer makes the system user `ether` (no shell, home `/var/lib/ether`), adds it to `kvm`, puts the program into `/opt/ether/versions/<version>/` with `ether-supervisor` and `current.json` in `/opt/ether` (owned by root; `/usr/local/bin/ether` links to the CLI copy), makes `/var/lib/ether` (mode 0700, owner `ether`) and `/var/lib/ether-supervisor` (root), and writes `/etc/systemd/system/ether.service`: the supervisor as root with `CapabilityBoundingSet=CAP_SETUID CAP_SETGID CAP_KILL CAP_CHOWN`, `ProtectSystem=strict`, `ReadWritePaths=` the program, state and data folders, `RuntimeDirectory=ether` (the socket `/run/ether/supervisor.sock`), `Restart=always`, `UMask=0077`. It starts the app as `ether`. Logs: `journalctl -u ether` and `/var/lib/ether-supervisor/logs/`.

## Two nodes on a shared store

A second node needs a store that both nodes reach: Azure Blob, R2 or S3 (see "Bucket and referee" in [v1-progress.md](v1-progress.md)). The nodes elect one leader per space through leases in that store; every node serves the web app and forwards writes to the leader. When the leader stops, another node takes its leases.

Checked on 2026-12-21 with two Linux nodes in containers on two computers and an Azure Blob container (a container SAS): reads and writes through either node, a clean stop, a hard kill, and the stopped node coming back as a follower. The steps, with placeholders:

1. **The first node (A).** In one shell, with the credential in the environment (never on the command line):

   ```
   export ETHER_AZURE_SAS='<container SAS: read, create, write, delete, list>'
   ether --data <data A> up --http 0.0.0.0:4747 \
     --referee azure+https://<account>.blob.core.windows.net/<container>/<prefix>
   ```

   Use a prefix of its own for each deployment. Make the container first: a container SAS cannot make it. At start the node checks that the container is there (a list of at most one blob) and makes it only when it is missing; when it is missing and the credential cannot make it, the node prints one warning. `up` makes the owner key in `<data A>/owner` (a try-out; for a real deployment the owner key stays on the owner's computer, see `ether owner`). It shows the recovery key one time: on a terminal it prints it; else (a container, a job, a service, whose output a log keeps) it writes it to `<data A>/recovery-key-<deployment>.txt`, readable only by the user that runs the node, and prints only that path: move the file somewhere safe and delete it. Then it prints a claim link. The claim link uses `--base-url`, else the port the node listens on (`http://localhost:<port>` for `0.0.0.0`), with a note that it is this computer's own address: behind a tunnel, a proxy or a port forward, pass `--base-url`, or open the same path at your base URL. Claim, then add a model (Settings, Models).

   **Node names.** A node is signed with a name: `--name`, else the computer's name (`COMPUTERNAME`, else `HOSTNAME`). In a container `HOSTNAME` is the container ID, so give `--name` there (`up --name node-a`, `setup --name node-b`). `up --name` on a node that already has a membership signs it again with the new name when the owner key is in the data folder; else it prints the `ether owner sign` command for the owner's device.

   A node with the store in a folder moves it first: `ether storage move <location>` (Settings, Nodes and storage).

2. **The second node (B)**, on another computer, with the same location and its own credential in the environment:

   ```
   export ETHER_AZURE_SAS='<container SAS>'
   ether --data <data B> setup --http 0.0.0.0:4747 --name <name of B> \
     --referee azure+https://<account>.blob.core.windows.net/<container>/<prefix>
   ```

   It prints the node ID of B and the `ether owner sign` command with its name.

3. **Sign B on the owner's device** (where the owner key is; for a try-out, node A's `<data A>/owner`):

   ```
   ether owner --dir <owner folder> sign --node <node ID of B> --name <name of B>
   ```

   It prints a membership (`ethermember1…`). Copy only the membership to B, never the owner folder.

4. **Start B** with it: `ether --data <data B> run --member <membership>`. B saves the membership; later starts need no `--member`.

5. **B joins on its own.** Each node writes its certificate and address to the referee (`nodes/<node ID>.json`). B finds the leader there and calls it; the leader checks that the owner key signed B's certificate, takes the call and lists B in Settings, Nodes and storage. No ticket is needed. B also gets the key for saved secret files (`.env` and such), which also encrypts the store when that is on, from a node that has it; there is nothing to copy ([step-files.md](design/step-files.md#the-key)). A removed node stays refused. `ether join` still works (on A, `ether --data <data A> ticket`; on B, `ether --data <data B> join <ticket>`), for example when the two nodes cannot read the same referee yet.

6. **Check**: `ether --data <data> node status` on each node shows each space as `leader, epoch N` on one node and `follower of <node ID>` on the other, and the peer `online`. Settings, Nodes and storage shows the same. Sign in on either node's address: the session, the data and the writes are the same.

A follower sends each API request of shared data (people, projects, threads, work, the Inbox, a space) to the leader whole, in one mesh call, and streams the answer back: one round trip, however many reads and writes the request makes. The follower checks the session cookie itself and sends only the person's ID; the leader never takes a person from a header. What is about the node itself (its version, updates, storage, the list of nodes), the event stream and the sign-in steps stay on the follower. A leader of an earlier version (during a rolling upgrade) gets the calls of each read and write, as before. Each node keeps one connection to each peer and sends each call on a new stream of it. Before whole requests, each read or write of the store cost one round trip to the leader, and one page request made several of them (the session, the person, then the data; a thread view made more as the thread grew). Measured that way between two computers on one LAN through containers, with about 50 to 60 ms per round trip: `/me` took 0.3 s through the follower; a thread took 1.1 to 2.4 s to read and 2.2 to 4.8 s to write, more for a longer thread; the leader answered the same requests in under 0.04 s. Point a tunnel or a proxy at the node that usually leads when you can.

What happens when a node goes away:

- **A clean stop** (Ctrl+C, the service manager, a container stop): the node releases its leases, and another node leads within a few seconds (measured: a write through the other node worked 2.6 s after the leader was told to stop).
- **A crash or a power cut**: the leases run out first. A follower takes a lease when its record has not changed for `space_lease_ms` (10 s by default) plus a fifth (2 s), on its own clock; it reads the record each second and once more at the moment that the lease can run out. So a takeover comes 12–13 s after the leader's last renewal, which is 9–13 s after the crash (the leader renews every 3.3 s). Opening a space then takes 0.1–0.8 s. Measured with this release on two Linux nodes with an Azure Blob store, the leader killed (`kill -9`) while writes went through the other node every 0.5 s: writes worked again 10.8, 14.4, 10.9, 11.9, 11.6 and 11.8 s after the kill (six runs, each node killed three times). Before (15 s lease, a follower that read every 5 s, a waiting request that stayed at the dead leader for its 10 s): 28.5 and 29.9 s. A request that a follower forwards waits at most 10 s for the leader. When the lease changes hands while it waits, a GET goes to the new leader, or this node serves it when it took the lease itself; any other request ends at once with 503 and `Retry-After` (it may have run at the old leader). An answer that stops coming because its leader died ends with an error when the lease moves. Else a request ends with 503 and `Retry-After: 2` after 10 s, and for 5 s more requests for that leader fail at once with 503 instead of waiting again; a space with no leader at all is a 503 at once. The web app sends a failed write again from its outbox. A node applies a write only while it holds the lease of the space with the current epoch. Each forwarded write carries a request ID, and the space file keeps the IDs of its last 10,000 writes: a write that the old leader applied and shipped but never answered is not applied a second time when it is sent again to the new leader; it gets the first answer. A whole forwarded request other than a GET is never sent twice by the follower: if the leader goes away during it, the answer is a 503.
- **The lease length** (`space_lease_ms` in `config.json`, in ms; 10000 by default). The leader renews at a third of it, and steps down when it could not renew for the whole lease. A shorter lease gives a faster takeover after a crash, more writes to the store (one for each space every third of the lease: about 26,000 a day for each space with 10 s) and less room for a slow store: a leader that cannot renew for 10 s stops leading. A follower reads the lease of each space each second (about 86,000 small reads a day for each space and each follower). The margin of a fifth covers a renewal that is slow to land; the nodes' clocks need not agree, as each node counts on its own. Nodes with different values wait for the longer one. A node set up before 2026-12-21 has `"space_lease_ms": 15000` in its `config.json`: change it to 10000, or delete the line, to get the shorter takeover. A clean stop does not wait for the lease.
- **No answered write is lost**: the leader answers a write only once it is shipped to the store (the bucket, or the local folder). Writes that come within 200 ms of each other share one ship (`ship_group_ms` in `config.json`). A write that cannot be shipped within 10 s, or whose leader lost the lease before the ship, ends with 503 and `Retry-After`: it was not saved. Measured on one Windows computer with a folder store (release builds, 100 writes one after the other, then 20 writes after 0.5 s with none, then 10 writes at once, five times): a read is the same (0.7 ms); a write one after the other went from 3.7 ms to 201 ms (each waits for the next ship); a lone write from 15 ms to 28 ms; 10 writes at once from 33 ms to 202 ms in all (one ship). On two Linux nodes with an Azure Blob store, a write on the leader takes 0.04–0.2 s, and a request through the follower 0.13 s for a read and 0.18–0.39 s for a write (before whole requests: 0.31 s and 0.2 s). Before, a crash could lose the writes of the last second, even though they were answered.
- **Work on GitHub or Azure DevOps is not done twice**: a change that needs the Git host (open a PR, a comment on the PR, the issue or the work item) is a row of the space's outbox, written in the same write as the change, so it is shipped with it. Only the leader of the space carries the rows out, the oldest of each PR or issue first, with a wait after a failure (5 s, doubling, at most 10 minutes). A node can stop after the call and before it records the result; the next leader then calls again, and first looks for what the earlier call made: a PR of the branch with the hidden marker `<!-- ether:<key> -->` in its body, a comment with the same marker (on Azure DevOps PRs, a thread with the property `ether.key`, which the API keeps). It records what it found and creates nothing a second time. After 6 failed tries the row waits, and the Inbox shows a problem with Retry.
- **The node comes back**: it starts as a follower of the new leader (the lease epoch went up, so its old leases are fenced) and serves again at once. Each node logs `space <space>: leader, epoch N` or `space <space>: follower of <node ID>` when its role changes.
- **No sandbox**: a node where microsandbox does not run starts with 0 slots: it serves and leads, and runs no agents. The other nodes take the runs.

Update the nodes one by one: v0.1.7 and later work on one store, and a run goes on when its node stops for the update. Until every node has the new version, keep one repository in each project. With `ETHER_CHECKPOINT_KEY` set, the store is encrypted only when no old node is left; after that, there is no way back to the old version.

Checked on 2026-12-21 on one computer, with two or three Linux machines in containers (each with its own sandbox engine, data folder and node key) and a folder store, and with the runner path on (the default since 0.1.21). The Docker sandbox of that version is gone now:

- Runs spread over three machines with one slot each; the fourth run waits, and goes to the machine that is free first (Docker and microsandbox).
- A machine loses its power in the middle of a turn: another one takes the run 21 to 29 s later and has all files, also ignored and secret files and local commits (Docker and microsandbox).
- A node stops cleanly in the middle of a turn: another one takes the run after 2 s.
- The next message goes to the machine with the kept sandbox. When that machine is off, another one makes a new sandbox with all files (Docker).
- An update from v0.1.7, one node at a time, with a run in its turn at each stop, with and without `ETHER_CHECKPOINT_KEY` (Docker).

When you begin to type a message, Ether starts the sandbox of that message, if a run slot is free. It has no access to models, Git or packages until you send. With no message, Ether removes it after two minutes. To turn this off, set `"sandbox_typing_ms": 0` in `config.json` (or `ETHER_SANDBOX_TYPING_MS=0` for a server from the environment).

Checked on 2026-12-23 on Windows, with microsandbox and with Docker Desktop: a chat, a second message in the kept sandbox, a node that is killed and starts again (the thread has its files), and the isolation tests.

With `ETHER_SANDBOX_RUNNER=0` (the old path, which has open internet access and goes away in a release after 0.1.22) a run also goes on at another machine, but only with the changes that Git shows: ignored files, secret files and the local commits themselves are lost (their content stays as a change). The test is [scripts/mesh-live](../scripts/mesh-live/mesh.mjs).

## Back up and restore

A backup is needed also when the store is a folder on one computer: nothing else has a second copy. For a store in Azure Blob, see [deploy-azure.md](deploy-azure.md#restore-a-deployment-from-a-backup), which also says what is lost without each part and what a restored deployment does.

**What to keep:**

- **The whole store folder**: `<data>/referee` after `ether up` and `ether install`, else the folder in `referee` (and in `bucket`, if it is another one) in `config.json`.
- **The recovery key**, or the owner folder (`<data>/owner` on a one-node deployment). Without both, no new node can join.
- **`<data>/checkpoint.key`**: the key for saved secret files (`.env` and such). Without it only those files stay closed. **With `seal_store` on, everything stays closed without it.**

The store holds model keys, Git tokens and private chats in the clear. Protect the backup like a password. The reason that this is the default here: the key that Ether made is only on your computer, and with an encrypted store a lost disk would lose the store in the cloud too. To encrypt it, first save a copy of `checkpoint.key` in another place, then set `"seal_store": true` in `config.json` on each node and restart. There is no way back ([what the bucket shows](architecture.md#what-the-bucket-shows)).

**Back up:**

1. Stop the node (Ctrl+C, or its service). With several nodes, stop them all.
2. Copy the store folder with any tool that copies files, and `checkpoint.key` to another place.
3. Start the node.

**Restore on a new computer:**

1. The old nodes must not run any more. Two copies of one deployment both act on the Git host.
2. Copy the store folder to a new, empty folder. Copy `checkpoint.key` into the new data folder.
3. Set up a new node on the copy. It prints the node ID and the `ether owner sign` command:

   ```
   ether --data <new data> node setup --referee <new store folder> --name <name>
   ```

4. Sign it. If the owner folder is lost, the first line makes it again from the recovery key:

   ```
   ether owner --dir <owner folder> recover --recovery <recovery key>
   ether owner --dir <owner folder> sign --node <node ID> --name <name>
   ```

5. Start it: `ether --data <new data> node run --member <membership>`. After a crash of the old node it leads after about 12 s, else at once.
6. Sign in: `ether --data <new data> node claim` prints a sign-in code for the owner.
7. Each person opens Settings, My devices, "Nodes that hold my personal space", and adds the new node. Until then their private threads stay closed.
8. Remove the old node: `ether owner --dir <owner folder> remove --node <old node ID>`, then `ether --data <new data> node remove <entry>`.

A folder copy fits a folder only, and a Blob copy fits Blob only: the file names differ. To change the kind of store, restore first and then use `ether storage move`.

[tests/restore.rs](../crates/ether-e2e/tests/restore.rs) proves the restore in CI with nodes in one process. It does not run these commands themselves.

## Azure Blob with Microsoft Entra (no secret)

A SAS runs out and an account key is a secret on every node. With Entra the nodes keep no storage secret: the identity belongs to the deployment's nodes, and a role on one container is all it can do. Two ways (see "Storage identity" in [decisions.md](decisions.md)):

- **Federated**: the deployment is its own OpenID Connect issuer at its base URL. Each node signs a short assertion (5 minutes) with its own issuer key, and Entra trades it for a storage token. Works on any computer; needs a base URL that Entra can reach over HTTPS.
- **Managed**: the node runs on Azure (a VM, App Service, Container Apps) with a managed identity, and takes its token from the platform (IMDS, or `IDENTITY_ENDPOINT` and `IDENTITY_HEADER`).

The location says which: `azure+https://<account>.blob.core.windows.net/<container>[/<prefix>]?auth=federated&tenant=<tenant-id>&client=<client-id>`, or `?auth=managed` (add `&client=<client-id>` for a user-assigned identity). From the CLI, `ether storage test|move <location without ?auth>` with `ETHER_AZURE_AUTH=federated` (or `managed`), `ETHER_AZURE_TENANT_ID` and `ETHER_AZURE_CLIENT_ID` does the same. In the web app: Settings, Nodes and storage, Move to other storage, Azure Blob, Sign in with Microsoft Entra. Other nodes need nothing but the location.

### Federated: set up once

Placeholders: `<base-url>` is the deployment's public `https://` address (`--base-url`, no trailing slash), `<deployment-id>` is the deployment ID (`ether node status`), and the rest are your Azure names.

```sh
# 1. An app registration and its service principal.
az ad app create --display-name ether-storage-<deployment-id> --query appId -o tsv   # <client-id>
az ad sp create --id <client-id>

# 2. The federated credential: this deployment's issuer and subject.
az ad app federated-credential create --id <client-id> --parameters '{
  "name": "ether-<deployment-id>",
  "issuer": "<base-url>",
  "subject": "ether:<deployment-id>:storage",
  "audiences": ["api://AzureADTokenExchange"]
}'

# 3. The role, on the container only.
az role assignment create \
  --assignee <client-id> \
  --role "Storage Blob Data Contributor" \
  --scope /subscriptions/<subscription-id>/resourceGroups/<resource-group>/providers/Microsoft.Storage/storageAccounts/<account>/blobServices/default/containers/<container>

# 4. Test and move (the tenant ID: az account show --query tenantId -o tsv).
ETHER_AZURE_AUTH=federated ETHER_AZURE_TENANT_ID=<tenant-id> ETHER_AZURE_CLIENT_ID=<client-id> \
  ether storage test azure+https://<account>.blob.core.windows.net/<container>/<prefix>
```

`ether storage show` and the storage part of Settings print the issuer, subject and audience that the federated credential must name. A new role can take a few minutes to work.

The issuer documents are `<base-url>/.well-known/openid-configuration` and `<base-url>/.well-known/jwks.json`. They hold only public keys and are served with no session (cached 5 minutes). Behind Cloudflare Access or another sign-in proxy, add a bypass for exactly these two paths and nothing else (in Cloudflare Access: an application for each path with a Bypass policy for Everyone); else Entra cannot read them and the token request fails. Do not bypass the rest of the site.

Each node has its own issuer key (`issuer.key` in its data folder, never copied), signed by its node key; the JWKS lists the key of every member node that the owner has not removed. A new node publishes its key through a peer before it takes its leases. A new node that knows no peer yet (on a federated store it cannot read the node records in the store before its key is published) prints a hint: run `ether issuer-key` on it, and as the owner `ether storage trust-key <text>`. Entra may take a few minutes to see a new key.

### Managed identity

```sh
# A system-assigned identity on the VM (or: az webapp identity assign, az containerapp identity assign).
az vm identity assign --resource-group <resource-group> --name <vm-name> --query systemAssignedIdentity -o tsv   # <principal-id>
az role assignment create \
  --assignee-object-id <principal-id> --assignee-principal-type ServicePrincipal \
  --role "Storage Blob Data Contributor" \
  --scope /subscriptions/<subscription-id>/resourceGroups/<resource-group>/providers/Microsoft.Storage/storageAccounts/<account>/blobServices/default/containers/<container>
ether storage test 'azure+https://<account>.blob.core.windows.net/<container>/<prefix>?auth=managed'
```

## Move to the supervisor

A system-scope install of an older version runs one process (`ether run --service`, or `User=ether`, or the daemon as root). It keeps working, and keeps updating itself, until an admin moves it. Once per computer, from the unpacked archive of this version or newer:

- Windows (elevated terminal): `.\ether.exe install --scope system --print`, then `.\ether.exe install --scope system`. Keep `--account system` if the install used it.
- Linux: `sudo ./ether install --scope system`. macOS: `sudo ./ether install --scope system`.

The data folder, the node and the deployment stay. Then `ether doctor --scope system`, and in Settings, Nodes and storage, the node has the same ID. If your mirror signs with your own key, add it too: `ether install --update-key <public key>` (admin; see [updates.md](updates.md#permissions)).

## Move a user-scope node to the system scope

`--from-user` copies your user-scope data folder (keys, config, membership, store, referee folder, owner folder) into the machine data folder. It leaves out the files of a running node (`local.json`, `local.token`, `node.lock`), the work folders of runs and build output. It rewrites the folder paths in `config.json` (`referee`, `bucket`, `web`, `msb_home`) that pointed into the old folder, keeps every other key, and sets the access list. The old folder stays as it was; delete it when the system node works.

It refuses while a node runs on the old folder. Stop it first and keep it from starting again:

1. Stop the user-scope node, and remove what starts it: `ether uninstall --scope user` (or your own task or unit).
2. In an elevated terminal (Windows) or with `sudo`: `ether install --scope system --from-user <old data folder> --base-url <public address> --print`, then the same without `--print`. Pass `--msb <your microsandbox home>` to copy your `msb` instead of downloading it.
3. `ether doctor --scope system`.

With `sudo` on Linux and macOS, `--from-user` with no folder would mean root's folder: give the folder.

A tunnel or proxy (for example cloudflared) that points at the node's address keeps working when `--http` stays the same; it is not part of Ether. Point it at `--http` only, never at the model gateway port (see "The model gateway port").

With Cloudflare Access (or another sign-in proxy) in front of the node, the web app and the installed app (PWA) tell an expired Access session from a node that is off: they show "Your sign-in to <host> expired · Sign in again", and Sign in again goes through the Access login and back to the same page. Keep `/version.json` and `/sw.js` behind the same Access application as the app (no bypass rule is needed). A longer Access session duration means fewer sign-ins on a phone. See "The web client with no node on" in `docs/v1-progress.md`.
