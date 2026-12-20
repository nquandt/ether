# First run and failure screens (locked 2026-12-19)

The owner locked these screens on 2026-12-19, together with UI v1 ([../ui-v1-2026-12-19](../ui-v1-2026-12-19/README.md)). They are rows 9 and 10 of the design canvas. Change them only with a new owner decision. Put a later design in a new dated folder.

The `renders/` folder has a PNG of each board (dark theme). The `boards/` folder has the `.dc.html` source of each board for the design canvas.

| Row | Desktop | Phone |
| --- | --- | --- |
| 9 First run | SetupTerminal (terminal on the node), FirstRunWho, FirstRunSetup | FirstRunWhoPhone, FirstRunSetupPhone, FirstRunTokenPhone |
| 10 Failure screens | ThreadFailed, Problems, Degraded, Paused | ThreadFailedPhone, OfflinePhone |

## First run: rules

1. Setup runs only on the node, with `ether setup` over the local socket. There is no setup page on the network.
2. The terminal prints a claim link and a one-time code that expires after 10 min. The first person who claims Ether is the owner.
3. One question: "Just me" or "My team". Just me: projects act as the owner. My team: projects act as an agent, and a project with more than one member needs an agent.
4. A short checklist stays on Threads home until it is done: a model, GitHub, the first project. "Pair another computer" and "Add an agent" are for later.
5. GitHub: the GitHub App connection is the main button. A personal access token is a smaller link. Its page tells what the token needs and why the app is safer.

## Failure screens: rules

1. Every problem has one shape: what happened, what is safe, and one main action.
2. Red = stopped, needs you. Amber = blocked, needs you. Blue = Ether handles it; for information only.
3. Ether retries a failed step one time by itself. After that, it stops and asks.
4. Always tell what is safe: the saved steps, the commits on the Git host, and whether a PR exists.
5. A problem with the whole app is a banner, never a modal. Work continues where it can.
6. A message written offline waits on the device and sends when the device is online.
7. When no node is on, Ether is paused, not broken. The web client keeps a read-only copy of the app, so it shows "Ether is paused" with the last data it saw. Turn on any node and Ether continues.

The rules for events and schedules during a pause are in [docs/v1-build-spec.md](../../docs/v1-build-spec.md#when-no-node-is-on-owner-2026-12-19).

## Changes after the lock

- 2026-12-20 (owner decision): the model step of the setup list on Threads home ("Connect a model") offers "Sign in with GitHub Copilot" first, a personal login as on the FirstRunSetup board ("… · for your own sessions only · Change"), next to an API key, an endpoint, a Pi login and the try-out model. In team mode only a shared model completes the step, since agents cannot use a personal login; in just-me mode a personal login completes it.
