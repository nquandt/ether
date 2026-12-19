# Ether node: research for the design (2026-12-18)

Design research only. No code. Labels used throughout:
- **[V]** verified in a source fetched or searched in this session (URL given).
- **[S]** from search-result summaries / secondary coverage, not the primary page.
- **[I]** inferred or from background knowledge; not re-checked today. Treat as a hypothesis to confirm.

---

## 1. Linux sandboxes on each host OS

### macOS

| Option | Footprint / model | License | Admin | Arch | Unattended fit | Notes |
|---|---|---|---|---|---|---|
| **Apple `container` CLI + Containerization (Swift package)** | One lightweight VM per container on Virtualization.framework [S: infoq, thenewstack]. 1.0.0 released 2026-06-09 [S: dev.to]. WWDC 2026 added "container machines" (persistent full Linux VMs from OCI images; default half of host RAM) [S: betterstack] | Apache-2.0 [V: github.com/apple/container] | Signed .pkg into /usr/local needs an admin password [V] | **Apple silicon only, macOS 26** (older not supported) [V] | Started with `container system start`; API is an XPC service `container-apiserver` [V]. Whether it can run before login (LaunchDaemon) is not documented [I: likely per-user launchd] | Not Docker-API compatible; Docker socket request closed "not planned" [S]. Memory freed in a guest is not returned to macOS until the VM stops [S] |
| **Lima** (CNCF Incubating) | One VM, VZ or QEMU or krunkit driver; v2.0 2025-11 (pluggable drivers), v2.3 2026-11-06 [V: cncf.io blog] | Apache-2.0 [S] | No admin for basic use; vmnet networking needs sudoers [V for v2.3 helper] | Apple silicon and Intel; macOS guest support too | Go library + `limactl`; can be embedded [I] | v2.3 adds `hostLoopback: false` (guest cannot reach host 127.0.0.1, VZ only) and sync-exclude for `.env`, aimed at AI sandboxes [V] |
| **Colima** | Wrapper over Lima; Docker/containerd/k8s runtimes; krunkit GPU option [S] | MIT [I] | No | Both | Per-user CLI | Thin layer; Lima directly is simpler to embed |
| **OrbStack** | Polished single VM, dynamic memory [S] | Proprietary; commercial use **$8/user/mo** [S: docs.orbstack.dev/faq] | Helper on install [I] | Both | GUI app, per user | Cannot be a required dependency for a product |
| **Docker Desktop** | One VM + privileged helper `com.docker.vmnetd` (admin prompt; skip with `--user` install) [V: docs.docker.com mac-permission-requirements] | Docker Subscription Service Agreement: paid for orgs with **>=250 employees OR >=$10M revenue** [S: docs.docker.com/subscription/desktop-license] | Yes by default | Both | GUI app, per user | Use only if the user already has it ("bring your own Docker") |
| **Virtualization.framework directly** | Your own VMM in Swift/ObjC | Apple OS API | Needs `com.apple.security.virtualization` entitlement, signed binary [I] | Apple silicon + Intel (VZ since macOS 11) [I] | Any process that is signed with the entitlement [I] | Most control, most work; this is what Apple container, Lima-VZ, Docker Sandboxes' own VMM do |

Also relevant: **Docker Sandboxes / `sbx`** CLI (standalone, no Docker Desktop needed) runs each agent session in a microVM with its own kernel and private Docker daemon, using Docker's own VMM on each OS's hypervisor; cloud sandboxes and `sbx move` between laptop and cloud (announced 2026-10-01) [S: docker.com/blog/why-microvms-the-architecture-behind-docker-sandboxes]. This is the closest product to Ether's sandbox layer; worth studying, not depending on (licensing unclear [I]).

**Recommendation (macOS):** default **Apple Containerization** (macOS 26 + Apple silicon), driven through the Swift package via a small signed Swift helper, or the `container` CLI/XPC API to start. **Fallback: Lima (VZ driver)** for Intel Macs, macOS < 26, or when the Apple stack misbehaves. Detect existing Docker/OrbStack and offer it, but never require it.

