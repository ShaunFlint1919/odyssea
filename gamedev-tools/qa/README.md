# gdt-qa: QA / testing tools for game development

Ten genre-agnostic command-line tools for game QA, written in Rust. They are
one Cargo workspace (`gdt-qa`), with a library (`src/lib.rs`, one module per
tool plus `common`) and ten thin binaries in `src/bin/`.

All tools are deterministic: anything random takes an explicit `--seed` and
uses the built-in SplitMix64 RNG (no `rand`). Most tools accept `--json` for
machine-readable output.

**Exit codes:** `0` = OK, `1` = check failed (problems found), `2` = usage,
I/O or parse error.

## Tools

| Binary | What it does | Fails (exit 1) when |
|---|---|---|
| `qa-input-fuzz` | Generates seeded input recordings (JSONL) biased toward edge cases: rapid toggles, simultaneous opposite directions, pause spam. Replays them on a built-in toy state machine, fuzzes many seeds, and `shrink`s a failing recording to a 1-minimal one with delta debugging (ddmin). | A replayed or fuzzed sequence triggers the toy machine's bug |
| `qa-soak` | Soak-log analyzer (`time_s,mem_mb,frame_ms,errors` CSV). Reports the memory-growth slope (OLS, warm-up skipped, r²) with a leak verdict, frame-time drift (median of the first vs the last 10%), error rate per hour, time to first error, and per-window stats. | Leak slope > `--max-mem-slope` (with r² ≥ `--min-r2`), drift > `--max-frame-drift`%, or errors/h > `--max-errors-per-hour` |
| `qa-crash-dedup` | Crash-report deduplication. Normalizes frames (addresses, offsets, line numbers, generics, Rust hashes, `module!` prefixes, runtime/system frames), then measures similarity as Jaccard blended with frame-level edit distance. Clusters by single linkage and prints stable signatures. | `--baseline` is given and new signatures appear |
| `qa-heatmap` | Turns playtest position logs (`session,t,x,y,event` with event `pos` or `death`) into a log-scaled coverage heatmap PNG. Finds unvisited regions (connected components) and death clusters (grid-accelerated DBSCAN). | Coverage < `--min-coverage`%, or a death cluster has more than `--max-death-cluster` deaths |
| `qa-screenshot-diff` | Perceptual screenshot regression: per-pixel YIQ delta, anti-aliasing detection in the style of pixelmatch, and ignore-region masks. Writes a diff PNG (red = diff, yellow = AA, blue = ignored). | Mismatch % > `--max-mismatch` |
| `qa-perf-regress` | Statistical perf comparison of two runs (`{"metric":[samples]}`). Uses a one-sided Mann–Whitney U test (tie and continuity corrected), a seeded bootstrap CI of the median delta, and Cliff's delta effect size. Supports `--higher-is-better` metrics. | A metric has p < `--alpha`, the CI excludes 0, and the change is ≥ `--min-change`% |
| `qa-config-fuzz` | JSON config mutator. Applies type flips, boundary numbers, missing keys, nulls, huge strings, hostile Unicode, empty containers, 200-deep nesting and duplicated elements. Writes N mutants plus `manifest.json`. `run` executes a loader command on each mutant. | The loader exits with a code outside `--allowed`, dies by a signal, or times out |
| `qa-flaky` | Flaky-test detector over several JUnit XML runs. It has its own minimal XML parser (comments, PIs, CDATA, entities). Reports per-test history, flip rate and fail rate, quarantine suggestions and newly failing tests. | Any test is newly failing, or the flaky count is > `--max-flaky` |
| `qa-progression` | Progression reachability tester (TOML: actions, XP curve, unlocks, achievements, player models). Runs a fixed-point static analysis for unreachable achievements (level caps, cycles, gated actions). Seeded Monte Carlo player simulation gives unlock rate and p50/p90 time-to-unlock. | An achievement is statically unreachable, or its simulated p50 is over `target_p50_minutes` |
| `qa-testplan` | Pairwise (all-pairs) test-matrix generator from TOML parameters with `[[exclude]]` constraints. Greedy AETG-style generation counts only feasible pairs, and reports coverage against the full and valid matrix. `verify` checks an existing CSV plan. | Pair coverage < 100%, a case violates an exclusion, or the case count is > `--max-cases` |

## Build and test

```bash
cd qa
cargo build
cargo test
cargo clippy --all-targets -- -D warnings
cargo fmt --all --check
scripts/smoke.sh          # runs every tool on pass/fail fixtures, prints "N checks passed"
```

