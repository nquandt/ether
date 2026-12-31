# Private packages

For an owner. Public packages (npm, NuGet, PyPI and others) work with no setting. An owner may open another public host for package reads in Settings, Sandboxes. A package that needs a sign-in works after you connect its private feed.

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

For an owner, open **Settings**, **Sandboxes**, and add one full DNS name, such as `packages.example.com`. Ether accepts no wildcard, URL, port, path, Git host or IP address. The host gets no credential; runs may make only `GET` and `HEAD` requests. Its name must resolve to public addresses, not to the node's private network. A request URL can still carry data to that host, so open only hosts you trust.

The host is available to new runs on every node without restarting them. **Close** stops the host from being used by the gateway and records who closed it. The change history records every opening and closing; opening an already-open host makes no extra entry.

Node or container package settings take precedence and are read-only in Settings. A local node with its default `egress.packages: all` starts with all package presets. When a deployment sets a package list or custom feeds, Ether shows that configured list and does not add owner-managed hosts to it. In container mode `ETHER_EGRESS_FEEDS` remains the allow-list; unset means no public package hosts.

## When it does not work

- **The Inbox says that a feed refuses the credential.** The token ended or somebody revoked it. Give a new one with **Change**. The problem goes away by itself.
- **The account needs the right to read the package.** The token is good, but its account cannot read this package. Give the account access at the feed.
- **A run does not find a feed that you added now.** The run started before the feed was there. Start a new run.
- **The certificate is not trusted.** Your company signs the certificate itself. Add the feed with **Other**, and give the certificate of the authority.

Your team can also read Azure Artifacts, where each agent uses its own account: [Private feeds](../deploy-azure.md#private-feeds).
