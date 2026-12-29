#!/usr/bin/env bash
# Tests changes.sh with lists of changed files. It needs Cargo and jq, and
# neither the history of Git nor the network. CI runs it in the job changes.
set -euo pipefail
cd "$(dirname "$0")/../.."
bad=0

# select_for <files> [<diff of the files of a release>]
select_for() {
  CHANGES_FILES="$1" CHANGES_DIFF="${2:-}" bash .github/scripts/changes.sh
}

fail() {
  echo "FAILED: $1"
  bad=1
}

has_crate() {
  [[ "$(sed -n 's/^crates=//p' <<< "$1") " == *"-p $2 "* ]]
}

# check <name> <files> <diff> <what must be there>...
# `+ether` and `-ether`: the crate is, or is not, in the selection. The full
# lists are not here, so that a new crate needs no change. Else: a whole line.
check() {
  local name=$1 files=$2 diff=$3 out line
  shift 3
  out=$(select_for "$files" "$diff")
  printf '%s\n' "$name: $(grep -v '^os=' <<< "$out" | tr '\n' ' ')"
  for line in "$@"; do
    case $line in
      +*) has_crate "$out" "${line#+}" || fail "$name: without ${line#+}" ;;
      -*) if has_crate "$out" "${line#-}"; then fail "$name: with ${line#-}"; fi ;;
      *) grep -qxF -- "$line" <<< "$out" || fail "$name: no line '$line'" ;;
    esac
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
api_version=('-    "version": "0.1.1"' '+    "version": "0.1.2"')
release=$'Cargo.toml\nCargo.lock\nweb/openapi.json'
root_and_lock=$(diff_of Cargo.toml "${version[@]}"; diff_of Cargo.lock "${version[@]}")
all=(rust=true crates=--workspace end_to_end=true)
none=(rust=false crates= end_to_end=false)

check "an adapter" crates/ether-git/src/hosts.rs "" \
  rust=true +ether-git +ether -ether-core -ether-bucket end_to_end=true web=false os_crates=false
check "ether-core" crates/ether-core/src/lib.rs "" +ether-core +ether -ether-git
check "the node" crates/ether/src/node.rs "" +ether -ether-git end_to_end=true
check "a crate for one OS" crates/ether-release/src/lib.rs "" \
  +ether-release +ether-supervisor +ether -ether-git os_crates=true
check "a crate and docs" $'docs/guide/README.md\ncrates/ether-git/src/hosts.rs' "" \
  +ether-git +ether -ether-core
check "an embed in a crate" crates/ether/src/runner_protocol.rs "" +ether +ether-sandbox -ether-git
check "docs only" $'docs/architecture.md\nREADME.md' "" "${none[@]}" web=false
check "web only" web/src/router.tsx "" "${none[@]}" web=true
check "deploy only" deploy/azure/main.bicep "" "${none[@]}" web=false
check "a proof of the sandbox" sandbox/proof/step.ts "" "${none[@]}" web=false
check "no file" "" "" "${none[@]}" web=false
check "a new dependency" Cargo.lock \
  "$(diff_of Cargo.lock "${version[@]}" '-checksum = "aa"' '+checksum = "bb"')" "${all[@]}"
check "a release" "$release" \
  "$root_and_lock"$'\n'"$(diff_of web/openapi.json "${api_version[@]}")" "${none[@]}" web=true
check "a release and a crate" "$release"$'\ncrates/ether/src/node.rs' \
  "$root_and_lock"$'\n'"$(diff_of web/openapi.json "${api_version[@]}")" +ether -ether-git
check "a release with one other version" "$release" \
  "$root_and_lock"$'\n'"$(diff_of web/openapi.json '-    "version": "0.1.1"' '+    "version": "0.1.3"')" "${all[@]}"
check "a release with a dependency" "$release" \
  "$root_and_lock"$'\n+checksum = "bb"\n'"$(diff_of web/openapi.json "${api_version[@]}")" "${all[@]}"
check "the version of Cargo.toml alone" Cargo.toml "$(diff_of Cargo.toml "${version[@]}")" "${all[@]}"
check "the version of Cargo.lock alone" Cargo.lock "$(diff_of Cargo.lock "${version[@]}")" "${all[@]}"
check "the version of the API alone" web/openapi.json \
  "$(diff_of web/openapi.json "${api_version[@]}")" "${all[@]}"
check "a version in a crate's Cargo.toml" crates/ether-git/Cargo.toml \
  "$(diff_of crates/ether-git/Cargo.toml "${version[@]}")" +ether-git +ether -ether-core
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

# Each file outside its crate that a crate embeds, or takes as a module, is in
# the list `hidden`. The path must be plain text, or this test cannot follow it.
hidden=$(sed -n "/^hidden='/,/^'/p" .github/scripts/changes.sh | awk 'NF > 0 && !/=/ && $1 != "\047" { print $1 }')
embeds=0
while IFS= read -r -d '' match; do
  file=${match%%:*}
  code=${match#*:}
  if [[ $code != *\"* ]]; then
    fail "$file: the path in '$(tr -s '[:space:]' ' ' <<< "$code")' is not plain text"
    continue
  fi
  path=${code#*\"}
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
done < <(grep -rzoP --include='*.rs' \
  '\binclude(_str|_bytes)?!\s*[(\[{]\s*("[^"]+"|[^"\s\\])|\bpath\s*=\s*"[^"]*\.\./[^"]*"(?=\s*[,)\]])' crates)
[ "$embeds" -gt 0 ] || fail "no embedded file found: the search is broken"
echo "$embeds embedded files outside their crates"

if [ "$bad" = 0 ]; then echo "all good"; fi
exit "$bad"
