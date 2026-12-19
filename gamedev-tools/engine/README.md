# gdt-engine: engine core and runtime-systems tools

This workspace holds ten command-line tools for benchmarking and analyzing the
runtime systems a game engine is built on: ECS storage, allocators, job
scheduling, frame profiling, spatial indices, math kernels, serialization,
hot-reload planning, event queues and string interning. The tools don't
assume any genre.

Every tool checks its own results before reporting speed. For example, the
three ECS layouts must produce bit-identical positions, the spatial indices
must match brute force exactly, and the event queues must deliver every event
in order. Each measured case reports median and p95 **ns/op**. The tools also
work as CI performance gates through `--max-ns-per-op`.

The code is safe Rust only (`unsafe_code = "forbid"`). The speed comes from
data layout: SoA columns, CSR adjacency, preallocated arenas, inline AABBs,
tagged hash slots and batched atomics. Measured loops don't allocate, except
in the baselines whose point is to allocate (`Vec<Box<T>>`, JSON decode,
`HashMap<String>`).

## Tools

| Binary | What it does |
|---|---|
| `eng-ecs-bench` | Compares archetype SoA, sparse-set and array-of-structs ECS storage on three workloads: integrate `pos += vel`, a filtered query (`Health && !Frozen`) and add/remove churn. Checks that all three layouts produce bit-identical results. |
| `eng-alloc-bench` | Compares a bump arena, a free-list pool and a generational slab against the `Vec<Box<T>>` baseline. Measures bulk alloc, churn and iteration, plus fragmentation (address scatter), stale-handle detection and double-free rejection. |
| `eng-jobs` | Runs a work-stealing job-graph scheduler: a persistent std-thread pool with per-worker deques and `try_lock` stealing. Takes a TOML task DAG or a random one. Reports the critical path, the list-schedule speedup prediction against the measured speedup, and the per-task scheduling overhead. Detects cycles and verifies dependency order. |
| `eng-frame-profile` | Analyzes Chrome-trace JSON (`X` events or `B`/`E` pairs). Reports self and inclusive time per scope, the hottest call paths, frames over budget and p95 frame time, and can write flamegraph folded stacks. Can also generate a synthetic trace. |
| `eng-spatial` | Compares 2D spatial indices: a uniform grid (CSR, reference-point dedupe), an implicit loose quadtree and a binned-SAH BVH. Covers AABB queries and nearest-hit raycasts, and checks that every index matches brute force exactly (ties broken by id). |
| `eng-math-bench` | Benchmarks mat4 point transforms in AoS vs SoA, f32 vs Q16.16 fixed point, and vector normalization with `sqrt` vs fast inverse sqrt (1 or 2 Newton steps). Reports max absolute and relative error against an f64 reference. |
| `eng-serialize` | Compares serde JSON with a custom compact binary format (LEB128 varints, zigzag, bit-packed flags, length-prefixed records) on a game-state schema. Checks size, encode/decode speed, round-trip equality, v1↔v2 version tolerance and rejection of truncated input. |
| `eng-hotreload` | Plans hot reloads without watching files: hashes content (XXH64) against a manifest, expands changes through the dependency graph (TOML) into the minimal reload set, orders it dependencies first, detects cycles and writes a new manifest. |
| `eng-event-bus` | Compares event queues: a frame double-buffer, a lock-free SPSC ring (atomic slots, batched publish) and std `mpsc` bounded and unbounded channels. Includes ordering checks, loss checks and drop-on-full accounting. |
| `eng-string-intern` | Compares an arena interner (tagged open addressing) with `HashMap<String,u32>` (SipHash and FNV). Benchmarks FNV-1a 32/64 and XXH32/64 hashing, and reports hashed-ID collisions at chosen bit widths alongside the birthday-bound expectation. |

### Shared flags and exit codes

| Flag | Meaning |
|---|---|
| `--n` | Workload size (entities, objects, events, tasks, names…) |
| `--iters` / `--warmup` | Measured repetitions (median/p95 are computed over these) / untimed warmup runs |
| `--seed` | Seed for the deterministic workload (SplitMix64, no `rand` crate) |
| `--max-ns-per-op X` | Performance gate: exit 1 if any case's **median** exceeds X ns/op |
| `--json` | Print a machine-readable report: `benches`, `checks`, `info`, `ok` |

Exit codes: **0** means all checks passed. **1** means a check or perf gate
failed (cycle, mismatch, collision, budget, speedup and so on). **2** means a
usage, I/O or parse error.

## Examples