### Windows

| Option | Model | License | Admin | Arch | Unattended fit | Notes |
|---|---|---|---|---|---|---|
| **WSL containers (`wslc`)** | Ships in WSL **2.9.3+**; public preview 2026-06-29, **GA 2026-09-29** [V: blogs.windows.com, learn.microsoft.com/windows/wsl/wsl-container]. `wslservice.exe` (privileged service) creates a VM via HCS, then hands it to `wslcsession.exe` which runs **as the calling user**; **one VM + VHD per session**, separate from the WSL2 distro VM [V: devblogs wslc-architecture-deep-dive]. Networking "Consommé": guest traffic leaves as a normal user-mode Windows process (VPN/firewall friendly) [V] | Part of WSL (open source, microsoft/WSL) [V] | Installing WSL / Virtual Machine Platform needs admin once [I]; using sessions runs with user rights [S] | x64 confirmed; ARM64 not stated in docs [V: absent] | **Has an app API**: NuGet `Microsoft.WSL.Containers` with C#, C++/WinRT and C projections; objects `WslcService`, `Session` (CpuCount, MemoryMB, storage path), `Container`, `Process` (stdin/stdout events, signals, mounts, ports, GPU) [V]. Calling it from a SYSTEM service is not documented; the per-user session design suggests the daemon should run as the user [I] | Intune policy to allow/block and restrict registries; Defender for Endpoint sees container activity [V]. Compose is a top request, not shipped [S] |
| **Private WSL2 distro** (`wsl --import` of your own rootfs running containerd/podman/runsc) | Shares the user's single WSL2 VM | Free | Admin only to enable WSL | x64 + ARM64 [I] | WSL VM lives per user; idles out [I] | The pre-wslc pattern (Rancher Desktop, Podman, Docker Desktop all do this) |
| **Podman machine** | WSL provider by default, Hyper-V optional (admin) [S: docs.podman.io podman-machine] | Apache-2.0 | WSL: no after WSL install; Hyper-V: yes | x64, ARM64 [I] | Per user | Rootless by default on Windows [S] |
| **Rancher Desktop** | Private WSL distro; containerd or dockerd | Apache-2.0 [I] | Install admin [I] | x64 | GUI app | Heavy for an embedded dependency |
| **Docker Desktop** | WSL2 backend; `com.docker.service` privileged helper only on all-users install [V: docs.docker.com windows-permission-requirements] | Paid at >=250 staff or >=$10M [S] | All-users install: yes | x64, ARM64 | GUI app | BYO only |
| **Lima `hcs` driver** | Talks HCS directly, no QEMU; **experimental** in v2.3 (2026-11) [V] | Apache-2.0 | One admin step: add user to *Hyper-V Administrators* [V] | x64 [I] | Go library | Watch; not a default yet |

Nested virt: on an Azure/AWS Windows VM, WSL2 needs a nested-virtualization-capable size [I].

**Recommendation (Windows):** default **WSL containers via the `Microsoft.WSL.Containers` API** (built in, free, per-session VM, resource limits in the API). **Fallback: a private WSL2 distro** imported by Ether with its own containerd + runsc, for Windows builds with WSL < 2.9.3 or when the API is unavailable/blocked by policy.

### Linux

| Option | Isolation | Needs KVM | Rootless | Notes |
|---|---|---|---|---|
| **Docker Engine / Podman (rootless)** | Namespaces + seccomp; shared host kernel | No | Yes (Podman natively; Docker rootless mode) | Apache-2.0. Weakest boundary for untrusted agent code |
| **gVisor (`runsc`)** | User-space kernel intercepting syscalls [S: fly.io/learn/firecracker-vs-gvisor] | **No** (systrap platform) [I] | Partly | Modal uses it by default [S]. Syscall-heavy work pays a cost [S]. Runs inside cloud VMs and many container platforms without nested virt [I] |
| **Firecracker** | KVM microVM; E2B built on it [S] | **Yes** (`/dev/kvm`) | jailer | No GPU passthrough out of the box [S] |
| **Kata Containers** | Pod/container in a VM via QEMU or Cloud Hypervisor [S] | **Yes** | No | OCI runtime drop-in; slower boot than Firecracker [S] |

