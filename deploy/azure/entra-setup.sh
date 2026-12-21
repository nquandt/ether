#!/usr/bin/env bash
# Makes (or finds) the Microsoft Entra objects that Ether's enterprise
# sign-in needs, and prints the IDs for the Bicep parameters. Run it with the
# Azure CLI signed in to the tenant (`az login --tenant <tenant>`), as someone
# who may create app registrations and groups; granting the Graph permission
# needs an admin who may consent for the tenant. See docs/deploy-azure.md,
# "Sign-in with Microsoft Entra ID".
#
# It makes:
#   - two security groups (owners and members), unless they exist;
#   - the app registration (single tenant) with a Web redirect URI, the
#     groups claim in the ID token (SecurityGroup or ApplicationGroup) and
#     the optional email claim, and its service principal;
#   - with --identity-principal-id: a federated credential on the app
#     registration that trusts the node's managed identity (no secret);
#   - with --secret-vault: a client secret, stored in that Key Vault only;
#   - with --grant-graph: the Graph application permissions
#     GroupMember.Read.All and User.ReadBasic.All, with admin consent (for
#     accounts in more groups than a token lists, and for the group check at
#     a session renewal).
#
# Nothing in this file names a tenant, a subscription or an object: every
# name comes from the arguments, every ID from the tenant.
#
# Usage:
#   deploy/azure/entra-setup.sh \
#     --app-name <app registration name> \
#     --redirect-uri <the template's output entraRedirectUri> \
#     --admin-group <name of the owners group> \
#     --users-group <name of the members group> \
#     [--identity-principal-id <the template's output nodeIdentityPrincipalId>] \
#     [--groups-claim SecurityGroup|ApplicationGroup] \
#     [--secret-vault <Key Vault name> [--secret-name <name>]] \
#     [--grant-graph]
#
# It can run again: it finds what exists and adds what is missing.

set -euo pipefail

app_name=""
redirect=""
admin_group=""
users_group=""
principal=""
claim="SecurityGroup"
vault=""
secret_name="ether-entra-client-secret"
grant_graph=0

usage() {
  sed -n '2,/^set -euo/p' "$0" | sed '$d' | sed 's/^# \{0,1\}//'
  exit "${1:-0}"
}

while [ $# -gt 0 ]; do
  case "$1" in
    --app-name) app_name="$2"; shift 2 ;;
    --redirect-uri) redirect="$2"; shift 2 ;;
    --admin-group) admin_group="$2"; shift 2 ;;
    --users-group) users_group="$2"; shift 2 ;;
    --identity-principal-id) principal="$2"; shift 2 ;;
    --groups-claim) claim="$2"; shift 2 ;;
    --secret-vault) vault="$2"; shift 2 ;;
    --secret-name) secret_name="$2"; shift 2 ;;
    --grant-graph) grant_graph=1; shift ;;
    -h|--help) usage 0 ;;
    *) echo "unknown argument: $1" >&2; usage 2 ;;
  esac
done

for v in app_name redirect admin_group users_group; do
  if [ -z "${!v}" ]; then
    echo "missing --${v//_/-}" >&2
    usage 2
  fi
done
case "$claim" in
  SecurityGroup|ApplicationGroup) ;;
  *) echo "--groups-claim is SecurityGroup or ApplicationGroup" >&2; exit 2 ;;
esac
case "$redirect" in
  https://*/api/v1/oidc/callback) ;;
  *) echo "--redirect-uri must be https://<the app>/api/v1/oidc/callback (the template's output entraRedirectUri)" >&2; exit 2 ;;
esac
if [ -z "$principal" ] && [ -z "$vault" ]; then
  echo "give --identity-principal-id (a federated credential, no secret) or --secret-vault (a client secret in Key Vault)" >&2
  exit 2
fi

say() { printf '%s\n' "$*" >&2; }

tenant=$(az account show --query tenantId -o tsv)
say "Tenant: $tenant"

# A security group by its display name: found, or made.
group_id() {
  local name="$1" id nick
  id=$(az ad group list --display-name "$name" --query "[?displayName=='$name'].id | [0]" -o tsv)
  if [ -z "$id" ]; then
    nick=$(printf '%s' "$name" | tr -cd 'A-Za-z0-9' | cut -c1-60)
    [ -n "$nick" ] || nick="ethergroup"
    id=$(az ad group create --display-name "$name" --mail-nickname "$nick" --query id -o tsv)
    say "Made the group $name"
  else
    say "Found the group $name"
  fi
  printf '%s' "$id"
}

admin_id=$(group_id "$admin_group")
users_id=$(group_id "$users_group")

# The app registration: single tenant, a Web redirect URI (a confidential
# client: Ether proves itself with the federated credential or the secret),
# and the groups claim.
app_id=$(az ad app list --display-name "$app_name" --query "[?displayName=='$app_name'].appId | [0]" -o tsv)
if [ -z "$app_id" ]; then
  app_id=$(az ad app create --display-name "$app_name" --sign-in-audience AzureADMyOrg \
    --web-redirect-uris "$redirect" --query appId -o tsv)
  say "Made the app registration $app_name"
