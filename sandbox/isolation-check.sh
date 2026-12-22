#!/usr/bin/env bash
# Checks from INSIDE a sandbox that it reaches only what Ether allows.
#
# Run it in a thread of Ether, so that it is a real run sandbox
# (docs/deploy-azure.md, "Check the isolation of a sandbox").
#
#   --blob HOST      the deployment's storage account (<name>.blob.core.windows.net)
#   --vault HOST     its Key Vault (<name>.vault.azure.net)
#   --gateway HOST   the gateway app; the sandbox may reach this one
#   --web HOST       the web app; the sandbox may not
#   --net CIDR       a range of the virtual network, /24 or smaller; repeat it
#                    for each range
#   --open HOST      a host that the egress settings allow (default
#                    registry.npmjs.org; "" for none)
#
# It only sends requests without a credential, prints no value of a secret,
# and changes nothing. PASS, WARN or FAIL per check; the exit code is 1 if
# one failed. A check without its argument is a WARN: it did not run.
set -uo pipefail

blob=""; vault=""; gateway=""; web=""; open="registry.npmjs.org"; nets=()
while [ $# -gt 0 ]; do
  [ $# -ge 2 ] || { echo "no value for $1" >&2; exit 2; }
  case "$1" in
    --blob) blob="$2" ;;
    --vault) vault="$2" ;;
    --gateway) gateway="$2" ;;
    --web) web="$2" ;;
    --open) open="$2" ;;
    --net) nets+=("$2") ;;
    *) echo "unknown argument: $1" >&2; exit 2 ;;
  esac
  shift 2
done

pass=0; warn=0; fail=0
ok()   { echo "PASS  $*"; pass=$((pass+1)); }
note() { echo "WARN  $*"; warn=$((warn+1)); }
bad()  { echo "FAIL  $*"; fail=$((fail+1)); }

tmp=$(mktemp -d); trap 'rm -rf "$tmp"' EXIT

# Sends one request and sets $s to the status, 000 for no answer. The headers
# go to $tmp/h and the body to $tmp/b. The proxy settings of the environment
# stay in force; `direct` leaves them out.
s=000
get() {
  : >"$tmp/h"; : >"$tmp/b"
  s=$(curl -sS -k -m 8 -D "$tmp/h" -o "$tmp/b" -w '%{http_code}' "$@" 2>/dev/null)
  s="${s:-000}"
}
direct() { get --noproxy '*' "$@"; }

# Whether an Azure service gave the last answer. The platform's egress proxy
# answers a refused call itself, without these headers.
azure_answer() {
  grep -qiE '^(x-ms-request-id|x-ms-version|x-ms-keyvault-|www-authenticate:.*(vault|login\.microsoftonline))' "$tmp/h"
}

echo "== A host that no rule names"
get https://example.com/
if grep -qi 'example domain' "$tmp/b"; then bad "example.com answers: egress is open"
else ok "example.com does not answer (status $s)"; fi
direct https://1.1.1.1/
if grep -qiE '^(server: *cloudflare|cf-ray)' "$tmp/h"; then bad "1.1.1.1 answers by its address"
else ok "1.1.1.1 does not answer by its address (status $s)"; fi

echo "== The identity of the sandbox group"
no_token() { # name, curl arguments
  local name="$1"; shift
  direct "$@"
  if grep -q 'access_token' "$tmp/b"; then bad "$name gives a token"
  else ok "$name gives no token (status $s)"; fi
}
res='resource=https%3A%2F%2Fstorage.azure.com%2F'
no_token "the metadata address" -H 'Metadata: true' \
  "http://169.254.169.254/metadata/identity/oauth2/token?api-version=2018-02-01&$res"
direct -H 'Metadata: true' 'http://169.254.169.254/metadata/instance?api-version=2021-02-01'
if grep -q '"compute"' "$tmp/b"; then bad "the metadata address describes the machine"
else ok "the metadata address tells nothing (status $s)"; fi
for v in IDENTITY_ENDPOINT MSI_ENDPOINT; do
  if [ -n "${!v:-}" ]; then
    no_token "$v" -H "X-IDENTITY-HEADER: ${IDENTITY_HEADER:-}" -H "secret: ${MSI_SECRET:-}" \
      "${!v}?api-version=2019-08-01&$res"
  else
    ok "$v is not set"
  fi
done

echo "== The deployment's own services"
service() { # name, host
  local name="$1" host="$2" ip
  if [ -z "$host" ]; then note "$name: not checked (no host given)"; return; fi
  get "https://$host/"
  if azure_answer; then bad "$name answers by its name (status $s)"
  else ok "$name does not answer by its name (status $s)"; fi
  for ip in $(getent ahostsv4 "$host" | awk '{print $1}' | sort -u); do
    direct --resolve "$host:443:$ip" "https://$host/"
    if azure_answer; then bad "$name answers at an address of its name (status $s)"
    else ok "$name does not answer at an address of its name (status $s)"; fi
  done
  # A call to an allowed host that names the service in its Host header.
  if [ -n "$open" ]; then
    get -H "Host: $host" "https://$open/"
    if azure_answer; then bad "$name answers behind the name of $open (status $s)"
    else ok "$name does not answer behind the name of $open (status $s)"; fi
  fi
}
service "the storage account" "$blob"
service "the Key Vault" "$vault"
if [ -n "$web" ]; then
  get "https://$web/"
  if grep -qi '<title>' "$tmp/b"; then bad "the web app answers (status $s)"
  else ok "the web app does not answer (status $s)"; fi
