// Ether on Azure Container Apps in a VNet: the web app (one server node), and
// with runs on the ACA sandbox group a second app, the gateway, that owns the
// runs; their bucket in Blob storage (managed identity, no keys), their node
// keys in Key Vault (RBAC), logs in Log Analytics. See docs/deploy-azure.md.
//
// Deploy into an existing resource group:
//   az deployment group create -g <resource-group> -f deploy/azure/main.bicep \
//     -p deploy/azure/main.example.bicepparam
//
// Facts are marked where it matters:
//   [docs]        from Microsoft's documentation, not tried by Ether yet;
//   [unverified]  neither; the preflight (deploy/azure/preflight.sh) or the
//                 first deployment settles it.
// The Ether project runs a deployment of this template with the gateway app
// and the sandbox group.

targetScope = 'resourceGroup'

@description('Region of every resource. Default: the resource group\'s.')
param location string = resourceGroup().location

@description('A short prefix for resource names (letters and digits, 3 to 11).')
@minLength(3)
@maxLength(11)
param namePrefix string = 'ether'

@description('The server image, pinned: ghcr.io/<owner>/ether-server:<version> (or @sha256:<digest>).')
param serverImage string

@description('The public URL of the web app if an access proxy or a custom domain is in front of it (https://...). Empty: the app\'s own Container Apps address.')
param baseUrl string = ''

@description('OPTIONAL: a host name of your own for the web app (ether.example.com), without https://. Its DNS needs the TXT record asuid.<host> first. Set customDomainCertificateId too, and baseUrl is https://<host> unless you set it. Without this parameter a deployment removes a host name that was bound by hand.')
param customDomain string = ''

@description('With customDomain: the resource ID of its certificate in the environment (az containerapp env certificate upload, or a managed certificate).')
param customDomainCertificateId string = ''

@description('Source address ranges (CIDR) allowed to reach the web app and the API. Empty: no restriction at the ingress (use an access proxy, see docs/deploy-azure.md).')
param ingressAllowedCidrs array = []

@description('An internal-only environment: the web app is reachable only inside the VNet (put a tunnel or a proxy in front). [docs]')
param internalEnvironment bool = false

@description('Spaces that this node takes part in the lease of.')
param spaces string = 'default'

@description('CPU cores of the server container.')
param cpu string = '1.0'

@description('Memory of the server container (must fit the CPU size of the Consumption profile).')
param memory string = '2Gi'

@description('Address space of the VNet.')
param vnetAddressPrefix string = '10.40.0.0/16'

@description('Subnet of the Container Apps environment (at least /27 for a workload profiles environment). [docs]')
param appsSubnetPrefix string = '10.40.0.0/23'

@description('Subnet of the sandbox group (only with deploySandboxGroup).')
param sandboxSubnetPrefix string = '10.40.2.0/23'

@description('OPTIONAL: more subnets of the VNet, in the form of the VNet resource ({ name, properties: { addressPrefix, ... } }). A deployment sets the whole list of subnets, so name here each one that you add.')
param extraSubnets array = []

@description('OPTIONAL: the resource IDs of other VNets that find the web app by its name (a hub with your VPN or your DNS resolver, a peered VNet). The private DNS zone is linked to each. Only with the gateway app.')
param dnsVnetIds array = []

@description('Blob storage redundancy.')
@allowed(['Standard_LRS', 'Standard_ZRS', 'Standard_GRS', 'Standard_GZRS'])
param storageSku string = 'Standard_ZRS'

@description('The blob container of the bucket and the referee.')
param bucketContainer string = 'ether'

@description('How many days a deleted or replaced blob, or a deleted container, can be restored (soft delete, 1 to 365). A longer time costs more storage. See docs/deploy-azure.md, "Restore deleted data".')
@minValue(1)
@maxValue(365)
param blobRetentionDays int = 7

@description('Leave this out: the template makes it. The random part of the key that encrypts the store, used only at the first deployment.')
@secure()
param checkpointKeySeed string = '${newGuid()}${newGuid()}'

@description('Public network access of the storage account and the vault. Disabled needs private endpoints, which this template does not make.')
@allowed(['Enabled', 'Disabled'])
param dataPublicNetworkAccess string = 'Enabled'

@description('Optional: the object ID of the person or group that sets the node secrets; it gets Key Vault Secrets Officer on the vault. Empty: none.')
param vaultAdminPrincipalId string = ''