Cloud replicas: managed container platforms (e.g. Azure Container Apps) give no `/dev/kvm` [I], so microVMs need VM hosts with nested virt or bare metal; gVisor works in more places.

**Recommendation (Linux):** default **rootless Podman or Docker Engine with `runsc` (gVisor) as the OCI runtime**; **microVM tier (Firecracker or Kata/Cloud Hypervisor) when `/dev/kvm` exists**. Plain runc only as an explicit "trusted workload" opt-in.

Cross-OS note: every default above is "an OCI image runs in a Linux kernel the agent does not share with the host" except Linux-default-without-KVM (gVisor). Design the node's sandbox driver interface around OCI image + mounts + ports + limits + stdio, which all three defaults expose.

---

## 2. Running the daemon as a service

### Mechanisms and trade-offs

| OS | Survives logout and reboot, runs without the user | Runs only with the user |
|---|---|---|
| macOS | **LaunchDaemon** (`/Library/LaunchDaemons`, root or a role user, starts at boot) | **LaunchAgent** (`~/Library/LaunchAgents` or app-bundled via `SMAppService`, macOS 13+ [I]); starts at login, stops at logout |
| Windows | **Windows service** (SCM; SYSTEM, LocalService or a virtual account); starts at boot | Per-user: Startup folder / Task Scheduler at logon / Run key; Syncthing documents both, and warns a service **must** set a GUI password or run as an unprivileged user [V: docs.syncthing.net/users/autostart.html] |
| Linux | **systemd system unit** (dedicated user, e.g. Ollama's `ollama` user, 127.0.0.1:11434) [S: docs.ollama.com/linux] | **systemd user unit**; add `loginctl enable-linger` to start it at boot without login [V: Syncthing autostart docs] |

Key constraint for Ether: on macOS (VZ VMs owned by the launching user [I]) and Windows (wslc sessions run **as the calling user** [V]) the **sandbox stack is per-user**. A system-level node would have to run sandboxes as a dedicated service user (needs that user to have WSL/VZ set up) or impersonate. So:

- **Workstation mode (default):** per-user agent (LaunchAgent / logon task or per-user service / systemd `--user` + optional linger). Does not run when the user is logged out on macOS/Windows; that is a feature for "must not run without me".
- **Server mode (opt-in, and cloud replicas):** system service (LaunchDaemon / Windows service / systemd system unit) under a dedicated `ether` account that owns its own sandbox runtime. On Linux this is the normal cloud shape.

### How others split daemon and GUI

- **Tailscale macOS** has three variants: App Store (Network Extension, sandboxed, App Store updates, not before login), Standalone (System Extension, root but sandboxed, **Sparkle** updates, not before login), and open-source `tailscaled` (CLI only, can run before login, no auto-update, for admins) [V: tailscale.com/kb/1065/macos-variants]. Windows: `tailscaled` runs as a SYSTEM service, tray GUI per user, "unattended mode" keeps it up after logout [I].
- **Docker Desktop**: per-user GUI app + privileged helper (`com.docker.vmnetd` on macOS, `com.docker.service` on Windows) installed with admin; per-user install skips the helper and loses features [V].
- **OrbStack**: per-user app with helper; Sparkle-style updates [I].
- **Syncthing**: single binary with built-in web GUI, runs per user by default; service mode documented with caveats [V]; built-in signed auto-upgrade [I].
- **Ollama**: Linux = systemd system service under user `ollama` on 127.0.0.1:11434 [S]; macOS/Windows = per-user tray app hosting the same server, auto-update [I].
- **OpenCode 2.x**: one shared background service (`opencode serve --service`, local port, 49374 reported) used by TUI, web and desktop; the new Rune desktop app does not start it, it finds it and tells you how to start it if missing [S: news.sulat.com/2026/11/28/opencode-rune]. Same daemon + thin client split Ether wants.

### Updates and signing
- macOS: Developer ID signing + **notarization** for Gatekeeper; Sparkle (EdDSA-signed appcasts) is the de-facto updater (Tailscale standalone uses it [V]). A LaunchDaemon/helper should be updated by the app via `SMAppService` re-registration [I].
- Windows: Authenticode signing (Azure Trusted/Artifact Signing is the cheap cloud HSM route [I]); updater options: MSIX, Velopack/Squirrel, WinGet, or the service updating itself (download, verify signature, swap binary, restart via SCM) [I].
- Tauri's updater uses its own Ed25519 signature on top of OS code signing [S]; keys generated with an empty password in Tauri CLI 2.9.3–2.10.0 were broken [S].
- Linux: apt/dnf repos with signed metadata, or self-update of a single static binary verifying a signature (Syncthing model) [I].
- Rune/OpenCode: macOS and Windows dev builds auto-update; Linux manual [S].

**Recommendation:** one binary with `ether node install --user | --system`. Desktop app later is a client only; it never hosts the node (OpenCode/Tailscale pattern). Self-update in the daemon with a signed manifest (Ed25519, pinned key) + OS code signing on each artifact.

---

## 3. Local first-run setup UI on localhost

### Threats
1. **DNS rebinding**: an attacker domain re-resolves to 127.0.0.1 so the browser treats your daemon as same-origin. Ollama CVE-2024-28224, fixed in 0.1.29 (2024-03) [V: nvd.nist.gov/vuln/detail/CVE-2024-28224; nccgroup advisory]; NCC recommends validating `Host` and allowing only localhost/loopback names [S]. A 2026 NemoClaw issue reused the same technique against local Ollama [S: csoonline].
2. **CSRF from any website**: simple POSTs (form, `text/plain`) to 127.0.0.1 need no CORS preflight. Chrome's Local Network Access permission (prompt for public site -> loopback, Chrome 141/142, 2025) reduces this but is Chrome-only and user-approvable [S: developer.chrome.com/blog/local-network-access].
3. **Other local users / processes**: any user on the machine can connect to a loopback TCP port.
4. **Token leakage**: tokens in URLs end up in history, logs, Referer.

### How tools mitigate
- **Syncthing**: when bound to localhost, rejects requests whose `Host` is not localhost (anti-rebinding; `insecureSkipHostcheck` turns it off); REST API needs `X-API-Key`/Bearer; GUI uses a CSRF token; docs require a GUI password when run as a service [S: docs.syncthing.net/users/faq.html, forum.syncthing.net/t/is-the-host-check-value-added/23123].
- **Jupyter**: random token printed to the console as `http://127.0.0.1:8888/?token=...`; first request exchanges it for a cookie; XSRF cookie checks [I].
- **Ollama**: Host check after the CVE, Origin allowlist via `OLLAMA_ORIGINS` [I for the env var; S for the fix].
- **Docker Engine**: Unix socket / named pipe with filesystem ACL instead of TCP [I].

### Best practice for Ether's admin UI [I, synthesis]
1. Bind 127.0.0.1 and ::1 only; random or fixed high port; never 0.0.0.0 without an explicit flag.
2. **Strict Host allowlist** (`localhost`, `127.0.0.1`, `[::1]` with the port) on every request.
3. **Origin/`Sec-Fetch-Site` check** on all state-changing requests; reject cross-site. No permissive CORS. Require a JSON content type so cross-site requests need a preflight you refuse.
4. **First-run setup code**: daemon generates a one-time, high-entropy token at install, prints it to the console/log, writes it to a user-only file (0600 / user ACL), and the CLI opens `http://127.0.0.1:PORT/setup#code=...` (fragment, not query, so it is not logged or sent in Referer). Exchange it once for a `HttpOnly; SameSite=Strict` session cookie, then invalidate. Short TTL.
5. After setup, require a local credential (passkey/password or OS-level) for the admin UI; CLI and desktop app authenticate with a token file readable only by the owning user, or better via **Unix socket / Windows named pipe with ACL** (Windows supports AF_UNIX too [I]).
6. CSP, `X-Frame-Options: DENY` / `frame-ancestors 'none'` (clickjacking), no secrets in URLs after the first exchange.
7. Treat the remote (iroh) API as a separate listener with mutual key auth; never expose the localhost UI over the mesh.

---

## 4. Desktop shell options (later)

| Option | Status (2026-12) | Fit |
|---|---|---|
| **Tauri 2** | Stable; Rust backend + system webview; mobile (iOS/Android) targets; updater plugin with Ed25519 signing; sidecar binaries via `externalBin` (NSIS reinstall bug left a stale sidecar [S: github tauri issue 15134]); origin changes from `http://localhost` (dev) to `https://tauri.localhost` (prod), which matters for the daemon's Origin allowlist [S] | Best fit: reuse the daemon's web UI, small bundle (single-site claim 3.2 MB vs 85 MB Electron [S, unverified]) |
| **Electron** | Mature, heaviest; OpenCode Desktop moved Tauri -> Electron in April 2026 [S] | Safe choice if webview inconsistencies (WebKitGTK on Linux) hurt |
| **GPUI (Zed)** | Spun out as a standalone Apache-2.0 crate, **0.3.0, ~2026-12-09**, gpui.rs [S: zed.dev/blog/gpui-own-repository, alphasignal]; Windows and Linux supported; gpui-component 0.7.0 (2026-09-28) may still pin the older 0.2.2 [S] | Native, fast; no reuse of the web UI; young as a standalone library |
| **Rune (Anomaly / OpenCode team)** | **Exists.** `github.com/anomalyco/rune`: native Rust UI framework with its own GPU renderer, text engine, layout, animations; targets macOS, Windows, Linux and web (WebGPU, experimental); MIT, (c) 2026 Anomaly; **pre-release, no releases, consumers pin `dev` revs** [V: raw CHANGELOG; S: README summaries]. "OpenCode (Rune)" desktop app announced 2026-11-27, early dev build; claims 10-100x faster, unbenchmarked; AGENTS.md says no automated tests; official desktop remains Electron 2.4.x [S: news.sulat.com]. One report says OpenCode 2.6.0 (2026-12-17) switched desktop + embedded web UI to Rune [S: alphasignal, not verified]. HN reaction included "vibe coded" skepticism [S] | Interesting reference architecture (thin client discovering a local service); too immature to build on now |

**Mobile clients:** iroh has **official Swift (iOS/macOS arm64) and Kotlin (Android/JVM)** bindings [V: docs.iroh.computer/languages], so a phone app can be a real mesh peer (good for QR pairing and approvals). Tauri 2 mobile could share UI code with desktop [I]. A PWA cannot speak iroh natively except via iroh's WASM build through relays [V: iroh v1 blog says it compiles to WASM and runs in browsers].

**Recommendation:** Phase 1 = browser + tray-less; Phase 2 = Tauri 2 shell over the same web UI talking to the daemon over a local socket/pipe or authenticated loopback; phone = native Swift/Kotlin with iroh for pairing/approvals. Revisit GPUI/Rune in 2027.

---

## 5. Device pairing UX

### Prior art
- **magic-wormhole**: short human code (default 16 bits) + **SPAKE2** PAKE through a rendezvous server; an online attacker gets one guess per attempt (1/65536), failures are visible as WrongPasswordError; use longer codes if needed; a leaked code is a full compromise [S: magic-wormhole attacks.rst; RFC 9382].
- **Signal linked devices**: the **new** device shows a QR with a provisioning address + a fresh Curve25519 public key; the existing (phone) device scans it and sends an encrypted provisioning message; since 2025 also a one-time key for history transfer; QR carries a MAC on iOS [S: signal.org/blog/a-synchronized-start-for-linked-devices]. Phishing threat: attackers trick users into scanning a link QR (MITRE T1676, used by Sandworm) [S].
- **Syncthing**: device ID = hash of the device cert; both sides must add each other (mutual consent), optional introducer [I].
- **Tailscale**: auth keys (reusable/ephemeral/pre-approved); **Tailnet Lock**: new node keys must be signed by trusted signing nodes (min 2), signing via URL or `tailscale lock sign`; pre-signed auth keys allowed but "equivalent to a private signing key" if leaked [V: tailscale.com/docs/features/tailnet-lock, CLI reference].
- **iroh**: dial by public key (EndpointId), NAT traversal, relays, local discovery without internet; 1.0 released 2026-06-15 with stable wire protocol and APIs [V: iroh.computer/blog/v1].

### Recommended flows [I, design synthesis]

**A. "Pair my new computer to my mesh"**
1. New node's setup UI shows a QR **and** a short code. QR payload: new node's EndpointId + relay URL + 128-bit one-time secret + expiry (a few minutes). The short code (e.g. 4 words, ~40 bits) is the PAKE password for the same session.
2. Path 1 (phone in the mesh): phone scans the QR (Signal direction: new device displays, trusted device scans), dials the new node over iroh, proves knowledge of the secret, and the phone (a **signing device**) issues a signed membership certificate for the new node's key (Tailnet-Lock style). Both screens show the same 6-digit / emoji SAS; user taps confirm on the phone.
3. Path 2 (no phone): on any existing computer open "Add device" and type the short code; SPAKE2 over an iroh relay rendezvous; rate-limit to a handful of attempts, single use, then same SAS confirmation and signing.
4. Membership = signed statement in the mesh log; revocation = signed removal; require 2 signers to change signer set (Tailnet Lock pattern).
5. Copy warning in UI: "Only scan codes you created yourself" (anti-phishing lesson from Signal).

**B. "Add a coworker's computer to a project"**
- Not mesh membership. Owner creates a **scoped invite** (project/label scope, role, expiry, single use) shown as link + QR + short code; coworker's node redeems it, presenting its own EndpointId; **owner approves** after comparing a SAS or the coworker's node fingerprint read out-of-band (two-sided consent, like Syncthing). The result is a capability bound to the coworker's key, revocable, limited to that project's sandboxes/data. The coworker's own mesh stays separate (Tailscale node-sharing analog).

---

## 6. Language / runtime

| Concern | Rust | Go | TypeScript on Bun |
|---|---|---|---|
| iroh | **Native, primary, most complete** [V: docs.iroh.computer/languages] | **Community** bindings via iroh-ffi, `iroh-go` experimental, **requires CGO**, "may lag releases, cover fewer platforms"; matrix shows only Linux musl x64/arm64 [V/S] | Official JS bindings `@number0/iroh` via napi-rs for Node >= 20.3; no macOS x86_64 [V/S]; Bun napi compat not verified [I] |
| Windows service | `windows-service` crate [I] | `x/sys/windows/svc`, kardianos/service [I] | No first-class story; wrapper needed [I] |
| wslc API | WinRT/C projection; `windows-rs` can call WinRT [I] | C API via CGO [I] | N-API addon needed [I] |
| Apple Containerization | Swift helper either way | same | same |
| SQLite + log shipping | rusqlite; Litestream is Go (run as sidecar or reimplement WAL/LTX shipping); libSQL/Turso replication is Rust [I] | **Litestream embeddable** as library with VFS read replicas (v0.5.x; CGO via mattn, or ncruces fork pure-Go) [S: litestream.io/guides/vfs] | `bun:sqlite` built in; replication via sidecar [I] |
| Lima as library | no | yes (Go) | no |
| Cross-compile, static single binary | Good (cargo, cross); MSVC on Windows | Excellent **until CGO** (which iroh forces) | `bun build --compile` single binary [I]; large runtime |
| Mobile code sharing | Same core via uniffi to Swift/Kotlin (iroh-ffi uses uniffi) [V] | gomobile, weak | none |

**Recommendation: Rust** for the node. iroh is Rust-first with a stable 1.0 API; Go would rely on an experimental CGO binding and lose its cross-compile advantage; Bun lacks a Windows service story. Pay the cost on SQLite shipping (ship Litestream as a vetted sidecar binary or adopt an LTX-style shipper) and write thin Swift helper(s) for Apple Containerization. The same Rust core can be exported to iOS/Android via uniffi later.

---

## Sources
- https://github.com/apple/container ; https://github.com/apple/containerization ; https://dev.to/trknhr/apples-container-just-hit-v100-mid ; https://betterstack.com/community/guides/tools/apple-container-machines/ ; https://www.infoq.com/news/2025/06/apple-container-linux
- https://learn.microsoft.com/windows/wsl/wsl-container ; https://blogs.windows.com/windowsdeveloper/2026/09/29/wsl-containers-now-generally-available/ ; https://devblogs.microsoft.com/commandline/wslc-architecture-deep-dive/ ; https://devblogs.microsoft.com/commandline/wsl-container-is-now-available-for-public-preview
- https://www.cncf.io/blog/2026/11/08/lima-v2-3-native-on-windows-vmnet-on-linux-and-menu-tui ; https://www.cncf.io/blog/2025/12/11/lima-v2-0-new-features-for-secure-ai-workflows/
- https://docs.podman.io/en/stable/markdown/podman-machine.1.html
- https://docs.docker.com/subscription/desktop-license/ ; https://www.docker.com/pricing/faq ; https://docs.docker.com/desktop/setup/install/mac-permission-requirements/ ; https://docs.docker.com/desktop/setup/install/windows-permission-requirements/ ; https://www.docker.com/blog/why-microvms-the-architecture-behind-docker-sandboxes/ ; https://docs.docker.com/ai/sandboxes/
- https://docs.orbstack.dev/faq ; https://docs.orbstack.dev/licensing
- https://fly.io/learn/firecracker-vs-gvisor/ ; https://blaxel.ai/blog/gvisor-vs-firecracker-agent-sandboxing
- https://docs.syncthing.net/users/autostart.html ; https://docs.syncthing.net/users/faq.html ; https://forum.syncthing.net/t/is-the-host-check-value-added/23123
- https://tailscale.com/kb/1065/macos-variants ; https://tailscale.com/docs/features/tailnet-lock ; https://tailscale.com/docs/reference/tailscale-cli/lock
- https://docs.ollama.com/linux ; https://nvd.nist.gov/vuln/detail/CVE-2024-28224 ; https://www.nccgroup.com/research/technical-advisory-ollama-dns-rebinding-attack-cve-2024-28224/ ; https://www.csoonline.com/article/4214156/nemoclaws-ai-can-be-poisoned-through-a-browser-tab.html
- https://developer.chrome.com/blog/local-network-access
- https://github.com/tauri-apps/tauri/issues/15134 ; https://v2.tauri.app/plugin/updater/
- https://zed.dev/blog/gpui-own-repository ; https://alphasignal.ai/news/zed-spins-off-gpui-0-3-0-as-a-standalone-open-source-rust-ui-framework
- https://raw.githubusercontent.com/anomalyco/rune/dev/CHANGELOG.md ; https://news.sulat.com/2026/11/28/opencode-rune/ ; https://alphasignal.ai/news/opencode-rune-rebuilds-its-desktop-client-in-rust-for-100x-faster-performance ; https://braindetox.kr/en/posts/rune_rust_native_gpu_ui_framework.html ; https://opencode.ai/changelog
- https://signal.org/blog/a-synchronized-start-for-linked-devices/ ; https://attack.mitre.org/techniques/T1676 ; https://sources.debian.org/src/magic-wormhole/0.18.0-1/docs/attacks.rst ; https://www.rfc-editor.org/rfc/rfc9382.html
- https://iroh.computer/blog/v1 ; https://docs.iroh.computer/languages ; https://github.com/n0-computer/iroh-ffi
- https://litestream.io/guides/vfs/ ; https://pkg.go.dev/github.com/ncruces/litestream
