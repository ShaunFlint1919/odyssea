# genre-action — benchmarks

Reproduce with `scripts/bench.sh` (A/B against older binaries with
`BASE_BIN=/path/to/old/target/bench-fast scripts/bench.sh`). Inputs are generated,
seeded, by the script.

**Method.** `bench-fast` profile. Every case was run 5 times, with the old and new
binaries alternating run by run, on a shared 4-core machine (load average 7–10). The
table shows the median wall-clock time of each process. All outputs are byte-identical to
the old binaries.

| tool | workload | before | after | speedup |
|---|---|---:|---:|---:|
| ga-rhythm | 8-lane chart, ~55k notes (chords + 8 % holds) | 2.58 s | 0.13 s | 19.4× |
| ga-zone | 400×400 island, 8 phases, 20k players, `min_land_fraction = 0.93` | 1.10 s | 0.35 s | 3.20× |
| ga-gates *(unchanged)* | 1500 rooms, 40 abilities, 3000 edges, with trick | 0.24 s | 0.23 s | ≈1 |
| ga-sports-sim *(unchanged)* | 8 teams, 20k seasons | 0.10 s | 0.10 s | ≈1 |
| ga-survival *(unchanged)* | 3650 days | 0.03 s | 0.04 s | ≈1 |

## What changed

- **ga-rhythm** (`rhythm.rs`): counting fingers per chord rescanned every earlier note, so
  it was O(n²).
  - With finite note times, the earlier notes that can still count form a contiguous run
    (|Δt| < 1 ms, found by a short backward scan) plus holds that are still held.
  - The held holds are kept in an active list. Expired holds are dropped for good, since
    later chords are never earlier in time.
  - Charts with NaN or infinite times use the original scan, so odd inputs behave exactly
    as before.
  - A test compares both paths on random charts with chords, holds and negative lengths.
- **ga-zone** (`zone.rs`): `land_fraction` scanned the whole map for every candidate
  circle centre (up to 4000 samples per phase). It now scans the circle's bounding box
  plus a one-cell margin and applies the exact same per-cell test. A negative radius
  spans |r|, because `r*r` is what the test uses. The counts are integers, so they are
  identical.

## Not optimized

- **ga-gates.** The softlock search is O(rooms × abilities × (V+E)), but even a
  1500-room world takes 0.24 s.
- **ga-jump.** A 600×40 level takes 9 ms.
- **ga-sports-sim, ga-survival, ga-ttk, ga-framedata, ga-recoil, ga-production.** Each
  finishes in tens of milliseconds even on scaled-up inputs.
