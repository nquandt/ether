# Azure Container Apps sandboxes: API facts

Facts about the Azure Container Apps (ACA) sandbox APIs, for the ACA sandbox driver of the [remote runner design](../design/remote-runner.md). The client in [crates/ether-aca](../../crates/ether-aca/src/lib.rs) is built on them. Read on 2026-12-21, then checked against a real sandbox group in Central US the same day.

Each fact is marked:

- **documented**: a public page or reference says so (linked).
- **SDK**: the published Python SDK `azure-containerapps-sandbox` 1.0.0b3 does it (generated code and its wrappers). This is the service's own client, so it is strong evidence, but it is not a contract.
- **seen (live)**: the service did so on 2026-12-21, on one sandbox group in Central US with data-plane API version `2026-09-01-preview`, called by hand and by the client's live test. Strongest for this client, but one group, one region, one day.
- **unverified**: inferred, or the sources disagree, and not checked on the service yet.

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
| The preview group (Bicep page) also has `defaultCpu`, `defaultMemory`, `defaultDisk`, `maxSandboxCount`, `defaultTimeoutSeconds`. These are not in the GA ARM reference, and a GA group does not echo them. A GA group has `properties.managementEndpoint`, the regional data-plane host. | documented (Bicep); GA: seen (live) |
| Group name: the ARM reference pattern is `^(?![.-])[A-Za-z0-9-]{1,32}$`; the Groups page says 2 to 63 characters. | documented, sources disagree |
| A vnet connection has `properties.subnetId`; the subnet is delegated to `Microsoft.App/environments`. | documented (ARM vnet, VNet) |
| Sandboxes, files, exec, egress, snapshots, disk images, secrets live on a separate data plane, not ARM. | documented (Overview, Groups) |
| Data-plane host: `https://management.{region}.azuredevcompute.io` (SDK `endpoint_for_region`), the group's `managementEndpoint`. The global `https://management.azuredevcompute.io` (the SDK's fallback) answers 404 for a group's sandboxes, so the client has no global default. | SDK; seen (live) |
| Data-plane paths: `/subscriptions/{sub}/resourceGroups/{rg}/sandboxGroups/{group}/...`, with no `providers/Microsoft.App` segment; every call has `?api-version=`. | SDK; seen (live) |
| Data-plane API versions: `2026-09-01-preview` (SDK default) and `2026-02-01-preview` work. `2026-02-01-preview` answers a list with a bare array, not `{"value", "nextLink"}`; the client reads both. `2026-07-01`, the ARM version, is not served on the data plane: a 401 with no body and `WWW-Authenticate: ... error_description="The audience '(null)' is invalid"`, with a data-plane token and with an ARM token alike. | SDK; seen (live) |
| A sandbox answer has `managementUrl`, "the base URL for data plane operations": the same regional host. The client does not follow it. | SDK; seen (live) |

## Auth

| Fact | Status |
| --- | --- |
| Token scope `https://dynamicsessions.io/.default` (SDK `DATA_PLANE_SCOPE`). | SDK; seen (live) |
| The resource form `https://dynamicsessions.io` (what a managed identity endpoint takes) gives a token the data plane accepts: seen with `az account get-access-token --resource`. From a managed identity endpoint itself it is not checked yet. | seen (live, CLI); managed identity: unverified |
| The data-plane role is "Container Apps SandboxGroup Data Owner", at group scope. | documented (Groups, Bicep) |
| A new role assignment takes 30 to 60 seconds; a 403 right after it is expected. The SDK retries 403 up to 10 times; this client does not (a 403 names the role). | documented (quickstarts); SDK |
| Control plane (creating the group, role assignments) uses normal ARM auth; this client never calls ARM. | documented |

## Sandboxes

