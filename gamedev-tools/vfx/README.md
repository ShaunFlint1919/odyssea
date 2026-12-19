# gdt-vfx: VFX, particles, camera and cinematics tools

These are genre-agnostic command-line tools for game VFX and cinematics work. Every tool is a thin
[clap](https://docs.rs/clap) front-end over the `gdt_vfx` library in `src/`. All of them are
deterministic: randomness takes an explicit `--seed` and simulations use fixed timesteps.

| Binary | What it does | Fails (exit 1) when |
|---|---|---|
| `vfx-particles` | CPU particle simulation of a TOML effect (burst/rate emitters; point/sphere/box/cone shapes; gravity, drag, curl noise, colour/size over life). It prints per-frame stats (alive, spawned, dropped, overdraw), writes a stats CSV and renders additive/alpha PNG frames. | peak alive, peak overdraw or dropped spawns exceed `--max-*` |
| `vfx-budget` | Estimates an effect's cost analytically (Little's law plus a burst sliding window, size-over-life-weighted fill). With `--simulate` it uses the measured sim peak instead. The cost is checked against per-platform budgets. | particles, emitters, texture KiB, overdraw or per-emitter capacity are over budget |
| `vfx-overdraw` | Rasterises every frame into a per-pixel layer-count map, finds the worst frame and writes a heat-map PNG. | max layers or the share of "hot" pixels is over the limit |
| `vfx-flipbook` | `pack`: packs PNG frames into a sub-UV sheet with edge-extruded gutters, plus UV rects and a frame-blend table (JSON). `validate`: checks a sheet against a definition. | the grid, frame size or frame count mismatches, a declared frame is empty, consecutive frames "pop", or the loop seam pops |
| `vfx-trails` | Builds a ribbon mesh from an `x,y,z[,width]` CSV: centripetal Catmull-Rom smoothing, min-distance decimation, parallel-transport frames, width-over-length, UV tiling. Output is OBJ. | the ribbon folds (half-width > curvature radius) or the triangle budget is exceeded |
| `vfx-gradient` | Bakes colour gradients and float curves (linear/step/smooth/cubic) into a LUT PNG and JSON. | out-of-gamut colour (cubic overshoot), non-monotonic alpha/curve, values out of range, or keys outside [0,1] |
| `vfx-noise-tex` | Generates tileable value/Perlin/Worley/cells fBm textures on a periodic lattice, packs up to 4 channels into RGBA and measures the seams. Rows are generated in parallel. | the seam/interior difference ratio is above `--max-seam-ratio` (texture doesn't tile) |
| `vfx-camera-shake` | Trauma-based shake: trauma decays, amplitude is trauma^exp, smooth per-channel gradient noise. Bakes yaw/pitch/roll/offset curves to CSV. | peak angular velocity/acceleration, peak angle or shake duration is over the comfort limits |
| `vfx-camera-rail` | Keyframed position/target splines, reparameterised by an arc-length table to constant or eased speed. Writes per-frame samples to CSV. | speed, acceleration or look turn-rate limits are exceeded |
| `vfx-cutscene-lint` | Lints cutscene timelines: camera coverage gaps and overlaps, cuts shorter than N frames, animation lane overlaps, audio/subtitle drift, subtitle reading speed, frame alignment, event range and missing assets. | any error (or any warning with `--strict`) |
| `vfx-lens` | `dof`: thin-lens near/far/hyperfocal and a CoC-per-depth table (mm and px). `fov`: FOV of a focal length on a sensor. `convert`: h/v FOV conversion, Hor+ aspect change and FOV to focal length. | `dof` cannot keep `--require-near`..`--require-far` sharp |

Every tool supports `--help` and `--json`. Exit codes: **0** ok, **1** check/budget failure,
**2** usage or I/O error.

## Examples

```bash
# Simulate, render every 10th frame, enforce limits
vfx-particles fixtures/campfire.toml --seed 7 --frames-dir out/campfire --render-every 10 \
    --stats-csv out/campfire.csv --max-alive 1000 --max-overdraw 4

# Budget check on all platforms, then with simulated peaks
vfx-budget --platforms fixtures/platforms.toml fixtures/campfire.toml fixtures/storm_overdraw.toml
vfx-budget --platforms fixtures/platforms.toml --platform mobile --simulate fixtures/magic_ring.toml

# Overdraw heat map of the worst frame
vfx-overdraw fixtures/campfire.toml --heatmap out/campfire_heat.png --max-layers 64 --max-hot-pct 15

# Render frames, pack a flipbook, validate it
vfx-particles fixtures/flipbook_spark.toml --fps 30 --render-every 2 --frames-dir out/spark
vfx-flipbook pack --frames-dir out/spark --pad 1 --fps 30 --out out/spark.png --meta out/spark.json
vfx-flipbook validate --sheet out/spark.png --def fixtures/flipbook_ok.toml

# Trail mesh with tapering width
vfx-trails fixtures/sword_arc.csv --width 0.4 --width-curve "0:0.3,0.15:1,1:0.1" --out out/arc.obj

# Gradient LUTs
vfx-gradient fixtures/ramps_ok.toml --png out/ramps.png --lut-json out/ramps.json

# Packed RGBA noise: perlin fBm / worley / inverted cells / value
vfx-noise-tex --size 512 --channel perlin:4:5:0.5 --channel worley:6:3 --channel '!cells:3' \
    --channel value:8:4 --out out/noise.png --max-seam-ratio 1.6

# Camera
vfx-camera-shake fixtures/shake_footstep.toml --seed 3 --csv out/shake.csv
vfx-camera-rail fixtures/rail_flyover.toml --csv out/rail.csv
vfx-cutscene-lint fixtures/cutscene_intro.toml fixtures/cutscene_broken.toml
vfx-lens dof --focal 50 --fstop 2.8 --focus 3 --require-near 2.8 --require-far 3.2
vfx-lens convert --hfov 90 --from-aspect 16:9 --to-aspect 21:9
```

## Formats

- **Effect** (`fixtures/campfire.toml`): `name`, `duration`, `view = {center, extent, resolution}`,
  and `[[emitter]]` tables with these fields: `max_particles`, `rate`, `bursts`, `start`/`stop`,
  `shape = {kind = point|sphere|box|cone, ...}`, `position`, `direction`, `lifetime`, `speed`,
  `size` (ranges), `gravity`, `drag`, `noise = {strength, frequency, scroll}`, `color_over_life`
  (keys `{t, c}` with `c` as `[r,g,b,a]`, `[r,g,b]` or `"#rrggbb[aa]"`), `size_over_life` (keys
  `{t, v}`), `*_interp`, `texture`, `texture_kb`, `blend = additive|alpha`.
- **Platforms** (`fixtures/platforms.toml`): `[platform.<name>]` tables with these fields:
  `max_particles`, `max_emitters`, `max_texture_kb`, `max_overdraw`, `max_particles_per_emitter`,
  `alpha_cost`.
- **Flipbook definition**: `rows`, `cols`, `frames`, `fps`, `pad`, `frame_size`, `looping`,
  `max_pop`, `require_pow2`.
- **Gradients**: `[[gradient]]` (`interp`, `hdr`, `alpha = increasing|decreasing`, `keys`) and
  `[[curve]]` (`interp`, `range`, `monotonic`, `keys`).
- **Shake / rail / cutscene**: see `fixtures/shake_*.toml`, `fixtures/rail_*.toml` and
  `fixtures/cutscene_*.toml`.

## Performance notes

- Particles use structure-of-arrays pools with a fixed capacity. Dead particles are swap-removed,
  so no step allocates. Colour and size curves are pre-baked into 128-entry LUTs.
- Curl noise takes all three potential fields from one lattice traversal (different hash bit
  fields per field, analytic derivatives). That costs 8 corner hashes per sample instead of 24.
  For pools of 2048 particles or more, the noise pass runs in parallel with rayon. It stays
  deterministic because it is a pure function of position.
- Splat and overdraw rasterisers clip to the screen. The overdraw map solves each row's span
  analytically, and `vfx-overdraw` adds each span to a per-row difference buffer (two writes per
  row instead of one per pixel), resolved by one prefix-sum pass per frame. Weights are
  non-negative, so the clamped total equals the per-disc saturating sums bit for bit.
- Periodic lattice noise wraps a cell coordinate once per axis (`rem_euclid`) and steps to the
  neighbouring cells around the period, instead of one integer division per corner.
- Noise textures are generated row-parallel. Canvases, maps and frame-stat vectors are allocated
  once per run.

## Benchmarks

`scripts/bench.sh [RUNS] [BIN_DIR]` times the heavy tools (bench-fast profile, wall clock, median
of RUNS runs). Numbers below: median of 7 runs on a shared, noisy 4-core VM (expect ±15%);
"before" is the build from the start of the second optimization pass. Outputs (PNGs, JSON, CSV,
OBJ) are byte-identical before and after. See `BENCHMARKS.md`.

| Case | before ms | after ms | speedup |
|---|---:|---:|---:|
| `vfx-overdraw storm_overdraw` (180 frames, ~7.5k discs/frame) | 388-432 | 190 | 2.0-2.3x |
| `vfx-overdraw campfire` | 20-27 | 23 | ~1x (startup-bound) |
| `vfx-particles storm_overdraw` (180 frames) | 39-64 | 48 | unchanged (curl noise) |
| `vfx-noise-tex --size 512`, 4 channels | 100-128 | 60 | 1.7-2.1x |
| `vfx-noise-tex --size 512 worley:8:4` | 60-86 | 50 | 1.2-1.7x |

## Development

```bash
cargo build && cargo test && cargo clippy --all-targets -- -D warnings && cargo fmt --all --check
scripts/smoke.sh            # builds, runs every tool on pass/fail fixtures, prints "N checks passed"
PROFILE=bench-fast scripts/smoke.sh
scripts/bench.sh            # wall-clock benchmark of the heavy tools (bench-fast)
```

Outputs go to `out/`.
