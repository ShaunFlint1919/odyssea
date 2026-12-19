# gdt-backend — game backend services tools

Eleven command-line tools for the server side of a live game: player inventory,
cloud saves, leaderboards, API rate limiting, server fleet sizing, auth
sessions, database migrations, sharding, exactly-once purchase grants and
load testing, plus store receipt reconciliation. They don't depend on any genre or engine. Matchmaking and
lobbies belong to a separate toolkit, so they are not here.

Every tool:

* uses `clap` (`--help` on every subcommand) and prints a text report or `--json`;
* exits **0** when its checks pass, **1** when a check fails, and **2** on a
  usage, IO or parse error;
* is deterministic: randomness comes from an explicit `--seed` through an
  in-crate xoshiro256** PRNG (no `rand`). Offline simulations run on a
  virtual clock;
* binds real servers to `127.0.0.1` only, and they stop after `--duration`.

| Tool | What it does | Core algorithm |
|------|--------------|----------------|
| `be-inventory` | Replays a JSONL op log (grant / consume / trade / craft) atomically with idempotency keys. It detects double spends, replayed ops and key conflicts, checks conservation (minted − burned = held) and can diff the result against a DB snapshot. It can also generate logs and run benchmarks. | Interned-id ledger with per-op validation, then apply. Double-spend classification over a look-back window. |
| `be-cloudsave` | Three-way merge of JSON saves with per-field policies (`counter`, `max`, `min`, `union`, `latest`, `ours`, `theirs`, `manual`), plus a simulation of devices going offline and syncing. | Vector clocks with recursive three-way merge. Compares whole-save last-write-wins against field merge. |
| `be-leaderboard` | Benchmarks a sorted Vec, an indexable skip list and an order-statistic treap on rank, top-N and around-me queries under heavy updates. Checks them against brute force and audits published rank CSVs. | Indexable skip list (span widths) and treap with subtree sizes, both in arenas. |
| `be-ratelimit-server` | A loopback API gateway (line protocol) with per-key token buckets and a closed-loop load generator that reports p50/p99 and rejections. Also compares token bucket, fixed window and sliding log offline. | Sharded token buckets, a tokio server and a client. Worst-window burst analysis. |
| `be-fleet` | Fleet autoscaling simulator: regional CCU curves with live events, server boot time, drain and cooldown, and reactive vs predictive buffers. It reports cost against queueing and finds the cheapest buffer that meets the SLA. | Minute-resolution sim with an AR(1) noise model and a parameter sweep. |
| `be-sessions` | Runs token lifecycle attacks (replay after logout, stolen refresh tokens, expiry grace, clock skew, unbounded sessions) against a policy, and audits real token event logs. | Virtual-clock auth server with rotation, reuse detection and revocation lag. |
| `be-schema-migrate` | Plans expand / migrate / contract steps between TOML schema versions so rolling deploys stay safe. It flags narrowing types, NOT NULL columns without defaults, and reads of dropped or missing columns. | Schema diffing, rename detection, and FK topological order (Kahn). |
| `be-shard` | Compares consistent hashing (with virtual nodes), jump hash, weighted rendezvous, modulo and range sharding on balance, data movement when adding or removing shards, and hotspots under Zipf traffic. | Ring with a radix index, jump hash, and weighted HRW. |
| `be-idempotency` | Simulates purchase → grant over an at-least-once queue with duplicates, reordering, visibility timeouts and producer/consumer crashes. Compares naive, dedup-check, dedup-first, atomic and transactional-outbox pipelines. | Discrete-event simulation with a lost/duplicate grant oracle. |
| `be-receipts` | Reconciles store receipts with the grant ledger. Flags lost purchases (paid, nothing granted), unbacked grants, receipt replays across accounts, product and price mismatches, sandbox receipts in production, late grants, and refunds whose grants were never revoked. | Hash joins on transaction id, with deadline and tolerance rules. |
| `be-loadtest` | Takes TOML scenarios (login → inventory → play → score) with concurrency ramps and per-step SLOs, runs them against a local stub service with a worker pool, and includes an offline capacity planner. | Tokio virtual users. Closed-loop asymptotic bounds (operational laws). |

## Build and check

```bash
cd gamedev-tools/backend
cargo build
cargo test
cargo clippy --all-targets -- -D warnings
cargo fmt --all --check
scripts/smoke.sh            # builds and runs every tool, prints "N checks passed"
```

Smoke and example outputs go to `out/`. Fixtures in `fixtures/` include at
least one failing input for every checker.

## Examples

