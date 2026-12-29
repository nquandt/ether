#!/usr/bin/env bash
# Tests changes.sh with lists of changed files. It needs Cargo and jq, and
# neither the history of Git nor the network. CI runs it in the job changes.
set -euo pipefail
cd "$(dirname "$0")/../.."
bad=0

# select_for <files> [<diff of the files with a version>]
select_for() {
  CHANGES_FILES="$1" CHANGES_DIFF="${2:-}" bash .github/scripts/changes.sh
}

fail() {
  echo "FAILED: $1"
  bad=1
}

# check <name> <files> <diff> <line that must be there>...
check() {
  local name=$1 files=$2 diff=$3 out line
  shift 3
  out=$(select_for "$files" "$diff")
  printf '%s\n' "$name: $(grep -v '^os=' <<< "$out" | tr '\n' ' ')"
  for line in "$@"; do
    grep -qxF -- "$line" <<< "$out" || fail "$name: no line '$line'"
  done
  grep -qxF 'os=["ubuntu-latest"]' <<< "$out" || fail "$name: more than Linux"
}

# diff_of <file> <changed line>...
diff_of() {
  printf 'diff --git a/%s b/%s\n--- a/%s\n+++ b/%s\n@@ -1 +1 @@\n' "$1" "$1" "$1" "$1"
  shift
  printf '%s\n' "$@"
}
version=('-version = "0.1.1"' '+version = "0.1.2"')
all=(rust=true crates=--workspace end_to_end=true)
none=(rust=false crates= end_to_end=false)

check "an adapter" crates/ether-git/src/hosts.rs "" \
  rust=true "crates=-p ether -p ether-git" end_to_end=true web=false os_crates=false
check "ether-core" crates/ether-core/src/lib.rs "" rust=true "crates=-p ether -p ether-core"
check "the node" crates/ether/src/node.rs "" rust=true "crates=-p ether" end_to_end=true
check "a crate for one OS" crates/ether-release/src/lib.rs "" \
  "crates=-p ether -p ether-release -p ether-supervisor" os_crates=true
check "a crate and docs" $'docs/guide/README.md\ncrates/ether-git/src/hosts.rs' "" \
  "crates=-p ether -p ether-git"
check "an embed in a crate" crates/ether/src/runner_protocol.rs "" \
  "crates=-p ether -p ether-client -p ether-sandbox"
check "docs only" $'docs/architecture.md\nREADME.md' "" "${none[@]}" web=false
check "web only" web/src/router.tsx "" "${none[@]}" web=true
check "deploy only" deploy/azure/main.bicep "" "${none[@]}" web=false
check "a proof of the sandbox" sandbox/proof/step.ts "" "${none[@]}" web=false
check "no file" "" "" "${none[@]}" web=false
check "a new dependency" Cargo.lock \
  "$(diff_of Cargo.lock "${version[@]}" '-checksum = "aa"' '+checksum = "bb"')" "${all[@]}"
check "a version only" Cargo.lock "$(diff_of Cargo.lock "${version[@]}")" "${none[@]}" web=false
check "a release" $'Cargo.toml\nCargo.lock\nweb/openapi.json' \
  "$(diff_of Cargo.toml "${version[@]}"; diff_of Cargo.lock "${version[@]}"
    diff_of web/openapi.json '-    "version": "0.1.1"' '+    "version": "0.1.2"')" "${none[@]}" web=true
check "a version and a crate" $'Cargo.lock\ncrates/ether/src/node.rs' \
  "$(diff_of Cargo.lock "${version[@]}")" "crates=-p ether"
check "a crate's Cargo.toml" crates/ether-git/Cargo.toml \
  "$(diff_of crates/ether-git/Cargo.toml '+[features]')" "crates=-p ether -p ether-git"
check "the toolchain" rust-toolchain.toml "" "${all[@]}"
check "the settings of Cargo" .cargo/config.toml "" "${all[@]}"
check "a workflow" .github/workflows/ci.yml "" "${all[@]}" web=true
check "a script" scripts/clean-env.sh "" "${all[@]}"
check "a hidden input of the web app" web/openapi.json "" "${all[@]}" web=true
check "a hidden input of deploy" deploy/server/Dockerfile "" "${all[@]}"
check "the runner" runner/test/fake-pi.ts "" "${all[@]}"
check "a new folder" new-folder/file.txt "" "${all[@]}" web=true
check "a crate that is gone" crates/ether-gone/src/lib.rs "" "${all[@]}"

# No base: everything, on every OS.
out=$(env -u CHANGES_FILES bash .github/scripts/changes.sh "")
for line in "${all[@]}" web=true os_crates=false 'os=["ubuntu-latest","windows-latest","macos-latest"]'; do
  grep -qxF -- "$line" <<< "$out" || fail "no base: no line '$line'"
done

# Each crate, with its dependents found in a second way: one by one, upwards.
metadata=$(cargo metadata --locked --no-deps --format-version 1)
while read -r crate folder; do
  got=$(select_for "$folder/src/lib.rs" | sed -n 's/^crates=//p')
  want=$(jq -r --arg crate "$crate" '
    .packages as $all
    | def up: . as $n | $n, ($all[] | select(.name != $n and any(.dependencies[]; .path and .name == $n)) | .name | up);
    [$crate | up] | unique | map("-p " + .) | join(" ")' <<< "$metadata")
  [ "$got" = "$want" ] || fail "$crate: '$got', not '$want'"
done < <(jq -r '(.workspace_root + "/") as $r | .packages[]
  | "\(.name) \(.manifest_path | ltrimstr($r) | rtrimstr("/Cargo.toml"))"' <<< "$metadata")

# Each file outside its crate that a crate embeds is in the list `hidden`.
hidden=$(sed -n "/^hidden='/,/^'/p" .github/scripts/changes.sh | awk 'NF > 1 { print $1 }')
embeds=0
while IFS=: read -r file path; do
  path=${path#*\"}
  target=$(realpath -m --relative-to=. "$(dirname "$file")/${path%\"}")
  crate=$(cut -d/ -f1,2 <<< "$file")
  case $target in "$crate"/*) continue ;; esac
  embeds=$((embeds + 1))
  found=no
  while read -r pattern; do
    # shellcheck disable=SC2053
    if [[ $target == $pattern ]]; then found=yes; fi
  done <<< "$hidden"
  [ "$found" = yes ] || fail "$file embeds $target: add it to 'hidden' in changes.sh"
done < <(grep -rzoE --include='*.rs' 'include(_str|_bytes)?!\(\s*"[^"]+"' crates | tr -d '\n' | tr '\0' '\n')
[ "$embeds" -gt 0 ] || fail "no embedded file found: the search is broken"
echo "$embeds embedded files outside their crates"

if [ "$bad" = 0 ]; then echo "all good"; fi
exit "$bad"
