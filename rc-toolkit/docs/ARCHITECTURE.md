# RC Dev & Live-Ops Toolkit: Architecture

## 1. Workspace layout and shared crates

```
rc-toolkit/
├── Cargo.toml                 workspace, shared dependency versions, lints (unsafe_code = forbid)
├── .cargo/config.toml         `cargo xtask …` alias
├── crates/
│   ├── rc_core/               deterministic simulation and data, with no IO beyond (de)serialization
│   │   ├── fixed.rs           Q16.16 `Fx`, binary angle `Ang` (integer sine), isqrt
│   │   ├── math.rs            V2, gate crossing (half-open), segment intersection
│   │   ├── rng.rs             SplitMix64: every random choice takes an explicit seed
│   │   ├── hash.rs            FNV-1a 64 for state and track hashes
│   │   ├── binio.rs           magic + version + payload + CRC32, varints, allocation-bomb guards
│   │   ├── diag.rs            Diagnostic {severity, code, location, hint}, shared by every validator
│   │   ├── input.rs           ControlInput {throttle, steer, buttons}
│   │   ├── vehicle.rs         tuning schema (JSON/TOML), VehicleStats → VehicleParams
│   │   ├── track.rs           compiled track (.rctrk), surfaces, uniform spatial grid
│   │   ├── rules.rs           LapTracker, PickupField (respawn, per-car cooldowns)
│   │   ├── physics.rs         Simulation::step: fixed 60 Hz, allocation-free
│   │   └── bot.rs             Autopilot: deterministic driver for fixtures, bots and tests
│   └── rc_proto/              wire formats
│       ├── packet.rs          UDP packets (Hello/Welcome/Input/Snapshot/Ping/Pong/Disconnect)
│       ├── replay.rs          replay JSON: inputs and the claims the verifier checks
│       ├── ghost.rs           .rcgh ghost codec
│       ├── perf.rs            telemetry sample schema (JSONL)
│       └── lobby.rs           lobby protocol (JSON lines over TCP)
├── tools/                     one binary crate per tool, each a lib + a thin clap main
├── xtask/                     `cargo xtask fixtures | clean`
├── fixtures/                  hand-written sources and configs (generated/ is git-ignored)
├── scripts/demo.sh            end-to-end smoke test of every tool
└── docs/                      this file and the CI template
```

**Determinism contract.** All simulation state is integer: Q16.16 positions and
velocities, and 16-bit binary angles held at higher precision for heading. Wide products go
through i64/i128 and arithmetic saturates. Trigonometry uses an integer Taylor
polynomial with exact quarter-turn endpoints, and no `f32`/`f64` is involved in a step. The same
`(track, tuning, inputs)` therefore gives bit-identical `CarState::state_hash()` values on
every platform, which `replay-verifier` and `ghost-codec check` rely on. Floats appear
only in tooling output and in content compilation (spline sampling), and they are
quantized before they reach the runtime format.

**No allocation in hot loops.** `Simulation::step` writes into a caller-owned
`StepEvents`. Track queries go through a CSR spatial grid built once at load.
`Packet::encode_into` reuses one buffer. The analyzers (`perf-collector`, `lag-proxy`
simulate) keep fixed-size ring buffers and histograms instead of growing vectors per frame.

**Formats.** Each binary format carries a magic, a `u16` version and a CRC32 footer.
Readers bound every length prefix by the remaining bytes (`Reader::count`), so a
corrupt or hostile file cannot trigger a huge allocation. The track hash is FNV-1a over the
compiled bytes, and every replay and ghost records it, so verifying against the wrong
track is a distinct, explicit error.

**Shared conventions.** `clap` derive CLIs; `thiserror` in libraries, `anyhow` in mains;
diagnostics come with stable codes (`E1xx` tracks, `E0xx/W0xx` tuning, `Axxx` atlas)
and `--json` output for machines. Exit codes: 0 OK, 1 validation failure, 2 usage or IO
error (perf gates use 3).

## 2. Group A: content pipeline

### asset-packer
`asset-packer --config fixtures/config/packer.toml [--force] [--dry-run] [--report-json r.json]`

* Globs the inputs per kind (texture / mesh / data) from TOML and builds them in parallel on a
  sized rayon pool.
* **Incremental**: the manifest stores `blake3(source) ⊕ blake3(settings for that kind)`
  for each output. A matching entry with an existing output is skipped, so a second run on the
  fixtures builds 0 of 8 assets in about 2 ms. Changing compression settings rebuilds only
  that kind.
* Textures (`.rctx`): resize to a power of two, strip alpha when it is opaque, generate a box-filtered
  mip chain, DEFLATE. Meshes (`.rcmesh`): OBJ parse, vertex dedup, a 16-byte quantized
  stride (position i16 × 3, normal i8 × 3, UV u16 × 2). Data: minified JSON.
