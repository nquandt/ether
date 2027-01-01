# Private packages

For an owner. Public packages (npm, NuGet, PyPI and others) work with no setting. An owner manages public package access in Settings, Network access. A package that needs a sign-in works after you connect its private feed.

## Connect a feed

1. Open **Settings**, **Private packages**, and choose **Add**.
2. Choose **GitHub, npm**, **GitHub, NuGet** or **Other**.
3. Give the token, or the user name and the password. For GitHub, make a **classic** personal access token with only the scope `read:packages`.
4. Choose the projects that can read the feed.
5. Choose **Add the feed**. Then open its row and choose **Check**.

A project needs only its normal `.npmrc` or `nuget.config`, with the address of the feed and no token. An agent never sees the token.

**Every run** opens the feed to all projects and to all personal chats. Everyone who can start a run there can read the packages.

## Change or remove a feed

Open the row of the feed. **Change** gives a new token, another name or path, or other projects. A new token works at once, also in runs that work now. To change the host, remove the feed and add it again.

**Remove** closes the feed at once, and Ether forgets the token.

## Open a public package host

For an owner, open **Settings**, **Network access**, and add one full DNS name, such as `packages.example.com`. Ether accepts no wildcard, URL, port, path, Git host or IP address. The host gets no credential; runs may make only `GET` and `HEAD` requests. Its name must resolve to public addresses, not to the node's private network. A request URL can still carry data to that host, so open only hosts you trust.

An all-project grant is available to new runs on every node without restarting them. **Close** stops the host from being used by the gateway and records who closed it. A project grant is available only to runs in that project; closing one project grant does not change others. Network access shows the project grants and lets an owner close one grant or open the host for all projects. The change history records every opening and closing; opening an already-open host makes no extra entry.

After a setup step or command fails, the thread may show public hosts that the node refused. The names come from the node's egress audit, not command output. An owner can confirm **Allow** for an eligible host or closed package preset. When the thread has a project, **This project** is selected by default; the owner can choose **All projects** instead. A project grant does not open the host for another project or a personal chat. A deployment lock explains why no action is offered. The thread shows up to 5 names. If there are more, it says how many remain and links to Network access. A host the node did not record, as can happen on Azure, has no line.

The preset switches on **Network access** start with `egress.packages` (all presets by default on a local node). The page saves an owner's all-project or per-project choices, which the gateway and new runs read live. Opening a preset for all projects clears its project grants. `egress.packages` is not a lock: a package list update alone does not open or close access. Set `egress.locked: true` to make the node settings authoritative regardless of the page. Explicit `egress.feeds` entries remain deployment-set, including their `path` and `upstream`; the page shows those rules read-only. It labels every preset choice as coming from the default, the page or the deployment. Container mode starts with `ETHER_EGRESS_FEEDS` unset (no hosts) and `ETHER_EGRESS_LOCKED=true`; set `ETHER_EGRESS_LOCKED=false` to let owners change preset choices. Owner choices and their audit records are shared deployment data; the page shows the current choices and history, and changes apply across nodes without a restart.

## When it does not work

- **The Inbox says that a feed refuses the credential.** The token ended or somebody revoked it. Give a new one with **Change**. The problem goes away by itself.
- **The account needs the right to read the package.** The token is good, but its account cannot read this package. Give the account access at the feed.
- **A run does not find a feed that you added now.** The run started before the feed was there. Start a new run.
- **The certificate is not trusted.** Your company signs the certificate itself. Add the feed with **Other**, and give the certificate of the authority.

Your team can also read Azure Artifacts, where each agent uses its own account: [Private feeds](../deploy-azure.md#private-feeds).
