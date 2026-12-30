#!/usr/bin/env bash
# Keeps the order of the crates (docs/decisions.md, "The crates"), so that a
# change compiles and tests only what is above it (.github/workflows/ci.yml,
# job lint).
#
#   crate-boundary.sh                   checks Cargo.toml files, re-exports and
#                                       the use of the gate (ether-http)
#   crate-boundary.sh each-crate-alone [--workspace | -p <crate> ...]
#                                       compiles each of these crates by itself
#
# Fails, with a line for each finding, and also on an exception below that is
# no longer needed: the list of exceptions only gets shorter.
set -euo pipefail
cd "$(dirname "$0")/../.."

# The layers, from low to high. A crate may depend on crates of its own line
# and of the lines before it. Each crate of the workspace is in one layer.
# - A new feature crate: add its name to the line `slice`. Slices never depend
#   on each other: what two of them need goes into a lower layer. changes.test.sh
#   reads this line too: `ether` has no test file with the name of a slice.
# - `testkit` is for tests only: a [dev-dependencies] entry of a slice or higher.
#   ether-nodekit too, but it needs the settings of the node, so no slice can
#   use it.
# - ether-e2e has the tests of the whole node. Nothing depends on it.
layers='
base     ether-data ether-core ether-api ether-os ether-lease ether-store ether-bucket ether-trust ether-mesh ether-http ether-runs ether-runner-protocol
adapter  ether-git ether-identity ether-sandbox ether-aca ether-sign-in ether-speech ether-release ether-supervisor ether-usage ether-keys ether-recall ether-work ether-model-hosts ether-run-tokens ether-model-gateway ether-egress ether-checkpoints ether-helpers ether-runner-link ether-run-sandboxes ether-cluster
testkit  ether-testkit
slice    ether-audit ether-threads ether-outbox ether-projects ether-tools ether-automation ether-files ether-import ether-connections ether-dictation ether-models ether-notifications ether-feeds ether-local-sessions ether-people ether-problems ether-operations ether-pr-watch ether-run
assembly ether-config ether-nodekit ether-install ether-client ether
end      ether-e2e
'

# These crates give nobody the items of another crate: a second path to an
# item hides which crate a file really needs.
no_reexports='crates/ether/src crates/ether-config/src crates/ether-install/src crates/ether-client/src crates/ether-http/src'
for slice in $(sed -n 's/^slice//p' <<< "$layers"); do no_reexports+=" crates/$slice/src"; done

# <finding> <reason>. A finding is what the script prints in [ ].
# A dev-dependency on a higher layer is a finding too: with it, the tests of
# a low crate run for each change above it.
exceptions='
dev:ether-http->ether-testkit its tests need a Core that leads and people who are signed in
'

# <file> <number> <why>. The places that may call a function of clippy.toml: how
# many `#[expect(clippy::disallowed_methods, ...)]` the file has.
may_allow='
crates/ether/src/node/start.rs      1 the one gate of the node
crates/ether/src/forward.rs         3 marks a request of another node, and sends the proof to one, two times
crates/ether-people/src/oidc.rs     1 a page for a browser with no session
crates/ether-connections/src/github_app.rs 1 the same
crates/ether-testkit/src/http.rs    2 the gate of a test, and a request of another node
crates/ether-http/tests/gate.rs     1 the test of a gate that is refused
'

members() {
  cargo metadata --locked --format-version 1 --no-deps
}

