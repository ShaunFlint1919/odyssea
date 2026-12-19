# ai — benchmarks

Reproduce with `scripts/bench.sh` (A/B against older binaries with
`BASE_BIN=/path/to/old/target/bench-fast scripts/bench.sh`). Inputs are generated,
seeded, by the script.

**Method.** `bench-fast` profile (thin LTO). Every case was run 5 times, with the old and
new binaries alternating run by run, on a shared 4-core machine (load average 7–10 from
other builds, so absolute times are noisy). The table shows the median wall-clock time of
each process. All outputs (stdout, JSON, ASCII maps and dumps) are byte-identical to the
old binaries. Only the printed timings (`micros`, `ms`) differ, and the script masks them
when it diffs.

| tool / case | workload | before | after | speedup |
|---|---|---:|---:|---:|
| ai-pathbench `pathbench` | 512×512 map, 25 % walls, 150 cases × Dijkstra/A*/JPS | 3.98 s | 3.04 s | 1.30× |
| ai-pathbench `pathbenchw` | 512×512 weighted map (`. , ~ #`), 100 cases × Dijkstra/A* | 4.34 s | 3.46 s | 1.25× |
| ai-perception | 200×200 map, 20 guards, 3000 cases with hearing (A* each) | 0.68 s | 0.51 s | 1.33× |
| ai-crowd | 80×40 arena, 300 agents, 1500 ticks, 24 RVO samples | 2.65 s | 1.21 s | 2.18× |
| ai-influence | 256×256 map, 200 units, 3 teams, 200 iterations | 1.27 s | 0.76 s | 1.68× |
| ai-mcts `solve` | full solve of 4×4, k=4 | 0.28 s | 0.18 s | 1.55× |
| ai-mcts `solve` | Connect Four, depth 16 | 2.31 s | 1.57 s | 1.46× |
| ai-mcts `match` | Connect Four, mcts:4000 vs mcts:2000, 6 games | 0.73 s | 0.57 s | 1.27× |
| ai-goap | 24 facts, 60 actions, 4 goals, 400k node limit | 0.54 s | 0.41 s | 1.29× |
| ai-utility | 6 inputs × 13 steps (4.8 M exhaustive samples), 12 actions | 2.03 s | 0.58 s | 3.52× |
| ai-navgrid *(unchanged)* | 1024×1024, radii 0.4/1/2 | 0.32 s | 0.30 s | ≈1 |
| ai-flowfield *(unchanged)* | 1024×1024, 3 goals, 20k agents, ASCII + field JSON | 0.38 s | 0.40 s | ≈1 |

## What changed

- **ai-pathbench / ai-perception** (`pathbench.rs`, `common.rs`)
  - Each node's search state (g, parent, seen and closed generations) is now stored in one
    struct, so a relax touches one cache line instead of four arrays.
  - Neighbour expansion reads a precomputed legal-move bitmask per cell
    (`common::neighbor_masks`, the same rule as `Grid::for_each_neighbor`, in the same
    order). It no longer runs 8 bounds-checked `open()` tests plus the corner checks on
    every expansion.
  - The minimum tile cost and the masks are cached per map. They are rebuilt only when the
    grid passed in differs, checked with one `memcmp` per query. Before, `min_cost()`
    scanned the whole map on every query.
  - The heap and its tie-breaking are unchanged, so the expansion order, the `expanded`
    counts and the paths are identical.
- **ai-crowd** (`crowd.rs`): each agent's neighbours are gathered once per tick, within
  the larger of the boids radius and the RVO radius. Before, the spatial hash was walked
  again for each of the up to 25 RVO candidate velocities. The gather is row-major, so
  filtering by the smaller radius yields exactly the order, and therefore the float sums,
  of the old dedicated scans. The RNG call sequence is unchanged.
- **ai-influence** (`influence.rs`): propagation uses the per-cell legal-move masks in a
  fixed 8-way loop with selects (an illegal move contributes `-inf` to the `max`). This
  replaces 8 bounds-checked `open()` tests plus the corner checks per cell per iteration.
  A first version that looped over the set bits was slower because of branch
  mispredictions, so it was replaced by this one.
- **ai-mcts** (`mcts.rs`, `common.rs`)
  - Win detection is now a bitboard shift-and test along 4 directions. It is restricted to
    lines through the stone just played, which is exactly the old rule.
  - Legal moves without gravity are listed by iterating the free bits of the board.
  - The alpha-beta transposition table uses a small Fx-style hasher with a 128-bit
    multiply fold (`common::FxHashMap`) instead of SipHash. Plain Fx clustered on
    bitboard keys and was slower than SipHash.
  - A unit test checks the bitboard detector against the old scan on random boards.
- **ai-goap** (`goap.rs`): the A* `best` map and the dead-action BFS set use `FxHashMap` /
  `FxHashSet`. They are never iterated, so the output order is unaffected.
- **ai-utility** (`utility.rs`): an exhaustive sweep only evaluates each curve at `steps`
  distinct inputs. Every consideration is now tabulated once (same `eval` results) and
  scored by lookup, with the products formed in the original order. Random sampling is
  unchanged.

## Tried and reverted

- **4-ary integer-key heap for pathbench.** It popped in the same order (it had a test
  against `BinaryHeap`), but A/B against the version without it showed 0.77×–0.91×.
- **Legal-move masks in `ai-flowfield`.** About 1.0×: the run is dominated by map parsing
  and the 2 M-element field JSON.

## Not optimized

- **ai-navgrid** (already linear BFS / flood fills).
- **ai-bt** (designer timelines are tiny; ticking is dominated by process start).
