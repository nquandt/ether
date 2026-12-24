#!/usr/bin/env bash
# Tests agent-id-setup.sh with an `az` and a `curl` of its own: a pretend Entra
# that knows a new object only after some calls. It calls no network, needs no
# sign-in and does not wait.
#
#   bash deploy/azure/agent-id-setup.test.sh
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir "$work/bin"

# The pretend Entra. It writes each call to $FAKE/calls. The first $LATE calls
# of each step hear that Entra does not know the object yet. FAIL is a step
# that always fails with $FAIL_TEXT.
cat > "$work/bin/entra" <<'FAKE_ENTRA'
#!/usr/bin/env bash
set -euo pipefail
method="$1" url="$2" how="$3"
step=""
case "$method $url" in
  *removePassword*) echo "remove" >> "$FAKE/calls"; exit 0 ;;
  "GET "*federatedIdentityCredentials*) step=read-credentials ok='{"value":[]}' ;;
  "POST "*federatedIdentityCredentials*) step=credential ok='{}' ;;
  "POST "*agentIdentityBlueprintPrincipal*) step=principal ok='{"id":"bp-sp"}' ;;
  "GET "*appRoleAssignments*) step=read-roles ok='{"value":[]}' ;;
  "POST "*appRoleAssignments*) step=role ok='{}' ;;
  "POST "*addPassword*) step=password ok='{"keyId":"key-1","secretText":"pretend"}' ;;
  "POST "*microsoft.graph.agentIdentity) step=identity ok='{"id":"ai-1","appId":"ai-app"}' ;;
  "POST "*microsoft.graph.agentUser) step=user ok='{"id":"au-1"}' ;;
  "POST "*oauth2PermissionGrants*) step=grant ok='{}' ;;
  "POST "*/applications/) echo "blueprint" >> "$FAKE/calls"; echo '{"id":"bp-1","appId":"bp-app"}'; exit 0 ;;
  "POST "*/oauth2/v2.0/token) step=token ;;
  "GET "*) echo '{"value":[]}'; exit 0 ;;
  *) echo "no such call: $method $url" >&2; exit 9 ;;
esac
echo "$step" >> "$FAKE/calls"
n=$(($(cat "$FAKE/$step" 2>/dev/null || echo 0) + 1))
echo "$n" > "$FAKE/$step"
if [ "$step" = token ]; then
  # First a secret that is not known, then a token without the permission.
  jwt() { printf 'h.%s.s' "$(printf '%s' "$1" | base64 | tr -d '=\n' | tr '/+' '_-')"; }
  if [ "$n" -le "$LATE" ]; then
    echo '{"error":"invalid_client","error_description":"AADSTS7000215: Invalid client secret provided."}'
  elif [ "$n" -le $((2 * LATE)) ]; then
    printf '{"access_token":"%s"}' "$(jwt '{"roles":[]}')"
  else
    printf '{"access_token":"%s"}' "$(jwt '{"roles":["AgentIdUser.ReadWrite.IdentityParentedBy"]}')"
  fi
  exit 0
fi
fail() {
  # curl gives the answer on stdout, az gives it on stderr.
  if [ "$how" = az ]; then echo "$1" >&2; exit 1; else echo "$1"; exit 22; fi
}
[ "$step" != "${FAIL:-}" ] || fail "$FAIL_TEXT"
[ "$n" -gt "$LATE" ] || fail '{"error":{"code":"Request_ResourceNotFound","message":"Resource does not exist or one of its queried reference-property objects are not present."}}'
echo "$ok"
FAKE_ENTRA

cat > "$work/bin/az" <<'FAKE_AZ'
#!/usr/bin/env bash
set -euo pipefail
case "$*" in
  "account show"*) echo tenant-1 ;;
  "ad signed-in-user"*) echo user-1 ;;
  "ad sp show"*appRoles*) echo role-1 ;;
  "ad sp show"*) echo graph-sp ;;
  "ad sp list"*) echo ado-sp ;;
  rest*)
    while [ $# -gt 0 ]; do
      case "$1" in --method) method="$2" ;; --url) url="$2" ;; esac
      shift
    done
    exec entra "$method" "$url" az ;;
  *) echo "no such az call: $*" >&2; exit 9 ;;
esac
FAKE_AZ

cat > "$work/bin/curl" <<'FAKE_CURL'
#!/usr/bin/env bash
set -euo pipefail
while [ $# -gt 0 ]; do
  case "$1" in -X) method="$2"; shift ;; https://*) url="$1" ;; esac
  shift
done
exec entra "$method" "$url" curl
FAKE_CURL
chmod +x "$work/bin/"*

# run <name> [VAR=value...]: runs the script; $code and $out are the result.
run() {
  name="$1"
  shift
  export FAKE="$work/$name"
  mkdir "$FAKE"
  code=0
  out=$(env PATH="$work/bin:$PATH" WAIT_EVERY=0 LATE=0 GRAPH_TOKEN="" "$@" \
    bash "$here/agent-id-setup.sh" --blueprint-name "Ether test" \
    --identity-principal-id 00000000-0000-0000-0000-000000000001 \
    --user-domain example.com fixer 2>&1) || code=$?
}
wrong() {
  printf 'FAILED %s: %s\n%s\n' "$name" "$1" "$out" >&2
  exit 1
}
calls() { awk -v s="$1" '$0 == s { n++ } END { print n + 0 }' "$FAKE/calls"; }
says() { case "$out" in *"$1"*) ;; *) wrong "it does not say: $1" ;; esac; }
silent() { case "$out" in *"$1"*) wrong "it says: $1" ;; esac; }

run at-once
[ "$code" = 0 ] || wrong "exit $code"
silent "Waiting until"
says "fixer: identity client ID ai-app, agent user au-1 (fixer@example.com)"

# Each step hears "not yet" two times. The token also comes two times without
# the permission.
run late LATE=2
[ "$code" = 0 ] || wrong "exit $code"
for s in credential principal role password identity user grant; do
  [ "$(calls $s)" = 3 ] || wrong "$s: $(calls $s) calls"
done
[ "$(calls token)" = 5 ] || wrong "token: $(calls token) calls"
[ "$(calls blueprint)" = 1 ] || wrong "more than one blueprint"
says "Waiting until Entra knows the agent identity Ether test fixer (at most 300 s)"
says "Entra knows the agent identity Ether test fixer now"
says "Removed the temporary blueprint secret"
silent "pretend"

# An error that is not "not yet": it stops at once.
run refused FAIL=role FAIL_TEXT='{"error":{"code":"Authorization_RequestDenied"}}'
[ "$code" != 0 ] || wrong "it went on"
[ "$(calls role)" = 1 ] || wrong "it asked $(calls role) times"
[ "$(calls password)" = 0 ] || wrong "it made a secret"
says "Authorization_RequestDenied"
silent "Waiting until"

# The limit: a message with the last answer, and the secret goes away.
run limit WAIT_LIMIT=0 FAIL=user FAIL_TEXT='{"error":{"code":"Request_ResourceNotFound"}}'
[ "$code" != 0 ] || wrong "it went on"
says "Entra does not know the agent identity Ether test fixer after 0 s. Wait some minutes and run this script again"
says "Request_ResourceNotFound"
[ "$(calls remove)" = 1 ] || wrong "the temporary secret stays"
[ "$(calls grant)" = 0 ] || wrong "it made a grant"

echo "agent-id-setup.sh: all tests pass"
