# Ether design review

Reviewer: independent design review, 2026-12-18. Scope: the Ether architecture page (`docs/architecture/exploration.html`, all prose and JS arrays), the topology study (`docs/architecture/topology.html`, read in full), the owner's direction notes (summarized in `docs/decisions.md`), and samples of the platform repo (ADR 0006, ADR 0015 outline, `docs/open-items.md`, memory notes on the sqliteless cutover, Orchestra web and "own the work", and source line counts of the five products).

Marking: **[V]** = checked in a source (named). **[J]** = my judgment.

---

## Verdict

The design is strong on identity and governance (owner/actor/payer by space, caller lists, kill switch, per-agent budgets, credentials outside the sandbox) and that part is a real edge over the alternatives for a multi-team Microsoft shop. As a product for people who want to *build things with agents*, it is under-designed where users spend their day (work intake, review of agent output, CI and review feedback loops, quality, search, memory) and over-designed where they rarely look (leader failover across home computers, per-tool-call session migration between ARM and x86, Compose stacks split across nodes, a plugin platform with WASM and approval workflows). It moves the seams of five products into distributed-systems seams inside one daemon, and asks one engineer to rebuild about 170k lines of working code plus several hard new systems before a user gets anything they cannot get today from Copilot coding agent or Claude Code. As written it will not ship a useful version in a reasonable time. With the scope cut below (single writer, no failover, turn-level resume, web + GitHub/ADO + Teams, skill packs instead of a plugin runtime) and the review loop designed first, it can work and be worth it for the work group.

## Top 5 changes