```bash
cd gamedev-tools/engine
cargo build --profile bench-fast
B=../target/bench-fast

$B/eng-ecs-bench --n 100000 --max-ns-per-op 50          # CI perf gate
$B/eng-alloc-bench --n 100000 --json > out/alloc.json
$B/eng-jobs --graph fixtures/frame_graph.toml             # critical path + speedup
$B/eng-jobs --graph fixtures/cyclic_graph.toml            # exit 1: cycle reported
$B/eng-jobs --n 5000 --threads 4 --min-speedup 2.0
$B/eng-frame-profile --trace fixtures/trace_small.json --folded out/trace.folded \
    --budget-ms 16.667 --max-over-budget 0                # exit 1: one frame is 21 ms
$B/eng-frame-profile --n 5000 --write-trace out/synthetic_trace.json
$B/eng-spatial --n 50000 --queries 5000 --rays 5000 --cell 16
$B/eng-math-bench --n 1000000 --fx-tolerance 0.01
$B/eng-serialize --input fixtures/game_state.json --write-bin out/state.bin
$B/eng-hotreload --root fixtures/hotreload/assets --graph fixtures/hotreload/graph.toml \
    --manifest fixtures/hotreload/manifest.json --write-manifest out/manifest.json
$B/eng-event-bus --n 2000000 --capacity 4096
$B/eng-string-intern --input fixtures/asset_names.txt --bits 32,64 --fail-on-collision
```

`scripts/smoke.sh` builds the workspace, then runs every tool on small inputs.
It covers `--help`, passing cases, gate failures such as
`--max-ns-per-op 0.001`, cycles, bad input files and bad arguments, and checks
the exit code of each run along with the files it writes. It prints
`57 checks passed`. Set `PROFILE=bench-fast` to smoke-test optimized binaries.

## Benchmarks

`scripts/bench.sh [RUNS] [TOOL_FILTER]` runs every benchmark tool with the bench-fast profile and
prints the median over RUNS runs of each case's median ns/op (each run still performs the tools'
equality checks). Median of 5 runs on a shared, noisy 4-core VM (expect ±15%):

| Case | ns/op | Case | ns/op |
|---|---:|---|---:|
| ecs archetype-soa integrate | 0.30 | spatial grid build | 48.1 |
| ecs archetype-soa query | 0.28 | spatial quadtree build | 25.7 |
| ecs archetype-soa churn | 23.7 | spatial bvh build (binned SAH) | 595 |
| ecs sparse-set integrate | 1.04 | spatial grid aabb query | 2411 |
| ecs aos integrate | 2.98 | spatial bvh raycast | 1059 |
| alloc pool churn | 13.9 | math soa f32 transform | 0.93 |
| alloc slab churn | 11.6 | math q16.16 transform | 2.85 |
| event-bus double-buffer | 1.69 | serialize binary encode / decode | 10.2 / 26.4 |
| event-bus spsc-ring backpressure | 9.7 | serialize json encode / decode | 158 / 325 |
| event-bus mpsc bounded | 35.5 | intern arena intern / lookup | 14.8 / 14.0 |

See `BENCHMARKS.md` for what the second optimization pass tried here.

## Fixtures

- `fixtures/frame_graph.toml`: a 13-task frame job graph (critical path = 1850 units). `fixtures/cyclic_graph.toml`: the same kind of graph with a cycle.
- `fixtures/trace_small.json`: a Chrome trace with X and B/E events, two threads and one 21 ms frame.
- `fixtures/game_state.json`: a small game state for `eng-serialize --input`.
- `fixtures/asset_names.txt`: asset paths, including duplicates.
- `fixtures/hotreload/`: an asset tree, `graph.toml`, `graph_cycle.toml`, `manifest.json` (where `shaders/common.glsl` is stale) and `manifest_clean.json`.

## Results (`--profile bench-fast`, default sizes)

These numbers come from a 4-core shared VM that was running about 19 other
builds at the same time (load average about 6–7), so absolute times are noisy.
The ratios are the meaningful part. Each cell shows the median ns/op, and p95
in parentheses where it is useful. The full JSON reports are in
`out/bench-*.json`.

**eng-ecs-bench** (100k entities, 75% with Vel; churn = 10k remove+add pairs)

| Layout | integrate | filtered query | churn (per structural change) |
|---|---|---|---|
| archetype SoA | **0.32** | **0.28** | 27.1 |
| sparse set | 1.18 | 1.97 | 4.2 |
| AoS | 3.22 | 4.54 | **2.2** |

SoA is 10× faster than AoS on integrate and 16× faster on the filtered query.
Archetypes pay for that on structural changes. All three layouts produce
bit-identical positions and query sums.

**eng-alloc-bench** (100k live 40-byte objects, 200k churn ops)

| Case | ns/op |
|---|---|
| arena bulk alloc+reset | **3.0** |
| `Box` bulk alloc+drop | 12.1 |
| pool churn (free+alloc) | 14.2 |
| slab churn (remove+insert, generational) | 12.4 |
| `Box` churn (drop+new) | 24.5 |
| pool / slab iterate | 1.27 / 1.31 |
| `Box` iterate via handles | 2.75 |

