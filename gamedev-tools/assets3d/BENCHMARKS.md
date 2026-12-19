# Encoder benchmarks (BC1/BC3 cluster fit, ETC1/ETC2)

Reproduce with `scripts/bench.sh [SIZE] [ROUNDS]`. It builds the `bench-fast`
profile (opt-level 3, thin LTO; see `../.cargo/config.toml`), generates a
synthetic photo-like PNG with `a3d-fixtures --bench-size` (gradients, 40 soft
discs, ±12 noise), then times the **reference** search
(`a3d-bc1 --method cluster-ref`, `a3d-etc2 --reference`) and the
**optimised** search alternately, keeping the best of N rounds for each. That
way load from other jobs on the shared machine hits both sides equally. The
script fails if the two outputs differ by even one byte.

The reference paths are the original, pre-optimisation implementations. They
stay in the library as the benchmark baseline and as test oracles
(`bc1::tests::cluster_matches_reference_and_beats_range`,
`etc2::tests::bounded_search_matches_reference`, 600 + 800 randomised blocks
including near-flat blocks with many ties).

Machine: 4-core Intel Xeon @ 2.10 GHz shared with other builds (load average
3–7 during the runs), rustc 1.97.0. Image 512×512, which is 16 384 blocks.

## Single thread (`RAYON_NUM_THREADS=1`), best of 3

| encoder | before (ms) | after (ms) | speedup | output hash | identical |
|---|---|---|---|---|---|
| BC1 cluster fit | 1020.2 | 157.5 | **6.48×** | 0701380ef10af5ef | yes |
| BC3 cluster fit | 1019.5 | 160.0 | **6.37×** | fbdf73ec8d62f8d7 | yes |
| ETC2 (±1 search, planar) | 1219.4 | 340.2 | **3.58×** | 5910794b49eed465 | yes |
| ETC1 (±1 search) | 1223.4 | 335.6 | **3.65×** | 5910794b49eed465 | yes |
| ETC2 `--fast` | 51.3 | 27.5 | **1.87×** | a49bcd7647246659 | yes |

Throughput after: BC1 cluster about 1.7 MPix/s and ETC2 about 0.77 MPix/s
per core. BC1 range fit runs at about 42 MPix/s and was not changed.

## 4 threads (rayon over block rows), best of 3

| encoder | before (ms) | after (ms) | speedup |
|---|---|---|---|
| BC1 cluster fit | 259.6 | 40.4 | 6.43× |
| BC3 cluster fit | 259.9 | 41.1 | 6.32× |
| ETC2 (±1 search, planar) | 305.9 | 86.6 | 3.53× |
| ETC1 (±1 search) | 306.7 | 85.4 | 3.59× |
| ETC2 `--fast` | 13.5 | 7.3 | 1.84× |

Rows are encoded independently, so the output is the same for any thread
count.

## Byte-identity check against the original binary

Before any optimisation, the original `bench-fast` binaries encoded 28
outputs: {bench 512², gradient, alpha, noise} × {BC1 range, BC1 cluster,
BC3 range, BC3 cluster, ETC2, ETC1, ETC2 fast}. Those outputs were saved and
compared with `diff -r` after each optimisation step, and all 28 files
stayed identical. The original single-run timings from that binary (BC1
cluster 1087.6 ms, BC3 1039.9 ms, ETC2 1211.8 ms, ETC2 fast 51.8 ms) agree
with the interleaved reference column above.

## What changed

### BC1/BC3 cluster fit (`src/bc1.rs::cluster_endpoints`)

The search is the same exhaustive one over all 969 ordered 4-cluster splits
of the 16 pixels, sorted along the principal axis. Every step is exact, so
the chosen endpoints never change:

1. **Integer prefix sums.** With weights ×3, `Xa = P[i]+P[j]+P[k]` and
   `Xb = 3·P[16] − Xa`, so each split costs O(1) instead of a 16-pixel pass.
2. **Shared per-split constants.** The normal-equation terms `a2, ab, b2,
   det` and `3/det` depend only on cluster sizes, so they are computed once
   in a `OnceLock` table instead of once per block.
3. **Lookup-table 5:6:5 quantisation plus branchless exact rounding.** This
   replaces `f32::round`, which compiles to a libm call on baseline x86-64.
   It is checked against `round()` on 100k values and the edge cases.
4. **Exact lower-bound pruning.** The continuous least-squares minimum of a
   split is `−9·num/det`, all in integers, and quantised endpoints can only
   score worse. A split whose bound already exceeds the best error is
   skipped. The check is an integer cross-multiply, with no floating-point
   tolerance.
5. **Best-first seeding.** A first pass computes every bound and evaluates
   the split with the lowest bound first, so pruning is tight from the
   start. Ties are broken by enumeration index, which reproduces the
   first-strict-minimum of the sequential scan.

### ETC1/ETC2 (`src/etc2.rs::fit_subblock_fast`)

Same candidates (27 base colours × 8 tables per sub-block, both flips,
individual and differential modes) and the same selection rule:

1. **Centre-first ordering with index tie-breaks.** The quantised average
   colour is tried first, then the other 26 in order. A candidate beats the
   current best if it has lower error, or equal error and a lower
   enumeration index.
2. **Bounded early exit.** A candidate's pixel loop stops as soon as its
   running error can no longer win. Codes are recomputed only for the winner.
3. **Clamp-free closed form.** When no palette entry can leave [0, 255],
   `Σ_c (B_c+m−p_c)² = D² + m(2d+3m)`, and the minimum over
   {±a, ±b} is `D² + min(3a²−2a|d|, 3b²−2b|d|)`. `d` and `D²` are computed
   once per base colour instead of once per table. Bases that might clamp
   use the exact clamped loop, with the 12 palette values hoisted out of the
   pixel loop.
4. Generic `F: Fn` instead of `&dyn Fn` for the differential constraint.