```bash
B=../target/debug   # the shared target dir set by gamedev-tools/.cargo/config.toml

# Inventory: audit a log, compare with a DB snapshot, generate and benchmark
$B/be-inventory replay fixtures/inventory_ok.jsonl --config fixtures/inventory.toml --expect fixtures/inventory_snapshot_ok.json
$B/be-inventory replay fixtures/inventory_bad.jsonl --config fixtures/inventory.toml        # exit 1: double spend + key conflict
$B/be-inventory gen --players 5000 --ops 200000 --seed 7 --out out/ops.jsonl
$B/be-inventory bench --players 20000 --ops 500000

# Cloud saves
$B/be-cloudsave merge --base fixtures/save_base.json --ours fixtures/save_ours.json --theirs fixtures/save_theirs.json --policy fixtures/save_policy.toml
$B/be-cloudsave sim --devices 5 --steps 5000 --offline-rate 0.2 --strategy lww   # exit 1: lost coins and unlocks

# Leaderboards
$B/be-leaderboard bench --players 1000000 --ops 1000000 --engines skip-list,treap
$B/be-leaderboard verify --players 2000 --ops 50000
$B/be-leaderboard check --scores fixtures/lb_scores.csv --ranks fixtures/lb_ranks_bad.csv  # exit 1

# Rate limiting (real loopback server)
$B/be-ratelimit-server bench --duration 2 --conns 8 --keys 32 --rate 200 --burst 50 --slo-p99-ms 5
$B/be-ratelimit-server serve --port 7070 --duration 30 &
$B/be-ratelimit-server load --addr 127.0.0.1:7070 --duration 5
$B/be-ratelimit-server sim --algo fixed-window --rate 20 --burst 20               # exit 1: boundary bursts

# Fleet
$B/be-fleet optimize fixtures/fleet_ok.toml
$B/be-fleet sim fixtures/fleet_ok.toml --policy predictive --buffer 0.35 --demand-csv out/demand.csv

# Sessions
$B/be-sessions audit fixtures/session_policy_lax.toml                             # exit 1: replay windows
$B/be-sessions validate --policy fixtures/session_policy_strict.toml fixtures/tokens_bad.jsonl

# Schema migrations
$B/be-schema-migrate fixtures/schema_ok.toml
$B/be-schema-migrate fixtures/schema_bad.toml                                     # exit 1

# Sharding
$B/be-shard analyze --config fixtures/shards_ok.toml
$B/be-shard analyze --shards 32 --keys 2000000 --strategy ring,jump,rendezvous,modulo,range
$B/be-shard bench --shards 64 --lookups 5000000

# Exactly-once grants
$B/be-idempotency compare --purchases 50000
$B/be-idempotency sim --config fixtures/grants_dedup_check.toml                  # exit 1

# Receipts
$B/be-receipts --catalog fixtures/catalog.toml --receipts fixtures/receipts_bad.jsonl --grants fixtures/grants_bad.jsonl   # exit 1

# Load testing
$B/be-loadtest plan fixtures/loadtest_overload.toml                               # exit 1: saturated
$B/be-loadtest run fixtures/loadtest_ok.toml --duration 2
```

## Input formats

* **Inventory op log** (JSONL): `{"op":"grant","key":"k1","player":"p1","items":{"gold":10}}`,
  `consume`, `trade` (`from`, `to`, `give`, `take`) and `craft` (`recipe`, `times`).
  The config TOML holds `max_stack`, `[stack_limits]`, `[recipes.<name>]` (`inputs`, `outputs`)
  and `double_spend_window`.
* **Save policy** (TOML): `default = "latest"` plus `[fields] "dot.path" = "<policy>"`.
  The longest matching prefix wins. `latest` uses `updated_at` inside the value, or else `_meta.updated_at`.
* **Fleet** (TOML): `[server]` (capacity, boot/drain/cooldown minutes, cost), `[sla]`, and
  `[[regions]]` with `[[regions.events]]` spikes.
* **Session policy** (TOML): TTLs, `rotate_refresh`, `reuse_detection`, `check_revocation`,
  `revocation_cache_s`, `max_clock_skew_s`, `leeway_s` and `absolute_lifetime_s`. The token log is JSONL
  with `issue`, `use`, `refresh` and `revoke` events.
* **Schema** (TOML): `[[versions]]` with `tables.<t>.columns.<c> = { type, pk, nullable, default,
  renamed_from, fk, index }`, plus `reads` and `writes` per app version.
* **Shard plan** (TOML): `[[shards]] name, capacity` and optional `keys`, `skew`, `vnodes`, `strategies` and gates.
* **Grant scenario** (TOML): `strategy`, `purchases`, `consumers`, `dup_rate`, crash rates and timings.
* **Receipts / grants** (JSONL): `{transaction_id, platform, product, price, currency, purchased_at, refunded_at?, sandbox?}`
  and `{transaction_id, player, product, granted_at, revoked_at?}`. The catalog TOML lists `[products.<sku>] prices = { USD = 0.99 }`.
* **Load scenario** (TOML): `stages`, `[service]` (workers, `latency_ms`, `error_rate`), `[[steps]]` and `[slo]`.

See `BENCHMARKS.md` for the optimisation of the leaderboard, sharding and inventory hot paths.
