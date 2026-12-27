#!/usr/bin/env bash
# What a change needs from CI (.github/workflows/ci.yml, job changes).
#
#   changes.sh [<base commit>]
#
# Prints `rust=true|false`, `web=true|false`, `os=[...]`, the runners of the
# Rust job, and `os_crates=true|false`: the job `os` is needed. With no base (a
# merge to main, a release or a run by hand) the Rust job runs everything on every OS, so the
# job `os` is not needed.
#
# - The Rust jobs are not needed when the change has only the web app, docs,
#   deploy files, scripts that no crate reads, or new version numbers in
#   Cargo.toml and Cargo.lock (a release).
# - A pull request runs on Linux only. Windows and macOS take more than twice as
#   long, so they run after the merge to main, for a release and by hand
#   (`gh workflow run ci.yml`).
# - The code for one OS is in the crates ether-os, ether-supervisor and
#   ether-release only (os-boundary.sh). A pull request that changes one of them
#   also tests these crates on Windows and macOS (job `os`).
set -euo pipefail
base="${1:-}"
linux='["ubuntu-latest"]'
all='["ubuntu-latest","windows-latest","macos-latest"]'

if [ -z "$base" ]; then
  printf 'rust=true\nweb=true\nos_crates=false\nos=%s\n' "$all"
  exit 0
fi

# Captured first: `grep -q` at the end of a pipe can stop git early.
files=$(git diff --name-only --no-renames "$base...HEAD")
cargo=$(git diff -U0 "$base...HEAD" -- '*Cargo.toml' Cargo.lock)

web=false
if grep -qE '^(web/|\.github/)' <<< "$files"; then web=true; fi

rust=false
if grep -qvE '^(web|docs|deploy)/|\.md$|^Cargo\.(toml|lock)$|^sandbox/(isolation-check\.sh$|proof/)|^$' <<< "$files"; then rust=true; fi
# Changed lines of Cargo.toml and Cargo.lock that are not a version. A new
# version of a dependency changes its checksum line too, so it counts.
changed=$(grep -E '^[+-]' <<< "$cargo" || true)
if grep -qvE '^(\+\+\+|---) |^[+-]version = "[^"]*"$|^$' <<< "$changed"; then
  rust=true
fi

os_crates=false
if grep -qE '^crates/ether-(os|supervisor|release)/' <<< "$files"; then os_crates=true; fi

echo "rust=$rust"
echo "web=$web"
echo "os_crates=$os_crates"
echo "os=$linux"
