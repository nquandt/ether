// An example: copy it, change the values, and deploy with
//   az deployment group create -g <resource-group> -f deploy/azure/main.bicep -p <your copy>
// Placeholders only: no real names here.
using './main.bicep'

param namePrefix = 'ether'
// The server image of a release, pinned: ghcr.io/<owner>/ether-server:<version>
param serverImage = 'ghcr.io/OWNER/ether-server:0.1.5'
// Your office or VPN egress ranges; empty means no restriction at the ingress.
param ingressAllowedCidrs = [
  '203.0.113.0/24'
]
// Set when an access proxy or a custom domain fronts the app.
param baseUrl = ''
param spaces = 'default'
// Off: the sandbox listener needs an internal environment and is unverified
// (docs/deploy-azure.md, "The sandbox listener").
param sandboxListener = false
// Optional; Ether has no sandbox driver for it yet.
param deploySandboxGroup = false
