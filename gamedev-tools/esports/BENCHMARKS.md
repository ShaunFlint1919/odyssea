# esports — benchmarks

The Monte Carlo simulators (`esp-seeding`, `esp-ladder`) were optimised. Their
output is byte-identical before and after.

Reproduce with `scripts/bench.sh`. For an A/B run against older binaries, use
`BASE_BIN=/path/to/old/bench-fast scripts/bench.sh`. Add `RAYON_NUM_THREADS=1`
for single-thread numbers. The script generates its 64-team field, uses the
`bench-fast` profile (thin LTO), takes the median of `RUNS` (3) runs per binary
and diffs the full JSON outputs.

**Method.** All runs were on a shared 4-core machine with a load average of 5–6
from other builds, so absolute times are noisy. "Before" is the first
straightforward implementation, built with the same profile. Its seeding code
is kept in `seeding.rs`, and its season code in `ladder.rs`, as test-only
`reference` modules. Unit tests assert that the optimised simulators return
exactly the same counts (`optimised_simulator_matches_reference`).

| case | workload | before | after (4 threads) | speedup | after (1 thread) | speedup | output identical |
|---|---|---:|---:|---:|---:|---:|:---:|
| `seed64` | esp-seeding, 64 teams, Bo3 + Bo5 final, standard/random/protected, 3 × 200k trials | 7.67 s | 0.11 s | 72× | 0.19 s | 37× | yes |
| `seed20` | esp-seeding, 20-team fixture, 4 methods, 4 × 500k trials | 8.86 s | 0.18 s | 50× | 0.37 s | 25× | yes |
| `ladder50k` | esp-ladder, 50 000 players × 200 days × 8 seasons | 4.27 s | 1.27 s | 3.4× | 3.60 s | 1.27× | yes |
| `ladder32r` | esp-ladder, 5 000 players × 60 days × 32 seasons | 0.47 s | 0.14 s | 3.5× | 0.39 s | 1.21× | yes |

## What changed

### esp-seeding (`seeding::simulate`)

* **Before.** Every trial cloned team-name `String`s into the bracket. It looked
  up ratings and indices in `HashMap<String, _>` and computed
  `series(elo_expect(..), best_of)` for every match: a `powf` plus the
  binomial series sum. It allocated a new `Vec` for each round, and it counted
  results in a `HashMap<String, [u64; 4]>`.
* **After.** A `Sim` struct is built once per method. It holds:
  * two `n × n` series-probability tables (for normal rounds and the final).
    They are filled with the same function, so the values are bit-identical.
  * the bracket-position table.
  * the base seed list (`u32` team indices).

  A trial copies the seed list, shuffles it with the same RNG calls (the same
  permutation, because a shuffle depends only on the length and the stream),
  and plays the rounds in place in one reused `alive` buffer (`u32::MAX` marks
  a bye). The counters are flat `u64` slices.
* **Parallel.** Trials are split into 4096-trial chunks that run on rayon. The
  original design already gave each trial its own RNG stream
  (`Rng::stream(seed, trial)`), and the counts are integers, so the reduction
  is exact in any order.

### esp-ladder (`ladder::season` / `ladder::simulate`)

* **Before.** Each day allocated the queue and the `played` flags and sorted
  `(f64, idx)` with a stable comparison sort. It cloned each `Player` to apply a
  result, called `elo_expect` (a `powf`) twice per match, and scanned the tier
  list to find the tier of every idle player.
* **After.**
  * The queue holds `(u64 key, u32 idx)`. The key is an order-preserving map of
    the MMR: `-0.0` is folded into `+0.0`, then the sign bit is flipped or the
    bits are complemented. A stable LSD radix sort (11-bit digits, skipping
    digits on which every key agrees) orders it. Equal MMRs therefore stay in
    push (index) order, exactly as with the stable comparison sort. A unit test
    checks this against `sort_by` on keys that include ties, ±0 and negatives.
  * Queue, scratch and `played` buffers are reused across days.
  * Players are updated in place, through `split_at_mut`.
  * A table maps each division to its tier.
  * The true-skill outcome draw `u < elo_expect(skill_a, skill_b)` first
    compares `u` with `s_a / (s_a + s_b)`, where `s_i = 10^(skill_i / 400)` is
    computed once per player. That ratio is within ~1e-15 of the exact value.
    When `|u − approx| ≤ 1e-9` the exact `powf` formula decides, so every
    outcome is the same as before. The MMR expectation still uses the exact
    formula, because its value feeds the rating update.
* **Parallel.** Seasons (replicas) run on rayon. Their `SeasonStats` are
  collected in replica order and summed serially, so the floating-point
  correlation sum is accumulated in the same order as before.

The ladder is bound by the exact `powf` in the MMR update and by memory
traffic over the player array. Its single-thread gain is therefore modest. Most
of the speedup comes from running seasons in parallel.
