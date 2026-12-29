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

metadata=$(cargo metadata --locked --no-deps --format-version 1)
# targets_of -p <crate>...: the arguments of Cargo for each program with tests.
targets_of() {
  jq -r --arg crates "$*" '.packages[] | select(.name | IN($crates | split(" ")[])) | .targets[]
    | if .kind == ["lib"] then "--lib" else "--\(.kind[0]) \(.name)" end' <<< "$metadata"
}

# The test that compares web/openapi.json with the code.
api_file_test=api::the_api_file_of_the_web_app_is_current
grep -q "^fn ${api_file_test#api::}()" crates/ether/tests/api.rs || fail "crates/ether/tests/api.rs: no test $api_file_test"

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
  # With only the wiring, CI names the test programs: none may be missing.
  if grep -q '^wiring=.' <<< "$out"; then
    while read -r line; do
      [[ " $(sed -n 's/^targets=//p' <<< "$out") " == *" $line "* ]] || fail "$name: does not run $line"
    done < <(targets_of $(sed -n 's/^tests=//p' <<< "$out"))
  fi
  # `ether` is tested one time: all of it, or only the wiring.
  local all_of_it=no part=no
  if sed -n 's/^tests=//p' <<< "$out" | grep -qE -- '-p ether( |$)|--workspace'; then all_of_it=yes; fi
  if grep -q '^wiring=.' <<< "$out"; then part=yes; fi
  if has_crate "$out" ether || grep -qxF crates=--workspace <<< "$out"; then
    [ "$all_of_it" != "$part" ] || fail "$name: all of ether: $all_of_it, only the wiring: $part"
  elif [ "$all_of_it$part" != nono ] && ! grep -qxF "wiring=$api_file_test" <<< "$out"; then
    fail "$name: ether is tested, and nothing needs it"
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
all=(rust=true crates=--workspace wiring= end_to_end=true "e2e=$every_group")
none=(rust=false crates= tests= wiring= e2e= end_to_end=false)

check "an adapter" crates/ether-git/src/hosts.rs "" \
  rust=true +ether-git +ether +ether-e2e -ether-core -ether-bucket end_to_end=true web=false os_crates=false \
  +githost:: +runpath:: -cluster:: -storage:: -sandbox_group::
check "a crate that no group needs" crates/ether-speech/src/lib.rs "" \
  +ether-speech +ether +ether-e2e e2e= end_to_end=false
check "ether-core" crates/ether-core/src/lib.rs "" +ether-core +ether -ether-git "e2e=$every_group"
check "the node" crates/ether/src/node.rs "" +ether -ether-git end_to_end=true "e2e=$every_group"
# A test file runs its own group, and the groups that use it.
e2e_only=(rust=true crates="-p ether-e2e" tests= wiring= end_to_end=true)
check "an end-to-end test" crates/ether-e2e/tests/owner.rs "" "${e2e_only[@]}" e2e=owner::
check "a part of an end-to-end test" crates/ether-e2e/tests/slots.rs "" "${e2e_only[@]}" e2e=owner::
check "a part with the name of a different one" crates/ether-e2e/tests/local_helpers.rs "" "${e2e_only[@]}" e2e=local_session::
check "an end-to-end test that others use" crates/ether-e2e/tests/import.rs "" "${e2e_only[@]}" \
  +import:: +files:: +tools:: +work:: -owner::
check "two end-to-end tests" $'crates/ether-e2e/tests/owner.rs\ncrates/ether-e2e/tests/local.rs' "" \
  "${e2e_only[@]}" "e2e=owner:: local::"
check "the root of the end-to-end tests" crates/ether-e2e/tests/e2e.rs "" "${e2e_only[@]}" "e2e=$every_group"
check "an end-to-end file that no group uses" crates/ether-e2e/tests/new_helper.rs "" "${e2e_only[@]}" "e2e=$every_group"
check "the Cargo.toml of the end-to-end tests" crates/ether-e2e/Cargo.toml "" "${e2e_only[@]}" "e2e=$every_group"
check "what the end-to-end tests use" crates/ether-nodekit/src/lib.rs "" +ether-nodekit +ether +ether-e2e "e2e=$every_group"
check "the lists of the tests" $'crates/ether-e2e/groups.txt\ncrates/ether/tests/wiring.txt' "" "${none[@]}"
# Other tests: nobody compiles them but their crate.
check "a test of a crate" crates/ether-http/tests/gate.rs "" crates="-p ether-http" "tests=-p ether-http" wiring= e2e=
check "a test of the node" crates/ether/tests/gate.rs "" crates="-p ether" "tests=-p ether" wiring= e2e= end_to_end=false
check "a test of a crate and its code" $'crates/ether-http/tests/gate.rs\ncrates/ether-http/src/lib.rs' "" \
  +ether-http +ether +ether-dictation "e2e=$every_group"
check "a slice and a test of the node" $'crates/ether-dictation/src/api.rs\ncrates/ether/tests/gate.rs' "" \
  +ether-dictation wiring= e2e=dictation::
