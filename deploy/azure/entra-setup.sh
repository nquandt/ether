#!/usr/bin/env bash
# Makes (or finds) the Microsoft Entra objects that Ether's enterprise
# sign-in needs, and prints the IDs for the Bicep parameters. Run it with the
# Azure CLI signed in to the tenant (`az login --tenant <tenant>`), as someone
# who may create app registrations and groups. The sign-in needs no Microsoft
# Graph permission and no consent, also in a tenant that lets nobody agree to
# an app: the app has its own permission. See docs/deploy-azure.md, "Sign-in
# with Microsoft Entra ID".
#
# It makes:
#   - two security groups (owners and members), unless they exist;
#   - the app registration (single tenant) with a Web redirect URI, the
#     optional email claim, its own permission `sign-in` (pre-authorized, so
#     nobody has to agree to anything), its service principal, and the groups claim in
#     the ID token: ApplicationGroup (default) lists only the two groups,
#     which it assigns to the app (needs Entra ID P1; direct members only);
#     SecurityGroup lists every security group of the person, and refuses a
#     person in more than 200;
#   - with --identity-principal-id: a federated credential on the app
#     registration that trusts the deployment's identity (its shared
#     user-assigned managed identity; no secret);
#   - with --secret-vault: a client secret, stored in that Key Vault only;
#   - with --grant-graph: the Graph application permissions
#     GroupMember.Read.All and User.ReadBasic.All, with admin consent (for
#     nested groups, or accounts in more groups than a token lists). They
#     open every group of the tenant, and Ether does not need them. It uses
#     them only with the template's entraGraphGroups=true;
#   - with --grant-ado: the Azure DevOps delegated permission
#     user_impersonation as a requested permission, so that a person's
#     personal runs act as them on Azure DevOps; with --ado-admin-consent
#     also the admin consent for the whole tenant (an oauth2PermissionGrant,
#     made only when there is none), so no one sees a consent prompt;
#   - with --token-key-vault (use it always): the key that seals each
#     person's Microsoft refresh token, a random 32-byte secret in that Key
#     Vault (made only when it is not there; never printed). With it Ether
#     reads a person's groups again with no sign-in; without it people sign
#     in each day and schedules stop.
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
#     [--groups-claim ApplicationGroup|SecurityGroup] \
#     [--secret-vault <Key Vault name> [--secret-name <name>]] \
#     [--grant-graph] \
#     [--grant-ado [--ado-admin-consent]] \
#     [--token-key-vault <Key Vault name> [--token-key-name <name>]] \
#     [--use-existing]
#
# It can run again with --use-existing: it then finds what exists and adds what
# is missing. Without it the script stops at a group or an app registration
# that already has the name, and shows who owns it. In many tenants anyone can
# make a group, and the owners of the admin group decide who owns this Ether.

set -euo pipefail

app_name=""
redirect=""
admin_group=""
users_group=""
principal=""
claim="ApplicationGroup"
vault=""
secret_name="ether-entra-client-secret"
grant_graph=0
grant_ado=0
ado_consent=0
use_existing=0
key_vault=""
key_name="ether-entra-token-key"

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
    --grant-ado) grant_ado=1; shift ;;
    --ado-admin-consent) ado_consent=1; shift ;;
    --use-existing) use_existing=1; shift ;;
    --token-key-vault) key_vault="$2"; shift 2 ;;
    --token-key-name) key_name="$2"; shift 2 ;;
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
if [ "$ado_consent" = 1 ] && [ "$grant_ado" = 0 ]; then
  echo "--ado-admin-consent needs --grant-ado" >&2
  exit 2
fi
if [ -z "$principal" ] && [ -z "$vault" ]; then
  echo "give --identity-principal-id (a federated credential, no secret) or --secret-vault (a client secret in Key Vault)" >&2
  exit 2
fi

if command -v python3 >/dev/null && python3 -c '' 2>/dev/null; then PY=python3; else PY=python; fi
# A temporary file's path as the Azure CLI reads it: on Windows a Windows path.
az_path() { if command -v cygpath >/dev/null; then cygpath -m "$1"; else printf '%s' "$1"; fi; }
say() { printf '%s\n' "$*" >&2; }

tenant=$(az account show --query tenantId -o tsv)
say "Tenant: $tenant"