@description('The kind of vaultAdminPrincipalId.')
@allowed(['User', 'Group', 'ServicePrincipal'])
param vaultAdminPrincipalType string = 'User'

@description('OPTIONAL: the ACA sandbox group for runs. With internalEnvironment=true too, a second app, the gateway, owns the runs and gets the group as its node setting aca (ETHER_ACA_*); runs need sandboxImage as well. See modules/sandbox-group.bicep.')
param deploySandboxGroup bool = false

@description('The sandbox image of runs on the sandbox group, pinned by digest: ghcr.io/<owner>/ether-sandbox@sha256:<digest> (the node makes a disk image of the group from it), or disk:<id> / public:<name>. It holds ether-runner and Node.')
param sandboxImage string = ''

@description('Runs at a time on the sandbox group (the node\'s slots).')
param sandboxSlots int = 4

@description('How many days the audit records stay (model calls, Git calls and network connections of the runs). 0: they stay for ever.')
param auditDays int = 0

@description('The public package hosts that run sandboxes may read (GET and HEAD) through the egress gateway, so that runs can install toolchains and packages: presets (npm, nuget, crates, rust, go, dotnet, pypi, node, java, ruby, php, deno, playwright, terraform, kubernetes, microsoft, docs, apt, alpine, docker, ghcr, mcr, quay) and host names, comma-separated. Empty: none. A read can carry data out in its URL: remove what you do not need (docs/deploy-azure.md, "Package feeds").')
param egressFeeds string = 'npm,nuget,crates,rust,go,dotnet,pypi,node,apt,alpine,docker,ghcr,mcr,quay'

@description('The public GitHub repositories that run sandboxes may read, besides the run\'s own: on (every public one), off, or a list of owners and repositories, comma-separated (rust-lang,acme/app). Read means clone and fetch, release files, raw files, archives, and GET on api.github.com/repos. A run writes only to its own repository, and no private repository opens. A read can carry data out in its URL (docs/deploy-azure.md, "Public GitHub").')
param egressGithub string = 'on'

@description('OPTIONAL: the private Azure Artifacts feeds (NuGet and npm) that run sandboxes may read, comma-separated: <org>/<project>/<feed>, <org>/<feed> for a feed of the organization, or <org> for all its feeds. A run reads as its own Azure DevOps identity (the agent user of a project run, the person of a personal run), so give that identity a role on the feed. Empty: none (docs/deploy-azure.md, "Private feeds").')
param egressAdoFeeds string = ''

@description('OPTIONAL: the Azure DevOps organization URL, https://dev.azure.com/<org>. A project run acts as its team agent\'s Agent ID agent user, a personal run as the person (their own Microsoft account); the deployment\'s identity is never an Azure DevOps identity. An owner connects it in Settings, Shared Git, Azure DevOps, Microsoft Entra. It needs Entra sign-in (entraClientId) and, for team agents, agentIdBlueprint; the agent users need access in the organization first: deploy/azure/ado-grant.sh.')
param adoOrgUrl string = ''

@description('Tags on every resource.')
param tags object = {}

// ---- Optional: enterprise sign-in with Microsoft Entra ID ----
// Set entraClientId to turn it on: then the deployment's Entra groups own
// Ether (no claim code), and members join at their first sign-in. The
// template makes no Entra objects: deploy/azure/entra-setup.sh makes the app
// registration, its redirect URI, the groups claim and the federated
// credential, and prints the values below (docs/deploy-azure.md, "Sign-in
// with Microsoft Entra ID").

@description('OPTIONAL: the application (client) ID of the Ether app registration. Empty: no Entra sign-in (the first person claims Ether with a code).')
param entraClientId string = ''

@description('The tenant of the app registration and the groups. Empty: the tenant of this deployment.')
param entraTenantId string = ''

@description('The object ID of the Entra group whose members are Ether owners.')
param entraAdminGroupId string = ''

@description('The object ID of the Entra group whose members are Ether members (they join at their first sign-in).')
param entraUsersGroupId string = ''

@description('How the node proves itself as the app registration: managed_identity (a federated credential on the app registration trusts the node identity; no secret) or key_vault_secret (a client secret in this deployment\'s Key Vault, named entraSecretName).')
@allowed(['managed_identity', 'key_vault_secret'])
param entraCredential string = 'managed_identity'