| Operation | Method and path (after the group prefix) | Answer | Status |
| --- | --- | --- | --- |
| Create | `POST /sandboxes` | 201, a Sandbox. From the public `ubuntu` image the answer already said `Running`, about 2 s after the call (the SDK's wait allows `Creating`) | SDK; seen (live) |
| List | `GET /sandboxes?labels=k=v,k2=v2&states=..&skipToken=..` | 200, `{"value": [...], "nextLink"}` | SDK; seen (live) |
| Get | `GET /sandboxes/{id}` | 200, a Sandbox; 404 `SandboxNotFound` when gone | SDK; seen (live) |
| Delete | `DELETE /sandboxes/{id}` | 204, also for an ID that does not exist; GET gave 404 within a second. A string that is not in the form of the service's IDs (such as an Ether sandbox name) gets 400 `InvalidRequest`. Two deletes of one sandbox at the same time: one gets 409 `ResourceLocked` ("Resource is locked by another operation") | SDK; seen (live) |
| Stop (suspend) | `POST /sandboxes/{id}/stop` | 200, a Snapshot (`sandboxId`, `sizeInMB`, ...). The state is already `Stopped` (`stateDetails.stoppedReason: UserStopped`) when it answers. A stop of a sandbox that is not running: 409 `SandboxNotRunning` | SDK; seen (live) |
| Resume | `POST /sandboxes/{id}/resume` | 200, a Sandbox, `Running` when it answers; memory and files kept. A resume of a sandbox that is not stopped: 409 `InvalidSandboxState`. `stateDetails` keeps the last stop reason after a resume | SDK; seen (live) |
| Lifecycle | `POST /sandboxes/{id}/lifecycle` with the `lifecycle` object | 200 | SDK; seen (live) |
| Egress | `POST /sandboxes/{id}/egresspolicy` | 200, the policy (also copied under `http`) with `validationWarnings`; applies at once | SDK; seen (live) |
| Also there | `/snapshot`, `/commit`, `/disable`, `/enable`, `/stats`, `/ports`, `/egressDecisions`, `sandboxes/count` | | SDK |

Create body (`CreateSandboxContent`), SDK:

- `sourcesRef`: exactly one of `{"diskImage": {"name": "ubuntu", "isPublic": true}}` (public image), `{"diskImage": {"id": ...}}` (an image of the group), `{"snapshot": {"id": ...}}`.
- `resources`: `{"cpu": "1000m", "memory": "2048Mi", "disk"?}`. **Required** for a sandbox from a disk image: without it the service answers 400 `InvalidRequest` "The request is invalid or malformed.", with the reason only in `error.details[0].message`: "'resources' is required when creating a sandbox from a disk image, pod, or artifact version" (seen (live)). The SDK always sends 1000m and 2048Mi; the disk defaults to 20 GiB (`20480Mi` in the answer). Size tiers XS to 3XL, M with 1 core, 2 GiB, 20 GiB (documented, Limits). The client refuses a create from an image without `resources` before the call; `CreateSandbox::new` fills in the M size.
- `labels`, `environment` (string maps), `entrypoint`, `cmd`.
- `egressPolicy` or `egressPolicyId` (a named policy of the group).
- `lifecycle`: `autoSuspendPolicy {enabled, interval (s), mode: Memory|Disk|None}`, `autoDeletePolicy {enabled, deleteIntervalInSeconds|deleteIntervalInDays, trigger: AfterSuspend|AfterCreation}`. The SDK always sends auto-suspend, 300 s, Memory.
- `vnetConnectionName`, `identitySettings`, also `ports`, `volumes`, `connections`, `presetSandboxType`, `telemetryConfig`.
- From a snapshot only `egressPolicy` may be given (SDK check).

**No client name, no idempotency key.** The service assigns the ID. A create sent twice makes two sandboxes (SDK; the API documents nothing else). The way back after a lost answer is to list by a label the caller chose (documented pattern, Labels).

Sandbox answer: `id`, `labels`, `state`, `stateDetails {stoppedReason: Idle|Disabled|UserStopped, stoppedAt}`, `createdAt`, `region`, `resources`, `sourcesRef`, `snapshotId`, `egressPolicy`, `lifecycle`, `identitySettings`, `vnetConnectionName`, `managementUrl`, `outboundIpAddresses` (SDK).

States: `Creating`, `Running`, `Idle`, `Stopping`, `Stopped`, `StopFailed` (SDK enum); `Disabled` (documented, Lifecycle: cannot start until re-enabled); the SDK's waits also treat `Failed` and `Deleting` as terminal. The client reads an unknown state as `Other`. An idle suspend shows as state `Stopped` with `stoppedReason: Idle`, not as state `Idle` (seen (live)).

Labels: a list with several labels returns sandboxes that have all of them (documented, Labels: the SDK filter is one `k=v,k2=v2` string; seen (live)). Label keys with dots (`ether.run`) and values with dots and dashes work, in the create and in the filter, and a list right after a create shows the new sandbox (seen (live)). Label keys and values with `,` or `=` cannot be filtered on (follows from the format; not tried).

## Exec

| Fact | Status |
| --- | --- |
| `POST /sandboxes/{id}/executeShellCommand` with `{command, shell?, environment?, workingDirectory?, user?}`: a command line run by a shell (as root in `ubuntu`). | SDK; seen (live) |
| `POST /sandboxes/{id}/executeCommand` with `{command, args, environment, workingDirectory, user}`: a program, no shell. | SDK; seen (live) |
| Both are synchronous: the answer is `{exitCode, stdout, stderr, executionTimeMs}` after the command ends. | SDK; seen (live) |
| An exec on a stopped sandbox: 409 `SandboxNotRunning`. It does not resume the sandbox. | seen (live) |
| Streaming exec is a WebSocket (`/sandboxes/{id}/exec/stream`); also `processes/stream`, `logstream`, `portforward/stream`. The client does not use them yet. | SDK |
| A synchronous exec runs at most 600 s. `sleep 330` came back normally; `sleep 660` came back after 600.002 s as HTTP 200 with `exitCode: 137` (killed) and no output, not as an error. The client has `EXEC_LIMIT` and `ExecResult::was_cut_off`, and waits 11 minutes for an exec answer. | seen (live) |

## Files

| Fact | Status |
| --- | --- |
| Write: `POST /sandboxes/{id}/files?path=&createDirs=&mode=`, body `application/octet-stream`, answer 201 `{success, error?, bytesWritten?}`. A 201 with `success: false` is a failure. | SDK; 201 path seen (live) |
| Read: `GET /sandboxes/{id}/files?path=`, answer the bytes. | SDK; seen (live) |
| Also `files/list`, `files/stat`, `files/mkdir`, `DELETE files`. | SDK |
| `mode` is the numeric mode in decimal: `mode=420` gave `644`, `mode=416` gave `640` (what the client sends for `0o644` and `0o640`). Octal digits are not understood: `mode=755` gave `1363`. | seen (live) |

## Idle, keepalive, suspend

| Fact | Status |
| --- | --- |
| Auto-suspend fires after the interval with no ingress traffic, no exec, no interactive shell and no file operation. | documented (Overview) |
| Default auto-suspend: 300 s, memory kept (SDK default; documented defaults in Sandboxes). | SDK |
| An exec resets the idle timer: with a 60 s auto-suspend, an exec every 30 s kept a sandbox `Running` for 3 minutes; with no exec it was `Stopped` (`Idle`) 60 to 75 s later. | seen (live) |
| Outbound traffic does not reset the idle timer: a loop in the sandbox that called out every 5 s did not stop a suspend 60 to 75 s after the last exec. A run that only calls out (a model, the gateway) needs a keepalive; the client's keepalive runs `true` by exec. | seen (live) |
| A stopped sandbox keeps its disk and does not bill compute; resume takes under a second. A file written before a stop was there after the resume. | documented (Lifecycle); seen (live) |
| The lifecycle diagram says network traffic or a start command resumes a stopped sandbox. An exec does not: 409 `SandboxNotRunning`, and the sandbox stays stopped. The driver resumes before it execs. | documented diagram; exec: seen (live) |
| The SDK's resume path says a retry of a POST goes through a fresh GET, not a pipeline retry. | SDK |

## Egress

| Fact | Status |
| --- | --- |
| With no egress policy, outbound access is unrestricted. Policies are opt-in. | documented (Egress) |
| Policy: `defaultAction Allow|Deny`, `trafficInspection Legacy|Partial|Full|None` (default Full), `enforcementMode Enforced|Audit`, `hostRules [{pattern, action}]`, `rules [...]`, `transportRules`, plus an `http` section with the same fields. | SDK; fields documented (Egress) |
| Rule: `{name, match: {host, path?, methods?, scheme: http|https|any, normalizePath?}, action: {type: Allow|Deny|Transform|Rewrite, headers: [{operation: Set|Insert|Remove, name, value? or valueRef}], scheme/host/path for Rewrite}}`. | documented (Egress), SDK |
| Rules are checked in order; the first match wins. | documented |
| With no `match.scheme`, Allow, Transform and Rewrite match https only; Deny matches any. Plain HTTP needs `http` or `any`, which the docs call a risk (no certificate binds the host). Seen with `defaultAction: Deny` and one Transform rule that sets a header: with no scheme, https to the host got the header and plain HTTP got 403; with `scheme: http`, plain HTTP got the header and https got 403; other hosts got 403 both times. | documented; seen (live) |
| A Transform header can take its value from a group secret (`valueRef.secretRef {secretId, secretKey, format}`) or a managed identity token (`managedIdentityRef`); the secret stays outside the sandbox. | documented (Egress, Secrets) |
| Group secrets: `PUT /secrets/{secretId}`; named policies `/egressPolicies/{policyId}`. | SDK |
| Transport rules: `{defaultAction, rules: [{action, protocol: Tcp|Udp, destination: IPv4 CIDR, port}]}`. | SDK |
| Only ports 80 and 443 go through the egress proxy. With `defaultAction: Deny`, an HTTP rule for a private address (`scheme: http`) did not open another port of it: the connection was refused. A transport rule `{action: Allow, protocol: Tcp, destination: <ip>/32, port}` opened that port; with it, every other address and port was dropped, 80 and 443 included (an https call timed out). A policy with only `defaultAction: Deny` and the transport rules is taken. | seen (live, VNet group, 2026-12-21) |
| The rule's `host` is matched against the request's `Host` header: to the load balancer's address with the app's domain as `Host`, a rule for the address gave 403 with `x-deny-reason: <host>:GET`. | seen (live) |
| A sandbox with a VNet connection reaches the subnet's VNet: the internal load balancer of a Container Apps environment in the same VNet answered on port 80 and on an exposed TCP port. The sandbox's own address is a link-local NAT address; the environment's ingress sees an address of the sandbox subnet (its IP allowlist must have it). DNS is the platform's resolver. | seen (live) |
| A sandbox's outbound address to the internet is a shared address of the platform, not of the group: allowing it on a public ingress opens it to other sandboxes. | seen (live) |
| A Transform header on a WebSocket upgrade. The route to the node is a TCP rule, which the proxy does not see, so Ether puts the token in the environment and did not try it. | unverified |
| `outboundIpAddresses` are the cluster's; they may differ after a resume. | SDK field; change on resume: unverified |

## Identity

| Fact | Status |
| --- | --- |
| Every sandbox gets tokens for every identity of its group, by default. | documented (Identity) |
| `identitySettings: [{identity, lifecycle}]` at create narrows it; lifecycle `none` makes an identity unavailable inside the sandbox while the platform still uses it (volumes, registries). | documented (Identity) |
| Casing: the service takes `lifecycle` in any case and stores `None`; it stores the `identity` string as sent (`system`, `System`, `SystemAssigned` all accepted, even on a group with no identity). The client sends the SDK form. | seen (live) |
| Every sandbox has `IDENTITY_ENDPOINT` and `IDENTITY_HEADER`, also when its group has no identity (the endpoint then answers 401 "Sandbox does not have an associated sandbox group with managed identity"). Whether `lifecycle: None` blocks a real identity, and whether identities not listed stay available, needs a group with an identity. | seen (live); blocking: unverified |

## Disk images

| Fact | Status |
| --- | --- |
| A sandbox boots from a public image (by name), a group image (by ID, built from an OCI image or committed from a sandbox), or a snapshot. | documented (Disk images) |
| Build: `POST /diskimages` with `{source: {kind: "registry", imageUrl, authentication?}, name?, labels?}`; read `GET /diskimages/{id}` until `status.state` is `Ready` or `Succeeded` (`Failed` ends it). | SDK |
| A private registry may use a username and token or a managed identity. | documented |
| There is no create from an OCI image reference: a sandbox's source is a disk image (public by name, or the group's by ID), a snapshot, a pod or an artifact version. So the run image goes through a group disk image. | SDK; seen (live) |
| A disk image from a public GHCR image pinned by digest (`ghcr.io/<owner>/ether-sandbox@sha256:<digest>`, multi-arch index, about 900 MB) answered 201 with `status.state` `Ready` at once; `GET /diskimages` lists them as `{"value": [...]}` with `name` and `status`. | seen (live, 2026-12-21) |
| A new disk image gets a default lifecycle: auto-delete after 30 days. The driver therefore looks the image up by name before each create from it and makes it again when it is gone. | seen (live) |
| A sandbox from that group image was `Running` about 7 s after the create; it runs as root with Node 22, `ether-runner`, `pi` and `git` on the path, and has `NODE_EXTRA_CA_CERTS` set to the egress proxy's CA (the proxy inspects TLS). | seen (live) |

