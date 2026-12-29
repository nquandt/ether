#!/usr/bin/env bash
# What a change needs from CI (.github/workflows/ci.yml, job changes).
#
#   changes.sh [<base commit>]
#
# Prints:
#   rust=true|false        the job `lint` is needed
#   crates=...             the crates for it, as arguments of Cargo:
#                          `-p ether-git -p ether`, or `--workspace` for all
#   tests=...              the same for the job `rust`. On a pull request it is
#                          without ether-e2e, which `end-to-end` runs there
#   wiring=...             the tests of `ether` that are enough, as filters for
#                          its program `it`: `gate:: api::`. Empty when `tests`
#                          has `ether`, or when nothing needs it. `tests` is
#                          empty when this is all
#   targets=...            with `wiring`: the test programs of `tests`, such as
#                          `--lib --test it`, so that no other one runs
#   e2e=...                the groups of end-to-end tests, as filters for the
#                          test program: `owner:: runpath::`
#   end_to_end=true|false  the job `end-to-end` is needed
#   web=true|false         the job `web` is needed
#   os_crates=true|false   the job `os` is needed
#   os=[...]               the runners of `rust` and `lint`
#
# With no base (a merge to main, a release or a run by hand) everything runs on
# every OS, so the job `os` is not needed.
#
# - A file in the folder of a crate selects this crate and each crate that
#   depends on it, also through other crates. A crate that needs it only for its
#   tests is there too, but not what is above that crate. Cargo gives the
#   folders and the dependencies, so no list here needs care.
# - A file in the folder tests/ of a crate selects only this crate: nobody else
#   compiles it.
# - A change of only slices (the line `slice` in crate-boundary.sh) selects
#   `ether` too, but only its tests in crates/ether/tests/wiring.txt: a slice
#   cannot reach the other features. `ether-config` has the settings types of
#   some slices, so it and what depends on it are selected too, with all their
#   tests. A change of any other crate that `ether` depends on selects all tests
#   of `ether`.
# - A group of end-to-end tests runs only for the crates that
#   crates/ether-e2e/groups.txt gives it, and for a change of its own file or of
#   a file that it uses. The root of these tests (e2e.rs) runs every group. Every
#   group runs after the merge.
# - The API file (web/openapi.json) selects no crate, only the one test of
#   `ether` that compares it with the code. New routes are in the crates that
#   the same change has.
# - Docs, the web app, deploy files and some scripts of the sandbox select no
#   crate. The new version of a release neither: the same one in the root
#   Cargo.toml, Cargo.lock and web/openapi.json, with no other change in them.
# - Every other file selects all crates: also a file or a folder that this
#   script does not know, and the files in `hidden` below.
# - A pull request runs on Linux only. Windows and macOS take more than twice as
#   long, so they run after the merge to main, for a release and by hand
#   (`gh workflow run ci.yml`).
# - The code for one OS is in the crates ether-os, ether-supervisor and
#   ether-release only (os-boundary.sh). A pull request that changes one of them
#   also tests these crates on Windows and macOS (job `os`).
#
# changes.test.sh gives the changed files in CHANGES_FILES, and the diff of the
# files of a release in CHANGES_DIFF, in place of a base.
set -euo pipefail
cd "$(dirname "$0")/../.."
base="${1:-}"
linux='["ubuntu-latest"]'
all='["ubuntu-latest","windows-latest","macos-latest"]'

