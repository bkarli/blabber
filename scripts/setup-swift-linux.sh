#!/usr/bin/env bash

set -euo pipefail

SWIFTLY_HOME="$HOME/.local/share/swiftly"
PLATFORM="${SWIFT_PLATFORM:-ubuntu24.04}"

if [ ! -x "$SWIFTLY_HOME/bin/swiftly" ]; then
  tmp="$(mktemp -d)"
  trap 'rm -rf "$tmp"' EXIT
  curl -fsSL "https://download.swift.org/swiftly/linux/swiftly-$(uname -m).tar.gz" -o "$tmp/swiftly.tar.gz"
  tar -xzf "$tmp/swiftly.tar.gz" -C "$tmp"
  "$tmp/swiftly" init --assume-yes --no-modify-profile --quiet-shell-followup --platform "$PLATFORM"
fi

compat="$SWIFTLY_HOME/compat"
mkdir -p "$compat"
for pair in ncurses:ncursesw form:formw panel:panelw; do
  want="lib${pair%%:*}.so.6"
  have="/usr/lib/lib${pair##*:}.so.6"
  if [ ! -e "/usr/lib/$want" ] && [ -e "$have" ]; then
    ln -sf "$have" "$compat/$want"
  fi
done

export PATH="$SWIFTLY_HOME/bin:$PATH" LD_LIBRARY_PATH="$compat"
swiftc --version

if [ ! -e /usr/lib/libxml2.so.2 ]; then
  echo
  echo "Optional: 'swift build', sourcekit-lsp and lldb also need libxml2.so.2:"
  echo "    sudo pacman -S libxml2-legacy"
  echo "swiftc (all scripts/ios-linux-check.sh uses) works without it."
fi
