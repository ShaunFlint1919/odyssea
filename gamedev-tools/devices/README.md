# gdt-devices: input, controllers, haptics, mobile and XR tools

Ten genre-agnostic command-line tools for game development, in one Cargo
workspace (`gdt-devices`). The core algorithms live in `src/*.rs` library
modules with unit tests. The binaries in `src/bin/` are thin clap front-ends.

All tools share these conventions:

* `--help` on every command and subcommand. `--json` (global) gives machine-readable output.
* Exit codes: **0** ok, **1** check failure, **2** usage, IO or parse error.
* Deterministic: every generator takes an explicit `--seed` and uses a built-in SplitMix64.
* Per-sample filter and render loops write into preallocated buffers and do not allocate.

| Binary | What it does | Core algorithm |
|---|---|---|
| `dev-deadzone` | Designs analog-stick deadzones and response curves (axial, radial, scaled radial, hybrid sloped-axial, anti-deadzone, power and smoothstep curves). It applies them to recorded stick data and reports drift rejection, diagonal/angle fidelity, full-deflection reach and edge discontinuity. It also draws an ASCII map and an SVG warped grid. | Radial/axial remapping and a fine radial scan for discontinuities |
| `dev-gyro` | Gyro aiming filter bench. It runs tightening, low-pass or one-euro filtering and an acceleration curve on gyro traces. It measures settled-hold jitter, cross-correlation latency and tracking RMSE, and grid-searches parameters under a latency cap. | One-euro filter and lag estimation by cross-correlation with parabolic refinement |
| `dev-haptics` | Haptic pattern designer. It renders TOML amplitude and frequency envelopes and transients to a sampled waveform, then validates against per-platform limits: duration, amplitude, frequency band, event rate, transient gaps, 1 s sliding duty cycle and clipping. It also produces an accessibility "reduce haptics" variant. | Phase-accumulating synthesis with monotonic envelope cursors and sliding-window duty |
| `dev-touch-gestures` | Touch gesture recogniser bench for tap, double tap, long press, four swipe directions and pinch in/out. It builds a confusion matrix against labels, reports per-class precision and recall, and grid-searches thresholds. | Per-stroke state machine and two-finger distance ratio |
| `dev-input-latency` | Input-to-photon latency model: poll, transport, OS, tick alignment, sim and render, queued frames, vsync or tearing scan-out, and display. It gives Monte-Carlo distributions with a per-stage breakdown. It also analyses measured timestamp logs, rejecting outliers by MAD. | Phase-randomised pipeline simulation |
| `dev-vr-comfort` | VR comfort analyser for game-driven camera logs. It covers sustained linear acceleration, speed, smooth-turn yaw rate, horizon tilt, teleport and snap-turn detection, a vection index, frame-time misses and streaks. The result is a comfort score and rating with timed violations. | EMA-filtered kinematics with grace-period exceedance trackers |
| `dev-xr-guardian` | Fits a room-scale level footprint into play-area profiles, including non-convex ones. It searches rotation and translation, suggests a uniform scale when the level does not fit, and checks reach heights, hand margin to the boundary and seated arm reach. Output can be ASCII or SVG. | Polygon containment (point-in-polygon plus edge crossing) with a binary search on scale |
| `dev-mobile-thermal` | Mobile thermal and battery planner. For each quality tier it computes CPU/GPU utilisation, a DVFS power model, lumped RC thermal behaviour with a throttling governor, analytic time-to-throttle, sustained fps and battery drain per hour. It fails tiers that miss targets and recommends one. | Exact RC exponential update and governor simulation |
| `dev-safe-area` | UI safe-area checker. It places anchored layout rectangles on each device in a TOML database, rotating insets and cutouts for landscape. It flags unsafe placements, notch or punch-hole overlap, rounded-corner clipping, off-screen elements, interactive overlaps and small touch targets. | Anchor resolution, rect algebra and a corner-arc test |
| `dev-remap` | Controller remapping validator for xbox-like, playstation-like and switch-like pads and keyboard. It finds context-aware conflicts, unmapped actions, reserved buttons, missing inputs and bad key names, and flags hold-only actions with no toggle. It checks that one-handed presets cover every required action, and exports a glyph table with the Switch face-button swap handled. | Canonical position mapping and per-family/preset conflict graph |

## Build and test

```bash
cd devices
cargo build
cargo test
cargo clippy --all-targets -- -D warnings
cargo fmt --all --check
scripts/smoke.sh          # builds, runs every tool, asserts exit codes; prints "N checks passed"
```

Smoke output and logs go to `out/`.

## Fixtures (`fixtures/`)

