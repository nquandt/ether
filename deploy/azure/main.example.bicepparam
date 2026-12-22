// An example: copy it, change the values, and deploy with
//   az deployment group create -g <resource-group> -f deploy/azure/main.bicep -p <your copy>
// Placeholders only: no real names here.
using './main.bicep'

param namePrefix = 'ether'
// The server image of a release, pinned: ghcr.io/<owner>/ether-server:<version>
// (each release tag v<version> pushes it; 0.1.6 is the first release with
// one), or better @sha256:<digest>.
param serverImage = 'ghcr.io/OWNER/ether-server:0.1.6'
// Your office or VPN egress ranges; empty means no restriction at the ingress.
param ingressAllowedCidrs = [
  '203.0.113.0/24'
]
// Set when an access proxy or a custom domain fronts the app.
param baseUrl = ''
param spaces = 'default'
// How many days deleted and replaced data can be restored (docs/deploy-azure.md,
// "Restore deleted data").
param blobRetentionDays = 7
// Runs on the ACA sandbox group need all of: an internal environment (the
// web app is then reachable in the VNet only), the group, and the run image.
// Then a second app, the gateway, owns the runs (docs/deploy-azure.md, "Two
// apps: the web app and the gateway"). Off here: a public web app and no
// runs.
param internalEnvironment = false
param deploySandboxGroup = false
// The run image of the same release: ghcr.io/OWNER/ether-sandbox:0.1.6
// (each release tag v<version> pushes it), or better pinned by digest, which
// the sandbox image workflow prints: ghcr.io/OWNER/ether-sandbox@sha256:<digest>
param sandboxImage = ''
param sandboxSlots = 4
// The public package hosts that run sandboxes may read, so that a run can
// install a toolchain and packages. Every preset is here: remove what your
// projects do not need, add your own host names, or '' for none. A read can
// carry data out in its URL (docs/deploy-azure.md, "Package feeds").
param egressFeeds = 'npm,nuget,crates,rust,go,dotnet,pypi,node,apt'
// The public GitHub repositories that a run may read, besides its own: 'on'
// (every public one), 'off', or a list such as 'rust-lang,acme/app'. A run
// writes only to its own repository (docs/deploy-azure.md, "Public GitHub").
param egressGithub = 'on'
// The private Azure Artifacts feeds that a run may read as its own Azure
// DevOps identity, such as 'acme/web/packages,acme/shared', or '' for none
// (docs/deploy-azure.md, "Private feeds").
param egressAdoFeeds = ''
// Enterprise sign-in with Microsoft Entra ID: empty here (the first person
// claims Ether with a code). deploy/azure/entra-setup.sh prints these values;
// then the deployment's Entra groups own Ether and claim codes are off.
param entraClientId = ''
param entraTenantId = ''
param entraAdminGroupId = ''
param entraUsersGroupId = ''
param entraCredential = 'managed_identity'
// Azure DevOps with Microsoft Entra (no token), e.g.
// 'https://dev.azure.com/<org>'. Empty: none. Team agents act as their Agent
// ID agent users (deploy/azure/agent-id-setup.sh, then ado-grant.sh), people
// as themselves (docs/deploy-azure.md, "Azure DevOps with Microsoft Entra").
param adoOrgUrl = ''
// The Agent ID blueprint's client ID (agent-id-setup.sh prints it).
param agentIdBlueprint = ''
// The token key's secret name in the Key Vault (entra-setup.sh
// --token-key-vault makes it). Empty: no Microsoft account tokens are kept.
param entraTokenKeySecretName = ''