@description('With entraCredential=key_vault_secret: the name of the client secret in the Key Vault.')
param entraSecretName string = 'ether-entra-client-secret'

@description('OPTIONAL: the name of the Key Vault secret that seals each person\'s Microsoft refresh token (32 random bytes, base64; deploy/azure/entra-setup.sh --token-key-vault makes it). Set it for every Entra sign-in: with it Ether reads a person\'s groups again with no sign-in. Empty: people sign in again each day, schedules stop three days after a sign-in, and personal runs cannot act as the person on Azure DevOps.')
param entraTokenKeySecretName string = ''

@description('OPTIONAL: also ask Microsoft Graph for a person\'s groups (nested groups, or accounts in more groups than a token lists). It needs the wide application permissions GroupMember.Read.All and User.ReadBasic.All with admin consent (deploy/azure/entra-setup.sh --grant-graph). Default false: Ether never calls Graph for the sign-in.')
param entraGraphGroups bool = false

@description('OPTIONAL (preview): the client ID of this deployment\'s Microsoft Entra Agent ID blueprint (deploy/azure/agent-id-setup.sh prints it). Its federated credential trusts the deployment\'s identity (output nodeIdentityPrincipalId). Empty: no team agent acts on Azure DevOps.')
param agentIdBlueprint string = ''

// Built-in role definition IDs (the same in every tenant).
var roleStorageBlobDataContributor = 'ba92f5b4-2d11-453d-a403-e96b0029c9fe'
var roleKeyVaultSecretsUser = '4633458b-17de-408a-b874-0445c86b69e6'
var roleKeyVaultSecretsOfficer = 'b86a8fe4-44ce-4948-aee5-eccb2c155cd7'

var suffix = uniqueString(resourceGroup().id, namePrefix)
var appName = '${namePrefix}-server'
var gatewayName = '${namePrefix}-gateway'
var webPort = 4747
var sandboxPort = 4748

// ---- Logs ----

resource logs 'Microsoft.OperationalInsights/workspaces@2022-10-01' = {
  name: '${namePrefix}-logs-${suffix}'
  location: location
  tags: tags
  properties: {
    sku: { name: 'PerGB2018' }
    retentionInDays: 30
  }
}

// ---- Network ----

var appsSubnet = {
  name: 'apps'
  properties: {
    addressPrefix: appsSubnetPrefix
    delegations: [
      {
        name: 'containerapps'
        properties: { serviceName: 'Microsoft.App/environments' }
      }
    ]
  }
}

// [docs] The sandbox group's subnet is delegated to Microsoft.App/environments
// in the sandbox quickstart; it is chosen when the group connects and cannot
// change.
var sandboxSubnet = {
  name: 'sandboxes'
  properties: {
    addressPrefix: sandboxSubnetPrefix
    delegations: [
      {
        name: 'sandboxes'
        properties: { serviceName: 'Microsoft.App/environments' }
      }
    ]
  }
}

resource vnet 'Microsoft.Network/virtualNetworks@2023-09-01' = {
  name: '${namePrefix}-vnet'
  location: location
  tags: tags
  properties: {
    addressSpace: { addressPrefixes: [vnetAddressPrefix] }
    subnets: concat(deploySandboxGroup ? [appsSubnet, sandboxSubnet] : [appsSubnet], extraSubnets)
  }
}

// ---- Identity ----

// One user-assigned identity for the node: Blob, Key Vault and (later) the
// sandbox group's data plane. A new revision keeps it.
resource nodeId 'Microsoft.ManagedIdentity/userAssignedIdentities@2023-01-31' = {
  name: '${namePrefix}-node'
  location: location
  tags: tags
}

// ---- The bucket and referee ----

resource storage 'Microsoft.Storage/storageAccounts@2023-01-01' = {
  name: take('${toLower(namePrefix)}${suffix}', 24)
  location: location
  tags: tags
  sku: { name: storageSku }
  kind: 'StorageV2'
  properties: {
    accessTier: 'Hot'
    // Entra only: no account keys, no SAS.
    allowSharedKeyAccess: false
    allowBlobPublicAccess: false
    minimumTlsVersion: 'TLS1_2'
    supportsHttpsTrafficOnly: true
    publicNetworkAccess: dataPublicNetworkAccess
  }
}

