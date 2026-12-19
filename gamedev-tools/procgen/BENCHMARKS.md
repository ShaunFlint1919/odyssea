# procgen benchmarks

Measured on the shared 4-core machine (load average ~5-8 from other builds)
with the `bench-fast` profile (thin LTO), median of 5 back-to-back runs;
before/after pairs were run back to back. Reproduce with `scripts/bench.sh`
(it builds the same kind of workloads: a seeded 6000-word syllable corpus,
200k grammar records, and the presets/sizes below).

Outputs are byte-identical to the pre-optimization build for the same inputs
and seeds: every `scripts/smoke.sh` output (PNG, WAV, MIDI, SVG, OBJ, JSON
included) and every workload output below (names JSON, puzzle JSON + PNG, SVG
and OBJ for all six L-system presets, variety report).

| Tool | Workload | Before | After | Speedup | What changed |
|---|---|---:|---:|---:|---|
| pcg-names | 2000 names, `--min-distance 0.25`, order 3, 6000-word corpus | 2.02 s | 0.65 s | 3.1x | the corpus similarity test uses `norm_distance_below`: it returns exactly `norm_distance(a, b) < min` but skips words whose length difference already rules it out and stops the Levenshtein DP once a whole row reaches the threshold (row minima never decrease). The threshold is found with the same float expression, so no rounding can differ |
| pcg-names | 50000 names, no distance check | 0.120 s | 0.093 s | 1.3x | Markov context tables and the seen / corpus sets use an Fx hasher (`src/fx.rs`) instead of SipHash; they are only looked up, never iterated |
| pcg-puzzle-gen | 128x128, density 0.45, 600 repair rounds (each a full line-logic solve) | 2.74 s | 1.79 s | 1.5x | line solver: known cells at both ends (up to the last EMPTY before the first UNKNOWN, and symmetric) are matched against the first/last clues directly and only the middle runs through the DP; fully known lines are just checked against their clue; the DP only visits (cell, clue) pairs that the minimum lengths of the clues before/after allow (all other entries are provably false) |
| pcg-lsystem | `plant` at 9 iterations (1.6M symbols, 392k segments), SVG + OBJ | 0.39 s | 0.22 s | 1.8x | SVG/OBJ text is built with `push_fixed` / `push_u64` instead of `write!`; `push_fixed` gives the same text as `{:.N}` (correctly rounded, ties to even, sign kept on negative values that round to zero) using integer arithmetic on the double's bits, and falls back to `write!` for huge or non-finite values; the OBJ no longer copies its vertex and line buffers into a third string |
| pcg-variety | 200k JSONL records (19 MB), `--field text` | 0.66 s | 0.39 s | 1.7x | frequency, bigram and per-field maps use the Fx hasher |

New tests: `norm_distance_below_matches_full_dp` (20k random word pairs times
9 thresholds), `line_solver_matches_reference_dp` (100k random lines and
partly known, sometimes inconsistent, states against the original DP kept
verbatim in the test), and `push_fixed_matches_core_fmt` (1.2M values,
including exact binary ties, subnormals, -0.0 and non-finite values, at
precisions 0-6, against `format!`).

Note on pcg-variety: the entropy sums walk a hash map. Before, that was
`std`'s randomly seeded `HashMap`, so the summation order changed on every
run; now it is the Fx map's fixed order. Results are rounded to 4 decimals
and were identical on all inputs tried.

## Not changed

- **pcg-sprites**: time goes to PNG encoding in the `image` crate.
- **pcg-grammar, pcg-items, pcg-quests, pcg-npc, pcg-music, pcg-palette,
  pcg-conlang**: generate small outputs in milliseconds; 200k grammar
  expansions take ~0.27 s, mostly output.
- **Incremental re-solve in the nonogram repair loop**: after a toggle the
  clues of one row and one column change, so earlier deductions are not
  valid; each repair round has to solve from scratch.
