#!/bin/sh
# Installs `ether` @VERSION@ for you, with no admin rights:
#   curl -fsSL @BASE@/get/install.sh | sh
# ETHER_DIR changes the folder. Default: ~/.local/bin
set -eu

no() {
  echo "$1" >&2
  exit 1
}

main() {
  case "$(uname -s) $(uname -m)" in
    "Darwin arm64") target=aarch64-apple-darwin ;;
    "Darwin x86_64")
      # A terminal under Rosetta says x86_64 on Apple silicon.
      [ "$(sysctl -n hw.optional.arm64 2>/dev/null || echo 0)" = 1 ] ||
        no "Ether has no program for a Mac with an Intel processor."
      target=aarch64-apple-darwin
      ;;
    "Linux x86_64") target=x86_64-unknown-linux-gnu ;;
    "Linux aarch64" | "Linux arm64") target=aarch64-unknown-linux-gnu ;;
    *) no "Ether has no program for $(uname -s) $(uname -m)." ;;
  esac
  root="ether-@VERSION@-$target"
  sum=
  case "$root.tar.gz" in
    @SUMS@
  esac
  [ -n "$sum" ] || no "This release has no program for $target."

  tmp=$(mktemp -d)
  trap 'rm -rf "$tmp"' EXIT
  echo "Getting ether @VERSION@ from @BASE@"
  curl -fsSL "@BASE@/get/v@VERSION@/$root.tar.gz" -o "$tmp/ether.tar.gz"
  if command -v sha256sum >/dev/null 2>&1; then
    got=$(sha256sum "$tmp/ether.tar.gz")
  else
    got=$(shasum -a 256 "$tmp/ether.tar.gz")
  fi
  [ "${got%% *}" = "$sum" ] || no "The file is not the one of the release (SHA-256). Nothing is installed."
  tar -xzf "$tmp/ether.tar.gz" -C "$tmp"
  "$tmp/$root/ether" update --into "${ETHER_DIR:-$HOME/.local/bin}" --from '@BASE@'
}

# In a function: a download that stops in the middle runs nothing.
main
