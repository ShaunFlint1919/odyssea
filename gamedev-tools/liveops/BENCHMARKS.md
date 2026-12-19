# liveops: performance notes

All optimisations keep outputs **byte-identical** for the same inputs and seeds. They were
checked by diffing `scripts/smoke.sh` outputs against a pre-optimisation baseline, and by
diffing old and new binaries on 31 workloads. Those workloads include corrupted streams, a
JSONL edge-case file (duplicate keys, escaped keys, out-of-range numbers, trailing garbage,
non-object lines, lone surrogates, deep nesting), every generator mode, and fixtures.

**Pre-existing nondeterminism (not introduced here):** `ops-retention`'s
"D1 95% bootstrap CI" differs between runs even with the original code. Cohort users are
collected by iterating a randomly seeded `std::HashMap`, and the bootstrap resamples by
index. That map is deliberately left unchanged. All other retention fields match the
baseline exactly.

## How to measure

```bash
scripts/bench.sh            # builds with --profile bench-fast, median of 5 runs per workload
BIN=/path/to/old/bin scripts/bench.sh   # time a saved baseline build
```

Inputs come from `scripts/bench/` (a 12k-player × 365-day economy and a deep-pity loot
banner) or are generated into a temp dir: a 1.16M-event stream (20k users × 60 days) made
by the binary under test, a 200k-row revenue CSV made with awk, and a 300k-row
leaderboard.

The numbers below were taken back to back (old, then new) on a shared 4-core machine at
load average 5–11, so expect ±10% noise. Each figure is the median of 5 runs.

## Results

| Tool / workload | Before | After | Speedup |
|---|---:|---:|---:|
| `ops-events gen` 20k users × 60 days (1.16M events) | 5814 ms | 1133 ms | **5.1×** |
| `ops-economy` 12k players × 365 days | 2138 ms | 442 ms | **4.8×** |
| `ops-retention` 1.16M events | 3665 ms | 1416 ms | **2.6×** |
| `ops-events validate` 1.16M events | 4646 ms | 1938 ms | **2.4×** |
| `ops-funnel` 1.16M events | 3501 ms | 1444 ms | **2.4×** |
| `ops-leaderboard scan` 300k players | 169 ms | 110 ms | **1.5×** |
| `ops-loot` banner, 2M Monte Carlo trials | 666 ms | 631 ms | 1.06× |
| `ops-loot` deep pity (hard 2000), 200k trials | 1286 ms | 1242 ms | unchanged (RNG-bound) |
| `ops-abtest welch` 200k rows, 1000 bootstrap resamples | 797 ms | 785 ms | unchanged (RNG-bound) |
| `ops-abtest peek` 50 looks × 200k sims | 282 ms | 270 ms | unchanged (RNG-bound) |

## What changed

### Event generator (`events::generate`)
Events used to be built as `serde_json::Value` maps (`json!`). The stable sort then looked
up `e["ts"]` in a BTreeMap on every comparison. Events are now a typed `GenEvent` with
props kept sorted by key. A hand-written `Serialize` emits the same keys in the same
(sorted) order, with the same integer and `ryu` float formatting. Ids are written with
`collect_str`, without temporary strings. The output goes to one reused byte buffer.
Corruption edits (email insertion into props, platform, ts, removing `user_id`, version)
are applied to the typed event with map semantics (insert-or-replace in key order).

### Validation (`events::validate`)
* Lines are parsed one at a time (`common::jsonl_lines`) instead of collecting every
  parsed `Value` first.
* The PII scan walks the object in place. Before, it cloned the whole event per line, and
  it formatted a dotted path for every key. Paths are now built only on a hit, with the
  old rules (including empty keys).
* Denylist lookups do not allocate unless a key has ASCII uppercase.
* `last_ts` and `seen_ids` use `FxHashMap`/`FxHashSet` (Fx mixing plus a SplitMix
  finaliser, which matters for ids like `e0000001` that differ only in their high bytes).
  Lookups are by `&str` with no per-event `String` clones.
* The event name is borrowed, and the per-event and per-kind tallies use
  `get_mut` before inserting. The error and warning buffers are reused.

### Typed loader for funnel and retention (`events::parse_events`)
An `Envelope` deserializer keeps only `user_id`, `event`, `ts` and `props`. Every other
value goes through a `Skip` visitor on the same `deserialize_any` path as
`serde_json::Value`, so syntax and number-range errors are identical, but nothing is
allocated. A repeated key keeps its last value, as in a `Value` map. Fields are moved out,
not cloned.

### Retention (`retention::analyze`)
The lookup-only maps (`active`, per-day DAU sets, per-user revenue) use Fx hashing, and the
DAU sets are hash sets (only their size is read). `install` stays on std `HashMap` on
purpose, because its iteration order feeds the CI noted above.

### Economy simulation (`economy::simulate`)
* Currency indices are resolved once, instead of `BTreeMap<&str, _>` lookups per flow per
  tick.
* Flows are split by tick kind up front, keeping declaration order and therefore RNG draw
  order.
* The `(1 + growth)^day` factors come from a per-flow table built with the same `powi`
  call.
* The per-archetype sink chances are precomputed with the same expression.
* The per-day `Vec` of ticks and the per-player balance `Vec` are no longer allocated.

### Statistics (`common::percentile`, used by median, MAD and bootstrap)
`percentile` uses `select_nth_unstable_by(total_cmp)` plus a min over the upper partition
instead of a full sort. Under `total_cmp` the k-th element is a unique bit pattern, so the
result is identical.

### Loot Monte Carlo (`loot::simulate`)
`p_hit(c)` for every counter value and both hit splits are precomputed, and the mean is a
running sum in trial order. That is the same summation as `mean(&counts)`, without the
`Vec`.

## Tried and reverted
* **Loot exact DP:** hoisting per-state constants and using flat reused buffers was within
  noise, because the DP takes about 30 ms and Monte Carlo dominates.
* **`ops-abtest peek`:** a precomputed `sqrt` table was within noise; `normal()` dominates.
* **Welch and bootstrap, loot Monte Carlo:** the remaining cost is the RNG stream itself
  (1–2 draws per step, with a serial state dependency), which must be reproduced exactly.
