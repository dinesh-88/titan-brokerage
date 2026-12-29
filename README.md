# Titan Brokerage

SIMX is a local Rust exchange simulator. The default server continuously generates orders and trades for 1,002 listings, including ALP, BET and 1,000 randomly generated X-prefixed symbols. The names, starting prices and seeds are fixed for repeatable replay. All activity uses fictional instruments. No broker account, Docker, external database or message broker is required.

## Separate builds

The top directory coordinates local development. Brokerage and exchange have separate Cargo workspaces and lockfiles. Both depend on the independent FIX library and shared financial types. The matching engine belongs to the exchange. The raw gateway tool belongs to the brokerage.

Build either product without the other product's source. Keep fix-engine/ and shared/ beside the selected directory.

```bash
cargo build --manifest-path brokerage/Cargo.toml --workspace --locked --offline
cargo build --manifest-path exchange/Cargo.toml --workspace --locked --offline
cargo test --manifest-path fix-engine/Cargo.toml --locked --offline
```

Standalone Cargo builds write to the selected project's target directory. The scripts use one target directory at the top level for local integration.

## Start the local stack

Install Rust with Cargo and a native linker. Tested with Rust 1.85.0. Run these commands from the repository root. No Docker, Kafka or additional servers are required.

Run each command in its own terminal, starting with SIMX. The launcher builds the required release binary and runs it in the foreground.

```bash
bash scripts/run.sh simx
bash scripts/run.sh market-data
bash scripts/run.sh trading ALPHA
bash scripts/run.sh trading BRAVO
```