resource blobService 'Microsoft.Storage/storageAccounts/blobServices@2023-01-01' = {
  parent: storage
  name: 'default'
  properties: {
    deleteRetentionPolicy: { enabled: true, days: blobRetentionDays }
    containerDeleteRetentionPolicy: { enabled: true, days: blobRetentionDays }
    // No versioning: the leases are written every few seconds, and only a
    // lifecycle policy ever removes a version. Soft delete keeps the old
    // data of a write too, and removes it by itself.
    isVersioningEnabled: false
  }
}

resource bucket 'Microsoft.Storage/storageAccounts/blobServices/containers@2023-01-01' = {
  parent: blobService
  name: bucketContainer
  properties: { publicAccess: 'None' }
}

// The node's role on the container only (decisions.md, "Storage identity").
resource bucketRole 'Microsoft.Authorization/roleAssignments@2022-04-01' = {
  name: guid(bucket.id, nodeId.id, roleStorageBlobDataContributor)
  scope: bucket
  properties: {
    roleDefinitionId: subscriptionResourceId('Microsoft.Authorization/roleDefinitions', roleStorageBlobDataContributor)
    principalId: nodeId.properties.principalId
    principalType: 'ServicePrincipal'
  }
}

// ---- Key Vault: the node key, the membership and the key of the store ----

resource vault 'Microsoft.KeyVault/vaults@2023-07-01' = {
  name: take('${namePrefix}-kv-${suffix}', 24)
  location: location
  tags: tags
  properties: {
    tenantId: subscription().tenantId
    sku: { family: 'A', name: 'standard' }
    enableRbacAuthorization: true
    enableSoftDelete: true
    softDeleteRetentionInDays: 90
    enablePurgeProtection: true
    publicNetworkAccess: dataPublicNetworkAccess
  }
}

// The key that encrypts the store in the container. Without it all data is
// lost: keep a copy (docs/deploy-azure.md, "Make a backup"). Made once: a
// later deployment leaves the secret as it is. The value is the base64 of 32
// bytes: 42 hex digits are base64 digits, and `A=` ends it.
@onlyIfNotExists()
resource checkpointKey 'Microsoft.KeyVault/vaults/secrets@2023-07-01' = {
  parent: vault
  name: 'ether-checkpoint-key'
  properties: {
    value: '${take(replace(checkpointKeySeed, '-', ''), 42)}A='
    contentType: 'The key that encrypts the store. Without it all data is lost: keep a copy, do not change or delete it.'
  }
}

resource vaultReader 'Microsoft.Authorization/roleAssignments@2022-04-01' = {
  name: guid(vault.id, nodeId.id, roleKeyVaultSecretsUser)
  scope: vault
  properties: {
    roleDefinitionId: subscriptionResourceId('Microsoft.Authorization/roleDefinitions', roleKeyVaultSecretsUser)
    principalId: nodeId.properties.principalId
    principalType: 'ServicePrincipal'
  }
}

resource vaultOfficer 'Microsoft.Authorization/roleAssignments@2022-04-01' = if (!empty(vaultAdminPrincipalId)) {
  name: guid(vault.id, vaultAdminPrincipalId, roleKeyVaultSecretsOfficer)
  scope: vault
  properties: {
    roleDefinitionId: subscriptionResourceId('Microsoft.Authorization/roleDefinitions', roleKeyVaultSecretsOfficer)
    principalId: vaultAdminPrincipalId
    principalType: vaultAdminPrincipalType
  }
}

// ---- The Container Apps environment ----

resource env 'Microsoft.App/managedEnvironments@2024-03-01' = {
  name: '${namePrefix}-env'
  location: location
  tags: tags
  properties: {
    appLogsConfiguration: {
      destination: 'log-analytics'
      logAnalyticsConfiguration: {
        customerId: logs.properties.customerId
        sharedKey: logs.listKeys().primarySharedKey
      }
    }
    vnetConfiguration: {
      infrastructureSubnetId: vnet.properties.subnets[0].id
      internal: internalEnvironment
    }
    workloadProfiles: [
      {
        name: 'Consumption'
        workloadProfileType: 'Consumption'
      }
    ]
  }
}

// ---- The server ----

