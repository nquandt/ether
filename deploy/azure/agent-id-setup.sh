#!/usr/bin/env bash
# Makes (or finds) the Microsoft Entra Agent ID objects that Ether's team
# agents act as on Azure DevOps, and prints the values for Ether.
# PREVIEW: Microsoft Entra Agent ID and agent users are in preview; the
# agent identity call is on the Graph beta endpoint.
#
#   one agent identity blueprint per deployment (multi-instance), with
#     - a federated credential that trusts the deployment's identity (its
#       shared user-assigned managed identity: the template's output
#       nodeIdentityPrincipalId), so any node of the deployment can get the
#       blueprint's tokens and no secret is kept;
#     - its blueprint principal;
#     - the Graph application permission AgentIdUser.ReadWrite.IdentityParentedBy
#       with admin consent (the blueprint makes its agent users);
#   per agent name given:
#     - an agent identity made from the blueprint;
#     - its agent user (1:1, no password), <name>@<domain>;
#     - the delegated grant Azure DevOps user_impersonation, for that agent
#       user only (consentType Principal), so the agent identity gets an
#       Azure DevOps token as its agent user.
#
# The agent identities and users are made with a blueprint token. The
# blueprint's only lasting credential is the deployment identity, which
# exists only inside Azure, so this script adds a client secret to the
# blueprint that ends in one hour, uses it, and removes it when it ends.
#
# Run it with the Azure CLI signed in to the tenant (az login --tenant
# <tenant>), as an Agent ID Administrator (or Agent ID Developer with
# "Users can create agent blueprints"), who may also consent for the tenant
# (Privileged Role Administrator or Global Administrator) for the two
# grants. The Azure CLI's own Graph token may lack the delegated
# permissions AgentIdentityBlueprint.Create, AgentIdentityBlueprint.AddRemoveCreds.All
# and AgentIdentityBlueprintPrincipal.Create (a 403 at the blueprint); then
# give --management-app: the client ID of an app registration of your own
# that has them. The script shows a code, and you sign in with it. How to make
# the app: docs/deploy-azure.md, "The management app". GRAPH_TOKEN with such a
# token works too.
#
# Nothing in this file names a tenant, a subscription or an object: every
# name comes from the arguments, every ID from the tenant.
#
# Usage:
#   deploy/azure/agent-id-setup.sh \
#     --blueprint-name <display name of the blueprint> \
#     --identity-principal-id <the template's output nodeIdentityPrincipalId> \
#     --user-domain <a verified domain of the tenant> \
#     [--sponsor <object ID of the accountable user; default: you>] \
#     [--management-app <client ID>] \
#     <agent name> [<agent name> ...]
#
# An agent name is a short name (letters, digits, - and .), e.g. fixer:
# its agent identity is "<blueprint name> <agent name>", its agent user
# <agent name>@<domain>.
#
# Entra copies a new object to all its servers after some seconds or minutes.
# Until then the next call can hear "not found" or "not allowed". The script
# repeats such a call every 5 s, for at most 5 minutes per step (WAIT_LIMIT
# and WAIT_EVERY, in seconds, change that). It stops at once on any other
# error.
#
# It can run again: it finds what exists and adds what is missing, and it
# prints what it made and what it found.

set -euo pipefail
# Git Bash on Windows would turn "/..." values into Windows paths.
export MSYS_NO_PATHCONV=1

blueprint_name=""
principal=""
domain=""
sponsor=""
mgmt_app=""
agents=()

usage() {
  sed -n '2,/^set -euo/p' "$0" | sed '$d' | sed 's/^# \{0,1\}//'
  exit "${1:-0}"
}

