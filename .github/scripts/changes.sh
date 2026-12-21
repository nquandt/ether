#!/usr/bin/env bash
# What a pull request needs from CI (.github/workflows/ci.yml, job changes).
#
#   changes.sh <base commit>
#
# Prints `rust=true|false` and `web=true|false`. The Rust jobs are not needed
# when the change since the base has only the web app, docs, deploy files, or
# new version numbers in Cargo.toml and Cargo.lock (a release).
set -euo pipefail
base="$1"

files=$(git diff --name-only --no-renames "$base...HEAD")

web=false
if grep -qE '^(web/|\.github/)' <<< "$files"; then web=true; fi

rust=false
if grep -qvE '^(web|docs|deploy)/|\.md$|^Cargo\.(toml|lock)$' <<< "$files"; then rust=true; fi
# Changed lines of Cargo.toml and Cargo.lock that are not a version. A new
# version of a dependency changes its checksum line too, so it counts.
if git diff -U0 "$base...HEAD" -- Cargo.toml Cargo.lock \
  | grep -E '^[+-]' \
  | grep -qvE '^(\+\+\+|---) |^[+-]version = "[^"]*"$'; then rust=true; fi

echo "rust=$rust"
echo "web=$web"