## Limits

| Fact | Status |
| --- | --- |
| 300 concurrent active cores per region per subscription. | documented (Limits) |
| 3,000 API requests per minute per region per subscription; more can get 429. | documented (Limits) |
| 100,000 sandboxes per group. | documented (Limits) |
| Reserved ranges `192.168.0.0/24` and `100.65.0.0/23`; private endpoints a sandbox reaches must be outside them. | documented (Disk images, VNet) |
| Central US is one of 43 regions. | documented (Regions) |
| `Retry-After` on a 429. No 429 was seen. | unverified |

## Errors

| Fact | Status |
| --- | --- |
| Error answers are OData v4: `{"error": {"code", "message", "details"?}}`, on 400, 401, 404, 409, 429, 500, 503. A 400's reason is in `details[].message`; the client keeps the first line of each. A 401 for an api-version that is not served has no body; the reason is in `WWW-Authenticate`, whose `error_description` (only that; the header also names the tenant) the client keeps. | SDK; seen (live) |
| Delete of an unknown ID: 204. So a delete is safe to send again, and the client retries it like a read. | seen (live) |
| Stop of a sandbox that is not running: 409 `SandboxNotRunning`. Resume of one that is not stopped: 409 `InvalidSandboxState`. `AcaError::code` and `is_not_running` tell them apart. | seen (live) |

