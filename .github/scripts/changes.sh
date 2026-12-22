#!/usr/bin/env bash
# What a change needs from CI (.github/workflows/ci.yml, job changes).
#
#   changes.sh [<base commit>]
#
# Prints `rust=true|false`, `web=true|false` and `os=[...]`, the runners of the
# Rust job. With no base (a release or a run by hand) it is everything, on every OS.
#
# - The Rust jobs are not needed when the change has only the web app, docs,
#   deploy files, scripts that no crate reads, or new version numbers in
#   Cargo.toml and Cargo.lock (a release).
# - Windows and macOS are needed when the change is near OS-specific code, in a
#   crate or folder that is about the OS, in the dependencies or in the CI.
set -euo pipefail
base="${1:-}"
linux='["ubuntu-latest"]'
all='["ubuntu-latest","windows-latest","macos-latest"]'

if [ -z "$base" ]; then
  printf 'rust=true\nweb=true\nos=%s\n' "$all"
  exit 0
fi

# Captured first: `grep -q` at the end of a pipe can stop git early.
files=$(git diff --name-only --no-renames "$base...HEAD")
cargo=$(git diff -U0 "$base...HEAD" -- '*Cargo.toml' Cargo.lock)
# 20 lines around each change, so a change inside a cfg block shows its cfg.
near=$(git diff -U20 "$base...HEAD" -- '*.rs')

web=false
if grep -qE '^(web/|\.github/)' <<< "$files"; then web=true; fi

rust=false
if grep -qvE '^(web|docs|deploy)/|\.md$|^Cargo\.(toml|lock)$|^sandbox/(isolation-check\.sh$|proof/)|^$' <<< "$files"; then rust=true; fi
# Changed lines of Cargo.toml and Cargo.lock that are not a version. A new
# version of a dependency changes its checksum line too, so it counts.
deps=false
changed=$(grep -E '^[+-]' <<< "$cargo" || true)
if grep -qvE '^(\+\+\+|---) |^[+-]version = "[^"]*"$|^$' <<< "$changed"; then
  deps=true
  rust=true
fi

os="$linux"
if [ "$deps" = true ] \
  || grep -qE '^crates/ether-(supervisor|release)/|^crates/ether/src/(install|update)/|^\.github/(workflows/ci\.yml|scripts/)' <<< "$files" \
  || grep -qE 'cfg!?\(.*(windows|unix|target_os)|std::os::|windows_sys|libc::' <<< "$near"; then
  os="$all"
fi

echo "rust=$rust"
echo "web=$web"
echo "os=$os"
