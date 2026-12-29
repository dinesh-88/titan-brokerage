#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$PWD/target}"
for project in brokerage exchange; do
  cargo build --manifest-path "$project/Cargo.toml" --workspace --locked --offline "$@"
done
