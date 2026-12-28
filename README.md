# Titan Brokerage

Native Rust exchange simulator. Each run starts one empty, in-memory order book. All orders and prices are simulated. No live connectivity or persistence.

## Run

Install [Rust with Cargo](https://rustup.rs/) and a native linker. Tested with Rust 1.85.0. The workspace uses the standard library only.

```bash
git clone https://github.com/dinesh-88/titan-brokerage.git
cd titan-brokerage
cargo run --locked --offline
```

Leave this terminal running. By default SIMX listens on 127.0.0.1:9000 for ALP. Use `cargo run --offline -- serve BET` instead for BET. In a second terminal at the repository root, run these commands individually.

```bash
cargo run -q --offline -- send PING
cargo run -q --offline -- send NEW 1 1 1 SELL 40 9.90 DAY
cargo run -q --offline -- send NEW 2 1 2 BUY 100 10.00 DAY
cargo run -q --offline -- send DEPTH
cargo run -q --offline -- send CANCEL 2 1 2
cargo run -q --offline -- send DEPTH
```

The first depth shows 60 shares at 10.00. The second shows an empty book. The server waits for incoming orders and retains state across client disconnects. Stop with Ctrl+C. Restarting clears all state. Use fresh IDs within each session.

This unauthenticated loopback protocol is for trusted local simulation. Any local client can supply account IDs. Send one newline-terminated command per line (1024 bytes maximum including newline). Use the replay syntax below without the timestamp. The server assigns elapsed milliseconds, rejects CLOSE, and accepts PING and DEPTH. Each reply starts with OK or ERR. Idle connections time out after five minutes while the server keeps running.

## One-shot demo and replay

```bash
cargo run --locked --offline -- demo
```

The demo prints a trade for 40 at 9.90, a resting bid for 60 at 10.00, then a cancellation and empty depth. To replay the same input from a file, run the following from the repository root.

```bash
cargo run --locked --offline -- ALP < exchange-simulator/simulator/demo.txt
```

## Workspace layout

| Directory | Role |
| --- | --- |
| `crates/domain` | Shared identifiers, prices, quantities and listing rules |
| `exchange-simulator/matching-engine` | Order book, matching logic and integration tests |
| `exchange-simulator/simulator` | Command-line executable and demo input |

The simulator calls the matching engine in the same process. Run the engine tests independently with `cargo test --offline -p titan-matching`.

## Custom replay input

Use ALP for a 0.01 tick or BET for 0.05. Quantities are positive whole shares. Times are nondecreasing virtual milliseconds. In interactive mode press Ctrl+D to finish on Unix.

```bash
cargo run --offline -- BET <<'ORDERS'
0 NEW 1 10 101 SELL 50 12.50 DAY
1 NEW 2 20 102 BUY 80 12.55 DAY
2 REPLACE 2 20 102 70 12.45
3 CANCEL 2 20 102
4 CLOSE
ORDERS
```

```text
ms NEW tenant account id BUY|SELL quantity price DAY|IOC|FOK|MARKET
ms REPLACE tenant account id new_total new_price
ms CANCEL tenant account id
ms CLOSE
```

Order IDs are unique across the session. REPLACE totals include previous fills and must exceed filled quantity. Use CANCEL to remove the remainder. Invalid input stops execution with a line number. CLOSE expires outstanding orders. Start a new process for another session.

DAY limits rest until matched, cancelled or expired. IOC cancels any remainder. FOK requires enough eligible quantity for the entire order. MARKET requires a worst acceptable price and never rests. Orders from the same tenant and account cannot trade with each other.

Event lines begin with sequence and virtual time. TRADE fields are execution ID, resting order ID, incoming order ID, shares and price. Depth lines show aggregate shares per price, best first.

## Verify

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --offline -- -D warnings
cargo test --workspace --locked --offline
cargo run --release --offline -- bench
```

Formatting and linting use rustfmt and Clippy. The benchmark times 100,000 alternating submissions with event formatting in memory. It excludes network and storage costs.

[MIT license](LICENSE)
