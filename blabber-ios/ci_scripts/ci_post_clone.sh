#!/bin/sh
#
# Xcode Cloud: runs right after the repo is cloned, before xcodebuild.
# Builds the Rust core (blabber-ffi) into Generated/BlabberFFI.xcframework,
# which is not checked in.
#
set -eu

echo "==> Installing cmake (needed by opus)"
if ! command -v cmake >/dev/null 2>&1; then
  brew install cmake
fi

echo "==> Installing Rust"
if [ ! -x "$HOME/.cargo/bin/rustup" ]; then
  curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs \
    | sh -s -- -y --profile minimal --default-toolchain stable
fi
export PATH="$HOME/.cargo/bin:$PATH"
rustup target add aarch64-apple-ios
rustc --version

echo "==> Building BlabberFFI.xcframework (device only)"
cd "$CI_PRIMARY_REPOSITORY_PATH"
DEVICE_ONLY=1 IPHONEOS_DEPLOYMENT_TARGET=17.0 ./scripts/build-ios-xcframework.sh