1. **Design the core loop before any infrastructure, and make it the first milestone.** Work item → agent thread → PR → CI result → review comments → agent fixes → human merge in GitHub/ADO, with notifications and a "what agents did" view. Write the screens and the states (including failure) for that loop; today it is one sketch and six cards (#experience).
2. **Cut the distributed core from the first year.** One writer node (Mac mini or one Azure replica) with SQLite and a backup to a bucket (or sqliteless via Hrana, which the platform already runs). Laptops are clients and optional workers, never leaders. Sessions resume at turn end (Sand's checkpoint plus the harness's own resume), not per tool call. Defer leader election, standby takeover, per-step file snapshots, cross-node session networks and iroh mesh beyond node→server.
3. **Fix the identity contradictions and the confused-deputy read path.** Decide honestly where background on-behalf-of still exists (personal automations with refresh tokens, plugin "on behalf of the person who clicks", Footing Apply) and govern it; apply the service-link leak rule to repos and documents the agent reads with wider rights; make direct chat use project-like write narrowing; default team agents to least privilege, not "all the team's groups"; restore ADR 0006's rule that agent credentials (blueprint certificate, vault key) never live on a computer one person controls.
4. **Add the trust and quality layer.** Evaluation of agents/personas/harnesses on your own repos (Agent Plane's "test bench"), outcome metrics per agent (PRs merged, reverted, review rounds, cost per merged PR), human review of record in the Git host, retention and deletion policies for transcripts and step logs.
5. **Replace the plugin platform with "skill packs + run templates + saved views" for v1.** That covers Footing, a security audit and deployment checks. Defer frames, WASM, service links with live DB access, metric provenance and in-app plugin authoring/approval until a second team asks for them.

---

## Findings by theme

### A. Scope and feasibility

**A1. Blocker. The build is a rewrite of five products plus four new hard systems, for one engineer.** [V+J]
- Section: #shape, #learned, #build; direction notes "Collapse five products".
- Problem: the five products are about 172k lines of non-test TS/Go/C# today (orchestra 34k, sand 76k, switchboard 13k, agentplane 18k, footing 31k; counted from `git ls-files` in the five product repos) [V]. Ether keeps most of their features (gateway with MCP rules, typed runs, inbox, agent registry, Docker broker, egress, vault) and adds: a leader lease with log shipping and followers, an iroh mesh, per-step durable sessions across nodes, cross-node Compose networking, an inference router with shape translation, eight channels with an edge relay, and a plugin platform with versions, approvals, frames and WASM [V, #build M0–M4]. Each of these is a product-sized effort.
- Scenario: twelve months in, M2 (agents + identity) is not done because M0's "checkpoints and restore" and the log shipper ate the time; the work group still uses Orchestra.
- Fix: the cut list in "Scope and sequence" below. Treat everything else as research tracks with a written trigger for starting them.

**A2. Major. The complexity moves; it does not disappear.** [J]
- Section: #learned ("In one server, most of these problems do not exist").
- Problem: the header renames, three grant stores and wake pings go away, but in exchange you get leader/follower read staleness (reads up to 1 s old, #topology Follower), forwarded writes, epoch fencing on every write and gateway call, a settle window, node reports, edge relay delivery, sandbox shim spooling, and per-space DB files with cross-space queries (the topology study itself says cells make "the inbox, search" harder). These seams are harder to debug than HTTP headers.
- Scenario: a user sends a message through a follower, the UI reads from another follower 800 ms stale, and the message "disappears" for a second; or an approval clicked during the settle window waits 30 s with no explanation.
- Fix: one writer, no followers serving reads in v1; read-your-writes by routing the UI to the writer.

**A3. Major. M0 is not useful compared with what users already have.** [J]
- Section: #build M0 ("personal threads with one harness on a local Docker node").
- Problem: M0 is a local chat with Pi in Docker. Claude Code, Codex and Copilot CLI already do that with better harnesses. The page says identity and multiplayer "are the reason Ether exists" but places them at M1–M2.
- Fix: make the first usable milestone "a team project with one team agent that takes work items and opens PRs" on one node, with Entra sign-in. Local, no-Entra mode can come later as a demo path.

### B. The core loop: building with agents

**B1. Blocker. The review and feedback loop is not designed.** [V+J]
- Section: #experience (6 cards + 1 sketch), #runtime life cycle.
- Problem: there is no design for: how a PR's CI result returns to the agent; how review comments in GitHub/ADO become prompts; who is the reviewer of record; what happens on merge conflicts; how a work item's state follows the PR; how a person compares two attempts. The sketch shows an Ether card "approve merge of PR #212 into main?" [V, screen sketch], which suggests the agent's GitHub App merges after a click in Ether.
- Scenario: an engineer hands off a flaky test fix. CI fails on the PR. Nothing in the design says the agent sees it. The engineer comments "use a fake clock" in GitHub; the design's GitHub channel says a comment @mentioning the agent arrives as a ChannelEvent, but only if the comment author is a caller and has repo write access [V, #callCheck], and nothing says the agent continues the same session/branch.
- Fix: define a "PR lifecycle" in the runs engine: CI status, review comments and conflicts are events on the run; the agent continues the same thread and branch; humans approve and merge in the Git host (branch protection is the control of record); Ether's card links there. Never merge from Ether by default.

**B2. Major. Work items are named but not designed.** [V+J]
- Section: #model ("Project: members, work items"), #experience Focused.
- Problem: ADR 0002 put work items in Azure Boards; Orchestra has its own board with tracking modes [V, memory orchestra-web-two-areas]. Ether says nothing on whether work items are native, synced with GitHub Issues / ADO Boards / Linear, or both. For teams that already plan in ADO or Jira, a second board is a non-starter.
- Scenario: a PM's backlog lives in ADO Boards. To hand an item to an agent they must copy it into Ether.
- Fix: decide "external tracker is the source of truth, Ether mirrors and links" as the default for work orgs; native items only for solo/home. Add it to the Decisions table.

**B3. Major. No first-class outputs other than threads and PRs.** [J]
- Section: #model ("Thread: messages, authors, artifacts" — the only mention).
- Problem: PMs, designers and analysts produce specs, mockups, data answers and decision records. There is no artifact/document model, no versioning, no "promote this thread's result to a spec on the work item".
- Scenario: a PM asks the assistant to turn customer notes into a spec, refines it with two engineers, and wants the Platform agent to plan from it. Today the spec lives as messages in a personal thread, then has to be "moved with history" into the project, which also exposes the whole private conversation [V, #identity Multiplayer "Move with history"].
- Fix: artifacts as typed, versioned objects attached to threads and work items; "share this artifact to the project" without moving the whole thread.

**B4. Major. "The harness does not matter to the person who gets the result" is unproven and probably false.** [V+J]
- Section: #inference "One harness first"; Decisions "Harness?".
- Problem: harness design (tools, context management, compaction, sub-agents, planning) changes result quality a lot. Pi is chosen for durability seams, not output quality. Engineers will compare Ether's results with Claude Code or Codex on their own machine.
- Scenario: an engineer runs the same bug fix in Claude Code locally and in Ether; Ether's PR is worse; they stop using Ether.
- Fix: choose the harness by a benchmark on your own repos (see D1). Keep the gateway so any harness works; let a project pick Claude Code (Anthropic shape) or Codex (OpenAI shape) where those win.

**B5. Minor. Delegation and multi-agent work is one card.** [V, #experience Delegate]
- Child threads with personas are sketched, but there is no budget split, no max depth, no merge of child branches, and no rule for children that ask questions while the parent is parked.
- Fix: put limits and branch strategy into the typed runs contract.

### C. Identity and security

**C1. Blocker. Agent credentials on computers one person controls; this reverses ADR 0006 without saying so.** [V]
- Section: #topology roles ("Server node: holds the vault key and the bucket credential"), #identity ("certificate in the local vault on a home server"), #hosting flavors; ADR 0006 Decision: "An identity runs only on compute that no single person controls … root on the host can read its tokens. The Sand flag `local: true` on an identity is withdrawn."
- Problem: a server node holds the blueprint certificate, which can mint a token for every agent in the deployment. In a work group, a "trusted" server node on someone's workstation makes that person able to act as every team agent. Worker nodes hold no vault key, but root on a worker can read the session ticket the egress layer adds and use it, within that session's policy, while the session lives.
- Scenario: the work group lets a tech lead's Mac mini be a server node "for capacity". The lead (or malware on it) can push as the Security agent to any repo the Security agent can write.
- Fix: in work orgs, server nodes only on managed compute (Azure replicas); home/personal machines may be workers for the owner's own and assistant sessions only, or for team agents only with an explicit per-agent "may run on node X" policy. Bind session tickets to the node key (iroh) so a copied ticket fails from another host. Say in the Learned table that ADR 0006's rule is kept or deliberately dropped.

**C2. Major. "Read follows the agent" turns every caller into a reader of everything the agent can read, and the leak rule does not cover it.** [V]
- Section: #identity "Read follows the agent", #callers, #plugins "Leak rule".
- Problem: a caller who cannot read Team B's repo can ask the agent to summarize it; the result lands in a project thread visible to all project members, including non-callers ("Project threads are open to members"). The service-link leak rule ("data fetched with one caller's rights does not go into a thread with a wider audience") is the right idea but applies only to service links, not to repos, work items or docs read with the agent's identity.
- Scenario: a contractor in the Supply chain team asks the agent "what does the payments service do with card numbers?" and gets code excerpts from a repo they were never given.
- Fix: default read scope = project repos + an org allowlist of "inner-source" repos; anything else needs the caller to have read access too (intersection), or a sponsor-approved exception. Apply the leak rule to all agent reads.

**C3. Major. The design says it removes background on-behalf-of, but keeps it in three places.** [V]
- Section: #identity intro ("This removes the hardest case … the Footing Draft path of ADR 0015"); Entra figcaption ("Refresh tokens work, so personal automations can run while you are away"); #plugins plugParts Runs ("owner mode … on behalf of the person who clicks"); footMap ("Apply: branch and draft PR as the engineer → the run's on-behalf-of owner mode").
- Problem: personal automations and plugin runs that open PRs as the engineer are exactly background OBO. That is fine, but it is then not "removed", and it needs the controls ADR 0015 tried to define (scope, expiry, revocation, audit).
- Fix: name it: "delegated background work" with explicit consent per automation/plugin, refresh-token lifetime, revocation in the person's settings, and a visible "acts as you, while you are away" label.

**C4. Major. Direct chat gives a caller the agent's full write access across all its repos.** [V]
- Section: #identity rw table and card "Direct chat is wider on purpose".
- Problem: the page says "write access is visible in one place, the project", then makes direct chat an unscoped path. Any caller (default: the whole owning team) gets the union of the agent's write access without a project.
- Scenario: a junior engineer DMs the Platform agent in Teams, "bump this dependency everywhere"; it pushes branches to 40 repos.
- Fix: direct chat is read-only by default; writes require choosing a project (or a sponsor-approved "cross-repo" persona with a repo cap).

**C5. Major. Team agents default to all of the team's groups.** [V]
- Section: #model Agent card ("By default it gets the same access as its team: it joins the team's Entra groups").
- Problem: team groups often carry production Azure RBAC, Key Vault access and admin roles. Default-broad is the opposite of the narrowing principle the rest of the page relies on.
- Fix: default to repo access + read-only Azure; elevations are declared and approved (Agent Plane already has "declared elevation" [V, #learned]).

**C6. Major. Entra Agent ID is a dependency with licensing and preview risk, and it gates every team feature.** [V partly]
- Section: #identity, #hosting flavors ("Agents: the assistant (needs Entra for Agent ID)"), Decisions "Still to test in a tenant".
- Problem: Microsoft's docs currently tie Agent ID features to Agent 365 / Microsoft 365 E7 licensing for users in some pages and say "available for all Entra customers" in others; agent users need Agent 365 (Frontier preview) [V, Microsoft Learn: "What are agent identities", "Agent ID governance overview", Agent 365 identity]. ADO acceptance of agent identities and Azure RBAC via groups are listed as untested [V, Decisions]. The home/solo path ("personal tenant") additionally needs tenant-wide admin consent and a blueprint certificate.
- Fix: put an identity adapter in front of Agent ID with a plain fallback (app registration / managed identity per agent, GitHub App per agent) so M2 does not block on Microsoft. Run the tenant tests before M2 design is frozen; record licensing per feature.

**C7. Minor. Contradiction on local identities.** [V] #hosting says local agents "need Entra for Agent ID"; Decisions says "Local mode without Entra: one owner account and local agent identities". Pick one.

### D. Trust, quality and visibility

**D1. Major. No evaluation of agents, personas, models or harnesses.** [V+J]
- Section: absent. Agent Plane's direction was "catalog + test bench" [V, memory index "Agent runs direction"]; Ether keeps the catalog but not the bench. Only plugin skills have tests (#ruleSkills).
- Scenario: an admin changes the "smart" alias from Claude to GPT on Foundry for cost; nobody knows whether PR quality dropped until reviewers complain.
- Fix: a bench of tasks per project (past issues with known fixes), run on alias/persona/harness change; outcome metrics per agent.

**D2. Major. No "what did agents do and was it good" view for leads.** [V+J]
- Section: #identity Controls (cost per agent is recorded), #experience.
- Problem: cost is recorded per call, but there is no report surface: per agent/project/week activity, PRs opened/merged/reverted, time saved, cost per merged PR, failing sessions, budget burn forecast.
- Scenario: a tech lead on Friday wants to know what the Platform agent did, what it cost and what got rejected. The design gives them the inbox and threads.
- Fix: a project "Agents" report page in M2, fed by the audit/usage records already designed.

**D3. Major. Retention, deletion and compliance are absent.** [J]
- Section: #identity ("A team agent never has an unrecorded conversation"), #sessions step parts (transcripts, file trees, "kept files (secrets sealed)", service volumes in the bucket).
- Problem: everything is kept forever, including code and data snapshots per tool call in a bucket that at home may be R2 and travel over public n0 relays. No retention per project, no deletion when a person leaves, no legal hold, no export/eDiscovery, no data residency choice, no PII handling for data an agent pulled from a service link. Sponsors can read every direct chat, which needs an HR/privacy notice in many companies.
- Fix: retention policy per space (transcripts N days, step logs until session end + N days), deletion on offboarding, audit export, residency setting for the bucket and relay.

**D4. Minor. Cost visibility for people.** [V] Budgets exist for agents/teams/projects; the person's assistant spend on a company endpoint has no cap in the design ("Who pays: you"), and sandbox minutes on home nodes have no price. Add a personal budget and a node cost rate.

### E. Durability, topology and storage

**E1. Major. Per-step durable migration solves a problem a topology choice removes.** [V+J]
- Section: #sessions ("Close the MacBook at a coffee shop, and the Linux box continues"), durLayers, stepparts.
- Problem: the motivating case disappears if sandboxes do not run on the laptop: the laptop is a client, the always-on node or cloud pool runs the work. In exchange for that case the design needs: file snapshots after every file-changing tool call (via overlay upper-folder diffing), derived-file layers keyed by lock files and os/arch, harness session file copies, a gateway answer cache, epoch on every gateway call, crash-loop detection, and a durable harness track on an experimental library ("API changes most releases") [V, durableWays A].
- Also: the "answer by request hash" cache will rarely hit, because a resumed harness rebuilds its request with different IDs, timestamps or cache markers [J].
- Fix: v1 = turn-end checkpoints (already built in Sand) + harness native resume + "interrupted, outcome unknown" note. Run agent work on always-on compute. Revisit per-step only with data on how often turns are lost.

**E2. Major. The storage plan brings back the handoff library the platform just abandoned.** [V]
- Section: #topology, Decisions "Language and runtime?", "Who leads?" ("Each space has its own database file").
- Problem: the owner moved all products off the per-product handoff library (Litestream, lease, write gate, last sync) to sqliteless over Hrana because "we repeated the same restart and proof work in each product" [V, memory sqliteless-cutover]. The POC already hit "the stop signal of Container Apps also ends Litestream" [V, docs/open-items.md] and "the multi-db server holds every database's lease" [V, memory]. Ether embeds that same machinery again (Litestream as a library or "our own log shipper"), now across N per-space DB files, plus followers replaying logs.
- Fix: in Azure, use sqliteless via Hrana as the store (it is already the platform's single fix point). At home, one writer with periodic backup to a bucket; no standby. Decide per-space DB files only if cells are actually planned.

**E3. Major. Leader failover at home is a niche need with a high cost.** [J]
- Section: #topology ("The test: if I turn off the computer that leads now, do the others continue?").
- Problem: the test is the owner's preference, not a user requirement. Most users will run one node or Azure. A Mac mini that stays on meets the need at a fraction of the complexity. For Azure, a single replica with fast restart (sqliteless handover is 1–2 s planned [V, topology study]) is enough for a control plane.
- Fix: defer standby/takeover to after the core loop has users.

**E4. Minor. Two rules for a session that runs twice.** [V] Topology study failures table: "The older start wins and the newer copy stops"; main page #sessions: the old node is fenced and the higher epoch continues. Pick one (the epoch rule).

**E5. Minor. Inconsistent numbers.** [V] Leader lease ~15 s vs session lease 30 s; topology step "~47 s: sessions restart from their last checkpoint" vs sessions "from the last committed step". Align the words.

**E6. Major. Cross-node Compose networking (M3b) should be cut.** [V+J] The page itself says "This is the hardest part, and no existing tool does it" [V, #netCards]. No user journey needs a Postgres on one home computer and the agent on another. Keep "one stack, one node".

### F. Channels and inference

**F1. Major. Eight channels plus an edge relay is too wide for v1.** [V] #chtable lists web, Teams, Slack, email, GitHub, Linear, A2A, MCP, REST. Each has identity mapping, rendering, approvals and delivery state. Fix: web + GitHub/ADO (needed for the PR loop) + Teams (the work group's channel). Slack, email, Linear, A2A, MCP later.

**F2. Minor. Shape translation is a long tail.** [V] The page admits tool calls, thinking and caching lose detail (#infCards). Keep translation out of v1: pick backends that natively serve the harness's shape (Foundry, AI Gateway and Bedrock serve all three, per the page).

**F3. Minor. Personal-login backends are fragile third-party paths.** [V] Copilot-through-a-proxy needs GitHub confirmation (Decisions); the Claude path depends on the OMP login library tracking Claude Code's client. Treat both as optional adapters, never on the critical path of a milestone. (I do not re-open the owner's terms decision.)

### G. Plugins

**G1. Major. The plugin system is a platform, not a feature.** [V]
- Section: #plugins (manifest with 10 parts, declarative component catalog, sandboxed frames on their own origin, bridge, WASM, sandbox jobs, service links with SQL/ServiceNow/Datadog, metric provenance, test installs with fixtures and screenshots, N-of-M approvals, major-version re-approval, catalogs).
- Problem: each part is reasonable; together it is Atlassian Forge plus Grafana plugins. The real first cases (Footing, a security audit, a deploy check) need: a skill pack, run templates with output schemas, a schedule, a stored result table, and a declarative page. The owner's own simplification (rules as skills, no CLI) already shows this.
- Fix: v1 plugin = skill pack + run templates + triggers + a result store + declarative views from a small catalog. Frames, WASM, service links, metric provenance, in-app authoring and approval workflows each wait for a named second user.

**G2. Major. Service links with live data access are a security product of their own.** [V] #linkRules: project identity per link, OBO opt-in, row/time budgets, leak rule, write links with per-tool approval. Security owners will ask for DLP, masking, query review and audit export before allowing SQL access to production data from agents. Defer; start with vendor MCP servers in read-only mode through the existing gateway rules.

**G3. Minor. Hero says Footing becomes a module; the plugin section says it is never built in.** [V] #shape "Collapse five products into one daemon … and Footing become modules" vs direction notes "Footing is an optional plugin, never built in". Fix the hero.

### H. Experience gaps

**H1. Major. Notifications, search and memory are thin.** [V+J]
- Inbox exists; there are no notification preferences, digests, or mobile push. Search across threads/projects is not designed, and the per-space DB split makes it harder (topology study admits it). "Memory" is listed as a platform tool (#learned) with no model: what is remembered, per project or per agent, who can see or edit it, how it expires.
- Fix: a project memory (facts, conventions, decisions) as editable artifacts the agents read; full-text search in the single store; notification rules per person.

**H2. Major. First run and migration are not designed.** [J]
- Solo: the five-minute local mode has no agents and no projects worth having, so the first impression is "a worse Claude Code". Work group: no plan to move existing Orchestra projects, threads, automations, Agent Plane definitions and Footing data; no coexistence period.
- Fix: a first-run flow that connects a repo and runs a real task end to end; an import for Orchestra projects/work items and Agent Plane agents; a dated coexistence plan.

**H3. Minor. Failure UX.** [J] Users will see: writes paused (bucket unreachable), session moving, budget stop, agent suspended, caller refused in Teams, crash-loop stop. None has a designed message or recovery action beyond "goes to the inbox". Write the error catalog with the screens.

**H4. Minor. Mobile.** [V] Desktop/mobile are "later" (#shape). Teams on a phone is a reasonable stopgap if approvals render as cards; make the web client responsive for inbox + thread from M1.

---

## User journeys

**Engineer, solo at home**
1. *Fix a bug overnight.* Opens Ether, quick thread with the assistant, points at a repo, asks for a fix. Works in M0, but the assistant acts as them with their own GitHub OAuth, so it is the same as Claude Code's cloud sessions or Copilot agent, with more setup (Docker, Ether, Entra or local owner). Clumsy: no "assign issue" path from GitHub in M0.
2. *Close the laptop mid-run.* The design's showcase. Simpler answer: run on the Mac mini; the laptop is a browser.
3. *Use a Claude or Copilot plan.* Works through the inference layer (owner decision), personal only.

**Engineer in a team**
1. *Hand off a bug, review the PR.* Assign a work item to the team agent → thread → PR. Gaps: CI failure and review comments do not flow back (B1); merge "approve" card in Ether conflicts with GitHub review of record.
2. *Learn from another team's repo.* Works by design ("read follows the agent"), but exposes data to the whole project (C2).
3. *Pair with a colleague in a thread.* One driver, queue, take over: designed. Handoff of the work item owner: not designed.

**Tech lead**
1. *What did agents do this week, what did it cost?* Records exist; no report (D2).
2. *Stop a runaway agent.* Suspend + Entra disable + budgets + rate limits: well designed. Best part of the page.
3. *Change the model for cost.* Change an alias; no evaluation of impact (D1).

**Product manager (non-engineer)**
1. *Idea → spec → shipped work.* Personal thread with the assistant → spec lives in messages (B3) → "move with history" exposes the whole chat → work items in Ether or ADO is undecided (B2) → agent builds → PM wants a preview: previews via the server with sign-in exist. Clumsy start to finish.
2. *Ask "where is feature X?"* Project thread with the lead agent; works if the PM is a caller. If not a caller, they can read but not ask (by design); likely confusing.
3. *From a phone in Teams.* @mention works; approvals as cards work if the PM is a caller.

**Designer / analyst**
1. *Check a UI change.* Preview link through the server: good. No visual diff, no annotation on a preview.
2. *"These numbers are off" on a dashboard.* The metric-provenance flow is thoughtful but sits on the deferred-able plugin + service link stack; for v1, this journey has no answer.

**Admin / security owner**
1. *Onboard a team.* Create team (Entra group) → agent identity from the blueprint → GitHub App installation → ADO Basic seat → budget → callers/sponsors. Many steps across Entra, GitHub and ADO with no onboarding wizard or checklist designed.
2. *Limit spend.* Budgets per agent/team/project with 80/100% rules: designed. Personal spend on company endpoints: not capped (D4).
3. *Answer audit questions.* Actor/owner recorded on every call: good. Retention, export, deletion, residency: absent (D3). Agent credentials on personal hardware: blocker (C1).

**A team adding its own plugin**
1. *Security audit plugin.* With the v1 cut (G1): skill pack + run template + schedule + results page — feasible in days. With the full design: manifest, catalog views, capability lint, test install, N-of-M approval — weeks, and blocked until M4.
2. *Dashboard plugin with live data.* Needs service links (G2); security review will stall it.

---

## Scope and sequence

The current order (M0 local core → M1 projects → M2 agents → M3 reach incl. node moves → M3b session networks → M4 plugins / cloud) puts differentiating value late and expensive infra early (M0 already contains checkpoints and restore; M3 contains multi-node takeover).

Smallest useful version (my proposal):

- **V1 "team agent ships PRs"** (one node: Azure replica or Mac mini): Entra sign-in; projects with members; work items mirrored from GitHub Issues / ADO Boards; one team agent per team (GitHub App + ADO identity; Agent ID behind an adapter); personas; threads with multiplayer; the PR loop (B1); inbox + Teams notifications/approvals; inference gateway with profiles, aliases, budgets, suspend; one harness picked by benchmark; turn-end checkpoints; audit and an agents report.
- **V2**: personal assistant space, automations, skill-pack plugins (Footing), Slack, worker nodes (home computers) for capacity.
- **Later, each with a trigger**: standby failover, per-step durability, cross-node networks, frames/WASM/service links, email/A2A/MCP endpoints, Linear, personal-login backends, cells.

Cut outright for now: cross-node Compose (E6), the gateway answer cache (E1), the WASM plugin runtime, in-app plugin authoring with approvals.

---

## Comparison

| Alternative | What a user gets | Where Ether is clearly better | Where Ether is not worth it |
|---|---|---|---|
| GitHub Copilot coding agent + Issues | Assign an issue, get a PR from an Actions-hosted sandbox; reviews by comment; seat pricing; MCP; firewall | ADO repos and boards; multiple providers and enterprise gateways; team-owned agent identities with budgets and kill switch; Teams-native | Solo or GitHub-only teams: Copilot's loop already works, costs a seat, needs no hosting |
| Claude Code / Codex (local + cloud) | Best-in-class harnesses; cloud sessions; local and remote | Shared projects, multiplayer threads, team agents acting as themselves, cost per agent, provider choice | Individual engineers: better harness quality today; Ether's Pi-first choice is a quality risk (B4) |
| Cursor background agents | IDE-centric; agents in the cloud; Slack/web/mobile follow-up | Governance, ADO, self-hosting, non-IDE users | Engineers who live in Cursor |
| Devin | Managed agent with Slack/Teams, knowledge, playbooks | Self-hosted, own identity and data, provider choice, cost control | Teams that want a managed service and no ops |
| Linear with agents | Work tracking that delegates to many agents | One home for threads + sandboxes + identity; not tied to Linear | Teams already on Linear: it orchestrates the agents above with no hosting |
| Plain local harnesses | Free, fast, private | Shared visibility, audit, budgets, durable sessions | A solo engineer happy with their terminal |

Net: Ether's defensible niche is **a Microsoft-centric work group with several teams, ADO and GitHub, that needs governed team agents with their own identities, budgets and audit, plus provider choice.** For solo home use it is mostly the owner's own preference and will not beat the alternatives on quality or effort.

---

## Open questions for the owner

1. Who is the first real user other than you, and which journey must work for them in the first release?
2. Is home multi-node failover a requirement for anyone but you? If not, can it move behind V1?
3. Work items: is the external tracker (ADO Boards / GitHub Issues) the source of truth in work orgs?
4. Who merges agent PRs, and where? Is GitHub/ADO review the control of record?
5. Do you keep ADR 0006's rule that agent credentials never live on a computer one person controls? If not, what replaces it for the work group's security owners?
6. Should callers be able to read, through an agent, repos they cannot read themselves? If yes, who approves that per agent?
7. Is Agent ID licensing (Agent 365 / E7 per user, preview status of agent users) acceptable for the work group? What is the fallback if not?
8. Which harness wins on your own repos? Will you run the benchmark before choosing Pi?
9. Why embed log shipping again instead of using sqliteless (which the platform just moved to)?
10. What retention period and deletion rules apply to transcripts and step logs, and where may the bucket and relays be?
11. What happens to Orchestra, Agent Plane, Footing and Sand users during the move, and for how long do both run?
12. What is the smallest plugin that would prove the plugin idea, and can it be a skill pack plus run templates?

## Sources used

- The architecture page, docs/architecture/exploration.html (all sections and JS arrays)
- The topology study, docs/architecture/topology.html (failures table, options, decisions)
- The owner direction notes (summarized in docs/decisions.md)
- `platform docs/adr\0006-private-work-is-the-person-shared-work-is-the-agent.md`
- `platform docs/adr\0015-one-identity-model.md` (outline)
- `platform docs/open-items.md`
- Memory notes: sqliteless-cutover, own-the-work, goal-use-orchestra, orchestra-web-two-areas
- Line counts from `git ls-files` in `{orchestra,sand,switchboard,agentplane,footing}`
- Microsoft Learn on Agent ID licensing: [What are agent identities](https://learn.microsoft.com/en-us/entra/agent-id/what-are-agent-identities), [Agent ID governance overview](https://learn.microsoft.com/en-us/entra/id-governance/agent-id-governance-overview), [What is Microsoft Entra Agent ID](https://learn.microsoft.com/en-us/entra/agent-id/what-is-microsoft-entra-agent-id), [Agent 365 identity](https://learn.microsoft.com/he-il/microsoft-agent-365/developer/identity)
