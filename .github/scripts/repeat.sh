#!/usr/bin/env bash
# Runs the tests that depend on time again and again, to find a failure that
# one run does not show (.github/workflows/nightly.yml).
#
#   repeat.sh <minutes>
#
# It starts no new round after that time. It goes on after a failure and shows
# the output of each round that failed. It fails when one round failed.
set -uo pipefail
minutes="$1"

# Sessions, locks, processes, sockets, a new start of a node, and two nodes.
groups=(local_session:: owner:: runpath:: local:: stop:: takeover:: nodeloss::
  cluster:: resume:: restore:: outbox:: reconcile:: items:: turns:: notifications::)
# The programs with these groups, and the unit tests of all crates.
programs=(-p ether-outbox -p ether-notifications -p ether-e2e --test it --test e2e)

cargo test --locked --workspace --lib --no-run || exit 1
cargo test --locked "${programs[@]}" --no-run || exit 1

# A group without tests proves nothing: its tests moved to another file or
# crate, so this script must follow them.
listed="$(cargo test --locked "${programs[@]}" -- --list)" || exit 1
for group in "${groups[@]}"; do
  if [[ "$listed" != *"$group"* ]]; then
    echo "::error::no test is in the group $group: correct the list in repeat.sh"
    exit 1
  fi
done

rounds=0
failed=0
log="$(mktemp)"
end=$((SECONDS + minutes * 60))
while [ "$SECONDS" -lt "$end" ]; do
  rounds=$((rounds + 1))
  begun=$SECONDS
  ok=yes
  cargo test --locked --no-fail-fast "${programs[@]}" -- "${groups[@]}" > "$log" 2>&1 || ok=no
  cargo test --locked --no-fail-fast --workspace --lib >> "$log" 2>&1 || ok=no
  echo "round $rounds: ok=$ok, $((SECONDS - begun)) s"
  if [ "$ok" = no ]; then
    failed=$((failed + 1))
    echo "::group::The output of round $rounds"
    cat "$log"
    echo "::endgroup::"
    awk -v r="$rounds" '/^test .* FAILED$/ { print "::error::round " r ": " $0 }' "$log"
  fi
done
echo "$rounds rounds, $failed failed"
[ "$failed" -eq 0 ]