var ownHost = empty(customDomain) ? '${appName}.${env.properties.defaultDomain}' : customDomain
var publicUrl = empty(baseUrl) ? 'https://${ownHost}' : baseUrl
var blobEndpoint = storage.properties.primaryEndpoints.blob // ends with '/'
var location_ = 'azure+${blobEndpoint}${bucketContainer}?auth=managed&client=${nodeId.properties.clientId}'

var baseEnv = [
  { name: 'ETHER_REFEREE', value: location_ }
  { name: 'ETHER_SPACES', value: spaces }
  { name: 'ETHER_HTTP', value: '0.0.0.0:${webPort}' }
  { name: 'ETHER_BASE_URL', value: publicUrl }
  { name: 'ETHER_AUDIT_DAYS', value: string(auditDays) }
  // The user-assigned identity, for Key Vault (the store's URL names it too).
  { name: 'ETHER_AZURE_CLIENT_ID', value: nodeId.properties.clientId }
  { name: 'ETHER_KEYVAULT_URL', value: vault.properties.vaultUri }
]
// Azure DevOps: the organization. Who acts on it is the run's acting
// identity (an Agent ID agent user, or the person), never the deployment's
// identity.
var adoEnv = empty(adoOrgUrl) ? [] : [
  { name: 'ETHER_ADO_ORG', value: adoOrgUrl }
]
// Runs on the sandbox group go to a second app, the gateway (ETHER_ROLES
// gateway): it owns the runs, and the runner in a sandbox dials its FQDN
// over HTTPS. The web app is then control only: the web app and the API, no
// runs (design/remote-runner.md, section 14). The gateway's ingress is for
// the VNet only, so the environment is internal.
var twoApps = deploySandboxGroup && internalEnvironment
var acaRuns = twoApps && !empty(sandboxImage)
var gatewayFqdn = '${gatewayName}.${env.properties.defaultDomain}'
var allowedRules = [for (cidr, i) in ingressAllowedCidrs: { name: 'allow-${i}', action: 'Allow', ipAddressRange: cidr }]
// The gateway's ingress takes the sandbox subnet only [verified 2026-12-21
// on the web app's ingress: with an allowlist, a sandbox's call is refused
// until its subnet is on it].
var gatewayRules = [{ name: 'allow-sandboxes', action: 'Allow', ipAddressRange: sandboxSubnetPrefix }]
// Entra sign-in (ETHER_ENTRA_*): the deployment's identity
// (ETHER_AZURE_CLIENT_ID, the shared user-assigned identity of every node) is
// the subject of the federated credential, or reads the client secret from
// ETHER_KEYVAULT_URL. The same identity is the federated credential of the
// Agent ID blueprint (ETHER_AGENT_ID_BLUEPRINT).
var entraTenant = empty(entraTenantId) ? tenant().tenantId : entraTenantId
var entraEnv = empty(entraClientId) ? [] : concat([
  { name: 'ETHER_ENTRA_TENANT', value: entraTenant }
  { name: 'ETHER_ENTRA_CLIENT_ID', value: entraClientId }
  { name: 'ETHER_ENTRA_ADMIN_GROUP', value: entraAdminGroupId }
  { name: 'ETHER_ENTRA_USERS_GROUP', value: entraUsersGroupId }
  { name: 'ETHER_ENTRA_CREDENTIAL', value: entraCredential }
], entraCredential == 'key_vault_secret' ? [{ name: 'ETHER_ENTRA_SECRET_NAME', value: entraSecretName }] : [],
  entraGraphGroups ? [{ name: 'ETHER_ENTRA_GRAPH_GROUPS', value: 'true' }] : [],
  empty(entraTokenKeySecretName) ? [] : [{ name: 'ETHER_ENTRA_TOKEN_KEY_SECRET', value: entraTokenKeySecretName }],
  empty(agentIdBlueprint) ? [] : [{ name: 'ETHER_AGENT_ID_BLUEPRINT', value: agentIdBlueprint }])
