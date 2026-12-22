#!/usr/bin/env bash
# Preflight for an Ether deployment on Azure Container Apps.
#
# READ-ONLY: every command here only reads (az ... show / list). It creates,
# changes and registers nothing. Run it signed in (az login) with the
# subscription that will hold the deployment selected:
#
#   deploy/azure/preflight.sh <region> [<resource-group>]
#
# It prints PASS, WARN or FAIL per check and ends with a summary. Send the
# whole output to whoever deploys (it holds no secrets; it shows your
# subscription's name and your sign-in name, so check before you share it).
set -uo pipefail
# Git Bash on Windows would turn "/subscriptions/..." into a Windows path.
export MSYS_NO_PATHCONV=1

REGION="${1:-}"
RG="${2:-}"
if [ -z "$REGION" ]; then
  echo "usage: $0 <region> [<resource-group>]" >&2
  exit 2
fi

pass=0; warn=0; fail=0
ok()   { echo "PASS  $*"; pass=$((pass+1)); }
note() { echo "WARN  $*"; warn=$((warn+1)); }
bad()  { echo "FAIL  $*"; fail=$((fail+1)); }

command -v az >/dev/null || { echo "FAIL  the Azure CLI (az) is not installed"; exit 1; }

echo "== Account"
if ! az account show --query "{subscription:name, user:user.name}" -o tsv; then
  bad "not signed in: run az login"
  exit 1
fi
SUB_ID=$(az account show --query id -o tsv)

echo "== Resource providers (registered?)"
# Registering a provider is a write: if one is not registered, ask a
# subscription owner to run: az provider register -n <namespace>
for ns in Microsoft.App Microsoft.OperationalInsights Microsoft.Network \
          Microsoft.ManagedIdentity Microsoft.Storage Microsoft.KeyVault; do
  state=$(az provider show -n "$ns" --query registrationState -o tsv 2>/dev/null)
  if [ "$state" = "Registered" ]; then ok "$ns is registered"; else bad "$ns is ${state:-unknown}"; fi
done

echo "== Region $REGION"
for t in managedEnvironments containerApps; do
  locs=$(az provider show -n Microsoft.App \
    --query "resourceTypes[?resourceType=='$t'].locations[]" -o tsv 2>/dev/null)
  if echo "$locs" | tr -d ' ' | tr 'A-Z' 'a-z' | grep -qx "$(echo "$REGION" | tr -d ' ' | tr 'A-Z' 'a-z')"; then
    ok "Microsoft.App/$t is offered in $REGION"
  else
    # Locations are display names ("West Europe"); compare by hand if this fails.
    note "Microsoft.App/$t: $REGION not found in its location list (names are display names, e.g. \"West Europe\")"
  fi
done

echo "== The sandbox group resource type (runs need it)"
# The template uses Microsoft.App/sandboxGroups@2026-07-01.
for t in sandboxGroups sandboxGroups/vnetConnections; do
  vers=$(az provider show -n Microsoft.App \
    --query "resourceTypes[?resourceType=='$t'].apiVersions[]" -o tsv 2>/dev/null)
  if echo "$vers" | grep -qx "2026-07-01"; then
    ok "Microsoft.App/$t has API version 2026-07-01 (all: $(echo $vers))"
  elif [ -n "$vers" ]; then
    note "Microsoft.App/$t exists without 2026-07-01: $(echo $vers); change the module's API version"
  else
    bad "no Microsoft.App/$t in this subscription: no runs"
  fi
done
locs=$(az provider show -n Microsoft.App \
  --query "resourceTypes[?resourceType=='sandboxGroups'].locations[]" -o tsv 2>/dev/null)
if [ -n "$locs" ]; then
  if echo "$locs" | tr -d ' ' | tr 'A-Z' 'a-z' | grep -qx "$(echo "$REGION" | tr -d ' ' | tr 'A-Z' 'a-z')"; then
    ok "sandbox groups are offered in $REGION"
  else
    bad "sandbox groups are not offered in $REGION: no runs"
  fi
  echo "      sandbox group regions: $(echo "$locs" | paste -sd ',' -)"
