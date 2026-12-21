// OPTIONAL: an Azure Container Apps sandbox group for Ether runs, in the
// sandbox subnet of the VNet.
//
// main.bicep passes this group to the server (ETHER_ACA_*). The server runs
// on it when the environment is internal, the sandbox listener is on and the
// run image is set (sandboxImage): then ETHER_SLOTS is sandboxSlots, else 0
// (docs/deploy-azure.md, "The sandbox listener and the sandbox group").
//
// Verified by a test deployment on 2026-12-21:
// - Microsoft.App/sandboxGroups@2026-07-01 (GA) deploys; its properties
//   show enableDetailedMetrics, managementEndpoint
//   (https://management.<region>.azuredevcompute.io) and provisioningState.
// - sandboxGroups/vnetConnections@2026-07-01 needs a location.
// - The role "Container Apps SandboxGroup Data Owner" has the ID below.
// Sandbox defaults (CPU, memory, disk, count, timeout) are not group
// properties in the GA API: the quickstart's names were not echoed back,
// so the module sets none. The driver sets them per sandbox.

@description('Name of the sandbox group.')
param name string

param location string
param tags object = {}

@description('The subnet of the sandboxes (delegated to Microsoft.App/environments). It cannot change after the connection is made. [docs, quickstart]')
param subnetId string

@description('The node identity\'s principal, which gets the data-plane role on the group.')
param nodePrincipalId string

// [verified] "Container Apps SandboxGroup Data Owner", the data-plane role.
// (The control-plane role "Container Apps SandboxGroup Contributor" is
// 11b23f7a-6229-4518-88db-0576f10dd2a0; not assigned here.)
var roleSandboxGroupDataOwner = 'c24cf47c-5077-412d-a19c-45202126392c'

resource group 'Microsoft.App/sandboxGroups@2026-07-01' = {
  name: name
  location: location
  tags: tags
  properties: {}
}

// [verified] The group's VNet connection: child named 'default' with
// properties.subnetId; the GA API needs its location.
resource vnetConnection 'Microsoft.App/sandboxGroups/vnetConnections@2026-07-01' = {
  parent: group
  name: 'default'
  location: location
  properties: {
    subnetId: subnetId
  }
}

resource dataOwner 'Microsoft.Authorization/roleAssignments@2022-04-01' = {
  name: guid(group.id, nodePrincipalId, roleSandboxGroupDataOwner)
  scope: group
  properties: {
    roleDefinitionId: subscriptionResourceId('Microsoft.Authorization/roleDefinitions', roleSandboxGroupDataOwner)
    principalId: nodePrincipalId
    principalType: 'ServicePrincipal'
  }
}

output sandboxGroupId string = group.id

@description('The name of the group\'s VNet connection, which each sandbox joins (ETHER_ACA_VNET_CONNECTION).')
output vnetConnectionName string = vnetConnection.name

@description('The data-plane endpoint of the group (https://management.<region>.azuredevcompute.io). [verified]')
output managementEndpoint string = group.properties.managementEndpoint