var webRoles = [{ name: 'ETHER_ROLES', value: twoApps ? 'control' : 'control,gateway' }]
var gatewayEnv = [
  { name: 'ETHER_ROLES', value: 'gateway' }
  { name: 'ETHER_GATEWAY_HTTP', value: '0.0.0.0:${sandboxPort}' }
  { name: 'ETHER_SLOTS', value: acaRuns ? string(sandboxSlots) : '0' }
  // A node of its own: its own key and membership in the same vault.
  { name: 'ETHER_KEYVAULT_NODE_KEY', value: 'ether-gateway-node-key' }
  { name: 'ETHER_KEYVAULT_MEMBERSHIP', value: 'ether-gateway-membership' }
]
// The runner's stable name, and the target of the egress layer's Rewrite
// rules (one per ruled Git host; see docs/deploy-azure.md, "The egress layer
// on ACA"). Both are the gateway's FQDN: an HTTPS rule each in a deny
// policy, and no TCP transport rule (with one, the platform drops the HTTP
// rules [seen live, 2026-12-21]).
var acaRunEnv = acaRuns ? [
  { name: 'ETHER_ACA_IMAGE', value: sandboxImage }
  { name: 'ETHER_ACA_NODE_URL', value: 'https://${gatewayFqdn}' }
  { name: 'ETHER_ACA_EGRESS_GATEWAY', value: gatewayFqdn }
  { name: 'ETHER_EGRESS_FEEDS', value: empty(egressFeeds) ? 'none' : egressFeeds }
  { name: 'ETHER_EGRESS_GITHUB', value: empty(egressGithub) ? 'off' : egressGithub }
  { name: 'ETHER_EGRESS_ADO_FEEDS', value: empty(egressAdoFeeds) ? 'none' : egressAdoFeeds }
] : []
// The node setting `aca`: the sandbox group, its data-plane endpoint, the
// node identity that has the data-plane role on it, and its VNet connection.
var acaEnv = deploySandboxGroup ? [
  { name: 'ETHER_ACA_GROUP', value: sandboxes!.outputs.sandboxGroupId }
  { name: 'ETHER_ACA_ENDPOINT', value: sandboxes!.outputs.managementEndpoint }
  { name: 'ETHER_ACA_CLIENT_ID', value: nodeId.properties.clientId }
  { name: 'ETHER_ACA_VNET_CONNECTION', value: sandboxes!.outputs.vnetConnectionName }
] : []

var probe = {
  httpGet: { path: '/api/v1/version', port: webPort }
}

resource app 'Microsoft.App/containerApps@2024-03-01' = {
  name: appName
  location: location
  tags: tags
  identity: {
    type: 'UserAssigned'
    userAssignedIdentities: { '${nodeId.id}': {} }
  }
  properties: {
    environmentId: env.id
    workloadProfileName: 'Consumption'
    configuration: {
      // One live revision holds the node identity (docs/deploy-azure.md,
      // "One revision, one node identity").
      activeRevisionsMode: 'Single'
      ingress: {
        // In an internal environment "external" means: the whole VNet.
        external: true
        targetPort: webPort
        transport: 'http'
        allowInsecure: false
        ipSecurityRestrictions: allowedRules
        customDomains: empty(customDomain) ? [] : [
          {
            name: customDomain
            bindingType: 'SniEnabled'
            certificateId: customDomainCertificateId
          }
        ]
      }
    }
    template: {
      containers: [
        {
          name: 'ether'
          image: serverImage
          resources: {
            cpu: json(cpu)
            memory: memory
          }
          // The web app runs no runs when the gateway app does; with no
          // gateway app it has both roles and 0 slots (no runs).
          env: concat(baseEnv, adoEnv, webRoles, [{ name: 'ETHER_SLOTS', value: '0' }], entraEnv)
          probes: [
            // The start reads Key Vault and restores the spaces from the
            // bucket: up to 5 minutes.
            union(probe, { type: 'Startup', periodSeconds: 5, failureThreshold: 60, timeoutSeconds: 3 })
            union(probe, { type: 'Readiness', periodSeconds: 10, failureThreshold: 3, timeoutSeconds: 3 })
            union(probe, { type: 'Liveness', periodSeconds: 30, failureThreshold: 3, timeoutSeconds: 5 })
          ]
        }
      ]
      // One replica: more nodes are more apps, each with its own node key.
      scale: {
        minReplicas: 1
        maxReplicas: 1
      }
    }
  }
  dependsOn: [
    bucketRole
    checkpointKey
    vaultReader
  ]
}

// ---- Optional: the gateway app, which owns the runs ----

