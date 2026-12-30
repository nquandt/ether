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
  cluster:: resume:: restore:: outbox:: reconcile:: push::)

cargo test --locked -p ether -p ether-os --lib --no-run || exit 1
cargo test --locked -p ether -p ether-outbox -p ether-e2e --test it --test e2e --no-run || exit 1

rounds=0
failed=0
log="$(mktemp)"
end=$((SECONDS + minutes * 60))
while [ "$SECONDS" -lt "$end" ]; do
  rounds=$((rounds + 1))
  begun=$SECONDS
  ok=yes
  cargo test --locked --no-fail-fast -p ether -p ether-outbox -p ether-e2e --test it --test e2e -- "${groups[@]}" > "$log" 2>&1 || ok=no
  cargo test --locked -p ether -p ether-os --lib >> "$log" 2>&1 || ok=no
  # A round without tests proves nothing: five programs have tests here.
  ran=$(awk '/^test result: ok\. [1-9]/ { n++ } END { print n + 0 }' "$log")
  if [ "$ran" -lt 5 ]; then ok=no; fi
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