Smoke outputs (PNGs, logs, mutants, plans) go to `qa/out/`.

## Example commands

Binaries are in the shared target dir (`../target/debug/`).

```bash
# Input fuzzing + shrinking
qa-input-fuzz fuzz --seed 1 --runs 300 --save-dir out/fails
qa-input-fuzz shrink fixtures/input/crash_seed5.jsonl --out out/min.jsonl
qa-input-fuzz run out/min.jsonl

# Soak analysis
qa-soak analyze fixtures/soak/leaky.csv --max-mem-slope 5 --max-frame-drift 10
qa-soak gen --seed 3 --hours 12 --leak 8 --out out/soak.csv

# Crash dedup against a baseline
qa-crash-dedup fixtures/crash/known_crashes.json --write-baseline out/baseline.json
qa-crash-dedup fixtures/crash/nightly_crashes.json --baseline out/baseline.json

# Coverage heatmap
qa-heatmap analyze fixtures/heatmap/poor_coverage.csv --bounds 0,0,200,100 --cell 10 --png out/heatmap.png

# Screenshot regression
qa-screenshot-diff compare fixtures/screens/baseline.png fixtures/screens/hud_change.png \
    --ignore 0,0,320,15 --diff-out out/diff.png

# Perf regression
qa-perf-regress compare fixtures/perf/base.json fixtures/perf/cand_slow.json --higher-is-better fps

# Config robustness
qa-config-fuzz gen fixtures/config/game_settings.json --out-dir out/mutants --count 100 --seed 7
qa-config-fuzz run out/mutants --allowed 0,1 -- ./my_loader --config {}

# Flaky tests (oldest run first)
qa-flaky fixtures/flaky/run1.xml fixtures/flaky/run2.xml fixtures/flaky/run3.xml \
    fixtures/flaky/run4.xml fixtures/flaky/run5.xml

# Progression
qa-progression fixtures/progression/balanced.toml --players 500 --seed 2

# Pairwise test plan
qa-testplan gen fixtures/testplan/compat_matrix.toml --out out/plan.csv
qa-testplan verify fixtures/testplan/compat_matrix.toml fixtures/testplan/incomplete_plan.csv
```

## Fixtures

`fixtures/` holds a passing and a failing input for every checker. The
synthetic ones were generated with the tools' own `gen` subcommands, so they
can be reproduced exactly:

```bash
qa-input-fuzz gen --seed 1 --frames 600 --out fixtures/input/clean.jsonl
qa-input-fuzz gen --seed 5 --frames 600 --out fixtures/input/crash_seed5.jsonl
qa-soak gen --seed 1 --hours 6 --interval 60 --out fixtures/soak/healthy.csv
qa-soak gen --seed 2 --hours 6 --interval 60 --leak 25 --drift 0.6 --errors-per-hour 4 --out fixtures/soak/leaky.csv
qa-heatmap gen --seed 1 --bounds 0,0,200,100 --sessions 12 --steps 250 --out fixtures/heatmap/good_coverage.csv
qa-heatmap gen --seed 2 --bounds 0,0,200,100 --sessions 12 --steps 250 --explore 0.45 --trap-deaths 30 --out fixtures/heatmap/poor_coverage.csv
qa-screenshot-diff gen --out-dir fixtures/screens
qa-perf-regress gen --seed 1 --samples 40 --out fixtures/perf/base.json
qa-perf-regress gen --seed 2 --samples 40 --out fixtures/perf/cand_same.json
qa-perf-regress gen --seed 3 --samples 40 --slowdown 7 --out fixtures/perf/cand_slow.json
```

The crash reports, JUnit runs, progression rules, test-matrix spec, sample
config and loader scripts were written by hand.

## Input formats

- **Input recording (JSONL):** `{"frame":12,"action":"left","down":true}`. Actions: left, right, up, down, jump, attack, pause.
- **Crash reports:** a JSON array of `{"id":"...","message":"...","stack":["frame", ...]}`. A baseline is a JSON array of signature strings.
- **Perf run:** `{"frame_ms":[...], "load_ms":[...]}`, with at least 3 samples per metric.
- **Progression TOML:** `max_level`, `level_xp_base`, `level_xp_growth`, `horizon_minutes`, plus `[[action]]`, `[[unlock]]`, `[[achievement]]` and `[[player_model]]` tables. See `fixtures/progression/balanced.toml`.
- **Test-plan TOML:** `[parameters]` with name = [values]. Each `[[exclude]]` rule forbids cases that match every key in it; a list value matches any of its entries.