check "a slice and a test of a crate" $'crates/ether-dictation/src/api.rs\ncrates/ether-http/tests/gate.rs' "" \
  +ether-http +ether e2e=dictation::
check "two crates, one with groups" $'crates/ether-speech/src/lib.rs\ncrates/ether-client/src/lib.rs' "" \
  +local_session:: +get:: -cluster:: -updates::
# Only slices: their tests, and the wiring of `ether`.
wiring_file=crates/ether/tests/wiring.txt
wiring_modules=$(awk '!/^ *(#|$)/ { print $1 }' "$wiring_file")
wiring=wiring=$(sed 's/$/::/' <<< "$wiring_modules" | tr '\n' ' ' | sed 's/ $//')
slices=$(sed -n 's/^slice  *//p' .github/scripts/crate-boundary.sh)
slice_tests="tests=-p ether-dictation"
check "only a slice" crates/ether-dictation/src/api.rs "" \
  +ether-dictation +ether +ether-e2e -ether-http "$slice_tests" "$wiring" "e2e=dictation::" end_to_end=true
# The settings of a node have a type of this slice.
check "a slice with settings" crates/ether-operations/src/lib.rs "" \
  +ether-operations +ether-config +ether-install +ether -ether-dictation "$wiring" "e2e=storage:: updates:: certs:: system:: reach::" \
  "targets=--lib --test it --test reach"
check "the settings" crates/ether-config/src/config.rs "" +ether-config +ether -ether-models wiring= "e2e=$every_group"
check "a slice and the settings" $'crates/ether-operations/src/api.rs\ncrates/ether-config/src/config.rs' "" +ether wiring=
check "a slice and docs" $'crates/ether-dictation/src/api.rs\ndocs/architecture.md' "" "$slice_tests" "$wiring"
check "a slice and an end-to-end test" $'crates/ether-dictation/src/api.rs\ncrates/ether-e2e/tests/dictation.rs' "" \
  "$slice_tests" "$wiring" e2e=dictation::
check "a slice and a different end-to-end test" $'crates/ether-dictation/src/api.rs\ncrates/ether-e2e/tests/owner.rs' "" \
  "$slice_tests" "$wiring" "e2e=owner:: dictation::"
check "the Cargo.toml of a slice, with the same Cargo.lock" crates/ether-dictation/Cargo.toml "" "$slice_tests" "$wiring"
check "a slice with a new dependency" $'crates/ether-dictation/Cargo.toml\nCargo.lock' \
  "$(diff_of Cargo.lock '+ "bzip2",')" "${all[@]}"
# The wiring tests have the test of the API file: it is in the module `api`.
check "a slice with a new API" $'crates/ether-dictation/src/api.rs\nweb/openapi.json' "" \
  +ether-dictation +ether -ether-http "$slice_tests" "$wiring" e2e=dictation:: web=true
check "the API file" web/openapi.json "" rust=false crates= tests= "wiring=$api_file_test" e2e= end_to_end=false web=true
check "the API file and a test of a crate" $'web/openapi.json\ncrates/ether-http/tests/gate.rs' "" \
  crates="-p ether-http" "tests=-p ether-http" "wiring=$api_file_test" web=true
check "the node with a new API" $'crates/ether/src/api.rs\nweb/openapi.json' "" "tests=-p ether" wiring= "e2e=$every_group" web=true
check "a base crate with a new API" $'crates/ether-api/src/lib.rs\nweb/openapi.json' "" +ether-api +ether wiring= "e2e=$every_group" web=true
check "the API file and the toolchain" $'web/openapi.json\nrust-toolchain.toml' "" "${all[@]}" web=true
check "a slice and the node" $'crates/ether-dictation/src/api.rs\ncrates/ether/src/node.rs' "" +ether wiring=
check "a slice and a base crate" $'crates/ether-dictation/src/api.rs\ncrates/ether-http/src/lib.rs' "" +ether wiring=
check "a slice and an adapter" $'crates/ether-dictation/src/api.rs\ncrates/ether-speech/src/lib.rs' "" +ether wiring=
check "a slice and what the tests of the node use" \
  $'crates/ether-dictation/src/api.rs\ncrates/ether-testkit/src/lib.rs' "" +ether wiring=
check "a crate for one OS" crates/ether-release/src/lib.rs "" \
  +ether-release +ether-supervisor +ether -ether-git os_crates=true
check "a crate and docs" $'docs/guide/README.md\ncrates/ether-git/src/hosts.rs' "" \
  +ether-git +ether -ether-core
check "an embed in a crate" crates/ether-runner-protocol/src/schema.rs "" +ether +ether-sandbox -ether-git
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
  "$(diff_of web/openapi.json "${api_version[@]}")" rust=false "wiring=$api_file_test" e2e= web=true
check "a version in a crate's Cargo.toml" crates/ether-git/Cargo.toml \
  "$(diff_of crates/ether-git/Cargo.toml "${version[@]}")" +ether-git +ether -ether-core