while [ $# -gt 0 ]; do
  case "$1" in
    --blueprint-name) blueprint_name="$2"; shift 2 ;;
    --identity-principal-id) principal="$2"; shift 2 ;;
    --user-domain) domain="$2"; shift 2 ;;
    --sponsor) sponsor="$2"; shift 2 ;;
    --management-app) mgmt_app="$2"; shift 2 ;;
    -h|--help) usage 0 ;;
    -*) echo "unknown argument: $1" >&2; usage 2 ;;
    *) agents+=("$1"); shift ;;
  esac
done

for v in blueprint_name principal domain; do
  if [ -z "${!v}" ]; then
    echo "missing --${v//_/-}" >&2
    usage 2
  fi
done
case "$principal" in
  [0-9a-fA-F]*-*-*-*-*) ;;
  *) echo "--identity-principal-id is the identity's principal (object) ID, a GUID" >&2; exit 2 ;;
esac
if [ "${#agents[@]}" -eq 0 ]; then
  echo "name at least one agent" >&2
  usage 2
fi
for a in "${agents[@]}"; do
  case "$a" in
    *[!A-Za-z0-9.-]*|"") echo "an agent name has letters, digits, - and . only: $a" >&2; exit 2 ;;
  esac
done

command -v az >/dev/null || { echo "the Azure CLI (az) is not installed" >&2; exit 1; }
command -v curl >/dev/null || { echo "curl is not installed" >&2; exit 1; }
if command -v python3 >/dev/null && python3 -c '' 2>/dev/null; then PY=python3; else PY=python; fi

say() { printf '%s\n' "$*" >&2; }
GRAPH=https://graph.microsoft.com
ADO_APP=499b84ac-1321-427f-aa17-267ca6975798
GRAPH_APP=00000003-0000-0000-c000-000000000000

# A JSON field from stdin: json_get <python expression on r>.
json_get() { "$PY" -c 'import json,sys; r=json.load(sys.stdin); v=eval(sys.argv[1]); print("" if v is None else v)' "$1"; }
urlenc() { "$PY" -c 'import sys, urllib.parse; print(urllib.parse.quote(sys.argv[1], safe=""))' "$1"; }

# Graph as the person who runs the script, through the Azure CLI.
admin() {
  local method="$1" url="$2" body="${3:-}"
  az rest --only-show-errors --method "$method" --url "$url" \
    --headers "OData-Version=4.0" "Content-Type=application/json" ${body:+--body "$body"}
}
# Graph as the person, for the calls that need the Agent ID permissions
# (make the blueprint, its principal and its credentials): GRAPH_TOKEN when
# it is set, else the Azure CLI. A management app's token often has only
# those permissions, so every other call goes through admin.
agent_admin() {
  local method="$1" url="$2" body="${3:-}"
  if [ -n "${GRAPH_TOKEN:-}" ]; then
    curl -sS --fail-with-body -X "$method" "$url" \
      -H "Authorization: Bearer $GRAPH_TOKEN" -H "OData-Version: 4.0" \
      -H "Content-Type: application/json" ${body:+--data "$body"}
  else
    admin "$method" "$url" "$body"
  fi
}
# Graph as the blueprint (its token from the temporary secret).
as_blueprint() {
  local method="$1" url="$2" body="${3:-}"
  curl -sS --fail-with-body -X "$method" "$url" \
    -H "Authorization: Bearer $BP_TOKEN" -H "OData-Version: 4.0" \
    -H "Content-Type: application/json" ${body:+--data "$body"}
}
q() { urlenc "$1"; }

