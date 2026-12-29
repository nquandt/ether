#!/usr/bin/env bash
# Keeps the order of the crates (docs/decisions.md, "The crates"), so that a
# change compiles and tests only what is above it (.github/workflows/ci.yml,
# job lint).
#
#   crate-boundary.sh                   checks Cargo.toml files, re-exports and
#                                       the use of the gate (ether-http)
#   crate-boundary.sh each-crate-alone  compiles each crate by itself (slow)
#
# Fails, with a line for each finding, and also on an exception below that is
# no longer needed: the list of exceptions only gets shorter.
set -euo pipefail
cd "$(dirname "$0")/../.."

# The layers, from low to high. A crate may depend on crates of its own line
# and of the lines before it. Each crate of the workspace is in one layer.
# - A new feature crate: add its name to the line `slice`. Slices never depend
#   on each other: what two of them need goes into a lower layer. changes.sh
#   reads this line too: a change of only slices runs few tests of `ether`.
# - `testkit` is for tests only: a [dev-dependencies] entry of a slice or higher.
#   ether-nodekit too, but it needs the settings of the node, so no slice can
#   use it.
# - ether-e2e has the tests of the whole node. Nothing depends on it.
layers='
base     ether-data ether-core ether-api ether-os ether-lease ether-store ether-bucket ether-trust ether-mesh ether-http
adapter  ether-git ether-sandbox ether-aca ether-sign-in ether-speech ether-release ether-supervisor
testkit  ether-testkit
slice    ether-dictation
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
dev:ether-http->ether-testkit its tests need a Core that leads, and the testkit uses only crates below ether-http
'

members() {
  cargo metadata --locked --format-version 1 --no-deps
}

# Cargo turns on the features that any crate of one build asks for. So a crate
# can compile in the workspace only because another one turns a feature on.
# The first check leaves out the features of the dev-dependencies too.
if [ "${1:-}" = each-crate-alone ]; then
  failed=()
  for crate in $(members | jq -r '.packages[].name' | tr -d '\r'); do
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

# Who may ask is decided in one place: `Gate` and `Me` of ether-http. The
# compiler cannot refuse these, because each `pub` item is open to every crate.
# - `Gate::new` is only in node.rs, one time. The tests of a feature make one
#   too: a file in a folder `tests`.
# - Nobody makes a `Me` by hand, and nobody goes on without one (`Result<Me`).
# - Only the forwarding of requests marks one as forwarded.
gate() {
  git ls-files -z --cached --others --exclude-standard -- 'crates/*.rs' ':!crates/ether-http/' |
    perl -0ne '
      chomp;
      next if !-f;
      my $file = $_;
      open my $fh, "<", $file or die "$file: $!";
      my $text = do { local $/; <$fh> };
      # Comments may name them. The line breaks stay, for the line numbers.
      $text =~ s{^\s*//[^\n]*}{ my $c = $&; $c =~ s/[^\n]//g; $c }gme;
      my $find = sub {
        my ($rule, $re, $what) = @_;
        while ($text =~ /$re/g) {
          my $line = 1 + (substr($text, 0, $-[0]) =~ tr/\n//);
          print "$rule:$file\t$file:$line: $what\n";
        }
      };
      my $new = () = $text =~ /\bGate\s*::\s*new\b/g;
      if ($file eq "crates/ether/src/node.rs") {
        $made = 1;
        print "gate:$file\t$file: makes $new gates: a node has exactly one\n" if $new != 1;
      } elsif ($file !~ m{^crates/[^/]+/tests/}) {
        $find->("gate", qr/\bGate\s*::\s*new\b/, "makes a gate: use the one of the node");
      }
      # A handler takes `Me(p): Me`; each other `Me(` or `(Me)` makes one.
      $find->("me", qr/\bMe\s*\((?!\s*(?:mut\s+)?\w+\s*\)\s*:)|\(\s*(?:ether_http\s*::\s*)?Me\s*\)/,
        "makes a Me by hand: pass the Person");
      $find->("me", qr/\b(?:Result|Option)\s*<\s*(?:ether_http\s*::\s*)?Me\b/,
        "goes on when nobody is signed in: take Me");
      $find->("forwarded", qr/\bForwardedFor\s*(?:::\s*mark\b|\{)/, "marks a request as forwarded")
        if $file ne "crates/ether/src/forward.rs";
      END { print "gate:node\tcrates/ether/src/node.rs is not there: say where the gate is made\n" if !$made }'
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
