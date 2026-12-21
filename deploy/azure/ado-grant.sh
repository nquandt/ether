#!/usr/bin/env bash
# Gives an Ether node's managed identity access to Azure DevOps, so that
# agents clone, push and open pull requests as that identity (no token).
#
# It CHANGES the organization: run it as an Azure DevOps organization admin
# (Project Collection Administrator), signed in with az login in the tenant
# of the organization. It does, for the identity:
#
#   1. adds it to the organization as a service principal with Basic access
#      (Stakeholder has no Code) and to the project's Readers group (read the
#      project, its builds and its branch policies);
#   2. on each repository given: Contribute, Create branch and Contribute to
#      pull requests (never Force push, never Manage permissions).
#
# Basic access is a paid seat: check with whoever owns the organization's
# billing first.
#
#   deploy/azure/ado-grant.sh <org URL> <project> <principal ID> <repo> [<repo> ...]
#
#   <org URL>       https://dev.azure.com/<org>
#   <project>       the project's name
#   <principal ID>  the identity's object (principal) ID: the deployment's
#                   output nodeIdentityPrincipalId, or
#                   az identity show -g <resource-group> -n <name> --query principalId -o tsv
#   <repo>          a repository's name in the project
#
# Running it again changes nothing that is already in place.
set -euo pipefail
# Git Bash on Windows would turn "/..." values into Windows paths.
export MSYS_NO_PATHCONV=1

if [ "$#" -lt 4 ]; then
  sed -n '2,25p' "$0" >&2
  exit 2
fi
ORG_URL="${1%/}"
PROJECT="$2"
PRINCIPAL="$3"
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

P_ENC=$(urlenc "$PROJECT")
echo "== The project"
PROJECT_ID=$(ado --method get --url "$ORG_URL/_apis/projects/$P_ENC?api-version=7.1" --query id -o tsv)
echo "$PROJECT: $PROJECT_ID"

echo "== The service principal (Basic, project Readers)"
BODY=$(cat <<JSON
{
  "accessLevel": {"accountLicenseType": "express"},
  "servicePrincipal": {"origin": "aad", "originId": "$PRINCIPAL", "subjectKind": "servicePrincipal"},
  "projectEntitlements": [{"group": {"groupType": "projectReader"}, "projectRef": {"id": "$PROJECT_ID"}}]
}
JSON
)
RESULT=$(ado --method post \
  --url "https://vsaex.dev.azure.com/$ORG/_apis/serviceprincipalentitlements?api-version=7.1-preview.1" \
  --headers "Content-Type=application/json" --body "$BODY" -o json)
# The graph subject of the service principal, or the errors.
SUBJECT=$(printf '%s' "$RESULT" | py -c '
import json, sys
r = json.load(sys.stdin).get("operationResult") or {}
if not r.get("isSuccess"):
    sys.exit("adding the service principal failed: %s" % json.dumps(r.get("errors")))
print(r["result"]["servicePrincipal"]["descriptor"])
')
echo "subject: $SUBJECT"

# The identity descriptor that access control entries name.
IDENTITY=$(ado --method get \
  --url "https://vssps.dev.azure.com/$ORG/_apis/identities?subjectDescriptors=$SUBJECT&api-version=7.1" \
  --query "value[0].descriptor" -o tsv)
[ -n "$IDENTITY" ] || { echo "no identity for $SUBJECT" >&2; exit 1; }

echo "== The repositories"
for REPO in "${REPOS[@]}"; do
  R_ENC=$(urlenc "$REPO")
  REPO_ID=$(ado --method get --url "$ORG_URL/$P_ENC/_apis/git/repositories/$R_ENC?api-version=7.1" --query id -o tsv)
  ACE=$(cat <<JSON
{
  "token": "repoV2/$PROJECT_ID/$REPO_ID",
  "merge": true,
  "accessControlEntries": [{"descriptor": "$IDENTITY", "allow": $GIT_ALLOW, "deny": 0}]
}
JSON
)
  ado --method post --url "$ORG_URL/_apis/accesscontrolentries/$NS_GIT?api-version=7.1" \
    --headers "Content-Type=application/json" --body "$ACE" --output none
  echo "$REPO ($REPO_ID): Contribute, Create branch, Contribute to pull requests"
done

echo "Done. Next: in Ether, Settings, Git, Azure DevOps, Managed identity."
