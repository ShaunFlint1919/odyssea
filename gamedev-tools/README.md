# Game-Dev Tools: 268 Rust command-line tools across 26 fields

These tools are original and work for any genre. They cover every stage of making a game,
from content through engine, gameplay, testing, shipping and live-ops. Each field is its own
Cargo workspace with its own README, fixtures, unit tests and a `scripts/smoke.sh` that runs
every tool on a case that should pass and one that should fail.

Racing-specific tools (asset packer, track compiler, replay verifier, lag proxy, lobby, bundle
budget and more) live in [`../rc-toolkit`](../rc-toolkit).

| Field | Prefix | Tools |
|---|---|---|
| [graphics](graphics/) | `gfx-` | shader-lint, mipgen, normal-bake, sprite-pack, palette, lod, uv-check, gpu-budget, lut, sdf (+ fixtures) |
| [audio](audio/) | `aud-` | sfx-synth, loudness, loop-finder, trim, tempo, adpcm, bank, vo-check, mix-graph, attenuation |
| [animation](animation/) | `anim-` | bvh, compress, fsm-lint, ik, root-motion, retarget-check, blendspace, events, tween, sprite-timeline |
| [ai](ai/) | `ai-` | pathbench, navgrid, bt, utility, goap, flowfield, crowd, perception, influence, mcts |
| [physics](physics/) | `phys-` | hull, broadphase, sim2d, materials, ragdoll, ccd, ballistics, suspension, buoyancy, stability |
| [world](world/) | `world-` | terrain, dungeon, wfc, scatter, tilemap-lint, reach, chunks, spawns, biomes, roads |
| [procgen](procgen/) | `pcg-` | names, grammar, sprites, palette, items, quests, npc, music, puzzle-gen, lsystem, conlang, variety |
| [vfx](vfx/) | `vfx-` | particles, budget, overdraw, flipbook, trails, gradient, noise-tex, camera-shake, camera-rail, cutscene-lint, lens |
| [ui](ui/) | `ui-` | loc-check, pseudo-loc, glyphs, text-fit, contrast, bindings, subtitles, tokens, flow, icu |
| [devices](devices/) | `dev-` | deadzone, gyro, haptics, touch-gestures, input-latency, vr-comfort, xr-guardian, mobile-thermal, safe-area, remap |
| [engine](engine/) | `eng-` | ecs-bench, alloc-bench, jobs, frame-profile, spatial, math-bench, serialize, hotreload, event-bus, string-intern |
| [scripting](scripting/) | `scr-` | lang (bytecode VM), bench, schema, csv2data, formula, statemachine, mod-sandbox, hotpatch, tags, lint |
| [narrative](narrative/) | `story-` | script, play, quests, items, curves, combat, crafting, save, vo-coverage, lore |
| [genre-strategy](genre-strategy/) | `gs-` | deck, card-balance, match3, puzzle-solve, roguelike-run, tactics, techtree, idle, td-waves, boardgame |
| [genre-action](genre-action/) | `ga-` | jump, gates, framedata, ttk, recoil, zone, rhythm, sports-sim, survival, production |
| [netcode](netcode/) | `net-` | rollback, delta, relevancy, budget, clock, lagcomp, lockstep-diff, reliable, regions, fuzz-proto |
| [security](security/) | `sec-` | aim-stats, speed, save-sign, rate-limit, economy-audit, report-triage, config-harden, input-validate, collusion, integrity |
| [qa](qa/) | `qa-` | input-fuzz, soak, crash-dedup, heatmap, screenshot-diff, perf-regress, config-fuzz, flaky, progression, testplan |
| [build](build/) | `ship-` | deps, cachekey, cert, save-migrate, symbolize, patch, size-trend, changelog, mod-check, store-meta |
| [liveops](liveops/) | `ops-` | events, funnel, retention, economy, loot, abtest, calendar, remote-config, leaderboard, pricing |
| [assets3d](assets3d/) | `a3d-` | gltf-validate, gltf-inspect, gltf-optimize, obj2gltf, bc1, etc2, ktx2, vcache, meshlet, tangent-check (+ fixtures) |
| [levels-voxel](levels-voxel/) | `lvx-` | tiled, ldtk, convert, autotile, collide, vox-gen, vox-mesh, vox-compress, vox-light, vox-raycast |
| [community](community/) | `com-` | chat-filter, filter-eval, names, spam, sanctions, appeals, tickets, ugc-check, sentiment, health, reports |
| [esports](esports/) | `esp-` | bracket, swiss, roundrobin, rating, seeding, ladder, spectator-delay, replay-index, stats, schedule-check |
| [retro](retro/) | `retro-` | tiles, palette-fit, sprites, compress, tracker, sfx-table, bank-plan, cycles, font, crt (+ fixtures) |
| [backend](backend/) | `be-` | inventory, cloudsave, leaderboard, ratelimit-server, fleet, sessions, schema-migrate, shard, idempotency, loadtest, receipts |

## Conventions (all fields)

- **CLI:** clap with `--help`, and `--json` output where useful. Exit codes: **0** ok, **1** the
  check found problems (so it can gate CI), **2** usage, IO or parse error.
- **Determinism:** anything random takes `--seed`, and the same seed gives byte-identical
  output. The smoke scripts check this.
- **Safety and dependencies:** `unsafe_code = "forbid"` everywhere. The dependency set is small
  and shared (clap, serde, serde_json, toml, anyhow, thiserror, plus image/rayon/flate2/tokio
  where needed). There is no `rand`: each field has its own seeded generator. Formats such as
  WAV, MIDI, TTF `cmap`, SHA-256/HMAC, BVH, OBJ and JUnit XML are parsed or written by hand.
- **Performance:** hot loops allocate nothing and use flat or SoA data. Fields with an
  optimisation pass include `BENCHMARKS.md` (before and after) and `scripts/bench.sh`.

## Build and check

All workspaces share one target directory (`.cargo/config.toml`), so dependencies compile once.

```bash
cd gamedev-tools/<field>
cargo build --release              # fat LTO, codegen-units=1
scripts/smoke.sh                   # every tool, pass + fail cases
cargo run --release --bin <tool> -- --help

scripts/check-all.sh               # from gamedev-tools/: build, test, clippy, fmt, smoke for all 26 fields
```

The `bench-fast` profile (thin LTO) gives near-release speed with fast links when you are
iterating on benchmarks: `cargo build --profile bench-fast`.