# Stops at an object that exists already, unless --use-existing is given.
existing() {
  local what="$1" name="$2" id="$3" owners="$4"
  say "Found $what $name ($id). Its owners: ${owners:-none}"
  if [ "$use_existing" = 0 ]; then
    say "This script did not make it in this run. Check who made it and who is in it."
    say "If it is yours, run the script again with --use-existing. If not, use another name."
    return 1
  fi
}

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
    existing "the group" "$name" "$id" \
      "$(az ad group owner list --group "$id" --query "join(', ', [].displayName)" -o tsv)" || return 1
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
  existing "the app registration" "$app_name" "$app_id" \
    "$(az ad app owner list --id "$app_id" --query "join(', ', [].displayName)" -o tsv)"
  uris=$(az ad app show --id "$app_id" --query "web.redirectUris" -o tsv)
  if ! printf '%s\n' "$uris" | grep -qxF "$redirect"; then
    # shellcheck disable=SC2086
    az ad app update --id "$app_id" --web-redirect-uris $uris "$redirect"
    say "Added the redirect URI"
  fi
fi

# The app's own permission `sign-in`, for which the app is pre-authorized. The
# sign-in asks for it together with the basic scopes (openid, profile, email,
# offline_access), and then Entra needs no consent of a person or an admin.
# What exists on the app stays. The scope must be there before an app can be
# pre-authorized for it, so there are two updates.
object_id=$(az ad app show --id "$app_id" --query id -o tsv | tr -d '\r')
own=$(mktemp)
for step in scope preauthorize; do
  az ad app show --id "$app_id" -o json | APP_ID="$app_id" STEP="$step" "$PY" -c '
import json, os, sys, uuid
app, me = json.load(sys.stdin), os.environ["APP_ID"]
api, uri = app.get("api") or {}, "api://" + me
scopes = api.get("oauth2PermissionScopes") or []
own = next((s for s in scopes if s["value"] == "sign-in"), None)
if own is None:
    text = "Sign in to Ether"
    own = {"id": str(uuid.uuid4()), "value": "sign-in", "type": "User",
           "adminConsentDisplayName": text, "adminConsentDescription": text,
           "userConsentDisplayName": text, "userConsentDescription": text}
    scopes.append(own)
own["isEnabled"] = True
body = {"api": {"oauth2PermissionScopes": scopes}}
if os.environ["STEP"] == "scope":
    uris = app.get("identifierUris") or []
    body["identifierUris"] = uris if uri in uris else uris + [uri]
else:
    pre = api.get("preAuthorizedApplications") or []
    mine = next((p for p in pre if p["appId"] == me), None)
    if mine is None:
        mine = {"appId": me, "delegatedPermissionIds": []}
        pre.append(mine)
    if own["id"] not in mine["delegatedPermissionIds"]:
        mine["delegatedPermissionIds"].append(own["id"])
    body["api"]["preAuthorizedApplications"] = pre
print(json.dumps(body))' > "$own"
  az rest --method PATCH --url "https://graph.microsoft.com/v1.0/applications/$object_id" \
    --headers "Content-Type=application/json" --body "@$(az_path "$own")" -o none
done
rm -f "$own"
say "Own permission: api://$app_id/sign-in (pre-authorized: the sign-in needs no consent)"

optional='{"idToken":[{"name":"email","essential":false}]}'
az ad app update --id "$app_id" --optional-claims "$optional"
say "Optional claim: email"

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
# After the assignment: a claim with no assigned group would let nobody in.
az ad app update --id "$app_id" --set groupMembershipClaims="$claim"
say "Groups claim: $claim"

# The federated credential: the deployment identity's token is the client
# assertion (the name stays, so a run of an older version is found). Its issuer is the tenant, its subject the identity's principal
# (object) ID.
if [ -n "$principal" ]; then
  fc_name="ether-node-identity"
  have=$(az ad app federated-credential list --id "$app_id" --query "[?subject=='$principal'].name | [0]" -o tsv)
  taken=$(az ad app federated-credential list --id "$app_id" --query "[?name=='$fc_name'].subject | [0]" -o tsv)
  if [ -z "$have" ]; then
    if [ -n "$taken" ]; then
      say "The credential $fc_name trusts another identity ($taken): remove it when that deployment is gone"
      fc_name="$fc_name-${principal%%-*}"
    fi
    params=$(printf '{"name":"%s","issuer":"https://login.microsoftonline.com/%s/v2.0","subject":"%s","audiences":["api://AzureADTokenExchange"],"description":"Ether deployment identity"}' \
      "$fc_name" "$tenant" "$principal")
    az ad app federated-credential create --id "$app_id" --parameters "$params" -o none
    say "Made the federated credential for the deployment identity"
  else
    say "Found the federated credential $have for the deployment identity"
  fi