check "the toolchain" rust-toolchain.toml "" "${all[@]}"
check "the rules of Clippy" clippy.toml "" "${all[@]}" web=false
check "the settings of Cargo" .cargo/config.toml "" "${all[@]}"
check "a workflow" .github/workflows/ci.yml "" "${all[@]}" web=true
check "a script" scripts/clean-env.sh "" "${all[@]}"
check "a hidden input of deploy" deploy/server/Dockerfile "" "${all[@]}"
check "the runner" runner/test/fake-pi.ts "" "${all[@]}"
check "a new folder" new-folder/file.txt "" "${all[@]}" web=true
check "a crate that is gone" crates/ether-gone/src/lib.rs "" "${all[@]}"

# No base: everything, on every OS.
out=$(env -u CHANGES_FILES bash .github/scripts/changes.sh "")
for line in "${all[@]}" tests=--workspace web=true os_crates=false 'os=["ubuntu-latest","windows-latest","macos-latest"]'; do
  grep -qxF -- "$line" <<< "$out" || fail "no base: no line '$line'"
done

# Each crate, with its dependents found in a second way: one by one, upwards. A
# crate that needs one only for its tests is the last step of a way.
while read -r crate folder; do
  got=$(select_for "$folder/src/lib.rs" | sed -n 's/^crates=//p')
  want=$(jq -r --arg crate "$crate" '
    .packages as $all
    # The way up from the crate. It never visits a crate two times: a crate and
    # the testkit of its tests can depend on each other.
    | def up: . as $way | $way[-1] as $n | $n, ($all[]
        | . as $user | [.dependencies[] | select(.path and .name == $n) | .kind] | select(. != [])
        | if all(.[]; . == "dev") then $user.name
          else $user.name | select(IN($way[]) | not) | . as $next | $way + [$next] | up end);
    [[$crate] | up] | unique | map("-p " + .) | join(" ")' <<< "$metadata")
  [ "$got" = "$want" ] || fail "$crate: '$got', not '$want'"
done < <(jq -r '(.workspace_root + "/") as $r | .packages[]
  | "\(.name) \(.manifest_path | ltrimstr($r) | rtrimstr("/Cargo.toml"))"' <<< "$metadata")

# The list of the groups: each name is a real one, no test file is missing, and
# each group with a step of its own in the job `end-to-end` runs only there.
crate_names=$(jq -r '.packages[].name' <<< "$metadata")
while read -r group crates; do
  case $group in
    all | none) ;;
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

# The wiring of `ether`: each module is a real one, and a pull request that
# changes only slices skips no test of `ether` that is about a slice.
[ -n "$wiring_modules" ] || fail "$wiring_file: no module"
while read -r module; do
  grep -qx "mod $module;" crates/ether/tests/it.rs || fail "$wiring_file: no module $module in it.rs"
done <<< "$wiring_modules"
[ -n "$slices" ] || fail "crate-boundary.sh: no line 'slice'"
for slice in $slices; do
  grep -qxF -- "$slice" <<< "$crate_names" || fail "crate-boundary.sh: no crate $slice"
  out=$(select_for "crates/$slice/src/lib.rs")
  grep -qxF -- "$wiring" <<< "$out" || fail "$slice: a change of it does not run only the wiring of ether"
  item=${slice//-/_}
  while IFS= read -r file; do
    module=$(basename "$file" .rs)
    grep -qxF -- "$module" <<< "$wiring_modules" ||
      fail "$file uses $item, and a change of $slice does not run it: move the test to $slice, or add $module to $wiring_file"
  done < <(grep -lE "^([^/]|/[^/])*\b$item\b" crates/ether/tests/*.rs)
  if grep -qx "mod ${item#ether_};" crates/ether/tests/it.rs; then
    fail "crates/ether/tests/${item#ether_}.rs has the name of $slice: its tests belong to $slice"
  fi
  # The unit tests of `ether` do not run either.
  while IFS= read -r file; do
    fail "$file: a unit test uses $item, and a change of $slice does not run it: move it to a module of $wiring_file"
  done < <(find crates/ether/src -name '*.rs' -exec awk -v item="$item" '
    FNR == 1 { tests = 0 }
    /^#\[cfg\(test\)\]/ { tests = 1 }
    tests && $1 !~ /^\/\// && $0 ~ "(^|[^a-z_])" item "([^a-z_]|$)" { print FILENAME; nextfile }
  ' {} +)
done
# shellcheck disable=SC2086 # a list of names
out=$(select_for "$(printf 'crates/%s/src/lib.rs\n' $slices)")
grep -qxF -- "$wiring" <<< "$out" || fail "a change of every slice does not run only the wiring of ether"
ci=.github/workflows/ci.yml
grep -qF -- '-p ether-e2e ${{ needs.changes.outputs.targets }}' "$ci" || fail "$ci: no step runs the tests of the slices"
grep -qF 'needs.changes.outputs.wiring }}' "$ci" || fail "$ci: no step runs the wiring"
skipped=$(grep -oE -- '--skip [a-z_]+::' "$ci" | cut -d' ' -f2 | sort)
own_step=$(grep -oE 'cargo test --locked \$E2E [a-z_]+::' "$ci" | awk '{ print $NF }' | sort)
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