else
  say "Found the app registration $app_name"
  uris=$(az ad app show --id "$app_id" --query "web.redirectUris" -o tsv)
  if ! printf '%s\n' "$uris" | grep -qxF "$redirect"; then
    # shellcheck disable=SC2086
    az ad app update --id "$app_id" --web-redirect-uris $uris "$redirect"
    say "Added the redirect URI"
  fi
fi
az ad app update --id "$app_id" --set groupMembershipClaims="$claim"
optional='{"idToken":[{"name":"email","essential":false}]}'
az ad app update --id "$app_id" --optional-claims "$optional"
say "Groups claim: $claim; optional claim: email"

sp_id=$(az ad sp list --filter "appId eq '$app_id'" --query "[0].id" -o tsv)
if [ -z "$sp_id" ]; then
  sp_id=$(az ad sp create --id "$app_id" --query id -o tsv)
  say "Made the service principal"
fi

# ApplicationGroup sends only the groups assigned to the app: assign both.
if [ "$claim" = "ApplicationGroup" ]; then
  assigned=$(az rest --method GET \
    --url "https://graph.microsoft.com/v1.0/servicePrincipals/$sp_id/appRoleAssignedTo" \
    --query "value[].principalId" -o tsv)
  for g in "$admin_id" "$users_id"; do
    if ! printf '%s\n' "$assigned" | grep -qxF "$g"; then
      body=$(printf '{"principalId":"%s","resourceId":"%s","appRoleId":"00000000-0000-0000-0000-000000000000"}' "$g" "$sp_id")
      az rest --method POST \
        --url "https://graph.microsoft.com/v1.0/servicePrincipals/$sp_id/appRoleAssignedTo" \
        --headers "Content-Type=application/json" --body "$body" -o none
      say "Assigned the group $g to the app"
    fi
  done
fi

# The federated credential: the node's managed identity token is the client
# assertion. Its issuer is the tenant, its subject the identity's principal
# (object) ID.
if [ -n "$principal" ]; then
  fc_name="ether-node-identity"
  have=$(az ad app federated-credential list --id "$app_id" --query "[?name=='$fc_name'].name | [0]" -o tsv)
  if [ -z "$have" ]; then
    params=$(printf '{"name":"%s","issuer":"https://login.microsoftonline.com/%s/v2.0","subject":"%s","audiences":["api://AzureADTokenExchange"],"description":"Ether node managed identity"}' \
      "$fc_name" "$tenant" "$principal")
    az ad app federated-credential create --id "$app_id" --parameters "$params" -o none
    say "Made the federated credential for the node identity"
  else
    say "Found the federated credential $fc_name (check that its subject is $principal)"
  fi
fi

# The fallback: a client secret, written to Key Vault only (never printed).
if [ -n "$vault" ]; then
  umask 077
  tmp=$(mktemp)
  trap 'rm -f "$tmp"' EXIT
  az ad app credential reset --id "$app_id" --append --display-name ether-node --years 1 \
    --query password -o tsv > "$tmp"
  az keyvault secret set --vault-name "$vault" --name "$secret_name" --file "$tmp" -o none
  rm -f "$tmp"
  say "Stored a new client secret as $secret_name in $vault (it expires in a year)"
fi

# Graph: read the groups of an account whose token cannot list them.
if [ "$grant_graph" = 1 ]; then
  graph_app=00000003-0000-0000-c000-000000000000
  graph_sp=$(az ad sp show --id "$graph_app" --query id -o tsv)
  granted=$(az rest --method GET \
    --url "https://graph.microsoft.com/v1.0/servicePrincipals/$sp_id/appRoleAssignments" \
    --query "value[].appRoleId" -o tsv)
  for p in GroupMember.Read.All User.ReadBasic.All; do
    role=$(az ad sp show --id "$graph_app" --query "appRoles[?value=='$p'].id | [0]" -o tsv)
    # Listed on the app registration, so the portal shows it as requested.
    az ad app permission add --id "$app_id" --api "$graph_app" --api-permissions "$role=Role" -o none 2>/dev/null
    # The admin consent itself: an app role assignment to the service
    # principal (`az ad app permission admin-consent` does not always make it).
    if ! printf '%s\n' "$granted" | grep -qxF "$role"; then
      body=$(printf '{"principalId":"%s","resourceId":"%s","appRoleId":"%s"}' "$sp_id" "$graph_sp" "$role")
      az rest --method POST \
        --url "https://graph.microsoft.com/v1.0/servicePrincipals/$sp_id/appRoleAssignments" \
        --headers "Content-Type=application/json" --body "$body" -o none
    fi
    say "Granted $p (application) with admin consent"
  done
fi

cat <<EOF

The Bicep parameters (deploy/azure/main.bicep):
  entraTenantId = '$tenant'
  entraClientId = '$app_id'
  entraAdminGroupId = '$admin_id'
  entraUsersGroupId = '$users_id'
  entraCredential = '$( [ -n "$principal" ] && echo managed_identity || echo key_vault_secret )'
EOF
if [ -n "$vault" ] && [ -z "$principal" ]; then
  echo "  entraSecretName = '$secret_name'"
fi
echo
echo "Add people to the groups: owners to $admin_group, members to $users_group."
