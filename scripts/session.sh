#!/usr/bin/env bash
# Run a timed sequence against an already-running SIMX instance.
# Each non-comment line gives elapsed milliseconds and a command.
set -euo pipefail
input=${1:-exchange/scenarios/day.txt}
exec 3< "$input"
cd "$(dirname "$0")/.."
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$PWD/target}"
cargo build --manifest-path exchange/Cargo.toml --locked --offline -q -p titan-simulator
binary="${CARGO_TARGET_DIR:-target}/debug/titan-simulator"
prev=0
while read -r time command <&3 || [[ -n "$time" ]]; do
    [[ -z "$time" || "$time" == \#* ]] && continue
    [[ "$time" =~ ^[0-9]{1,12}$ && -n "$command" ]] || { echo "Invalid scenario line" >&2; exit 1; }
    current=$((10#$time))
    (( current >= prev )) || { echo "Time reversal" >&2; exit 1; }
    delta=$((current-prev))
    printf -v seconds '%d.%03d' "$((delta/1000))" "$((delta%1000))"
    sleep "$seconds"
    "$binary" send "$command"
    prev=$current
done