After churn, the boxed objects are scattered with a mean address stride of
about 39,000 × the object size, against 1.0 for the slab and pool. Stale slab
handles are rejected.

**eng-jobs** (2,000-task random DAG, 33k work units, critical path 1,678 units, 4 workers)

| Case | ns/task |
|---|---|
| serial | 1616 |
| work-stealing ×4 | **640** (p95 712) |
| scheduling overhead, empty tasks | 235 |

The measured speedup is **2.53×**, against 4.0× predicted by list scheduling;
the machine was oversubscribed. The persistent pool cut the per-run cost by
about 8× compared with spawning threads for every run.

**eng-spatial** (50k AABBs, 5,000 queries, 5,000 rays; all indices match brute force exactly)

| Index | build ns/obj | AABB query ns | raycast ns |
|---|---|---|---|
| uniform grid | 65 | 2989 | **294** |
| loose quadtree | **24** | **1932** | 2658 |
| SAH BVH | 548 | 2326 | 1008 |
| brute force | – | 199,241 | 264,312 |

**eng-math-bench** (1M points)

| Case | ns/op |
|---|---|
| mat4 transform AoS f32 | 1.37 |
| mat4 transform SoA f32 | **1.01** |
| mat4 transform SoA Q16.16 | 6.8 (i64 multiplies don't vectorize on baseline x86-64) |
| normalize `1/sqrt` | 0.55 |
| normalize fast rsqrt, 1 Newton step | **0.48** (max relative error 1.75e-3) |
| normalize fast rsqrt, 2 Newton steps | 0.65 (max relative error 4.7e-6) |

The AoS and SoA results are bit-identical. The f32 transform's max absolute
error is 2.5e-5 and Q16.16's is 1.6e-3.

**eng-serialize** (20,200 records, measured per record)

| Format | encode | decode | size |
|---|---|---|---|
| JSON (serde_json) | 174 | 420 | 2.23 MB |
| compact binary | **13.8** | **25.9** | **0.63 MB** (0.28×, 31 B/record) |

**eng-hotreload**

| Case | ns/op |
|---|---|
| plan per graph node | 0.26 |
| plan per changed asset | 248 |
| XXH64 per byte | 0.083 (about 12 GB/s) |
| FNV-1a 64 per byte | 1.23 |

The synthetic graph has 100k assets in tiers (leaves → materials → prefabs →
levels). With 0.1% of assets changed, 0.74% of the graph needs a reload. On
the fixture, editing `shaders/common.glsl` produces this reload order:
`common.glsl → lit.glsl → rock.mat → moss.mat → cave.lvl`.

**eng-event-bus** (2M events)

| Queue | ns/event |
|---|---|
| double buffer (1 thread) | **1.68** |
| SPSC ring, backpressure (2 threads) | **7.4** |
| SPSC ring, drop-on-full | 5.1 (loss is counted, ordering is kept) |
| mpsc `sync_channel` | 36.8 |
| mpsc `channel` | 52.1 |

Batched tail publication took the SPSC ring from 29.6 to about 5–7 ns/event.
No queue lost or reordered an event.

**eng-string-intern** (200k generated asset paths, 160k unique)

| Case | ns/name |
|---|---|
| arena interner, intern | **49.7** |
| arena interner, lookup | 42.4 |
| `HashMap<String>` (SipHash) | 155.7 |
| `HashMap<String>` (FNV) | 116.8 |
| FNV-1a 32 / FNV-1a 64 / XXH32 / XXH64 hash | 21.0 / 20.2 / 25.4 / 19.5 |

Collisions among the 160k unique names: 3–5 pairs at 32 bits for every hash,
against about 2.98 expected from the birthday bound, and 0 at 64 bits. The
practical rule is that 32-bit asset IDs need a collision check (or this tool
in CI) once a project has around 100k names.

**eng-frame-profile** (2,000 synthetic frames, 30k spans)

Analysis costs **7.9 ns per span**, using an allocation-free analyzer with
integer-keyed path tables. The hottest path is `Frame;Physics;Solver`. 150
frames go over the 16.67 ms budget, and the p95 frame time is 23.7 ms.

## Known limitations

- Thread-based benchmarks (`eng-jobs`, `eng-event-bus`) are sensitive to
  machine load. Each `run_ring` / `run_mpsc` call spawns its producer thread,
  and that cost is spread across `--n` events.
- The spatial indices are 2D, and the loose quadtree raycast is slower than
  the grid or BVH for long rays.
- The `Box`, JSON-decode and `HashMap<String>` baselines allocate inside
  their measured loops on purpose. Allocating is the cost they exist to show.
