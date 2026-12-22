// The private DNS zone of an internal Container Apps environment: its
// default domain, with `*` and `@` to the environment's static IP, linked to
// the VNet. A sandbox of the group (in the VNet, through its VNet
// connection) then finds the gateway app by its FQDN.
//
// A module of its own: the zone's name is the environment's default domain,
// which is known only once the environment exists, and a resource name in
// the main template must be known at the start of the deployment.

@description('The environment\'s default domain (the zone name).')
param zoneName string

@description('The environment\'s static IP (its internal load balancer).')
param staticIp string

@description('The VNet to link the zone to.')
param vnetId string

@description('Other VNets to link the zone to (resource IDs).')
param otherVnetIds array = []

param tags object = {}

resource zone 'Microsoft.Network/privateDnsZones@2020-06-01' = {
  name: zoneName
  location: 'global'
  tags: tags
}

resource wildcard 'Microsoft.Network/privateDnsZones/A@2020-06-01' = {
  parent: zone
  name: '*'
  properties: {
    ttl: 300
    aRecords: [{ ipv4Address: staticIp }]
  }
}

resource apex 'Microsoft.Network/privateDnsZones/A@2020-06-01' = {
  parent: zone
  name: '@'
  properties: {
    ttl: 300
    aRecords: [{ ipv4Address: staticIp }]
  }
}

resource link 'Microsoft.Network/privateDnsZones/virtualNetworkLinks@2020-06-01' = {
  parent: zone
  name: 'vnet'
  location: 'global'
  tags: tags
  properties: {
    registrationEnabled: false
    virtualNetwork: { id: vnetId }
  }
}

resource otherLinks 'Microsoft.Network/privateDnsZones/virtualNetworkLinks@2020-06-01' = [for id in otherVnetIds: {
  parent: zone
  name: 'vnet-${uniqueString(id)}'
  location: 'global'
  tags: tags
  properties: {
    registrationEnabled: false
    virtualNetwork: { id: id }
  }
}]
