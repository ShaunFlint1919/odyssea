# Benchmarks: hot data structures

All numbers come from the `bench-fast` profile (release, opt-level 3, thin LTO)
on the shared 4-core build machine. Other agents were compiling at the same
time, so absolute times vary by roughly ±20% between runs; the ratios are
stable. To reproduce, run `scripts/bench.sh`.

**The output was identical before and after.** Every benchmark folds every
query answer into a checksum or state digest, and these matched before and
after each change:

* leaderboard: checksum `de89ee7130192b35` (100k/500k) and `f07d42cbf0309675` (1M/1M).
  All three engines agree with each other, and `verify` checks them against brute force.
* inventory: state digest and counters `5bc9ceaf9a3cbe65:(9966, 498, 5589, 11224)`.
  The `--json` replay report of a 1M-op log has the same md5 (`cc887c99…`) before and after.
  The unit test `optimised_replay_matches_reference` checks that the full `Report` and `State`
  are equal on five seeds. These logs include double spends, key conflicts and stack overflows.
* shard: the lookup checksums of all five strategies are unchanged, and the `analyze --json`
  output for 2M keys has the same md5 (`9ef9784b…`). The unit test
  `grouped_rendezvous_and_radix_ring_match_naive_lookup` compares the new lookups with the old
  ones on 200k keys with mixed shard capacities.

## Leaderboard (`be-leaderboard bench`)

The workload has a Zipf(0.9) player activity: 70% score updates (mostly small increments),
20% rank, 5% top-10, 5% around-me ±5 and 1% removals. The time per op includes the initial
fill of every player.

| engine | 100k players / 500k ops before | after | speedup | 1M players / 1M ops before | after | speedup |
|---|---:|---:|---:|---:|---:|---:|
| sorted-vec | 19 173 ns/op | 1 033 ns/op | **18.6×** | — | — | — |
| skip-list | 1 501 ns/op | 725 ns/op | **2.1×** | 4 031 ns/op | 1 123 ns/op | **3.6×** |
| treap (order-statistic) | 1 065 ns/op | 413 ns/op | **2.6×** | 2 264 ns/op | 635 ns/op | **3.6×** |

What changed:

1. **Packed `u128` sort key.** The inverted biased score sits in the high bits and the id in
   the low bits, so one integer compare replaces the `(Reverse<i64>, u32)` tuple compare.
2. **`FastMap`** (multiply-rotate hasher with a SplitMix finalizer) replaces SipHash for the
   `id → score` index on every engine.
3. **Sorted Vec: in-place move.** A score change does one `rotate` across the gap between
   the old and new position, instead of `remove` + `insert` shifting two tails. Bulk load is
   one `sort_unstable`. This change gives most of the 18× (the fill used to be O(n²)).
4. **Skip list: flat link arena.** `(next, span)` links for all nodes live in one `Vec` with
   `u32` spans, replacing two `Vec`s per node. Free slots are recycled per height. The level
   comes from the trailing ones of a single RNG word. Bulk load builds in O(n) by appending at
   each level's tail.
5. **Treap: iterative insert and erase.** The code descends while updating sizes and only
   splits or merges below the insertion point. Priorities are `u32`. Top-N and around-me use
   one in-order walk with an ancestor stack, replacing one `select` per entry. Bulk load is an
   O(n) Cartesian-tree build.

The treap remains the fastest engine for this mix. The skip list stays within about 2× of
it, and only the skip list supports a lock-free concurrent design.

A correctness note from before the baseline: the treap and the skip list first seeded their
RNG with the workload seed. Priorities then correlated with the generated scores, which made
the treap degenerate into a list (60 µs/op). Both RNGs are now salted. The baseline above
was measured after that fix.

## Inventory replay (`be-inventory bench`, 20k players, 500k ops)

| engine | time | throughput | speedup |
|---|---:|---:|---:|
| reference (string-keyed nested `HashMap`s, `BTreeMap` netting, allocating fingerprints) | 0.855 s | 0.58 Mops/s | 1.0× |
| optimised `replay` | 0.317 s | 1.58 Mops/s | **2.7×** (2.7–2.8× across runs) |

Both engines were timed in the same run. A run on a busier machine measured the reference
at 1.163 s against 0.414 s for the optimised replay (2.8×).

The end-to-end `replay --json` of a 1M-op JSONL file, including parsing, went from 3.58 s
to 1.85 s. JSON parsing now dominates.

What changed:

* Player and item names are interned to dense `u32` ids, borrowing from the input (no
  per-op `String` clones). Stacks are a dense `Vec<Slot>` per player, and each `Slot` stores
  the quantity together with the last debit, so the double-spend check needs no second map.
* The idempotency-key table is `FastMap<&str, u64>`, borrowing keys from the op slice and
  pre-reserved. Fingerprints are streamed through FNV, with no buffer allocation (the same
  value as before).
* Deltas are netted with a reused buffer, `sort_unstable` and a merge, replacing a
  `BTreeMap<(String, String), i64>` per op. The reference reports the first failure in
  (player, item) name order, and the optimised version chooses the minimum by name among
  failing entries, so incident text is identical.
* Minted and burned amounts and applied-op counters are kept in arrays indexed by id, and
  converted to `BTreeMap`s once at the end.

## Sharding (`be-shard`)

Lookups, with 64 shards, 160 virtual nodes and 5M keys:

| strategy | before | after | speedup |
|---|---:|---:|---:|
| ring (consistent hashing) | 27.6 ns | 6.5 ns | **4.2×** |
| weighted rendezvous (HRW) | 613.9 ns | 132.6 ns | **4.6×** |
| jump / modulo / range | 46.9 / 4.4 / 7.7 ns | 43.8 / 3.9 / 8.3 ns | unchanged (noise) |

`analyze` with 2M players × 5 strategies, which builds 15 placements and does 30M lookups:
1.30 s → 0.37 s (**3.6×**).

What changed:

* **Ring:** the hashes and owners are now parallel arrays, plus a 2¹⁶-entry radix table on the
  top 16 hash bits. A lookup binary-searches only one bucket, which holds about 0.2 points on
  average, instead of all 10 240 points.
* **Rendezvous:** shards are grouped by capacity. Inside a group `-c/ln(u)` is monotone in
  `u`, so the code takes the integer argmax first and calls `ln` once per group per key. With
  uniform capacities that is one call instead of 64. Ties resolve to the lowest shard index,
  as before.
* **analyze:** the base, +1-shard and −1-shard placements are independent, so they are
  assigned on three scoped threads (`std::thread::scope`).

## Not optimised (and why)

* Cloud-save merge, sessions, schema planning and receipts handle small inputs and finish in
  milliseconds.
* The fleet sweep runs 202 simulations × 3 regions × 2 880 minutes in about 0.1 s in debug.
* `be-idempotency` simulates 20k purchases in about 0.15 s in debug. Its heap of events is
  already O(log n) per event.
* `be-ratelimit-server` and `be-loadtest` measure real sockets. Their latency is bounded by
  the loopback round trip and by the deliberately simulated service time, not by the limiter.
  Buckets are sharded 16-way behind `Mutex`es.
