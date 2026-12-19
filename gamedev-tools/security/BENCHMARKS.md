# security benchmarks

Measured on the shared 4-core machine (load average ~5-8 from other builds)
with the `bench-fast` profile (thin LTO), median of 5 back-to-back runs (7
for the economy audit). Before/after pairs were run back to back. Reproduce
with `scripts/bench.sh` (it generates the same kind of workloads; the data
tree is random bytes, so hashes differ but sizes match).

Outputs are byte-identical to the pre-optimization build for the same inputs
and seeds: every `scripts/smoke.sh` output (except the printed "hashed ... in
X ms" timing), all workload outputs below, and `scripts/gen-fixtures.sh`
still reproduces the committed fixtures byte-for-byte. SHA-256 still passes
the NIST vectors, the million-`a` streaming test and the RFC 4231 HMAC
vectors, and a new test checks it against a plain reference implementation
for every length 0..300 and seven update split sizes.

| Tool | Workload | Before | After | Speedup | What changed |
|---|---|---:|---:|---:|---|
| sec-rate-limit tune | 4.7M requests (600 legit + 4 abusers, 1200 s), 110 token-bucket candidates per endpoint | 31.0 s | 4.17 s | 7.4x | per-endpoint requests pre-mapped to `(t, dense client index)` once; each grid candidate replays into a flat `Vec` of bucket states (same float expression) instead of a `HashMap<(&str,&str)>` plus a `HashMap<(String,String)>` that cloned two strings per request |
| sec-collusion detect | 300k duels + 30k 8-player FFA matches (118 MB JSON) | 4.83 s | 3.44 s | 1.4x | player ids interned to `u32` in sorted string order; pair maps keyed by `(u32, u32)` in an Fx hash map, then sorted (same visiting order and float summation order as the old `BTreeMap<(String, String)>`); O(1) per-match team / shared-match bookkeeping instead of a per-match `BTreeMap` and `BTreeSet` of cloned keys. The rest is JSON parsing |
| sec-collusion detect | 30k FFA matches only | 2.40 s | 1.12 s | 2.1x | same |
| sec-rate-limit simulate | 4.7M requests (222 MB JSON) | 1.82 s | 1.61 s | 1.13x | one slot per (client, endpoint) found through an Fx map of `&str` pairs; output strings allocated once per slot rather than twice per request. The rest is JSON parsing |
| sec-integrity manifest | 230 MB in 3150 files, 1 thread | 1.29 s | 1.02 s | 1.27x | SHA-256 compression fully unrolled with a rolling 16-word schedule and register renaming; padding written straight into the block buffer (was up to 64 one-byte `update` calls per digest, which also speeds every HMAC and Merkle node); one reusable 1 MiB read buffer per worker thread instead of a fresh 64 KiB `Vec` per file |
| sec-integrity manifest | same, 4 threads | 0.95 s | 0.84 s | 1.13x | same (the shared machine limited parallel scaling) |
| sec-economy-audit audit | 1M transactions, 3000 accounts (101 MB JSON) | 1.31 s | 1.14 s | 1.15x | lookup-only `HashMap`/`HashSet`s (balances, owners, sources, Tarjan bookkeeping) switched to the Fx hasher; none of them is iterated, so order cannot leak into output |

`common.rs` gained `FxHasher`, `FxMap` and `FxSet` (no new crates).

## Determinism fix in `sec-rate-limit simulate`

The old `classify` walked a `HashMap` with a random per-process seed, so when
two endpoints of a client tied on rejection ratio (very common: every client
with zero rejections) `worst_endpoint` changed from run to run (six runs of
the old binary on `fixtures/requests-legit.json --json` gave six different
outputs). It now visits `(client, endpoint)` in sorted order, so ties
resolve to the alphabetically first endpoint and the output is stable. All
other fields are unchanged (verified on the 4.7M-request workload).

## Not changed (gain < 5% or parse-bound)

- **sec-aim-stats analyze, sec-speed check, sec-report-triage triage**: time
  is dominated by JSON parsing (190 MB / 72 MB / 9 MB inputs). Running the
  per-player analysis in parallel was tried and gave < 5%, so it was reverted.
- **sec-config-harden, sec-input-validate, sec-save-sign**: work on small
  config/save files; save-sign gets the cheaper SHA-256 padding for free.
- **SHA-NI / SIMD SHA-256**: needs `std::arch` intrinsics, which are `unsafe`
  (`unsafe_code = "forbid"` stays).
