# Azure Container Apps sandboxes: API facts

Facts about the Azure Container Apps (ACA) sandbox APIs, for the ACA sandbox driver of the [remote runner design](../design/remote-runner.md). The client in [crates/ether-aca](../../crates/ether-aca/src/lib.rs) is built on them. Read on 2026-12-21.

Each fact is marked:

- **documented**: a public page or reference says so (linked).
- **SDK**: the published Python SDK `azure-containerapps-sandbox` 1.0.0b3 does it (generated code and its wrappers). This is the service's own client, so it is strong evidence, but it is not a contract.
- **unverified**: inferred, or the sources disagree. The live test (or a later one) must check it.

## Sources

| Key | Page |
| --- | --- |
| Overview | [learn.microsoft.com: Sandboxes in Azure Container Apps](https://learn.microsoft.com/en-us/azure/container-apps/sandboxes-overview) |
| ARM group | [learn.microsoft.com: Microsoft.App/sandboxGroups 2026-07-01](https://learn.microsoft.com/en-us/azure/templates/microsoft.app/2026-07-01/sandboxgroups) |
| ARM vnet | [learn.microsoft.com: Microsoft.App/sandboxGroups/vnetConnections 2026-07-01](https://learn.microsoft.com/en-us/azure/templates/microsoft.app/2026-07-01/sandboxgroups/vnetconnections) |
| Groups | [sandboxes.azure.com/docs: Sandbox groups](https://sandboxes.azure.com/docs/sandboxes/sandbox-groups) |
| Sandboxes | [sandboxes.azure.com/docs: Sandboxes](https://sandboxes.azure.com/docs/sandboxes/sandboxes) |
| Lifecycle | [sandboxes.azure.com/docs: Sandbox lifecycle](https://sandboxes.azure.com/docs/sandboxes/sandbox/lifecycle) |
| Egress | [sandboxes.azure.com/docs: Egress](https://sandboxes.azure.com/docs/sandboxes/sandbox/egress) |
| Files | [sandboxes.azure.com/docs: Files](https://sandboxes.azure.com/docs/sandboxes/sandbox/files) |
| Labels | [sandboxes.azure.com/docs: Labels and selectors](https://sandboxes.azure.com/docs/sandboxes/sandbox/labels) |
| Shell | [sandboxes.azure.com/docs: Interactive shell](https://sandboxes.azure.com/docs/sandboxes/sandbox/interactive-shell) |
| Identity | [sandboxes.azure.com/docs: Identity](https://sandboxes.azure.com/docs/sandboxes/identity) |
| Secrets | [sandboxes.azure.com/docs: Secrets](https://sandboxes.azure.com/docs/sandboxes/secrets) |
| Disk images | [sandboxes.azure.com/docs: Disk images](https://sandboxes.azure.com/docs/sandboxes/disk-images) |
| VNet | [sandboxes.azure.com/docs: VNet](https://sandboxes.azure.com/docs/sandboxes/sandbox/vnet) |
| Limits | [sandboxes.azure.com/docs: Quotas and limits](https://sandboxes.azure.com/docs/sandboxes/limits) |
| Regions | [sandboxes.azure.com/docs: Regions](https://sandboxes.azure.com/docs/sandboxes/regions) |
| Bicep | [sandboxes.azure.com/docs: Set up with Bicep](https://sandboxes.azure.com/docs/sandboxes/quickstart/setup-bicep) |
| SDK | [pypi.org: azure-containerapps-sandbox 1.0.0b3](https://pypi.org/project/azure-containerapps-sandbox/) |

## Two planes

| Fact | Status |
| --- | --- |
| The group is an ARM resource, `Microsoft.App/sandboxGroups`, with a child `vnetConnections`. API versions `2026-07-01` (GA) and `2026-02-01-preview`. | documented (ARM group; provider query of 2026-12-21) |
| The GA group has `identity` (None, SystemAssigned, UserAssigned, both) and `properties.environmentId`. The environment link can be set after creation but not changed; a PUT that leaves it out returns 409. | documented (ARM group) |
| The preview group (Bicep page) also has `defaultCpu`, `defaultMemory`, `defaultDisk`, `maxSandboxCount`, `defaultTimeoutSeconds`. These are not in the GA ARM reference. | documented (Bicep), absent in GA: unverified |
| Group name: the ARM reference pattern is `^(?![.-])[A-Za-z0-9-]{1,32}$`; the Groups page says 2 to 63 characters. | documented, sources disagree |
| A vnet connection has `properties.subnetId`; the subnet is delegated to `Microsoft.App/environments`. | documented (ARM vnet, VNet) |
| Sandboxes, files, exec, egress, snapshots, disk images, secrets live on a separate data plane, not ARM. | documented (Overview, Groups) |
| Data-plane host: `https://management.{region}.azuredevcompute.io` (SDK `endpoint_for_region`); a global `https://management.azuredevcompute.io` also exists. | SDK |
| Data-plane paths: `/subscriptions/{sub}/resourceGroups/{rg}/sandboxGroups/{group}/...`, with no `providers/Microsoft.App` segment; every call has `?api-version=`. | SDK |
| Data-plane API versions: `2026-09-01-preview` (SDK default) and `2026-02-01-preview`. Whether `2026-07-01` works on the data plane is not known. | SDK; `2026-07-01`: unverified |
| A sandbox answer has `managementUrl`, "the base URL for data plane operations". The client does not follow it. | SDK; meaning unverified |

## Auth

| Fact | Status |
| --- | --- |
| Token scope `https://dynamicsessions.io/.default` (SDK `DATA_PLANE_SCOPE`). | SDK |
| For a managed identity endpoint (IMDS, `IDENTITY_ENDPOINT`), the resource is then `https://dynamicsessions.io`. | unverified |
| The data-plane role is "Container Apps SandboxGroup Data Owner", at group scope. | documented (Groups, Bicep) |
| A new role assignment takes 30 to 60 seconds; a 403 right after it is expected. The SDK retries 403 up to 10 times; this client does not (a 403 names the role). | documented (quickstarts); SDK |
| Control plane (creating the group, role assignments) uses normal ARM auth; this client never calls ARM. | documented |

## Sandboxes

| Operation | Method and path (after the group prefix) | Answer | Status |
| --- | --- | --- | --- |
| Create | `POST /sandboxes` | 201, a Sandbox, before it runs (state `Creating`) | SDK |
| List | `GET /sandboxes?labels=k=v,k2=v2&states=..&skipToken=..` | 200, `{"value": [...], "nextLink"}` | SDK |
| Get | `GET /sandboxes/{id}` | 200, a Sandbox; 404 when gone | SDK |
| Delete | `DELETE /sandboxes/{id}` | 204; the sandbox is gone when GET returns 404 | SDK |
| Stop (suspend) | `POST /sandboxes/{id}/stop` | 200, a Snapshot; stopped when state is `Stopped` or `Idle` | SDK |
| Resume | `POST /sandboxes/{id}/resume` | 200, a Sandbox; running when state is `Running` (under a second) | SDK; time: documented (Lifecycle) |
| Lifecycle | `POST /sandboxes/{id}/lifecycle` | 200 | SDK |
| Egress | `POST /sandboxes/{id}/egresspolicy` | 200, the policy with `validationWarnings` | SDK |
| Also there | `/snapshot`, `/commit`, `/disable`, `/enable`, `/stats`, `/ports`, `/egressDecisions`, `sandboxes/count` | | SDK |

Create body (`CreateSandboxContent`), SDK:

- `sourcesRef`: exactly one of `{"diskImage": {"name": "ubuntu", "isPublic": true}}` (public image), `{"diskImage": {"id": ...}}` (an image of the group), `{"snapshot": {"id": ...}}`.
- `resources`: `{"cpu": "1000m", "memory": "2048Mi", "disk"?}`. Defaults 1000m and 2048Mi (SDK); size tiers XS to 3XL, M default with 1 core, 2 GiB, 20 GiB (documented, Limits).
- `labels`, `environment` (string maps), `entrypoint`, `cmd`.
- `egressPolicy` or `egressPolicyId` (a named policy of the group).
- `lifecycle`: `autoSuspendPolicy {enabled, interval (s), mode: Memory|Disk|None}`, `autoDeletePolicy {enabled, deleteIntervalInSeconds|deleteIntervalInDays, trigger: AfterSuspend|AfterCreation}`. The SDK always sends auto-suspend, 300 s, Memory.
- `vnetConnectionName`, `identitySettings`, also `ports`, `volumes`, `connections`, `presetSandboxType`, `telemetryConfig`.
- From a snapshot only `egressPolicy` may be given (SDK check).

**No client name, no idempotency key.** The service assigns the ID. A create sent twice makes two sandboxes (SDK; the API documents nothing else). The way back after a lost answer is to list by a label the caller chose (documented pattern, Labels).

Sandbox answer: `id`, `labels`, `state`, `stateDetails {stoppedReason: Idle|Disabled|UserStopped, stoppedAt}`, `createdAt`, `region`, `resources`, `sourcesRef`, `snapshotId`, `egressPolicy`, `lifecycle`, `identitySettings`, `vnetConnectionName`, `managementUrl`, `outboundIpAddresses` (SDK).

States: `Creating`, `Running`, `Idle`, `Stopping`, `Stopped`, `StopFailed` (SDK enum); `Disabled` (documented, Lifecycle: cannot start until re-enabled); the SDK's waits also treat `Failed` and `Deleting` as terminal. The client reads an unknown state as `Other`.

Labels: a list with several labels returns sandboxes that have all of them (documented, Labels: the SDK filter is one `k=v,k2=v2` string). Label keys and values with `,` or `=` cannot be filtered on (follows from the format; unverified on the service).

## Exec

| Fact | Status |
| --- | --- |
| `POST /sandboxes/{id}/executeShellCommand` with `{command, shell?, environment?, workingDirectory?, user?}`: a command line run by a shell. | SDK |
| `POST /sandboxes/{id}/executeCommand` with `{command, args, environment, workingDirectory, user}`: a program, no shell. | SDK |
| Both are synchronous: the answer is `{exitCode, stdout, stderr, executionTimeMs}` after the command ends. | SDK |
| Streaming exec is a WebSocket (`/sandboxes/{id}/exec/stream`); also `processes/stream`, `logstream`, `portforward/stream`. The client does not use them yet. | SDK |
| The longest a synchronous exec may run before the service ends the request. | unverified |

## Files

| Fact | Status |
| --- | --- |
| Write: `POST /sandboxes/{id}/files?path=&createDirs=&mode=`, body `application/octet-stream`, answer 201 `{success, error?, bytesWritten?}`. A 201 with `success: false` is a failure. | SDK |
| Read: `GET /sandboxes/{id}/files?path=`, answer the bytes. | SDK |
| Also `files/list`, `files/stat`, `files/mkdir`, `DELETE files`. | SDK |
| `mode` is an integer; whether the service reads it as the numeric mode (420 for 0644, what the client sends) or as octal digits. | unverified |

## Idle, keepalive, suspend

| Fact | Status |
| --- | --- |
| Auto-suspend fires after the interval with no ingress traffic, no exec, no interactive shell and no file operation. | documented (Overview) |
| Default auto-suspend: 300 s, memory kept (SDK default; documented defaults in Sandboxes). | SDK |
| Outbound traffic does not reset the idle timer, so a run that only calls out (a model, the gateway) needs a keepalive. The client's keepalive runs `true` by exec. | inferred from the documented list; unverified |
| A stopped sandbox keeps its disk and does not bill compute; resume takes under a second. | documented (Lifecycle) |
| The lifecycle diagram says network traffic or a start command resumes a stopped sandbox. Whether an exec on a stopped sandbox resumes it. | documented diagram; exec: unverified |
| The SDK's resume path says a retry of a POST goes through a fresh GET, not a pipeline retry. | SDK |

## Egress

| Fact | Status |
| --- | --- |
| With no egress policy, outbound access is unrestricted. Policies are opt-in. | documented (Egress) |
| Policy: `defaultAction Allow|Deny`, `trafficInspection Legacy|Partial|Full|None` (default Full), `enforcementMode Enforced|Audit`, `hostRules [{pattern, action}]`, `rules [...]`, `transportRules`, plus an `http` section with the same fields. | SDK; fields documented (Egress) |
| Rule: `{name, match: {host, path?, methods?, scheme: http|https|any, normalizePath?}, action: {type: Allow|Deny|Transform|Rewrite, headers: [{operation: Set|Insert|Remove, name, value? or valueRef}], scheme/host/path for Rewrite}}`. | documented (Egress), SDK |
| Rules are checked in order; the first match wins. | documented |
| With no `match.scheme`, Allow, Transform and Rewrite match https only; Deny matches any. Plain HTTP needs `http` or `any`, which the docs call a risk (no certificate binds the host). | documented |
| A Transform header can take its value from a group secret (`valueRef.secretRef {secretId, secretKey, format}`) or a managed identity token (`managedIdentityRef`); the secret stays outside the sandbox. | documented (Egress, Secrets) |
| Group secrets: `PUT /secrets/{secretId}`; named policies `/egressPolicies/{policyId}`. | SDK |
| Transport rules: `{defaultAction, rules: [{action, protocol: Tcp|Udp, destination: IPv4 CIDR, port}]}`. | SDK |
| A Transform header on a WebSocket upgrade, and to a private VNet address. | unverified (the design's open point) |
| `outboundIpAddresses` are the cluster's; they may differ after a resume. | SDK field; change on resume: unverified |

## Identity

| Fact | Status |
| --- | --- |
| Every sandbox gets tokens for every identity of its group, by default. | documented (Identity) |
| `identitySettings: [{identity, lifecycle}]` at create narrows it; lifecycle `none` makes an identity unavailable inside the sandbox while the platform still uses it (volumes, registries). | documented (Identity) |
| Value casing: the docs example writes `"system"`, `"main"`, `"none"`; the SDK enum is `None`, `Main`, `All`. The client sends the SDK form. Whether identities not listed stay available. | unverified |

## Disk images

| Fact | Status |
| --- | --- |
| A sandbox boots from a public image (by name), a group image (by ID, built from an OCI image or committed from a sandbox), or a snapshot. | documented (Disk images) |
| Build: `POST /diskimages` with `{source: {kind: "registry", imageUrl, authentication?}, name?, labels?}`; read `GET /diskimages/{id}` until `status.state` is `Ready` or `Succeeded` (`Failed` ends it). | SDK |
| A private registry may use a username and token or a managed identity. | documented |

## Limits

| Fact | Status |
| --- | --- |
| 300 concurrent active cores per region per subscription. | documented (Limits) |
| 3,000 API requests per minute per region per subscription; more can get 429. | documented (Limits) |
| 100,000 sandboxes per group. | documented (Limits) |
| Reserved ranges `192.168.0.0/24` and `100.65.0.0/23`; private endpoints a sandbox reaches must be outside them. | documented (Disk images, VNet) |
| Central US is one of 43 regions. | documented (Regions) |
| `Retry-After` on a 429. | unverified |

## Errors

| Fact | Status |
| --- | --- |
| Error answers are OData v4: `{"error": {"code", "message"}}`, on 400, 401, 404, 409, 429, 500, 503. | SDK |
| Delete of an unknown ID: 404 or 204. | unverified |
| Stop or resume on a sandbox already in that state: an error or a no-op. | unverified |

## Against the design

The [remote runner design](../design/remote-runner.md#5-the-sandbox-group-dispatch-the-call-sites-the-workspace-and-recovery) asks for a few things the API does not give directly:

- **"Create is idempotent by name."** The ACA data plane has no client name and no idempotency key. The driver can get close: put the name in a label (`ether.name`), list by that label before a create and after an ambiguous one, and delete extras. Two creates that race (two nodes, or a retry while the first create is still in flight) can still both succeed; the orphan sweep by label removes the loser. A list right after a create may not show the new sandbox yet (unverified).
- **"Returns when the sandbox is running."** Create answers with `Creating`; the driver waits with `wait_for_state` (a GET every few seconds, as the SDK does).
- **"No error if the sandbox is gone."** The client returns `NotFound` on a delete of a gone sandbox (if the service answers 404); the driver turns that into success.
- **Labels.** The design's label keys have dots (`ether.run`). Whether the service takes dots in label keys is unverified; the list filter only rules out `,` and `=`.
- **Egress to the node.** The design's plain HTTP on port 80 to a private address needs `match.scheme: http` (or `any`) on the Allow and Transform rules, or they match only https.

## What the client does with these facts

- Retries only `GET` (get, list, read a file, get a disk image), on 429, 500, 502, 503, 504 and on no answer, honouring `Retry-After` up to a cap. Every other call is sent once: a create would make a second sandbox, and the SDK itself warns against retrying a POST.
- 401 says which token audience the data plane wants; 403 names the role and the propagation delay. Neither is retried.
- Errors carry the status, the error code and the first line of the message (at most 300 characters); never a token or a body. Environment values and header values are a `Secret` type that prints as `Secret(..)`.
- Follows `nextLink` only on the same host and group.

## Open questions for the live test

1. Which data-plane `api-version` the service takes: the client sends `2026-09-01-preview`; check `2026-07-01` too.
2. Regional host or global host; whether `managementUrl` points elsewhere.
3. The managed identity resource string (`https://dynamicsessions.io`).
4. `identitySettings` casing, and whether identities left out stay available.
5. Create returns before `Running`: how long to `Running` from `ubuntu` and from a group image.
6. Delete of an unknown ID (404 or 204); stop and resume on a sandbox already there.
7. `Retry-After` on 429.
8. The longest synchronous exec.
9. Whether an exec resets the idle timer (keepalive), and whether an exec on a stopped sandbox resumes it.
10. The file `mode` format.
11. Plain HTTP rules (`scheme: http`) and a Transform header on a WebSocket upgrade to a private address.
12. The group name length (32 or 63).