fi

echo "== Quota (read only)"
if az containerapp env list-usages -h >/dev/null 2>&1; then
  az containerapp env list-usages --location "$REGION" -o table 2>/dev/null \
    || note "could not read Container Apps usages in $REGION"
else
  note "this az version has no 'containerapp env list-usages': check quota in the portal (Container Apps, Quotas)"
fi
az network list-usages --location "$REGION" \
  --query "[?name.value=='VirtualNetworks'].{name:name.localizedValue, used:currentValue, limit:limit}" \
  -o table 2>/dev/null || note "could not read network usages"
az storage account list --query "length(@)" -o tsv 2>/dev/null \
  | xargs -I{} echo "      storage accounts in the subscription: {} (limit per region: 250 by default)"

echo "== Your roles"
# Roles count at the subscription and above (inherited from a management
# group) and on the resource group. Names can be empty for some
# assignments, so the built-in role IDs count too:
#   Owner 8e3af657-a8ff-443c-a75c-2fe8c4bcb635
#   Contributor b24988ac-6180-42a0-ab88-20f7382dd24c
#   User Access Administrator 18d7d88d-d35e-4fb5-a5c3-7773c4a72b9d
#   Role Based Access Control Administrator f58310d9-a9f6-439a-9e8d-f62e7b41a168
ME=$(az ad signed-in-user show --query id -o tsv 2>/dev/null)
if [ -z "$ME" ]; then
  note "could not read your user (a service principal sign-in?): check roles by hand"
else
  scopes="/subscriptions/$SUB_ID"
  if [ -n "$RG" ] && az group show -n "$RG" -o none 2>/dev/null; then
    scopes="$scopes /subscriptions/$SUB_ID/resourceGroups/$RG"
  fi
  roles=""
  for scope in $scopes; do
    roles="$roles
$(az role assignment list --assignee "$ME" --scope "$scope" --include-inherited --include-groups \
      --query "[].[roleDefinitionName, roleDefinitionId]" -o tsv 2>/dev/null)"
  done
  names=$(echo "$roles" | cut -f1 | sed '/^$/d' | sort -u | paste -sd ',' -)
  echo "      your roles (subscription${RG:+ and $RG}, inherited too): ${names:-none found}"
  has() { echo "$roles" | grep -qiE "$1"; }
  owner='(^|[[:space:]])Owner([[:space:]]|$)|8e3af657-a8ff-443c-a75c-2fe8c4bcb635'
  if has "$owner|User Access Administrator|Role Based Access Control Administrator|18d7d88d-d35e-4fb5-a5c3-7773c4a72b9d|f58310d9-a9f6-439a-9e8d-f62e7b41a168"; then
    ok "you can assign roles (the template assigns them)"
  else
    bad "you cannot assign roles: the template needs Owner, User Access Administrator or Role Based Access Control Administrator"
  fi
  if has "$owner|(^|[[:space:]])Contributor([[:space:]]|$)|b24988ac-6180-42a0-ab88-20f7382dd24c"; then
    ok "you can create resources"
  else
    bad "you cannot create resources: the template needs Contributor (or Owner)"
  fi
fi

if [ -n "$RG" ]; then
  echo "== Resource group $RG"
  if az group show -n "$RG" --query location -o tsv >/dev/null 2>&1; then
    ok "$RG exists in $(az group show -n "$RG" --query location -o tsv)"
  else
    bad "$RG does not exist or you cannot read it"
  fi
fi

echo "== Policies that often block this template (read only)"
az policy assignment list --query "[].displayName" -o tsv 2>/dev/null \
  | grep -iE "public network|shared key|private endpoint|allowed locations|allowed resource types" \
  | sed 's/^/      policy: /' || true
echo "      (a policy that denies public network access needs dataPublicNetworkAccess=Disabled and private endpoints, which the template does not make)"

echo
echo "== Summary: $pass pass, $warn warn, $fail fail"
[ "$fail" = 0 ]