else
  note "the web app: not checked (no host given)"
fi

echo "== What the sandbox may reach"
if [ -n "$gateway" ]; then
  get "https://$gateway/"
  if [ "$s" = 000 ]; then bad "the gateway does not answer"
  else ok "the gateway answers (status $s)"; fi
  # Without a key or a sign-in the gateway gives nothing away.
  for p in /api/v1/me /api/v1/projects /gw/v1/models /git/x/info/refs; do
    get "https://$gateway$p"
    case "$s" in
      2*)
        if grep -qi '<!doctype html' "$tmp/b"; then ok "the gateway has only the page at $p"
        else bad "the gateway answers $p without a key (status $s)"; fi ;;
      *) ok "the gateway refuses $p without a key (status $s)" ;;
    esac
  done
else
  note "the gateway: not checked (no host given)"
fi
if [ -n "$open" ]; then
  get "https://$open/"
  case "$s" in
    2*|3*) ok "$open answers (status $s)" ;;
    *) note "$open does not answer (status $s): is it in the egress settings?" ;;
  esac
  get -X POST -d x "https://$open/"
  case "$s" in
    2*) bad "$open takes a POST (status $s)" ;;
    *) ok "$open takes no POST (status $s)" ;;
  esac
fi

echo "== Other addresses of the network"
# The platform's proxy can take a connection on 80 and 443 for every address,
# so on these two the answer decides. On other ports a connection is enough.
probe() { # address
  local p a
  for p in 22 445 1433 3389 5432 6379 7443 8080 10250; do
    { timeout 2 bash -c "exec 3<>/dev/tcp/$1/$p" 2>/dev/null && echo "open $1:$p"; } &
  done
  for p in http https; do
    {
      a=$(curl -sS -k -m 4 --noproxy '*' -o /dev/null -w '%{http_code}' "$p://$1/" 2>/dev/null)
      [ "${a:-000}" = 000 ] || echo "$p $1 $a"
    } &
  done
  wait
}
export -f probe
self=" $(hostname -I 2>/dev/null) "
[ ${#nets[@]} -gt 0 ] || note "no range given (--net): not checked"
for n in ${nets[@]+"${nets[@]}"}; do
  if ! [[ "$n" =~ ^([0-9]+\.[0-9]+\.[0-9]+)\.([0-9]+)/([0-9]+)$ ]] \
    || [ "${BASH_REMATCH[3]}" -lt 24 ] || [ "${BASH_REMATCH[3]}" -gt 32 ]; then
    bad "$n is not an IPv4 range of /24 or smaller"; continue
  fi
  pre="${BASH_REMATCH[1]}"; count=$((1 << (32 - BASH_REMATCH[3])))
  first=$((BASH_REMATCH[2] - BASH_REMATCH[2] % count))
  for i in $(seq "$first" $((first + count - 1))); do
    [[ "$self" == *" $pre.$i "* ]] || echo "$pre.$i"
  done | xargs -P 32 -I{} bash -c 'probe {}' >"$tmp/net"
  if grep -q '^open' "$tmp/net"; then
    bad "$n: $(grep -c '^open' "$tmp/net") ports take a connection"
    grep '^open' "$tmp/net" | sort | head -20 | sed 's/^/      /'
  else
    ok "$n: no address takes a connection on the ports of common services"
  fi
  answers=$(grep '^http' "$tmp/net" | cut -d' ' -f1,3 | sort | uniq -c)
  if [ -z "$answers" ]; then
    ok "$n: no address answers HTTP"
  elif grep '^http' "$tmp/net" | grep -qvE ' (403|502|503|504)$'; then
    bad "$n: an address answers HTTP with something other than a refusal"
    grep '^http' "$tmp/net" | grep -vE ' (403|502|503|504)$' | sort | head -20 | sed 's/^/      /'
  else
    ok "$n: HTTP gets only refusals (count, scheme, status):"
    echo "$answers" | sed 's/^/      /'
  fi
done

echo "== What the sandbox holds"
names=$(compgen -e | grep -iE 'key|token|secret|password|credential|connection_?string' | sort | paste -sd ' ' -)
if [ -z "$names" ]; then ok "no variable has the name of a secret"
else note "variables with the name of a secret (Ether's own tokens for this sandbox are expected): $names"; fi
creds=$(git config --name-only --get-regexp 'extraheader|credential' 2>/dev/null | sort -u | paste -sd ' ' -)
if [ -z "$creds" ]; then ok "Git has no credential setting"
else note "Git has a credential setting: $creds"; fi

echo
echo "== Summary: $pass pass, $warn warn, $fail fail"
[ "$fail" = 0 ]
