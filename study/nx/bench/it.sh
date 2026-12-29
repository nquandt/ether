#!/bin/bash
# The program `it` on its own, at the end of all other timed runs, one at a time.
#   it.sh <clone> <cargo-home>     adds rows to results/it.csv
set -u
out=$(cd "$(dirname "$0")" && pwd)/results/it.csv
cd "$1" && export CARGO_HOME=$2 RUST_TEST_THREADS=16
c=$(git merge-base HEAD origin/main | cut -c1-7)
GET=get::a_computer_installs_ether_from_its_own_ether
OPT="--config profile.dev.package.miniz_oxide.opt-level=3 --config profile.dev.package.flate2.opt-level=3 --config profile.dev.package.crc32fast.opt-level=3 --config profile.dev.package.sha2.opt-level=3"
row() { # <name> <cargo test arguments>
  local name=$1; shift
  local s=$(python3 -c 'import time;print(time.time())')
  cargo test --locked -p ether "$@" >"/tmp/it-$$.log" 2>&1; local rc=$?
  python3 -c "import time;print('$c,$name,%.1f,$rc' % (time.time()-$s))" | tee -a "$out"
  grep '^test result' "/tmp/it-$$.log"; grep -E '^test .*FAILED' "/tmp/it-$$.log"
}
cargo test --locked -p ether --test it --no-run
for i in 1 2 3 4 5; do row it-all --test it; done
for i in 1 2 3; do row get-today --test it $GET; done
cargo test --locked -p ether --test it --no-run $OPT
for i in 1 2 3; do row get-optimized --test it $OPT $GET; done
for i in 1 2 3; do row it-all-optimized --test it $OPT; done
