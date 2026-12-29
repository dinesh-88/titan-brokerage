#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
export CARGO_TARGET_DIR="$PWD/target"
python3 tests/architecture.py
for project in shared/domain fix-engine exchange brokerage; do
    (
        cd "$project"
        cargo fmt --all -- --check
        cargo clippy --workspace --locked --offline --all-targets -- -D warnings
        cargo test --workspace --locked --offline
    )
done
bash scripts/build.sh
for suite in oms gateway market_data smoke; do
    python3 "tests/integration/$suite.py"
done