WAIT_LIMIT="${WAIT_LIMIT:-300}"
WAIT_EVERY="${WAIT_EVERY:-5}"
# The errors of an object that a server of Entra does not know yet: the call
# made nothing, so it is safe to repeat.
NOT_YET='ResourceNotFound|does not exist|not found|AADSTS7000215|AADSTS700016|AADSTS7000229|NOT-YET'
# The same for a call as the blueprint: its new permission can also be missing.
NOT_YET_BP="$NOT_YET|Authorization_RequestDenied|Insufficient privileges"
# until_ready <what the script waits for> <errors that mean "not yet"> <call...>
# Repeats the call until it works, and prints its answer.
until_ready() {
  local what="$1" not_yet="$2" out text err start=$SECONDS said=0
  shift 2
  err=$(mktemp)
  while :; do
    if out=$("$@" 2>"$err"); then
      rm -f "$err"
      [ "$said" = 0 ] || say "Entra knows $what now ($((SECONDS - start)) s)"
      printf '%s' "$out"
      return 0
    fi
    text="$out $(cat "$err")"
    if ! [[ $text =~ $not_yet ]]; then
      rm -f "$err"
      say "$text"
      return 1
    fi
    if [ $((SECONDS - start)) -ge "$WAIT_LIMIT" ]; then
      rm -f "$err"
      say "Entra does not know $what after $WAIT_LIMIT s. Wait some minutes and run this script again: it goes on where it stopped. The last answer:"
      say "$text"
      return 1
    fi
    [ "$said" = 1 ] || say "Waiting until Entra knows $what (at most $WAIT_LIMIT s)"
    said=1
    sleep "$WAIT_EVERY"
  done
}

tenant=$(az account show --query tenantId -o tsv)
say "Tenant: $tenant"
if [ -z "$sponsor" ]; then
  sponsor=$(az ad signed-in-user show --query id -o tsv)
fi
say "Sponsor: $sponsor"

# ---- The Agent ID permissions: a sign-in with the management app ----

if [ -n "$mgmt_app" ] && [ -z "${GRAPH_TOKEN:-}" ]; then
  login="https://login.microsoftonline.com/$tenant/oauth2/v2.0"
  dc=$(curl -sS -X POST "$login/devicecode" --data-urlencode "client_id=$mgmt_app" \
    --data-urlencode "scope=$GRAPH/AgentIdentityBlueprint.Create $GRAPH/AgentIdentityBlueprint.AddRemoveCreds.All $GRAPH/AgentIdentityBlueprintPrincipal.Create")
  code=$(printf '%s' "$dc" | json_get 'r.get("device_code")')
  [ -n "$code" ] || { printf '%s' "$dc" | json_get 'r.get("error_description")' >&2; exit 1; }
  printf '%s' "$dc" | json_get 'r["message"]' >&2
  every=$(printf '%s' "$dc" | json_get 'r.get("interval", 5)')
  while :; do
    # The device sign-in asks at the interval that Entra gives.
    sleep "$every"
    t=$(curl -sS -X POST "$login/token" --data-urlencode "client_id=$mgmt_app" \
      --data-urlencode "grant_type=urn:ietf:params:oauth:grant-type:device_code" \
      --data-urlencode "device_code=$code")
    GRAPH_TOKEN=$(printf '%s' "$t" | json_get 'r.get("access_token")')
    [ -n "$GRAPH_TOKEN" ] && break
    case "$(printf '%s' "$t" | json_get 'r.get("error")')" in
      authorization_pending) ;;
      slow_down) every=$((every + 5)) ;;
      *) printf '%s' "$t" | json_get 'r.get("error_description")' >&2; exit 1 ;;
    esac
  done
  say "Signed in with the management app"
fi

# ---- The blueprint ----

bp_json=$(admin GET "$GRAPH/v1.0/applications?\$filter=$(q "displayName eq '$blueprint_name'")&\$select=id,appId,displayName")
bp_id=$(printf '%s' "$bp_json" | json_get '(r["value"] or [{}])[0].get("id")')
bp_app=$(printf '%s' "$bp_json" | json_get '(r["value"] or [{}])[0].get("appId")')
if [ -z "$bp_id" ]; then
  body=$(printf '{"@odata.type":"Microsoft.Graph.AgentIdentityBlueprint","displayName":"%s","sponsors@odata.bind":["%s/v1.0/users/%s"],"owners@odata.bind":["%s/v1.0/users/%s"]}' \
    "$blueprint_name" "$GRAPH" "$sponsor" "$GRAPH" "$sponsor")
  made=$(agent_admin POST "$GRAPH/v1.0/applications/" "$body")
  bp_id=$(printf '%s' "$made" | json_get 'r["id"]')
  bp_app=$(printf '%s' "$made" | json_get 'r["appId"]')
  say "MADE  the blueprint $blueprint_name (client ID $bp_app)"
