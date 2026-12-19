# RC Dev & Live-Ops Toolkit

A Rust workspace of ten command-line tools plus two shared crates for a low-latency
3D RC arcade racer. It covers the content pipeline (assets, tracks, liveries, tuning),
integrity checks (replays, ghosts), network and performance work (lag injection,
telemetry), and live-ops (matchmaking, web bundle budgets).

The tools share one deterministic simulation core (`rc_core`) and one wire-format
crate (`rc_proto`). As a result, the replay verifier, the ghost codec, the fixture
generator and the game client all agree on every tick.

```
cargo xtask fixtures      # generate tracks, textures, meshes, replays, telemetry, a fake dist/
scripts/demo.sh           # run every tool on the happy path and on a failure path (32 checks)
cargo test --workspace    # unit + integration tests
```

Requires stable Rust ≥ 1.82. There are no system dependencies: PNG and DEFLATE are pure Rust.

## Tools

| Tool | Group | What it does | Fails CI when |
|---|---|---|---|
| `asset-packer` | A | Parallel (rayon) texture/mesh/data optimization, blake3 manifest, incremental skip, `.rcpak` bundles | any asset fails to build |
| `track-compiler` | A | Spline JSON → validated binary `.rctrk` (closed loop, checkpoints, width, surfaces, self-intersection, spatial grid) | errors (or warnings with `--deny-warnings`) |
| `livery-atlas` | A | Skyline packing of decals/badges/icons/swatches, mip-safe padding, UV metadata JSON | an entry overflows the page or page budget |
| `tuning-validator` | A | Schema + balance rules for vehicles/pickups, diffs, `watch` hot reload with atomic publish | errors (or warnings with `--deny-warnings`) |
| `replay-verifier` | B | Headless re-simulation of replays/ghosts; flags lap-time, finish, speed, teleport and desync claims with tick numbers | any replay is flagged |
| `lag-proxy` | B | UDP impairment proxy (latency, jitter, loss bursts, dupes, reorder, bandwidth) with presets and a live control port | `probe`/`simulate` errors only |
| `perf-collector` | B | JSONL/UDP telemetry → fps, 1%/0.1% lows, spikes, stage costs, pool exhaustion, quality-tier changes | thresholds given (`--fail-*`), exit 3 |
| `ghost-codec` | B | Record/encode/decode/inspect/export/check `.rcgh` ghosts (RLE inputs + Q8 delta keyframes + DEFLATE) | `check` finds divergence |
| `lobby-matchmaker` | C | tokio TCP lobby: skill and class matching, rooms, ready checks, reconnect tokens; offline population sim; bot swarm | `simulate --max-p95-wait-s` exceeded |
| `bundle-budget` | C | Per-category raw/gzip budgets, baseline deltas, top offenders, Markdown for PR comments | hard limit (or soft with `--strict`) |

Exit codes are the same for every tool: **0** OK, **1** validation failed, **2** usage, IO
or config error. The one exception is `perf-collector`, which uses **3** for a performance
gate.

See [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) for the design and the rollout plan, and
[docs/ci/rc-toolkit.yml](docs/ci/rc-toolkit.yml) for a GitHub Actions template.