# Files outside the crates that a crate embeds (`include_str!`) or that a Rust
# test reads. Each one selects all crates. changes.test.sh finds an embedded
# file that is missing here. The names after a pattern are only a note of who
# reads it: nothing checks or uses them.
hidden='
runner/package.json      ether-sandbox
runner/src/*             ether-sandbox ether-client ether ether-e2e
runner/assets/*          ether-sandbox ether-client
runner/local/*           ether-client
runner/protocol/*        ether-runner-protocol
runner/test/*            ether-e2e
sandbox/Dockerfile       ether-sandbox
sandbox/ask.ts           ether-sandbox
sandbox/end.ts           ether-sandbox
sandbox/recall.ts        ether-sandbox
services/Dockerfile      ether-sandbox
services/package.json    ether-sandbox
services/runc            ether-sandbox
services/src/*           ether-sandbox
services/proof/engine.sh ether-e2e
deploy/server/Dockerfile ether-sandbox
'

# The only Rust code that reads web/openapi.json: a test of `ether` that
# compares it with the routes.
api_file_test=api::the_api_file_of_the_web_app_is_current

# A test of this crate reads the Rust files of all crates: the server image
# must copy each folder that one of them embeds.
reads_embeds=crates/ether-sandbox/
e2e_tests=crates/ether-e2e/tests/

# groups_for <changed crates, or `everything`> [<groups that changed themselves>]
groups_for() {
  awk -v changed=" $1 " -v own=" ${2:-} " '
    /^ *(#|$)/ || $1 == "none" { next }
    { hit = (changed == " everything " || index(own, " " $1 " ")) }
    { for (i = 2; i <= NF; i++) if (index(changed, " " $i " ")) hit = 1 }
    $1 == "all" { all = hit; next }
    all || hit { printf "%s%s::", space, $1; space = " " }
  ' crates/ether-e2e/groups.txt
}

# groups_of <file of crates/ether-e2e/tests>: the groups that are made of this
# file or use it, also through other files: `#[path = "x.rs"]`, `crate::x`. It prints nothing for the root of the program (e2e.rs) and for a
# file that no group uses.
groups_of() {
  perl -e '
    use strict;
    my ($root, $file) = @ARGV;
    # A file in a folder is a part of the module with the name of the folder.
    my $name = sub { my $n = substr shift, length "$root/"; $n =~ s{(/.*|\.rs)$}{}; $n };
    my (%text, %users);
    for my $path (glob("$root/*.rs $root/*/*.rs $root/*/*/*.rs")) {
      open my $fh, "<", $path or die "$path: $!";
      $text{$name->($path)} .= do { local $/; <$fh> };
    }
    my @groups = $text{e2e} =~ /^\s*mod (\w+);/gm;
    for my $user (grep { $_ ne "e2e" } keys %text) {
      my $t = $text{$user};
      my @used = ($t =~ /"(\w+)\.rs"/g, $t =~ /\b(?:crate|super)::(\w+)/g);
      push @used, /(\w+)/g for $t =~ /\b(?:crate|super)::\{([^;]*)/g;
      $users{$_}{$user} = 1 for grep { exists $text{$_} } @used;
    }
    my $changed = $name->($file);
    my %seen;
    my @next = $changed eq "e2e" ? () : ($changed);
    while (defined(my $n = shift @next)) { push @next, keys %{$users{$n}} if !$seen{$n}++ }
    print join(" ", grep { $seen{$_} } @groups);
  ' "${e2e_tests%/}" "$1"
}

# The feature crates, and the tests of `ether` that prove how it connects them.
slices=$(sed -n 's/^slice  *//p' .github/scripts/crate-boundary.sh)
wiring_tests=$(awk '!/^ *(#|$)/ { printf "%s%s::", space, $1; space = " " }' crates/ether/tests/wiring.txt)

if [ -z "$base" ] && [ -z "${CHANGES_FILES+x}" ]; then
  printf 'rust=true\ncrates=--workspace\ntests=--workspace\nwiring=\ntargets=\ne2e=%s\n' "$(groups_for everything)"
  printf 'end_to_end=true\nweb=true\nos_crates=false\nos=%s\n' "$all"
  exit 0
fi

if [ -n "${CHANGES_FILES+x}" ]; then
  files=$CHANGES_FILES
  versions_diff=${CHANGES_DIFF:-}
else
  files=$(git -c core.quotePath=false diff --name-only --no-renames "$base...HEAD")
  versions_diff=$(git diff -U0 --no-renames "$base...HEAD" -- Cargo.toml Cargo.lock web/openapi.json)
fi