else
  # An ordinary app registration can have the same name (the sign-in app,
  # for example): never treat it as the blueprint.
  if ! admin GET "$GRAPH/v1.0/applications/$bp_id/microsoft.graph.agentIdentityBlueprint?\$select=id" >/dev/null 2>&1; then
    say "The app registration $blueprint_name (client ID $bp_app) is not an agent identity blueprint. Give --blueprint-name a name of its own."
    exit 1
  fi
  say "FOUND the blueprint $blueprint_name (client ID $bp_app)"
fi

# Its federated credential: the deployment's identity.
fc_name="ether-deployment-identity"
fcs=$(until_ready "the blueprint" "$NOT_YET" admin GET "$GRAPH/v1.0/applications/$bp_id/federatedIdentityCredentials")
fc_have=$(printf '%s' "$fcs" | json_get "next((c['name'] for c in r['value'] if c['subject']=='$principal'), '')")
fc_other=$(printf '%s' "$fcs" | json_get "next((c['subject'] for c in r['value'] if c['name']=='$fc_name'), '')")
if [ -z "$fc_have" ]; then
  if [ -n "$fc_other" ]; then
    say "The credential $fc_name trusts another identity ($fc_other): remove it when that deployment is gone"
    fc_name="$fc_name-${principal%%-*}"
  fi
  body=$(printf '{"name":"%s","issuer":"https://login.microsoftonline.com/%s/v2.0","subject":"%s","audiences":["api://AzureADTokenExchange"],"description":"Ether deployment identity"}' \
    "$fc_name" "$tenant" "$principal")
  until_ready "the blueprint" "$NOT_YET" \
    agent_admin POST "$GRAPH/v1.0/applications/$bp_id/federatedIdentityCredentials" "$body" >/dev/null
  say "MADE  the blueprint's federated credential for the deployment identity $principal"
else
  say "FOUND the blueprint's federated credential for the deployment identity"
fi

# Its blueprint principal.
bp_sp=$(admin GET "$GRAPH/v1.0/servicePrincipals?\$filter=$(q "appId eq '$bp_app'")&\$select=id" | json_get '(r["value"] or [{}])[0].get("id")')
if [ -z "$bp_sp" ]; then
  bp_sp=$(until_ready "the blueprint" "$NOT_YET" agent_admin POST "$GRAPH/v1.0/serviceprincipals/microsoft.graph.agentIdentityBlueprintPrincipal" \
    "$(printf '{"appId":"%s"}' "$bp_app")" | json_get 'r["id"]')
  say "MADE  the blueprint principal"
else
  say "FOUND the blueprint principal"
fi

# Graph AgentIdUser.ReadWrite.IdentityParentedBy (application), admin consent.
graph_sp=$(az ad sp show --id "$GRAPH_APP" --query id -o tsv)
role=$(az ad sp show --id "$GRAPH_APP" --query "appRoles[?value=='AgentIdUser.ReadWrite.IdentityParentedBy'].id | [0]" -o tsv)
[ -n "$role" ] || { echo "Graph has no AgentIdUser.ReadWrite.IdentityParentedBy in this tenant (is Agent ID enabled?)" >&2; exit 1; }
granted=$(until_ready "the blueprint principal" "$NOT_YET" admin GET "$GRAPH/v1.0/servicePrincipals/$bp_sp/appRoleAssignments" | json_get '" ".join(a["appRoleId"] for a in r["value"])')
case " $granted " in
  *" $role "*) say "FOUND AgentIdUser.ReadWrite.IdentityParentedBy on the blueprint" ;;
  *)
    until_ready "the blueprint principal" "$NOT_YET" \
      admin POST "$GRAPH/v1.0/servicePrincipals/$bp_sp/appRoleAssignments" \
      "$(printf '{"principalId":"%s","resourceId":"%s","appRoleId":"%s"}' "$bp_sp" "$graph_sp" "$role")" >/dev/null
    say "MADE  AgentIdUser.ReadWrite.IdentityParentedBy on the blueprint (admin consent)"
    ;;