## Against the design

The [remote runner design](../design/remote-runner.md#5-the-sandbox-group-dispatch-the-call-sites-the-workspace-and-recovery) asks for a few things the API does not give directly:

- **"Create is idempotent by name."** The ACA data plane has no client name and no idempotency key. The driver can get close: put the name in a label (`ether.name`), list by that label before a create and after an ambiguous one, and delete extras. Two creates that race (two nodes, or a retry while the first create is still in flight) can still both succeed; the orphan sweep by label removes the loser. A list right after a create showed the new sandbox (seen (live); one try, not a guarantee). The driver (`AcaGroup`) does this: after its create it lists by `ether.name` again and keeps the oldest (`createdAt`, then ID). Two creates of one name at the same time from one process ended on one sandbox in each of three live runs; their deletes of the younger one met, and one got 409 `ResourceLocked`, which the driver waits out (seen (live)).
- **"Returns when the sandbox is running."** From `ubuntu` the create answered `Running` already; the SDK allows `Creating`, so the driver still waits with `wait_for_state` (a GET every few seconds), which returns at once when it is running.
- **"No error if the sandbox is gone."** The service answers 204 to a delete of a gone sandbox, so this holds as is.
- **Labels.** The design's label keys have dots (`ether.run`); the service takes them in a create and in a list filter (seen (live)).
- **Keepalive.** A turn that only calls out (the model, the gateway) does not keep the sandbox awake (seen (live)). So each create sets the auto-suspend interval explicitly (`aca.auto_suspend_secs`, 300 s by default), and the run path calls the group's `keepalive` (an exec of `true`) every third of it, from the create until `park` or `stop` ([remote.rs](../../crates/ether-run-sandboxes/src/remote.rs) `Keepalive`). That an exec resets the timer is seen (live); the keepalive of a run is tested on the fake group with a paused clock (a turn of five idle windows keeps its sandbox, no call after the run), not yet in a live run. An exec does not wake a stopped sandbox, so the driver's `keepalive` resumes first.
- **Long commands.** A synchronous exec ends at 600 s with exit code 137; anything longer runs in the background or through the runner.
- **Egress to the node.** Plain HTTP on 80 needs `match.scheme: http` (or `any`) on the Allow and Transform rules, or they match only https, so the driver writes the scheme of every rule. An exposed port of 80 on the app breaks its revision, so the node's listener is on 4748: the driver writes a route on another port than 80 (http) or 443 (https) as a TCP transport rule to its IPv4 address, refuses a header on it (the proxy does not see that traffic) and refuses a deny policy that mixes it with HTTP routes (the transport rule's deny drops 80 and 443). The runner token goes in the sandbox's environment instead.
- **The public `ubuntu` image with no `cmd`** reaches `Running` and stays up for exec, files, stop and resume; it has `bash`, `cat`, `env` and `timeout`, but no Node. The whole conformance suite and the driver's own checks took 10 to 12 s (seen (live)).

