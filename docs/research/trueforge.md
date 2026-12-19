# TrueForge (looked at 2026-12-19)

https://github.com/truefoundry/trueforge (MIT, TypeScript). An agent harness with a server, a chat UI, an SDK and a UI SDK. Not a base for Ether: no identity, nodes or step-level durability, the sandbox is a tool (Daytona), and hosted mode needs Postgres and Redis.

Ideas to keep:

- **Quick chat candidate.** Its shape (a warm loop with API tools, a sandbox only when needed) matches the tier 1 quick chat proposal. Test it in the harness bench for the quick chat and for agents that do no coding.
- **Turn event contract.** A client reconnects to a running or paused turn from an event id. An answer to an approval only records the answer; the server continues the turn when all open requests have answers. Use this model for Inbox decisions and approvals from Teams or Slack.