esac

# ---- A blueprint token, from a secret that ends in an hour ----

end=$("$PY" -c 'import datetime as d; print((d.datetime.now(d.timezone.utc)+d.timedelta(hours=1)).strftime("%Y-%m-%dT%H:%M:%SZ"))')
pw=$(until_ready "the blueprint" "$NOT_YET" agent_admin POST "$GRAPH/v1.0/applications/$bp_id/addPassword" \
  "$(printf '{"passwordCredential":{"displayName":"ether-agent-id-setup","endDateTime":"%s"}}' "$end")")
pw_key=$(printf '%s' "$pw" | json_get 'r["keyId"]')
pw_secret=$(printf '%s' "$pw" | json_get 'r["secretText"]')
cleanup() {
  agent_admin POST "$GRAPH/v1.0/applications/$bp_id/removePassword" "$(printf '{"keyId":"%s"}' "$pw_key")" >/dev/null \
    && say "Removed the temporary blueprint secret" \
    || say "REMOVE BY HAND: the temporary secret $pw_key on the blueprint (it ends at $end)"
}
trap cleanup EXIT
say "Added a temporary blueprint secret (ends $end)"

# A token of the blueprint. It works when Entra knows the new secret and has
# put the permission of above in the token: a token without it cannot make
# the agent users, and Entra does not change a token later.
blueprint_token() {
  local t token
  t=$(curl -sS -X POST "https://login.microsoftonline.com/$tenant/oauth2/v2.0/token" \
    --data-urlencode "client_id=$bp_app" \
    --data-urlencode "client_secret=$pw_secret" \
    --data-urlencode "scope=$GRAPH/.default" \
    --data-urlencode "grant_type=client_credentials") || return 1
  token=$(printf '%s' "$t" | json_get 'r.get("access_token")') || return 1
  if [ -z "$token" ]; then
    printf '%s' "$t" | json_get 'r.get("error_description")' >&2
    return 1
  fi
  if ! printf '%s' "$token" | "$PY" -c 'import base64,json,sys
p = sys.stdin.read().split(".")[1]
r = json.loads(base64.urlsafe_b64decode(p + "=" * (-len(p) % 4)))
sys.exit(0 if "AgentIdUser.ReadWrite.IdentityParentedBy" in r.get("roles", []) else 1)'; then
    echo "NOT-YET: the token has no AgentIdUser.ReadWrite.IdentityParentedBy" >&2
    return 1
  fi
  printf '%s' "$token"
}
BP_TOKEN=$(until_ready "the secret and the permission of the blueprint" "$NOT_YET" blueprint_token)

# ---- Each agent: identity, user, Azure DevOps grant ----

ado_sp=$(az ad sp list --filter "appId eq '$ADO_APP'" --query "[0].id" -o tsv)
ado_scope_ok=1
if [ -z "$ado_sp" ]; then
  say "WARNING: Azure DevOps has no service principal in this tenant (connect an organization first); no Azure DevOps grant is made"
  ado_scope_ok=0
fi

