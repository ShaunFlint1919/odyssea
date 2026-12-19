# genre-strategy benchmarks

Measured on the shared 4-core machine with the `bench-fast` profile (thin LTO),
median of 5 back-to-back runs. The machine was shared with other builds, so
absolute numbers are noisy; the before/after pairs were run back to back.
Reproduce with `scripts/bench.sh` (it generates the same workloads).

All outputs are byte-identical to the pre-optimization build for the same
inputs and seeds (checked on the workloads below and on every `scripts/smoke.sh`
output).

| Tool | Workload | Before | After | Speedup | What changed |
|---|---|---:|---:|---:|---|
| gs-puzzle-solve | 3 hand-made levels, 6.2M BFS states (`--max-states 20000000`) | 8.12 s | 2.27 s | 3.6x | `HashMap<Vec<u16>, u32>` + `Vec<Vec<u16>>` replaced by a flat `u16` state arena with an open-addressing FxHash index (32-bit hash tag per slot, so mismatches rarely touch the arena); no per-state allocation; per-direction neighbour tables instead of div/mod in `step` |
| gs-boardgame | Ford Crossing at depth 4, 200 games | 8.89 s | 2.48 s | 3.6x | root search uses a lower bound of `best - 1` (scores below the current best are never used, scores `>= best` stay exact, so ties and RNG draws are identical); interior nodes order moves best-first by a one-ply static eval (allocation-free insertion sort) |
| gs-boardgame | Ridge Lines at depth 4, 40 games | 33.5 s | 4.60 s | 7.3x | same |
| gs-boardgame | Pebble Drop at depth 14, 200 games | 0.67 s | 0.57 s | 1.2x | same (tiny tree; ordering overhead nearly cancels) |
| gs-match3 | 12x12, 5 colours, 40 moves, 3000 trials | 1.02 s | 0.88 s | 1.15x | run-length scan over row slices / column strides instead of per-cell `at()` |

A new unit test (`ordered_alpha_beta_matches_plain_minimax`) checks the ordered
alpha-beta against a plain minimax reference, and `state_set_dedupes_across_growth`
covers the solver's state index.

## Not changed

- **gs-deck, gs-roguelike-run, gs-tactics**: already allocation-free in their
  inner loops (and the latter two already run trials in parallel with
  per-index RNG streams). Their cost is dominated by RNG draws that must stay
  in the same order (e.g. the full Fisher-Yates shuffle per deck trial), so no
  change reached the 5% bar without altering results.
- **gs-techtree, gs-idle, gs-td-waves, gs-card-balance**: deterministic
  analyses that finish in a few milliseconds on any realistic input.
- **Transposition table in minimax**: skipped. Depth-dependent win scores and
  fail-soft bounds make it easy to change a returned score, and the
  ordering + root window already gave 3.6x-7x.