fi

# The fallback: a client secret, written to Key Vault only (never printed).
if [ -n "$vault" ]; then
  umask 077
  tmp=$(mktemp)
  trap 'rm -f "$tmp"' EXIT
  az ad app credential reset --id "$app_id" --append --display-name ether-node --years 1 \
    --query password -o tsv > "$tmp"
  az keyvault secret set --vault-name "$vault" --name "$secret_name" --file "$(az_path "$tmp")" -o none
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

# Azure DevOps: the delegated permission user_impersonation, so that a
# person's refresh token redeems for an Azure DevOps token acting as them.
if [ "$grant_ado" = 1 ]; then
  ado_app=499b84ac-1321-427f-aa17-267ca6975798
  ado_sp=$(az ad sp list --filter "appId eq '$ado_app'" --query "[0].id" -o tsv)
  if [ -z "$ado_sp" ]; then
    echo "Azure DevOps has no service principal in this tenant: connect an Azure DevOps organization to the tenant first" >&2
    exit 1
  fi
  scope_id=$(az ad sp show --id "$ado_app" \
    --query "oauth2PermissionScopes[?value=='user_impersonation'].id | [0]" -o tsv)
  az ad app permission add --id "$app_id" --api "$ado_app" --api-permissions "$scope_id=Scope" -o none 2>/dev/null
  say "Requested Azure DevOps user_impersonation (delegated)"
  if [ "$ado_consent" = 1 ]; then
    have=$(az rest --method GET \
      --url "https://graph.microsoft.com/v1.0/oauth2PermissionGrants?\$filter=clientId eq '$sp_id' and resourceId eq '$ado_sp' and consentType eq 'AllPrincipals'" \
      --query "value[0].id" -o tsv)
    if [ -z "$have" ]; then
      body=$(printf '{"clientId":"%s","consentType":"AllPrincipals","resourceId":"%s","scope":"user_impersonation"}' "$sp_id" "$ado_sp")
      az rest --method POST --url "https://graph.microsoft.com/v1.0/oauth2PermissionGrants" \
        --headers "Content-Type=application/json" --body "$body" -o none
      say "Made the admin consent for Azure DevOps user_impersonation"
    else
      scopes=$(az rest --method GET --url "https://graph.microsoft.com/v1.0/oauth2PermissionGrants/$have" --query scope -o tsv)
      case " $scopes " in
        *" user_impersonation "*) say "Found the admin consent for Azure DevOps user_impersonation" ;;
        *)
          body=$(printf '{"scope":"%s user_impersonation"}' "$scopes")
          az rest --method PATCH --url "https://graph.microsoft.com/v1.0/oauth2PermissionGrants/$have" \
            --headers "Content-Type=application/json" --body "$body" -o none
          say "Added user_impersonation to the admin consent for Azure DevOps"
          ;;
      esac
    fi
  fi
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
if [ -n "$key_vault" ]; then
  echo "  entraTokenKeySecretName = '$key_name'"
else
  say "Note: no --token-key-vault. Unless entraTokenKeySecretName is set already, people sign in again each day, and schedules stop three days after a sign-in."
fi
if [ "$grant_graph" = 1 ]; then
  echo "  entraGraphGroups = true"
fi
echo
echo "Add people to the groups: owners to $admin_group, members to $users_group."

# The key that seals refresh tokens: made once, never printed.
# After the IDs: a missing role on the vault must not hide them.
if [ -n "$key_vault" ]; then
  if az keyvault secret show --vault-name "$key_vault" --name "$key_name" --query id -o tsv >/dev/null 2>&1; then
    say "Found the token key $key_name in $key_vault"
  else
    umask 077
    ktmp=$(mktemp)
    "$PY" -c 'import base64, os; print(base64.b64encode(os.urandom(32)).decode(), end="")' > "$ktmp"
    az keyvault secret set --vault-name "$key_vault" --name "$key_name" --file "$(az_path "$ktmp")" -o none
    rm -f "$ktmp"
    say "Made the token key $key_name in $key_vault"
  fi
fi
