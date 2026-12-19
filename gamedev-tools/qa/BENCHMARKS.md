# Benchmarks

Reproduce with `scripts/bench.sh` (bench-fast profile; `BIN=<dir>` times other binaries on
the same generated inputs). Median wall time of 5 runs on a shared, loaded 4-core machine,
so expect ±15% noise. All outputs (reports, JSON, CSV, PNG) are byte-identical before and
after for the same inputs and seeds, on the smoke fixtures and on every workload below.

| Tool | Workload | Before | After | Speedup |
|---|---|---:|---:|---:|
| qa-crash-dedup | 4000 crash reports (default threshold 0.7) | 3149 ms | 361 ms | 8.7x |
| qa-perf-regress | `compare`, 3 metrics × 20,000 samples, 2000 bootstrap iterations | 8849 ms | 1314 ms | 6.7x |
| qa-testplan | `gen`, 20 parameters × 10 values (18,998 pairs) | 1177 ms | 214 ms | 5.5x |
| qa-progression | `balanced.toml --players 20000` | 5475 ms | 1112 ms | 4.9x |
| qa-heatmap | `analyze` 2M position rows + PNG | 536 ms | 435 ms | 1.2x |

What changed:

- **qa-crash-dedup**: frames are interned to integer ids. Jaccard uses sorted id lists and the
  edit distance runs on one row of ids, with the same counts and float expressions. Pairs
  that are already in the same single-linkage component are skipped, since they cannot change
  the partition.
- **qa-perf-regress**: Cliff's delta counts pairs with two binary searches per sample over the
  sorted baseline (O(n log n) instead of O(n·m)). `percentile`/`median` use selection
  (`select_nth_unstable_by` with `total_cmp`) instead of a full sort, and the bootstrap takes
  medians in place on its resample buffers. A unit test checks the selection percentile
  bit-for-bit against the sort-based definition.
- **qa-testplan**: gain counting looks pairs up in a dense table instead of a `BTreeSet`, and
  the completability check reuses the candidate case instead of cloning it (`completable`
  restores it).
- **qa-progression**: the per-minute player simulation resolves actions, unlocks and
  achievements to dense indices once (`Vec<bool>`/`Vec<u64>` state instead of string-keyed
  B-trees). Level thresholds and `exp(-rate)` are computed once, and the RNG call sequence
  is unchanged.
- **qa-heatmap / qa-soak**: CSV rows are split into a fixed-size array instead of a `Vec` per
  line (qa-soak gains only ~5%: it is dominated by float parsing).

Not optimized: `qa-screenshot-diff` (a 2048×1536 compare takes ~60 ms), `qa-flaky`,
`qa-input-fuzz` and `qa-config-fuzz` (sub-second at 12 × 4000-test runs, 20,000 fuzz runs and
the fixture configs; config-fuzz `run` time is the spawned loader processes).