* Writes are atomic (temp file + rename) and the `.rcpak` bundle is streamed with a TOC.
  The summary table shows source and output sizes plus estimated GPU memory before and after.

### track-compiler
`track-compiler [--json] [--deny-warnings] compile|validate|inspect …`

* Source: closed Catmull-Rom control points with width and surface, checkpoints as
  centreline fractions, pickups, optional racing line.
* Structural checks (E100–E113): enough points, positive widths, surfaces allowed for
  the track kind (indoor tracks get no dirt), checkpoints ordered, gate 0 at the start line.
* Geometric checks after sampling: centreline self-intersection (E108), tight
  corners against the width (W201), parallel sections closer than the wall clearance (W203),
  short lap (W202).
* Output `.rctrk` holds samples, gates, pickups, racing line and spatial grid. `inspect` prints
  the summary and hash. The broken fixture fails with 9 errors and 3 warnings.

### livery-atlas
`livery-atlas build|check --config fixtures/config/atlas.toml [--max-size N --max-pages N --out dir]`

* Inputs: decal and badge PNGs, icons, and generated solid colour swatches from the config.
* Padding is raised automatically to `2^mips` so mip sampling never bleeds (A010). Borders
  are extruded into the padding. Pages use skyline bottom-left packing, sorted by height.
* Writes PNG pages plus mips and a JSON UV table (pixel rect and normalized UV per entry).
* Overflow is explicit: an entry larger than a page (A021), or more pages than the budget
  allows (A030), fails the run.

### tuning-validator
`tuning-validator [--rules r.toml] [--json] [--deny-warnings] check|diff|watch|rules`

* Schema (version, unknown or duplicate ids, ranges) and balance rules from TOML merged
  over defaults: speed bands per class, acceleration and grip envelopes, a power-to-grip
  ratio, a nitro budget, pickup respawn and cooldown limits.
* Diagnostics point to `file:line:col` for JSON and TOML and include a hint.
* `diff` prints field-level changes with percentage deltas, for balance review.
* `watch` debounces file saves (notify), re-validates, and with `--publish` atomically
  copies only valid files to the hot-reload path the game watches. A broken save is
  never published.

## 3. Group B: integrity, network and performance

### replay-verifier
`replay-verifier --track t.rctrk --tuning vehicles.json [--require-finish] [--json] <files|dirs>…`

* Re-simulates every replay (or `.rcgh` ghost) headlessly in parallel, then compares the
  claims against the simulation: lap ticks, finish tick, and sampled `(tick, pos, speed, state_hash)`.
