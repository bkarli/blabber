#!/usr/bin/env bash
#
# Builds blabber-ffi for Android and generates the Kotlin bindings.
# Requires the Android NDK (ANDROID_NDK_HOME, or the newest NDK under
# $ANDROID_HOME/ndk), cargo-ndk, and the Rust Android targets:
#   rustup target add aarch64-linux-android x86_64-linux-android
#   cargo install cargo-ndk
#
# Output:
#   blabber-android/app/src/main/jniLibs/<abi>/libblabber_ffi.so
#   blabber-android/app/src/main/uniffi/uniffi/blabber_ffi/blabber_ffi.kt
#
# ABIS="arm64-v8a" limits the build (default: phones + the x86_64 emulator).
set -euo pipefail

# rustup's toolchain (>= 1.91), not Homebrew's older rustc.
export PATH="$HOME/.cargo/bin:$PATH"

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

export ANDROID_HOME="${ANDROID_HOME:-$HOME/Library/Android/sdk}"
if [ -z "${ANDROID_NDK_HOME:-}" ]; then
  ANDROID_NDK_HOME="$(ls -d "$ANDROID_HOME"/ndk/* 2>/dev/null | sort -V | tail -1)"
  export ANDROID_NDK_HOME
fi
[ -d "$ANDROID_NDK_HOME" ] || { echo "Android NDK not found (set ANDROID_NDK_HOME)"; exit 1; }

CRATE="blabber-ffi"
PROFILE="${PROFILE:-release}"
CARGO_FLAGS=(-p "$CRATE" --no-default-features)
if [ "$PROFILE" = "release" ]; then CARGO_FLAGS+=(--release); fi

APP="$ROOT/blabber-android/app/src/main"
ABIS="${ABIS:-arm64-v8a x86_64}"
TARGET_ARGS=()
for abi in $ABIS; do TARGET_ARGS+=(-t "$abi"); done

echo "==> Building libblabber_ffi.so ($PROFILE) for: $ABIS"
# --platform: minSdk of the app
cargo ndk "${TARGET_ARGS[@]}" --platform 26 -o "$APP/jniLibs" build "${CARGO_FLAGS[@]}"
# cargo-ndk copies every cdylib it built; some iroh crates are cdylibs too,
# but they are linked into libblabber_ffi.so already
find "$APP/jniLibs" -name '*.so' ! -name 'libblabber_ffi.so' -delete
# drop debug symbols (~45 MB -> a fraction); keep them with STRIP=0
if [ "${STRIP:-1}" = "1" ]; then
  STRIP_TOOL="$(ls "$ANDROID_NDK_HOME"/toolchains/llvm/prebuilt/*/bin/llvm-strip | head -1)"
  for so in "$APP"/jniLibs/*/libblabber_ffi.so; do "$STRIP_TOOL" --strip-unneeded "$so"; done
fi

echo "==> Generating Kotlin bindings"
cargo build -p "$CRATE" --no-default-features            # host library for bindgen
HOST_LIB="target/debug/libblabber_ffi.dylib"
[ -f "$HOST_LIB" ] || HOST_LIB="target/debug/libblabber_ffi.so"
rm -rf "$APP/uniffi"
cargo run -p "$CRATE" --no-default-features --bin uniffi-bindgen -- \
  generate --library "$HOST_LIB" --language kotlin --out-dir "$APP/uniffi" --no-format

echo "==> Done:"
ls "$APP"/jniLibs/*/libblabber_ffi.so
find "$APP/uniffi" -name '*.kt'