## What the client does with these facts

- Retries `GET` (get, list, read a file, get a disk image) and `DELETE` (a 204 for a gone sandbox), on 429, 500, 502, 503, 504 and on no answer, honouring `Retry-After` up to a cap. Every other call is sent once: a create would make a second sandbox, and the SDK itself warns against retrying a POST.
- Refuses a create from a disk image without `resources` before the call.
- 401 says which token audience the data plane wants, with the service's reason from `WWW-Authenticate` when there is no body; 403 names the role and the propagation delay. Neither is retried. A 400, 404 or 409 keeps the service's code (`AcaError::code`).
- Errors carry the status, the error code and the first line of the message and of each `details` entry (at most 300 characters); never a token or a body. Environment values and header values are a `Secret` type that prints as `Secret(..)`.
- Follows `nextLink` only on the same host and group.

## The live check (2026-12-21)

The open questions of the first version of this page, answered on the service where it could be done:

| # | Question | Answer |
| --- | --- | --- |
| 1 | Which data-plane `api-version` | `2026-09-01-preview` and `2026-02-01-preview`; `2026-07-01` is the ARM version and gets a 401 on the data plane. |
| 2 | Regional or global host; `managementUrl` | Regional, the group's `managementEndpoint`; the global host answers 404. `managementUrl` is the same regional host. |
| 3 | Managed identity resource string | `https://dynamicsessions.io` works as a resource (through the CLI). From a managed identity endpoint: not tried. |
| 4 | `identitySettings` casing; identities left out | Any casing for `lifecycle`; `identity` stored as sent. Effect on a real identity: not tried (the test group has none). |
| 5 | Time from create to `Running` | From `ubuntu`, the create answers `Running`, about 2 s. From a group disk image of the sandbox image (about 900 MB): about 7 s. |
| 6 | Delete of an unknown ID; stop and resume twice | Delete: 204 (a string not in the ID form: 400 `InvalidRequest`; two deletes at once: one 409 `ResourceLocked`). Stop of a stopped sandbox: 409 `SandboxNotRunning`. Resume of a running one: 409 `InvalidSandboxState`. |
| 7 | `Retry-After` on 429 | No 429 was seen. Open. |
| 8 | Longest synchronous exec | 600 s; then exit code 137 in a 200. |
| 9 | Exec as keepalive; exec on a stopped sandbox | An exec resets the idle timer; outbound traffic does not. An exec on a stopped sandbox gets 409 and does not wake it. |
| 10 | File `mode` format | The numeric mode in decimal (420 is 0644). |
| 11 | Plain HTTP rules; Transform on a WebSocket to a private address | Plain HTTP needs `scheme: http` (a Transform with no scheme matches https only); the header arrives. On a VNet group: a private address on another port needs a TCP transport rule, which works, and the WebSocket upgrade to the node's `/runner` reached the node (401 for an unknown token). A Transform on that route: not possible (TCP). |
| 12 | Group name length (32 or 63) | Not tried: it needs a new group, and this check made nothing in Azure but sandboxes. |
| 13 | Dots in label keys; a list right after a create | Both work. |

Still open: a 429's `Retry-After`; a managed identity endpoint's token; identity blocking with `lifecycle: None`; a Transform on a WebSocket upgrade through the proxy (ports 80 and 443); the group name length.
