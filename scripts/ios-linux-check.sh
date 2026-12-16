#!/usr/bin/env bash

set -euo pipefail

QUICK=0
[ "${1:-}" = "--quick" ] && QUICK=1

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"
GEN_OUT="$ROOT/blabber-ios/Generated"
WORK="$ROOT/target/ios-linux"
FEATURES=(-p blabber-ffi --no-default-features --features ios-voice)

echo "==> cargo check (host, no voice)"
cargo check -p blabber-ffi --no-default-features
echo "==> cargo check (voice bridge, as on iOS)"
cargo check "${FEATURES[@]}" --all-targets

if [ "$QUICK" = 0 ]; then
  echo "==> cargo test bridge"
  cargo test "${FEATURES[@]}" --test bridge
fi

echo "==> Regenerating Swift bindings"
cargo build "${FEATURES[@]}" --lib
rm -rf "$WORK/gen" && mkdir -p "$WORK/gen"
# swift-format is hidden on purpose: the Mac build has none, so the output stays byte-identical.
PATH="$(echo "$PATH" | tr ':' '\n' | grep -v swiftly | paste -sd:)" \
  cargo run -q "${FEATURES[@]}" --bin uniffi-bindgen -- \
  generate --library target/debug/libblabber_ffi.so --language swift --out-dir "$WORK/gen" 2>&1 \
  | grep -v "swift-format" || true
for f in blabber_ffi.swift blabber_ffiFFI.h blabber_ffiFFI.modulemap; do
  if ! cmp -s "$WORK/gen/$f" "$GEN_OUT/$f"; then
    cp "$WORK/gen/$f" "$GEN_OUT/$f"
    echo "    updated Generated/$f"
  fi
done

export PATH="$HOME/.local/share/swiftly/bin:$PATH"
if [ -d "$HOME/.local/share/swiftly/compat" ]; then
  export LD_LIBRARY_PATH="$HOME/.local/share/swiftly/compat${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
fi
if ! command -v swiftc >/dev/null 2>&1; then
  echo "==> swiftc not found, skipping the Swift side (run scripts/setup-swift-linux.sh)"
  exit 0
fi

echo "==> Compiling Swift bindings + LinuxTests ($(swiftc --version 2>&1 | head -1))"
mkdir -p "$WORK/include"
cp "$GEN_OUT/blabber_ffiFFI.h" "$WORK/include/"
grep -v 'use "Darwin"' "$GEN_OUT/blabber_ffiFFI.modulemap" > "$WORK/include/module.modulemap"
swiftc -swift-version 5 -I "$WORK/include" \
  "$GEN_OUT/blabber_ffi.swift" "$ROOT/blabber-ios/LinuxTests/main.swift" \
  -L "$ROOT/target/debug" -lblabber_ffi -Xlinker -rpath -Xlinker "$ROOT/target/debug" \
  -o "$WORK/swift-bridge-tests"

if [ "$QUICK" = 0 ]; then
  echo "==> Running Swift bridge tests"
  BLABBER_VOICE=1 "$WORK/swift-bridge-tests"
fi
echo "==> Done"
