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
// Runs on the ACA sandbox group need all of: an internal environment (the
// web app is then reachable in the VNet only), the sandbox listener, the
// group, and the run image (docs/deploy-azure.md, "The sandbox listener and
// the sandbox group"). Off here: a public web app and no runs.
param internalEnvironment = false
param sandboxListener = false
param deploySandboxGroup = false
// The run image of the same release: ghcr.io/OWNER/ether-sandbox:0.1.6
// (each release tag v<version> pushes it), or better pinned by digest, which
// the sandbox image workflow prints: ghcr.io/OWNER/ether-sandbox@sha256:<digest>
param sandboxImage = ''
param sandboxSlots = 4
// Enterprise sign-in with Microsoft Entra ID: empty here (the first person
// claims Ether with a code). deploy/azure/entra-setup.sh prints these values;
// then the deployment's Entra groups own Ether and claim codes are off.
param entraClientId = ''
param entraTenantId = ''
param entraAdminGroupId = ''
param entraUsersGroupId = ''
param entraCredential = 'managed_identity'
// Azure DevOps with the node's managed identity (no token), e.g.
// 'https://dev.azure.com/<org>'. Empty: none. Give the identity access first
// with deploy/azure/ado-grant.sh (docs/deploy-azure.md, "Azure DevOps").
param adoOrgUrl = ''
