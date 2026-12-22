#!/usr/bin/env bash
set -euo pipefail

if [ "$#" -eq 0 ]; then
  echo "usage: scripts/capped.sh <command> [args...]" >&2
  echo "env: CAP_MEM (default 6G), RUST_TEST_THREADS (default 4), CARGO_BUILD_JOBS (default 4)" >&2
  exit 2
fi

export RUST_TEST_THREADS="${RUST_TEST_THREADS:-4}"
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-4}"

exec systemd-run --user --scope --quiet \
  -p MemoryMax="${CAP_MEM:-6G}" -p MemorySwapMax=0 \
  nice -n 10 "$@"