# Cargo turns on the features that any crate of one build asks for. So a crate
# can compile in the workspace only because another one turns a feature on.
# The first check leaves out the features of the dev-dependencies too.
if [ "${1:-}" = each-crate-alone ]; then
  shift
  crates=" $* "
  crates=${crates// -p / }
  [ "${*:---workspace}" != --workspace ] || crates=$(members | jq -r '.packages[].name' | tr -d '\r')
  failed=()
  for crate in $crates; do
    echo "== $crate"
    cargo check --locked -p "$crate" && cargo check --locked -p "$crate" --all-targets ||
      failed+=("$crate")
  done
  if [ "${#failed[@]}" -gt 0 ]; then
    echo "These crates do not compile alone: ${failed[*]}"
    echo "Turn on the features that they use in their own Cargo.toml."
    exit 1
  fi
  exit 0
fi

# Each finding is one line: its name, a tab, and what is wrong.
dependencies() {
  members | jq -r --arg layers "$layers" '
    ($layers | split("\n") | map(split(" ") | map(select(. != ""))) | map(select(length > 0))) as $rows
    | (reduce range($rows | length) as $i ({};
        reduce $rows[$i][1:][] as $crate (.; .[$crate] = {rank: $i, layer: $rows[$i][0]}))) as $at
    | [.packages[].name] as $all
    | .packages[]
    | .name as $from
    | if $at[$from] == null then
        "layer:\($from)\t\($from) is in no layer: add it to one in crate-boundary.sh"
      else
        ([.dependencies[] | select(.name as $n | $all | index($n)) | select(.name != $from)
          | {to: .name, dev: (.kind == "dev")}] | unique)[]
        | .to as $to | .dev as $dev
        | select($at[$to] != null)
        | $at[$from] as $a | $at[$to] as $b
        | "\(if $dev then "dev" else "dep" end):\($from)->\($to)" as $name
        | (if $dev then "\($from) has a dev-dependency on \($to)" else "\($from) depends on \($to)" end) as $what
        | if $to == "ether" and $from != "ether-e2e" then
            "\($name)\t\($what): only ether-e2e may use the whole node"
          elif ($b.layer == "testkit" or $to == "ether-nodekit") and ($dev | not) and $a.layer != "end" then
            "\($name)\t\($what): it is for tests, so only a dev-dependency"
          elif $b.rank > $a.rank then
            "\($name)\t\($what), but \($b.layer) is above \($a.layer)"
          elif $a.layer == "slice" and $b.layer == "slice" then
            "\($name)\t\($what): a slice never depends on a slice"
          else empty end
      end' | tr -d '\r'
}

reexports() {
  # shellcheck disable=SC2086 # a list of folders
  git ls-files -z --cached --others --exclude-standard -- $no_reexports |
    perl -0ne '
      chomp;
      next if !/\.rs$/ || !-f;
      my $file = $_;
      open my $fh, "<", $file or die "$file: $!";
      my $text = do { local $/; <$fh> };
      # Comments may name them. The line breaks stay, for the line numbers.
      $text =~ s{^\s*//[^\n]*}{ my $c = $&; $c =~ s/[^\n]//g; $c }gme;
      while ($text =~ /\bpub(?:\s*\([^)]*\))?\s+use\s+(?:::)?\s*(ether_\w+)/g) {
        my $line = 1 + (substr($text, 0, $-[0]) =~ tr/\n//);
        print "reexport:$file\t$file:$line: gives items of $1 a second path: use the real one\n";
      }'
}

# Who may ask is decided in ether-http. Its types and clippy.toml refuse a
# misuse, also under another name. This is what they cannot see:
# - who switches the lint of clippy.toml off: only the places in `may_allow`,
#   for one item each, never for a whole file or crate, and not by a second
#   clippy.toml or in a Cargo.toml.
# - `Result<Me, E>` as a parameter with a type E that the compiler finds. This
#   rule reads the text, so it stops a mistake, not somebody who wants it.
gate() {
  git ls-files -z --cached --others --exclude-standard -- 'crates/*.rs' '*Cargo.toml' '*clippy.toml' |
    MAY_ALLOW="$may_allow" perl -0ne '
      BEGIN { $may{$1} = $2 while $ENV{MAY_ALLOW} =~ /^(\S+) +(\d+) /gm }
      chomp;
      next if !-f;
      my $file = $_;
      if ($file =~ /clippy\.toml$/) {
        print "lint:$file\t$file: takes the place of the clippy.toml at the root: remove it\n" if $file ne "clippy.toml";
        next;
      }
      open my $fh, "<", $file or die "$file: $!";
      my $text = do { local $/; <$fh> };
      # Comments may name them. The line breaks stay, for the line numbers.
      $text =~ s{^\s*(?://|\#(?![!\[]))[^\n]*}{ my $c = $&; $c =~ s/[^\n]//g; $c }gme;
      my $find = sub {
        my ($rule, $re, $what) = @_;
        my $n = 0;
        while ($text =~ /$re/g) {
          my $line = 1 + (substr($text, 0, $-[0]) =~ tr/\n//);
          print "$rule:$file\t$file:$line: $what\n" if $what;
          $n++;
        }
        return $n;
      };
      my $lint = qr/clippy\s*::\s*(?:disallowed_methods|style|all)\b|warnings\b/;
      if ($file =~ /\.toml$/) {
        $find->("lint", qr/^\s*(?:disallowed[-_]methods|style|all|warnings)\s*=[^\n]*"allow"/m, "switches clippy.toml off");
        next;
      }
      $find->("lint", qr/#\s*!\s*\[[^\]]*\b(?:allow|expect)\s*\((?:[^\]]*,)?\s*$lint/, "switches clippy.toml off for a whole file");
      my $may = delete $may{$file} // 0;
      my $n = $find->("lint", qr/#\s*\[[^\]]*\b(?:allow|expect)\s*\((?:[^\]]*,)?\s*$lint/);
      print "lint:$file\t$file: switches clippy.toml off in $n places, not in $may: see may_allow\n" if $n != $may;
      $find->("me", qr/\bResult\s*<\s*(?:ether_http\s*::\s*)?Me\b/, "goes on when nobody is signed in: take Me");
      END { print "lint:$_\t$_ is not there: remove it from may_allow\n" for sort keys %may }'
}

edges=$(dependencies)
paths=$(reexports)
gates=$(gate)
printf '%s\n' "$edges" "$paths" "$gates" | EXCEPTIONS="$exceptions" perl -ne '
  BEGIN {
    for (split /\n/, $ENV{EXCEPTIONS}) {
      next if !/\S/;
      my ($name, $reason) = split " ", $_, 2;
      die "crate-boundary.sh: the exception $name has no reason\n" if !$reason;
      $reason{$name} = $reason;
    }
  }
  chomp;
  next if !/\S/;
  my ($name, $what) = split /\t/, $_, 2;
  if ($reason{$name}) { $used{$name}++; next }
  print "$what [$name]\n";
  $bad = 1;
  END {
    for (sort grep { !$used{$_} } keys %reason) {
      print "The exception $_ is no longer needed: remove it from crate-boundary.sh.\n";
      $bad = 1;
    }
    if ($bad) {
      print "\nThe order of the crates and the rules of the gate are in .github/scripts/crate-boundary.sh.\n";
      exit 1;
    }
    printf "The order of the crates is right. Exceptions: %d.\n", scalar keys %used;
  }'
