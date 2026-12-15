#!/usr/bin/env bash
#
# Builds blabber-ffi for iOS and packages it as BlabberFFI.xcframework, plus
# the generated Swift bindings. Requires Xcode (iOS SDK). Intel + Apple Silicon
# simulator slices are both produced, so the resulting xcframework works on any
# Mac.
#
# Output:
#   blabber-ios/Generated/BlabberFFI.xcframework   (device + simulator static libs)
#   blabber-ios/Generated/blabber_ffi.swift        (Swift bindings)
#
set -euo pipefail

# Use the rustup toolchain (>= 1.91), not Homebrew's rustc which shadows it.
export PATH="$HOME/.cargo/bin:$PATH"
# Match the app's deployment target so the linker doesn't warn about a newer
# min-version in the Rust object files.
export IPHONEOS_DEPLOYMENT_TARGET="${IPHONEOS_DEPLOYMENT_TARGET:-17.0}"

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

CRATE="blabber-ffi"
LIB="libblabber_ffi.a"
PROFILE="${PROFILE:-release}"
CARGO_FLAGS=(-p "$CRATE" --no-default-features)
if [ "$PROFILE" = "release" ]; then CARGO_FLAGS+=(--release); fi

OUT="$ROOT/blabber-ios/Generated"
BUILD="$ROOT/target/ios-xcframework"
rm -rf "$BUILD" "$OUT/BlabberFFI.xcframework"
mkdir -p "$OUT" "$BUILD"

echo "==> Building static libs for iOS targets ($PROFILE)"
DEVICE_TARGET="aarch64-apple-ios"
SIM_TARGETS=("x86_64-apple-ios" "aarch64-apple-ios-sim")
# DEVICE_ONLY=1 skips the simulator slices (CI archives only need the device).
if [ "${DEVICE_ONLY:-0}" = "1" ]; then SIM_TARGETS=(); fi
for t in "$DEVICE_TARGET" ${SIM_TARGETS[@]+"${SIM_TARGETS[@]}"}; do
  echo "    - $t"
  cargo build "${CARGO_FLAGS[@]}" --target "$t"
done

TDIR="target"
DEVICE_LIB="$TDIR/$DEVICE_TARGET/$PROFILE/$LIB"

# Fat simulator lib (Intel + Apple Silicon) so the framework runs on any Mac.
SIM_LIB=""
if [ "${DEVICE_ONLY:-0}" != "1" ]; then
  echo "==> Creating fat simulator library"
  SIM_LIB="$BUILD/sim/$LIB"
  mkdir -p "$BUILD/sim"
  lipo -create \
    "$TDIR/x86_64-apple-ios/$PROFILE/$LIB" \
    "$TDIR/aarch64-apple-ios-sim/$PROFILE/$LIB" \
    -output "$SIM_LIB"
fi

# ---------------------------------------------------------------------------
# Swift bindings + C headers, generated from the host library's metadata.
# ---------------------------------------------------------------------------
echo "==> Generating Swift bindings"
cargo build -p "$CRATE" --no-default-features           # host cdylib for bindgen
HOST_DYLIB="$TDIR/debug/libblabber_ffi.dylib"
GEN="$BUILD/gen"
mkdir -p "$GEN"
cargo run -p "$CRATE" --no-default-features --bin uniffi-bindgen -- \
  generate --library "$HOST_DYLIB" --language swift --out-dir "$GEN"

# UniFFI emits: blabber_ffi.swift, blabber_ffiFFI.h, blabber_ffiFFI.modulemap
cp "$GEN/blabber_ffi.swift" "$OUT/blabber_ffi.swift"

# Assemble a headers directory the xcframework can carry (shared by both slices).
HEADERS="$BUILD/headers"
mkdir -p "$HEADERS"
cp "$GEN/blabber_ffiFFI.h" "$HEADERS/"
# xcframework expects the modulemap to be named module.modulemap.
cp "$GEN/blabber_ffiFFI.modulemap" "$HEADERS/module.modulemap"

echo "==> Creating BlabberFFI.xcframework"
XCF_ARGS=(-library "$DEVICE_LIB" -headers "$HEADERS")
if [ -n "$SIM_LIB" ]; then XCF_ARGS+=(-library "$SIM_LIB" -headers "$HEADERS"); fi
xcodebuild -create-xcframework "${XCF_ARGS[@]}" -output "$OUT/BlabberFFI.xcframework"

echo "==> Done:"
echo "    $OUT/BlabberFFI.xcframework"
echo "    $OUT/blabber_ffi.swift"
