# Ether

Ether is a distributed environment for agentic project and product work. People and team agents work together on threads, work items and pull requests. One daemon runs on one computer, on several home computers, or as replicas in the cloud.

**Status: V1 is being built.** The design was done on 2026-12-19. [docs/v1-progress.md](docs/v1-progress.md) lists the built slices, and [docs/architecture.md](docs/architecture.md) shows how the code works today.

## What is here

| Path | What it is |
| --- | --- |
| [docs/architecture.md](docs/architecture.md) | The architecture as built on main, with diagrams and links to the code |
| [docs/architecture-drift.md](docs/architecture-drift.md) | Design vs code, one row per area: on track, changed on purpose, drift, not built yet |
| [docs/guide/](docs/guide/README.md) | The user guide: its outline, and "How Ether is put together" |
| [docs/decisions.md](docs/decisions.md) | The owner's decisions and the open questions, in one list |
| [docs/install.md](docs/install.md) | Install a node in the user scope or the system scope, on Windows, macOS and Linux |
| [docs/deploy-azure.md](docs/deploy-azure.md) | Deploy a server node on Azure Container Apps: the image, container mode, the node key in Key Vault, the Bicep template and the preflight |
| [docs/handoff.md](docs/handoff.md) | The hand-off checklist for a team that deploys Ether on Azure: prerequisites, steps, what is verified, gaps and operations |
| [docs/import.md](docs/import.md) | Bring an existing project into Ether: the import bundle, converters and cleaning |
| [docs/v1-build-spec.md](docs/v1-build-spec.md) | The V1 build spec: scope, adapters and the build order |
| [docs/architecture/exploration.html](docs/architecture/exploration.html) | The architecture page: identity, spaces, nodes, sessions, inference, channels, plugins, build plan |
| [docs/architecture/topology.html](docs/architecture/topology.html) | The topology study: one daemon, any number of nodes, leader by bucket lease |
| [docs/research/](docs/research/) | Research notes (UI patterns, the node daemon, mesh and peer computing) and the independent design review |
| [design/ui-v1-2026-12-19/](design/ui-v1-2026-12-19/) | UI v1, locked on 2026-12-19: 21 desktop and phone boards with PNG renders |
| [design/first-run-failures-2026-12-19/](design/first-run-failures-2026-12-19/) | First run and failure screens, locked on 2026-12-19: 12 boards with PNG renders |
| [design/logo-2026-12-20/](design/logo-2026-12-20/) | The logo: the concept rounds and the final kit (the Thread ball e of "ether") |
| [design/tools/](design/tools/) | The scripts that generate and render the boards |

Open the HTML pages in a browser. They need no build step.

## License

Ether is source-available under the [Functional Source License 1.1, ALv2 Future License](LICENSE.md) (FSL-1.1-ALv2). You may use, change and share it for any purpose except a Competing Use: a commercial product or service that offers the same or similar functionality. Internal use at a company is permitted. Two years after each version is released, that version also becomes available under the Apache License 2.0. The name and the logo are not licensed for forks.

Contributions are welcome under the terms in [CONTRIBUTING.md](CONTRIBUTING.md).
