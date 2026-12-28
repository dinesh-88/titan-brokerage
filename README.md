# Titan Brokerage

SIMX is a local Rust exchange simulator. The default server continuously generates orders and trades for ALP and BET. All activity uses fictional instruments. No broker account, Docker, external database or message broker is required.

## Run

Install [Rust with Cargo](https://rustup.rs/) and a native linker. Tested with Rust 1.85.0. The workspace uses the standard library only.

```bash
git clone https://github.com/dinesh-88/titan-brokerage.git
cd titan-brokerage
cargo run --locked --offline
```

Open [the market monitor](http://127.0.0.1:9002/) while the process runs. In a second terminal at the repository root use the Bash console or send a command directly.

```bash
bash scripts/console.sh
cargo run -q --offline -- send ALP QUOTE
cargo run -q --offline -- send WATCH BET
```

Ctrl+C stops the foreground process. EXIT leaves the console. Closing a client leaves the venue running. The monitor refreshes once per second. Prices move when generated or submitted liquidity trades.

### Listeners and configuration

All three sockets bind only to 127.0.0.1. Use a trusted development host. There is no authentication or encryption. Local users can submit orders, read activity across accounts and change market state.

| Environment variable | Default | Meaning |
| --- | --- | --- |
| SIMX_PORT | 9000 | Line commands and streaming. Set in both terminals when overriding. |
| SIMX_FIX_PORT | 9001 | Single FIX counterparty. Zero disables. |
| SIMX_WEB_PORT | 9002 | Read-only HTTP dashboard. Zero disables. |
| SIMX_AUTO | 1 | Set to 0 for an empty, manually driven exchange. |
| SIMX_TICK_MS | 1000 | 50 to 60000 ms between automatic batches |
| SIMX_CONFIG | embedded listings.txt | Path to custom whitespace-separated listing definitions |
| SIMX_JOURNAL | unset | Optional append-only file for restart recovery |

Copy [listings.txt](exchange-simulator/simulator/listings.txt) to configure symbol, tick in cents, lot, maximum order size, low, midpoint, high and seed. Use uppercase alphabetic symbols. Prices use positive cents and quantities use whole shares. The default symbol is ALP. Run `cargo run -- serve BET` to change it. Every configured book runs concurrently. Each automatic batch replaces synthetic quotes at three levels per side and sends a protected IOC against actual resting orders. Manual orders can trade with these quotes.

### Manual session

For a repeatable example start a fresh process with `SIMX_AUTO=0 cargo run --offline`. Paste these commands into `bash scripts/console.sh` in another terminal.

```text
ALP NEW 1 1 1 SELL 40 9.90 DAY
ALP NEW 2 1 2 BUY 100 10.00 DAY
ALP DEPTH
ALP CANCEL 2 1 2
ALP ORDER 2
ALP DEPTH
```

Expect a 40-share trade at 9.90, 60 resting at 10.00, then an empty book. Prefix commands with a symbol or omit it for the default book. Each native request is one newline-terminated line of at most 1024 bytes including newline. Replies start with OK or ERR. Idle command sockets time out after five minutes. Commands run under one venue lock. Clients provide no timestamp.

| Native command | Effect |
| --- | --- |
| NEW tenant account id BUY/SELL qty price DAY/IOC/FOK/MARKET | Submit a limit or protected market order |
| CANCEL tenant account id | Cancel a resting order or waiting stop |
| REPLACE tenant account id total price | Amend a resting order. Increased size or new price loses priority. |
| STOP tenant account id BUY/SELL qty trigger price LIMIT/MARKET | Trigger on a future trade at or above the buy trigger or at or below the sell trigger. The last price must not already cross. LIMIT rests as DAY, MARKET uses the specified protection. |
| INFO, QUOTE, DEPTH, ORDERS, STOPS, ORDER id | Rules, OHLCV and VWAP, depth, live orders, pending stops, or order events |
| TRADES, BARS | Last 100 trades and 120 active minute bars. Times use elapsed virtual minutes. VWAP truncates to cents. |
| HALT, RESUME | Block new orders and changes while permitting cancellations |
| AUCTION, INDICATIVE, UNCROSS | Collect DAY limits, inspect indicative volume and price, then cross and resume continuous trading |
| CLOSE, OPEN | Expire outstanding orders and stops, then reopen with fresh statistics |
| AUTO ON, AUTO OFF, TICK | Enable generation, withdraw generated quotes, or run one batch |
| PING, STATUS | Global liveness, virtual time and symbols |
| PAUSE, STEP ms, PLAY | Freeze the clock and automatic flow, advance at most one day per step, resume. Manual orders remain enabled. |
| DELAY ms, DISCONNECT | Delay native command replies by 0 to 5000 ms, or close the requesting socket without replying |

Use one alternative wherever a slash separates choices. Tenant 0 is reserved. Native IDs must be below 2^62 and unique for the book lifetime, including across CLOSE and OPEN. Pending stops can be cancelled and re-entered. Triggered orders execute after the initiating command or tick batch in stop submission order. A crossed auction uses maximum volume, minimum imbalance, closest price to the simulated midpoint, then lower price among submitted levels. Crossing self-orders are rejected during collection. Use UNCROSS then CLOSE for a closing auction.

### Streaming and replay

`WATCH ALP` opens a dedicated socket. SNAP is a full depth and statistics snapshot. EVENT carries a per-symbol batch sequence, elapsed milliseconds, command type and engine events separated by vertical bars. A SNAP follows each group of batches. Ignore idle PING lines. Resume with `WATCH ALP 42` to request batches after sequence 42. A GAP response contains the new full snapshot when the cursor is outside the 1024-batch buffer. Reconcile order history separately after a gap. Treat a fresh process without a journal as a new stream.

```bash
cargo run --offline -- scenario < exchange-simulator/simulator/day.txt
```

The scenario runner uses a new isolated venue and absolute virtual milliseconds. It advances without sleeping. Use explicit TICK commands for deterministic liquidity. For wall-clock pacing against a running manual server, use `bash scripts/session.sh` from the repository root. This changes the running books, sleeps between commands and includes command overhead. The sample ends with both markets closed. The script accepts a custom scenario path.

### Restart recovery

```bash
mkdir -p data
SIMX_JOURNAL=data/simx.journal cargo run --locked --offline
```

Restart with the same command, listing file, default listing and initial AUTO setting. Use one writer per journal. The server checks each record and replays commands to rebuild books, clock and FIX state. Invalid or incomplete records stop startup. Preserve the file for inspection. Use a fresh path for a separate experiment. Without a journal all data is volatile.

Journals grow with activity and have no compaction or replication. User order history and identifiers remain in memory. Individual journal records are flushed before acknowledgment. A crash between an order and its outbound FIX report can leave a missing acknowledgment. Reconcile by order status and trade history before retrying. This is a local simulator with no exchange certification or latency guarantee.

### FIX 4.4 test profile

Connect one initiator with SenderCompID BROKER and TargetCompID SIMX. Use SOH delimiters, valid BodyLength and CheckSum, and increasing MsgSeqNum starting at 1. Log on with 98=0 and 108 from 1 to 120 seconds. Optional 141=Y with sequence 1 resets transport sequences and resend history only. Heartbeat, test request, logout, gap fill and resend are supported. The last 4096 outbound messages are retained. The session uses simulated tenant 1 and account 1. Send other counterparties through native commands or automatic flow.

| MsgType | Profile |
| --- | --- |
| D | 11 unique positive decimal below 2^62, 55 symbol, 54 side 1 or 2, 38 quantity, 40=2 and 44 limit, 59=0, 3 or 4. Protected market uses 40=1, 59=3 and mandatory 44 protection. |
| G | New 11, current 41, 55, 54, 38 replacement total, 40=2, 44 and DAY |
| F | New 11, current 41, 55 and 54 |
| H | Most recent 11 and 55 for an order status report |
| 8, 9, j | Execution reports, cancel rejects and business rejects |

Use a new ClOrdID for each change. A successful cancel becomes the current ID. FIX order IDs use the range starting at 2^62. Trade IDs are scoped to a listing. Market data uses the native feed. This subset has no FIX market data, FIX stop entry, multi-session routing or dedicated drop-copy connection.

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

## Legacy single-book replay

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
cargo build --locked --offline
python3 scripts/smoke.py
```

The optional smoke test needs Python 3 and free loopback ports 19500 through 19502. Formatting and linting use rustfmt and Clippy. The benchmark times 100,000 alternating submissions with event formatting in memory. It excludes network and storage costs.

[MIT license](LICENSE)