The seeded generators produced the CSV fixtures. `smoke.sh` regenerates them and checks the output is byte-identical:

| File | Source | Expected |
|---|---|---|
| `stick_clean.csv` / `stick_drifty.csv` | `dev-deadzone gen --seed 1` / `--seed 2 --drift 0.2` | pass / **fail** (drift) |
| `gyro_trace.csv` / `gyro_noisy.csv` | `dev-gyro gen --seed 1 --seconds 6` / `--seed 2 --seconds 6 --noise 3` | pass / **fail** under `--max-jitter 0.3` |
| `touch_stream.csv` | `dev-touch-gestures gen --seed 1 --per-class 20` | pass with `gesture_thresholds.toml`, **fail** with `gesture_thresholds_bad.toml` |
| `latency_log.csv` | `dev-input-latency gen --name console-60-vsync --seed 1` | pass at 100 ms, **fail** at 60 ms |
| `camera_gentle.csv` / `camera_harsh.csv` | `dev-vr-comfort gen --seed 1 --style gentle/harsh` | pass / **fail** |

The configs are hand-written. The `*_bad.toml` files and `haptic_overload.toml` are the failing inputs:
`haptic_platforms.toml`, `haptic_impact.toml`, `haptic_overload.toml`, `latency_models.toml`,
`latency_models_bad.toml`, `comfort_profile.toml`, `guardian_level.toml`, `guardian_level_bad.toml`,
`thermal_plan.toml`, `thermal_plan_bad.toml`, `safe_devices.toml`, `safe_layout.toml`,
`safe_layout_bad.toml`, `remap.toml`, `remap_bad.toml`.

Device, platform and haptic limit values are illustrative, not vendor specifications.

## Example commands

```bash
B=../target/debug   # shared target dir (see ../.cargo/config.toml)

# Stick deadzones
$B/dev-deadzone analyze -i fixtures/stick_clean.csv --shape scaled-radial --inner 0.12 --ascii --svg out/dz.svg
$B/dev-deadzone compare -i fixtures/stick_clean.csv --curve power --exponent 1.6
$B/dev-deadzone analyze -i fixtures/stick_drifty.csv --inner 0.3 --anti 0.1

# Gyro aiming
$B/dev-gyro bench -i fixtures/gyro_trace.csv --filter one-euro --min-cutoff 1 --beta 0.01 --tighten 2
$B/dev-gyro tune  -i fixtures/gyro_trace.csv --family one-euro --max-latency-ms 8 --top 5

# Haptics
$B/dev-haptics render -p fixtures/haptic_impact.toml -o out/wave.csv
$B/dev-haptics check  -p fixtures/haptic_overload.toml --platforms fixtures/haptic_platforms.toml --platform phone-lra
$B/dev-haptics reduce -p fixtures/haptic_impact.toml --platforms fixtures/haptic_platforms.toml --factor 0.4 -o out/impact_reduced.toml

# Touch gestures
$B/dev-touch-gestures eval -i fixtures/touch_stream.csv --thresholds fixtures/gesture_thresholds.toml
$B/dev-touch-gestures tune -i fixtures/touch_stream.csv -o out/tuned.toml

# Latency
$B/dev-input-latency model -m fixtures/latency_models.toml --name pc-144-novsync --histogram
$B/dev-input-latency analyze -i fixtures/latency_log.csv --budget-ms 100

# VR comfort / guardian
$B/dev-vr-comfort analyze -i fixtures/camera_harsh.csv --profile fixtures/comfort_profile.toml
$B/dev-xr-guardian check -c fixtures/guardian_level.toml --ascii --svg out/guardian.svg

# Mobile
$B/dev-mobile-thermal plan -p fixtures/thermal_plan.toml --ambient 35 --session-min 90
$B/dev-safe-area check -l fixtures/safe_layout_bad.toml -d fixtures/safe_devices.toml --device phone-notch --ascii

# Remapping
$B/dev-remap check  -c fixtures/remap.toml --strict
$B/dev-remap glyphs -c fixtures/remap.toml --format markdown
```

## Input formats

* Stick CSV: `t,x,y,label` (label is one of `rest|diag|card|sweep|other`).
* Gyro CSV: `t,gx,gy,ix,iy`. Rates are in deg/s. `ix,iy` is the intended motion, used for the metrics.
* Touch CSV: `gid,label,t_ms,finger,phase,x,y` (phase is one of `down|move|up`).
* Latency log CSV: `id,input_ms,photon_ms`.
* Camera CSV: `t,px,py,pz,yaw,pitch,roll,frame_ms` (game-driven camera, head pose excluded).