BRAVO is optional. Check [market data readiness](http://127.0.0.1:9100/health). After READY, enter STRUCTURE and ACCOUNT in either trading terminal. Type QUIT to close each trading session and use Ctrl+C for the other processes. The launcher stores paired journals under data/local by default. Keep the same settings across restarts.

## Run SIMX alone

```bash
cargo run --manifest-path exchange/Cargo.toml --locked --offline
```

Open [the market monitor](http://127.0.0.1:9002/) while the process runs. In a second terminal at the repository root use the Bash console or send a command directly.

```bash
bash scripts/console.sh
cargo run --manifest-path exchange/Cargo.toml -q --offline -- send ALP QUOTE
cargo run --manifest-path exchange/Cargo.toml -q --offline -- send WATCH BET
```

Ctrl+C stops the foreground process. EXIT leaves the console. Closing a client leaves the venue running. The monitor refreshes once per second. Prices move when generated or submitted liquidity trades.

## Broker structure

Use one company per tenant, with branches, desks, clients and accounts beneath it. The example uses identical client names and account numbers in two firms. Each account binds to a unique FIX trading session. Match the company and account IDs to the SIMX trading profile. SIMX and the OMS read separate configuration files, so verify the mapping when editing them.

Build with `bash scripts/build.sh`. Run each command in its own terminal from the project root using fresh journals.

```bash
mkdir -p data
SIMX_AUTO=0 SIMX_FIX_CONFIG=exchange/config/sessions.txt SIMX_JOURNAL=data/structure.journal target/debug/titan-simulator
```

```bash
BROKER_STRUCTURE=brokerage/config/structure.txt BROKER_ID=ALPHA BROKER_DATA=data/structure target/debug/titan-oms
```

```bash
BROKER_STRUCTURE=brokerage/config/structure.txt BROKER_ID=BRAVO BROKER_DATA=data/structure target/debug/titan-oms
```

After READY enter `STRUCTURE`, `ACCOUNT` or `ORDERS` in either OMS. Use `QUIT` to exit. The directory is loaded at startup, with parents listed before children. Duplicate IDs within the same company and record type, missing parents, reused sessions and changes to a journal's numeric hierarchy are rejected. Omitting BROKER_STRUCTURE keeps the original single-session mode. This is a trusted local configuration, with one account per session and no user authentication layer.

## Basic OMS and pre-trade risk

The titan-oms process embeds the FIX gateway and runs risk checks for one simulated cash account per trading session. The standalone titan-gateway CLI is a raw test client that bypasses these checks. Give the OMS its own session and paired journals. Use an unused port and fresh paths for a new experiment.

In terminal 1 run the manual exchange with the default BROKER session. Stop any previous instance on these ports first.

```bash
bash scripts/build.sh --release
mkdir -p data
SIMX_PORT=9200 SIMX_FIX_PORT=9201 SIMX_WEB_PORT=9202 SIMX_AUTO=0 \
SIMX_JOURNAL=data/oms-exchange.journal target/release/titan-simulator
```

In terminal 2 start the broker. The example uses 100,000 cents of simulated cash.

```bash
SIMX_FIX_PORT=9201 BROKER_DATA=data/oms OMS_CASH_CENTS=100000 target/release/titan-oms
```

Wait for READY, then enter these commands one at a time. Wait for the exchange acknowledgement before changing an order.

```text
ACCOUNT
NEW 1 ALP BUY 100 10 DAY
ACCOUNT
NEW 2 ALP BUY 1 10 DAY
ORDERS
```

The first order reserves all available cash. The second prints REJECT insufficient cash. In terminal 3 simulate a partial fill with another participant.

```bash
SIMX_PORT=9200 target/release/titan-simulator send ALP NEW 2 1 100 SELL 20 10 IOC
```

After the execution report, go back to terminal 2.

```text
POSITION ALP
REPLACE 3 1 ALP BUY 80 9 DAY
ACCOUNT
CANCEL 4 3 ALP BUY
ORDERS
ACCOUNT
QUIT
```

After the cancellation the account has 20 ALP shares and 80,000 cents available. Input prices are decimal currency amounts. Local order prices, cash and limits are displayed in cents. REPLACE specifies the new total including fills. Use a fresh ID for every change and the latest accepted ID as the original ID.

OMS_CASH_CENTS defaults to 10,000,000. Accounts start with zero shares. Orders are limited to 1,000 shares and 2,500,000 cents per order. The RMS reserves cash for buys and shares for sells. While a change is pending it covers the higher quantity and price until confirmation. No short selling, leverage, fees or settlement delays are modeled.

Restart both processes with the same settings to recover orders and balances. Opening cash must match the OMS journal. Unknown executions and gaps in cumulative fills stop processing for reconciliation. Unconfirmed orders can retain reservations after a disconnect. Use STATUS and verify against exchange records before retrying. These local checks only cover orders entered through this OMS.

## Broker market data service

Run the following from the repository root in terminal 1. Use the same build of SIMX and the service.

```bash
bash scripts/build.sh --release
target/release/titan-simulator
```

In terminal 2 run `target/release/titan-market-data`. This opens a separate read-only FIX session. It needs no trading gateway process. In terminal 3 try these requests.

```bash
curl http://127.0.0.1:9100/health
curl http://127.0.0.1:9100/quote/ALP
curl http://127.0.0.1:9100/depth/ALP
curl http://127.0.0.1:9100/candles/ALP
curl -N http://127.0.0.1:9100/stream/ALP
```

| GET path | Result |
| --- | --- |
| /health | Readiness, feed connection, configured count, snapshot count and connection epoch. Returns 503 until all initial books arrive. |
| /symbols | List of configured symbols |
| /quote/ALP | Best bid, best ask and latest trade |
| /depth/ALP | Up to five price levels per side, best first |
| /candles/ALP | One-minute OHLCV bars in ascending simulation minute order |
| /stream/ALP | Server-sent events with full depth on changes, sampled every 50 ms. Slow readers can skip intermediate states. |

Prices are integer cents. Book and last-trade entries are pairs of price and share quantity. Empty arrays mean no available level or trade. The age_ms field measures elapsed time since the last book update. Quiet symbols can age while the feed is healthy.

The service subscribes once per configured symbol, up to 1,024. It checks FIX sequence numbers and per-symbol incremental sequences. On a gap, disconnect or 12 seconds without a feed message, it clears the cache and requests fresh snapshots on reconnect. Unavailable books return 503 and stream subscribers receive a stale flag. FIX sequences reset on every MD logon. These read-only messages are excluded from the exchange session journal.

The SIMX MD profile includes state (9011) and absolute OHLCV bars (9010) so repeated trades at the same price and size contribute volume even when updates are combined. Snapshots carry up to 20 recent active minutes and incrementals up to two. The service keeps up to 120 in memory per symbol. Reconnects rebuild from the snapshot. No empty minutes or permanent history are generated.

Use the same SIMX_CONFIG and SIMX_FIX_PORT for both processes. For a custom session file add `TITAN_MD MD -` or replace the dash with a password and set MD_PASSWORD on the service. MD_ID defaults to TITAN_MD. MD_PORT defaults to 9100. The HTTP API is unauthenticated and loopback only. Use a trusted development host.

## Broker FIX gateway

Build both binaries from the repository root. Start a manual SIMX market in terminal 1 for a deterministic two-broker example. Keep the same server and gateway journals together across restarts.

```bash
bash scripts/build.sh --release
mkdir -p data
SIMX_AUTO=0 SIMX_FIX_CONFIG=exchange/config/sessions.txt \
SIMX_JOURNAL=data/market.journal target/release/titan-simulator
```

Run one command per additional terminal.

```bash
BROKER_ID=ALPHA target/release/titan-gateway
BROKER_ID=BRAVO target/release/titan-gateway
BROKER_ID=ALPHA_COPY BROKER_COPY=1 target/release/titan-gateway
```

Wait for READY in each terminal. Enter each line in the indicated gateway. Wait for the exchange response before the next step. These IDs assume fresh journals.

| Terminal | Input | Expected response |
| --- | --- | --- |
| BRAVO | `WATCH ALP` | Initial snapshot (W), then pushed changes (X or W) |
| ALPHA | `NEW 1 ALP SELL 100 10 DAY` | Resting limit order |
| BRAVO | `NEW 1 ALP BUY 20 10 IOC` | Fill for 20 shares, also reported to ALPHA and ALPHA_COPY |
| ALPHA | `REPLACE 2 1 ALP SELL 80 11 DAY` | New total 80, 60 remaining |
| ALPHA | `CANCEL 3 2 ALP SELL` | Cancellation |
| ALPHA | `STATUS 3 ALP` | Current order state |
| BRAVO | `UNWATCH ALP` | Stop subscription |

Type `QUIT` in each gateway for graceful logout. Use a fresh numeric ID for each new order, replacement and cancellation. The second ID on changes is the current ClOrdID. Supported limit durations are DAY, GTC, IOC, FOK, OPG and CLS. The CLI prints FIX fields with pipe separators. Look for 35=8 execution reports, 39 order status, 14 filled quantity and 151 remaining quantity.

For a single session use the default BROKER identity with the default SIMX profile. SIMX_FIX_PORT defaults to 9001 on loopback. Supply BROKER_PASSWORD through the process environment when configured. Use BROKER_COPY=1 with a server-side COPY identity. Only use this plaintext SIMX profile on a trusted local machine.

The gateway retries connections and restores active watches after a socket reconnect. Re-enter watches after restarting the gateway process. Only enter orders after READY. The gateway requests missing inbound reports within SIMX's resend window. It does not automatically resubmit uncertain orders. Check STATUS and drop copy after a disconnect. A single-step sequence mismatch can be corrected via SIMX's logon rejection with tag 789. Larger mismatches require checking the paired journals.

BROKER_DATA defaults to data/gateway. Each port and identity has a sequence and message journal plus an exclusive lock directory. After an abrupt termination, confirm that the process is gone before removing its empty .lock directory. Keep journals private. They grow with traffic and sync each message to disk. Use a fresh BROKER_DATA directory with a fresh exchange journal for a separate experiment.

## Simulator listeners and configuration

All three sockets bind only to 127.0.0.1. Use a trusted development host. By default authentication is off and connections use plaintext. In default mode local users can submit orders, read activity across accounts and change market state.

| Environment variable | Default | Meaning |
| --- | --- | --- |
| SIMX_PORT | 9000 | Line commands and streaming. Set in both terminals when overriding. |
| SIMX_FIX_PORT | 9001 | FIX acceptor. Zero disables. |
| SIMX_FIX_CONFIG | BROKER and TITAN_MD | Path to FIX session definitions |
| SIMX_WEB_PORT | 9002 | Read-only HTTP dashboard. Zero disables. |
| SIMX_AUTO | 1 | Set to 0 for an empty, manually driven exchange. |
| SIMX_TICK_MS | 1000 | 50 to 60000 ms between automatic batches |
| SIMX_CONFIG | embedded listings.txt | Path to custom whitespace-separated listing definitions |
| SIMX_JOURNAL | unset | Optional append-only file for restart recovery |

Use the dashboard filter for a symbol or prefix, for example [XABPY](http://127.0.0.1:9002/?symbol=XABPY). The monitor shows 20 listings per page. Run `cargo run --manifest-path exchange/Cargo.toml -q --offline -- send WATCH XABPY` for a continuous stream. Automatic trading processes all enabled listings at one timestamp per batch.

**Existing journals** require the exact original listings. Set `SIMX_CONFIG=exchange/config/original.txt` to reopen or export an older default ALP/BET journal. For all 1,002 listings use a fresh journal path and leave SIMX_CONFIG unset. Full-feed FIX journaling can grow quickly.

Copy [listings.txt](shared/listings.txt) to configure symbol, tick in cents, lot, maximum order size, low, midpoint, high and seed. Use uppercase alphabetic symbols. Prices use positive cents and quantities use whole shares. The default symbol is ALP. Run `cargo run --manifest-path exchange/Cargo.toml -- serve BET` to change it. Every configured book runs concurrently. Each automatic batch replaces synthetic quotes at three levels per side and sends a protected IOC against actual resting orders. Manual orders can trade with these quotes.

### Manual session

For a repeatable example start a fresh process with `SIMX_AUTO=0 cargo run --manifest-path exchange/Cargo.toml --offline`. Paste these commands into `bash scripts/console.sh` in another terminal.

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
| AUCTION, INDICATIVE, UNCROSS | Collect eligible limits, inspect indicative volume and price, then cross and resume continuous trading |
| CLOSE, OPEN | Expire DAY orders and waiting stops, then reopen with fresh statistics |
| AUTO ON, AUTO OFF, TICK | Enable generation, withdraw generated quotes, or run one batch |
| PING, STATUS | Global liveness, virtual time and symbols |
| PAUSE, STEP ms, PLAY | Freeze the clock and automatic flow, advance at most one day per step, resume. Manual orders remain enabled. |
| DELAY ms, DISCONNECT | Delay native command replies by 0 to 5000 ms, or close the requesting socket without replying |

Use one alternative wherever a slash separates choices. Tenant 0 is reserved. Native IDs must be below 2^62 and unique for the book lifetime, including across CLOSE and OPEN. Use AMENDSTOP to modify a pending stop. Triggered orders execute after the initiating command or tick batch in stop submission order. A crossed auction uses maximum volume, minimum imbalance, closest price to the simulated midpoint, then lower price among submitted levels. Crossing self-orders are rejected during collection. Use UNCROSS then CLOSE for a closing auction.

### Order duration and changes

The native server accepts the original DAY, IOC, FOK and MARKET shorthand. For explicit instructions put the type and duration after the price. The price on a market order is its worst acceptable execution price.

| Example suffix | Behavior |
| --- | --- |
| `LIMIT DAY` | Expire at CLOSE. |
| `LIMIT GTC` | Retain across CLOSE and OPEN until cancelled or executed. |
| `LIMIT GTD 60000` or `LIMIT GTT 60000` | Expire at absolute virtual millisecond 60000, including across sessions. Both are simulator deadlines, independent of civil dates. Check STATUS for the current time. |
| `LIMIT OPG` or `LIMIT CLS` | Enter during AUCTION OPEN or AUCTION CLOSE respectively. UNCROSS expires the unfilled balance. |
| `LIMIT IOC` or `MARKET IOC` | Fill immediately within the price bound and cancel the remainder. MARKET alone means MARKET IOC. |
| `LIMIT FOK` or `MARKET FOK` | Execute the full quantity immediately or cancel without changing resting liquidity. |

REPLACE accepts an optional duration. For example, `ALP REPLACE 2 1 102 15 10.50 DAY` sets the total to 15 including prior fills. Omission retains the original duration. A duration change, price change or size increase loses queue priority. A reduction alone keeps priority. Use CANCEL when no more shares should trade. The side and order type cannot change.

AMENDSTOP has the same arguments as STOP. It validates before replacing the pending instruction and moves it to the back of the trigger queue. Owner, side and mode must match. Stops last until triggered, cancelled or closed.

### Exchange controls

Run this isolated example to see a breaker, expiry, stop amendment, tenant kill and closing auction without affecting any running server.

```bash
cargo run --manifest-path exchange/Cargo.toml --locked --offline -- scenario < exchange/scenarios/controls.txt
```

Prefix commands with the symbol. Run `ALP LIMITS` to inspect current settings. The six optional numerical controls default to zero (disabled). Set all six together. For example, `ALP LIMITS 100000 10 20 100 1000 500` applies these settings in order.

| Field | Example effect |
| --- | --- |
| Notional cents | Requested total times price or protection cannot exceed 100000 cents. |
| Open order cap | At 10 resting and waiting orders per tenant, reject fresh submissions. |
| Entry rate | Up to 20 accepted submissions and amendments per tenant per fixed simulated second. Rejections and cancels consume no slots. |
| Order-to-trade factor | At most 100 accepted entries and amendments times (1 + tenant fills) since opening. |
| Collar in basis points | Order and trigger prices must be within 10% of the last trade, initially the simulated midpoint. |
| Breaker in basis points | A trade moving at least 5% from the pre-batch reference starts a volatility auction after the batch. Inspect INDICATIVE and issue UNCROSS to resume. |

These are simulator rules. Numeric entry checks apply to participant flow, with synthetic liquidity outside the participant limits. A limit change affects subsequent requests. Cancellations remain available. No orders are reversed by a breaker. Automatic quoting pauses during collection.

| Operator command | Scope and effect |
| --- | --- |
| `ALP SUSPEND`, `ALP UNSUSPEND` | Stop entry and withdraw synthetic quotes. Return to the preceding open or halted state. |
| `ALP MASSCANCEL 7` | Cancel tenant 7's resting orders and pending stops without blocking re-entry. |
| `ALP KILL 7`, `ALP ENABLE 7` | Cancel and disable tenant 7, then explicitly permit new entries. |
| `VENUE KILL ALL`, `VENUE ENABLE ALL` | Stop and clear every book, then lift that block. Prior orders stay cancelled. |
| `ALP STP INCOMING` | Cancel incoming remainder on self-cross (default). RESTING removes the conflicting resting order. BOTH cancels both. DECREMENT reduces both sides by the overlap without a trade. |
| `ALP GROUP 7 11 3` | Assign tenant 7 account 11 to group 3. Within a tenant, accounts sharing a nonzero group cannot trade together. Zero removes the assignment. Cancel resting orders before regrouping. |

KILL, ENABLE and MASSCANCEL accept either a symbol or VENUE and either a tenant number or ALL. Release each block at the scope where it was applied. A symbol-level ENABLE cannot override a venue kill. The two auction phases are explicit. Run UNCROSS before CLOSE.

### Local account access and disconnects

For optional native authentication, create a private file under the ignored data directory with one entry per line. Use a distinct 16–256 byte token without whitespace per entry, followed by either ADMIN or a numeric tenant and account. At least one administrator is required. Set file permissions to owner-only. Keep local test tokens out of the repository.

```bash
SIMX_ACCESS_FILE=data/participants.key cargo run --manifest-path exchange/Cargo.toml --offline
```

Set SIMX_TOKEN in the client environment for the send command and Bash console. On a persistent TCP connection, send `AUTH token` first. An account can submit, amend and cancel its own orders and query public quotes. Controls, full histories and WATCH are restricted to operators. This local test mode uses plaintext loopback traffic, leaves the read-only market dashboard public on loopback and disables FIX unless SIMX_FIX_CONFIG supplies passwords for every session. Set SIMX_WEB_PORT=0 to disable the dashboard.

On a persistent native socket, `COD ON` cancels orders and stops accepted on that socket after opt-in when the connection is detected closed, including an idle timeout. `COD OFF` clears the pending cleanup list. COD is off by default. The send CLI uses a new socket per invocation. A process crash does not run disconnect cleanup.

### Streaming and replay

`WATCH ALP` opens a dedicated socket. SNAP is a full depth and statistics snapshot. EVENT carries a per-symbol batch sequence, elapsed milliseconds, command type and engine events separated by vertical bars. A SNAP follows each group of batches. Ignore idle PING lines. Resume with `WATCH ALP 42` to request batches after sequence 42. A GAP response contains the new full snapshot when the cursor is outside the 1024-batch buffer. Reconcile order history separately after a gap. Treat a fresh process without a journal as a new stream.

```bash
cargo run --manifest-path exchange/Cargo.toml --offline -- scenario < exchange/scenarios/day.txt
```

The scenario runner uses a new isolated venue and absolute virtual milliseconds. It advances without sleeping. Use explicit TICK commands for deterministic liquidity. For wall-clock pacing against a running manual server, use `bash scripts/session.sh` from the repository root. This changes the running books, sleeps between commands and includes command overhead. The sample ends with both markets closed. The script accepts a custom scenario path.

### Restart recovery

```bash
mkdir -p data
SIMX_JOURNAL=data/simx.journal cargo run --manifest-path exchange/Cargo.toml --locked --offline
```

Restart with the same command, listing file, default listing and initial AUTO setting. Use one writer per journal. The server checks each record and replays commands to rebuild books, clock and FIX state. Invalid or incomplete records stop startup. Preserve the file for inspection. Use a fresh path for a separate experiment. Without a journal all data is volatile.

Journals grow with activity and have no compaction or replication. User order history and identifiers remain in memory. Individual journal records are flushed before acknowledgment. A crash between an order and its outbound FIX report can leave a missing acknowledgment. Reconcile by order status and trade history before retrying. This is a local simulator with no exchange certification or latency guarantee.

### FIX 4.4 test profile

By default use SenderCompID BROKER (tenant 1, account 1) and TargetCompID SIMX. To run two trading sessions ALPHA and BRAVO and their read-only ALPHA_COPY and BRAVO_COPY sessions, start the server with the sample file.

```bash
mkdir -p data
SIMX_FIX_CONFIG=exchange/config/sessions.txt SIMX_JOURNAL=data/simx.journal cargo run --manifest-path exchange/Cargo.toml --release --locked --offline
```

Check connections from another terminal with `cargo run --manifest-path exchange/Cargo.toml -q --offline -- send SESSIONS`. Each sender has independent sequence numbers and only one active connection. A COPY session receives execution reports from its named trading session and can catch up after disconnect. Keep session names and account mappings stable across journal restarts.

Each line is `NAME TRADE tenant account password`, `NAME COPY source password` or `NAME MD password`. The sample uses a dash for unauthenticated loopback testing. For passwords use a private file such as data/sessions.key and send tag 554 on Logon. Use 16–256 printable ASCII characters without spaces or pipes. Traffic is plaintext.

Use SOH delimiters, valid BodyLength and CheckSum, and increasing MsgSeqNum starting at 1. Log on with 98=0 and 108 from 1 to 120 seconds. Optional 141=Y with sequence 1 resets transport sequences and resend history only. The resend window is 4096 messages. Set SIMX extension 9005=Y on Logon to cancel remaining orders submitted on that connection when it ends, including Logout.

| MsgType | Profile |
| --- | --- |
| D | New positive decimal 11 below 2^62, symbol 55, side 54 (1 or 2), quantity 38, type 40, price 44 and duration 59 |
| G | New 11, current 41, symbol, side, replacement total and replacement terms |
| F | New 11, current 41, 55 and 54 |
| H | Most recent 11 and 55 for an order status report |
| 8, 9, j | Execution reports, cancel rejects and business rejects |
| V | Market data request with ID 262, 263=0 snapshot, 1 subscribe or 2 unsubscribe |
| W, X, Y | Snapshot, incremental update and request rejection |

Limit orders (40=2) support DAY, GTC, opening, IOC, FOK, GTD and closing (59=0,1,2,3,4,6,7 respectively). GTD uses extension 9004 for the absolute simulation deadline in milliseconds. Protected market orders (40=1) require IOC or FOK and protection price 44. DAY stop market and stop limit (40=3 or 4) require trigger 99 and protection or limit 44. Use a fresh ClOrdID for every change within a trading session.

A trading session supports up to 1,024 concurrent subscriptions. Send V with 263=1 once per symbol for an initial W snapshot and subsequent server-pushed W or X updates. For market data request one symbol (146=1 and 55), depth 264 from 1 to 20 (0 selects 20), update type 265=0 full or 1 incremental and count 267 followed by entries 269=0 bid, 1 offer or 2 latest trade. Updates aggregate price levels and can skip intermediate ticks. Resubscribe after reconnect.

### Scheduled trading and trade export

Use `AT 60000 ALP CLOSE` and `AT 90000 ALP OPEN` on a fresh simulation to close and reopen at absolute simulation times in milliseconds. Inspect pending actions with SCHEDULE, remove one with UNSCHEDULE followed by its ID, and check results with SCHEDULELOG. Actions are one-shot and run as simulation time advances.

Stop the writer before exporting a journal or use a consistent copy. Use the same listing configuration as the server. CSV includes simulated fills against automatic liquidity.

```bash
cargo run --manifest-path exchange/Cargo.toml -q --offline -- export data/simx.journal > trades.csv
```

## One-shot demo and replay

```bash
cargo run --manifest-path exchange/Cargo.toml --locked --offline -- demo
```

The demo prints a trade for 40 at 9.90, a resting bid for 60 at 10.00, then a cancellation and empty depth. To replay the same input from a file, run the following from the repository root.

```bash
cargo run --manifest-path exchange/Cargo.toml --locked --offline -- ALP < exchange/scenarios/demo.txt
```

## Legacy single-book replay

Use ALP for a 0.01 tick or BET for 0.05. Quantities are positive whole shares. Times are nondecreasing virtual milliseconds. In interactive mode press Ctrl+D to finish on Unix.

```bash
cargo run --manifest-path exchange/Cargo.toml --offline -- BET <<'ORDERS'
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

Order IDs are unique across the session. REPLACE totals include previous fills and must exceed filled quantity. Use CANCEL to remove the remainder. Invalid input stops execution with a line number. CLOSE expires DAY orders. Start a new process for another session.

DAY limits rest until matched, cancelled or expired. IOC cancels any remainder. FOK requires enough eligible quantity for the entire order. MARKET requires a worst acceptable price and never rests. Orders from the same tenant and account cannot trade with each other.

Event lines begin with sequence and virtual time. TRADE fields are execution ID, resting order ID, incoming order ID, shares and price. Depth lines show aggregate shares per price, best first.

## Verify

Run `bash scripts/check.sh` for the workspace checks and integration suites. Individual commands are listed below.

```bash
python3 tests/architecture.py
bash scripts/check.sh
cargo run --manifest-path exchange/Cargo.toml --release --offline -- bench
bash scripts/build.sh
python3 tests/integration/smoke.py
python3 tests/integration/gateway.py
python3 tests/integration/market_data.py
python3 tests/integration/oms.py
```

The optional smoke test needs Python 3 and free loopback ports 19500 through 19502. The gateway test uses ports 19600 and 19601 and deliberately restarts SIMX. The market data test uses ports 19700 through 19702. The OMS test uses ports 19810 and 19811. Formatting and linting use rustfmt and Clippy. The benchmark times 100,000 alternating submissions with event formatting in memory. It excludes network and storage costs.

[MIT license](LICENSE)
