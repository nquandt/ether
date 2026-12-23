#!/usr/bin/env bash
# Gives Ether's team agents access to Azure DevOps: each agent acts as its
# Microsoft Entra Agent ID agent user (deploy/azure/agent-id-setup.sh makes
# them), so the seat, the pushes, the pull requests and the audit are the
# agent user's. The deployment's identity (the managed identity) is never
# added to Azure DevOps: it is only the federated credential of the blueprint
# and of the sign-in app.
#
# It CHANGES the organization: run it as an Azure DevOps organization admin
# (Project Collection Administrator), signed in with az login in the tenant
# of the organization. It does, for each agent user:
#
#   1. adds it to the organization as a user with Basic access (Stakeholder
#      has no Code) and to the project's Readers group (read the project, its
#      builds and its branch policies);
#   2. on each repository given: Contribute, Create branch and Contribute to
#      pull requests (never Force push, never Manage permissions).
#
# Basic access is a paid seat, one per agent user: check with whoever owns
# the organization's billing first.
#
#   deploy/azure/ado-grant.sh <org URL> <project> <agent users> <repo> [<repo> ...]
#
#   <org URL>      https://dev.azure.com/<org>
#   <project>      the project's name
#   <agent users>  the agent users' object IDs, comma separated (printed by
#                  agent-id-setup.sh as "agent user <ID>")
#   <repo>         a repository's name in the project
#
# Running it again changes nothing that is already in place.
set -euo pipefail
# Git Bash on Windows would turn "/..." values into Windows paths.
export MSYS_NO_PATHCONV=1

if [ "$#" -lt 4 ]; then
  sed -n '2,30p' "$0" >&2
  exit 2
fi
ORG_URL="${1%/}"
PROJECT="$2"
IFS=',' read -r -a USERS <<<"$3"
shift 3
REPOS=("$@")

case "$ORG_URL" in
  https://dev.azure.com/*) ORG="${ORG_URL#https://dev.azure.com/}" ;;
  *) echo "the organization URL must be https://dev.azure.com/<org>" >&2; exit 2 ;;
esac
case "$ORG" in
  */*|"") echo "the organization URL must be https://dev.azure.com/<org>" >&2; exit 2 ;;
esac

command -v az >/dev/null || { echo "the Azure CLI (az) is not installed" >&2; exit 1; }

# The Azure DevOps resource (the same in every tenant).
ADO=499b84ac-1321-427f-aa17-267ca6975798
# Security namespaces (the same in every organization).
NS_GIT=2e9eb7ed-3c0a-47d4-87c1-0ffdd275fd87
# Git Repositories bits: GenericContribute 4, CreateBranch 16,
# PullRequestContribute 16384.
GIT_ALLOW=$((4 + 16 + 16384))

ado() { az rest --resource "$ADO" --only-show-errors "$@"; }
# Python, for URL encoding and reading JSON.
if command -v python3 >/dev/null && python3 -c '' 2>/dev/null; then PY=python3; else PY=python; fi
py() { "$PY" "$@"; }
urlenc() { py -c 'import sys, urllib.parse; print(urllib.parse.quote(sys.argv[1], safe=""))' "$1"; }

for U in "${USERS[@]}"; do
  case "$U" in
    [0-9a-fA-F]*-*-*-*-*) ;;
    *) echo "an agent user is its object ID (a GUID), not $U" >&2; exit 2 ;;
  esac
done

P_ENC=$(urlenc "$PROJECT")
echo "== The project"
PROJECT_ID=$(ado --method get --url "$ORG_URL/_apis/projects/$P_ENC?api-version=7.1" --query id -o tsv)
echo "$PROJECT: $PROJECT_ID"

REPO_IDS=()
for REPO in "${REPOS[@]}"; do
  R_ENC=$(urlenc "$REPO")
  REPO_IDS+=("$(ado --method get --url "$ORG_URL/$P_ENC/_apis/git/repositories/$R_ENC?api-version=7.1" --query id -o tsv)")
done

for U in "${USERS[@]}"; do
  echo "== The agent user $U (Basic, project Readers)"
  # The user in the organization's graph: made if missing, found if there.
  # Azure DevOps finds an agent user by its user principal name, not by its
  # object ID (an originId gets VS860016, "could not find subject").
  UPN=$(az ad user show --id "$U" --query userPrincipalName -o tsv)
  [ -n "$UPN" ] || { echo "Microsoft Entra has no user $U" >&2; exit 1; }
  SUBJECT=$(ado --method post \
    --url "https://vssps.dev.azure.com/$ORG/_apis/graph/users?api-version=7.1-preview.1" \
    --headers "Content-Type=application/json" --body "{\"principalName\": \"$UPN\"}" \
    --query descriptor -o tsv)
  [ -n "$SUBJECT" ] || { echo "Azure DevOps does not know $U: is the organization connected to this tenant?" >&2; exit 1; }
  echo "subject: $SUBJECT"

  # Basic access and project Readers. An entitlement that is in place
  # already comes back as such, which is fine.
  BODY=$(cat <<JSON
{
  "accessLevel": {"accountLicenseType": "express"},
  "user": {"origin": "aad", "principalName": "$UPN", "subjectKind": "user"},
  "projectEntitlements": [{"group": {"groupType": "projectReader"}, "projectRef": {"id": "$PROJECT_ID"}}]
}
JSON
)
  RESULT=$(ado --method post \
    --url "https://vsaex.dev.azure.com/$ORG/_apis/userentitlements?api-version=7.1" \
    --headers "Content-Type=application/json" --body "$BODY" -o json)
  printf '%s' "$RESULT" | py -c '
import json, sys
r = json.load(sys.stdin).get("operationResult") or {}
if r.get("isSuccess"):
    print("Basic access and project Readers: in place")
else:
    errs = json.dumps(r.get("errors"))
    if "already" in errs.lower():
        print("Basic access and project Readers: there already")
    else:
        sys.exit("the entitlement failed: %s" % errs)
'

  # The identity descriptor that access control entries name.
  IDENTITY=$(ado --method get \
    --url "https://vssps.dev.azure.com/$ORG/_apis/identities?subjectDescriptors=$SUBJECT&api-version=7.1" \
    --query "value[0].descriptor" -o tsv)
  [ -n "$IDENTITY" ] || { echo "no identity for $SUBJECT" >&2; exit 1; }
  # A user's descriptor is "...ClaimsIdentity;<tenant>\<upn>": escape the
  # backslash for the JSON body.
  IDENTITY_JSON=${IDENTITY//\\/\\\\}

  for i in "${!REPOS[@]}"; do
    ACE=$(cat <<JSON
{
  "token": "repoV2/$PROJECT_ID/${REPO_IDS[$i]}",
  "merge": true,
  "accessControlEntries": [{"descriptor": "$IDENTITY_JSON", "allow": $GIT_ALLOW, "deny": 0}]
}
JSON
)
    ado --method post --url "$ORG_URL/_apis/accesscontrolentries/$NS_GIT?api-version=7.1" \
      --headers "Content-Type=application/json" --body "$ACE" --output none
    echo "${REPOS[$i]} (${REPO_IDS[$i]}): Contribute, Create branch, Contribute to pull requests"
  done
done

echo "Done. Next: in Ether, Settings, Shared Git, Azure DevOps, Microsoft Entra; then each agent's Agent ID on its page."
