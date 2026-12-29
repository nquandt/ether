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

has_group() {
  [[ " $(sed -n 's/^e2e=//p' <<< "$1") " == *" $2 "* ]]
}

# check <name> <files> <diff> <what must be there>...
# `+ether` and `-ether`: the crate is, or is not, in the selection. The full
# lists are not here, so that a new crate needs no change. `+owner::` and
# `-owner::`: the same for a group of end-to-end tests. Else: a whole line.
check() {
  local name=$1 files=$2 diff=$3 out line
  shift 3
  out=$(select_for "$files" "$diff")
  line=$(grep -v '^os=' <<< "$out" | tr '\n' ' ')
  printf '%s\n' "$name: ${line/"$every_group"/<every group>}"
  for line in "$@"; do
    case $line in
      +*::) has_group "$out" "${line#+}" || fail "$name: without ${line#+}" ;;
      -*::) if has_group "$out" "${line#-}"; then fail "$name: with ${line#-}"; fi ;;
      +*) has_crate "$out" "${line#+}" || fail "$name: without ${line#+}" ;;
      -*) if has_crate "$out" "${line#-}"; then fail "$name: with ${line#-}"; fi ;;
      *) grep -qxF -- "$line" <<< "$out" || fail "$name: no line '$line'" ;;
    esac
  done
  grep -qxF 'os=["ubuntu-latest"]' <<< "$out" || fail "$name: more than Linux"
  # The job `end-to-end` runs these tests on a pull request, so `rust` does not.
  if sed -n 's/^tests=//p' <<< "$out" | grep -qE -- '-p ether-e2e|--workspace$'; then
    fail "$name: ether-e2e runs twice"
  fi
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
groups=crates/ether-e2e/groups.txt
every_group=$(awk '!/^ *(#|$)/ && $1 !~ /^(all|none)$/ { printf "%s%s::", s, $1; s = " " }' "$groups")
all=(rust=true crates=--workspace end_to_end=true "e2e=$every_group")
none=(rust=false crates= tests= e2e= end_to_end=false)

check "an adapter" crates/ether-git/src/hosts.rs "" \
  rust=true +ether-git +ether +ether-e2e -ether-core -ether-bucket end_to_end=true web=false os_crates=false \
  +githost:: +runpath:: -cluster:: -storage:: -sandbox_group::
check "a crate that no group needs" crates/ether-speech/src/lib.rs "" \
  +ether-speech +ether +ether-e2e e2e= end_to_end=false
check "ether-core" crates/ether-core/src/lib.rs "" +ether-core +ether -ether-git "e2e=$every_group"
check "the node" crates/ether/src/node.rs "" +ether -ether-git end_to_end=true "e2e=$every_group"
check "an end-to-end test" crates/ether-e2e/tests/owner.rs "" \
  rust=true crates="-p ether-e2e" tests= "e2e=$every_group" end_to_end=true
check "two crates, one with groups" $'crates/ether-speech/src/lib.rs\ncrates/ether-client/src/lib.rs' "" \
  +local_session:: -cluster::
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
for line in "${all[@]}" tests=--workspace web=true os_crates=false 'os=["ubuntu-latest","windows-latest","macos-latest"]'; do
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

# The list of the groups: each name is a real one, no test file is missing, and
# each group with a step of its own in the job `end-to-end` runs only there.
crate_names=$(jq -r '.packages[].name' <<< "$metadata")
while read -r group crates; do
  case $group in
    all | none) ;;
    local_session) grep -qx "mod $group;" crates/ether/tests/it.rs || fail "$groups: no group $group" ;;
    *) grep -qx "mod $group;" crates/ether-e2e/tests/e2e.rs || fail "$groups: no group $group" ;;
  esac
  for crate in $crates; do
    grep -qxF -- "$crate" <<< "$crate_names" || fail "$groups: no crate $crate"
  done
done < <(grep -vE '^ *(#|$)' "$groups")
# A new crate has to say which groups it needs, or that it needs none.
while read -r crate; do
  in_lines=$(awk -v c="$crate" '
    /^ *(#|$)/ { next }
    { for (i = 2; i <= NF; i++) if ($i == c) print ($1 == "none" ? "none" : "group") }
  ' "$groups" | sort -u | tr '\n' ' ')
  case $in_lines in
    "") fail "$groups: without the crate $crate: add it to 'all', to the groups that prove it, or to 'none'" ;;
    "group none ") fail "$groups: $crate is in 'none' and also in a group" ;;
  esac
done <<< "$crate_names"
while read -r group; do
  grep -qE "^$group( |\$)" "$groups" || fail "$groups: without the group $group"
done < <(sed -n 's/^mod \(.*\);/\1/p' crates/ether-e2e/tests/e2e.rs)
ci=.github/workflows/ci.yml
skipped=$(grep -oE -- '--skip [a-z_]+::' "$ci" | cut -d' ' -f2 | sort)
own_step=$(grep -oE 'cargo test --locked \$(E2E|IT) [a-z_]+::' "$ci" | awk '{ print $NF }' | sort)
[ -n "$skipped" ] && [ "$skipped" = "$own_step" ] ||
  fail "$ci: the groups with a step of their own are not the ones that the first step skips"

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
