#!/usr/bin/env bash
# Interactive local operator console. Start SIMX first.
set -eu
cd "$(dirname "$0")/.."
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$PWD/target}"
cargo build --manifest-path exchange/Cargo.toml --locked --offline -q -p titan-simulator
binary="${CARGO_TARGET_DIR:-target}/debug/titan-simulator"
"$binary" send STATUS
echo 'Examples: ALP QUOTE, ALP HALT, ALP RESUME, ALP ORDERS, BET TICK, PAUSE, PLAY. EXIT leaves SIMX running.'
while IFS= read -er -p 'SIMX > ' command; do
    case "$command" in
        EXIT|QUIT) break ;;
        "") continue ;;
        WATCH*) echo 'Run WATCH in a separate terminal' ;;
        *) "$binary" send "$command" || echo 'Request failed' >&2 ;;
    esac
done