# The three files with the version, if this is a release. One of them alone, or
# with another version, is a normal change: a test compares them.
release_files=$(awk '
  /^diff --git /                 { head = 1; next }
  /^@@ /                         { head = 0; next }
  head && /^(---|\+\+\+) [ab]\// { file = substr($0, 7); next }
  head || !/^[+-]/               { next }
  file != "Cargo.toml" && file != "Cargo.lock" && file != "web/openapi.json" { next }
  /^[+-]version = "[^"]*"$/ || /^[+-] *"version": "[^"]*",?$/ {
    if (/^\+/) { split($0, part, /version"?[ :=]+"/); sub(/".*/, "", part[2]); new[part[2]]; has[file] }
    next
  }
  { other = 1 }
  END {
    for (v in new) versions++
    for (f in has) files++
    if (!other && versions == 1 && files == 3) for (f in has) print f
  }' <<< "$versions_diff")

is_hidden() {
  local pattern readers
  while read -r pattern readers; do
    # The pattern is not in quotes: `*` stands for any text.
    # shellcheck disable=SC2053
    if [ -n "$pattern" ] && [[ $1 == $pattern ]]; then return 0; fi
  done <<< "$hidden"
  return 1
}

everything=false
web=false
os_crates=false
in_crates=""
own_groups=""
every_group=false
api_file=false
while IFS= read -r file; do
  [ -n "$file" ] || continue
  case $file in web/* | .github/*) web=true ;; esac
  case $file in crates/ether-os/* | crates/ether-supervisor/* | crates/ether-release/*) os_crates=true ;; esac
  if grep -qxF -- "$file" <<< "$release_files"; then continue; fi
  if [ "$file" = web/openapi.json ]; then api_file=true; fi
  if is_hidden "$file"; then
    everything=true
    continue
  fi
  case $file in
    # Only the scripts here read these two.
    crates/ether-e2e/groups.txt | crates/ether/tests/wiring.txt) ;;
    crates/*)
      case $file in "$e2e_tests"*)
        groups=$(groups_of "$file")
        own_groups+=" $groups"
        [ -n "$groups" ] || every_group=true ;;
      esac
      in_crates+="$file"$'\n'
      if [ -f "$file" ] && grep -q 'include_[a-z]*!("\.\./' "$file"; then
        in_crates+="$reads_embeds"$'\n'
      fi ;;
    web/* | docs/* | deploy/* | *.md | sandbox/isolation-check.sh | sandbox/proof/*) ;;
    .github/* | .cargo/* | Cargo.toml | Cargo.lock | clippy.toml | rust-toolchain.toml) everything=true ;;
    runner/* | sandbox/* | services/* | scripts/* | design/*) everything=true ;;
    .dockerignore | .gitattributes | .gitignore | NOTICE) everything=true ;;
    # Not known: the web app can need it too.
    *) everything=true web=true ;;
  esac
done <<< "$files"

crates=""
changed=""
only_wiring=false
targets=""
if $everything; then
  crates=--workspace
  changed=everything
elif [ -n "$in_crates" ]; then
  # --no-deps reads only the Cargo.toml files of the workspace: no network. The
  # dependencies between its crates are in them, with their `path`.
  # The first line has the changed crates, the second one these and all that
  # depend on them, the third one if `ether` is there only because of slices, the
  # fourth one the programs with tests of all these but `ether` and ether-e2e.
  # A file in tests/ is no part of the library, so it changes no other crate. In
  # the same way a dev-dependency only reaches the tests of a crate, not the
  # crates above it.
  selected=$(cargo metadata --locked --no-deps --format-version 1 | jq -r --arg files "$in_crates" --arg slices "$slices" '
    (.workspace_root + "/") as $root
    | [.packages[] | {
        name,
        targets,
        folder: (.manifest_path | ltrimstr($root) | rtrimstr("Cargo.toml")),
        needs: [.dependencies[] | select(.path and .kind != "dev") | .name],
        tests_need: [.dependencies[] | select(.path and .kind == "dev") | .name]
      }] as $all
    | [$files | split("\n")[] | select(. != "") | . as $file
        | [$all[] | select(.folder as $f | $file | startswith($f))]
        | if length == 1 then .[0] else null end
        | if . == null then null
          else {name, test: (.folder as $f | $file | startswith($f + "tests/"))} end] as $hits
    # A folder with no crate, such as a crate that is gone.
    | if any($hits[]; . == null) then "everything", "--workspace", false, "" else
        ([$hits[] | select(.test | not) | .name] | unique) as $changed
        | ([$hits[] | select(.test) | .name] | unique) as $tests
        | ({found: $changed, before: []}
        | until(.found == .before;
            .before = .found
            | .before as $b
            | .found = ($b + [$all[] | select(any(.needs[]; IN($b[]))) | .name] | unique))
        | .found) as $found
        | [$all[] | select(any(.tests_need[]; IN($found[]))) | .name] as $testers
        | ($found + $tests + $testers | unique) as $selected
        | ($changed | join(" ")),
        ($selected | map("-p " + .) | join(" ")),
        (($changed - ($slices | split(" "))) == [] and any($found[]; . == "ether")
          and (any($tests[]; . == "ether") | not)),
        ([$all[] | select(.name | IN($selected[]) and . != "ether" and . != "ether-e2e") | .targets[]
          | if .kind == ["bin"] or .kind == ["test"] then "--\(.kind[0]) \(.name)" else "--lib" end]
          | unique | join(" "))
      end')
  { read -r changed; read -r crates; read -r only_wiring; read -r targets || true; } <<< "$selected"
fi

rust=false
if [ -n "$crates" ]; then rust=true; fi
case $crates in
  --workspace) tests="--workspace --exclude ether-e2e" ;;
  *) tests=$(sed 's/-p ether-e2e\b *//; s/ *$//' <<< "$crates") ;;
esac
wiring=""
if $only_wiring && [ -n "$wiring_tests" ]; then
  wiring=$wiring_tests
  tests=$(sed 's/-p ether\( \|$\)//; s/ *$//' <<< "$tests")
fi
# All tests of `ether`, and its module `api`, have this one.
if $api_file && [[ " $tests $wiring " != *" --workspace "* && " $tests $wiring " != *" -p ether "* && " $wiring " != *" api:: "* ]]; then
  wiring="${wiring:+$wiring }$api_file_test"
fi
if [ -z "$wiring" ]; then targets=""; fi
if $every_group; then changed="everything"; fi
e2e=$(groups_for "$changed" "$own_groups")
# The job also tests the bucket against real servers.
end_to_end=false
if [ -n "$e2e" ]; then end_to_end=true; fi
case " $crates " in *" ether-bucket "*) end_to_end=true ;; esac

echo "rust=$rust"
echo "crates=$crates"
echo "tests=$tests"
echo "wiring=$wiring"
echo "targets=$targets"
echo "e2e=$e2e"
echo "end_to_end=$end_to_end"
echo "web=$web"
echo "os_crates=$os_crates"
echo "os=$linux"