* Issue kinds, each with a tick number: `TrackMismatch`, `InvalidInput`, `Desync`
  (position delta and hash), `ImpossibleSpeed` (claim above the vehicle's max), `OutOfBounds`,
  `InvalidLapTime`, `LapCountMismatch`, `FinishMismatch`. Repeated kinds are suppressed
  after 5.
* On the fixtures it catches all 5 tampered replays (edited lap time, edited inputs,
  speed hack, teleport, wrong track) and passes both honest ones.

### lag-proxy
`lag-proxy [--profiles p.toml] run --listen A --upstream B --control C --profile 4g-jittery`

* Separate up and down shapers. Each has latency with a normal jitter distribution, Gilbert-Elliott burst
  loss, duplication, reordering (extra delay), a token-bucket bandwidth cap and a queue
  limit. Seeded, so `simulate` is reproducible.
* Presets: `passthrough`, `fiber-clean`, `cable`, `wifi-microwave`, `4g-jittery`,
  `congested-mobile`, `satellite`, `packet-storm`. TOML can add more.
* Live toggles over the TCP control port: `profile <name>`, `set up loss 0.05`,
  `pause down` (black-hole traffic to test reconnects), `resume`, `stats`.
* One tokio scheduler task per direction drives a min-heap of release times, so it needs no
  per-packet timers. `echo` and `probe` give a self-contained test rig. Measured through
  `4g-jittery`: 1.7 % loss, p50 RTT 82 ms.

### perf-collector
`perf-collector analyze f.jsonl [--fail-under-low1 40] [--fail-over-budget-pct 5] [--fail-on-pool-exhaustion]`
`perf-collector serve --udp 0.0.0.0:7400 --out-dir perf/` · `perf-collector synth …`

* Accepts JSONL samples (frame time, stage times, memory, pool usage, quality tier) from files or
  UDP datagrams, split into per-session files.
* Reports average fps, 1 % and 0.1 % lows, p50/p95/p99 frame times, frames over budget,
  average stage costs, peak memory, spikes against a rolling median (with the dominant stage),
  pool exhaustion (when it first happened and for how long) and quality-tier transitions.
* Gates exit 3. The synthetic mid-range session trips three of them.

### ghost-codec
`ghost-codec record|encode|decode|inspect|export|check`

* `.rcgh` = header (vehicle, track hash, tick count, laps) + run-length-encoded inputs +
  keyframes every N ticks, stored as Q8 deltas from the previous keyframe, zig-zag varints,
  then DEFLATE. The decoder caps the inflated size.
* `check` re-simulates the inputs and requires every keyframe to match exactly. `export`
  gives interpolated CSV or JSONL at any rate for engine playback. `inspect` shows sizes and the
  compression ratio (a 54 s, 3-lap ghost is 4.8 KB).

## 4. Group C: live-ops

### lobby-matchmaker
`lobby-matchmaker --config matchmaker.toml serve|simulate|bots`

* Protocol: JSON lines over TCP (`hello`, `queue`, `cancel_queue`, `ready`, `leave`,
  `ping` → `welcome`, `queued`, `room_joined`, `ready_check`, `match_start`, …).
* Architecture: every connection has a reader and a writer task, and one actor owns a pure,
  synchronous `Coordinator`. That gives no locks, a total order of events, and lets
  `simulate` drive the same rules with no sockets.
* Matching: a per-ticket rating window that widens with wait time, the same vehicle class and mode,
  room sizes from min to max, with a "start with fewer players after T seconds" rule.
* Room state machine: forming → ready check (timeout, removal of players who are not ready)
  → match start (server address assigned) → closed.
* Reconnects: `welcome` issues a token. A dropped player keeps their place for a
  grace period and resumes with `hello{token}`. Expired players are removed and the room is
  re-evaluated.
* `simulate` (400 players): 93 % matched, p95 wait 16.1 s. `bots` (12 live clients): all
  reach match start in 2 rooms.

### bundle-budget
`bundle-budget --config budget.toml --root dist/ [--baseline b.json] [--write-baseline] [--strict] [--format text|json|markdown] [--markdown-out f.md]`

* Categories map globs to soft and hard limits. Raw or gzip size can be measured per category,
  and there are per-file limits and growth limits (a percentage against the baseline).
* Output: a category table with baseline deltas, top offenders, new and removed files, and
  Markdown ready for a PR comment.
* Hard breaches exit 1. Soft breaches only warn unless `--strict` is given (as in the demo).

## 5. Build, test and phased rollout

```bash
cargo build --workspace            # dev profile (deps at opt-level 3, so tools run fast)
cargo test  --workspace            # 43 tests: determinism, codecs, validators, state machines
cargo xtask fixtures               # writes fixtures/generated/
scripts/demo.sh [--release]        # 32 end-to-end checks across all ten tools
cargo clippy --workspace --all-targets -- -D warnings && cargo fmt --all --check
```

`docs/ci/rc-toolkit.yml` is a GitHub Actions template with two jobs: a toolkit job
(fmt, clippy, tests, demo) and a content-gates job (tracks, tuning, atlas fit, bundle
budget with a Markdown artifact).

**Phase 0 (week 1): foundations.** Land `rc_core` and `rc_proto` and make the game
client depend on them, so the client and the tools run one simulation. Turn on the determinism
test (same seed → same hash) in CI.

**Phase 1 (weeks 2–3): content gates.** Use `track-compiler`, `tuning-validator` and
`livery-atlas check` as required PR checks for designers. Run `asset-packer` in the
build with its manifest cached between CI runs. Give designers `tuning-validator watch
--publish` for live balance iteration.

**Phase 2 (weeks 3–4): shipping web builds.** Run `bundle-budget` on every web
build with the baseline taken from the default branch. Start in warn-only mode, then switch on
`--strict` once the budgets are calibrated.

**Phase 3 (weeks 4–6): network and performance.** QA and engineers use `lag-proxy` presets
in daily playtests, with `packet-storm` in soak tests. Builds stream telemetry to
`perf-collector serve`. Gate device-lab runs on 1 % lows and pool exhaustion.

**Phase 4 (weeks 6–8): competitive integrity and live-ops.** Leaderboard
submissions go through `replay-verifier` (asynchronous queue; about 15 ms per 3-lap
replay in a debug build). Time-trial rivals ship as `.rcgh` ghosts checked with `ghost-codec
check`. `lobby-matchmaker` goes to staging behind the bot swarm, and population `simulate`
runs tune the rating-window settings before launch.

**Extending.** A new rule or format goes in `rc_core`/`rc_proto` with a version bump.
Readers reject newer versions explicitly. Add a fixture and a `demo.sh` step for each new
failure mode, so every gate has a test that passes and one that fails.
