#!/usr/bin/env bash
# Foreground processes for a paired local simulation.
set -euo pipefail
cd "$(dirname "$0")/.."
state="${TITAN_DATA:-data/local}"
export SIMX_FIX_PORT="${SIMX_FIX_PORT:-9001}"
export SIMX_CONFIG="${SIMX_CONFIG:-shared/listings.txt}"
case "${1:-}" in
  simx)
    package=titan-simulator
    mkdir -p "$state"
    export SIMX_JOURNAL="${SIMX_JOURNAL:-$state/exchange.journal}"
    export SIMX_FIX_CONFIG="${SIMX_FIX_CONFIG:-exchange/config/sessions.txt}"
    ;;
  market-data) package=titan-market-data ;;
  trading)
    package=titan-oms
    export BROKER_ID="${2:-ALPHA}"
    export BROKER_STRUCTURE="${BROKER_STRUCTURE:-brokerage/config/structure.txt}"
    export BROKER_DATA="${BROKER_DATA:-$state/trading}"
    ;;
  *) echo 'Usage: bash scripts/run.sh simx | market-data | trading [ALPHA|BRAVO]' >&2; exit 2 ;;
esac
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$PWD/target}"
workspace=brokerage
if [[ "$package" == titan-simulator ]]; then workspace=exchange; fi
cargo build --manifest-path "$workspace/Cargo.toml" --quiet --locked --offline --release -p "$package"
exec "${CARGO_TARGET_DIR:-target}/release/$package"