out=()
for a in "${agents[@]}"; do
  name="$blueprint_name $a"
  upn="$a@$domain"

  ids=$(admin GET "$GRAPH/beta/servicePrincipals?\$filter=$(q "displayName eq '$name'")&\$select=id,appId,displayName,agentIdentityBlueprintId")
  ai_id=$(printf '%s' "$ids" | json_get "next((s['id'] for s in r['value'] if s.get('agentIdentityBlueprintId') == '$bp_app'), '')")
  ai_app=$(printf '%s' "$ids" | json_get "next((s.get('appId') or s['id'] for s in r['value'] if s.get('agentIdentityBlueprintId') == '$bp_app'), '')")
  if [ -z "$ai_id" ]; then
    made=$(until_ready "the blueprint principal" "$NOT_YET_BP" as_blueprint POST "$GRAPH/beta/servicePrincipals/microsoft.graph.agentIdentity" \
      "$(printf '{"displayName":"%s","agentIdentityBlueprintId":"%s","sponsors@odata.bind":["%s/v1.0/users/%s"]}' "$name" "$bp_app" "$GRAPH" "$sponsor")")
    ai_id=$(printf '%s' "$made" | json_get 'r["id"]')
    ai_app=$(printf '%s' "$made" | json_get 'r.get("appId") or r["id"]')
    say "MADE  the agent identity $name ($ai_app)"
  else
    say "FOUND the agent identity $name ($ai_app)"
  fi

  users=$(admin GET "$GRAPH/v1.0/users?\$filter=$(q "userPrincipalName eq '$upn'")&\$select=id,userPrincipalName")
  au_id=$(printf '%s' "$users" | json_get '(r["value"] or [{}])[0].get("id")')
  if [ -z "$au_id" ]; then
    made=$(until_ready "the agent identity $name" "$NOT_YET_BP" as_blueprint POST "$GRAPH/v1.0/users/microsoft.graph.agentUser" \
      "$(printf '{"accountEnabled":true,"displayName":"%s","mailNickname":"%s","userPrincipalName":"%s","identityParentId":"%s"}' "$name" "$a" "$upn" "$ai_id")")
    au_id=$(printf '%s' "$made" | json_get 'r["id"]')
    say "MADE  the agent user $upn ($au_id)"
  else
    # Only the agent user of this identity: any other account of that name
    # belongs to someone else, or cannot be checked.
    parent=$(admin GET "$GRAPH/v1.0/users/$au_id/microsoft.graph.agentUser?\$select=identityParentId" 2>/dev/null | json_get 'r.get("identityParentId")' 2>/dev/null) || parent=""
    if [ "$parent" != "$ai_id" ]; then
      echo "the account $upn exists and is not the agent user of $name: pick another agent name" >&2
      exit 1
    fi
    say "FOUND the agent user $upn ($au_id)"
  fi

  if [ "$ado_scope_ok" = 1 ]; then
    have=$(admin GET "$GRAPH/v1.0/oauth2PermissionGrants?\$filter=$(q "clientId eq '$ai_id' and resourceId eq '$ado_sp' and principalId eq '$au_id'")" \
      | json_get '(r["value"] or [{}])[0].get("id")')
    if [ -z "$have" ]; then
      until_ready "the agent user $upn" "$NOT_YET" admin POST "$GRAPH/v1.0/oauth2PermissionGrants" \
        "$(printf '{"clientId":"%s","consentType":"Principal","principalId":"%s","resourceId":"%s","scope":"user_impersonation"}' "$ai_id" "$au_id" "$ado_sp")" >/dev/null
      say "MADE  the Azure DevOps grant (user_impersonation) for $upn"
    else
      say "FOUND the Azure DevOps grant for $upn"
    fi
  fi
  out+=("  $a: identity client ID $ai_app, agent user $au_id ($upn)")
done

cat <<EOF

For the deployment (deploy/azure/main.bicep):
  agentIdBlueprint = '$bp_app'     (ETHER_AGENT_ID_BLUEPRINT)

For each agent, in Ether: Agents, <the agent>, Agent ID:
$(printf '%s\n' "${out[@]}")

Next: give the agent users access in Azure DevOps (a Basic seat each and the
repositories): deploy/azure/ado-grant.sh <org URL> <project> <agent user IDs, comma separated> <repo> ...
EOF