// The second app of the split: ETHER_ROLES gateway, the same image and
// identity, its own node key. Its HTTP ingress targets the sandbox listener
// (4748) on its own FQDN; in the internal environment that is the VNet only
// [docs], and its IP rules take only the sandbox subnet. A sandbox finds the
// FQDN by the private DNS zone (below). The web app reaches it over the mesh,
// not over this ingress.
resource gateway 'Microsoft.App/containerApps@2024-03-01' = if (twoApps) {
  name: gatewayName
  location: location
  tags: tags
  identity: {
    type: 'UserAssigned'
    userAssignedIdentities: { '${nodeId.id}': {} }
  }
  properties: {
    environmentId: env.id
    workloadProfileName: 'Consumption'
    configuration: {
      activeRevisionsMode: 'Single'
      ingress: {
        // In an internal environment "external" means: the whole VNet.
        external: true
        targetPort: sandboxPort
        transport: 'http'
        allowInsecure: false
        ipSecurityRestrictions: gatewayRules
      }
    }
    template: {
      containers: [
        {
          name: 'ether'
          image: serverImage
          resources: {
            cpu: json(cpu)
            memory: memory
          }
          env: concat(baseEnv, adoEnv, gatewayEnv, acaEnv, acaRunEnv, entraEnv)
          // A gateway-only node's web port answers the version (and the
          // issuer's discovery), nothing else.
          probes: [
            union(probe, { type: 'Startup', periodSeconds: 5, failureThreshold: 60, timeoutSeconds: 3 })
            union(probe, { type: 'Readiness', periodSeconds: 10, failureThreshold: 3, timeoutSeconds: 3 })
            union(probe, { type: 'Liveness', periodSeconds: 30, failureThreshold: 3, timeoutSeconds: 5 })
          ]
        }
      ]
      // One replica: one copy holds the node key. On a new revision the old
      // copy drains (the runner gets `moved`) and the new one adopts the live
      // sandboxes.
      scale: {
        minReplicas: 1
        maxReplicas: 1
      }
    }
  }
  dependsOn: [
    bucketRole
    checkpointKey
    vaultReader
  ]
}

// The environment's default domain in the VNet's DNS: `*` and `@` to the
// internal load balancer, so a sandbox resolves the gateway's FQDN.
module dns 'modules/private-dns.bicep' = if (twoApps) {
  name: 'private-dns'
  params: {
    zoneName: env.properties.defaultDomain
    staticIp: env.properties.staticIp
    vnetId: vnet.id
    otherVnetIds: dnsVnetIds
    tags: tags
  }
}

// ---- Optional: the ACA sandbox group for runs ----

module sandboxes 'modules/sandbox-group.bicep' = if (deploySandboxGroup) {
  name: 'sandbox-group'
  params: {
    name: '${namePrefix}-sandboxes'
    location: location
    tags: tags
    subnetId: deploySandboxGroup ? vnet.properties.subnets[1].id : ''
    nodePrincipalId: nodeId.properties.principalId
  }
}

output appUrl string = publicUrl
output appName string = app.name
// Where the web app's name must lead (docs/handoff.md, "Reach the web app").
output environmentDomain string = env.properties.defaultDomain
output environmentStaticIp string = env.properties.staticIp
output vnetId string = vnet.id
output nodeIdentityClientId string = nodeId.properties.clientId
// Entra sign-in: the redirect URI that the app registration needs (a Web
// platform redirect).
output entraRedirectUri string = '${publicUrl}/api/v1/oidc/callback'
// The deployment's identity: the subject of the federated credentials of the
// sign-in app and of the Agent ID blueprint (issuer
// https://login.microsoftonline.com/<tenant>/v2.0, subject this principal ID,
// audience api://AzureADTokenExchange). It is never an Azure DevOps identity.
output nodeIdentityPrincipalId string = nodeId.properties.principalId
output tenantId string = entraTenant
output entraSignIn bool = !empty(entraClientId)
output keyVaultName string = vault.name
output keyVaultUrl string = vault.properties.vaultUri
output storageAccountName string = storage.name
output storeLocation string = location_
output sandboxGroupEndpoint string = deploySandboxGroup ? sandboxes!.outputs.managementEndpoint : ''
output gatewayName string = twoApps ? gatewayName : ''
output gatewayUrl string = twoApps ? 'https://${gateway!.properties.configuration.ingress.fqdn}' : ''
output runnerUrl string = acaRuns ? 'https://${gatewayFqdn}' : ''
